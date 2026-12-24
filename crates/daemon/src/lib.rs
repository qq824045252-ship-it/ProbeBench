use core_model::config::LogicCaptureConfig;
use core_model::{BenchError, ErrorCode};
use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub mod config;
pub mod core;
pub mod doctor;
pub mod engine;
pub mod ipc;
pub mod mcp;
pub mod rpc;

/// Pluggable external CLI backend for logic analyzer capture & decoding (zero C FFI).
pub trait LogicCaptureBackend: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn capture_to_vcd(&self, output_vcd: &Path, duration_ms: u64) -> Result<(), BenchError>;
}

fn binary_available(binary: &str) -> bool {
    let check = |p: &Path| -> bool {
        match std::fs::metadata(p) {
            Ok(m) => m.is_file() && (m.permissions().mode() & 0o111 != 0),
            Err(_) => false,
        }
    };
    if binary.contains('/') {
        return check(Path::new(binary));
    }
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .map(|dir| dir.join(binary))
        .any(|p| check(&p))
}

/// Default implementation wrapping `sigrok-cli` subprocess (e.g. `fx2lafw`).
#[derive(Debug, Clone)]
pub struct SigrokCliBackend {
    pub binary: String,
    pub driver: String,
    pub sample_rate_hz: u64,
    pub channels: String,
}

impl SigrokCliBackend {
    pub fn from_config(cfg: &LogicCaptureConfig) -> Self {
        let binary = cfg
            .binary
            .clone()
            .or_else(|| std::env::var("EMB_SIGROK_CLI").ok())
            .unwrap_or_else(|| "sigrok-cli".to_string());
        Self {
            binary,
            driver: cfg.driver.clone().unwrap_or_else(|| "fx2lafw".to_string()),
            sample_rate_hz: cfg.sample_rate_hz.unwrap_or(16_000_000),
            channels: cfg.channels.clone().unwrap_or_default(),
        }
    }

    pub fn command_args(&self, output_vcd: &Path, duration_ms: u64) -> Vec<String> {
        let mut args = vec![
            "--driver".to_string(),
            self.driver.clone(),
            "--config".to_string(),
            format!("samplerate={}", self.sample_rate_hz),
        ];
        // On this libsigrok/fx2lafw build, `--channels D1,D2` (and the
        // `D1=NAME` alias form) mis-maps the selected inputs (a one-channel
        // shift: the second selected channel receives the first input's
        // signal). Capture all channels and let EmbeddedBench's parse_vcd
        // select/alias the workspace channels via `channel_map`.
        args.push("--time".to_string());
        args.push(duration_ms.to_string());
        args.push("--output-format".to_string());
        args.push("vcd".to_string());
        args.push("--output-file".to_string());
        args.push(output_vcd.to_string_lossy().into_owned());
        args
    }
}

impl LogicCaptureBackend for SigrokCliBackend {
    fn backend_name(&self) -> &'static str {
        "sigrok-cli"
    }

    fn is_available(&self) -> bool {
        binary_available(&self.binary)
    }

    fn capture_to_vcd(&self, output_vcd: &Path, duration_ms: u64) -> Result<(), BenchError> {
        if let Some(parent) = output_vcd.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("cannot create logic capture directory {}: {e}", parent.display()),
                    "Check workspace permissions.",
                )
            })?;
        }
        let _ = std::fs::remove_file(output_vcd);
        let stderr_path = output_vcd.with_extension("stderr.log");
        let stderr_file = File::create(&stderr_path).map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("cannot create logic capture stderr log: {e}"),
                "Check workspace permissions.",
            )
        })?;
        let stderr_clone = stderr_file.try_clone().map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("cannot clone logic capture stderr log: {e}"),
                "Retry.",
            )
        })?;
        let args = self.command_args(output_vcd, duration_ms);
        let mut child = Command::new(&self.binary)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_clone))
            .spawn()
            .map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("failed to start logic capture backend `{}`: {e}", self.binary),
                    "Install sigrok-cli or set `[logic_capture] binary = \"<path>\"`.",
                )
            })?;
        let deadline = Instant::now() + Duration::from_millis(duration_ms.saturating_add(5000));
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = std::fs::remove_file(&stderr_path);
                        return Err(BenchError::new(
                            ErrorCode::ProbeBusy,
                            format!("logic capture timed out after {} ms", duration_ms),
                            "Check the logic analyzer connection and sigrok-cli driver.",
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = std::fs::remove_file(&stderr_path);
                    return Err(BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("logic capture wait failed: {e}"),
                        "Retry.",
                    ));
                }
            }
        };
        drop(stderr_file);
        let stderr_text = std::fs::read_to_string(&stderr_path).unwrap_or_default();
        let _ = std::fs::remove_file(&stderr_path);
        if !status.success() {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!(
                    "logic capture backend failed (status {}): {}",
                    status,
                    stderr_text.trim()
                ),
                "Check sigrok-cli driver/channels/sample rate configuration.",
            ));
        }
        let size = std::fs::metadata(output_vcd).map(|m| m.len()).unwrap_or(0);
        if size == 0 {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("logic capture produced no VCD output: {}", output_vcd.display()),
                "Check the logic analyzer connection and sigrok-cli driver.",
            ));
        }
        Ok(())
    }
}

