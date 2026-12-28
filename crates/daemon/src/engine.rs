//! Stage 1 headless workspace runtime: concurrent port workers, probe/ELF
//! transaction handling, RAM ring, session authorization and the observe/act/
//! control primitives.

use crate::config::{
    load_workspace_file, normalize_workspace_path, parse_workspace_toml, resolve_relative,
    save_workspace_file, workspace_not_found,
};
use crate::rpc::{ActParams, ActResult, SpectrumParams};
use core_model::config::{DeviceConfig, LogicCaptureConfig, PortConfig, WorkspaceConfig};
use core_model::symbols::{
    parse_elf_symbols, resolve_watch_symbols, ElfSymbolTable, ResolvedWatchSymbol,
};
use core_model::*;
use pipeline::decode::{DecodedChunk, ParserKind, StreamDecoder};
use pipeline::ring::{detect_anomalies, fold_logs, Annotation, LogEntry, RamRing};
use pipeline::sampling::SamplingTracker;
use pipeline::state::StateActor;
use pipeline::sync_align::{self, SyncAlignmentResult};
use pipeline::write_queue::WriteQueue;
use pipeline::{AuthGuard, GrantLevel};
use serde::Serialize;
use serde_json::{json, Value};
use storage::{
    spt_dir_for_workspace, ActionLogRow, AnnotationRow, RecordingMode as SptRecordingMode,
    SptConfig, SptStore,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use transport::discovery::{discover_devices, resolve_device_port_paths, DiscoveryRoots};
use transport::microlink::{MicrolinkReplPreset, ReconnectPolicy};
use transport::probe::{FlashOutcome, ProbeArbiter, ProbeBackend};
use transport::serial::{SerialConfig, SerialTransport};
use transport::Transport;

#[derive(Debug)]
pub struct SessionClock {
    start: Instant,
}

impl SessionClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub fn now_ns(&self) -> i64 {
        self.start.elapsed().as_nanos() as i64
    }
}

impl Default for SessionClock {
    fn default() -> Self {
        Self::new()
    }
}

/// Opens a serial device path for a configured port (replaceable in tests).
pub trait TransportFactory: Send + Sync {
    fn open(&self, path: &str, port: &PortConfig) -> Result<Box<dyn Transport + Send>, BenchError>;
}

pub struct SerialTransportFactory;

impl TransportFactory for SerialTransportFactory {
    fn open(&self, path: &str, port: &PortConfig) -> Result<Box<dyn Transport + Send>, BenchError> {
        let baud = port.baud.unwrap_or(115200);
        let dtr_low = port.dtr_init.as_deref() != Some("high");
        let rts_low = port.rts_init.as_deref() != Some("high");
        let mut t = SerialTransport::new(
            path,
            SerialConfig {
                baud,
                dtr_low,
                rts_low,
                read_timeout_ms: 15,
            },
        );
        Transport::open(&mut t)?;
        Ok(Box::new(t))
    }
}

struct NullTransport;

impl Transport for NullTransport {
    fn open(&mut self) -> Result<(), BenchError> {
        Ok(())
    }

    fn read_chunk(&mut self, _buf: &mut [u8]) -> Result<usize, BenchError> {
        Ok(0)
    }

    fn write_all(&mut self, _data: &[u8]) -> Result<(), BenchError> {
        Err(BenchError::new(
            ErrorCode::ProbeBusy,
            "port is offline",
            "Check the device connection or run `emb doctor`.",
        ))
    }

    fn close(&mut self) {}
}

/// Default probe backend until a real probe-rs backend or test mock is registered.
pub struct UnavailableProbeBackend {
    pub reason: String,
}

impl UnavailableProbeBackend {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    fn err(&self) -> BenchError {
        BenchError::new(
            ErrorCode::ProbeBusy,
            self.reason.clone(),
            "Run on a host with a supported debug probe or register a probe backend.",
        )
    }
}

impl ProbeBackend for UnavailableProbeBackend {
    fn backend_name(&self) -> &str {
        "unavailable"
    }

    fn flash(&self, _elf_path: &Path) -> Result<FlashOutcome, BenchError> {
        Err(self.err())
    }

    fn reset(&self) -> Result<(), BenchError> {
        Err(self.err())
    }

    fn rtt_read(&self, _timeout: Duration) -> Result<Vec<u8>, BenchError> {
        Err(self.err())
    }

    fn release(&self) -> Result<(), BenchError> {
        Err(self.err())
    }

    fn reattach(&self) -> Result<(), BenchError> {
        Err(self.err())
    }
}

struct LogicCaptureGuard {
    lc: LogicCaptureConfig,
    backend_name: String,
    capture_start_ns: i64,
    duration_ms: u64,
    vcd_path: PathBuf,
    handle: Option<
        JoinHandle<(PathBuf, Result<(), crate::BenchError>)>,
    >,
}

impl LogicCaptureGuard {
    fn join(&mut self) -> Option<std::thread::Result<(PathBuf, Result<(), crate::BenchError>)>> {
        self.handle.take().map(|h| h.join())
    }
}

impl Drop for LogicCaptureGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = std::fs::remove_file(&self.vcd_path);
        let _ = std::fs::remove_file(self.vcd_path.with_extension("stderr.log"));
    }
}

struct LogicWatchHandle {
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

/// Exclusive logic-capture lease. Also pauses the background logic watch for
/// the duration of an explicit capture and lets it resume afterwards.
struct LogicCaptureLock<'a> {
    guard: Option<std::sync::MutexGuard<'a, ()>>,
    explicit: &'a AtomicBool,
    pause: &'a AtomicBool,
}

impl Drop for LogicCaptureLock<'_> {
    fn drop(&mut self) {
        let _ = self.guard.take();
        self.explicit.store(false, Ordering::SeqCst);
        self.pause.store(false, Ordering::SeqCst);
    }
}

fn read_capture_text(path: &Path, what: &str) -> Result<String, BenchError> {
    let meta = std::fs::metadata(path).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("cannot read {what} {}: {e}", path.display()),
            "Check the capture file path and permissions.",
        )
    })?;
    if meta.len() > storage::MAX_VCD_BYTES as u64 {
        return Err(BenchError::new(
            ErrorCode::ProbeBusy,
            format!(
                "{what} file too large ({} bytes > {} bytes limit): {}",
                meta.len(),
                storage::MAX_VCD_BYTES,
                path.display()
            ),
            "Capture shorter windows or reduce `[logic_capture] sample_rate_hz`.",
        ));
    }
    std::fs::read_to_string(path).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("cannot read {what} {}: {e}", path.display()),
            "Check the capture file path and permissions.",
        )
    })
}

#[derive(Debug, Default)]
pub struct PortCounters {
    pub rx_bytes: AtomicU64,
    pub parsed_samples: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub last_rx_ns: AtomicI64,
}

impl PortCounters {
    pub fn record_rx(&self, bytes: usize, now_ns: i64) {
        if bytes > 0 {
            self.rx_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
            self.last_rx_ns.store(now_ns, Ordering::Relaxed);
        }
    }

    pub fn record_parsed(&self, samples: usize, dropped: u64) {
        if samples > 0 {
            self.parsed_samples.fetch_add(samples as u64, Ordering::Relaxed);
        }
        if dropped > 0 {
            self.dropped_frames.fetch_add(dropped, Ordering::Relaxed);
        }
    }

    pub fn snapshot(&self, endpoint_id: &str, now_ns: i64) -> PortPipelineStats {
        let last = self.last_rx_ns.load(Ordering::Relaxed);
        let last_rx_age_ms = if last > 0 {
            Some(((now_ns.saturating_sub(last)).max(0) / 1_000_000) as u64)
        } else {
            None
        };
        PortPipelineStats {
            endpoint_id: endpoint_id.to_string(),
            rx_bytes: self.rx_bytes.load(Ordering::Relaxed),
            parsed_samples: self.parsed_samples.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            last_rx_age_ms,
        }
    }
}

pub struct PortRuntime {
    pub endpoint_id: String,
    pub device_id: String,
    pub port_id: String,
    pub kind: String,
    pub parser: ParserKind,
    pub channels: Vec<String>,
    pub nominal_hz: Option<f64>,
    pub transport: Arc<Mutex<Box<dyn Transport + Send>>>,
    pub writer: Arc<WriteQueue>,
    pub decoder: Arc<Mutex<StreamDecoder>>,
    pub sampler: Arc<Mutex<SamplingTracker>>,
    pub stats: Arc<PortCounters>,
    pub microlink: Option<Arc<Mutex<MicrolinkReplPreset>>>,
}

