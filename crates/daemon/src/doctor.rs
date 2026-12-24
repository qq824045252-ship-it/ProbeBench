//! `emb doctor`: environment self-check with exact remediation commands.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

fn check(name: &str, ok: bool, detail: String, fix: Option<&str>) -> DoctorCheck {
    DoctorCheck {
        name: name.to_string(),
        status: if ok { "ok".into() } else { "warn".into() },
        detail,
        fix_command: if ok { None } else { fix.map(|s| s.to_string()) },
    }
}

fn current_groups() -> Vec<String> {
    if let Ok(out) = Command::new("id").arg("-nG").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout);
            return s.split_whitespace().map(|x| x.to_string()).collect();
        }
    }
    Vec::new()
}

fn has_serial_group(groups: &[String]) -> bool {
    groups.iter().any(|g| g == "uucp" || g == "dialout")
}

fn find_udev_rules() -> Option<PathBuf> {
    let dirs = ["/etc/udev/rules.d", "/usr/lib/udev/rules.d", "/lib/udev/rules.d"];
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !name.ends_with(".rules") {
                continue;
            }
            // Do not match generic filenames like `75-probe_mtd.rules`: only
            // CMSIS-DAP/DAPLink/EmbeddedBench rules actually grant probe access.
            if name.contains("cmsis") || name.contains("daplink") || name.contains("embeddedbench") {
                return Some(path);
            }
            if let Ok(content) = std::fs::read_to_string(&path) {
                let lower = content.to_ascii_lowercase();
                if lower.contains("cmsis-dap")
                    || lower.contains("daplink")
                    || lower.contains("0d28")
                    || lower.contains("c251")
                {
                    return Some(path);
                }
            }
        }
    }
    None
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Serial-group membership is only a problem when it actually prevents
/// access: udev ACL/0666 rules granting read/write to every discovered port
/// make `uucp`/`dialout` unnecessary.
fn serial_group_check_ok(group_ok: bool, port_count: usize, denied: &[String]) -> bool {
    group_ok || (port_count > 0 && denied.is_empty())
}

