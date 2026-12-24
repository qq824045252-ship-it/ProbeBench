//! `.spt/` session package orchestrator: hot-tail WAL, Parquet sealing,
//! MinMax pyramid, ring eviction, crash recovery and SQL query entry point.

use crate::duck::{self, DuckCache, SqlResult, SQL_DEFAULT_LIMIT};
use crate::hot_tail::{
    append_hot_records, recover_hot_tail, truncate_hot_tail, HotPayload,
};
use crate::meta::{
    ActionLogRow, AnnotationRow, DeviceRow, MetaDb, MinMaxRow, SegmentRecord,
};
use crate::parquet_store::{
    for_each_event, for_each_sample, write_events_parquet, write_samples_parquet,
};
use crate::RecordingMode;
use core_model::{BenchError, ErrorCode, Direction, RawEvent, SamplePoint};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const MINMAX_BUCKET_NS: i64 = 1_000_000; // 1 ms

#[derive(Debug, Clone)]
pub struct SptConfig {
    pub mode: RecordingMode,
    pub ring_max_minutes: u32,
    pub ring_max_gb: f64,
    pub disk_free_floor_gb: f64,
    pub sample_flush_threshold: usize,
    pub event_flush_threshold: usize,
    pub max_pending_span_ns: i64,
}

impl Default for SptConfig {
    fn default() -> Self {
        Self {
            mode: RecordingMode::Ring,
            ring_max_minutes: 30,
            ring_max_gb: 4.0,
            disk_free_floor_gb: 5.0,
            sample_flush_threshold: 50_000,
            event_flush_threshold: 5_000,
            max_pending_span_ns: 5_000_000_000,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct FlushStats {
    pub segments_written: usize,
    pub samples_flushed: usize,
    pub events_flushed: usize,
    pub bytes_written: u64,
}

struct SptInner {
    pending_samples: Vec<SamplePoint>,
    pending_events: Vec<RawEvent>,
    pending_samples_seq: Option<u64>,
    pending_events_seq: Option<u64>,
    next_seq: u64,
    recording_enabled: bool,
}

pub struct SptStore {
    dir: PathBuf,
    meta: MetaDb,
    config: SptConfig,
    inner: Mutex<SptInner>,
    duck_cache: DuckCache,
}

/// Workspace `<stem>.spt/` directory next to `workspace.toml`.
pub fn spt_dir_for_workspace(workspace_toml: &Path) -> PathBuf {
    workspace_toml.with_extension("spt")
}

fn spt_err(action: &str, e: impl std::fmt::Display) -> BenchError {
    BenchError::new(
        ErrorCode::ProbeBusy,
        format!(".spt {action} failed: {e}"),
        "Check workspace directory permissions and free disk space.",
    )
}

impl SptStore {
    pub fn open(dir: impl Into<PathBuf>, config: SptConfig) -> Result<Self, BenchError> {
        let dir = dir.into();
        std::fs::create_dir_all(dir.join("segments")).map_err(|e| spt_err("mkdir", e))?;
        let meta = MetaDb::open(&dir.join("meta.sqlite"))?;
        let hot_path = dir.join("hot_tail.bin");

        // Idempotent crash recovery: replay valid hot-tail records that were not
        // yet committed to Parquet/segment_index, then truncate the tail.
        let recovered = recover_hot_tail(&hot_path)?;
        let mut grouped: BTreeMap<u64, Vec<HotPayload>> = BTreeMap::new();
        let mut max_recovered_seq = 0u64;
        for (hdr, payload) in recovered {
            max_recovered_seq = max_recovered_seq.max(hdr.segment_seq);
            grouped.entry(hdr.segment_seq).or_default().push(payload);
        }
        let mut max_seq = meta.max_segment_seq()?.max(max_recovered_seq);
        let mut next_seq = max_seq + 1;
        let mut recovery_stats = FlushStats::default();
        for (seq, payloads) in grouped {
            max_seq = max_seq.max(seq);
            let existing = meta.segment_kind(seq)?;
            let mut samples = Vec::new();
            let mut events = Vec::new();
            for p in payloads {
                match p {
                    HotPayload::Sample(s) => samples.push(s),
                    HotPayload::Event(e) => events.push(e),
                }
            }
            // Already committed before crash: never re-segment that kind, but
            // still replay the other kind if it was pending under the same seq.
            if existing.as_deref() == Some("samples") {
                samples.clear();
            }
            if existing.as_deref() == Some("events") {
                events.clear();
            }
            if !samples.is_empty() {
                let sample_seq = if existing.is_some() { next_seq } else { seq };
                if sample_seq == next_seq {
                    next_seq += 1;
                }
                max_seq = max_seq.max(sample_seq);
                seal_samples(&dir, &meta, sample_seq, &samples, &mut recovery_stats)?;
            }
            if !events.is_empty() {
                let event_seq = if existing.is_none() && samples.is_empty() {
                    seq
                } else {
                    next_seq
                };
                if event_seq == next_seq {
                    next_seq += 1;
                }
                max_seq = max_seq.max(event_seq);
                seal_events(&dir, &meta, event_seq, &events, &mut recovery_stats)?;
            }
        }
        truncate_hot_tail(&hot_path)?;
        next_seq = next_seq.max(max_seq + 1);

        let store = Self {
            dir,
            meta,
            config,
            duck_cache: DuckCache::default(),
            inner: Mutex::new(SptInner {
                pending_samples: Vec::new(),
                pending_events: Vec::new(),
                pending_samples_seq: None,
                pending_events_seq: None,
                next_seq,
                recording_enabled: true,
            }),
        };
        if !recovered_is_empty(&recovery_stats) {
            // Best effort retention after recovery.
            let _ = store.enforce_retention(0);
        }
        Ok(store)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn meta(&self) -> &MetaDb {
        &self.meta
    }

    pub fn config(&self) -> &SptConfig {
        &self.config
    }

    pub(crate) fn alloc_segment_seq(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let seq = inner.next_seq;
        inner.next_seq += 1;
        seq
    }

    pub fn append_samples(&self, samples: &[SamplePoint]) -> Result<(), BenchError> {
        if samples.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap();
        if !inner.recording_enabled {
            return Ok(());
        }
        let now_ns = samples.last().map(|s| s.ts_ns).unwrap_or(0);
        if self.stop_if_disk_below_floor(&mut inner, now_ns) {
            return Ok(());
        }
        if inner.pending_samples_seq.is_none() {
            inner.pending_samples_seq = Some(inner.next_seq);
            inner.next_seq += 1;
        }
        let seq = inner.pending_samples_seq.unwrap();
        let records: Vec<(u64, HotPayload)> = samples
            .iter()
            .cloned()
            .map(|s| (seq, HotPayload::Sample(s)))
            .collect();
        append_hot_records(&self.dir.join("hot_tail.bin"), &records)?;
        inner.pending_samples.extend_from_slice(samples);

        let span = if let (Some(first), Some(last)) = (
            inner.pending_samples.first(),
            inner.pending_samples.last(),
        ) {
            (last.ts_ns - first.ts_ns).abs()
        } else {
            0
        };
        let should_flush = inner.pending_samples.len() >= self.config.sample_flush_threshold
            || span >= self.config.max_pending_span_ns
            || inner.pending_events.len() >= self.config.event_flush_threshold;
        if should_flush {
            self.flush_locked(&mut inner)?;
        }
        Ok(())
    }

    pub fn append_events(&self, events: &[RawEvent]) -> Result<(), BenchError> {
        if events.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.lock().unwrap();
        if !inner.recording_enabled {
            return Ok(());
        }
        let now_ns = events.last().map(|e| e.ts_ns).unwrap_or(0);
        if self.stop_if_disk_below_floor(&mut inner, now_ns) {
            return Ok(());
        }
        if inner.pending_events_seq.is_none() {
            inner.pending_events_seq = Some(inner.next_seq);
            inner.next_seq += 1;
        }
        let seq = inner.pending_events_seq.unwrap();
        let records: Vec<(u64, HotPayload)> = events
            .iter()
            .cloned()
            .map(|e| (seq, HotPayload::Event(e)))
            .collect();
        append_hot_records(&self.dir.join("hot_tail.bin"), &records)?;
        inner.pending_events.extend_from_slice(events);

        let span = if let (Some(first), Some(last)) = (
            inner.pending_events.first(),
            inner.pending_events.last(),
        ) {
            (last.ts_ns - first.ts_ns).abs()
        } else {
            0
        };
        let should_flush = inner.pending_events.len() >= self.config.event_flush_threshold
            || span >= self.config.max_pending_span_ns
            || inner.pending_samples.len() >= self.config.sample_flush_threshold;
        if should_flush {
            self.flush_locked(&mut inner)?;
        }
        Ok(())
    }

    pub fn append_event(&self, event: RawEvent) -> Result<(), BenchError> {
        self.append_events(&[event])
    }

    pub fn append_sample(&self, sample: SamplePoint) -> Result<(), BenchError> {
        self.append_samples(&[sample])
    }

    pub fn flush(&self) -> Result<FlushStats, BenchError> {
        let mut inner = self.inner.lock().unwrap();
        self.flush_locked(&mut inner)
    }

    fn flush_locked(&self, inner: &mut SptInner) -> Result<FlushStats, BenchError> {
        let mut stats = FlushStats::default();
        if inner.pending_samples.is_empty() && inner.pending_events.is_empty() {
            return Ok(stats);
        }
        let mut max_ts = i64::MIN;
        if !inner.pending_samples.is_empty() {
            let seq = inner.pending_samples_seq.unwrap_or(inner.next_seq);
            seal_samples(&self.dir, &self.meta, seq, &inner.pending_samples, &mut stats)?;
            for s in &inner.pending_samples {
                max_ts = max_ts.max(s.ts_ns);
            }
        }
        if !inner.pending_events.is_empty() {
            let seq = inner.pending_events_seq.unwrap_or(inner.next_seq);
            seal_events(&self.dir, &self.meta, seq, &inner.pending_events, &mut stats)?;
            for e in &inner.pending_events {
                max_ts = max_ts.max(e.ts_ns);
            }
        }
        truncate_hot_tail(&self.dir.join("hot_tail.bin"))?;
        inner.pending_samples.clear();
        inner.pending_events.clear();
        inner.pending_samples_seq = None;
        inner.pending_events_seq = None;
        let now_ns = if max_ts == i64::MIN { 0 } else { max_ts };
        self.enforce_retention(now_ns)?;
        Ok(stats)
    }

    /// `full` mode stops recording once free disk space hits the configured
    /// hard floor, recording one gap row for later inspection.
    fn stop_if_disk_below_floor(&self, inner: &mut SptInner, now_ns: i64) -> bool {
        if !matches!(self.config.mode, RecordingMode::Full)
            || self.config.disk_free_floor_gb <= 0.0
        {
            return false;
        }
        let Some(free_bytes) = disk_free_bytes(&self.dir) else {
            return false;
        };
        let floor_bytes = self.config.disk_free_floor_gb * 1024.0 * 1024.0 * 1024.0;
        if (free_bytes as f64) >= floor_bytes {
            return false;
        }
        inner.recording_enabled = false;
        let _ = self.meta.insert_gap(
            "*",
            now_ns,
            now_ns,
            &format!(
                "disk_free_floor: {:.2} GiB free < {:.2} GiB floor; recording stopped",
                free_bytes as f64 / (1024.0 * 1024.0 * 1024.0),
                self.config.disk_free_floor_gb
            ),
        );
        true
    }

    fn enforce_retention(&self, now_ns: i64) -> Result<(), BenchError> {
        if !matches!(self.config.mode, RecordingMode::Ring) {
            return Ok(());
        }
        let mut segments = self.meta.list_segments()?;
        if segments.is_empty() {
            return Ok(());
        }
        let mut total_bytes: u64 = segments.iter().map(|s| s.byte_size).sum();
        let max_bytes = if self.config.ring_max_gb > 0.0 {
            (self.config.ring_max_gb * 1024.0 * 1024.0 * 1024.0) as u64
        } else {
            u64::MAX
        };
        let cutoff_ns = if self.config.ring_max_minutes > 0 {
            now_ns.saturating_sub(self.config.ring_max_minutes as i64 * 60 * 1_000_000_000)
        } else {
            i64::MIN
        };

        let mut delete_seqs: Vec<u64> = Vec::new();
        // Age-based eviction: keep at least the newest segment.
        while segments.len() > 1 {
            let oldest = &segments[0];
            if oldest.end_ts_ns < cutoff_ns {
                let seg = segments.remove(0);
                total_bytes = total_bytes.saturating_sub(seg.byte_size);
                delete_seqs.push(seg.segment_seq);
            } else {
                break;
            }
        }
        // Capacity-based eviction: delete oldest whole segments until under cap.
        while segments.len() > 1 && total_bytes > max_bytes {
            let seg = segments.remove(0);
            total_bytes = total_bytes.saturating_sub(seg.byte_size);
            delete_seqs.push(seg.segment_seq);
        }

        for seg in &segments {
            let _ = seg;
        }
        for seq in delete_seqs {
            if let Some(seg) = self
                .meta
                .list_segments()?
                .into_iter()
                .find(|s| s.segment_seq == seq)
            {
                let path = self.dir.join(&seg.file_path);
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(spt_err("evict segment", e)),
                }
            }
            self.meta.delete_segment(seq)?;
        }
        if cutoff_ns != i64::MIN {
            self.meta.prune_minmax_before(cutoff_ns)?;
        }
        Ok(())
    }

    pub fn query_sql(&self, sql: &str, limit: Option<usize>) -> Result<SqlResult, BenchError> {
        self.flush()?;
        duck::query_sql_cached(
            &self.duck_cache,
            &self.meta,
            &self.dir,
            sql,
            limit.unwrap_or(SQL_DEFAULT_LIMIT),
        )
    }

    pub fn insert_action_log(&self, row: &ActionLogRow) -> Result<(), BenchError> {
        self.meta.insert_action_log(row)
    }

    pub fn insert_annotation(&self, ann: &AnnotationRow) -> Result<(), BenchError> {
        self.meta.insert_annotation(ann)
    }

    pub fn mark_annotation_processed(&self, id: &str) -> Result<bool, BenchError> {
        self.meta.mark_annotation_processed(id)
    }

    pub fn upsert_device(
        &self,
        device_id: &str,
        alias: &str,
        role: Option<&str>,
        note: Option<&str>,
    ) -> Result<(), BenchError> {
        self.meta.upsert_device(device_id, alias, role, note)
    }

    pub fn list_devices(&self) -> Result<Vec<DeviceRow>, BenchError> {
        self.meta.list_devices()
    }

    pub fn list_segments(&self) -> Result<Vec<SegmentRecord>, BenchError> {
        self.meta.list_segments()
    }

    /// Latest persisted samples for one endpoint/channel, inside a window
    /// measured from the newest stored timestamp (the session clock resets on
    /// daemon restart, so the wall-clock `now` is intentionally not used).
    pub fn recent_samples_from_spt(
        &self,
        endpoint_id: &str,
        channel_id: &str,
        window_ns: i64,
        max_points: usize,
    ) -> Result<Vec<SamplePoint>, BenchError> {
        self.flush()?;
        let max_points = max_points.max(1);
        let mut sample_segs: Vec<SegmentRecord> = self
            .meta
            .list_segments()?
            .into_iter()
            .filter(|s| s.kind == "samples")
            .collect();
        sample_segs.sort_by_key(|s| s.segment_seq);
        let mut collected: Vec<SamplePoint> = Vec::new();
        let mut newest_ts: Option<i64> = None;
        let mut cutoff: Option<i64> = None;
        for seg in sample_segs.iter().rev() {
            if let Some(c) = cutoff {
                if seg.end_ts_ns < c {
                    break;
                }
            }
            let path = self.dir.join(&seg.file_path);
            if !path.is_file() {
                continue;
            }
            let mut seg_max: Option<i64> = None;
            for_each_sample(&path, |s| {
                if s.endpoint_id.0 != endpoint_id || s.channel_id != channel_id {
                    return Ok(true);
                }
                if let Some(c) = cutoff {
                    if s.ts_ns < c {
                        return Ok(true);
                    }
                }
                if seg_max.map(|m| s.ts_ns > m).unwrap_or(true) {
                    seg_max = Some(s.ts_ns);
                }
                collected.push(s);
                Ok(true)
            })?;
            if let Some(m) = seg_max {
                let new_max = newest_ts.map(|t| t.max(m)).unwrap_or(m);
                newest_ts = Some(new_max);
                let c = new_max.saturating_sub(window_ns.max(0));
                cutoff = Some(c);
                collected.retain(|s| s.ts_ns >= c);
                if collected.len() > max_points * 2 {
                    collected.sort_by_key(|s| s.ts_ns);
                    let drop_n = collected.len() - max_points;
                    collected.drain(..drop_n);
                }
                if collected.len() >= max_points {
                    break;
                }
            }
        }
        collected.sort_by_key(|s| s.ts_ns);
        if collected.len() > max_points {
            let drop_n = collected.len() - max_points;
            collected.drain(..drop_n);
        }
        Ok(collected)
    }

    /// Discover distinct sample `channel_id`s for `endpoint_id` directly from
    /// the latest persisted Parquet segments (handles legacy `.spt` packages
    /// whose `meta.sqlite` `channels` table was empty) and backfill `meta`.
    pub fn discover_channels_in_spt(&self, endpoint_id: &str) -> Result<Vec<String>, BenchError> {
        let _ = self.flush();
        let mut sample_segs: Vec<SegmentRecord> = self
            .meta
            .list_segments()?
            .into_iter()
            .filter(|s| s.kind == "samples")
            .collect();
        sample_segs.sort_by_key(|s| s.segment_seq);
        let mut found: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for seg in sample_segs.iter().rev().take(4) {
            let path = self.dir.join(&seg.file_path);
            if !path.is_file() {
                continue;
            }
            let _ = for_each_sample(&path, |s| {
                if s.endpoint_id.0 == endpoint_id {
                    found.insert(s.channel_id);
                }
                Ok(true)
            });
            if !found.is_empty() {
                break;
            }
        }
        for ch in &found {
            let _ = self.meta.upsert_channel(endpoint_id, ch, None);
        }
        Ok(found.into_iter().collect())
    }

    /// Best-effort tail log lines for a device, rebuilt from persisted `events`
    /// payloads (RX only), split on newlines. Used by `observe` when the RAM
    /// ring is empty (e.g. after a daemon restart or hardware disconnect).
    pub fn tail_log_lines(
        &self,
        device_id: &str,
        max_lines: usize,
    ) -> Result<Vec<String>, BenchError> {
        if max_lines == 0 {
            return Ok(Vec::new());
        }
        let _ = self.flush();
        let prefix = format!("{device_id}.");
        let mut event_segs: Vec<SegmentRecord> = self
            .meta
            .list_segments()?
            .into_iter()
            .filter(|s| s.kind == "events")
            .collect();
        event_segs.sort_by_key(|s| s.segment_seq);
        let max_events = (max_lines * 8).clamp(64, 512);
        let mut deque: VecDeque<RawEvent> = VecDeque::new();
        let mut scanned = 0usize;
        let mut bytes = 0usize;
        for seg in event_segs.iter().rev() {
            if scanned >= 8 || deque.len() >= max_events || bytes >= 128 * 1024 {
                break;
            }
            let path = self.dir.join(&seg.file_path);
            if !path.is_file() {
                continue;
            }
            scanned += 1;
            let mut seg_events: Vec<RawEvent> = Vec::new();
            for_each_event(&path, |e| {
                if e.endpoint_id.0 == device_id || e.endpoint_id.0.starts_with(&prefix) {
                    seg_events.push(e);
                }
                Ok(true)
            })?;
            for e in seg_events.into_iter().rev() {
                bytes += e.payload.len();
                deque.push_front(e);
                while deque.len() > max_events {
                    deque.pop_front();
                }
            }
        }
        let mut buf: Vec<u8> = Vec::new();
        for e in &deque {
            if matches!(e.dir, Direction::Rx) {
                buf.extend_from_slice(&e.payload);
            }
        }
        let text = String::from_utf8_lossy(&buf);
        let lines: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        let start = lines.len().saturating_sub(max_lines);
        Ok(lines[start..].to_vec())
    }
}

fn disk_free_bytes(path: &Path) -> Option<u64> {
    let vfs = nix::sys::statvfs::statvfs(path).ok()?;
    let bytes = (vfs.blocks_available() as u64).checked_mul(vfs.fragment_size() as u64)?;
    Some(bytes)
}

fn recovered_is_empty(stats: &FlushStats) -> bool {
    stats.segments_written == 0 && stats.samples_flushed == 0 && stats.events_flushed == 0
}

fn compute_minmax(samples: &[SamplePoint]) -> Vec<MinMaxRow> {
    let mut map: HashMap<(String, String, i64), (f64, f64)> = HashMap::new();
    for s in samples {
        let bucket = s.ts_ns.div_euclid(MINMAX_BUCKET_NS) * MINMAX_BUCKET_NS;
        let key = (s.endpoint_id.0.clone(), s.channel_id.clone(), bucket);
        let entry = map.entry(key).or_insert((s.value, s.value));
        if s.value < entry.0 {
            entry.0 = s.value;
        }
        if s.value > entry.1 {
            entry.1 = s.value;
        }
    }
    let mut rows: Vec<MinMaxRow> = map
        .into_iter()
        .map(|((endpoint_id, channel_id, bucket_ns), (min_val, max_val))| MinMaxRow {
            endpoint_id,
            channel_id,
            bucket_ns,
            min_val,
            max_val,
        })
        .collect();
    rows.sort_by(|a, b| {
        a.endpoint_id
            .cmp(&b.endpoint_id)
            .then(a.channel_id.cmp(&b.channel_id))
            .then(a.bucket_ns.cmp(&b.bucket_ns))
    });
    rows
}

fn seal_samples(
    dir: &Path,
    meta: &MetaDb,
    seq: u64,
    samples: &[SamplePoint],
    stats: &mut FlushStats,
) -> Result<(), BenchError> {
    let rel = format!("segments/samples_{seq:06}.parquet");
    let abs = dir.join(&rel);
    let byte_size = write_samples_parquet(&abs, samples)?;
    let start_ts_ns = samples.iter().map(|s| s.ts_ns).min().unwrap_or(0);
    let end_ts_ns = samples.iter().map(|s| s.ts_ns).max().unwrap_or(0);
    meta.insert_segment(&SegmentRecord {
        segment_seq: seq,
        kind: "samples".to_string(),
        file_path: rel,
        start_ts_ns,
        end_ts_ns,
        byte_size,
        row_count: samples.len() as u64,
    })?;
    for row in compute_minmax(samples) {
        meta.upsert_minmax(&row)?;
    }
    stats.segments_written += 1;
    stats.samples_flushed += samples.len();
    stats.bytes_written += byte_size;
    Ok(())
}

fn seal_events(
    dir: &Path,
    meta: &MetaDb,
    seq: u64,
    events: &[RawEvent],
    stats: &mut FlushStats,
) -> Result<(), BenchError> {
    let rel = format!("segments/events_{seq:06}.parquet");
    let abs = dir.join(&rel);
    let byte_size = write_events_parquet(&abs, events)?;
    let start_ts_ns = events.iter().map(|e| e.ts_ns).min().unwrap_or(0);
    let end_ts_ns = events.iter().map(|e| e.ts_ns).max().unwrap_or(0);
    meta.insert_segment(&SegmentRecord {
        segment_seq: seq,
        kind: "events".to_string(),
        file_path: rel,
        start_ts_ns,
        end_ts_ns,
        byte_size,
        row_count: events.len() as u64,
    })?;
    stats.segments_written += 1;
    stats.events_flushed += events.len();
    stats.bytes_written += byte_size;
    Ok(())
}
