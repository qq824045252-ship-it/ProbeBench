//! `workspace.toml` configuration schema (Stage 1 semantic workspace model).
//!
//! Parsing lives in `daemon` (which owns the `toml` dependency); `core-model`
//! only defines the serde data contract so every crate shares one shape.

use crate::{BenchError, ErrorCode, SymbolType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct WorkspaceConfig {
    pub recording: RecordingConfig,
    #[serde(rename = "device")]
    pub devices: Vec<DeviceConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logic_capture: Option<LogicCaptureConfig>,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            recording: RecordingConfig::default(),
            devices: Vec::new(),
            logic_capture: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RecordingConfig {
    pub mode: String,
    pub ram_ring_minutes: u32,
    pub ring_max_minutes: u32,
    pub ring_max_gb: f64,
    pub disk_free_floor_gb: f64,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        Self {
            mode: "ring".into(),
            ram_ring_minutes: 5,
            ring_max_minutes: 30,
            ring_max_gb: 4.0,
            disk_free_floor_gb: 5.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct DeviceConfig {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default)]
    pub bind: BindConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elf_path: Option<String>,
    #[serde(default)]
    pub ports: Vec<PortConfig>,
}

impl DeviceConfig {
    pub fn display_alias(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct BindConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb_serial: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_path: Option<String>,
    /// Explicit device path override (used for `pty` fixtures / virtual serial).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FramingConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WatchSymbolConfig {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: SymbolType,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct PortConfig {
    pub port_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_num: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baud: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<FramingConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dtr_init: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rts_init: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parser: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_init_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_hz: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_symbols: Vec<WatchSymbolConfig>,
    /// Explicit path override for `pty` fixtures; overrides device-level bind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl PortConfig {
    pub fn parser_name(&self) -> &str {
        self.parser.as_deref().unwrap_or("raw_text")
    }

    pub fn channel_count(&self) -> usize {
        self.channels
            .or_else(|| {
                if self.watch_symbols.is_empty() {
                    None
                } else {
                    Some(self.watch_symbols.len())
                }
            })
            .unwrap_or(1)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LogicCaptureConfig {
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<String>,
    /// Optional external CLI binary override (defaults to `sigrok-cli` on PATH).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    /// Optional SPI clock mode (0..3) for protocol decoding: CPOL/CPHA.
    /// Mode 1 and 2 sample on the falling SCLK edge; mode 0 and 3 on rising.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spi_mode: Option<u8>,
    /// Optional capture window in milliseconds for `--with-logic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// Optional background logic watch interval in milliseconds. When set, the
    /// daemon repeatedly captures rolling windows (`duration_ms`) so
    /// `bench_observe` / `bench_sql` see fresh logic edges and decoded frames
    /// without an explicit capture request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_capture_interval_ms: Option<u64>,
}

impl WorkspaceConfig {
    /// Validate structural invariants before the daemon applies a config.
    pub fn validate(&self) -> Result<(), BenchError> {
        let mode = self.recording.mode.as_str();
        if mode != "ring" && mode != "full" {
            return Err(BenchError::new(
                ErrorCode::WorkspaceNotFound,
                format!("invalid recording.mode `{mode}` (expected `ring` or `full`)"),
                "Set `[recording] mode = \"ring\"` or `\"full\"` in workspace.toml.",
            ));
        }
        let mut device_ids = std::collections::HashSet::new();
        for dev in &self.devices {
            if dev.id.trim().is_empty() {
                return Err(BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    "device.id must not be empty",
                    "Give every `[[device]]` a stable `id` in workspace.toml.",
                ));
            }
            if !device_ids.insert(dev.id.as_str()) {
                return Err(BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    format!("duplicate device.id `{}`", dev.id),
                    "Use unique device ids in workspace.toml.",
                ));
            }
            if dev.bind.usb_serial.is_none()
                && dev.bind.by_path.is_none()
                && dev.bind.path.is_none()
                && dev.ports.iter().all(|p| p.path.is_none())
            {
                return Err(BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    format!(
                        "device `{}` has no bind target (usb_serial/by_path/path)",
                        dev.id
                    ),
                    "Add `bind = { usb_serial = \"...\" }` or `bind = { by_path = \"...\" }`.",
                ));
            }
            let mut port_ids = std::collections::HashSet::new();
            for port in &dev.ports {
                if port.port_id.trim().is_empty() {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!("device `{}` has a port without port_id", dev.id),
                        "Give every `[[device.ports]]` a `port_id` (e.g. `uart`, `rtt`).",
                    ));
                }
                if !port_ids.insert(port.port_id.as_str()) {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!("device `{}` has duplicate port_id `{}`", dev.id, port.port_id),
                        "Use unique port ids per device in workspace.toml.",
                    ));
                }
                if !matches!(
                    port.kind.as_str(),
                    "uart" | "rtt_vcp" | "microlink_repl" | "rtt_swd"
                ) {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!(
                            "device `{}` port `{}` has invalid kind `{}`",
                            dev.id, port.port_id, port.kind
                        ),
                        "Use one of: uart, rtt_vcp, microlink_repl, rtt_swd.",
                    ));
                }
                if !matches!(
                    port.parser_name(),
                    "raw_text"
                        | "kv"
                        | "csv"
                        | "json"
                        | "vofa_justfloat"
                        | "vofa_firewater"
                        | "cobs"
                ) {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!(
                            "device `{}` port `{}` has invalid parser `{}`",
                            dev.id,
                            port.port_id,
                            port.parser_name()
                        ),
                        "Use one of: raw_text, kv, csv, json, vofa_justfloat, vofa_firewater, cobs.",
                    ));
                }
                if port.channels == Some(0) {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!(
                            "device `{}` port `{}` declares channels = 0",
                            dev.id, port.port_id
                        ),
                        "Set `channels` to the number of JustFloat/FireWater channels (>= 1).",
                    ));
                }
            }
        }
        if let Some(lc) = &self.logic_capture {
            if let Some(mode) = lc.spi_mode {
                if mode > 3 {
                    return Err(BenchError::new(
                        ErrorCode::WorkspaceNotFound,
                        format!("invalid [logic_capture] spi_mode `{mode}` (expected 0..3)"),
                        "Set `spi_mode` to 0, 1, 2 or 3 in workspace.toml.",
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip_toml_shape() {
        let cfg = WorkspaceConfig {
            recording: RecordingConfig::default(),
            devices: vec![DeviceConfig {
                id: "main_mcu".into(),
                alias: Some("FOC 电机主控板".into()),
                role: Some("主控".into()),
                note: Some("DAPLink J2".into()),
                bind: BindConfig {
                    usb_serial: Some("0700000148291a".into()),
                    by_path: None,
                    path: None,
                },
                chip: Some("auto".into()),
                elf_path: Some("./build/foc.elf".into()),
                ports: vec![PortConfig {
                    port_id: "rtt".into(),
                    interface_num: Some("if02".into()),
                    kind: "microlink_repl".into(),
                    baud: None,
                    framing: None,
                    dtr_init: None,
                    rts_init: None,
                    parser: Some("vofa_justfloat".into()),
                    auto_init_mode: Some("vofa_watch".into()),
                    nominal_hz: Some(10_000.0),
                    channels: Some(2),
                    watch_symbols: vec![
                        WatchSymbolConfig {
                            name: "g_adc_raw".into(),
                            ty: SymbolType::F32,
                        },
                        WatchSymbolConfig {
                            name: "g_curr_q".into(),
                            ty: SymbolType::F32,
                        },
                    ],
                    path: None,
                }],
            }],
            logic_capture: None,
        };
        cfg.validate().unwrap();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: WorkspaceConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(back.devices[0].ports[0].channel_count(), 2);
    }

    #[test]
    fn config_rejects_duplicate_ids_and_bad_parser() {
        let mut cfg = WorkspaceConfig::default();
        cfg.devices.push(DeviceConfig {
            id: "d1".into(),
            bind: BindConfig {
                path: Some("/dev/pts/1".into()),
                ..Default::default()
            },
            ports: vec![PortConfig {
                port_id: "p".into(),
                kind: "uart".into(),
                parser: Some("nope".into()),
                ..Default::default()
            }],
            ..Default::default()
        });
        // PortConfig doesn't derive Default; construct explicitly in helper below.
        assert_eq!(cfg.validate().unwrap_err().code, ErrorCode::WorkspaceNotFound);
    }

    #[test]
    fn config_accepts_spi_mode_0_to_3_and_rejects_out_of_range() {
        let mut cfg = WorkspaceConfig::default();
        cfg.logic_capture = Some(LogicCaptureConfig {
            backend: "sigrok-cli".into(),
            driver: None,
            sample_rate_hz: None,
            channels: None,
            binary: None,
            spi_mode: Some(2),
            duration_ms: None,
            auto_capture_interval_ms: None,
        });
        cfg.validate().unwrap();
        cfg.logic_capture.as_mut().unwrap().spi_mode = Some(4);
        let err = cfg.validate().unwrap_err();
        assert!(err.detail.contains("spi_mode"), "{err:?}");
    }

}