pub fn run_doctor(workspace: Option<&Path>) -> DoctorReport {
    let mut checks = Vec::new();

    let roots = transport::discovery::DiscoveryRoots::system();
    let devices = transport::discovery::discover_devices(&roots);
    let port_count: usize = devices.iter().map(|d| d.ports.len()).sum();
    let denied: Vec<String> = devices
        .iter()
        .flat_map(|d| d.ports.iter())
        .filter_map(|p| match transport::discovery::check_serial_access(&p.dev_path) {
            Ok(()) => None,
            Err(e) => Some(format!("{} ({e})", p.dev_path)),
        })
        .collect();

    let groups = current_groups();
    let group_ok = has_serial_group(&groups);
    let acl_granted = port_count > 0 && denied.is_empty();
    let serial_ok = serial_group_check_ok(group_ok, port_count, &denied);
    checks.push(check(
        "serial_group",
        serial_ok,
        if group_ok {
            format!("user is in serial group(s): {}", groups.join(" "))
        } else if acl_granted {
            format!(
                "user groups [{}] lack uucp/dialout, but udev/ACL rules grant read/write access to all {} serial port(s)",
                groups.join(" "),
                port_count
            )
        } else {
            format!("user groups [{}] lack uucp/dialout", groups.join(" "))
        },
        Some("sudo usermod -aG uucp,dialout $USER && newgrp dialout"),
    ));

    let rules = find_udev_rules();
    checks.push(check(
        "cmsis_dap_udev",
        rules.is_some(),
        match &rules {
            Some(p) => format!("found CMSIS-DAP udev rules: {}", p.display()),
            None => "no CMSIS-DAP/DAPLink udev rule found (non-root probe access may fail)".into(),
        },
        Some("printf '%s\\n' 'SUBSYSTEM==\"usb\", ATTR{idVendor}==\"0d28\", MODE=\"0666\"' 'SUBSYSTEM==\"usb\", ATTR{idVendor}==\"0483\", MODE=\"0666\"' 'SUBSYSTEM==\"tty\", KERNEL==\"ttyACM*\", ATTRS{idVendor}==\"0d28\", MODE=\"0666\"' 'SUBSYSTEM==\"tty\", KERNEL==\"ttyACM*\", ATTRS{idVendor}==\"0483\", MODE=\"0666\"' | sudo tee /etc/udev/rules.d/99-embeddedbench-daplink.rules && sudo udevadm control --reload-rules && sudo udevadm trigger"),
    ));

    let duckdb = storage::duckdb_available();
    checks.push(check(
        "libduckdb",
        duckdb.is_ok(),
        match &duckdb {
            Ok(v) => format!("DuckDB runtime available: {v}"),
            Err(e) => format!("DuckDB runtime unavailable: {e}"),
        },
        Some("Ensure libduckdb.so is discoverable (or rebuild with the duckdb crate's download-lib/bundled support)"),
    ));

    let sigrok = find_in_path("sigrok-cli");
    let u3 = find_in_path("u3logicanalyzer-cli");
    let logic_ok = sigrok.is_some() || u3.is_some();
    checks.push(check(
        "logic_capture_cli",
        logic_ok,
        match (&sigrok, &u3) {
            (Some(a), Some(b)) => format!("found {} and {}", a.display(), b.display()),
            (Some(a), None) => format!("found {}", a.display()),
            (None, Some(b)) => format!("found {}", b.display()),
            (None, None) => "no external logic analyzer CLI found (sigrok-cli / u3logicanalyzer-cli)".into(),
        },
        Some("sudo pacman -S sigrok-cli  # optional for logic capture"),
    ));

    // Does sigrok-cli actually see a logic analyzer right now? Merely having
    // the binary installed says nothing about the USB device being present.
    let logic_scan = match &sigrok {
        Some(bin) => match Command::new(bin).arg("--scan").output() {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let analyzers: Vec<String> = text
                    .lines()
                    .filter(|l| {
                        let l = l.trim();
                        l.contains(':') && !l.starts_with("The following") && !l.starts_with("demo")
                    })
                    .map(|l| l.split_whitespace().next().unwrap_or(l.trim()).to_string())
                    .collect();
                (true, analyzers)
            }
            Ok(out) => (false, vec![format!("sigrok-cli --scan failed: {}", String::from_utf8_lossy(&out.stderr).trim())]),
            Err(e) => (false, vec![format!("cannot run sigrok-cli --scan: {e}")]),
        },
        None => (false, Vec::new()),
    };
    if sigrok.is_some() {
        checks.push(check(
            "logic_capture_device",
            !logic_scan.1.is_empty(),
            if !logic_scan.1.is_empty() {
                format!("sigrok-cli detected: {}", logic_scan.1.join(", "))
            } else if logic_scan.0 {
                "sigrok-cli --scan found no logic analyzer (only the demo driver)".into()
            } else {
                "sigrok-cli --scan reported an error".into()
            },
            Some("Plug in the logic analyzer (fx2lafw/demo), check USB permissions, then run `sigrok-cli --scan`"),
        ));
    }

    let probe_rs_enabled = cfg!(feature = "probe-rs-backend");
    checks.push(check(
        "probe_rs_backend",
        probe_rs_enabled,
        if probe_rs_enabled {
            "daemon built with the probe-rs backend (SWD flash/reset/RTT)".into()
        } else {
            "daemon built WITHOUT the probe-rs backend (SWD flash/reset/RTT unavailable)".into()
        },
        Some("./scripts/install-headless.sh  # builds with --features probe-rs-backend"),
    ));

    #[cfg(feature = "probe-rs-backend")]
    {
        let probes = transport::probe_rs_backend::ProbeRsBackend::probes_available();
        checks.push(check(
            "debug_probe",
            probes > 0,
            if probes > 0 {
                format!("{probes} debug probe(s) visible to probe-rs")
            } else {
                "probe-rs saw 0 debug probes (ST-Link/DAPLink not connected or USB permissions)".into()
            },
            Some("Connect an ST-Link/DAPLink over SWD and verify udev rules (see cmsis_dap_udev)"),
        ));
    }
    #[cfg(not(feature = "probe-rs-backend"))]
    {
        checks.push(check(
            "debug_probe",
            false,
            "probe-rs backend is not compiled in; cannot enumerate debug probes".into(),
            Some("./scripts/install-headless.sh  # builds with --features probe-rs-backend"),
        ));
    }

    checks.push(check(
        "serial_devices",
        port_count > 0,
        if port_count > 0 {
            format!("{port_count} USB serial port(s) across {} physical device(s)", devices.len())
        } else {
            "no /dev/ttyACM* or /dev/ttyUSB* devices discovered".into()
        },
        Some("Connect a DAPLink/MicroLink/USB-UART device and re-run `emb doctor`"),
    ));

    checks.push(check(
        "serial_access",
        denied.is_empty(),
        if denied.is_empty() {
            format!("current user can read/write all {port_count} discovered serial port(s)")
        } else {
            format!("current user cannot read/write: {}", denied.join(", "))
        },
        Some("Add a udev rule for tty nodes (`SUBSYSTEM==\"tty\", KERNEL==\"ttyACM*\", ATTRS{idVendor}==\"0d28\", MODE=\"0666\"` for CMSIS-DAP/MicroLink, `ATTRS{idVendor}==\"0483\"` for ST-Link), or join `uucp`/`dialout` and re-login, then re-plug the device."),
    ));

    if let Some(ws) = workspace {
        let ok = crate::config::load_workspace_file(ws).is_ok();
        checks.push(check(
            "workspace",
            ok,
            if ok {
                format!("workspace valid: {}", ws.display())
            } else {
                format!("workspace missing or invalid: {}", ws.display())
            },
            Some("Pass `--workspace <path>` or run `emb ctl scan` and create workspace.toml"),
        ));
    }

    let ok = checks.iter().all(|c| c.status == "ok");
    DoctorReport { ok, checks }
}

