//! Stage 1 RAM ring (bounded recent samples, events, folded logs, annotations,
//! gaps) plus heartbeat folding and anomaly detection helpers.

use crate::sync_align::RttSyncAnchor;
use core_model::{RawEvent, SamplePoint};
use std::collections::{HashMap, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub endpoint_id: String,
    pub ts_ns: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Annotation {
    pub annotation_id: String,
    pub device_id: Option<String>,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub label: String,
    pub processed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapEntry {
    pub endpoint_id: String,
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigitalTransitionRecord {
    pub device_id: String,
    pub bank_id: u8,
    pub ts_ns: i64,
    pub mask: u64,
}

pub struct RamRing {
    retention_ns: i64,
    max_points_per_channel: usize,
    max_logs: usize,
    max_events: usize,
    max_digital: usize,
    series: HashMap<(String, String), VecDeque<SamplePoint>>,
    events: VecDeque<RawEvent>,
    logs: VecDeque<LogEntry>,
    digital: VecDeque<DigitalTransitionRecord>,
    sync_anchors: VecDeque<RttSyncAnchor>,
    annotations: Vec<Annotation>,
    gaps: Vec<GapEntry>,
}

impl RamRing {
    pub fn new(retention_ns: i64) -> Self {
        Self {
            retention_ns: retention_ns.max(1),
            max_points_per_channel: 200_000,
            max_logs: 4_096,
            max_events: 4_096,
            max_digital: 65_536,
            series: HashMap::new(),
            events: VecDeque::new(),
            logs: VecDeque::new(),
            digital: VecDeque::new(),
            sync_anchors: VecDeque::new(),
            annotations: Vec::new(),
            gaps: Vec::new(),
        }
    }

    pub fn retention_ns(&self) -> i64 {
        self.retention_ns
    }

    pub fn with_max_points(mut self, max: usize) -> Self {
        self.max_points_per_channel = max.max(1);
        self
    }

    pub fn push_samples(
        &mut self,
        endpoint_id: &str,
        channel_ids: &[String],
        values: &[f32],
        ts_ns: i64,
    ) {
        for (idx, value) in values.iter().enumerate() {
            let channel_id = channel_ids
                .get(idx)
                .cloned()
                .unwrap_or_else(|| format!("ch{idx}"));
            self.push_sample(SamplePoint {
                endpoint_id: core_model::EndpointId(endpoint_id.to_string()),
                channel_id,
                ts_ns,
                value: *value as f64,
                flags: 0,
            });
        }
        self.prune(ts_ns);
    }

    pub fn push_sample(&mut self, point: SamplePoint) {
        let key = (point.endpoint_id.0.clone(), point.channel_id.clone());
        let entry = self.series.entry(key).or_default();
        entry.push_back(point);
        while entry.len() > self.max_points_per_channel {
            entry.pop_front();
        }
    }

    pub fn push_event(&mut self, event: RawEvent) {
        self.events.push_back(event);
        while self.events.len() > self.max_events {
            self.events.pop_front();
        }
    }

    pub fn push_log(&mut self, endpoint_id: &str, ts_ns: i64, text: impl Into<String>) {
        self.logs.push_back(LogEntry {
            endpoint_id: endpoint_id.to_string(),
            ts_ns,
            text: text.into(),
        });
        while self.logs.len() > self.max_logs {
            self.logs.pop_front();
        }
        self.prune(ts_ns);
    }

    pub fn recent_samples(
        &self,
        endpoint_id: &str,
        channel_id: &str,
        window_ns: i64,
        now_ns: i64,
    ) -> Vec<SamplePoint> {
        let cutoff = now_ns.saturating_sub(window_ns);
        self.series
            .get(&(endpoint_id.to_string(), channel_id.to_string()))
            .map(|q| q.iter().filter(|p| p.ts_ns >= cutoff).cloned().collect())
            .unwrap_or_default()
    }

    /// Newest `max_points` samples within the window (oldest-first).
    pub fn recent_samples_tail(
        &self,
        endpoint_id: &str,
        channel_id: &str,
        window_ns: i64,
        now_ns: i64,
        max_points: usize,
    ) -> Vec<SamplePoint> {
        if max_points == 0 {
            return Vec::new();
        }
        let cutoff = now_ns.saturating_sub(window_ns);
        let Some(q) = self
            .series
            .get(&(endpoint_id.to_string(), channel_id.to_string()))
        else {
            return Vec::new();
        };
        let mut out: Vec<SamplePoint> = q
            .iter()
            .rev()
            .filter(|p| p.ts_ns >= cutoff)
            .take(max_points)
            .cloned()
            .collect();
        out.reverse();
        out
    }

    pub fn sample_count(&self, endpoint_id: &str, channel_id: &str) -> usize {
        self.series
            .get(&(endpoint_id.to_string(), channel_id.to_string()))
            .map(|q| q.len())
            .unwrap_or(0)
    }

    pub fn channel_ids(&self, endpoint_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .series
            .keys()
            .filter(|(ep, _)| ep == endpoint_id)
            .map(|(_, ch)| ch.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn all_series_keys(&self) -> Vec<(String, String)> {
        let mut keys: Vec<(String, String)> = self.series.keys().cloned().collect();
        keys.sort();
        keys
    }

    pub fn recent_logs(&self, window_ns: i64, now_ns: i64) -> Vec<LogEntry> {
        let cutoff = now_ns.saturating_sub(window_ns);
        self.logs
            .iter()
            .filter(|e| e.ts_ns >= cutoff)
            .cloned()
            .collect()
    }

    pub fn recent_logs_for_endpoint(
        &self,
        endpoint_id: &str,
        window_ns: i64,
        now_ns: i64,
    ) -> Vec<LogEntry> {
        let cutoff = now_ns.saturating_sub(window_ns);
        self.logs
            .iter()
            .filter(|e| e.endpoint_id == endpoint_id && e.ts_ns >= cutoff)
            .cloned()
            .collect()
    }

    /// Filter logs whose endpoint id belongs to `device_id` (e.g. `main_mcu.uart`).
    pub fn recent_logs_for_device(
        &self,
        device_id: &str,
        window_ns: i64,
        now_ns: i64,
    ) -> Vec<LogEntry> {
        let prefix = format!("{device_id}.");
        let cutoff = now_ns.saturating_sub(window_ns);
        self.logs
            .iter()
            .filter(|e| e.endpoint_id.starts_with(&prefix) && e.ts_ns >= cutoff)
            .cloned()
            .collect()
    }

    pub fn events(&self) -> Vec<RawEvent> {
        self.events.iter().cloned().collect()
    }

    pub fn push_digital(&mut self, device_id: &str, bank_id: u8, ts_ns: i64, mask: u64) {
        self.digital.push_back(DigitalTransitionRecord {
            device_id: device_id.to_string(),
            bank_id,
            ts_ns,
            mask,
        });
        while self.digital.len() > self.max_digital {
            self.digital.pop_front();
        }
    }

    pub fn push_digital_batch(&mut self, device_id: &str, bank_id: u8, rows: &[(i64, u64)]) {
        for &(ts_ns, mask) in rows {
            self.push_digital(device_id, bank_id, ts_ns, mask);
        }
    }

    pub fn recent_digital(&self, window_ns: i64, now_ns: i64) -> Vec<DigitalTransitionRecord> {
        let cutoff = now_ns.saturating_sub(window_ns);
        self.digital
            .iter()
            .filter(|d| d.ts_ns >= cutoff)
            .cloned()
            .collect()
    }

    pub fn digital_transitions(&self) -> Vec<DigitalTransitionRecord> {
        self.digital.iter().cloned().collect()
    }

    pub fn push_sync_anchor(&mut self, anchor: RttSyncAnchor) {
        self.sync_anchors.push_back(anchor);
        while self.sync_anchors.len() > 300 {
            self.sync_anchors.pop_front();
        }
    }

    pub fn sync_anchors(&self) -> Vec<RttSyncAnchor> {
        self.sync_anchors.iter().copied().collect()
    }

    pub fn add_annotation(
        &mut self,
        annotation_id: impl Into<String>,
        device_id: Option<String>,
        start_ts_ns: i64,
        end_ts_ns: i64,
        label: impl Into<String>,
    ) -> Annotation {
        let ann = Annotation {
            annotation_id: annotation_id.into(),
            device_id,
            start_ts_ns,
            end_ts_ns,
            label: label.into(),
            processed: false,
        };
        self.annotations.push(ann.clone());
        ann
    }

    pub fn annotations(&self) -> &[Annotation] {
        &self.annotations
    }

    pub fn latest_unprocessed_annotation(&self) -> Option<Annotation> {
        self.annotations
            .iter()
            .rev()
            .find(|a| !a.processed)
            .cloned()
    }

    pub fn annotation(&self, id: &str) -> Option<Annotation> {
        self.annotations
            .iter()
            .find(|a| a.annotation_id == id)
            .cloned()
    }

    pub fn mark_annotation_processed(&mut self, id: &str) -> bool {
        if let Some(a) = self
            .annotations
            .iter_mut()
            .find(|a| a.annotation_id == id)
        {
            a.processed = true;
            true
        } else {
            false
        }
    }

    pub fn add_gap(&mut self, endpoint_id: &str, start_ts_ns: i64, end_ts_ns: i64, reason: &str) {
        self.gaps.push(GapEntry {
            endpoint_id: endpoint_id.to_string(),
            start_ts_ns,
            end_ts_ns,
            reason: reason.to_string(),
        });
        if self.gaps.len() > 1024 {
            self.gaps.remove(0);
        }
    }

    pub fn gaps(&self) -> &[GapEntry] {
        &self.gaps
    }

    /// Drop samples/logs/events older than the retention window relative to `now_ns`.
    pub fn prune(&mut self, now_ns: i64) {
        let cutoff = now_ns.saturating_sub(self.retention_ns);
        for q in self.series.values_mut() {
            while let Some(front) = q.front() {
                if front.ts_ns < cutoff {
                    q.pop_front();
                } else {
                    break;
                }
            }
        }
        while let Some(front) = self.logs.front() {
            if front.ts_ns < cutoff {
                self.logs.pop_front();
            } else {
                break;
            }
        }
        while let Some(front) = self.events.front() {
            if front.ts_ns < cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
        while let Some(front) = self.digital.front() {
            if front.ts_ns < cutoff {
                self.digital.pop_front();
            } else {
                break;
            }
        }
    }
}

const ANOMALY_KEYWORDS: &[&str] = &[
    "error",
    "err:",
    "panic",
    "hardfault",
    "hard fault",
    "assert",
    "timeout",
    "spike",
    "nan",
    "inf",
    "overflow",
    "fail",
    "fault",
    "!!!",
];

pub fn is_anomaly_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    ANOMALY_KEYWORDS.iter().any(|k| lower.contains(k))
}

pub fn is_heartbeat_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("heartbeat") || lower.contains("hb:") || lower.starts_with("tick")
}

fn normalize_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut last_was_digit = false;
    for c in line.chars() {
        if c.is_ascii_digit() {
            if !last_was_digit {
                out.push('#');
            }
            last_was_digit = true;
        } else {
            out.push(c);
            last_was_digit = false;
        }
    }
    out
}

/// Detect anomaly log lines, preserving order and de-duplicating.
pub fn detect_anomalies(entries: &[LogEntry], max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in entries {
        let text = entry.text.trim();
        if text.is_empty() || !is_anomaly_line(text) {
            continue;
        }
        if !out.iter().any(|existing| existing == text) {
            out.push(text.to_string());
            if out.len() >= max {
                break;
            }
        }
    }
    out
}

/// Fold repeated heartbeat (and consecutive identical) lines while keeping
/// anomalies intact. Returns at most `max_lines` trailing entries.
pub fn fold_logs(entries: &[LogEntry], max_lines: usize) -> Vec<String> {
    let mut folded: Vec<(String, u32)> = Vec::new();
    for entry in entries {
        let text = entry.text.trim().to_string();
        if text.is_empty() {
            continue;
        }
        let foldable = is_heartbeat_line(&text)
            || (!is_anomaly_line(&text)
                && folded
                    .last()
                    .map(|(last, _)| last.as_str() == text.as_str())
                    .unwrap_or(false));
        if foldable {
            let key = normalize_line(&text);
            if let Some((last, count)) = folded.last_mut() {
                if *last == key {
                    *count = count.saturating_add(1);
                    continue;
                }
            }
            folded.push((key, 1));
        } else {
            folded.push((text, 1));
        }
    }
    let mut out: Vec<String> = folded
        .into_iter()
        .map(|(line, count)| {
            if count > 1 {
                format!("[x{count}] {line}")
            } else {
                line
            }
        })
        .collect();
    if out.len() > max_lines {
        out.drain(..out.len() - max_lines);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(ts: i64, text: &str) -> LogEntry {
        LogEntry {
            endpoint_id: "d1.uart".into(),
            ts_ns: ts,
            text: text.into(),
        }
    }

    #[test]
    fn ring_retains_recent_samples_and_prunes_old() {
        let mut ring = RamRing::new(1_500_000); // 1.5 ms
        let channels = vec!["ch0".to_string(), "ch1".to_string()];
        ring.push_samples("d1.uart", &channels, &[1.0, 2.0], 0);
        ring.push_samples("d1.uart", &channels, &[3.0, 4.0], 500_000);
        ring.push_samples("d1.uart", &channels, &[5.0, 6.0], 2_000_000);
        let recent = ring.recent_samples("d1.uart", "ch0", 10_000_000, 2_000_000);
        // 0 is outside 1.5ms retention when 2ms arrives; 500us and 2ms remain.
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].value, 3.0);
        assert_eq!(ring.sample_count("d1.uart", "ch1"), 2);
        assert_eq!(ring.channel_ids("d1.uart"), vec!["ch0", "ch1"]);
    }

    #[test]
    fn logs_fold_heartbeats_but_keep_anomalies() {
        let mut entries = Vec::new();
        for i in 0..50 {
            entries.push(log(i, &format!("heartbeat seq={i} ok")));
        }
        entries.push(log(60, "ERR: SPI timeout"));
        entries.push(log(70, "SPIKE: +2.4V"));
        entries.push(log(80, "boot done"));
        let folded = fold_logs(&entries, 10);
        assert!(folded.iter().any(|l| l.contains("[x50] heartbeat seq=# ok")), "{folded:?}");
        assert!(folded.iter().any(|l| l.contains("ERR: SPI timeout")));
        assert_eq!(folded.last().unwrap(), "boot done");
        let anomalies = detect_anomalies(&entries, 10);
        assert_eq!(anomalies, vec!["ERR: SPI timeout", "SPIKE: +2.4V"]);
    }

    #[test]
    fn annotations_track_processed_state_and_latest() {
        let mut ring = RamRing::new(1_000_000_000);
        ring.add_annotation("a1", Some("d1".into()), 0, 10, "spike window");
        ring.add_annotation("a2", Some("d1".into()), 20, 30, "second");
        assert_eq!(ring.latest_unprocessed_annotation().unwrap().annotation_id, "a2");
        assert!(ring.mark_annotation_processed("a2"));
        assert_eq!(ring.latest_unprocessed_annotation().unwrap().annotation_id, "a1");
        assert!(!ring.mark_annotation_processed("missing"));
    }

    #[test]
    fn logs_filter_by_device_prefix_and_window() {
        let mut ring = RamRing::new(1_000_000_000);
        ring.push_log("d1.uart", 100, "a");
        ring.push_log("d1.rtt", 200, "b");
        ring.push_log("d2.uart", 300, "c");
        let logs = ring.recent_logs_for_device("d1", 1_000, 300);
        assert_eq!(logs.len(), 2);
        assert_eq!(ring.recent_logs(100, 300).len(), 2); // ts=200 and ts=300 within [200,300]
    }
}