/// Placeholder backend for unsupported external CLIs (e.g. u3logicanalyzer-cli).
pub struct UnavailableLogicBackend {
    pub name: String,
    pub reason: String,
}

impl LogicCaptureBackend for UnavailableLogicBackend {
    fn backend_name(&self) -> &'static str {
        "unavailable"
    }

    fn is_available(&self) -> bool {
        false
    }

    fn capture_to_vcd(&self, _output_vcd: &Path, _duration_ms: u64) -> Result<(), BenchError> {
        Err(BenchError::new(
            ErrorCode::ProbeBusy,
            format!("logic capture backend `{}` is not available: {}", self.name, self.reason),
            "Use `[logic_capture] backend = \"sigrok-cli\"` or import an offline VCD/CSV file.",
        ))
    }
}

/// Resolve a `LogicCaptureBackend` from workspace `[logic_capture]` config.
pub fn logic_backend_from_config(cfg: &LogicCaptureConfig) -> Box<dyn LogicCaptureBackend> {
    match cfg.backend.to_ascii_lowercase().as_str() {
        "sigrok-cli" | "sigrok" => Box::new(SigrokCliBackend::from_config(cfg)),
        other => Box::new(UnavailableLogicBackend {
            name: other.to_string(),
            reason: "only sigrok-cli is implemented; u3logicanalyzer-cli is reserved".into(),
        }),
    }
}

/// Walk upward from `cwd` looking for `workspace.toml`. Never falls back silently.
pub fn resolve_workspace_path(cwd: &Path) -> Result<PathBuf, BenchError> {
    let mut cur = Some(cwd);
    while let Some(dir) = cur {
        let candidate = dir.join("workspace.toml");
        if candidate.is_file() {
            return Ok(candidate);
        }
        cur = dir.parent();
    }
    Err(BenchError::new(
        ErrorCode::WorkspaceNotFound,
        format!("no workspace.toml found above {}", cwd.display()),
        "Pass `--workspace <path>` explicitly or run `emb ctl scan` to initialize a workspace.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigrok_capture_does_not_pass_broken_channel_filter() {
        let cfg = LogicCaptureConfig {
            backend: "sigrok-cli".into(),
            driver: Some("fx2lafw".into()),
            sample_rate_hz: Some(24_000_000),
            channels: Some("D1=UART_TX,D2=SYNC".into()),
            binary: None,
            spi_mode: None,
            duration_ms: Some(900),
            auto_capture_interval_ms: None,
        };
        let backend = SigrokCliBackend::from_config(&cfg);
        let args = backend.command_args(Path::new("/tmp/cap.vcd"), 900);
        assert!(!args.iter().any(|a| a == "--channels"), "{args:?}");
        assert!(args.windows(2).any(|w| w == ["--config", "samplerate=24000000"]));
        assert!(args.windows(2).any(|w| w == ["--time", "900"]));
        assert!(args.windows(2).any(|w| w == ["--output-format", "vcd"]));
    }
}