struct WorkerHandle {
    endpoint_id: String,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncStatus {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residual_us: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rms_residual_us: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_anchors: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset_us: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub time_scale_us_per_sample: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_action: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl SyncStatus {
    pub fn from_result(result: &SyncAlignmentResult) -> Self {
        match result {
            SyncAlignmentResult::Synced {
                offset_us,
                time_scale_us_per_sample,
                matched_anchors,
                max_residual_us,
                rms_residual_us,
            } => Self {
                mode: "sync_hw".into(),
                residual_us: Some(*max_residual_us),
                rms_residual_us: Some(*rms_residual_us),
                matched_anchors: Some(*matched_anchors),
                offset_us: Some(*offset_us),
                time_scale_us_per_sample: Some(*time_scale_us_per_sample),
                reason_code: None,
                suggested_action: None,
                detail: None,
            },
            SyncAlignmentResult::FallbackAsof {
                reason_code,
                suggested_action,
                detail,
            } => Self {
                mode: "asof_fallback".into(),
                residual_us: None,
                rms_residual_us: None,
                matched_anchors: None,
                offset_us: None,
                time_scale_us_per_sample: None,
                reason_code: Some(reason_code.clone()),
                suggested_action: Some(suggested_action.clone()),
                detail: Some(detail.clone()),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionRecord {
    pub act_id: String,
    pub ts_ns: i64,
    pub device_id: String,
    pub action: String,
    pub params_json: String,
    pub ref_annotation_id: Option<String>,
    pub before_summary: String,
    pub after_summary: String,
    pub state_rev: u64,
}

struct PortWorker {
    endpoint_id: String,
    device_id: String,
    channels: Vec<String>,
    device_cfg: DeviceConfig,
    port_cfg: PortConfig,
    roots: DiscoveryRoots,
    factory: Arc<dyn TransportFactory>,
    transport: Arc<Mutex<Box<dyn Transport + Send>>>,
    writer: Arc<WriteQueue>,
    ring: Arc<Mutex<RamRing>>,
    store: Arc<SptStore>,
    state: StateActor,
    decoder: Arc<Mutex<StreamDecoder>>,
    sampler: Arc<Mutex<SamplingTracker>>,
    stats: Arc<PortCounters>,
    microlink: Option<Arc<Mutex<MicrolinkReplPreset>>>,
    probe_arbiters: Arc<Mutex<HashMap<String, Arc<ProbeArbiter>>>>,
    probe_backends: Arc<Mutex<HashMap<String, Arc<dyn ProbeBackend>>>>,
    clock: Arc<SessionClock>,
    known_channels: Mutex<HashSet<String>>,
    shutdown: Arc<AtomicBool>,
}

impl PortWorker {
    fn resolve_worker_path(&self) -> Result<String, BenchError> {
        if let Some(p) = &self.port_cfg.path {
            return Ok(p.clone());
        }
        if let Some(p) = &self.device_cfg.bind.path {
            if self.device_cfg.ports.len() == 1 {
                return Ok(p.clone());
            }
        }
        let resolved = resolve_device_port_paths(&self.roots, &self.device_cfg);
        resolved
            .into_iter()
            .find(|(pid, _)| pid == &self.port_cfg.port_id)
            .map(|(_, r)| r)
            .unwrap_or_else(|| {
                Err(BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("port `{}` was not resolved", self.port_cfg.port_id),
                    "Run `emb doctor` and verify the device bind in workspace.toml.",
                ))
            })
    }

    fn try_connect(&self) -> Result<(), BenchError> {
        let path = self.resolve_worker_path()?;
        let new_transport = self.factory.open(&path, &self.port_cfg)?;
        let mut guard = self.transport.lock().map_err(|_| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                "transport lock poisoned",
                "Restart the daemon.",
            )
        })?;
        let mut old = std::mem::replace(&mut *guard, new_transport);
        old.close();
        Ok(())
    }

    fn disconnect(&self) {
        if let Ok(mut guard) = self.transport.lock() {
            let mut old = std::mem::replace(
                &mut *guard,
                Box::new(NullTransport) as Box<dyn Transport + Send>,
            );
            old.close();
        }
    }

    fn send_commands(&self, cmds: Vec<String>, now_ns: i64) {
        for cmd in cmds {
            let mut payload = cmd.into_bytes();
            payload.push(b'\n');
            let _ = self.writer.enqueue_async(payload.clone());
            let event = RawEvent {
                endpoint_id: EndpointId(self.endpoint_id.clone()),
                ts_ns: now_ns,
                dir: Direction::Tx,
                payload,
                flags: 0,
            };
            if let Ok(mut ring) = self.ring.lock() {
                ring.push_event(event.clone());
            }
            let _ = self.store.append_event(event);
        }
    }

    fn process_chunk(&self, chunk: DecodedChunk, now_ns: i64) {
        if let Ok(mut s) = self.sampler.lock() {
            if chunk.dirty_frames > 0 {
                s.record_dirty_frames(chunk.dirty_frames);
            }
            if chunk.reset_dropped > 0 {
                s.record_reset_dropped(chunk.reset_dropped);
            }
            for _ in &chunk.frames {
                s.record_frame(now_ns);
            }
            if !chunk.named_values.is_empty() {
                s.record_frame(now_ns);
            }
        }

        let ep = EndpointId(self.endpoint_id.clone());
        let mut persisted_samples: Vec<SamplePoint> = Vec::new();
        {
            let Ok(mut ring) = self.ring.lock() else {
                return;
            };
            for frame in &chunk.frames {
                ring.push_samples(&self.endpoint_id, &self.channels, frame, now_ns);
                for (idx, value) in frame.iter().enumerate() {
                    let channel_id = self
                        .channels
                        .get(idx)
                        .cloned()
                        .unwrap_or_else(|| format!("ch{idx}"));
                    persisted_samples.push(SamplePoint {
                        endpoint_id: ep.clone(),
                        channel_id,
                        ts_ns: now_ns,
                        value: *value as f64,
                        flags: 0,
                    });
                }
            }
            if !chunk.named_values.is_empty() {
                for (k, v) in &chunk.named_values {
                    let sp = SamplePoint {
                        endpoint_id: ep.clone(),
                        channel_id: k.clone(),
                        ts_ns: now_ns,
                        value: *v,
                        flags: 0,
                    };
                    ring.push_sample(sp.clone());
                    persisted_samples.push(sp);
                }
            }
            let mut sync_anchors = Vec::new();
            let host_ts_ns = host_epoch_ns();
            for line in &chunk.lines {
                if let Some(mut anchor) = sync_align::parse_rtt_sync_line(line) {
                    anchor.host_ts_ns = Some(host_ts_ns);
                    ring.push_sync_anchor(anchor);
                    sync_anchors.push(anchor);
                } else {
                    ring.push_log(&self.endpoint_id, now_ns, line.clone());
                }
            }
            drop(ring);
            // Persist `@SYNC` anchors so offline re-alignment still works after a
            // daemon restart (the RAM ring is empty for a fresh process).
            for anchor in &sync_anchors {
                let _ = self.store.meta().insert_sync_anchor(
                    &self.device_id,
                    anchor.seq,
                    anchor.mcu_us,
                    host_ts_ns,
                );
            }
            // Register dynamically discovered channels (KV keys / extra CSV
            // columns) in meta.sqlite so offline spectrum lookups can resolve
            // them after a restart even with an empty RAM ring.
            let mut new_channels: Vec<String> = Vec::new();
            if let Ok(mut known) = self.known_channels.lock() {
                for s in &persisted_samples {
                    if known.insert(s.channel_id.clone()) {
                        new_channels.push(s.channel_id.clone());
                    }
                }
            }
            for ch in new_channels {
                let _ = self.store.meta().upsert_channel(&self.endpoint_id, &ch, None);
            }
        }
        self.stats.record_parsed(
            persisted_samples.len(),
            chunk.dirty_frames.saturating_add(chunk.reset_dropped),
        );
        if !persisted_samples.is_empty() {
            let _ = self.store.append_samples(&persisted_samples);
        }
    }

    fn run_serial(self) {
        let mut connected = false;
        let mut attempt = 0u32;
        let mut buf = [0u8; 4096];
        let mut last_connect_error: Option<String> = None;
        let policy = ReconnectPolicy::default();
        while !self.shutdown.load(Ordering::SeqCst) {
            match self.state.admin_intent(&self.endpoint_id) {
                Some(AdminIntent::PausedByHuman) | Some(AdminIntent::ReleasedToExternal) => {
                    if connected {
                        self.disconnect();
                        connected = false;
                    }
                    if self.state.actual_state(&self.endpoint_id) != Some(ActualState::Offline) {
                        self.state
                            .set_actual_state(&self.endpoint_id, ActualState::Offline);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                _ => {}
            }
            if self.state.actual_state(&self.endpoint_id) == Some(ActualState::SuspendedByFlash) {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            if connected
                && self.state.actual_state(&self.endpoint_id) != Some(ActualState::Connected)
            {
                // E.g. a fast release_probe/reattach flip where the worker never
                // observed the intermediate ReleasedToExternal state.
                self.state
                    .set_actual_state(&self.endpoint_id, ActualState::Connected);
            }
            if !connected {
                match self.try_connect() {
                    Ok(()) => {
                        connected = true;
                        attempt = 0;
                        if last_connect_error.take().is_some() {
                            if let Ok(mut ring) = self.ring.lock() {
                                ring.push_log(
                                    &self.endpoint_id,
                                    self.clock.now_ns(),
                                    "port connected",
                                );
                            }
                        }
                        if self.microlink.is_some() {
                            // MicroLink's MicroPython REPL does not emit its `>>>`
                            // prompt on connect; a bare newline wakes it so the
                            // preset can auto-init without manual TX.
                            let now = self.clock.now_ns();
                            let payload = b"\n".to_vec();
                            let _ = self.writer.enqueue_async(payload.clone());
                            let event = RawEvent {
                                endpoint_id: EndpointId(self.endpoint_id.clone()),
                                ts_ns: now,
                                dir: Direction::Tx,
                                payload,
                                flags: 0,
                            };
                            if let Ok(mut ring) = self.ring.lock() {
                                ring.push_event(event.clone());
                            }
                            let _ = self.store.append_event(event);
                        }
                        if self.state.actual_state(&self.endpoint_id)
                            != Some(ActualState::SuspendedByFlash)
                        {
                            self.state
                                .set_actual_state(&self.endpoint_id, ActualState::Connected);
                        }
                    }
                    Err(e) => {
                        if last_connect_error.as_deref() != Some(e.detail.as_str()) {
                            if let Ok(mut ring) = self.ring.lock() {
                                ring.push_log(
                                    &self.endpoint_id,
                                    self.clock.now_ns(),
                                    format!("WARN: port open failed: {}", e.detail),
                                );
                            }
                            last_connect_error = Some(e.detail.clone());
                        }
                        self.state
                            .set_actual_state(&self.endpoint_id, ActualState::Offline);
                        let delay = policy.delay(attempt);
                        attempt = attempt.saturating_add(1);
                        std::thread::sleep(delay);
                        continue;
                    }
                }
            }
            let read_res = {
                let mut guard = match self.transport.lock() {
                    Ok(g) => g,
                    Err(_) => {
                        connected = false;
                        continue;
                    }
                };
                guard.read_chunk(&mut buf)
            };
            match read_res {
                Ok(0) => {
                    let now = self.clock.now_ns();
                    let chunk = match self.decoder.lock() {
                        Ok(mut d) => d.flush_idle(now),
                        Err(_) => continue,
                    };
                    self.process_chunk(chunk, now);
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok(n) => {
                    let now = self.clock.now_ns();
                    self.stats.record_rx(n, now);
                    let bytes = buf[..n].to_vec();
                    let event = RawEvent {
                        endpoint_id: EndpointId(self.endpoint_id.clone()),
                        ts_ns: now,
                        dir: Direction::Rx,
                        payload: bytes.clone(),
                        flags: 0,
                    };
                    if let Ok(mut ring) = self.ring.lock() {
                        ring.push_event(event.clone());
                    }
                    let _ = self.store.append_event(event);
                    let chunk = match self.decoder.lock() {
                        Ok(mut d) => d.feed(&bytes, now),
                        Err(_) => continue,
                    };
                    self.process_chunk(chunk, now);
                    if let Some(ml) = &self.microlink {
                        let cmds = match ml.lock() {
                            Ok(mut p) => p.feed(&bytes),
                            Err(_) => Vec::new(),
                        };
                        if !cmds.is_empty() {
                            self.send_commands(cmds, now);
                        }
                    }
                }
                Err(e) => {
                    if last_connect_error.as_deref() != Some(e.detail.as_str()) {
                        if let Ok(mut ring) = self.ring.lock() {
                            ring.push_log(
                                &self.endpoint_id,
                                self.clock.now_ns(),
                                format!("WARN: port read failed: {}", e.detail),
                            );
                        }
                        last_connect_error = Some(e.detail.clone());
                    }
                    self.disconnect();
                    connected = false;
                    self.state
                        .set_actual_state(&self.endpoint_id, ActualState::Error);
                    let delay = policy.delay(attempt);
                    attempt = attempt.saturating_add(1);
                    std::thread::sleep(delay);
                }
            }
        }
    }

    fn run_probe(self) {
        let mut last_error: Option<String> = None;
        while !self.shutdown.load(Ordering::SeqCst) {
            match self.state.admin_intent(&self.endpoint_id) {
                Some(AdminIntent::PausedByHuman) | Some(AdminIntent::ReleasedToExternal) => {
                    if self.state.actual_state(&self.endpoint_id) != Some(ActualState::Offline) {
                        self.state
                            .set_actual_state(&self.endpoint_id, ActualState::Offline);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                _ => {}
            }
            if self.state.actual_state(&self.endpoint_id) == Some(ActualState::SuspendedByFlash) {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let backend = match self.probe_backends.lock() {
                Ok(map) => map.get(&self.device_id).cloned(),
                Err(_) => None,
            };
            let Some(backend) = backend else {
                if self.state.actual_state(&self.endpoint_id) != Some(ActualState::Offline) {
                    self.state
                        .set_actual_state(&self.endpoint_id, ActualState::Offline);
                }
                std::thread::sleep(Duration::from_millis(20));
                continue;
            };
            let arbiter = {
                let mut map = match self.probe_arbiters.lock() {
                    Ok(m) => m,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                };
                map.entry(self.device_id.clone())
                    .or_insert_with(|| Arc::new(ProbeArbiter::new(self.device_id.clone())))
                    .clone()
            };
            let res = {
                let _guard = arbiter.begin_read();
                if self.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                backend.rtt_read(Duration::from_millis(10))
            };
            match res {
                Ok(bytes) if !bytes.is_empty() => {
                    last_error = None;
                    if self.state.actual_state(&self.endpoint_id)
                        != Some(ActualState::SuspendedByFlash)
                    {
                        self.state
                            .set_actual_state(&self.endpoint_id, ActualState::Connected);
                    }
                    let now = self.clock.now_ns();
                    self.stats.record_rx(bytes.len(), now);
                    let event = RawEvent {
                        endpoint_id: EndpointId(self.endpoint_id.clone()),
                        ts_ns: now,
                        dir: Direction::Rx,
                        payload: bytes.clone(),
                        flags: 0,
                    };
                    if let Ok(mut ring) = self.ring.lock() {
                        ring.push_event(event.clone());
                    }
                    let _ = self.store.append_event(event);
                    let chunk = match self.decoder.lock() {
                        Ok(mut d) => d.feed(&bytes, now),
                        Err(_) => continue,
                    };
                    self.process_chunk(chunk, now);
                }
                Ok(_) => {
                    last_error = None;
                    if self.state.actual_state(&self.endpoint_id) != Some(ActualState::Connected)
                        && self.state.actual_state(&self.endpoint_id)
                            != Some(ActualState::SuspendedByFlash)
                    {
                        self.state
                            .set_actual_state(&self.endpoint_id, ActualState::Connected);
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => {
                    if last_error.as_deref() != Some(e.detail.as_str()) {
                        if let Ok(mut ring) = self.ring.lock() {
                            ring.push_log(
                                &self.endpoint_id,
                                self.clock.now_ns(),
                                format!("WARN: probe failed: {}", e.detail),
                            );
                        }
                        last_error = Some(e.detail.clone());
                    }
                    self.state
                        .set_actual_state(&self.endpoint_id, ActualState::Error);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }
}

fn invalid_param(detail: &str) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        detail,
        "Run `emb --help` to check command parameters and retry.",
    )
}

fn endpoint_signatures(cfg: &WorkspaceConfig) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for dev in &cfg.devices {
        for port in &dev.ports {
            let ep = format!("{}.{}", dev.id, port.port_id);
            let sig = serde_json::to_string(&(&dev.bind, &dev.elf_path, port)).unwrap_or_default();
            out.insert(ep, sig);
        }
    }
    out
}

/// Scan USB serial devices into the JSON shape returned by `emb ctl scan`.
pub fn scan_devices_json(roots: &DiscoveryRoots) -> Value {
    let devices = discover_devices(roots);
    json!({
        "devices": devices.iter().map(|d| json!({
            "key": d.key,
            "usb_serial": d.usb_serial,
            "by_path": d.by_path,
            "vid": d.vid,
            "pid": d.pid,
            "dual_com_probe": d.is_dual_com_probe(),
            "ports": d.ports.iter().map(|p| json!({
                "tty": p.tty_name,
                "dev_path": p.dev_path,
                "by_id": p.by_id,
                "by_path": p.by_path,
                "interface_num": p.interface_num,
                "interface_desc": p.interface_desc,
                "usb_serial": p.usb_serial,
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "count": devices.len(),
    })
}

pub struct WorkspaceRuntime {
    pub workspace_path: PathBuf,
    config: Mutex<WorkspaceConfig>,
    clock: Arc<SessionClock>,
    pub state: StateActor,
    auth: Mutex<AuthGuard>,
    ring: Arc<Mutex<RamRing>>,
    store: Arc<SptStore>,
    ports: Mutex<HashMap<String, Arc<PortRuntime>>>,
    workers: Mutex<Vec<WorkerHandle>>,
    probe_arbiters: Arc<Mutex<HashMap<String, Arc<ProbeArbiter>>>>,
    probe_backends: Arc<Mutex<HashMap<String, Arc<dyn ProbeBackend>>>>,
    symbols: Mutex<HashMap<String, ElfSymbolTable>>,
    resolved_watches: Mutex<HashMap<String, Vec<ResolvedWatchSymbol>>>,
    action_log: Mutex<Vec<ActionRecord>>,
    sync_status: Mutex<HashMap<String, SyncStatus>>,
    logic_capture_lock: Mutex<()>,
    logic_watch: Mutex<Option<LogicWatchHandle>>,
    logic_watch_pause: AtomicBool,
    logic_watch_captures: AtomicU64,
    logic_watch_last_ts_ns: AtomicI64,
    logic_explicit_capture: AtomicBool,
    next_act_id: AtomicU64,
    next_ann_id: AtomicU64,
    discovery_roots: DiscoveryRoots,
    transport_factory: Arc<dyn TransportFactory>,
}

impl WorkspaceRuntime {
    pub fn open(workspace_path: PathBuf) -> Result<Arc<Self>, BenchError> {
        Self::open_with_roots(workspace_path, DiscoveryRoots::system())
    }

    pub fn open_with_roots(
        workspace_path: PathBuf,
        roots: DiscoveryRoots,
    ) -> Result<Arc<Self>, BenchError> {
        Self::open_internal(workspace_path, roots, Arc::new(SerialTransportFactory))
    }

    pub fn open_internal(
        workspace_path: PathBuf,
        roots: DiscoveryRoots,
        factory: Arc<dyn TransportFactory>,
    ) -> Result<Arc<Self>, BenchError> {
        let workspace_path = normalize_workspace_path(&workspace_path);
        if !workspace_path.is_file() {
            return Err(workspace_not_found(
                &workspace_path,
                format!("workspace.toml not found at {}", workspace_path.display()),
            ));
        }
        let cfg = load_workspace_file(&workspace_path)?;
        let retention_ns = (cfg.recording.ram_ring_minutes.max(1) as i64) * 60 * 1_000_000_000;
        let spt_cfg = SptConfig {
            mode: match cfg.recording.mode.as_str() {
                "full" => SptRecordingMode::Full,
                _ => SptRecordingMode::Ring,
            },
            ring_max_minutes: cfg.recording.ring_max_minutes,
            ring_max_gb: cfg.recording.ring_max_gb,
            disk_free_floor_gb: cfg.recording.disk_free_floor_gb,
            ..SptConfig::default()
        };
        let store = Arc::new(SptStore::open(
            spt_dir_for_workspace(&workspace_path),
            spt_cfg,
        )?);
        let started_at_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let session_id = format!(
            "session-{}-{}",
            std::process::id(),
            started_at_ns
        );
        store.meta().upsert_session(
            &session_id,
            started_at_ns,
            &cfg.recording.mode,
            &workspace_path.to_string_lossy(),
        )?;
        // Keep act_id unique across daemon restarts so action_log history is
        // append-only and never overwritten by a fresh `act-1`.
        let prior_acts = store
            .meta()
            .list_action_log()
            .unwrap_or_default()
            .iter()
            .filter_map(|r| r.act_id.strip_prefix("act-").and_then(|s| s.parse::<u64>().ok()))
            .max()
            .unwrap_or(0);
        for dev in &cfg.devices {
            store.upsert_device(
                &dev.id,
                dev.display_alias(),
                dev.role.as_deref(),
                dev.note.as_deref(),
            )?;
            for port in &dev.ports {
                let ep = format!("{}.{}", dev.id, port.port_id);
                let chans: Vec<String> = if !port.watch_symbols.is_empty() {
                    port.watch_symbols.iter().map(|w| w.name.clone()).collect()
                } else {
                    (0..port.channel_count()).map(|i| format!("ch{i}")).collect()
                };
                for ch in chans {
                    store.meta().upsert_channel(&ep, &ch, None)?;
                }
            }
        }
        // Hydrate persisted `@SYNC` anchors into the RAM ring so offline
        // alignment (import_vcd/import_csv) works right after a restart.
        let hydrated_ring = {
            let mut ring = RamRing::new(retention_ns);
            for dev in &cfg.devices {
                if let Ok(rows) = store.meta().list_recent_sync_anchors(&dev.id, 300) {
                    for row in rows {
                        ring.push_sync_anchor(sync_align::RttSyncAnchor {
                            seq: row.seq,
                            mcu_us: row.mcu_us,
                            host_ts_ns: Some(row.host_ts_ns),
                        });
                    }
                }
            }
            ring
        };
        let rt = Arc::new(Self {
            workspace_path: workspace_path.clone(),
            config: Mutex::new(cfg),
            clock: Arc::new(SessionClock::new()),
            state: StateActor::new(workspace_path.to_string_lossy().to_string()),
            auth: Mutex::new(AuthGuard::default()),
            ring: Arc::new(Mutex::new(hydrated_ring)),
            store,
            ports: Mutex::new(HashMap::new()),
            workers: Mutex::new(Vec::new()),
            probe_arbiters: Arc::new(Mutex::new(HashMap::new())),
            probe_backends: Arc::new(Mutex::new(HashMap::new())),
            symbols: Mutex::new(HashMap::new()),
            resolved_watches: Mutex::new(HashMap::new()),
            action_log: Mutex::new(Vec::new()),
            sync_status: Mutex::new(HashMap::new()),
            logic_capture_lock: Mutex::new(()),
            logic_watch: Mutex::new(None),
            logic_watch_pause: AtomicBool::new(false),
            logic_watch_captures: AtomicU64::new(0),
            logic_watch_last_ts_ns: AtomicI64::new(0),
            logic_explicit_capture: AtomicBool::new(false),
            next_act_id: AtomicU64::new(prior_acts),
            next_ann_id: AtomicU64::new(0),
            discovery_roots: roots,
            transport_factory: factory,
        });
        // Clean up stale capture artifacts left behind by a hard-killed (kill -9)
        // daemon: the in-flight LogicCaptureGuard never ran its Drop.
        let tmp_dir = rt.store.dir().join("logic_tmp");
        if let Ok(entries) = std::fs::read_dir(&tmp_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if name.ends_with(".vcd") || name.ends_with(".stderr.log") {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
        rt.start_all();
        rt.start_logic_watch();
        Ok(rt)
    }

    fn start_all(&self) {
        let cfg = self.config.lock().unwrap().clone();
        for dev in &cfg.devices {
            if let Some(elf) = &dev.elf_path {
                let path = resolve_relative(&self.workspace_path, elf);
                if let Err(e) = self.reload_symbols(dev, &path) {
                    let ep = format!("{}.elf", dev.id);
                    self.ring.lock().unwrap().push_log(
                        &ep,
                        self.clock.now_ns(),
                        format!("WARN: failed to load ELF {}: {}", path.display(), e.detail),
                    );
                }
            }
            for port in &dev.ports {
                self.start_port(dev, port);
            }
        }
    }

    fn start_port(&self, dev: &DeviceConfig, port: &PortConfig) {
        let endpoint_id = format!("{}.{}", dev.id, port.port_id);
        self.state
            .ensure_port(endpoint_id.clone(), ActualState::Offline);
        let parser = ParserKind::from_name(port.parser_name()).unwrap_or(ParserKind::RawText);
        let channels: Vec<String> = if !port.watch_symbols.is_empty() {
            port.watch_symbols.iter().map(|w| w.name.clone()).collect()
        } else {
            (0..port.channel_count()).map(|i| format!("ch{i}")).collect()
        };
        let idle_ns = port
            .framing
            .as_ref()
            .and_then(|f| f.idle_ms)
            .unwrap_or(20) as i64
            * 1_000_000;
        let decoder = Arc::new(Mutex::new(StreamDecoder::new(
            parser,
            port.channel_count(),
            idle_ns,
        )));
        let sampler = Arc::new(Mutex::new(SamplingTracker::new(port.nominal_hz, false)));
        let transport: Arc<Mutex<Box<dyn Transport + Send>>> =
            Arc::new(Mutex::new(Box::new(NullTransport)));
        let writer = Arc::new(WriteQueue::spawn(transport.clone()));
        let microlink = if port.kind == "microlink_repl" {
            Some(Arc::new(Mutex::new(MicrolinkReplPreset::new(
                port.auto_init_mode.as_deref(),
                &channels,
            ))))
        } else {
            None
        };
        let stats = Arc::new(PortCounters::default());
        let rt = Arc::new(PortRuntime {
            endpoint_id: endpoint_id.clone(),
            device_id: dev.id.clone(),
            port_id: port.port_id.clone(),
            kind: port.kind.clone(),
            parser,
            channels: channels.clone(),
            nominal_hz: port.nominal_hz,
            transport: transport.clone(),
            writer: writer.clone(),
            decoder: decoder.clone(),
            sampler: sampler.clone(),
            stats: stats.clone(),
            microlink: microlink.clone(),
        });
        self.ports
            .lock()
            .unwrap()
            .insert(endpoint_id.clone(), rt);
        let worker_shutdown = Arc::new(AtomicBool::new(false));
        let worker = PortWorker {
            endpoint_id: endpoint_id.clone(),
            device_id: dev.id.clone(),
            channels: channels.clone(),
            device_cfg: dev.clone(),
            port_cfg: port.clone(),
            roots: self.discovery_roots.clone(),
            factory: self.transport_factory.clone(),
            transport,
            writer,
            ring: self.ring.clone(),
            store: self.store.clone(),
            state: self.state.clone(),
            decoder,
            sampler,
            stats,
            microlink,
            probe_arbiters: self.probe_arbiters.clone(),
            probe_backends: self.probe_backends.clone(),
            clock: self.clock.clone(),
            known_channels: Mutex::new(channels.into_iter().collect()),
            shutdown: worker_shutdown.clone(),
        };
        let is_probe = port.kind == "rtt_swd";
        if is_probe {
            // Register the auto-selected backend before the probe worker starts
            // looking for it in the shared map.
            let _ = self.backend_for(&dev.id);
        }
        let handle = std::thread::Builder::new()
            .name(format!("emb-port-{endpoint_id}"))
            .spawn(move || {
                if is_probe {
                    worker.run_probe();
                } else {
                    worker.run_serial();
                }
            })
            .ok();
        if let Some(join) = handle {
            self.workers.lock().unwrap().push(WorkerHandle {
                endpoint_id,
                shutdown: worker_shutdown,
                join: Some(join),
            });
        }
    }

    fn stop_endpoints(&self, endpoints: &HashSet<String>) {
        let removed: Vec<WorkerHandle> = {
            let mut workers = self.workers.lock().unwrap();
            let mut keep = Vec::new();
            let mut removed = Vec::new();
            for h in workers.drain(..) {
                if endpoints.contains(&h.endpoint_id) {
                    removed.push(h);
                } else {
                    keep.push(h);
                }
            }
            *workers = keep;
            removed
        };
        for mut h in removed {
            h.shutdown.store(true, Ordering::SeqCst);
            if let Some(join) = h.join.take() {
                let _ = join.join();
            }
        }
        let mut ports = self.ports.lock().unwrap();
        for ep in endpoints {
            ports.remove(ep);
            self.state.remove_port(ep);
        }
    }

    pub fn shutdown(&self) {
        self.stop_logic_watch();
        let handles: Vec<WorkerHandle> = {
            let mut w = self.workers.lock().unwrap();
            w.drain(..).collect()
        };
        for mut h in handles {
            h.shutdown.store(true, Ordering::SeqCst);
            if let Some(join) = h.join.take() {
                let _ = join.join();
            }
        }
        let _ = self.store.flush();
        self.ports.lock().unwrap().clear();
    }

    pub fn flush_storage(&self) -> Result<storage::FlushStats, BenchError> {
        self.store.flush()
    }

    pub fn sql(&self, sql: &str, limit: usize) -> Result<storage::SqlResult, BenchError> {
        self.store.query_sql(sql, Some(limit))
    }

    pub fn spectrum(&self, params: &SpectrumParams) -> Result<dsp::SpectrumReport, BenchError> {
        let port = self
            .ports
            .lock()
            .unwrap()
            .get(&params.endpoint_id)
            .cloned()
            .ok_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("unknown endpoint `{}`", params.endpoint_id),
                    "Run `emb observe` to list configured endpoints, or check workspace.toml.",
                )
            })?;
        let channel = params.channel_id.clone();
        let meta_channels: Vec<String> = self
            .store
            .meta()
            .list_channels()
            .unwrap_or_default()
            .into_iter()
            .filter(|c| c.endpoint_id == params.endpoint_id)
            .map(|c| c.channel_id)
            .collect();
        let ring_channels: Vec<String> = {
            let ring = self.ring.lock().unwrap();
            ring.channel_ids(&params.endpoint_id)
        };
        let mut spt_channels: Vec<String> = Vec::new();
        let mut known_channel = port.channels.iter().any(|c| c == &channel)
            || ring_channels.iter().any(|c| c == &channel)
            || meta_channels.iter().any(|c| c == &channel);
        if !known_channel {
            spt_channels = self
                .store
                .discover_channels_in_spt(&params.endpoint_id)
                .unwrap_or_default();
            known_channel = spt_channels.iter().any(|c| c == &channel);
        }
        if !known_channel {
            let mut available: Vec<String> = port.channels.clone();
            for c in ring_channels
                .iter()
                .chain(meta_channels.iter())
                .chain(spt_channels.iter())
            {
                if !available.iter().any(|x| x == c) {
                    available.push(c.clone());
                }
            }
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!(
                    "unknown channel `{}` for endpoint `{}`",
                    channel, params.endpoint_id
                ),
                format!("Available channels: {}", available.join(", ")),
            ));
        }
        let window_sec = params
            .window_sec
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(2.0)
            .clamp(0.01, 300.0);
        let top_n = params.top_n.unwrap_or(5).clamp(1, 20) as usize;
        let now_ns = self.clock.now_ns();
        let window_ns = (window_sec * 1e9) as i64;
        let mut source = "ring";
        let mut pts = {
            let ring = self.ring.lock().unwrap();
            ring.recent_samples(&params.endpoint_id, &channel, window_ns, now_ns)
        };
        let mut quality = port.sampler.lock().unwrap().quality();
        let ring_count = pts.len();
        if pts.len() < 8 {
            // RAM ring is empty/short (e.g. after daemon restart or hardware
            // disconnect): fall back to the latest persisted `.spt` samples and
            // re-derive quality from their real timestamps.
            if let Ok(spt_pts) = self.store.recent_samples_from_spt(
                &params.endpoint_id,
                &channel,
                window_ns,
                65536,
            ) {
                if spt_pts.len() >= 8 {
                    let arrivals: Vec<i64> = spt_pts.iter().map(|p| p.ts_ns).collect();
                    let tracker = SamplingTracker::from_arrival_ns(
                        port.nominal_hz,
                        false,
                        &arrivals,
                    );
                    quality = tracker.quality();
                    pts = spt_pts;
                    source = "spt";
                }
            }
        }
        if pts.len() < 8 {
            let spt_count = if source == "spt" { pts.len() } else { 0 };
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!(
                    "not enough samples for spectral analysis on {}/{} (ring {}, .spt {}, need >= 8)",
                    params.endpoint_id,
                    channel,
                    ring_count,
                    spt_count
                ),
                "Wait for more samples, increase --window-sec, or check persisted .spt history via emb sql/export.",
            ));
        }
        if source == "ring" && !(quality.effective_hz.is_finite() && quality.effective_hz > 0.0) {
            let first = pts.first().map(|p| p.ts_ns).unwrap_or(0);
            let last = pts.last().map(|p| p.ts_ns).unwrap_or(0);
            if pts.len() > 1 && last > first {
                quality.effective_hz = (pts.len() - 1) as f64 / ((last - first) as f64 / 1e9);
            }
        }
        let samples: Vec<f32> = pts.iter().map(|p| p.value as f32).collect();
        let start_ts_ns = pts.first().map(|p| p.ts_ns).unwrap_or(0);
        let req = dsp::SpectrumRequest {
            samples,
            quality,
            top_n,
            start_ts_ns,
            filter: params.filter.clone(),
        };
        let mut report = dsp::analyze_spectrum(&req).map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("spectrum analysis failed: {e}"),
                "Check that the channel has enough samples and a measurable effective_hz; inspect sampling_quality.",
            )
        })?;
        report.source = Some(source.to_string());
        Ok(report)
    }

    /// Extract `@SYNC` anchors from UART text decoded out of the same logic
    /// capture (e.g. D1=UART_TX). These anchors share the capture's timebase and
    /// current MCU boot, unlike anchors persisted from an earlier session.
    fn anchors_from_capture_uart(
        &self,
        import: &storage::DigitalImport,
    ) -> Vec<sync_align::RttSyncAnchor> {
        let mut bits: HashMap<String, u8> = HashMap::new();
        for (bit, name) in &import.signals {
            bits.insert(name.clone(), *bit);
        }
        let raw: Vec<(i64, u64)> = import
            .transitions
            .iter()
            .map(|t| (t.ts_ns, t.mask))
            .collect();
        let frames = pipeline::protocol::decode_uart(&raw, &bits);
        if frames.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut line = String::new();
        for frame in frames {
            for &b in &frame.bytes {
                if b == b'\n' {
                    if let Some(a) = sync_align::parse_rtt_sync_line(&line) {
                        out.push(a);
                    }
                    line.clear();
                } else if b != b'\r' {
                    line.push(b as char);
                }
            }
        }
        if !line.is_empty() {
            if let Some(a) = sync_align::parse_rtt_sync_line(&line) {
                out.push(a);
            }
        }
        out
    }

    fn try_hw_sync(
        &self,
        import: &storage::DigitalImport,
        sample_rate_hz: f64,
    ) -> Option<SyncAlignmentResult> {
        if !(sample_rate_hz.is_finite() && sample_rate_hz > 0.0) {
            return None;
        }
        let Some(sync_bit) = import
            .signals
            .iter()
            .find(|(_, n)| {
                let u = n.to_ascii_uppercase();
                u.contains("SYNC") || u == "D7"
            })
            .map(|(b, _)| *b)
            .or_else(|| import.signals.iter().find(|(b, _)| *b == 7).map(|(b, _)| *b))
        else {
            return Some(SyncAlignmentResult::FallbackAsof {
                reason_code: "NO_SYNC_PULSE".into(),
                suggested_action:
                    "在 [logic_capture] channels 中将同步通道命名为 SYNC（或用 D7）并共地".into(),
                detail: "抓包通道中未找到 SYNC 通道，已降级为 Stage 2 ASOF JOIN".into(),
            });
        };
        let raw: Vec<(i64, u64)> = import
            .transitions
            .iter()
            .map(|t| (t.ts_ns, t.mask))
            .collect();
        let pulses = sync_align::extract_pulses_from_transitions(&raw, sync_bit, sample_rate_hz);
        // Preferred: self-describing SYNC frames on the sync line alone (40 us
        // preamble + 32-bit MCU microsecond value encoded as 5/20 us pulses).
        // No UART/RTT text is needed; update sync health from these frames and
        // return immediately.
        if let Some(result) = sync_align::align_sync_frames(&pulses, sample_rate_hz) {
            return Some(result);
        }
        // Legacy protocol: 4-beat 5/20 us pulses carry no timestamp, so pair them
        // with `@SYNC seq/us` anchors. Prefer anchors decoded from the same
        // capture's UART TX so stale anchors from an earlier boot cannot inflate
        // the OLS residual into RESIDUAL_EXCEEDED.
        let fresh = self.anchors_from_capture_uart(import);
        let anchors = if !fresh.is_empty() {
            let now_host = host_epoch_ns();
            {
                let mut ring = self.ring.lock().unwrap();
                for mut a in fresh.clone() {
                    a.host_ts_ns = Some(now_host);
                    ring.push_sync_anchor(a);
                }
            }
            for a in &fresh {
                let _ = self
                    .store
                    .meta()
                    .insert_sync_anchor(&import.device_id, a.seq, a.mcu_us, now_host);
            }
            sync_align::window_sync_anchors(&fresh, 300)
        } else {
            let mut anchors = self.ring.lock().unwrap().sync_anchors();
            if anchors.len() < 2 {
                if let Ok(rows) = self.store.meta().list_recent_sync_anchors(&import.device_id, 300) {
                    anchors = rows
                        .into_iter()
                        .map(|r| sync_align::RttSyncAnchor {
                            seq: r.seq,
                            mcu_us: r.mcu_us,
                            host_ts_ns: Some(r.host_ts_ns),
                        })
                        .collect();
                }
            }
            // Only the most recent time window / 300 anchors participate in the
            // fit: stale history from an earlier MCU boot must not be mixed into
            // the OLS pairing.
            sync_align::window_sync_anchors(&anchors, 300)
        };
        Some(sync_align::align_sync_with_rtt(&pulses, &anchors, sample_rate_hz))
    }

    fn ingest_digital_import_with_sync(
        &self,
        import: &storage::DigitalImport,
        anchor_ns: i64,
        time_offset_ns: i64,
        time_scale: f64,
        sample_rate_hz: Option<f64>,
        spi_mode: Option<u8>,
    ) -> Result<
        (
            storage::DigitalImportStats,
            pipeline::protocol::ProtocolDecode,
            i64,
            i64,
            f64,
        ),
        BenchError,
    > {
        let mut anchor_ns = anchor_ns;
        let mut time_offset_ns = time_offset_ns;
        let mut time_scale = time_scale;
        let mut synced_import: Option<storage::DigitalImport> = None;

        if let Some(fs) = sample_rate_hz {
            if let Some(result) = self.try_hw_sync(import, fs) {
                let status = SyncStatus::from_result(&result);
                self.sync_status
                    .lock()
                    .unwrap()
                    .insert(import.device_id.clone(), status);
                if let SyncAlignmentResult::Synced {
                    offset_us,
                    time_scale_us_per_sample,
                    ..
                } = &result
                {
                    let mut remapped = import.clone();
                    for t in &mut remapped.transitions {
                        let idx = ((t.ts_ns.max(0) as f64) * fs / 1e9).round() as u64;
                        let mcu_us = offset_us + time_scale_us_per_sample * idx as f64;
                        t.ts_ns = (mcu_us * 1000.0).round() as i64;
                    }
                    remapped.start_ts_ns = remapped
                        .transitions
                        .iter()
                        .map(|t| t.ts_ns)
                        .min()
                        .unwrap_or(0);
                    remapped.end_ts_ns = remapped
                        .transitions
                        .iter()
                        .map(|t| t.ts_ns)
                        .max()
                        .unwrap_or(remapped.start_ts_ns);
                    anchor_ns = 0;
                    time_offset_ns = 0;
                    time_scale = 1.0;
                    synced_import = Some(remapped);
                }
            }
        }
        let effective = synced_import.as_ref().unwrap_or(import);
        let stats = self
            .store
            .import_digital(effective, anchor_ns, time_offset_ns, time_scale)?;
        let aligned: Vec<(i64, u64)> = effective
            .transitions
            .iter()
            .map(|t| {
                (
                    align_ts(t.ts_ns, anchor_ns, time_offset_ns, time_scale),
                    t.mask,
                )
            })
            .collect();
        {
            let mut ring = self.ring.lock().unwrap();
            ring.push_digital_batch(&effective.device_id, effective.bank_id, &aligned);
        }
        let mut bits: HashMap<String, u8> = HashMap::new();
        for (bit, name) in &effective.signals {
            bits.insert(name.clone(), *bit);
        }
        let raw: Vec<(i64, u64)> = effective
            .transitions
            .iter()
            .map(|t| (t.ts_ns, t.mask))
            .collect();
        let decode = pipeline::protocol::decode_all(&raw, &bits, spi_mode);
        for frame in &decode.frames {
            let ts = align_ts(frame.ts_ns, anchor_ns, time_offset_ns, time_scale);
            let flags = serde_json::to_string(&frame.flags).unwrap_or_else(|_| "[]".into());
            let _ = self.store.meta().insert_protocol_frame(
                &effective.device_id,
                &frame.protocol,
                ts,
                &frame.summary,
                &bytes_hex(&frame.bytes),
                &flags,
            );
        }
        Ok((stats, decode, anchor_ns, time_offset_ns, time_scale))
    }

    /// Capture one logic window with the configured backend and ingest it
    /// (sync-aligned + protocol decoded). Used by `act --with-logic` and the
    /// read-only `capture_logic` control action.
    fn capture_logic_window(
        &self,
        lc: &LogicCaptureConfig,
        dev_id: &str,
        capture_start_ns: i64,
        duration_ms: u64,
        tag: &str,
    ) -> Value {
        let backend = crate::logic_backend_from_config(lc);
        let backend_name = backend.backend_name().to_string();
        if !backend.is_available() {
            return json!({
                "backend": backend_name,
                "error": format!("logic capture backend `{}` is not available", backend_name),
            });
        }
        let tmp_dir = self.store.dir().join("logic_tmp");
        if let Err(e) = std::fs::create_dir_all(&tmp_dir) {
            return json!({
                "backend": backend_name,
                "error": format!("cannot create logic capture directory: {}", e.kind()),
            });
        }
        let vcd_path = tmp_dir.join(format!("{tag}.vcd"));
        let cap_res = backend.capture_to_vcd(&vcd_path, duration_ms);
        let result = match cap_res {
            Err(e) => json!({
                "backend": backend_name,
                "error": e.detail,
            }),
            Ok(()) => match read_capture_text(&vcd_path, "capture VCD") {
                Err(e) => json!({
                    "backend": backend_name,
                    "error": format!("cannot read capture VCD: {}", e.detail),
                }),
                Ok(vcd_text) => {
                    let channel_map = lc
                        .channels
                        .as_deref()
                        .map(storage::parse_channel_map)
                        .filter(|m| !m.is_empty());
                    match storage::parse_vcd(&vcd_text, dev_id, 0, channel_map.as_deref()) {
                        Err(e) => json!({
                            "backend": backend_name,
                            "error": format!("VCD parse failed: {}", e.detail),
                        }),
                        Ok(import) => match self.ingest_digital_import_with_sync(
                            &import,
                            0,
                            capture_start_ns,
                            1.0,
                            Some(lc.sample_rate_hz.unwrap_or(24_000_000) as f64),
                            lc.spi_mode,
                        ) {
                            Err(e) => json!({
                                "backend": backend_name,
                                "error": format!("digital import failed: {}", e.detail),
                            }),
                            Ok((stats, decode, eff_anchor_ns, eff_offset_ns, eff_scale)) => json!({
                                "backend": backend_name,
                                "duration_ms": duration_ms,
                                "segment_seq": stats.segment_seq,
                                "transitions": stats.transitions,
                                "signals": import.signals.iter().map(|(b, n)| json!({"bit": b, "name": n})).collect::<Vec<_>>(),
                                "spi_words": decode.spi_words,
                                "i2c_transactions": decode.i2c_transactions,
                                "uart_bytes": decode.uart_bytes,
                                "decoded_frames": decode.frames.len(),
                                "sync": self.sync_status.lock().unwrap().get(dev_id).cloned(),
                                "frames": decode.frames.iter().take(20).map(|f| json!({
                                    "protocol": f.protocol,
                                    "ts_ns": align_ts(f.ts_ns, eff_anchor_ns, eff_offset_ns, eff_scale),
                                    "summary": f.summary,
                                })).collect::<Vec<_>>(),
                            }),
                        },
                    }
                }
            },
        };
        let _ = std::fs::remove_file(&vcd_path);
        let _ = std::fs::remove_file(vcd_path.with_extension("stderr.log"));
        result
    }

    /// Retry a logic window once at double length when the first capture did
    /// not collect enough `@SYNC` anchors (PA2 period is ~200 ms).
    fn logic_busy_error() -> BenchError {
        BenchError::new(
            ErrorCode::ProbeBusy,
            "logic analyzer is busy: another --with-logic capture is in progress",
            "Wait for the current capture to finish and retry.",
        )
    }

    /// Acquire the exclusive logic-capture lease. If a background logic watch
    /// is enabled, wait up to `watch_wait_ms` for its in-flight window to end
    /// (the watch is paused first). A second explicit capture fails fast.
    fn begin_logic_capture(&self, watch_wait_ms: u64) -> Result<LogicCaptureLock<'_>, BenchError> {
        if self
            .logic_explicit_capture
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(Self::logic_busy_error());
        }
        self.logic_watch_pause.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_millis(watch_wait_ms);
        loop {
            match self.logic_capture_lock.try_lock() {
                Ok(guard) => {
                    return Ok(LogicCaptureLock {
                        guard: Some(guard),
                        explicit: &self.logic_explicit_capture,
                        pause: &self.logic_watch_pause,
                    })
                }
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    self.logic_explicit_capture.store(false, Ordering::SeqCst);
                    self.logic_watch_pause.store(false, Ordering::SeqCst);
                    return Err(Self::logic_busy_error());
                }
            }
        }
    }

    fn watch_wait_ms(lc: &LogicCaptureConfig) -> u64 {
        if lc.auto_capture_interval_ms.unwrap_or(0) > 0 {
            lc.duration_ms.unwrap_or(700).min(6000) + 1500
        } else {
            0
        }
    }

    fn stop_logic_watch(&self) {
        let handle = self.logic_watch.lock().unwrap().take();
        if let Some(mut h) = handle {
            h.shutdown.store(true, Ordering::SeqCst);
            if let Some(join) = h.join.take() {
                let _ = join.join();
            }
        }
    }

    /// Optional rolling logic capture: when `[logic_capture]
    /// auto_capture_interval_ms` is set, periodically capture a `duration_ms`
    /// window and ingest it (sync-aligned + decoded) so `observe` / SQL always
    /// expose fresh logic edges without an explicit capture call.
    fn start_logic_watch(self: &Arc<Self>) {
        let cfg = self.config.lock().unwrap().clone();
        let Some(lc) = cfg.logic_capture.clone() else {
            return;
        };
        let Some(interval_ms) = lc.auto_capture_interval_ms.filter(|v| *v > 0) else {
            return;
        };
        let Some(dev_id) = cfg.devices.first().map(|d| d.id.clone()) else {
            return;
        };
        if !crate::logic_backend_from_config(&lc).is_available() {
            return;
        }
        let duration_ms = lc.duration_ms.unwrap_or(700).max(1);
        let shutdown = Arc::new(AtomicBool::new(false));
        let sd = shutdown.clone();
        let weak = Arc::downgrade(self);
        let join = std::thread::Builder::new()
            .name("emb-logic-watch".into())
            .spawn(move || {
                let mut seq: u64 = 0;
                while !sd.load(Ordering::SeqCst) {
                    let Some(rt) = weak.upgrade() else {
                        break;
                    };
                    if !rt.logic_watch_pause.load(Ordering::SeqCst) {
                        if let Ok(_guard) = rt.logic_capture_lock.try_lock() {
                            if !rt.logic_watch_pause.load(Ordering::SeqCst) {
                                let tag = format!("watch-{seq}");
                                seq += 1;
                                let start_ns = rt.clock.now_ns();
                                let res = rt.capture_logic_window(
                                    &lc,
                                    &dev_id,
                                    start_ns,
                                    duration_ms,
                                    &tag,
                                );
                                if res.get("error").is_none() {
                                    rt.logic_watch_captures.fetch_add(1, Ordering::SeqCst);
                                    rt.logic_watch_last_ts_ns
                                        .store(rt.clock.now_ns(), Ordering::SeqCst);
                                }
                            }
                        }
                    }
                    let deadline = Instant::now() + Duration::from_millis(interval_ms);
                    while Instant::now() < deadline && !sd.load(Ordering::SeqCst) {
                        if rt.logic_watch_pause.load(Ordering::SeqCst) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            })
            .ok();
        if let Some(join) = join {
            *self.logic_watch.lock().unwrap() = Some(LogicWatchHandle {
                shutdown,
                join: Some(join),
            });
        }
    }

    fn capture_logic_with_anchor_retry(
        &self,
        lc: &LogicCaptureConfig,
        dev_id: &str,
        capture_start_ns: i64,
        duration_ms: u64,
        tag: &str,
    ) -> Value {
        let first = self.capture_logic_window(lc, dev_id, capture_start_ns, duration_ms, tag);
        let needs_retry = first
            .get("sync")
            .and_then(|s| s.get("reason_code"))
            .and_then(|r| r.as_str())
            .map(|r| r == "INSUFFICIENT_ANCHORS" || r == "NO_SYNC_PULSE")
            .unwrap_or(false);
        if !needs_retry {
            return first;
        }
        let extended = (duration_ms * 2).min(6000).max(duration_ms + 400);
        let mut retry = self.capture_logic_window(
            lc,
            dev_id,
            self.clock.now_ns(),
            extended,
            &format!("{tag}-retry"),
        );
        if let Some(obj) = retry.as_object_mut() {
            obj.insert("auto_extended_ms".into(), json!(extended));
        }
        retry
    }

    pub fn live_context(&self) -> Value {
        let summary = self.observe(None, 10.0);
        let sync_status: Vec<Value> = self
            .sync_status
            .lock()
            .unwrap()
            .iter()
            .map(|(dev, s)| json!({"device_id": dev, "sync": s}))
            .collect();
        let spectral_hints = summary.spectral_hints.clone();
        let digital_edges = summary.digital_edges.clone();
        let action_rows = self.store.meta().list_action_log().unwrap_or_default();
        let recent_actions: Vec<Value> = action_rows
            .iter()
            .rev()
            .take(10)
            .map(|r| {
                json!({
                    "act_id": r.act_id,
                    "ts_ns": r.ts_ns,
                    "device_id": r.device_id,
                    "action": r.action,
                    "ref_annotation_id": r.ref_annotation_id,
                    "state_rev": r.state_rev,
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let frames = self
            .store
            .meta()
            .list_protocol_frames(Some(10))
            .unwrap_or_default();
        let recent_frames: Vec<Value> = frames
            .iter()
            .map(|f| {
                json!({
                    "device_id": f.device_id,
                    "protocol": f.protocol,
                    "ts_ns": f.ts_ns,
                    "summary": f.summary,
                    "bytes_hex": f.bytes_hex,
                    "flags_json": f.flags_json,
                })
            })
            .collect();
        json!({
            "observe": summary,
            "spectral_hints": spectral_hints,
            "digital_edges": digital_edges,
            "action_log": recent_actions,
            "protocol_frames": recent_frames,
            "sync_status": sync_status,
        })
    }

    /// Read-only full workbench snapshot for the thin GPUI cockpit (`ui_snapshot`).
    /// Never mutates hardware state or queries DuckDB; reads config, `StateSnapshot`,
    /// `meta.sqlite` metadata, and active `RamRing` channel keys.
    pub fn ui_snapshot(&self) -> Value {
        let cfg = self.config.lock().unwrap().clone();
        let state = self.state.snapshot();
        let summary = self.observe(None, 5.0);
        let workspace_toml = std::fs::read_to_string(&self.workspace_path).unwrap_or_default();
        let digital_map = self.store.meta().list_digital_signal_map().unwrap_or_default();
        let annotations = self.store.meta().list_annotations().unwrap_or_default();
        let action_rows = self.store.meta().list_action_log().unwrap_or_default();
        let act_skip = action_rows.len().saturating_sub(50);
        let recent_actions: Vec<_> = action_rows.into_iter().skip(act_skip).collect();
        let protocol_frames = self
            .store
            .meta()
            .list_protocol_frames(Some(64))
            .unwrap_or_default();
        let sync_status: Vec<Value> = self
            .sync_status
            .lock()
            .unwrap()
            .iter()
            .map(|(dev, s)| json!({"device_id": dev, "sync": s}))
            .collect();
        let channels: Vec<String> = self
            .ring
            .lock()
            .unwrap()
            .all_series_keys()
            .into_iter()
            .map(|(ep, ch)| format!("{ep}:{ch}"))
            .collect();
        json!({
            "now_ns": self.clock.now_ns(),
            "state": state,
            "config": cfg,
            "workspace_toml": workspace_toml,
            "observe": summary,
            "channels": channels,
            "digital_signal_map": digital_map,
            "annotations": annotations,
            "action_log": recent_actions,
            "protocol_frames": protocol_frames,
            "sync_status": sync_status,
        })
    }

    /// Read-only real-time viewport slice from `RamRing` (`ui_viewport`).
    /// Downsamples each analog series to at most `max_points` using MinMax bucket
    /// pairs so high-rate streams preserve peaks without saturating IPC.
    pub fn ui_viewport(&self, window_sec: f64, max_points: usize) -> Value {
        let now_ns = self.clock.now_ns();
        let safe_window_sec = if window_sec.is_finite() {
            window_sec.clamp(0.05, 300.0)
        } else {
            5.0
        };
        let window_ns = (safe_window_sec * 1e9) as i64;
        let max_pts = max_points.clamp(64, 2000);
        let state_rev = self.state.state_rev();

        // Keep ring mutex hold minimal: copy raw slices only, then downsample & serialize outside.
        let (raw_series, dig_all, log_all) = {
            let ring = self.ring.lock().unwrap();
            let series: Vec<(String, Vec<_>)> = ring
                .all_series_keys()
                .into_iter()
                .map(|(ep, ch)| {
                    let samples = ring.recent_samples(&ep, &ch, window_ns, now_ns);
                    (format!("{ep}:{ch}"), samples)
                })
                .collect();
            let dig = ring.recent_digital(window_ns, now_ns);
            let logs = ring.recent_logs(window_ns, now_ns);
            (series, dig, logs)
        };

        let mut wf_map = serde_json::Map::new();
        for (key, raw_all) in raw_series {
            let raw: Vec<_> = raw_all
                .into_iter()
                .filter(|p| p.value.is_finite())
                .collect();
            let pts: Vec<Value> = if raw.len() <= max_pts {
                raw.into_iter()
                    .map(|p| json!({"ts_ns": p.ts_ns, "value": p.value}))
                    .collect()
            } else {
                let buckets = (max_pts / 2).max(1);
                let stride = (raw.len() as f64 / buckets as f64).max(1.0);
                let mut out = Vec::with_capacity(buckets * 2);
                for b in 0..buckets {
                    let lo = (b as f64 * stride) as usize;
                    let hi = (((b + 1) as f64 * stride) as usize).min(raw.len());
                    if lo >= hi {
                        continue;
                    }
                    let slice = &raw[lo..hi];
                    let mut min_p = &slice[0];
                    let mut max_p = &slice[0];
                    for p in slice.iter().skip(1) {
                        if p.value < min_p.value {
                            min_p = p;
                        }
                        if p.value > max_p.value {
                            max_p = p;
                        }
                    }
                    if min_p.ts_ns <= max_p.ts_ns {
                        out.push(json!({"ts_ns": min_p.ts_ns, "value": min_p.value}));
                        if max_p.ts_ns != min_p.ts_ns {
                            out.push(json!({"ts_ns": max_p.ts_ns, "value": max_p.value}));
                        }
                    } else {
                        out.push(json!({"ts_ns": max_p.ts_ns, "value": max_p.value}));
                        out.push(json!({"ts_ns": min_p.ts_ns, "value": min_p.value}));
                    }
                }
                out
            };
            wf_map.insert(key, Value::Array(pts));
        }
        let waveforms = Value::Object(wf_map);

        let dig_skip = dig_all.len().saturating_sub(2048);
        let digital: Vec<Value> = dig_all
            .into_iter()
            .skip(dig_skip)
            .map(|d| json!({"ts_ns": d.ts_ns, "mask": d.mask as u32}))
            .collect();

        let log_skip = log_all.len().saturating_sub(200);
        let logs: Vec<Value> = log_all
            .into_iter()
            .skip(log_skip)
            .map(|l| json!({"ts_ns": l.ts_ns, "endpoint_id": l.endpoint_id, "text": l.text}))
            .collect();

        let protocol_frames = self
            .store
            .meta()
            .list_protocol_frames(Some(64))
            .unwrap_or_default();

        json!({
            "state_rev": state_rev,
            "now_ns": now_ns,
            "waveforms": waveforms,
            "digital": digital,
            "logs": logs,
            "protocol_frames": protocol_frames,
        })
    }

    pub fn register_probe_backend(&self, device_id: &str, backend: Arc<dyn ProbeBackend>) {
        self.probe_backends
            .lock()
            .unwrap()
            .insert(device_id.to_string(), backend);
    }

    pub fn set_gpui_online(&self, online: bool) {
        self.auth.lock().unwrap().gpui_online = online;
    }

    pub fn set_human_lock(&self, locked: bool) {
        self.auth.lock().unwrap().human_lock = locked;
        self.state.set_human_lock(locked);
    }

    pub fn set_port_admin_intent(&self, endpoint_id: &str, intent: AdminIntent) {
        self.state.set_admin_intent(endpoint_id, intent);
    }

    pub fn state_snapshot(&self) -> StateSnapshot {
        self.state.snapshot()
    }

    pub fn action_log(&self) -> Vec<ActionRecord> {
        self.action_log.lock().unwrap().clone()
    }

    pub fn sync_anchors(&self) -> Vec<pipeline::sync_align::RttSyncAnchor> {
        self.ring.lock().unwrap().sync_anchors()
    }

    pub fn sampling_quality(&self, endpoint_id: &str) -> Option<SamplingQuality> {
        self.ports
            .lock()
            .unwrap()
            .get(endpoint_id)
            .map(|rt| rt.sampler.lock().unwrap().quality())
    }

    pub fn resolved_watches(&self, device_id: &str) -> Vec<ResolvedWatchSymbol> {
        self.resolved_watches
            .lock()
            .unwrap()
            .get(device_id)
            .cloned()
            .unwrap_or_default()
    }

    pub fn ring_logs_for_device(
        &self,
        device_id: &str,
        window_ns: i64,
        now_ns: i64,
    ) -> Vec<LogEntry> {
        self.ring
            .lock()
            .unwrap()
            .recent_logs_for_device(device_id, window_ns, now_ns)
    }

    pub fn ring_gaps(&self) -> Vec<pipeline::ring::GapEntry> {
        self.ring.lock().unwrap().gaps().to_vec()
    }

    pub fn sample_count(&self, endpoint_id: &str, channel_id: &str) -> usize {
        self.ring
            .lock()
            .unwrap()
            .sample_count(endpoint_id, channel_id)
    }

    pub fn probe_arbiter(&self, device_id: &str) -> Arc<ProbeArbiter> {
        self.probe_arbiters
            .lock()
            .unwrap()
            .entry(device_id.to_string())
            .or_insert_with(|| Arc::new(ProbeArbiter::new(device_id.to_string())))
            .clone()
    }

    fn backend_for(&self, device_id: &str) -> Arc<dyn ProbeBackend> {
        if let Some(backend) = self.probe_backends.lock().unwrap().get(device_id).cloned() {
            return backend;
        }
        let backend: Arc<dyn ProbeBackend> = {
            #[cfg(feature = "probe-rs-backend")]
            {
                let chip = self
                    .config
                    .lock()
                    .unwrap()
                    .devices
                    .iter()
                    .find(|d| d.id == device_id)
                    .and_then(|d| d.chip.clone())
                    .unwrap_or_else(|| "auto".to_string());
                Arc::new(transport::probe_rs_backend::ProbeRsBackend::new(chip))
            }
            #[cfg(not(feature = "probe-rs-backend"))]
            {
                Arc::new(UnavailableProbeBackend::new(
                    "probe-rs backend is not available in this build/host (enable feature `probe-rs-backend`)",
                ))
            }
        };
        // Cache the auto-created backend so `rtt_swd` probe workers see it on
        // their first iteration and share one session with act/observe.
        self.probe_backends
            .lock()
            .unwrap()
            .insert(device_id.to_string(), backend.clone());
        backend
    }

    fn port_runtime(&self, endpoint_id: &str) -> Result<Arc<PortRuntime>, BenchError> {
        self.ports
            .lock()
            .unwrap()
            .get(endpoint_id)
            .cloned()
            .ok_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("port runtime `{endpoint_id}` not found"),
                    "Check workspace.toml port configuration or run `emb ctl scan`.",
                )
            })
    }

    fn reload_symbols(
        &self,
        dev: &DeviceConfig,
        elf_path: &Path,
    ) -> Result<Vec<ResolvedWatchSymbol>, BenchError> {
        let bytes = std::fs::read(elf_path).map_err(|e| {
            BenchError::new(
                ErrorCode::SymbolSizeMismatch,
                format!("cannot read ELF {}: {e}", elf_path.display()),
                "Check `elf_path` in workspace.toml or pass `--elf-path <file>`.",
            )
        })?;
        let table = parse_elf_symbols(&bytes)?;
        let mut all = Vec::new();
        for port in &dev.ports {
            if !port.watch_symbols.is_empty() {
                let resolved = resolve_watch_symbols(&table, &port.watch_symbols)?;
                all.extend(resolved);
            }
        }
        self.symbols.lock().unwrap().insert(dev.id.clone(), table);
        self.resolved_watches
            .lock()
            .unwrap()
            .insert(dev.id.clone(), all.clone());
        Ok(all)
    }

    pub fn observe(&self, focus: Option<String>, window_sec: f64) -> ObserveSummary {
        let now_ns = self.clock.now_ns();
        let window_sec = if window_sec.is_finite() && window_sec > 0.0 {
            window_sec
        } else {
            10.0
        };
        let window_ns = (window_sec * 1e9) as i64;
        let cfg = self.config.lock().unwrap().clone();
        let snap = self.state.snapshot();
        let port_rt: Vec<Arc<PortRuntime>> = self.ports.lock().unwrap().values().cloned().collect();
        let mut quality_by_ep: HashMap<String, (SamplingQuality, bool)> = HashMap::new();
        let mut stats_by_ep: HashMap<String, PortPipelineStats> = HashMap::new();
        for p in &port_rt {
            if let Ok(s) = p.sampler.lock() {
                quality_by_ep.insert(p.endpoint_id.clone(), (s.quality(), s.has_data()));
            }
            stats_by_ep.insert(p.endpoint_id.clone(), p.stats.snapshot(&p.endpoint_id, now_ns));
        }
        let ring = self.ring.lock().unwrap();
        let configured_endpoints: Vec<String> = cfg
            .devices
            .iter()
            .flat_map(|d| d.ports.iter().map(move |p| format!("{}.{}", d.id, p.port_id)))
            .collect();
        let hardware_online = configured_endpoints.iter().any(|ep| {
            snap.ports
                .iter()
                .any(|p| p.endpoint_id.0 == *ep && p.actual_state == ActualState::Connected)
        });
        let hardware = if configured_endpoints.is_empty() {
            None
        } else {
            Some(if hardware_online { "online" } else { "offline" }.to_string())
        };
        let hist_stats = self.store.meta().history_stats().ok();
        let has_history = hist_stats
            .as_ref()
            .map(|h| {
                h.samples > 0
                    || h.events > 0
                    || h.protocol_frames > 0
                    || h.sync_anchors > 0
                    || h.action_log > 0
                    || h.segments > 0
            })
            .unwrap_or(false);
        let offline_with_history = hardware.as_deref() == Some("offline") && has_history;
        let mut live_logs_any = false;
        let mut focus_window = format!("last {window_sec:.1}s");
        let mut focus_device: Option<String> = None;
        let mut focus_ann: Option<Annotation> = None;
        if let Some(f) = focus.as_deref() {
            if let Some(ann) = ring.annotation(f) {
                focus_ann = Some(ann);
            } else {
                focus_device = Some(f.to_string());
                focus_window = format!("focus:{f} last {window_sec:.1}s");
            }
        } else if let Some(ann) = ring.latest_unprocessed_annotation() {
            focus_ann = Some(ann);
        }
        if let Some(ann) = &focus_ann {
            focus_window = format!(
                "annotation:{} [{}..{}] {}",
                ann.annotation_id, ann.start_ts_ns, ann.end_ts_ns, ann.label
            );
            if ann.device_id.is_some() {
                focus_device = ann.device_id.clone();
            }
        }
        let annotation_window = focus_ann.as_ref().map(|a| (a.start_ts_ns, a.end_ts_ns));
        let mut devices = Vec::new();
        for dev in &cfg.devices {
            let entries: Vec<LogEntry> = if let Some((s, e)) = annotation_window {
                if focus_device.as_deref() == Some(dev.id.as_str()) {
                    ring.recent_logs_for_device(&dev.id, (e - s).max(1), e)
                        .into_iter()
                        .filter(|l| l.ts_ns >= s && l.ts_ns <= e)
                        .collect()
                } else {
                    ring.recent_logs_for_device(&dev.id, window_ns, now_ns)
                }
            } else {
                ring.recent_logs_for_device(&dev.id, window_ns, now_ns)
            };
            let mut anomalies = detect_anomalies(&entries, 8);
            if !entries.iter().all(|e| is_port_status_line(&e.text)) {
                live_logs_any = true;
            }
            if let Some(ann) = &focus_ann {
                if ann.device_id.as_deref() == Some(dev.id.as_str()) || ann.device_id.is_none() {
                    let a = format!("ANNOTATION: {}", ann.label);
                    if !anomalies.contains(&a) {
                        anomalies.insert(0, a);
                    }
                }
            }
            for port in &dev.ports {
                let ep = format!("{}.{}", dev.id, port.port_id);
                if let Some((q, has_data)) = quality_by_ep.get(&ep) {
                    if *has_data {
                        for w in &q.warnings {
                            let msg = format!("QUALITY {ep}: {}", w.reason_code);
                            if !anomalies.contains(&msg) {
                                anomalies.push(msg);
                            }
                        }
                    }
                }
                if let Some(actual) = snap
                    .ports
                    .iter()
                    .find(|p| p.endpoint_id.0 == ep)
                    .map(|p| p.actual_state)
                {
                    let suppress_offline =
                        matches!(actual, ActualState::Offline) && offline_with_history;
                    if !suppress_offline
                        && matches!(actual, ActualState::Error | ActualState::Offline)
                    {
                        let msg = format!("PORT {ep}: {actual:?}");
                        if !anomalies.contains(&msg) {
                            anomalies.push(msg);
                        }
                    }
                }
            }
            let max_log_lines = if focus_device.is_some() {
                if focus_device.as_deref() == Some(dev.id.as_str()) {
                    10
                } else {
                    4
                }
            } else {
                6
            };
            let logs = if entries.iter().all(|e| is_port_status_line(&e.text)) && has_history {
                let mut tail = self
                    .store
                    .tail_log_lines(&dev.id, max_log_lines * 2)
                    .unwrap_or_default();
                if tail.len() > max_log_lines {
                    tail.drain(..tail.len() - max_log_lines);
                }
                if tail.is_empty() {
                    fold_logs(&entries, max_log_lines)
                } else {
                    tail
                }
            } else {
                fold_logs(&entries, max_log_lines)
            };
            let ports: Vec<PortPipelineStats> = dev
                .ports
                .iter()
                .filter_map(|p| {
                    let ep = format!("{}.{}", dev.id, p.port_id);
                    stats_by_ep.get(&ep).cloned()
                })
                .filter(|st| st.rx_bytes > 0 || st.parsed_samples > 0 || st.dropped_frames > 0)
                .collect();
            devices.push(DeviceSummary {
                device_id: dev.id.clone(),
                alias: dev.display_alias().to_string(),
                note: dev.note.clone(),
                ports,
                anomalies,
                logs,
            });
        }
        let mut spectral_hints: Vec<SpectralHint> = Vec::new();
        for dev in &cfg.devices {
            for port in &dev.ports {
                let ep = format!("{}.{}", dev.id, port.port_id);
                let Some((q, has_data)) = quality_by_ep.get(&ep) else {
                    continue;
                };
                if !*has_data || dsp::is_jitter_suppressed(q) {
                    continue;
                }
                let fs = q.effective_hz;
                if !(fs.is_finite() && fs > 0.0) {
                    continue;
                }
                let non_uniform = q
                    .warnings
                    .iter()
                    .any(|w| w.reason_code == "NON_UNIFORM_STREAM");
                for ch in ring.channel_ids(&ep) {
                    let pts = ring.recent_samples_tail(&ep, &ch, window_ns, now_ns, 4096);
                    if pts.len() < 64 {
                        continue;
                    }
                    let samples: Vec<f32> = pts.iter().map(|p| p.value as f32).collect();
                    if let Some(peak) = dsp::dominant_peak(&samples, fs) {
                        let mut note = format!("{:.1} Hz peak (eff {:.1} Hz)", peak.freq_hz, fs);
                        if non_uniform {
                            note.push_str("; NON_UNIFORM_STREAM");
                        }
                        spectral_hints.push(SpectralHint {
                            endpoint_id: EndpointId(ep.clone()),
                            channel_id: ch,
                            peak_hz: peak.freq_hz,
                            note,
                        });
                        if spectral_hints.len() >= 8 {
                            break;
                        }
                    }
                }
                if spectral_hints.len() >= 8 {
                    break;
                }
            }
            if spectral_hints.len() >= 8 {
                break;
            }
        }
        let spectral_hints = if spectral_hints.is_empty() {
            None
        } else {
            Some(spectral_hints)
        };
        let mut digital_edges: Vec<DigitalEdgeSummary> = Vec::new();
        let digital_map = self
            .store
            .meta()
            .list_digital_signal_map()
            .unwrap_or_default();
        if !digital_map.is_empty() {
            let recent = ring.recent_digital(window_ns, now_ns);
            let mut groups: HashMap<(String, u8), Vec<pipeline::ring::DigitalTransitionRecord>> =
                HashMap::new();
            for rec in recent {
                groups
                    .entry((rec.device_id.clone(), rec.bank_id))
                    .or_default()
                    .push(rec);
            }
            for ((dev_id, bank_id), recs) in &groups {
                if recs.len() < 2 {
                    continue;
                }
                for sig in digital_map
                    .iter()
                    .filter(|s| s.device_id == *dev_id && s.bank_id == *bank_id as i64)
                {
                    let bit = sig.bit_index;
                    if bit < 0 || bit >= 64 {
                        continue;
                    }
                    let mut prev = (recs[0].mask >> bit) & 1;
                    let mut transitions = 0u32;
                    for rec in recs.iter().skip(1) {
                        let cur = (rec.mask >> bit) & 1;
                        if cur != prev {
                            transitions = transitions.saturating_add(1);
                            prev = cur;
                        }
                    }
                    if transitions > 0 {
                        digital_edges.push(DigitalEdgeSummary {
                            endpoint_id: EndpointId(format!("{dev_id}.logic")),
                            signal_name: sig.signal_name.clone(),
                            transitions,
                            sync_mode: None,
                            sync_residual_us: None,
                        });
                        if digital_edges.len() >= 16 {
                            break;
                        }
                    }
                }
                if digital_edges.len() >= 16 {
                    break;
                }
            }
        }
        if let Some(status) = self.sync_status.lock().unwrap().values().next() {
            if let Some(edge) = digital_edges.first_mut() {
                edge.sync_mode = Some(status.mode.clone());
                edge.sync_residual_us = status.residual_us;
            }
        }
        let sync: Vec<core_model::SyncSummary> = self
            .sync_status
            .lock()
            .unwrap()
            .iter()
            .map(|(dev, st)| core_model::SyncSummary {
                device_id: dev.clone(),
                mode: st.mode.clone(),
                residual_us: st.residual_us,
                anchors: st.matched_anchors,
                reason_code: st.reason_code.clone(),
            })
            .collect();
        let sync = if sync.is_empty() { None } else { Some(sync) };
        let digital_edges = if digital_edges.is_empty() {
            None
        } else {
            Some(digital_edges)
        };
        // Background logic watch status (only when configured).
        let logic_watch = cfg.logic_capture.as_ref().and_then(|lc| {
            let interval_ms = lc.auto_capture_interval_ms.filter(|v| *v > 0)?;
            let last = self.logic_watch_last_ts_ns.load(Ordering::SeqCst);
            Some(core_model::LogicWatchSummary {
                enabled: true,
                interval_ms: Some(interval_ms),
                duration_ms: lc.duration_ms,
                captures: self.logic_watch_captures.load(Ordering::SeqCst),
                last_capture_ts_ns: (last > 0).then_some(last),
            })
        });
        // History hint: the `.spt` package persists frames/anchors/actions
        // across daemon restarts while the RAM ring starts empty. Always report
        // the persisted totals (cheap SQLite counts) and flag when the live
        // ring has nothing yet, so the AI knows to query `emb sql` instead of
        // assuming the session is new.
        // Only live ring *data* counts: transient port-state anomalies (e.g. a
        // port still Offline right after open) must not hide an empty ring.
        let ring_empty =
            !live_logs_any && digital_edges.is_none() && spectral_hints.is_none();
        let history = hist_stats
            .filter(|h| {
                h.samples > 0
                    || h.events > 0
                    || h.protocol_frames > 0
                    || h.sync_anchors > 0
                    || h.action_log > 0
                    || h.segments > 0
            })
            .map(|h| core_model::HistoryHint {
                samples: h.samples,
                events: h.events,
                protocol_frames: h.protocol_frames,
                sync_anchors: h.sync_anchors,
                action_log: h.action_log,
                segments: h.segments,
                last_ts_ns: h.last_ts_ns,
                ring_empty,
            });
        let offline_hint = if offline_with_history {
            Some("hardware offline; .spt history: emb sql / emb spectrum / emb export".into())
        } else {
            None
        };
        let mut summary = ObserveSummary {
            state_rev: snap.state_rev,
            focus_window,
            devices,
            spectral_hints,
            digital_edges,
            sync,
            logic_watch,
            history,
            hardware,
            offline_hint,
            truncated: false,
        };
        summary.enforce_budget(OBSERVE_MAX_BYTES);
        summary
    }

    fn health_json(&self, dev: &DeviceConfig, endpoint: &str) -> Value {
        let snap = self.state.snapshot();
        let ports_map = self.ports.lock().unwrap().clone();
        let now = self.clock.now_ns();
        let (log_count, sample_counts): (usize, HashMap<String, usize>) = {
            let ring = self.ring.lock().unwrap();
            let log_count = dev
                .ports
                .iter()
                .map(|p| {
                    let ep = format!("{}.{}", dev.id, p.port_id);
                    ring.recent_logs_for_endpoint(&ep, 60_000_000_000, now).len()
                })
                .sum();
            let mut counts = HashMap::new();
            for p in &dev.ports {
                let ep = format!("{}.{}", dev.id, p.port_id);
                for ch in ring.channel_ids(&ep) {
                    counts.insert(format!("{ep}/{ch}"), ring.sample_count(&ep, &ch));
                }
            }
            (log_count, counts)
        };
        let mut ports_json = Vec::new();
        for port in &dev.ports {
            let ep = format!("{}.{}", dev.id, port.port_id);
            let state_view = snap.ports.iter().find(|p| p.endpoint_id.0 == ep);
            let quality = ports_map
                .get(&ep)
                .map(|rt| serde_json::to_value(rt.sampler.lock().unwrap().quality()).unwrap_or(Value::Null));
            let counts: Vec<Value> = ports_map
                .get(&ep)
                .map(|rt| {
                    rt.channels
                        .iter()
                        .map(|ch| {
                            json!({
                                "channel": ch,
                                "count": sample_counts
                                    .get(&format!("{ep}/{ch}"))
                                    .copied()
                                    .unwrap_or(0)
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            ports_json.push(json!({
                "endpoint_id": ep,
                "actual_state": state_view.map(|v| v.actual_state),
                "admin_intent": state_view.map(|v| v.admin_intent),
                "quality": quality,
                "sample_counts": counts,
            }));
        }
        let symbols: Vec<Value> = self
            .resolved_watches
            .lock()
            .unwrap()
            .get(&dev.id)
            .map(|v| {
                v.iter()
                    .map(|s| json!({"name": s.name, "address": s.address, "size": s.size}))
                    .collect()
            })
            .unwrap_or_default();
        json!({
            "state_rev": snap.state_rev,
            "device_id": dev.id,
            "endpoint": endpoint,
            "ports": ports_json,
            "log_count_60s": log_count,
            "symbols": symbols,
        })
    }

    fn record_transaction_gaps(
        &self,
        dev: &DeviceConfig,
        start_ns: i64,
        end_ns: i64,
        reason: &str,
    ) -> usize {
        let mut count = 0;
        let mut ring = self.ring.lock().unwrap();
        let mut meta_gaps = Vec::new();
        for port in &dev.ports {
            if matches!(
                port.kind.as_str(),
                "rtt_swd" | "microlink_repl" | "rtt_vcp"
            ) {
                let ep = format!("{}.{}", dev.id, port.port_id);
                ring.add_gap(&ep, start_ns, end_ns, reason);
                meta_gaps.push(ep);
                count += 1;
            }
        }
        drop(ring);
        for ep in meta_gaps {
            let _ = self.store.meta().insert_gap(&ep, start_ns, end_ns, reason);
        }
        count
    }

    fn reset_after_transaction(&self, dev: &DeviceConfig) -> Vec<String> {
        let ports: Vec<Arc<PortRuntime>> = self
            .ports
            .lock()
            .unwrap()
            .values()
            .filter(|p| p.device_id == dev.id)
            .cloned()
            .collect();
        let mut all_cmds = Vec::new();
        for p in &ports {
            if let Ok(mut dec) = p.decoder.lock() {
                dec.mark_reset();
            }
            if let Some(ml) = &p.microlink {
                let cmds = match ml.lock() {
                    Ok(mut preset) => preset.reset_after_flash(),
                    Err(_) => Vec::new(),
                };
                for cmd in &cmds {
                    let mut payload = cmd.clone().into_bytes();
                    payload.push(b'\n');
                    let _ = p.writer.enqueue_async(payload.clone());
                    let event = RawEvent {
                        endpoint_id: EndpointId(p.endpoint_id.clone()),
                        ts_ns: self.clock.now_ns(),
                        dir: Direction::Tx,
                        payload,
                        flags: 0,
                    };
                    if let Ok(mut ring) = self.ring.lock() {
                        ring.push_event(event.clone());
                    }
                    let _ = self.store.append_event(event);
                }
                all_cmds.extend(cmds);
            }
        }
        all_cmds
    }

    fn transaction_flash(&self, dev: &DeviceConfig, elf_path: &Path) -> Result<Value, BenchError> {
        let arbiter = self.probe_arbiter(&dev.id);
        let endpoints: Vec<String> = dev
            .ports
            .iter()
            .map(|p| format!("{}.{}", dev.id, p.port_id))
            .collect();
        for ep in &endpoints {
            self.state
                .set_actual_state(ep, ActualState::SuspendedByFlash);
        }
        let start_ns = self.clock.now_ns();
        let backend = self.backend_for(&dev.id);
        let flash_res: Result<FlashOutcome, BenchError>;
        let mut symbols_res: Result<Vec<ResolvedWatchSymbol>, BenchError> = Ok(Vec::new());
        {
            let _guard = arbiter.begin_exclusive("flash");
            flash_res = backend.flash(elf_path);
            if flash_res.is_ok() {
                symbols_res = self.reload_symbols(dev, elf_path);
            }
        }
        let end_ns = self.clock.now_ns();
        let gaps_recorded = self.record_transaction_gaps(dev, start_ns, end_ns, "flash");
        let mut microlink_commands = Vec::new();
        if flash_res.is_ok() {
            microlink_commands = self.reset_after_transaction(dev);
        }
        for ep in &endpoints {
            self.state.set_actual_state(ep, ActualState::Connected);
        }
        let outcome = flash_res?;
        let resolved = symbols_res?;
        Ok(json!({
            "flash": {
                "backend": outcome.backend,
                "bytes_written": outcome.bytes_written,
                "verified": outcome.verified,
            },
            "elf_path": elf_path.display().to_string(),
            "symbols": resolved.iter().map(|s| json!({"name": s.name, "address": s.address, "size": s.size, "type": s.ty})).collect::<Vec<_>>(),
            "symbols_reloaded": !resolved.is_empty(),
            "symbol_count": resolved.len(),
            "gaps_recorded": gaps_recorded,
            "suspended_ms": (end_ns - start_ns) as f64 / 1e6,
            "microlink_reinit_commands": microlink_commands,
        }))
    }

    fn transaction_reset(&self, dev: &DeviceConfig) -> Result<Value, BenchError> {
        let arbiter = self.probe_arbiter(&dev.id);
        let endpoints: Vec<String> = dev
            .ports
            .iter()
            .map(|p| format!("{}.{}", dev.id, p.port_id))
            .collect();
        for ep in &endpoints {
            self.state
                .set_actual_state(ep, ActualState::SuspendedByFlash);
        }
        let start_ns = self.clock.now_ns();
        let backend = self.backend_for(&dev.id);
        let res = {
            let _guard = arbiter.begin_exclusive("reset");
            backend.reset()
        };
        let end_ns = self.clock.now_ns();
        let gaps_recorded = self.record_transaction_gaps(dev, start_ns, end_ns, "reset");
        let mut microlink_commands = Vec::new();
        if res.is_ok() {
            microlink_commands = self.reset_after_transaction(dev);
        }
        for ep in &endpoints {
            self.state.set_actual_state(ep, ActualState::Connected);
        }
        res?;
        Ok(json!({
            "reset": true,
            "gaps_recorded": gaps_recorded,
            "duration_ms": (end_ns - start_ns) as f64 / 1e6,
            "microlink_reinit_commands": microlink_commands,
        }))
    }

    fn required_grant(action: &str) -> Result<GrantLevel, BenchError> {
        match action {
            "tx" => Ok(GrantLevel::Tx),
            "repl_exec" | "flash" | "reset" | "release_probe" | "reattach" => {
                Ok(GrantLevel::Flash)
            }
            other => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("unknown act action `{other}`"),
                "Use one of: tx, repl_exec, flash, reset, release_probe, reattach.",
            )),
        }
    }

    pub fn act(&self, params: ActParams) -> Result<ActResult, BenchError> {
        let action = params.action.as_str();
        let required = Self::required_grant(action)?;
        let cfg = self.config.lock().unwrap().clone();
        let dev = cfg
            .devices
            .iter()
            .find(|d| d.id == params.device_id)
            .cloned()
            .ok_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("unknown device `{}`", params.device_id),
                    "Run `emb ctl scan` or check device ids in workspace.toml.",
                )
            })?;
        let target_port: Option<PortConfig> = match &params.port_id {
            Some(pid) => Some(
                dev.ports
                    .iter()
                    .find(|p| &p.port_id == pid)
                    .cloned()
                    .ok_or_else(|| {
                        BenchError::new(
                            ErrorCode::ProbeBusy,
                            format!("unknown port `{pid}` on device `{}`", dev.id),
                            "Check port_id in workspace.toml.",
                        )
                    })?,
            ),
            None => {
                if matches!(action, "tx" | "repl_exec") {
                    if dev.ports.len() == 1 {
                        Some(dev.ports[0].clone())
                    } else {
                        return Err(BenchError::new(
                            ErrorCode::ProbeBusy,
                            format!(
                                "device `{}` has {} ports; specify port_id",
                                dev.id,
                                dev.ports.len()
                            ),
                            "Pass `--port-id <port_id>`.",
                        ));
                    }
                } else {
                    dev.ports.first().cloned()
                }
            }
        };
        let endpoint = match &target_port {
            Some(p) => format!("{}.{}", dev.id, p.port_id),
            None => format!("{}.", dev.id),
        };
        {
            let mut auth = self.auth.lock().unwrap();
            for g in &params.grants {
                match g.kind.as_str() {
                    "tx" => auth.grant(g.device_id.clone(), GrantLevel::Tx),
                    "flash" => auth.grant(g.device_id.clone(), GrantLevel::Flash),
                    other => {
                        return Err(BenchError::new(
                            ErrorCode::GrantRequired,
                            format!("unknown grant kind `{other}`"),
                            "Use `--grant-tx=<device_id>` or `--grant-flash=<device_id>`.",
                        ))
                    }
                }
            }
            let intent = if matches!(action, "tx" | "repl_exec") {
                self.state
                    .admin_intent(&endpoint)
                    .unwrap_or(AdminIntent::Auto)
            } else {
                let any_paused = dev.ports.iter().any(|p| {
                    self.state.admin_intent(&format!("{}.{}", dev.id, p.port_id))
                        == Some(AdminIntent::PausedByHuman)
                });
                if any_paused {
                    AdminIntent::PausedByHuman
                } else {
                    AdminIntent::Auto
                }
            };
            auth.check_write(&dev.id, intent, required)?;
        }
        let before = self.health_json(&dev, &endpoint);
        let act_id = format!(
            "act-{}",
            self.next_act_id.fetch_add(1, Ordering::SeqCst) + 1
        );
        // A single logic analyzer cannot serve two overlapping captures; fail
        // fast with a structured busy error instead of letting two sigrok-cli
        // processes race over USB.
        let _logic_capture_guard = if params.with_logic {
            let wait_ms = cfg
                .logic_capture
                .as_ref()
                .map(Self::watch_wait_ms)
                .unwrap_or(0);
            Some(self.begin_logic_capture(wait_ms)?)
        } else {
            None
        };
        let logic_capture = if params.with_logic {
            let lc = cfg.logic_capture.clone().ok_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    "`--with-logic` requested but workspace.toml has no [logic_capture] section",
                    "Add `[logic_capture] backend = \"sigrok-cli\" ...` or omit --with-logic.",
                )
            })?;
            let backend = crate::logic_backend_from_config(&lc);
            if !backend.is_available() {
                return Err(BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!(
                        "logic capture backend `{}` is not available",
                        backend.backend_name()
                    ),
                    "Install sigrok-cli or set `[logic_capture] binary = \"<path>\"`.",
                ));
            }
            let duration_ms = lc.duration_ms.unwrap_or_else(|| match action {
                "tx" | "repl_exec" => 700,
                // A reset restarts the MCU; give the firmware time to boot and
                // emit at least two PA2 SYNC anchors before closing the capture.
                "reset" => 3000,
                "flash" => 5000,
                _ => 700,
            });
            let tmp_dir = self.store.dir().join("logic_tmp");
            std::fs::create_dir_all(&tmp_dir).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("cannot create logic capture directory: {e}"),
                    "Check workspace permissions.",
                )
            })?;
            let vcd_path = tmp_dir.join(format!("{act_id}.vcd"));
            let backend_name = backend.backend_name().to_string();
            let capture_start_ns = self.clock.now_ns();
            let vcd_clone = vcd_path.clone();
            let handle = std::thread::Builder::new()
                .name("emb-logic-capture".into())
                .spawn(move || {
                    let res = backend.capture_to_vcd(&vcd_clone, duration_ms);
                    (vcd_clone, res)
                })
                .map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to spawn logic capture thread: {e}"),
                        "Retry.",
                    )
                })?;
            let lead = (duration_ms / 10).clamp(5, 50);
            std::thread::sleep(Duration::from_millis(lead));
            Some(LogicCaptureGuard {
                lc,
                backend_name,
                capture_start_ns,
                duration_ms,
                vcd_path,
                handle: Some(handle),
            })
        } else {
            None
        };
        let mut port_id_out: Option<String> = target_port.as_ref().map(|p| p.port_id.clone());
        let extra: Value;
        match action {
            "tx" => {
                let p = target_port.as_ref().expect("tx requires port");
                let ep = format!("{}.{}", dev.id, p.port_id);
                let rt = self.port_runtime(&ep)?;
                let payload = params.payload.clone().unwrap_or_default().into_bytes();
                rt.writer.enqueue(payload.clone())?;
                let now = self.clock.now_ns();
                let event = RawEvent {
                    endpoint_id: EndpointId(ep.clone()),
                    ts_ns: now,
                    dir: Direction::Tx,
                    payload: payload.clone(),
                    flags: 0,
                };
                self.ring.lock().unwrap().push_event(event.clone());
                let _ = self.store.append_event(event);
                port_id_out = Some(p.port_id.clone());
                extra = json!({"bytes_sent": payload.len(), "endpoint": ep});
            }
            "repl_exec" => {
                let p = target_port.as_ref().expect("repl_exec requires port");
                let ep = format!("{}.{}", dev.id, p.port_id);
                let rt = self.port_runtime(&ep)?;
                let mut payload = params.payload.clone().unwrap_or_default().into_bytes();
                payload.push(b'\n');
                rt.writer.enqueue(payload.clone())?;
                let now = self.clock.now_ns();
                let event = RawEvent {
                    endpoint_id: EndpointId(ep.clone()),
                    ts_ns: now,
                    dir: Direction::Tx,
                    payload: payload.clone(),
                    flags: 0,
                };
                self.ring.lock().unwrap().push_event(event.clone());
                let _ = self.store.append_event(event);
                std::thread::sleep(Duration::from_millis(30));
                let recent_logs: Vec<String> = {
                    let ring = self.ring.lock().unwrap();
                    let logs = ring.recent_logs_for_endpoint(
                        &ep,
                        5_000_000_000,
                        self.clock.now_ns(),
                    );
                    logs.into_iter()
                        .rev()
                        .take(4)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .map(|l| l.text)
                        .collect()
                };
                port_id_out = Some(p.port_id.clone());
                extra = json!({
                    "bytes_sent": payload.len(),
                    "endpoint": ep,
                    "repl_command": params.payload.clone(),
                    "recent_logs": recent_logs,
                });
            }
            "flash" => {
                let elf_value = params
                    .elf_path
                    .clone()
                    .or_else(|| dev.elf_path.clone())
                    .ok_or_else(|| {
                        BenchError::new(
                            ErrorCode::ProbeBusy,
                            format!("device `{}` has no elf_path configured", dev.id),
                            "Set `elf_path` in workspace.toml or pass `--elf-path <file>`.",
                        )
                    })?;
                let elf_path = resolve_relative(&self.workspace_path, &elf_value);
                extra = self.transaction_flash(&dev, &elf_path)?;
            }
            "reset" => {
                extra = self.transaction_reset(&dev)?;
            }
            "release_probe" => {
                let backend = self.backend_for(&dev.id);
                backend.release()?;
                let endpoints: Vec<String> = dev
                    .ports
                    .iter()
                    .map(|p| format!("{}.{}", dev.id, p.port_id))
                    .collect();
                for ep in &endpoints {
                    self.state
                        .set_admin_intent(ep, AdminIntent::ReleasedToExternal);
                    self.state.set_actual_state(ep, ActualState::Offline);
                }
                extra = json!({"released": true, "ports": endpoints});
            }
            "reattach" => {
                let backend = self.backend_for(&dev.id);
                backend.reattach()?;
                let endpoints: Vec<String> = dev
                    .ports
                    .iter()
                    .map(|p| format!("{}.{}", dev.id, p.port_id))
                    .collect();
                for ep in &endpoints {
                    self.state.set_admin_intent(ep, AdminIntent::Auto);
                }
                let serial_eps: Vec<String> = dev
                    .ports
                    .iter()
                    .filter(|p| p.kind != "rtt_swd")
                    .map(|p| format!("{}.{}", dev.id, p.port_id))
                    .collect();
                let deadline = Instant::now() + Duration::from_millis(800);
                loop {
                    if serial_eps.is_empty() {
                        break;
                    }
                    let snap = self.state.snapshot();
                    let all_connected = serial_eps.iter().all(|ep| {
                        snap.ports.iter().any(|p| {
                            p.endpoint_id.0 == *ep && p.actual_state == ActualState::Connected
                        })
                    });
                    if all_connected || Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let snap = self.state.snapshot();
                let connected_ports: Vec<String> = serial_eps
                    .iter()
                    .filter(|ep| {
                        snap.ports.iter().any(|p| {
                            p.endpoint_id.0 == **ep && p.actual_state == ActualState::Connected
                        })
                    })
                    .cloned()
                    .collect();
                extra = json!({
                    "reattached": true,
                    "ports": endpoints,
                    "connected_ports": connected_ports,
                });
            }
            _ => unreachable!(),
        }
        let mut after = self.health_json(&dev, &endpoint);
        if let (Some(obj), Value::Object(extra_obj)) = (after.as_object_mut(), extra) {
            for (k, v) in extra_obj {
                obj.insert(k, v);
            }
        }
        if let Some(mut cap) = logic_capture {
            let lc = cap.lc.clone();
            let backend_name = cap.backend_name.clone();
            let capture_start_ns = cap.capture_start_ns;
            let cap_duration_ms = cap.duration_ms;
            let mut logic_json = match cap.join() {
                Some(Ok((vcd_path, Ok(())))) => match read_capture_text(&vcd_path, "capture VCD") {
                    Ok(vcd_text) => {
                        let channel_map = lc
                            .channels
                            .as_deref()
                            .map(storage::parse_channel_map)
                            .filter(|m| !m.is_empty());
                        match storage::parse_vcd(&vcd_text, &dev.id, 0, channel_map.as_deref()) {
                            Ok(import) => match self.ingest_digital_import_with_sync(
                                &import,
                                0,
                                capture_start_ns,
                                1.0,
                                Some(lc.sample_rate_hz.unwrap_or(24_000_000) as f64),
                                lc.spi_mode,
                            ) {
                                Ok((stats, decode, eff_anchor_ns, eff_offset_ns, eff_scale)) => json!({
                                    "backend": backend_name,
                                    "segment_seq": stats.segment_seq,
                                    "transitions": stats.transitions,
                                    "signals": import.signals.iter().map(|(b, n)| json!({"bit": b, "name": n})).collect::<Vec<_>>(),
                                    "spi_words": decode.spi_words,
                                    "i2c_transactions": decode.i2c_transactions,
                                    "uart_bytes": decode.uart_bytes,
                                    "decoded_frames": decode.frames.len(),
                                    "sync": self.sync_status.lock().unwrap().get(&dev.id).cloned(),
                                    "frames": decode.frames.iter().take(20).map(|f| json!({
                                        "protocol": f.protocol,
                                        "ts_ns": align_ts(f.ts_ns, eff_anchor_ns, eff_offset_ns, eff_scale),
                                        "summary": f.summary,
                                    })).collect::<Vec<_>>(),
                                }),
                                Err(e) => json!({
                                    "backend": backend_name,
                                    "error": format!("digital import failed: {}", e.detail),
                                }),
                            },
                            Err(e) => json!({
                                "backend": backend_name,
                                "error": format!("VCD parse failed: {}", e.detail),
                            }),
                        }
                    }
                    Err(e) => json!({
                        "backend": backend_name,
                        "error": format!("cannot read capture VCD: {}", e.detail),
                    }),
                },
                Some(Ok((_, Err(e)))) => json!({
                    "backend": backend_name,
                    "error": e.detail,
                }),
                Some(Err(_)) => json!({
                    "backend": backend_name,
                    "error": "logic capture thread panicked",
                }),
                None => json!({
                    "backend": backend_name,
                    "error": "logic capture thread was already joined",
                }),
            };
            // A reset/mid-stream capture often yields only one PA2 SYNC pulse
            // (200 ms period); extend the window once rather than reporting a
            // degraded asof_fallback as the final answer.
            let needs_retry = logic_json
                .get("sync")
                .and_then(|s| s.get("reason_code"))
                .and_then(|r| r.as_str())
                .map(|r| r == "INSUFFICIENT_ANCHORS" || r == "NO_SYNC_PULSE")
                .unwrap_or(false)
                && logic_json.get("error").is_none();
            if needs_retry {
                let extended = (cap_duration_ms * 2).min(6000).max(cap_duration_ms + 400);
                let mut retry = self.capture_logic_window(
                    &lc,
                    &dev.id,
                    self.clock.now_ns(),
                    extended,
                    &format!("{act_id}-retry"),
                );
                if let Some(obj) = retry.as_object_mut() {
                    obj.insert("auto_extended_ms".into(), json!(extended));
                }
                if retry.get("error").is_none() {
                    logic_json = retry;
                }
            }
            if let Some(obj) = after.as_object_mut() {
                obj.insert("logic".into(), logic_json);
            }
        }
        let mut annotation_processed = false;
        if let Some(ann_id) = &params.ref_annotation_id {
            annotation_processed = self.ring.lock().unwrap().mark_annotation_processed(ann_id);
            let _ = self.store.mark_annotation_processed(ann_id);
        }
        if annotation_processed {
            if let Some(obj) = after.as_object_mut() {
                obj.insert("annotation_processed".into(), json!(true));
            }
        }
        let record = ActionRecord {
            act_id: act_id.clone(),
            ts_ns: self.clock.now_ns(),
            device_id: dev.id.clone(),
            action: action.to_string(),
            params_json: serde_json::to_string(&params).unwrap_or_default(),
            ref_annotation_id: params.ref_annotation_id.clone(),
            before_summary: before.to_string(),
            after_summary: after.to_string(),
            state_rev: self.state.state_rev(),
        };
        let log_row = ActionLogRow {
            act_id: record.act_id.clone(),
            ts_ns: record.ts_ns,
            device_id: record.device_id.clone(),
            action: record.action.clone(),
            params_json: record.params_json.clone(),
            ref_annotation_id: record.ref_annotation_id.clone(),
            before_summary: Some(record.before_summary.clone()),
            after_summary: Some(record.after_summary.clone()),
            state_rev: record.state_rev as i64,
        };
        self.action_log.lock().unwrap().push(record);
        let _ = self.store.insert_action_log(&log_row);
        Ok(ActResult {
            act_id,
            device_id: dev.id,
            port_id: port_id_out,
            action: action.to_string(),
            before,
            after,
        })
    }

    pub fn control(
        self: &Arc<Self>,
        action: &str,
        device_id: Option<&str>,
        params: Value,
    ) -> Result<Value, BenchError> {
        match action {
            "scan" => Ok(scan_devices_json(&self.discovery_roots)),
            "apply_config" => {
                let cfg = if let Some(toml_text) = params
                    .get("config_toml")
                    .and_then(|v| v.as_str())
                    .or_else(|| params.get("workspace_toml").and_then(|v| v.as_str()))
                {
                    parse_workspace_toml(toml_text)?
                } else if let Some(path) = params.get("path").and_then(|v| v.as_str()) {
                    let p = resolve_relative(&self.workspace_path, path);
                    load_workspace_file(&p)?
                } else {
                    return Err(invalid_param(
                        "apply_config requires `config_toml` or `path`",
                    ));
                };
                self.apply_config(cfg)
            }
            "update_note" => self.control_update_note(device_id, &params),
            "add_annotation" => self.control_add_annotation(device_id, &params),
            "import_vcd" => self.control_import_digital(device_id, &params, true),
            "import_csv" => self.control_import_digital(device_id, &params, false),
            "capture_logic" => self.control_capture_logic(device_id, &params),
            "export" => self.control_export(&params),
            "lock" => {
                self.set_human_lock(true);
                Ok(json!({
                    "human_lock": true,
                    "state_rev": self.state.state_rev(),
                    "detail": "AI write primitives now return LOCKED_BY_HUMAN",
                }))
            }
            "unlock" => {
                self.set_human_lock(false);
                Ok(json!({
                    "human_lock": false,
                    "state_rev": self.state.state_rev(),
                    "detail": "human lock released",
                }))
            }
            "pause" => self.control_set_intent(device_id, &params, "pause", AdminIntent::PausedByHuman),
            "resume" => self.control_set_intent(device_id, &params, "resume", AdminIntent::Auto),
            other => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("unknown ctl action `{other}`"),
                "Use one of: scan, apply_config, import_vcd, import_csv, capture_logic, export, update_note, add_annotation, lock, unlock, pause, resume.",
            )),
        }
    }

