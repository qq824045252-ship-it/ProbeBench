use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod config;
pub mod symbols;

pub const OBSERVE_MAX_BYTES: usize = 1536;

/// Frozen ErrorCode enum across Daemon, MCP, CLI, and GPUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    LockedByHuman,
    PausedByHuman,
    GrantRequired,
    GrantExpired,
    ProbeBusy,
    BackpressureDropped,
    SymbolSizeMismatch,
    DigitalBankOverflow,
    WorkspaceNotFound,
}

/// Structured error response with machine-branchable recovery guidance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("{code:?}: {detail}")]
pub struct BenchError {
    pub code: ErrorCode,
    pub detail: String,
    pub recovery_hint: String,
}

impl BenchError {
    pub fn new(code: ErrorCode, detail: impl Into<String>, recovery_hint: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
            recovery_hint: recovery_hint.into(),
        }
    }
}

/// Logical device/port endpoint identifier, e.g. `main_mcu.uart`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EndpointId(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Tx,
    Rx,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniformBlock {
    pub endpoint_id: EndpointId,
    pub channel_id: String,
    pub start_ts_ns: i64,
    pub nominal_hz: f64,
    pub samples: Vec<f32>,
    pub gap_before: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplePoint {
    pub endpoint_id: EndpointId,
    pub channel_id: String,
    pub ts_ns: i64,
    pub value: f64,
    pub flags: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawEvent {
    pub endpoint_id: EndpointId,
    pub ts_ns: i64,
    pub dir: Direction,
    pub payload: Vec<u8>,
    pub flags: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalEdge {
    pub endpoint_id: EndpointId,
    pub bank_id: u8,
    pub ts_ns: i64,
    pub mask: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityWarning {
    pub reason_code: String,
    pub suggested_action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplingQuality {
    pub is_uniform: bool,
    pub nominal_hz: Option<f64>,
    pub effective_hz: f64,
    pub jitter_p95_us: f64,
    pub dropped_gaps: u32,
    pub max_allowed_gaps: u32,
    pub resampled: bool,
    pub warnings: Vec<QualityWarning>,
}

/// Physical port runtime state (`actual_state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActualState {
    Connected,
    SuspendedByFlash,
    Offline,
    Error,
}

/// Human intent (`admin_intent`), strictly taking precedence over AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminIntent {
    Auto,
    PausedByHuman,
    ReleasedToExternal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortStateView {
    pub endpoint_id: EndpointId,
    pub actual_state: ActualState,
    pub admin_intent: AdminIntent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateSnapshot {
    pub state_rev: u64,
    pub workspace_path: String,
    pub human_lock: bool,
    pub ports: Vec<PortStateView>,
}

/// Device alignment parameters persisted in `meta.sqlite`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeAlignment {
    pub anchor_ns: i64,
    pub time_offset_ns: i64,
    pub time_scale: f64,
}

impl TimeAlignment {
    /// Anchor-centered alignment formula matching `v_digital_aligned`:
    /// `anchor_ns + ROUND((ts_ns - anchor_ns) * time_scale) + time_offset_ns`
    pub fn align(&self, ts_ns: i64) -> i64 {
        let delta = (ts_ns - self.anchor_ns) as f64;
        self.anchor_ns + (delta * self.time_scale).round() as i64 + self.time_offset_ns
    }
}

/// Explicit variable type declaration for `watch_symbols` (validated against ELF symbol size).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SymbolType {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    F32,
    F64,
}

impl SymbolType {
    pub fn byte_size(self) -> usize {
        match self {
            SymbolType::U8 | SymbolType::I8 => 1,
            SymbolType::U16 | SymbolType::I16 => 2,
            SymbolType::U32 | SymbolType::I32 | SymbolType::F32 => 4,
            SymbolType::F64 => 8,
        }
    }
}

pub fn validate_symbol_size(name: &str, declared: SymbolType, elf_size: usize) -> Result<(), BenchError> {
    if declared.byte_size() != elf_size {
        return Err(BenchError::new(
            ErrorCode::SymbolSizeMismatch,
            format!("symbol `{name}` declared {} bytes ({declared:?}) but ELF reports {elf_size} bytes", declared.byte_size()),
            "Update `watch_symbols` type in workspace.toml to match the firmware definition.",
        ));
    }
    Ok(())
}

/// Stage 3 optional field in `ObserveSummary`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectralHint {
    pub endpoint_id: EndpointId,
    pub channel_id: String,
    pub peak_hz: f64,
    pub note: String,
}

/// Stage 5 optional field in `ObserveSummary`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigitalEdgeSummary {
    pub endpoint_id: EndpointId,
    pub signal_name: String,
    pub transitions: u32,
    /// `sync_hw` when hardware sync calibration (PA2 SYNC) is active, otherwise omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_mode: Option<String>,
    /// Max residual in microseconds for `sync_hw` alignment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_residual_us: Option<f64>,
}

/// Compact per-port pipeline counters surfaced in `ObserveSummary` so an AI
/// can immediately distinguish "no RX bytes" vs "parser dropped all frames"
/// vs "healthy stream".
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PortPipelineStats {
    pub endpoint_id: String,
    pub rx_bytes: u64,
    pub parsed_samples: u64,
    pub dropped_frames: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_rx_age_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceSummary {
    pub device_id: String,
    pub alias: String,
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<PortPipelineStats>,
    pub anomalies: Vec<String>,
    pub logs: Vec<String>,
}

/// Compact hardware-sync health for one device (PA2 SYNC alignment).
/// `mode=sync_hw` means hardware aligned; otherwise `reason_code` explains the
/// quality degradation so the AI does not trust aliased timestamps blindly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncSummary {
    pub device_id: String,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residual_us: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchors: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
}

/// Compact storage counters for `bench_observe`. After a daemon restart the
/// RAM ring is empty, but persisted history is still queryable via `bench_sql`;
/// this hint tells the AI where to look instead of assuming the session is new.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryHint {
    pub samples: u64,
    pub events: u64,
    pub protocol_frames: u64,
    pub sync_anchors: u64,
    pub action_log: u64,
    pub segments: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ts_ns: Option<i64>,
    /// True when the RAM ring has no recent logs/edges for this window but the
    /// `.spt` package already holds persisted history.
    pub ring_empty: bool,
}

