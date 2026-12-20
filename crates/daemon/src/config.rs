//! `workspace.toml` loading, validation and atomic persistence.

use core_model::config::WorkspaceConfig;
use core_model::{BenchError, ErrorCode};
use std::path::{Path, PathBuf};

/// Accept either a directory containing `workspace.toml` or the file itself.
pub fn normalize_workspace_path(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.join("workspace.toml")
    } else {
        path.to_path_buf()
    }
}

pub fn workspace_not_found(path: &Path, detail: impl Into<String>) -> BenchError {
    BenchError::new(
        ErrorCode::WorkspaceNotFound,
        detail,
        format!(
            "Pass `--workspace <path>` pointing at a workspace.toml (tried `{}`) or run `emb ctl scan` to initialize one.",
            path.display()
        ),
    )
}

pub fn load_workspace_file(path: &Path) -> Result<WorkspaceConfig, BenchError> {
    let p = normalize_workspace_path(path);
    let content = std::fs::read_to_string(&p)
        .map_err(|e| workspace_not_found(&p, format!("cannot read {}: {e}", p.display())))?;
    let cfg: WorkspaceConfig = toml::from_str(&content).map_err(|e| {
        workspace_not_found(&p, format!("invalid workspace.toml {}: {e}", p.display()))
    })?;
    cfg.validate()?;
    Ok(cfg)
}

pub fn parse_workspace_toml(content: &str) -> Result<WorkspaceConfig, BenchError> {
    let cfg: WorkspaceConfig = toml::from_str(content).map_err(|e| {
        BenchError::new(
            ErrorCode::WorkspaceNotFound,
            format!("invalid workspace.toml content: {e}"),
            "Fix the TOML syntax or fields according to docs/EmbeddedBench-Architecture.md.",
        )
    })?;
    cfg.validate()?;
    Ok(cfg)
}

pub fn save_workspace_file(path: &Path, cfg: &WorkspaceConfig) -> Result<(), BenchError> {
    let p = normalize_workspace_path(path);
    cfg.validate()?;
    let rendered = toml::to_string_pretty(cfg).map_err(|e| {
        BenchError::new(
            ErrorCode::WorkspaceNotFound,
            format!("failed to serialize workspace.toml: {e}"),
            "Check config field values.",
        )
    })?;
    atomic_write(&p, rendered.as_bytes())
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<(), BenchError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    format!("cannot create directory {}: {e}", parent.display()),
                    "Check workspace directory permissions.",
                )
            })?;
        }
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    std::fs::write(&tmp, data).map_err(|e| {
        BenchError::new(
            ErrorCode::WorkspaceNotFound,
            format!("cannot write {}: {e}", tmp.display()),
            "Check workspace directory permissions.",
        )
    })?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        BenchError::new(
            ErrorCode::WorkspaceNotFound,
            format!("cannot replace {}: {e}", path.display()),
            "Check workspace directory permissions.",
        )
    })?;
    Ok(())
}

/// Resolve a path declared in `workspace.toml` relative to the workspace dir.
pub fn resolve_relative(workspace_path: &Path, value: &str) -> PathBuf {
    let p = Path::new(value);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_workspace_toml_parses_and_roundtrips() {
        let raw = include_str!("../../../examples/workspace.example.toml");
        let cfg = parse_workspace_toml(raw).unwrap();
        assert_eq!(cfg.devices.len(), 2);
        assert_eq!(cfg.devices[0].id, "stm32_l431");
        assert_eq!(cfg.devices[0].ports.len(), 2);
        assert_eq!(cfg.devices[0].ports[1].kind, "microlink_repl");
        assert_eq!(cfg.devices[0].ports[1].channel_count(), 2);
        assert_eq!(cfg.devices[1].id, "esp32_s31");
        assert_eq!(
            cfg.logic_capture.as_ref().unwrap().backend,
            "sigrok-cli"
        );

        let rendered = toml::to_string_pretty(&cfg).unwrap();
        let back = parse_workspace_toml(&rendered).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn save_and_load_workspace_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.toml");
        let raw = include_str!("../../../examples/workspace.example.toml");
        let mut cfg = parse_workspace_toml(raw).unwrap();
        cfg.devices[0].note = Some("updated note".into());
        save_workspace_file(&path, &cfg).unwrap();
        let loaded = load_workspace_file(&path).unwrap();
        assert_eq!(loaded.devices[0].note.as_deref(), Some("updated note"));
        // Directory argument resolves to workspace.toml.
        let loaded2 = load_workspace_file(dir.path()).unwrap();
        assert_eq!(loaded2, loaded);
    }

    #[test]
    fn missing_workspace_returns_frozen_error_code() {
        let dir = tempfile::tempdir().unwrap();
        let err = load_workspace_file(&dir.path().join("nope.toml")).unwrap_err();
        assert_eq!(err.code, ErrorCode::WorkspaceNotFound);
        assert!(err.recovery_hint.contains("--workspace"));
    }
}
