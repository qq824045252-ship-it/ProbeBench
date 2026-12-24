//! Arrival-time statistics and honest `SamplingQuality` evaluation (Invariant #5).

use core_model::{QualityWarning, SamplingQuality};
use std::collections::VecDeque;

pub const HIGH_JITTER_THRESHOLD_US: f64 = 50.0;
pub const DEFAULT_MAX_ALLOWED_GAPS: u32 = 3;

#[derive(Debug, Clone)]
pub struct SamplingTracker {
    nominal_hz: Option<f64>,
    is_uniform: bool,
    arrival_ns: VecDeque<i64>,
    max_arrivals: usize,
    dropped_gaps: u32,
    max_allowed_gaps: u32,
    dirty_frames: u64,
    reset_dropped: u64,
    jitter_threshold_us: f64,
}

impl SamplingTracker {
    pub fn new(nominal_hz: Option<f64>, is_uniform: bool) -> Self {
        Self {
            nominal_hz,
            is_uniform,
            arrival_ns: VecDeque::new(),
            max_arrivals: 512,
            dropped_gaps: 0,
            max_allowed_gaps: DEFAULT_MAX_ALLOWED_GAPS,
            dirty_frames: 0,
            reset_dropped: 0,
            jitter_threshold_us: HIGH_JITTER_THRESHOLD_US,
        }
    }

    pub fn with_max_allowed_gaps(mut self, gaps: u32) -> Self {
        self.max_allowed_gaps = gaps;
        self
    }

    pub fn with_jitter_threshold_us(mut self, threshold_us: f64) -> Self {
        self.jitter_threshold_us = threshold_us;
        self
    }

    pub fn nominal_hz(&self) -> Option<f64> {
        self.nominal_hz
    }

    /// Build a tracker from persisted/host-observed arrival timestamps (e.g.
    /// offline `.spt` spectrum fallback) so `quality()` applies the same
    /// effective-rate and jitter gates as a live stream.
    pub fn from_arrival_ns(
        nominal_hz: Option<f64>,
        is_uniform: bool,
        arrivals_ns: &[i64],
    ) -> Self {
        let mut tracker = Self::new(nominal_hz, is_uniform);
        tracker.max_arrivals = arrivals_ns.len().max(512);
        for ts in arrivals_ns {
            tracker.record_frame(*ts);
        }
        tracker
    }

    pub fn effective_hz(&self) -> f64 {
        self.compute_stats().0
    }

    pub fn jitter_p95_us(&self) -> f64 {
        self.compute_stats().1
    }

    /// Effective HIGH_JITTER threshold: at least the configured absolute floor,
    /// but never below 10% of the measured sample period so low-rate streams are
    /// not unfairly suppressed by scheduler wake-up noise.
    pub fn effective_jitter_threshold_us(&self) -> f64 {
        let rate = {
            let effective = self.compute_stats().0;
            if effective > 0.0 {
                effective
            } else {
                self.nominal_hz.unwrap_or(0.0)
            }
        };
        let relative = if rate > 0.0 {
            0.1 * 1_000_000.0 / rate
        } else {
            0.0
        };
        self.jitter_threshold_us.max(relative)
    }

    pub fn record_frame(&mut self, ts_ns: i64) {
        // Several frames decoded from one host read share the same arrival
        // timestamp (e.g. a buffered UART burst at startup). Recording them as
        // separate arrivals would inject zero-length intervals and poison the
        // jitter estimate, so collapse identical timestamps.
        if self.arrival_ns.back() == Some(&ts_ns) {
            return;
        }
        self.arrival_ns.push_back(ts_ns);
        while self.arrival_ns.len() > self.max_arrivals {
            self.arrival_ns.pop_front();
        }
    }

    pub fn record_gap(&mut self) {
        self.dropped_gaps = self.dropped_gaps.saturating_add(1);
    }

    pub fn record_dirty_frames(&mut self, n: u64) {
        self.dirty_frames = self.dirty_frames.saturating_add(n);
    }

