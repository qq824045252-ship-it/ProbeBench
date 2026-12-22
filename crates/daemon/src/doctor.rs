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

fn find_libduckdb() -> Option<PathBuf> {
    let candidates = [
        "/usr/lib/libduckdb.so",
        "/usr/lib64/libduckdb.so",
        "/usr/local/lib/libduckdb.so",
        "/usr/lib/x86_64-linux-gnu/libduckdb.so",
    ];
    for c in candidates {
        let p = Path::new(c);
        if p.exists() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(out) = Command::new("ldconfig").arg("-p").output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("libduckdb.so") {
                return Some(PathBuf::from("libduckdb.so"));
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

pub fn run_doctor(workspace: Option<&Path>) -> DoctorReport {
    let mut checks = Vec::new();

    let groups = current_groups();
    let group_ok = has_serial_group(&groups);
    checks.push(check(
        "serial_group",
        group_ok,
        if group_ok {
            format!("user is in serial group(s): {}", groups.join(" "))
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

    let duckdb = find_libduckdb();
    checks.push(check(
        "libduckdb",
        duckdb.is_some(),
        match &duckdb {
            Some(p) => format!("libduckdb found: {}", p.display()),
            None => "libduckdb.so not found (required by Stage 2 bench_sql)".into(),
        },
        Some("sudo pacman -S duckdb  # or install libduckdb for your distro"),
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
            (None, None) => "no external logic analyzer CLI found (sigrok-cli / u3logicanalyzer-cli, Stage 5)".into(),
        },
        Some("sudo pacman -S sigrok-cli  # optional until Stage 5"),
    ));

    let roots = transport::discovery::DiscoveryRoots::system();
    let devices = transport::discovery::discover_devices(&roots);
    let port_count: usize = devices.iter().map(|d| d.ports.len()).sum();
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

    let denied: Vec<String> = devices
        .iter()
        .flat_map(|d| d.ports.iter())
        .filter_map(|p| match transport::discovery::check_serial_access(&p.dev_path) {
            Ok(()) => None,
            Err(e) => Some(format!("{} ({e})", p.dev_path)),
        })
        .collect();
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
    fn doctor_includes_workspace_check_when_supplied() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("workspace.toml");
        std::fs::write(&ws, include_str!("../../../examples/workspace.example.toml")).unwrap();
        let report = run_doctor(Some(&ws));
        let ws_check = report.checks.iter().find(|c| c.name == "workspace").unwrap();
        assert_eq!(ws_check.status, "ok");
    }
}