/// Background rolling logic capture status (`[logic_capture]
/// auto_capture_interval_ms`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogicWatchSummary {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    pub captures: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_capture_ts_ns: Option<i64>,
}

/// Frozen `bench_observe` top-level response contract (< 1.5 KB target).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObserveSummary {
    pub state_rev: u64,
    pub focus_window: String,
    pub devices: Vec<DeviceSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spectral_hints: Option<Vec<SpectralHint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digital_edges: Option<Vec<DigitalEdgeSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<Vec<SyncSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logic_watch: Option<LogicWatchSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history: Option<HistoryHint>,
    /// Explicit hardware availability (`online` when any port is connected,
    /// `offline` when all configured ports are disconnected).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hardware: Option<String>,
    /// Compact recovery hint when hardware is offline but `.spt` history exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offline_hint: Option<String>,
    pub truncated: bool,
}

impl ObserveSummary {
    /// Enforce the 1.5 KB budget with fixed truncation priority:
    /// errors/anomalies > notes/annotations > folded logs.
    pub fn enforce_budget(&mut self, max_bytes: usize) {
        let size = |this: &Self| serde_json::to_vec(this).map(|v| v.len()).unwrap_or(usize::MAX);
        if size(self) <= max_bytes {
            return;
        }
        self.truncated = true;

        // Pass 0: drop optional digital edges / spectral hints from the tail
        // before logs/notes.
        while size(self) > max_bytes && self.digital_edges.is_some() {
            match self.digital_edges.as_mut() {
                Some(edges) if !edges.is_empty() => {
                    edges.pop();
                }
                Some(_) => {
                    self.digital_edges = None;
                }
                None => break,
            }
        }
        while size(self) > max_bytes && self.spectral_hints.is_some() {
            match self.spectral_hints.as_mut() {
                Some(hints) if !hints.is_empty() => {
                    hints.pop();
                }
                Some(_) => {
                    self.spectral_hints = None;
                }
                None => break,
            }
        }
        // Sync health is a quality warning: drop it only after hints/edges and
        // before logs so anomalies/notes still win the budget.
        while size(self) > max_bytes && self.sync.is_some() {
            match self.sync.as_mut() {
                Some(items) if !items.is_empty() => {
                    items.pop();
                }
                Some(_) => {
                    self.sync = None;
                }
                None => break,
            }
        }
        // Watch metadata is secondary to live/offline orientation: drop it before logs.
        if size(self) > max_bytes && self.logic_watch.is_some() {
            self.logic_watch = None;
        }

        // Pass 1: drop folded logs from the tail across devices in round-robin
        // BEFORE dropping offline/history orientation hints.
        while size(self) > max_bytes {
            let mut dropped = false;
            for i in 0..self.devices.len() {
                if self.devices[i].logs.pop().is_some() {
                    dropped = true;
                    if size(self) <= max_bytes {
                        return;
                    }
                }
            }
            if !dropped {
                break;
            }
        }

        // Pass 2: drop manual notes, then port counters, then history/offline hints.
        for i in 0..self.devices.len() {
            if self.devices[i].note.take().is_some() && size(self) <= max_bytes {
                return;
            }
        }
        for i in 0..self.devices.len() {
            if !self.devices[i].ports.is_empty() {
                self.devices[i].ports.clear();
                if size(self) <= max_bytes {
                    return;
                }
            }
        }
        if size(self) > max_bytes && self.history.is_some() {
            self.history = None;
        }
        if size(self) > max_bytes && self.offline_hint.is_some() {
            self.offline_hint = None;
        }

        // Pass 3: keep at least one anomaly per device before trimming tail anomalies.
        while size(self) > max_bytes {
            let mut dropped = false;
            for i in 0..self.devices.len() {
                if self.devices[i].anomalies.len() > 1 {
                    self.devices[i].anomalies.pop();
                    dropped = true;
                    if size(self) <= max_bytes {
                        return;
                    }
                }
            }
            if !dropped {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_precision_over_1e13_ns_span() {
        let align = TimeAlignment {
            anchor_ns: 1_000_000_000,
            time_offset_ns: 250,
            time_scale: 1.0 + 5e-6, // +5 ppm oscillator drift
        };
        let ts_ns = 1_000_000_000 + 10_000_000_000_000; // +1e13 ns (~2.7 hours)
        let aligned = align.align(ts_ns);
        // Expected delta: 1e13 * 5e-6 = 50_000_000 ns
        let expected = 1_000_000_000 + 10_000_000_000_000 + 50_000_000 + 250;
        assert!((aligned - expected).abs() < 2);
    }

    #[test]
    fn observe_budget_drops_spectral_hints_before_anomalies() {
        let mut s = ObserveSummary {
            state_rev: 1,
            focus_window: "last 10s".into(),
            devices: vec![DeviceSummary {
                device_id: "d1".into(),
                alias: "MCU1".into(),
                note: None,
                ports: Vec::new(),
                anomalies: vec!["ERR: SPI timeout".into()],
                logs: vec!["boot ok".into()],
            }],
            spectral_hints: Some(
                (0..20)
                    .map(|i| SpectralHint {
                        endpoint_id: EndpointId("d1.uart".into()),
                        channel_id: "ch0".into(),
                        peak_hz: 1000.0 + i as f64,
                        note: "padding padding padding padding".into(),
                    })
                    .collect(),
            ),
            digital_edges: None,
            sync: None,
            logic_watch: None,
            history: None,
            hardware: Some("online".into()),
            offline_hint: None,
            truncated: false,
        };
        s.enforce_budget(OBSERVE_MAX_BYTES);
        assert!(s.truncated);
        assert!(
            s.spectral_hints.is_none()
                || s.spectral_hints.as_ref().unwrap().len() < 20
        );
        assert!(!s.devices[0].anomalies.is_empty());
    }

    #[test]
    fn observe_budget_drops_logs_before_anomalies() {
        let mut s = ObserveSummary {
            state_rev: 1,
            focus_window: "last 10s".into(),
            devices: vec![
                DeviceSummary {
                    device_id: "d1".into(),
                    alias: "MCU1".into(),
                    note: Some("note".repeat(40)),
                    ports: Vec::new(),
                    anomalies: vec!["ERR: SPI timeout".into()],
                    logs: (0..40).map(|i| format!("heartbeat line {i} padding padding")).collect(),
                },
                DeviceSummary {
                    device_id: "d2".into(),
                    alias: "MCU2".into(),
                    note: None,
                    ports: Vec::new(),
                    anomalies: vec!["SPIKE: +2.4V".into()],
                    logs: (0..40).map(|i| format!("status ok {i} padding padding")).collect(),
                },
            ],
            spectral_hints: None,
            digital_edges: None,
            sync: None,
            logic_watch: None,
            history: None,
            hardware: Some("online".into()),
            offline_hint: None,
            truncated: false,
        };
        s.enforce_budget(OBSERVE_MAX_BYTES);
        assert!(s.truncated);
        assert!(serde_json::to_vec(&s).unwrap().len() <= OBSERVE_MAX_BYTES);
        assert_eq!(s.devices[0].anomalies[0], "ERR: SPI timeout");
        assert_eq!(s.devices[1].anomalies[0], "SPIKE: +2.4V");
    }

    #[test]
    fn observe_budget_keeps_history_and_offline_hint_over_logs() {
        let mut s = ObserveSummary {
            state_rev: 2,
            focus_window: "last 10.0s".into(),
            devices: vec![DeviceSummary {
                device_id: "d1".into(),
                alias: "MCU1".into(),
                note: None,
                ports: Vec::new(),
                anomalies: Vec::new(),
                logs: (0..40)
                    .map(|i| format!("offline tail log line {i} padding padding padding"))
                    .collect(),
            }],
            spectral_hints: None,
            digital_edges: None,
            sync: None,
            logic_watch: None,
            history: Some(HistoryHint {
                samples: 136_000,
                events: 4_000,
                protocol_frames: 20,
                sync_anchors: 100,
                action_log: 3,
                segments: 12,
                last_ts_ns: Some(9_000_000_000),
                ring_empty: true,
            }),
            hardware: Some("offline".into()),
            offline_hint: Some("hardware offline; .spt history: bench_sql / bench_spectrum / export".into()),
            truncated: false,
        };
        s.enforce_budget(OBSERVE_MAX_BYTES);
        assert!(s.truncated);
        assert!(serde_json::to_vec(&s).unwrap().len() <= OBSERVE_MAX_BYTES);
        assert!(s.history.is_some());
        assert!(s.offline_hint.is_some());
        assert!(s.devices[0].logs.len() < 40);
    }

    #[test]
    fn symbol_size_validation() {
        assert!(validate_symbol_size("g_adc", SymbolType::F32, 4).is_ok());
        let err = validate_symbol_size("g_adc", SymbolType::F32, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::SymbolSizeMismatch);
    }
}
