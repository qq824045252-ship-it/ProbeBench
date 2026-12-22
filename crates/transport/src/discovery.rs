//! USB serial discovery via `/dev/serial/by-id`, `/dev/serial/by-path` and sysfs.
//!
//! Groups multiple `/dev/ttyACM*` interfaces sharing the same USB `iSerial` into
//! one physical device (dual-COM DAPLink / MicroLink aggregation). Pure std, so
//! it works without libudev and can be driven against a fake root in tests.

use core_model::config::{BindConfig, DeviceConfig};
use core_model::{BenchError, ErrorCode};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPort {
    pub tty_name: String,
    pub dev_path: String,
    pub by_id: Option<String>,
    pub by_path: Option<String>,
    pub usb_serial: Option<String>,
    pub interface_num: Option<String>,
    pub interface_desc: Option<String>,
    pub vid: Option<String>,
    pub pid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicalDevice {
    pub key: String,
    pub usb_serial: Option<String>,
    pub by_path: Option<String>,
    pub vid: Option<String>,
    pub pid: Option<String>,
    pub ports: Vec<DiscoveredPort>,
}

impl PhysicalDevice {
    /// True if this looks like a dual-COM CMSIS-DAP / DAPLink / MicroLink probe.
    pub fn is_dual_com_probe(&self) -> bool {
        self.ports.len() >= 2
            && self
                .ports
                .iter()
                .any(|p| p.tty_name.starts_with("ttyACM"))
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveryRoots {
    pub dev_root: PathBuf,
    pub sys_root: PathBuf,
}

impl Default for DiscoveryRoots {
    fn default() -> Self {
        Self::system()
    }
}

impl DiscoveryRoots {
    pub fn system() -> Self {
        Self {
            dev_root: PathBuf::from("/dev"),
            sys_root: PathBuf::from("/sys"),
        }
    }

    pub fn new(dev_root: impl Into<PathBuf>, sys_root: impl Into<PathBuf>) -> Self {
        Self {
            dev_root: dev_root.into(),
            sys_root: sys_root.into(),
        }
    }
}

fn read_trim(path: &Path) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let s = s.trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn first_existing(paths: &[PathBuf]) -> Option<String> {
    paths.iter().find_map(|p| read_trim(p))
}

fn normalize_interface_num(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("if") {
        if let Ok(n) = u8::from_str_radix(rest, 16) {
            return Some(format!("if{n:02}"));
        }
    }
    let n = u8::from_str_radix(raw, 16).ok()?;
    Some(format!("if{n:02}"))
}

/// Newer udev/systemd exposes both `...-usb-...` and `...-usbv2-...` aliases in
/// `/dev/serial/by-path`; directory order is not stable. Prefer the classic
/// `usb-` spelling (what configs and older kernels use) and break ties
/// lexicographically so discovery is deterministic.
fn prefer_link_name(existing: &str, candidate: &str) -> bool {
    let existing_v2 = existing.contains("-usbv2-");
    let candidate_v2 = candidate.contains("-usbv2-");
    match (existing_v2, candidate_v2) {
        (true, false) => true,
        (false, true) => false,
        _ => candidate < existing,
    }
}

fn normalize_by_path(value: &str) -> String {
    value.replace("-usbv2-", "-usb-")
}

/// Enumerate serial ports under `roots` and aggregate interfaces by USB serial.
pub fn discover_devices(roots: &DiscoveryRoots) -> Vec<PhysicalDevice> {
    let mut by_id: HashMap<String, String> = HashMap::new();
    let mut by_path: HashMap<String, String> = HashMap::new();

    let collect_links = |dir: &Path, out: &mut HashMap<String, String>| {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let target = std::fs::read_link(&path).unwrap_or_else(|_| path.clone());
            let tty = target
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if !tty.is_empty() {
                match out.get(&tty) {
                    Some(existing) if !prefer_link_name(existing, &name) => {}
                    _ => {
                        out.insert(tty, name);
                    }
                }
            }
        }
    };
    collect_links(&roots.dev_root.join("serial/by-id"), &mut by_id);
    collect_links(&roots.dev_root.join("serial/by-path"), &mut by_path);

    let mut ttys: BTreeSet<String> = BTreeSet::new();
    if let Ok(entries) = std::fs::read_dir(&roots.dev_root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("ttyACM") || name.starts_with("ttyUSB") {
                ttys.insert(name);
            }
        }
    }
    ttys.extend(by_id.keys().cloned());
    ttys.extend(by_path.keys().cloned());

    let mut grouped: BTreeMap<String, PhysicalDevice> = BTreeMap::new();
    for tty in ttys {
        // Default filter: never surface legacy /dev/ttyS* ghost ports.
        if tty.starts_with("ttyS") {
            continue;
        }
        let dev_path = roots.dev_root.join(&tty).to_string_lossy().into_owned();
        let sys_dev = roots.sys_root.join("class/tty").join(&tty).join("device");
        let parent = sys_dev.join("..");

        let usb_serial = first_existing(&[
            parent.join("serial"),
            sys_dev.join("serial"),
        ])
        .or_else(|| by_id.get(&tty).and_then(|name| parse_serial_from_by_id(name)));

        let vid = first_existing(&[parent.join("idVendor"), sys_dev.join("idVendor")]);
        let pid = first_existing(&[parent.join("idProduct"), sys_dev.join("idProduct")]);
        let interface_desc = first_existing(&[sys_dev.join("interface")]);
        let interface_num = first_existing(&[sys_dev.join("bInterfaceNumber")])
            .and_then(|raw| normalize_interface_num(&raw));

        let port = DiscoveredPort {
            tty_name: tty.clone(),
            dev_path: dev_path.clone(),
            by_id: by_id.get(&tty).cloned(),
            by_path: by_path.get(&tty).cloned(),
            usb_serial: usb_serial.clone(),
            interface_num,
            interface_desc,
            vid: vid.clone(),
            pid: pid.clone(),
        };

        let key = if let Some(serial) = &usb_serial {
            format!("serial:{serial}")
        } else if let Some(bp) = &port.by_path {
            format!("path:{bp}")
        } else {
            format!("dev:{tty}")
        };
        let entry = grouped.entry(key.clone()).or_insert_with(|| PhysicalDevice {
            key,
            usb_serial: usb_serial.clone(),
            by_path: port.by_path.clone(),
            vid: vid.clone(),
            pid: pid.clone(),
            ports: Vec::new(),
        });
        if entry.by_path.is_none() {
            entry.by_path = port.by_path.clone();
        }
        entry.ports.push(port);
    }

    let mut out: Vec<PhysicalDevice> = grouped.into_values().collect();
    for dev in &mut out {
        dev.ports.sort_by(|a, b| a.tty_name.cmp(&b.tty_name));
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

fn parse_serial_from_by_id(name: &str) -> Option<String> {
    // Typical: `usb-STMicroelectronics_STLink_0700000148291a-if00`
    let without_prefix = name.strip_prefix("usb-")?;
    let without_if = without_prefix.rsplit_once("-if").map(|(head, _)| head).unwrap_or(without_prefix);
    let candidate = without_if.rsplit('_').next()?;
    if candidate.len() >= 6 && candidate.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(candidate.to_string())
    } else {
        None
    }
}

fn port_match_error(dev: &DeviceConfig, port_id: &str, detail: String) -> (String, Result<String, BenchError>) {
    (
        port_id.to_string(),
        Err(BenchError::new(
            ErrorCode::ProbeBusy,
            detail,
            format!(
                "Run `emb doctor`, verify the USB cable/serial for device `{}`, or update `workspace.toml` bind.",
                dev.id
            ),
        )),
    )
}

fn find_physical<'a>(devices: &'a [PhysicalDevice], bind: &BindConfig) -> Option<&'a PhysicalDevice> {
    if let Some(serial) = bind.usb_serial.as_deref() {
        if let Some(found) = devices.iter().find(|d| {
            d.usb_serial.as_deref() == Some(serial)
                || d.ports.iter().any(|p| {
                    p.usb_serial.as_deref() == Some(serial)
                        || p.by_id
                            .as_deref()
                            .map(|id| id.contains(serial))
                            .unwrap_or(false)
                })
        }) {
            return Some(found);
        }
        return None;
    }
    if let Some(bp) = bind.by_path.as_deref() {
        let wanted = normalize_by_path(bp);
        return devices.iter().find(|d| {
            d.by_path
                .as_deref()
                .map(|candidate| normalize_by_path(candidate) == wanted)
                .unwrap_or(false)
                || d.ports.iter().any(|p| {
                    p.by_path
                        .as_deref()
                        .map(|candidate| {
                            let candidate = normalize_by_path(candidate);
                            candidate == wanted || candidate.starts_with(&wanted)
                        })
                        .unwrap_or(false)
                })
        });
    }
    None
}