    fn control_set_intent(
        &self,
        device_id: Option<&str>,
        params: &Value,
        action: &str,
        intent: AdminIntent,
    ) -> Result<Value, BenchError> {
        let dev_id = device_id.ok_or_else(|| {
            invalid_param(&format!("{action} requires device_id (and optional port_id)"))
        })?;
        let cfg = self.config.lock().unwrap().clone();
        let dev = cfg.devices.iter().find(|d| d.id == dev_id).ok_or_else(|| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("unknown device `{dev_id}`"),
                "Check device ids in workspace.toml.",
            )
        })?;
        let port_id = params.get("port_id").and_then(|v| v.as_str());
        let endpoints: Vec<String> = match port_id {
            Some(pid) => {
                if !dev.ports.iter().any(|p| p.port_id == pid) {
                    return Err(BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("unknown port `{pid}` on device `{dev_id}`"),
                        "Check port_id in workspace.toml.",
                    ));
                }
                vec![format!("{dev_id}.{pid}")]
            }
            None => dev
                .ports
                .iter()
                .map(|p| format!("{}.{}", dev_id, p.port_id))
                .collect(),
        };
        if endpoints.is_empty() {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("device `{dev_id}` has no ports"),
                "Add ports to workspace.toml.",
            ));
        }
        for ep in &endpoints {
            self.state.set_admin_intent(ep, intent);
            if intent == AdminIntent::PausedByHuman {
                self.state.set_actual_state(ep, ActualState::Offline);
            }
        }
        if intent == AdminIntent::Auto {
            // Best-effort wait for the worker to reconnect after resume.
            let deadline = Instant::now() + Duration::from_millis(800);
            loop {
                let snap = self.state.snapshot();
                let all_connected = endpoints.iter().all(|ep| {
                    snap.ports.iter().any(|p| {
                        p.endpoint_id.0 == *ep && p.actual_state == ActualState::Connected
                    })
                });
                if all_connected || Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(json!({
            "action": action,
            "ports": endpoints,
            "state": self.state.snapshot(),
        }))
    }

    /// Stream `samples` | `events` | `frames` to CSV / JSONL. Bypasses the
    /// `emb sql` 64 KB response cap by writing directly to a file.
    pub fn control_export(&self, params: &Value) -> Result<Value, BenchError> {
        let table = params
            .get("table")
            .or_else(|| params.get("kind"))
            .or_else(|| params.get("dataset"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_param("export requires `table` (samples|events|frames)"))?
            .to_ascii_lowercase();
        if !matches!(table.as_str(), "samples" | "events" | "frames") {
            return Err(invalid_param("export table must be samples|events|frames"));
        }
        let format = params
            .get("format")
            .and_then(|v| v.as_str())
            .unwrap_or("csv")
            .to_ascii_lowercase();
        if !matches!(format.as_str(), "csv" | "jsonl") {
            return Err(invalid_param("export format must be csv|jsonl"));
        }
        let path = if let Some(p) = params
            .get("path")
            .or_else(|| params.get("out"))
            .or_else(|| params.get("output"))
            .and_then(|v| v.as_str())
        {
            resolve_relative(&self.workspace_path, p)
        } else {
            self.store
                .dir()
                .join("exports")
                .join(format!("{table}.{format}"))
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("cannot create export directory: {e}"),
                    "Check workspace permissions.",
                )
            })?;
        }
        let limit = params
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| n.max(1) as usize);
        let query = storage::ExportQuery {
            table: table.clone(),
            format: format.clone(),
            since_ns: params.get("since_ns").and_then(|v| v.as_i64()),
            until_ns: params.get("until_ns").and_then(|v| v.as_i64()),
            limit,
        };
        let started = Instant::now();
        self.store.flush()?;
        let file = std::fs::File::create(&path).map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("cannot create export file {}: {e}", path.display()),
                "Pass a writable `path` relative to workspace.toml or absolute.",
            )
        })?;
        let mut writer = std::io::BufWriter::new(file);
        let stats = storage::export_table(&self.store, &query, &mut writer)?;
        use std::io::Write;
        writer.flush().map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("export flush failed: {e}"),
                "Check disk space and retry.",
            )
        })?;
        Ok(json!({
            "action": "export",
            "exported": true,
            "table": stats.table,
            "format": stats.format,
            "path": path.display().to_string(),
            "rows": stats.rows,
            "bytes": stats.bytes,
            "truncated": stats.truncated,
            "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
        }))
    }

    /// Read-only logic analyzer capture (never touches MCU state, no grant).
    fn control_capture_logic(
        self: &Arc<Self>,
        device_id: Option<&str>,
        params: &Value,
    ) -> Result<Value, BenchError> {
        let cfg = self.config.lock().unwrap().clone();
        let dev_id = device_id
            .map(|s| s.to_string())
            .or_else(|| {
                params
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .or_else(|| {
                if cfg.devices.len() == 1 {
                    Some(cfg.devices[0].id.clone())
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                invalid_param("capture_logic requires device_id when workspace has multiple devices")
            })?;
        let lc = cfg.logic_capture.clone().ok_or_else(|| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                "`capture_logic` requested but workspace.toml has no [logic_capture] section",
                "Add `[logic_capture] backend = \"sigrok-cli\" ...` to workspace.toml.",
            )
        })?;
        let duration_ms = params
            .get("duration_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| lc.duration_ms.unwrap_or(700));
        let mut lc_eff = lc.clone();
        if let Some(rate) = params.get("sample_rate_hz").and_then(|v| v.as_u64()) {
            lc_eff.sample_rate_hz = Some(rate);
        }
        if let Some(mode) = params.get("spi_mode").and_then(|v| v.as_u64()) {
            if mode > 3 {
                return Err(invalid_param("spi_mode must be 0..3"));
            }
            lc_eff.spi_mode = Some(mode as u8);
        }
        let _guard = self.begin_logic_capture(Self::watch_wait_ms(&lc_eff))?;
        let tag = format!("ctl-{}", self.clock.now_ns());
        let mut result = self.capture_logic_with_anchor_retry(
            &lc_eff,
            &dev_id,
            self.clock.now_ns(),
            duration_ms,
            &tag,
        );
        if let Some(obj) = result.as_object_mut() {
            obj.insert("action".into(), json!("capture_logic"));
            obj.insert("device_id".into(), json!(dev_id));
            obj.insert("read_only".into(), json!(true));
        }
        Ok(result)
    }

    fn control_import_digital(
        &self,
        device_id: Option<&str>,
        params: &Value,
        is_vcd: bool,
    ) -> Result<Value, BenchError> {
        let path_str = params
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_param("import requires `path`"))?;
        let path = resolve_relative(&self.workspace_path, path_str);
        let text = read_capture_text(&path, if is_vcd { "VCD file" } else { "CSV file" })?;
        let cfg = self.config.lock().unwrap().clone();
        let dev_id = device_id
            .map(|s| s.to_string())
            .or_else(|| {
                params
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .or_else(|| {
                if cfg.devices.len() == 1 {
                    Some(cfg.devices[0].id.clone())
                } else {
                    None
                }
            })
            .ok_or_else(|| {
                invalid_param("import requires device_id when workspace has multiple devices")
            })?;
        let bank_id = params.get("bank_id").and_then(|v| v.as_u64()).unwrap_or(0) as u8;
        let channel_map = params
            .get("channels")
            .and_then(|v| v.as_str())
            .map(storage::parse_channel_map)
            .or_else(|| {
                cfg.logic_capture
                    .as_ref()
                    .and_then(|lc| lc.channels.as_deref())
                    .map(storage::parse_channel_map)
            })
            .filter(|m| !m.is_empty());
        let import = if is_vcd {
            storage::parse_vcd(&text, &dev_id, bank_id, channel_map.as_deref())?
        } else {
            storage::parse_csv_digital(&text, &dev_id, bank_id, channel_map.as_deref())?
        };
        let anchor_ns = params.get("anchor_ns").and_then(|v| v.as_i64()).unwrap_or(0);
        let time_offset_ns = params
            .get("time_offset_ns")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| self.clock.now_ns().saturating_sub(import.end_ts_ns));
        let time_scale = params
            .get("time_scale")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        let sample_rate_hz = params
            .get("sample_rate_hz")
            .and_then(|v| v.as_f64())
            .or_else(|| {
                cfg.logic_capture
                    .as_ref()
                    .and_then(|lc| lc.sample_rate_hz.map(|r| r as f64))
            });
        let spi_mode = params
            .get("spi_mode")
            .and_then(|v| v.as_u64())
            .map(|v| v as u8)
            .or_else(|| cfg.logic_capture.as_ref().and_then(|lc| lc.spi_mode));
        if let Some(mode) = spi_mode {
            if mode > 3 {
                return Err(invalid_param("spi_mode must be 0..3"));
            }
        }
        let (stats, decode, eff_anchor_ns, eff_time_offset_ns, eff_time_scale) = self
            .ingest_digital_import_with_sync(
                &import,
                anchor_ns,
                time_offset_ns,
                time_scale,
                sample_rate_hz,
                spi_mode,
            )?;
        let aligned_start = align_ts(
            import.start_ts_ns,
            eff_anchor_ns,
            eff_time_offset_ns,
            eff_time_scale,
        );
        let aligned_end = align_ts(
            import.end_ts_ns,
            eff_anchor_ns,
            eff_time_offset_ns,
            eff_time_scale,
        );
        let sync = self.sync_status.lock().unwrap().get(&dev_id).cloned();
        Ok(json!({
            "imported": true,
            "format": if is_vcd { "vcd" } else { "csv" },
            "device_id": dev_id,
            "bank_id": bank_id,
            "segment_seq": stats.segment_seq,
            "file_path": stats.file_path,
            "transitions": stats.transitions,
            "signals": import.signals.iter().map(|(b, n)| json!({"bit": b, "name": n})).collect::<Vec<_>>(),
            "start_ts_ns": import.start_ts_ns,
            "end_ts_ns": import.end_ts_ns,
            "aligned_start_ts_ns": aligned_start,
            "aligned_end_ts_ns": aligned_end,
            "sync": sync,
            "spi_words": decode.spi_words,
            "i2c_transactions": decode.i2c_transactions,
            "uart_bytes": decode.uart_bytes,
            "decoded_frames": decode.frames.len(),
        }))
    }

    fn control_update_note(
        &self,
        device_id: Option<&str>,
        params: &Value,
    ) -> Result<Value, BenchError> {
        let dev_id = device_id
            .map(|s| s.to_string())
            .or_else(|| {
                params
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
            })
            .ok_or_else(|| invalid_param("update_note requires device_id"))?;
        let note_val = params
            .get("note")
            .ok_or_else(|| invalid_param("update_note requires `note` (string or null)"))?;
        let note = match note_val {
            Value::Null => None,
            Value::String(s) => Some(s.clone()),
            _ => return Err(invalid_param("`note` must be a string or null")),
        };
        let mut cfg = self.config.lock().unwrap().clone();
        let dev = cfg
            .devices
            .iter_mut()
            .find(|d| d.id == dev_id)
            .ok_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("unknown device `{dev_id}`"),
                    "Check device ids in workspace.toml.",
                )
            })?;
        dev.note = note.clone();
        save_workspace_file(&self.workspace_path, &cfg)?;
        *self.config.lock().unwrap() = cfg;
        let _ = self.store.meta().update_device_note(&dev_id, note.as_deref());
        self.state.bump();
        Ok(json!({"device_id": dev_id, "note": note}))
    }

    fn control_add_annotation(
        &self,
        device_id: Option<&str>,
        params: &Value,
    ) -> Result<Value, BenchError> {
        let start = params
            .get("start_ts_ns")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| invalid_param("add_annotation requires integer start_ts_ns"))?;
        let end = params
            .get("end_ts_ns")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| invalid_param("add_annotation requires integer end_ts_ns"))?;
        if end < start {
            return Err(invalid_param("end_ts_ns must be >= start_ts_ns"));
        }
        let label = params
            .get("label")
            .and_then(|v| v.as_str())
            .ok_or_else(|| invalid_param("add_annotation requires string label"))?
            .to_string();
        let dev_id = device_id.map(|s| s.to_string()).or_else(|| {
            params
                .get("device_id")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });
        if let Some(d) = &dev_id {
            let cfg = self.config.lock().unwrap();
            if !cfg.devices.iter().any(|x| &x.id == d) {
                return Err(BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("unknown device `{d}`"),
                    "Check device ids in workspace.toml.",
                ));
            }
        }
        let id = format!(
            "ann-{}",
            self.next_ann_id.fetch_add(1, Ordering::SeqCst) + 1
        );
        let ann = self.ring.lock().unwrap().add_annotation(
            id.clone(),
            dev_id.clone(),
            start,
            end,
            label.clone(),
        );
        let _ = self.store.insert_annotation(&AnnotationRow {
            annotation_id: ann.annotation_id.clone(),
            device_id: ann.device_id.clone(),
            start_ts_ns: ann.start_ts_ns,
            end_ts_ns: ann.end_ts_ns,
            label: ann.label.clone(),
            processed: ann.processed,
        });
        self.state.bump();
        Ok(json!({
            "annotation_id": ann.annotation_id,
            "device_id": ann.device_id,
            "start_ts_ns": ann.start_ts_ns,
            "end_ts_ns": ann.end_ts_ns,
            "label": ann.label,
            "processed": ann.processed,
        }))
    }

    pub fn apply_config(
        self: &Arc<Self>,
        new_cfg: WorkspaceConfig,
    ) -> Result<Value, BenchError> {
        new_cfg.validate()?;
        save_workspace_file(&self.workspace_path, &new_cfg)?;
        self.stop_logic_watch();
        let old_cfg = {
            let mut c = self.config.lock().unwrap();
            let old = c.clone();
            *c = new_cfg.clone();
            old
        };
        let old_sigs = endpoint_signatures(&old_cfg);
        let new_sigs = endpoint_signatures(&new_cfg);
        let mut to_stop = HashSet::new();
        for (ep, sig) in &old_sigs {
            if new_sigs.get(ep) != Some(sig) {
                to_stop.insert(ep.clone());
            }
        }
        let stopped: Vec<String> = to_stop.iter().cloned().collect();
        self.stop_endpoints(&to_stop);
        let mut started = Vec::new();
        for dev in &new_cfg.devices {
            for port in &dev.ports {
                let ep = format!("{}.{}", dev.id, port.port_id);
                if old_sigs.get(&ep) != new_sigs.get(&ep) {
                    self.start_port(dev, port);
                    started.push(ep);
                }
            }
        }
        let kept: Vec<String> = new_sigs
            .keys()
            .filter(|ep| old_sigs.get(*ep) == new_sigs.get(*ep))
            .cloned()
            .collect();
        self.state.bump();
        self.start_logic_watch();
        Ok(json!({
            "applied": true,
            "started": started,
            "stopped": stopped,
            "kept": kept,
            "device_count": new_cfg.devices.len(),
        }))
    }
}