    pub fn record_reset_dropped(&mut self, n: u64) {
        self.reset_dropped = self.reset_dropped.saturating_add(n);
    }

    pub fn dirty_frames(&self) -> u64 {
        self.dirty_frames
    }

    pub fn reset_dropped(&self) -> u64 {
        self.reset_dropped
    }

    /// True once any frame, drop, or gap has been observed on this stream.
    pub fn has_data(&self) -> bool {
        !self.arrival_ns.is_empty()
            || self.dirty_frames > 0
            || self.reset_dropped > 0
            || self.dropped_gaps > 0
    }

    fn compute_stats(&self) -> (f64, f64) {
        if self.arrival_ns.len() < 2 {
            return (0.0, 0.0);
        }
        let first = *self.arrival_ns.front().unwrap();
        let last = *self.arrival_ns.back().unwrap();
        let span_ns = (last - first).max(0) as f64;
        let effective_hz = if span_ns > 0.0 {
            (self.arrival_ns.len() - 1) as f64 / (span_ns / 1e9)
        } else {
            0.0
        };
        let mut intervals: Vec<f64> = self
            .arrival_ns
            .iter()
            .zip(self.arrival_ns.iter().skip(1))
            .map(|(a, b)| (*b - *a) as f64)
            .filter(|dt| *dt > 0.0)
            .collect();
        if intervals.is_empty() {
            return (effective_hz, 0.0);
        }
        intervals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median = intervals[intervals.len() / 2];
        let mut devs: Vec<f64> = intervals
            .iter()
            .map(|dt| (dt - median).abs() / 1000.0)
            .collect();
        devs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((devs.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(devs.len() - 1);
        (effective_hz, devs[idx])
    }

    /// Build the frozen `SamplingQuality` contract with structured warnings.
    pub fn quality(&self) -> SamplingQuality {
        let (effective_hz, jitter_p95_us) = self.compute_stats();
        let mut warnings = Vec::new();
        if !self.is_uniform {
            warnings.push(QualityWarning {
                reason_code: "NON_UNIFORM_STREAM".into(),
                suggested_action:
                    "Treat arrival timestamps as host-observed; prefer hardware-timestamped DMA/RTT for kHz spectral claims."
                        .into(),
            });
        }
        let rate_for_threshold = if effective_hz > 0.0 {
            effective_hz
        } else {
            self.nominal_hz.unwrap_or(0.0)
        };
        let relative_threshold = if rate_for_threshold > 0.0 {
            0.1 * 1_000_000.0 / rate_for_threshold
        } else {
            0.0
        };
        let threshold = self.jitter_threshold_us.max(relative_threshold);
        if jitter_p95_us > threshold {
            warnings.push(QualityWarning {
                reason_code: "HIGH_JITTER".into(),
                suggested_action:
                    "Lower polling rate or avoid trusting kHz-range FFT peaks from this stream; resample explicitly if needed."
                        .into(),
            });
        }
        if self.dirty_frames > 0 {
            warnings.push(QualityWarning {
                reason_code: "DIRTY_FRAME_DROPPED".into(),
                suggested_action:
                    "Check parser channel count, wiring, and firmware frame format; dirty frames were dropped before statistics."
                        .into(),
            });
        }
        if self.reset_dropped > 0 {
            warnings.push(QualityWarning {
                reason_code: "RESET_WINDOW_DROPPED".into(),
                suggested_action:
                    "Frames during the post-reset/bootloader window were discarded; re-observe after sampling stabilizes."
                        .into(),
            });
        }
        if self.dropped_gaps > self.max_allowed_gaps {
            warnings.push(QualityWarning {
                reason_code: "GAPS_EXCEEDED".into(),
                suggested_action:
                    "Inspect dropped_bytes/gaps before comparing spectral magnitudes or timing."
                        .into(),
            });
        }
        SamplingQuality {
            is_uniform: self.is_uniform,
            nominal_hz: self.nominal_hz,
            effective_hz,
            jitter_p95_us,
            dropped_gaps: self.dropped_gaps,
            max_allowed_gaps: self.max_allowed_gaps,
            resampled: false,
            warnings,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codes(q: &SamplingQuality) -> Vec<&str> {
        q.warnings.iter().map(|w| w.reason_code.as_str()).collect()
    }

    #[test]
    fn uniform_stream_has_accurate_rate_and_no_warnings() {
        let mut t = SamplingTracker::new(Some(1000.0), true);
        for i in 0..101 {
            t.record_frame(i * 1_000_000);
        }
        let q = t.quality();
        assert!(q.is_uniform);
        assert!((q.effective_hz - 1000.0).abs() < 0.01, "effective_hz={}", q.effective_hz);
        assert!(q.jitter_p95_us < 0.001);
        assert!(q.warnings.is_empty(), "{:?}", q.warnings);
    }

    #[test]
    fn duplicate_arrival_timestamps_do_not_poison_jitter() {
        let mut t = SamplingTracker::new(Some(25.0), false);
        // A buffered burst at startup: 20 frames decoded from one read share
        // the same host timestamp, then the stream settles at 40 ms.
        for _ in 0..20 {
            t.record_frame(1_000_000);
        }
        for i in 1..=50 {
            t.record_frame(1_000_000 + i * 40_000_000);
        }
        let q = t.quality();
        assert!((q.effective_hz - 25.0).abs() < 0.5, "effective_hz={}", q.effective_hz);
        assert!(q.jitter_p95_us < 100.0, "jitter={}", q.jitter_p95_us);
        assert!(
            !q.warnings.iter().any(|w| w.reason_code == "HIGH_JITTER"),
            "{:?}",
            q.warnings
        );
    }

    #[test]
    fn jittery_justfloat_gets_structured_warnings() {
        let mut t = SamplingTracker::new(Some(10_000.0), false);
        // Alternate 100us and 900us arrivals -> large jitter.
        let mut ts = 0i64;
        for i in 0..100 {
            t.record_frame(ts);
            ts += if i % 2 == 0 { 100_000 } else { 900_000 };
        }
        t.record_dirty_frames(2);
        t.record_reset_dropped(1);
        for _ in 0..5 {
            t.record_gap();
        }
        let q = t.quality();
        assert!(!q.is_uniform);
        assert!(!q.nominal_hz.is_none());
        assert!(q.effective_hz > 0.0);
        assert!(q.jitter_p95_us > HIGH_JITTER_THRESHOLD_US);
        let c = codes(&q);
        for expected in [
            "NON_UNIFORM_STREAM",
            "HIGH_JITTER",
            "DIRTY_FRAME_DROPPED",
            "RESET_WINDOW_DROPPED",
            "GAPS_EXCEEDED",
        ] {
            assert!(c.contains(&expected), "missing {expected}: {c:?}");
        }
        assert_eq!(q.dropped_gaps, 5);
        assert_eq!(q.max_allowed_gaps, DEFAULT_MAX_ALLOWED_GAPS);
    }

    #[test]
    fn dirty_frame_warning_surfaces_from_justfloat_decoder() {
        use crate::decode::{JustFloatDecoder, ParserKind};
        use crate::JUSTFLOAT_TAIL;
        let mut dec = JustFloatDecoder::new(2);
        let mut t = SamplingTracker::new(Some(100.0), false);
        let bad: Vec<u8> = [1.0f32.to_le_bytes().to_vec(), JUSTFLOAT_TAIL.to_vec()].concat();
        let good: Vec<u8> = [
            1.0f32.to_le_bytes(),
            2.0f32.to_le_bytes(),
            JUSTFLOAT_TAIL,
        ]
        .concat();
        let frames = dec.feed(&bad);
        assert!(frames.is_empty());
        t.record_dirty_frames(dec.stats.dirty_frames);
        t.record_frame(0);
        assert_eq!(dec.feed(&good).len(), 1);
        t.record_frame(10_000_000);
        let q = t.quality();
        assert!(codes(&q).contains(&"DIRTY_FRAME_DROPPED"));
        assert_eq!(ParserKind::from_name("vofa_justfloat"), Some(ParserKind::VofaJustFloat));
    }
}