pub fn render_human(report: &DoctorReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "EmbeddedBench doctor: {}\n",
        if report.ok { "OK" } else { "needs attention" }
    ));
    for c in &report.checks {
        out.push_str(&format!("- [{}] {}: {}\n", c.status, c.name, c.detail));
        if let Some(fix) = &c.fix_command {
            out.push_str(&format!("    fix: {fix}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_reports_expected_checks_and_fix_commands() {
        let report = run_doctor(None);
        let names: Vec<&str> = report.checks.iter().map(|c| c.name.as_str()).collect();
        for expected in [
            "serial_group",
            "cmsis_dap_udev",
            "libduckdb",
            "logic_capture_cli",
            "probe_rs_backend",
            "debug_probe",
            "serial_devices",
        ] {
            assert!(names.contains(&expected), "missing check {expected}: {names:?}");
        }
        // Every non-ok check must carry an actionable fix command.
        for c in &report.checks {
            if c.status != "ok" {
                assert!(c.fix_command.is_some(), "check {} has no fix command", c.name);
            }
        }
        let human = render_human(&report);
        assert!(human.contains("EmbeddedBench doctor"));
        let json = serde_json::to_string(&report).unwrap();
        assert!(json.contains("serial_group"));
    }

    #[test]
    fn serial_group_is_ok_when_udev_acl_grants_all_ports() {
        assert!(serial_group_check_ok(false, 2, &[]));
        assert!(!serial_group_check_ok(false, 2, &["/dev/ttyACM0 (denied)".into()]));
        assert!(!serial_group_check_ok(false, 0, &[]));
        assert!(serial_group_check_ok(true, 0, &[]));
    }

    #[test]
    fn doctor_includes_workspace_check_when_supplied() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("workspace.toml");
        std::fs::write(&ws, include_str!("../../../examples/workspace.example.toml")).unwrap();
        let report = run_doctor(Some(&ws));
        let ws_check = report.checks.iter().find(|c| c.name == "workspace").unwrap();
        assert_eq!(ws_check.status, "ok");
    }
}