/// Check read/write access to a serial device node without opening it, so
/// probing permissions can never toggle DTR/RTS or reset an attached MCU.
pub fn check_serial_access(path: &str) -> Result<(), String> {
    nix::unistd::access(
        path,
        nix::unistd::AccessFlags::R_OK | nix::unistd::AccessFlags::W_OK,
    )
    .map_err(|e| e.to_string())
}

/// Resolve each configured port of `dev` to a concrete `/dev/...` path.
///
/// Resolution order: explicit `port.path` > `bind.path` (single-port fixtures) >
/// USB serial/by-path discovery with `interface_num` matching.
pub fn resolve_device_port_paths(
    roots: &DiscoveryRoots,
    dev: &DeviceConfig,
) -> Vec<(String, Result<String, BenchError>)> {
    let discovered = discover_devices(roots);
    let physical = find_physical(&discovered, &dev.bind);

    let mut out = Vec::with_capacity(dev.ports.len());
    for port in &dev.ports {
        if let Some(path) = &port.path {
            out.push((port.port_id.clone(), Ok(path.clone())));
            continue;
        }
        if let Some(path) = &dev.bind.path {
            if dev.ports.len() == 1 {
                out.push((port.port_id.clone(), Ok(path.clone())));
            } else {
                out.push(port_match_error(
                    dev,
                    &port.port_id,
                    format!(
                        "device `{}` uses bind.path with {} ports; set per-port `path` for pty fixtures",
                        dev.id,
                        dev.ports.len()
                    ),
                ));
            }
            continue;
        }
        let Some(physical) = physical else {
            out.push(port_match_error(
                dev,
                &port.port_id,
                format!(
                    "no USB serial device matched bind for `{}` (serial={:?}, by_path={:?})",
                    dev.id, dev.bind.usb_serial, dev.bind.by_path
                ),
            ));
            continue;
        };
        let matched = if let Some(iface) = &port.interface_num {
            let normalized = normalize_interface_num(iface).unwrap_or_else(|| iface.clone());
            physical
                .ports
                .iter()
                .find(|p| p.interface_num.as_deref() == Some(normalized.as_str()))
        } else if physical.ports.len() == 1 {
            physical.ports.first()
        } else {
            None
        };
        match matched {
            Some(p) => out.push((port.port_id.clone(), Ok(p.dev_path.clone()))),
            None => {
                let available: Vec<String> = physical
                    .ports
                    .iter()
                    .map(|p| format!("{}:{}", p.tty_name, p.interface_num.as_deref().unwrap_or("?")))
                    .collect();
                out.push(port_match_error(
                    dev,
                    &port.port_id,
                    format!(
                        "device `{}` port `{}` (interface_num={:?}) not found among discovered ports [{}]",
                        dev.id,
                        port.port_id,
                        port.interface_num,
                        available.join(", ")
                    ),
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::config::PortConfig;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "emb-discovery-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }

    fn make_fake_dual_com(root: &Path) {
        let dev = root.join("dev");
        let sys = root.join("sys");
        std::fs::create_dir_all(dev.join("serial/by-id")).unwrap();
        std::fs::create_dir_all(dev.join("serial/by-path")).unwrap();
        write(&dev.join("ttyACM0"), "");
        write(&dev.join("ttyACM1"), "");
        write(&dev.join("ttyS0"), "");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("../../ttyACM0", dev.join("serial/by-id/usb-DAPLink_0700000148291a-if00"))
                .unwrap();
            std::os::unix::fs::symlink("../../ttyACM1", dev.join("serial/by-id/usb-DAPLink_0700000148291a-if02"))
                .unwrap();
            std::os::unix::fs::symlink("../../ttyACM0", dev.join("serial/by-path/pci-0000:00:14.0-usb-0:1.2:1.0"))
                .unwrap();
            std::os::unix::fs::symlink("../../ttyACM1", dev.join("serial/by-path/pci-0000:00:14.0-usb-0:1.2:1.2"))
                .unwrap();
        }
        for (tty, iface, desc) in [
            ("ttyACM0", "00", "CMSIS-DAP CDC UART"),
            ("ttyACM1", "02", "MicroLink REPL"),
        ] {
            let base = sys.join("class/tty").join(tty);
            write(&base.join("device/bInterfaceNumber"), &format!("{iface}\n"));
            write(&base.join("device/interface"), &format!("{desc}\n"));
            write(&base.join("device/../serial"), "0700000148291a\n");
            write(&base.join("device/../idVendor"), "0d28\n");
            write(&base.join("device/../idProduct"), "0204\n");
        }
    }

    #[test]
    fn groups_dual_com_by_iserial_and_filters_tty_s() {
        let root = temp_root("dual");
        make_fake_dual_com(&root);
        let roots = DiscoveryRoots::new(root.join("dev"), root.join("sys"));
        let devices = discover_devices(&roots);
        assert_eq!(devices.len(), 1, "dual COM interfaces must aggregate: {devices:?}");
        let dev = &devices[0];
        assert_eq!(dev.usb_serial.as_deref(), Some("0700000148291a"));
        assert_eq!(dev.ports.len(), 2);
        assert!(dev.is_dual_com_probe());
        assert!(dev.ports.iter().all(|p| p.tty_name != "ttyS0"));
        let ifs: Vec<_> = dev.ports.iter().map(|p| p.interface_num.as_deref().unwrap()).collect();
        assert_eq!(ifs, vec!["if00", "if02"]);

        // Resolve both configured ports from the same physical serial.
        let device_cfg = DeviceConfig {
            id: "main_mcu".into(),
            bind: BindConfig {
                usb_serial: Some("0700000148291a".into()),
                ..Default::default()
            },
            ports: vec![
                PortConfig {
                    port_id: "uart".into(),
                    interface_num: Some("if00".into()),
                    kind: "uart".into(),
                    ..Default::default()
                },
                PortConfig {
                    port_id: "rtt".into(),
                    interface_num: Some("if02".into()),
                    kind: "microlink_repl".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let resolved = resolve_device_port_paths(&roots, &device_cfg);
        assert_eq!(resolved.len(), 2);
        assert!(resolved[0].1.as_ref().unwrap().ends_with("ttyACM0"));
        assert!(resolved[1].1.as_ref().unwrap().ends_with("ttyACM1"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn resolve_by_path_and_missing_device_error() {
        let root = temp_root("bypath");
        make_fake_dual_com(&root);
        let roots = DiscoveryRoots::new(root.join("dev"), root.join("sys"));
        let mut cfg = DeviceConfig {
            id: "esp32".into(),
            bind: BindConfig {
                by_path: Some("pci-0000:00:14.0-usb-0:1.2:1.0".into()),
                ..Default::default()
            },
            ports: vec![PortConfig {
                port_id: "uart".into(),
                kind: "uart".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        // Only one port configured without interface_num on a dual-port device is ambiguous.
        let resolved = resolve_device_port_paths(&roots, &cfg);
        assert!(resolved[0].1.is_err());
        cfg.ports[0].interface_num = Some("if00".into());
        let resolved = resolve_device_port_paths(&roots, &cfg);
        assert!(resolved[0].1.as_ref().unwrap().ends_with("ttyACM0"));

        cfg.bind.by_path = Some("does-not-exist".into());
        let resolved = resolve_device_port_paths(&roots, &cfg);
        assert_eq!(resolved[0].1.as_ref().unwrap_err().code, ErrorCode::ProbeBusy);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn prefers_classic_usb_by_path_and_matches_usbv2_bind() {
        let root = temp_root("usbv2");
        make_fake_dual_com(&root);
        let dev = root.join("dev");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                "../../ttyACM0",
                dev.join("serial/by-path/pci-0000:00:14.0-usbv2-0:1.2:1.0"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                "../../ttyACM1",
                dev.join("serial/by-path/pci-0000:00:14.0-usbv2-0:1.2:1.2"),
            )
            .unwrap();
        }
        let roots = DiscoveryRoots::new(dev, root.join("sys"));
        let devices = discover_devices(&roots);
        let p0 = devices[0]
            .ports
            .iter()
            .find(|p| p.tty_name == "ttyACM0")
            .unwrap();
        assert_eq!(
            p0.by_path.as_deref(),
            Some("pci-0000:00:14.0-usb-0:1.2:1.0"),
            "must deterministically prefer classic usb- by-path"
        );
        for bp in [
            "pci-0000:00:14.0-usb-0:1.2:1.0",
            "pci-0000:00:14.0-usbv2-0:1.2:1.0",
        ] {
            let cfg = DeviceConfig {
                id: "esp32".into(),
                bind: BindConfig {
                    by_path: Some(bp.into()),
                    ..Default::default()
                },
                ports: vec![PortConfig {
                    port_id: "uart".into(),
                    interface_num: Some("if00".into()),
                    kind: "uart".into(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let resolved = resolve_device_port_paths(&roots, &cfg);
            assert!(
                resolved[0].1.as_ref().unwrap().ends_with("ttyACM0"),
                "by_path {bp} should resolve ttyACM0"
            );
        }
        std::fs::remove_dir_all(&root).ok();
    }
}
