use core_model::{BenchError, ErrorCode};
use std::path::{Path, PathBuf};

pub mod config;
pub mod core;
pub mod doctor;
pub mod engine;
pub mod ipc;
pub mod mcp;
pub mod rpc;

/// Pluggable external CLI backend for logic analyzer capture & decoding (zero C FFI).
pub trait LogicCaptureBackend {
    fn backend_name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn capture_to_vcd(&self, output_vcd: &Path, duration_ms: u64) -> Result<(), BenchError>;
}

/// Default Stage 5 implementation wrapping `sigrok-cli` subprocess (e.g. `fx2lafw`).
pub struct SigrokCliBackend {
    pub driver: String,
    pub sample_rate_hz: u64,
    pub channels: String,
}

impl LogicCaptureBackend for SigrokCliBackend {
    fn backend_name(&self) -> &'static str {
        "sigrok-cli"
    }

    fn is_available(&self) -> bool {
        false // Stage 5: probe `which sigrok-cli`
    }

    fn capture_to_vcd(&self, _output_vcd: &Path, _duration_ms: u64) -> Result<(), BenchError> {
        Err(BenchError::new(
            ErrorCode::ProbeBusy,
            "SigrokCliBackend execution is scheduled for Stage 5",
            "Run offline `.vcd` import or wait for Stage 5 implementation.",
        ))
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
