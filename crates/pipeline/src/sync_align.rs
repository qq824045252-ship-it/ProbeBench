//! Stage 5 hardware sync alignment: parse RTT `@SYNC seq=... us=...`
//! anchors, extract wide/narrow sync pulses from logic transitions, phase-lock
//! on the 4-beat wide/narrow pattern and least-squares fit the logic analyzer
//! sample clock to the MCU microsecond timebase (`< 1 us` residual gate).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RttSyncAnchor {
    pub seq: u32,
    pub mcu_us: u64,
    /// Host receive time of the `@SYNC` line (ns, session clock). Used to bound
    /// the fitting window so anchors from an earlier MCU power cycle (same
    /// mcu_us range, interleaved with the current boot) are excluded.
    #[serde(default)]
    pub host_ts_ns: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicPulse {
    pub rise_sample: u64,
    pub width_us: f64,
    pub is_wide: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode")]
pub enum SyncAlignmentResult {
    #[serde(rename = "sync_hw")]
    Synced {
        offset_us: f64,
        time_scale_us_per_sample: f64,
        matched_anchors: usize,
        max_residual_us: f64,
        rms_residual_us: f64,
    },
    #[serde(rename = "asof_fallback")]
    FallbackAsof {
        reason_code: String,
        suggested_action: String,
        detail: String,
    },
}

impl SyncAlignmentResult {
    pub fn sample_to_mcu_us(&self, sample_idx: u64) -> Option<f64> {
        match *self {
            Self::Synced {
                offset_us,
                time_scale_us_per_sample,
                ..
            } => Some(offset_us + time_scale_us_per_sample * (sample_idx as f64)),
            Self::FallbackAsof { .. } => None,
        }
    }

    pub fn is_synced(&self) -> bool {
        matches!(self, Self::Synced { .. })
    }
}

/// Parse one RTT text line `@SYNC seq=<u32> us=<u64>`.
///
/// Firmware may also emit a 64-bit timestamp split as `us=<lo32> us_hi=<hi32>`
/// because SEGGER's printf implementation only formats 32-bit integers.
pub fn parse_rtt_sync_line(line: &str) -> Option<RttSyncAnchor> {
    let rest = line.trim().strip_prefix("@SYNC ")?;
    let mut seq: Option<u32> = None;
    let mut mcu_us: Option<u64> = None;
    let mut us_hi: Option<u64> = None;
    for tok in rest.split_whitespace() {
        if let Some(v) = tok.strip_prefix("seq=") {
            seq = v.parse().ok();
        } else if let Some(v) = tok.strip_prefix("us=") {
            mcu_us = v.parse().ok();
        } else if let Some(v) = tok.strip_prefix("us_hi=") {
            us_hi = v.parse().ok();
        }
    }
    let mcu_us = match (mcu_us, us_hi) {
        (Some(lo), Some(hi)) => Some((hi << 32) | lo),
        (Some(lo), None) => Some(lo),
        _ => None,
    };
    Some(RttSyncAnchor {
        seq: seq?,
        mcu_us: mcu_us?,
        host_ts_ns: None,
    })
}

/// Parse all `@SYNC` lines from a slice of log lines.
pub fn parse_rtt_sync_lines(lines: &[String]) -> Vec<RttSyncAnchor> {
    let mut anchors: Vec<RttSyncAnchor> = lines
        .iter()
        .filter_map(|l| parse_rtt_sync_line(l))
        .collect();
    anchors.sort_by_key(|a| a.mcu_us);
    anchors.dedup_by_key(|a| a.seq);
    anchors
}

/// Extract valid sync pulses from the sync-channel transitions `(sample_idx, high)`.
///
/// Filters glitches `< 2 us` and stuck-high `> 80 us`. Pulses `>= 12 us` are
/// wide (`seq % 4 == 0`, nominally 20 us); shorter valid pulses are narrow
/// (nominally 5 us).
pub fn extract_sync_pulses(edges: &[(u64, bool)], sample_rate_hz: f64) -> Vec<LogicPulse> {
    if !(sample_rate_hz.is_finite() && sample_rate_hz > 0.0) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rise: Option<u64> = None;
    for &(idx, high) in edges {
        if high {
            if rise.is_none() {
                rise = Some(idx);
            }
        } else if let Some(r) = rise.take() {
            if idx > r {
                let width_us = ((idx - r) as f64) * 1_000_000.0 / sample_rate_hz;
                if (2.0..=80.0).contains(&width_us) {
                    out.push(LogicPulse {
                        rise_sample: r,
                        width_us,
                        is_wide: width_us >= 12.0,
                    });
                }
            }
        }
    }
    out
}

/// Bound the anchor set used for fitting: keep only the most recent time
/// window (last `max_n` anchors by host receive time) and, when a host time
/// discontinuity in `mcu_us` reveals an MCU reset, drop all anchors from the
/// previous boot before ordering the remaining anchors by `mcu_us`.
pub fn window_sync_anchors(anchors: &[RttSyncAnchor], max_n: usize) -> Vec<RttSyncAnchor> {
    if anchors.is_empty() || max_n == 0 {
        return Vec::new();
    }
    let mut sorted = anchors.to_vec();
    let has_host = sorted.iter().any(|a| a.host_ts_ns.is_some());
    if has_host {
        sorted.sort_by_key(|a| (a.host_ts_ns.unwrap_or(i64::MIN), a.seq));
        // Within one MCU boot `mcu_us` increases with host time. A decrease
        // while walking arrival order marks a reset: keep only the suffix
        // after the last reset.
        let mut boot_start = 0usize;
        for i in 1..sorted.len() {
            if sorted[i].mcu_us < sorted[i - 1].mcu_us {
                boot_start = i;
            }
        }
        if boot_start > 0 {
            sorted = sorted.split_off(boot_start);
        }
        if sorted.len() > max_n {
            sorted.drain(..sorted.len() - max_n);
        }
        sorted.sort_by_key(|a| (a.mcu_us, a.seq));
        return sorted;
    }
    // Legacy anchors without host timestamps: order/cap by mcu_us.
    sorted.sort_by_key(|a| (a.mcu_us, a.seq));
    if sorted.len() > max_n {
        sorted.drain(..sorted.len() - max_n);
    }
    sorted
}

/// Align hardware sync pulses (e.g. PA2 -> analyzer SYNC channel) with RTT `@SYNC` anchors.
///
/// Searches all valid 4-beat phases for the first pulse, matches anchors
/// forward with a tolerance window based on nominal sample rate and crystal
/// tolerance, fits `mcu_us = offset_us + scale * sample_idx` by ordinary least
/// squares, and accepts only when the max residual is `< 1 us`.
pub fn align_sync_with_rtt(
    pulses: &[LogicPulse],
    anchors: &[RttSyncAnchor],
    nominal_sample_rate_hz: f64,
) -> SyncAlignmentResult {
    if pulses.is_empty() {
        return SyncAlignmentResult::FallbackAsof {
            reason_code: "NO_SYNC_PULSE".into(),
            suggested_action:
                "将 MCU SYNC GPIO (PA2) 飞线接至逻辑分析仪的 SYNC 通道（命名为 SYNC，或用 D7）并共地，以启用 <1us 硬件对齐".into(),
            detail: "SYNC 通道未检测到有效同步脉冲，已降级为 Stage 2 ASOF JOIN (<200ms)".into(),
        };
    }
    if pulses.len() < 2 || anchors.len() < 2 {
        return SyncAlignmentResult::FallbackAsof {
            reason_code: "INSUFFICIENT_ANCHORS".into(),
            suggested_action:
                "延长单次采样时长或缩短固件 SYNC 周期（建议 200ms），至少覆盖 2 个锚点".into(),
            detail: format!(
                "锚点不足: pulses={}, rtt_anchors={}",
                pulses.len(),
                anchors.len()
            ),
        };
    }
    if !(nominal_sample_rate_hz.is_finite() && nominal_sample_rate_hz > 0.0) {
        return SyncAlignmentResult::FallbackAsof {
            reason_code: "INVALID_SAMPLE_RATE".into(),
            suggested_action: "检查 [logic_capture] sample_rate_hz 配置".into(),
            detail: "采样率无效".into(),
        };
    }

    let nominal_us_per_sample = 1_000_000.0 / nominal_sample_rate_hz;
    let mut best: Option<(usize, f64, f64, f64, f64)> = None; // (matched, max_res, rms, offset, scale)

    // Logic capture and RTT/UART capture may start at different times, so the
    // first observed pulse does not necessarily correspond to the first anchor.
    // Try every pulse as the starting point (bounded to keep search cheap).
    let max_skip = pulses.len().min(64);
    for p0 in 0..max_skip {
        let first_pulse = &pulses[p0];
        for start_a in 0..anchors.len() {
            if anchors[start_a].seq.is_multiple_of(4) != first_pulse.is_wide {
                continue;
            }
            let mut pairs: Vec<(f64, f64)> = Vec::new();
            pairs.push((
                first_pulse.rise_sample as f64,
                anchors[start_a].mcu_us as f64,
            ));

            let mut a_cursor = start_a + 1;
            for p in &pulses[p0 + 1..] {
                let est_dt_us =
                    ((p.rise_sample - first_pulse.rise_sample) as f64) * nominal_us_per_sample;
                let target_us = anchors[start_a].mcu_us as f64 + est_dt_us;
                // Tight tolerance: the 4-beat period is ~200ms and anchors are
                // ~200ms apart, so a wide 2% window would match the wrong beat.
                let tol_us = (est_dt_us * 0.001).max(500.0);

                while a_cursor < anchors.len()
                    && (anchors[a_cursor].mcu_us as f64) < target_us - tol_us
                {
                    a_cursor += 1;
                }
                if a_cursor < anchors.len() {
                    let cand = anchors[a_cursor];
                    let diff = ((cand.mcu_us as f64) - target_us).abs();
                    if diff <= tol_us && (cand.seq.is_multiple_of(4) == p.is_wide) {
                        pairs.push((p.rise_sample as f64, cand.mcu_us as f64));
                        a_cursor += 1;
                    }
                }
            }

            if pairs.len() < 2 {
                continue;
            }
            if let Some((offset_us, scale, max_res, rms)) = ols_fit(&pairs) {
                // Reject implausible crystal skew (> 5000 ppm).
                let rel_err = (scale - nominal_us_per_sample).abs() / nominal_us_per_sample;
                if rel_err > 0.005 {
                    continue;
                }
                let ordered = pairs.windows(2).all(|w| w[1].1 >= w[0].1);
                if !ordered {
                    continue;
                }
                let better = match best {
                    None => true,
                    Some((b_n, b_max, ..)) => {
                        pairs.len() > b_n || (pairs.len() == b_n && max_res < b_max)
                    }
                };
                if better {
                    best = Some((pairs.len(), max_res, rms, offset_us, scale));
                }
            }
        }
    }

    match best {
        Some((n, max_res, rms, offset_us, scale)) if max_res < 1.0 => {
            SyncAlignmentResult::Synced {
                offset_us,
                time_scale_us_per_sample: scale,
                matched_anchors: n,
                max_residual_us: max_res,
                rms_residual_us: rms,
            }
        }
        Some((n, max_res, ..)) => SyncAlignmentResult::FallbackAsof {
            reason_code: "RESIDUAL_EXCEEDED".into(),
            suggested_action:
                "检查 SYNC 飞线共地与固件临界区关中断逻辑，避免脉宽/边沿抖动".into(),
            detail: format!("匹配 {} 个锚点，但最大残差 {:.2} us >= 1.0 us", n, max_res),
        },
        None => SyncAlignmentResult::FallbackAsof {
            reason_code: "SYNC_PHASE_MISMATCH".into(),
            suggested_action:
                "确认固件输出 @SYNC seq/us 格式且每 4 拍输出 20us 宽脉冲".into(),
            detail: "SYNC 脉冲与 RTT @SYNC 序列无法建立有效相位匹配".into(),
        },
    }
}

fn ols_fit(pairs: &[(f64, f64)]) -> Option<(f64, f64, f64, f64)> {
    let n = pairs.len() as f64;
    if n < 2.0 {
        return None;
    }
    let mean_x = pairs.iter().map(|p| p.0).sum::<f64>() / n;
    let mean_y = pairs.iter().map(|p| p.1).sum::<f64>() / n;
    let mut sxx = 0.0;
    let mut sxy = 0.0;
    for &(x, y) in pairs {
        let dx = x - mean_x;
        sxx += dx * dx;
        sxy += dx * (y - mean_y);
    }
    if sxx <= 0.0 {
        return None;
    }
    let scale = sxy / sxx;
    let offset = mean_y - scale * mean_x;

    let mut max_res = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    for &(x, y) in pairs {
        let r = (y - (offset + scale * x)).abs();
        if r > max_res {
            max_res = r;
        }
        sum_sq += r * r;
    }
    let rms = (sum_sq / n).sqrt();
    Some((offset, scale, max_res, rms))
}

/// Extract sync pulses directly from multi-channel digital transitions.
/// `sync_bit` is the bank bit index wired to the analyzer SYNC channel.
pub fn extract_pulses_from_transitions(
    transitions: &[(i64, u64)],
    sync_bit: u8,
    nominal_sample_rate_hz: f64,
) -> Vec<LogicPulse> {
    if sync_bit >= 64 || !(nominal_sample_rate_hz.is_finite() && nominal_sample_rate_hz > 0.0) {
        return Vec::new();
    }
    let mut edges: Vec<(u64, bool)> = Vec::with_capacity(transitions.len());
    let mut prev: Option<bool> = None;
    for &(ts_ns, mask) in transitions {
        let high = (mask >> sync_bit) & 1 == 1;
        if prev != Some(high) {
            let sample_idx = ((ts_ns.max(0) as f64) * nominal_sample_rate_hz / 1e9).round() as u64;
            edges.push((sample_idx, high));
            prev = Some(high);
        }
    }
    extract_sync_pulses(&edges, nominal_sample_rate_hz)
}

/// One self-describing SYNC frame decoded from pulse widths on the sync line:
/// 40 us preamble followed by 32 bits (LSB first) of the MCU microsecond
/// timestamp, where a 5 us pulse is bit 0 and a 20 us pulse is bit 1. All
/// pulses are separated by ~20 us low gaps. This carries the timestamp on the
/// SYNC wire alone, so hardware alignment does not need UART/RTT `@SYNC` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncFrame {
    /// Sample index of the preamble rising edge.
    pub rise_sample: u64,
    /// Low 32 bits of the MCU microsecond timestamp.
    pub mcu_us: u64,
}