fn host_epoch_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn is_port_status_line(text: &str) -> bool {
    let t = text.trim();
    t == "port connected"
        || t.starts_with("WARN: port open failed:")
        || t.starts_with("WARN: port read failed:")
}

fn align_ts(ts_ns: i64, anchor_ns: i64, time_offset_ns: i64, time_scale: f64) -> i64 {
    anchor_ns
        + (((ts_ns - anchor_ns) as f64) * time_scale).round() as i64
        + time_offset_ns
}

fn bytes_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

impl Drop for WorkspaceRuntime {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod stage3_tests {
    use super::*;

    #[test]
    fn spectrum_and_observe_hints_use_measured_stream_quality() {
        let dir = tempfile::tempdir().unwrap();
        let pty = transport::pty::PtyPair::new().unwrap();
        let toml = format!(
            r#"
[recording]
mode = "ring"
ram_ring_minutes = 5
ring_max_minutes = 30
ring_max_gb = 4.0
disk_free_floor_gb = 5.0

[[device]]
id = "dev"
alias = "Unit"
bind = {{ path = "{}" }}

[[device.ports]]
port_id = "uart"
kind = "uart"
baud = 115200
framing = {{ mode = "line" }}
parser = "csv"
channels = 1
"#,
            pty.slave_path_string()
        );
        let ws = dir.path().join("workspace.toml");
        std::fs::write(&ws, toml).unwrap();
        let rt = WorkspaceRuntime::open(ws).unwrap();
        let port = rt
            .ports
            .lock()
            .unwrap()
            .get("dev.uart")
            .cloned()
            .expect("port");
        let fs_hz = 1000.0f64;
        let n = 1024usize;
        let freq = 50.0f64;
        {
            let mut sampler = port.sampler.lock().unwrap();
            let mut ring = rt.ring.lock().unwrap();
            for i in 0..n {
                let ts_ns = (i as f64 * 1e9 / fs_hz) as i64;
                let value = (2.0 * std::f64::consts::PI * freq * i as f64 / fs_hz).sin();
                ring.push_samples("dev.uart", &["ch0".to_string()], &[value as f32], ts_ns);
                sampler.record_frame(ts_ns);
            }
        }

        let report = rt
            .spectrum(&SpectrumParams {
                endpoint_id: "dev.uart".into(),
                channel_id: "ch0".into(),
                window_sec: Some(10.0),
                top_n: Some(3),
                filter: Some(dsp::FilterSpec {
                    kind: "lowpass".into(),
                    cutoff_hz: 80.0,
                    q: 0.707,
                }),
                workspace: None,
            })
            .unwrap();
        assert!(
            !report.suppressed_due_to_jitter,
            "quality={:?}",
            report.quality
        );
        let top = report.top_peaks.first().expect("top peak");
        assert!((top.freq_hz - freq).abs() < 1.5, "peak {}", top.freq_hz);
        assert_eq!(report.fundamental_hz.unwrap().round(), 50.0);
        let cmp = report.filtered.expect("filter comparison");
        assert!((cmp.after_peak_hz.unwrap() - freq).abs() < 1.5);
        assert!(cmp.attenuation_db < 0.0);

        let summary = rt.observe(None, 10.0);
        let hints = summary.spectral_hints.as_ref().expect("spectral hints");
        assert!(!hints.is_empty());
        assert_eq!(hints[0].endpoint_id.0, "dev.uart");
        assert_eq!(hints[0].channel_id, "ch0");
        assert!((hints[0].peak_hz - freq).abs() < 1.5);
        let encoded = serde_json::to_vec(&summary).unwrap();
        assert!(encoded.len() <= OBSERVE_MAX_BYTES);
        rt.shutdown();
    }
}