/// Decode self-describing SYNC frames from already-extracted pulses.
pub fn decode_sync_frames(pulses: &[LogicPulse], sample_rate_hz: f64) -> Vec<SyncFrame> {
    if !(sample_rate_hz.is_finite() && sample_rate_hz > 0.0) {
        return Vec::new();
    }
    let us_per_sample = 1_000_000.0 / sample_rate_hz;
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < pulses.len() {
        let p = pulses[i];
        // Preamble is nominally 40 us; bit pulses are 5 us / 20 us.
        if p.width_us >= 30.0 {
            let start = p.rise_sample;
            let mut val: u64 = 0;
            let mut bit = 0u32;
            let mut prev = p;
            let mut j = i + 1;
            while j < pulses.len() && bit < 32 {
                let q = pulses[j];
                let gap_us = ((q.rise_sample as f64) * us_per_sample)
                    - ((prev.rise_sample as f64) * us_per_sample + prev.width_us);
                // Inter-bit gaps are ~20 us; a new frame starts ~200 ms later.
                if gap_us > 100.0 {
                    break;
                }
                if q.width_us >= 12.5 {
                    val |= 1u64 << bit;
                }
                bit += 1;
                prev = q;
                j += 1;
            }
            if bit == 32 {
                out.push(SyncFrame {
                    rise_sample: start,
                    mcu_us: val,
                });
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// Align PA2 pulses using self-describing SYNC frames (no UART/RTT needed).
/// Returns `None` when the capture does not contain at least two valid frames,
/// so callers can fall back to legacy 4-beat + UART @SYNC anchor matching.
pub fn align_sync_frames(
    pulses: &[LogicPulse],
    sample_rate_hz: f64,
) -> Option<SyncAlignmentResult> {
    if !(sample_rate_hz.is_finite() && sample_rate_hz > 0.0) {
        return None;
    }
    let frames = decode_sync_frames(pulses, sample_rate_hz);
    if frames.len() < 2 {
        return None;
    }
    // Unwrap the 32-bit microsecond counter across frames (wraps every ~71.6 min).
    let mut pairs: Vec<(f64, f64)> = Vec::with_capacity(frames.len());
    let mut full: u64 = frames[0].mcu_us & 0xFFFF_FFFF;
    pairs.push((frames[0].rise_sample as f64, full as f64));
    for f in &frames[1..] {
        let prev_raw = full & 0xFFFF_FFFF;
        let raw = f.mcu_us & 0xFFFF_FFFF;
        let delta = if raw >= prev_raw {
            raw - prev_raw
        } else {
            (1u64 << 32) - prev_raw + raw
        };
        full = full.wrapping_add(delta);
        pairs.push((f.rise_sample as f64, full as f64));
    }
    let nominal_us_per_sample = 1_000_000.0 / sample_rate_hz;
    let (offset_us, scale, max_res, rms) = ols_fit(&pairs)?;
    let rel_err = (scale - nominal_us_per_sample).abs() / nominal_us_per_sample;
    if rel_err > 0.005 {
        return None;
    }
    if max_res < 1.0 {
        Some(SyncAlignmentResult::Synced {
            offset_us,
            time_scale_us_per_sample: scale,
            matched_anchors: pairs.len(),
            max_residual_us: max_res,
            rms_residual_us: rms,
        })
    } else {
        Some(SyncAlignmentResult::FallbackAsof {
            reason_code: "RESIDUAL_EXCEEDED".into(),
            suggested_action:
                "检查 SYNC 飞线共地与采样时钟；自描述帧应为 40us 前导 + 32bit（5/20us 脉宽，20us 间隔）".into(),
            detail: format!(
                "SYNC 自描述帧匹配 {} 个，但最大残差 {:.2} us >= 1.0 us",
                pairs.len(),
                max_res
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtt_sync_line() {
        let a = parse_rtt_sync_line("@SYNC seq=3 us=1234567").unwrap();
        assert_eq!(a.seq, 3);
        assert_eq!(a.mcu_us, 1_234_567);
        assert!(parse_rtt_sync_line("UART log line").is_none());
        assert!(parse_rtt_sync_line("@SYNC seq=3").is_none());
        assert!(parse_rtt_sync_line("@SYNC seq=x us=1").is_none());
        let split = parse_rtt_sync_line("@SYNC seq=7 us=4294967290 us_hi=1").unwrap();
        assert_eq!(split.seq, 7);
        assert_eq!(split.mcu_us, (1u64 << 32) | 4294967290);
    }

    #[test]
    fn extracts_wide_and_narrow_pulses_and_filters_glitches() {
        let fs = 24_000_000.0;
        // samples: 20us wide = 480 samples, 5us narrow = 120, glitch 1us = 24
        let edges = vec![
            (100u64, true),
            (148u64, false), // 2us pulse -> kept
            (180, true),
            (184, false), // 0.167us glitch -> filtered
            (1000, true),
            (1480, false), // 20us wide
            (2000, true),
            (2120, false), // 5us narrow
        ];
        let pulses = extract_sync_pulses(&edges, fs);
        assert_eq!(pulses.len(), 3, "{pulses:?}");
        assert_eq!(pulses[0].rise_sample, 100);
        assert!((pulses[0].width_us - 2.0).abs() < 0.01);
        assert!(!pulses[0].is_wide);
        assert_eq!(pulses[1].rise_sample, 1000);
        assert!(pulses[1].is_wide);
        assert!((pulses[1].width_us - 20.0).abs() < 0.01);
        assert!(!pulses[2].is_wide);
        assert!((pulses[2].width_us - 5.0).abs() < 0.01);
    }

    #[test]
    fn aligns_synthetic_4beat_stream_with_ols() {
        let fs = 1_000_000.0;
        let nominal_us = 1_000_000.0 / fs; // 1 us/sample
        // Firmware emits anchors every 200ms (200_000 us) with 4-beat pattern.
        let mut anchors = Vec::new();
        for seq in 0..8u32 {
            anchors.push(RttSyncAnchor {
                seq,
                mcu_us: 1_000_000 + seq as u64 * 200_000,
                host_ts_ns: None,
            });
        }
        // Logic analyzer capture starts at mcu_us = 1_000_000 - 100_000 = 900_000.
        // offset_us = 900_000 (mcu time of sample 0). Scale slight crystal error.
        let offset_us = 900_000.0f64;
        let scale = nominal_us * (1.0 + 20e-6);
        let mut pulses = Vec::new();
        for a in &anchors {
            let sample = ((a.mcu_us as f64 - offset_us) / scale).round() as u64;
            pulses.push(LogicPulse {
                rise_sample: sample,
                width_us: if a.seq % 4 == 0 { 20.0 } else { 5.0 },
                is_wide: a.seq % 4 == 0,
            });
        }
        let res = align_sync_with_rtt(&pulses, &anchors, fs);
        match &res {
            SyncAlignmentResult::Synced {
                offset_us: off,
                time_scale_us_per_sample: sc,
                matched_anchors,
                max_residual_us,
                ..
            } => {
                assert!(*matched_anchors >= 2, "{res:?}");
                assert!((*off - offset_us).abs() < 1.5, "offset {off}");
                assert!((*sc - scale).abs() < 1e-3, "scale {sc}");
                assert!(*max_residual_us < 1.0, "residual {max_residual_us}");
            }
            other => panic!("expected synced, got {other:?}"),
        }
        let mcu = res.sample_to_mcu_us(100_000).unwrap();
        assert!((mcu - (offset_us + scale * 100_000.0)).abs() < 1.0);
    }

    #[test]
    fn window_sync_anchors_drops_previous_mcu_boot() {
        let mut anchors = Vec::new();
        // Old MCU boot: host 1..9s, mcu 5_000_000 + seq*200_000.
        for seq in 0..8u32 {
            anchors.push(RttSyncAnchor {
                seq,
                mcu_us: 5_000_000 + seq as u64 * 200_000,
                host_ts_ns: Some((seq as i64 + 1) * 1_000_000_000),
            });
        }
        // Reset, then new MCU boot: host 20..28s, mcu restarts near 100_000.
        for seq in 0..8u32 {
            anchors.push(RttSyncAnchor {
                seq,
                mcu_us: 100_000 + seq as u64 * 200_000,
                host_ts_ns: Some((seq as i64 + 20) * 1_000_000_000),
            });
        }
        let windowed = window_sync_anchors(&anchors, 300);
        assert_eq!(windowed.len(), 8, "{windowed:?}");
        assert!(
            windowed.iter().all(|a| a.mcu_us < 2_000_000),
            "old boot leaked into fit: {windowed:?}"
        );
        assert!(windowed.windows(2).all(|w| w[0].mcu_us < w[1].mcu_us));

        let fs = 1_000_000.0;
        let offset_us = 50_000.0;
        let scale = 1.0;
        let pulses: Vec<LogicPulse> = windowed
            .iter()
            .map(|a| LogicPulse {
                rise_sample: ((a.mcu_us as f64 - offset_us) / scale).round() as u64,
                width_us: if a.seq % 4 == 0 { 20.0 } else { 5.0 },
                is_wide: a.seq % 4 == 0,
            })
            .collect();
        let res = align_sync_with_rtt(&pulses, &windowed, fs);
        match res {
            SyncAlignmentResult::Synced {
                offset_us: off,
                matched_anchors,
                max_residual_us,
                ..
            } => {
                assert!(matched_anchors >= 2);
                assert!((off - offset_us).abs() < 2.0, "offset {off}");
                assert!(max_residual_us < 1.0, "residual {max_residual_us}");
            }
            other => panic!("expected synced current boot, got {other:?}"),
        }
    }

    #[test]
    fn rejects_when_phase_pattern_does_not_match() {
        let fs = 1_000_000.0;
        let anchors: Vec<RttSyncAnchor> = (0..4)
            .map(|seq| RttSyncAnchor {
                seq,
                mcu_us: seq as u64 * 100_000,
                host_ts_ns: None,
            })
            .collect();
        // All pulses wide -> first pulse matches seq 0 (wide) but later seq 1..3
        // are narrow so at most 1 pair -> SYNC_PHASE_MISMATCH.
        let pulses: Vec<LogicPulse> = (0..4)
            .map(|i| LogicPulse {
                rise_sample: i * 100_000,
                width_us: 20.0,
                is_wide: i == 0,
            })
            .collect();
        let mut bad = pulses.clone();
        for p in &mut bad {
            p.is_wide = true;
        }
        let _ = pulses;
        let res = align_sync_with_rtt(&bad, &anchors, fs);
        match res {
            SyncAlignmentResult::FallbackAsof { reason_code, .. } => {
                assert_eq!(reason_code, "SYNC_PHASE_MISMATCH");
            }
            other => panic!("expected fallback, got {other:?}"),
        }
    }

    #[test]
    fn fallback_reasons_for_missing_or_insufficient_anchors() {
        let fs = 1_000_000.0;
        let r1 = align_sync_with_rtt(&[], &[], fs);
        assert!(matches!(
            r1,
            SyncAlignmentResult::FallbackAsof { ref reason_code, .. } if reason_code == "NO_SYNC_PULSE"
        ));
        let r2 = align_sync_with_rtt(
            &[LogicPulse { rise_sample: 1, width_us: 5.0, is_wide: false }],
            &[],
            fs,
        );
        assert!(matches!(
            r2,
            SyncAlignmentResult::FallbackAsof { ref reason_code, .. } if reason_code == "INSUFFICIENT_ANCHORS"
        ));
    }

    /// Regression from a real fx2lafw + STM32H743 capture: the logic capture and
    /// the UART capture start at different times, so the first observed pulse
    /// does not correspond to the first observed anchor. 1 MHz nominal clock.
    #[test]
    fn aligns_real_capture_with_midstream_start() {
        let anchors_plain: &[(u32, u64)] = &[
            (1390, 284410719),
            (1391, 284611719),
            (1392, 284812719),
            (1393, 285022719),
            (1394, 285223719),
            (1395, 285424719),
            (1396, 285625719),
            (1397, 285826719),
            (1398, 286036719),
            (1399, 286237719),
            (1400, 286438719),
            (1401, 286639719),
            (1402, 286840719),
            (1403, 287050719),
            (1404, 287251719),
            (1405, 287452719),
            (1406, 287653719),
            (1407, 287854719),
            (1408, 288064719),
            (1409, 288265719),
            (1410, 288466719),
            (1411, 288667719),
            (1412, 288868719),
            (1413, 289078719),
            (1414, 289279719),
            (1415, 289480719),
            (1416, 289681719),
            (1417, 289882719),
            (1418, 290092719),
            (1419, 290293719)
        ];
        let anchors: Vec<RttSyncAnchor> = anchors_plain
            .iter()
            .map(|&(seq, mcu_us)| RttSyncAnchor { seq, mcu_us , host_ts_ns: None })
            .collect();
        // (rise_sample, width_us) as seen by the logic analyzer at 1 MHz.
        let raw_pulses: &[(u64, f64)] = &[
            (157254, 5.0),
            (358250, 5.0),
            (568246, 20.0),
            (769242, 5.0),
            (970238, 5.0),
            (1171234, 5.0),
            (1372230, 20.0),
            (1582226, 5.0),
            (1783222, 5.0),
            (1984218, 5.0),
            (2185214, 19.0),
            (2386209, 5.0),
            (2596205, 5.0),
            (2797201, 5.0),
            (2998197, 20.0),
            (3199193, 5.0),
            (3400189, 5.0),
            (3610185, 5.0),
            (3811181, 20.0),
            (4012177, 5.0),
            (4213173, 5.0),
            (4414169, 5.0),
            (4624165, 19.0),
            (4825161, 4.0)
        ];
        let pulses: Vec<LogicPulse> = raw_pulses
            .iter()
            .map(|&(rise_sample, width_us)| LogicPulse {
                rise_sample,
                width_us,
                is_wide: width_us >= 12.0,
            })
            .collect();
        let res = align_sync_with_rtt(&pulses, &anchors, 1_000_000.0);
        match &res {
            SyncAlignmentResult::Synced {
                offset_us,
                time_scale_us_per_sample,
                matched_anchors,
                max_residual_us,
                ..
            } => {
                assert!(*matched_anchors >= 10, "matched {matched_anchors}");
                assert!(*max_residual_us < 1.0, "residual {max_residual_us}");
                assert!(
                    (*time_scale_us_per_sample - 1.0).abs() < 0.001,
                    "scale {time_scale_us_per_sample}"
                );
                assert!((*offset_us - 283_440_461.55).abs() < 50.0, "offset {offset_us}");
            }
            other => panic!("expected synced on real capture, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod self_describing_tests {
    use super::*;

    fn frame_pulses(frames: &[(u64, u32)], fs: f64, offset_us: f64) -> Vec<LogicPulse> {
        // Encode frames at nominal sample rate with optional clock offset.
        let mut out = Vec::new();
        for &(rise_sample, mcu_us) in frames {
            let mut t_us = (rise_sample as f64) / fs * 1_000_000.0 + offset_us;
            out.push(LogicPulse {
                rise_sample: (t_us * fs / 1e6).round() as u64,
                width_us: 40.0,
                is_wide: true,
            });
            t_us += 40.0 + 20.0;
            for b in 0..32u32 {
                let w = if (mcu_us >> b) & 1 == 1 { 20.0 } else { 5.0 };
                out.push(LogicPulse {
                    rise_sample: (t_us * fs / 1e6).round() as u64,
                    width_us: w,
                    is_wide: w >= 12.0,
                });
                t_us += w + 20.0;
            }
        }
        out
    }

    #[test]
    fn decodes_and_aligns_self_describing_sync_frames_without_uart() {
        let fs = 24_000_000.0;
        // Two frames 200 ms apart, MCU timestamps in a later boot range.
        let base_us = 3_000_000_000u64;
        let frames = vec![
            (2_400_000u64, (base_us & 0xFFFF_FFFF) as u32),
            (7_200_000u64, ((base_us + 200_000) & 0xFFFF_FFFF) as u32),
        ];
        let pulses = frame_pulses(&frames, fs, 0.0);
        let decoded = decode_sync_frames(&pulses, fs);
        assert_eq!(decoded.len(), 2, "{decoded:?}");
        assert_eq!(decoded[0].mcu_us, base_us & 0xFFFF_FFFF);
        let res = align_sync_frames(&pulses, fs).expect("self-describing align");
        match res {
            SyncAlignmentResult::Synced {
                matched_anchors,
                max_residual_us,
                time_scale_us_per_sample,
                ..
            } => {
                assert_eq!(matched_anchors, 2);
                assert!(max_residual_us < 1.0, "residual {max_residual_us}");
                assert!((time_scale_us_per_sample - 1e6 / fs).abs() < 1e-9);
            }
            other => panic!("expected synced, got {other:?}"),
        }
    }

    #[test]
    fn self_describing_align_unwraps_32bit_counter_and_ignores_legacy_pulses() {
        let fs = 1_000_000.0;
        let frames = vec![
            (100_000u64, 0xFFFF_FF00u32),
            (300_000u64, 0x0003_0C40u32),
        ];
        let pulses = frame_pulses(&frames, fs, 0.0);
        let res = align_sync_frames(&pulses, fs).expect("wrapped frames");
        assert!(res.is_synced(), "{res:?}");

        // Legacy 4-beat stream (5/20 us pulses, no 40 us preamble) must not be
        // misread as self-describing frames: the caller falls back to anchors.
        let legacy: Vec<LogicPulse> = (0..16)
            .map(|i| {
                let w = if i % 4 == 0 { 20.0 } else { 5.0 };
                LogicPulse {
                    rise_sample: i as u64 * 60_000,
                    width_us: w,
                    is_wide: w >= 12.0,
                }
            })
            .collect();
        assert!(decode_sync_frames(&legacy, fs).is_empty());
        assert!(align_sync_frames(&legacy, fs).is_none());
    }
}
