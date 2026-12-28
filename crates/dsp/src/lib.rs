//! Stage 3 high-order spectrum DSP: PSD, STFT, fundamental/harmonics,
//! THD/SNR/SINAD/ENOB, pure-Rust biquad filtering and honest
//! `SamplingQuality` gating (Invariant #5).

use core_model::{QualityWarning, SamplingQuality};
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;
use serde::{Deserialize, Serialize};

pub const HIGH_JITTER_THRESHOLD_US: f64 = 50.0;
pub const RELATIVE_JITTER_FRACTION: f64 = 0.1;
pub const MAX_HARMONIC_ORDER: u32 = 10;
pub const PSD_MAX_POINTS: usize = 128;
pub const STFT_MAX_FRAMES: usize = 64;
const POWER_LOBE_RADIUS: usize = 3;
const PEAK_LOBE_RADIUS: usize = 2;

#[derive(Debug, Clone)]
pub struct SpectrumRequest {
    pub samples: Vec<f32>,
    pub quality: SamplingQuality,
    pub top_n: usize,
    pub start_ts_ns: i64,
    pub filter: Option<FilterSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarmonicPeak {
    pub freq_hz: f64,
    pub mag_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarmonicComponent {
    pub order: u32,
    pub freq_hz: f64,
    pub mag_db: f64,
    pub rel_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PsdPoint {
    pub freq_hz: f64,
    pub power_db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StftFrame {
    pub ts_ns: i64,
    pub top_hz: f64,
    pub top_db: f64,
}

fn default_q() -> f64 {
    std::f64::consts::FRAC_1_SQRT_2
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterSpec {
    /// `lowpass`, `highpass` or `bandpass`.
    pub kind: String,
    pub cutoff_hz: f64,
    #[serde(default = "default_q")]
    pub q: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterComparison {
    pub filter: FilterSpec,
    pub before_rms: f64,
    pub after_rms: f64,
    pub attenuation_db: f64,
    pub before_peak_hz: Option<f64>,
    pub after_peak_hz: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumReport {
    pub quality: SamplingQuality,
    pub sample_count: usize,
    pub window_sec: f64,
    pub fs_hz: f64,
    pub resolution_hz: f64,
    pub top_peaks: Vec<HarmonicPeak>,
    pub fundamental_hz: Option<f64>,
    pub harmonics: Vec<HarmonicComponent>,
    pub thd_db: Option<f64>,
    pub thd_percent: Option<f64>,
    pub snr_db: Option<f64>,
    pub sinad_db: Option<f64>,
    pub enob_bits: Option<f64>,
    pub psd: Vec<PsdPoint>,
    pub stft: Vec<StftFrame>,
    pub filtered: Option<FilterComparison>,
    pub suppressed_due_to_jitter: bool,
    pub notes: Vec<String>,
    /// Where the samples came from: `ring` (live RAM ring) or `spt` (persisted
    /// `.spt` Parquet fallback after hardware disconnect/restart). Set by the
    /// daemon; omitted for direct DSP library callers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

/// Evaluate sampling honesty before publishing spectral peaks (Invariant #5).
pub fn evaluate_quality(
    nominal_hz: Option<f64>,
    effective_hz: f64,
    jitter_p95_us: f64,
    dropped_gaps: u32,
    max_allowed_gaps: u32,
    is_uniform: bool,
) -> SamplingQuality {
    let mut warnings = Vec::new();
    if !is_uniform {
        warnings.push(QualityWarning {
            reason_code: "NON_UNIFORM_STREAM".into(),
            suggested_action:
                "Switch to a hardware-timestamped DMA/RTT channel or explicitly resample.".into(),
        });
    }
    if jitter_p95_us > jitter_threshold_us(effective_hz) {
        warnings.push(QualityWarning {
            reason_code: "HIGH_JITTER".into(),
            suggested_action:
                "Lower polling rate or avoid trusting kHz-range FFT peaks from this stream.".into(),
        });
    }
    if dropped_gaps > max_allowed_gaps {
        warnings.push(QualityWarning {
            reason_code: "GAPS_EXCEEDED".into(),
            suggested_action:
                "Inspect dropped_bytes/gaps before comparing spectral magnitudes.".into(),
        });
    }
    SamplingQuality {
        is_uniform,
        nominal_hz,
        effective_hz,
        jitter_p95_us,
        dropped_gaps,
        max_allowed_gaps,
        resampled: false,
        warnings,
    }
}

/// Jitter threshold in microseconds: absolute floor or 10% of sample period.
pub fn jitter_threshold_us(effective_hz: f64) -> f64 {
    let relative = if effective_hz.is_finite() && effective_hz > 0.0 {
        RELATIVE_JITTER_FRACTION * 1_000_000.0 / effective_hz
    } else {
        0.0
    };
    HIGH_JITTER_THRESHOLD_US.max(relative)
}

/// True when sampling quality is too jittery to publish trustworthy peaks.
pub fn is_jitter_suppressed(quality: &SamplingQuality) -> bool {
    quality
        .warnings
        .iter()
        .any(|w| w.reason_code == "HIGH_JITTER")
        || quality.jitter_p95_us > jitter_threshold_us(quality.effective_hz)
}

struct CoreSpectrum {
    fft_len: usize,
    bin_hz: f64,
    window_sum: f64,
    mag: Vec<f64>,
    power: Vec<f64>,
}

fn hann_window(n: usize) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![1.0];
    }
    let denom = (n - 1) as f64;
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / denom).cos()))
        .collect()
}

fn compute_spectrum(samples: &[f32], fs_hz: f64) -> Option<CoreSpectrum> {
    if samples.len() < 2 || !(fs_hz.is_finite() && fs_hz > 0.0) {
        return None;
    }
    // Bound memory for very large windows: keep the newest ~1M samples.
    let max_fft = 1usize << 20;
    let start = samples.len().saturating_sub(max_fft);
    let used = &samples[start..];
    let n = used.len();
    let fft_len = n.next_power_of_two().max(16);
    let mean = used.iter().map(|&v| v as f64).sum::<f64>() / n as f64;
    let window = hann_window(n);
    let window_sum: f64 = window.iter().sum();
    if !window_sum.is_finite() || window_sum <= 0.0 {
        return None;
    }
    let mut buffer = vec![Complex32::new(0.0, 0.0); fft_len];
    for i in 0..n {
        let x = (used[i] as f64 - mean) * window[i];
        buffer[i] = Complex32::new(x as f32, 0.0);
    }
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    fft.process(&mut buffer);

    let half = fft_len / 2;
    let mut mag = Vec::with_capacity(half + 1);
    let mut power = Vec::with_capacity(half + 1);
    for c in buffer.iter().take(half + 1) {
        let re = c.re as f64;
        let im = c.im as f64;
        let p = re * re + im * im;
        power.push(p);
        mag.push(p.sqrt());
    }
    Some(CoreSpectrum {
        fft_len,
        bin_hz: fs_hz / fft_len as f64,
        window_sum,
        mag,
        power,
    })
}

fn interpolate_peak(k: usize, a: f64, b: f64, c: f64, bin_hz: f64) -> (f64, f64) {
    let la = a.max(1e-30).ln();
    let lb = b.max(1e-30).ln();
    let lc = c.max(1e-30).ln();
    let denom = la - 2.0 * lb + lc;
    let delta = if denom.abs() > 1e-12 {
        (0.5 * (la - lc) / denom).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    let freq = (k as f64 + delta) * bin_hz;
    let vertex = lb - 0.25 * (la - lc) * delta;
    let mag = vertex.exp();
    let mag = if mag.is_finite() && mag > 0.0 { mag } else { b };
    (freq, mag)
}

fn find_peaks(core: &CoreSpectrum) -> Vec<HarmonicPeak> {
    let half = core.fft_len / 2;
    let mut peaks = Vec::new();
    for k in 1..half {
        let a = core.mag[k - 1];
        let b = core.mag[k];
        let c = core.mag[k + 1];
        if b > a && b >= c && b > 0.0 {
            let (freq, mag) = interpolate_peak(k, a, b, c, core.bin_hz);
            let amp = 2.0 * mag / core.window_sum;
            let db = 20.0 * amp.max(1e-12).log10();
            peaks.push(HarmonicPeak {
                freq_hz: freq,
                mag_db: db,
            });
        }
    }
    peaks.sort_by(|a, b| {
        b.mag_db
            .partial_cmp(&a.mag_db)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    peaks
}

/// Lightweight dominant-peak helper for `emb observe` spectral hints.
pub fn dominant_peak(samples: &[f32], fs_hz: f64) -> Option<HarmonicPeak> {
    let core = compute_spectrum(samples, fs_hz)?;
    find_peaks(&core).into_iter().next()
}

fn detect_fundamental(peaks: &[HarmonicPeak], bin_hz: f64) -> Option<f64> {
    let strongest = peaks.first()?;
    let max_db = strongest.mag_db;
    let mut f0 = strongest.freq_hz;
    // If a lower sub-harmonic peak is within 25 dB of the strongest peak,
    // prefer it as the fundamental (e.g. signal with a dominant 2nd/3rd harmonic).
    for d in 2..=4 {
        let target = f0 / d as f64;
        if let Some(p) = peaks
            .iter()
            .find(|p| (p.freq_hz - target).abs() <= 1.5 * bin_hz)
        {
            if p.mag_db >= max_db - 25.0 {
                f0 = p.freq_hz;
                break;
            }
        }
    }
    Some(f0)
}

struct Metrics {
    harmonics: Vec<HarmonicComponent>,
    thd_db: Option<f64>,
    thd_percent: Option<f64>,
    snr_db: Option<f64>,
    sinad_db: Option<f64>,
    enob_bits: Option<f64>,
}

fn harmonic_metrics(core: &CoreSpectrum, fs_hz: f64, f0: f64) -> Metrics {
    let half = core.fft_len / 2;
    let bin_hz = core.bin_hz;
    let k0 = ((f0 / bin_hz).round() as usize).clamp(1, half.saturating_sub(1));
    let fund_amp = 2.0 * core.mag[k0] / core.window_sum;
    let fund_db = 20.0 * fund_amp.max(1e-12).log10();

    let mut harmonics = Vec::new();
    let mut harmonic_bins: Vec<usize> = Vec::new();
    for order in 1..=MAX_HARMONIC_ORDER {
        let hf = order as f64 * f0;
        if hf >= fs_hz / 2.0 {
            break;
        }
        let kb = (hf / bin_hz).round() as usize;
        if kb == 0 || kb >= half {
            break;
        }
        let lo = kb.saturating_sub(PEAK_LOBE_RADIUS).max(1);
        let hi = (kb + PEAK_LOBE_RADIUS).min(half - 1);
        let mut best_bin = kb;
        let mut best_mag = -1.0f64;
        for (b, &mag) in core.mag.iter().enumerate().take(hi + 1).skip(lo) {
            if mag > best_mag {
                best_mag = mag;
                best_bin = b;
            }
        }
        let (freq, mag) = if best_bin > 1 && best_bin < half - 1 {
            interpolate_peak(
                best_bin,
                core.mag[best_bin - 1],
                core.mag[best_bin],
                core.mag[best_bin + 1],
                bin_hz,
            )
        } else {
            (best_bin as f64 * bin_hz, core.mag[best_bin])
        };
        let amp = 2.0 * mag / core.window_sum;
        let mag_db = 20.0 * amp.max(1e-12).log10();
        let freq_out = if order == 1 { f0 } else { freq };
        harmonics.push(HarmonicComponent {
            order,
            freq_hz: freq_out,
            mag_db,
            rel_db: mag_db - fund_db,
        });
        if order >= 2 {
            harmonic_bins.push(kb);
        }
    }

    // Total power excludes DC and Nyquist bins.
    let total: f64 = core.power[1..half].iter().sum();
    let mut used = vec![false; half];
    let mark_lobe = |kb: usize, used: &mut Vec<bool>| {
        let lo = kb.saturating_sub(POWER_LOBE_RADIUS).max(1);
        let hi = (kb + POWER_LOBE_RADIUS).min(half - 1);
        let mut sum = 0.0;
        for b in lo..=hi {
            if !used[b] {
                used[b] = true;
                sum += core.power[b];
            }
        }
        sum
    };
    let p_sig = mark_lobe(k0, &mut used);
    let mut p_harm = 0.0;
    for kb in harmonic_bins {
        if kb >= 1 && kb < half {
            p_harm += mark_lobe(kb, &mut used);
        }
    }
    if !p_sig.is_finite() || p_sig <= 0.0 {
        return Metrics {
            harmonics,
            thd_db: None,
            thd_percent: None,
            snr_db: None,
            sinad_db: None,
            enob_bits: None,
        };
    }
    let p_noise = (total - p_sig - p_harm).max(0.0);
    let thd_ratio = if p_harm > 0.0 {
        (p_harm / p_sig).sqrt()
    } else {
        0.0
    };
    let thd_db = if p_harm > 0.0 {
        Some(20.0 * thd_ratio.max(1e-12).log10())
    } else {
        None
    };
    let thd_percent = Some(thd_ratio * 100.0);
    let snr_db = if p_noise > 0.0 {
        Some((10.0 * (p_sig / p_noise).log10()).min(150.0))
    } else {
        Some(150.0)
    };
    let p_nd = p_noise + p_harm;
    let sinad_db = if p_nd > 0.0 {
        Some((10.0 * (p_sig / p_nd).log10()).min(150.0))
    } else {
        Some(150.0)
    };
    let enob_bits = sinad_db.map(|s| (s - 1.76) / 6.02);
    Metrics {
        harmonics,
        thd_db,
        thd_percent,
        snr_db,
        sinad_db,
        enob_bits,
    }
}

fn downsample_psd(core: &CoreSpectrum) -> Vec<PsdPoint> {
    let half = core.fft_len / 2;
    if half <= 1 {
        return Vec::new();
    }
    let n_bins = half - 1;
    let step = n_bins.div_ceil(PSD_MAX_POINTS).max(1);
    let mut out = Vec::new();
    let mut k = 1usize;
    while k < half {
        let end = (k + step).min(half);
        let mut max_db = f64::NEG_INFINITY;
        let mut max_k = k;
        for b in k..end {
            let amp = 2.0 * core.mag[b] / core.window_sum;
            let db = 20.0 * amp.max(1e-12).log10();
            if db > max_db {
                max_db = db;
                max_k = b;
            }
        }
        out.push(PsdPoint {
            freq_hz: max_k as f64 * core.bin_hz,
            power_db: max_db,
        });
        k = end;
    }
    out
}

fn downsample_frames(frames: Vec<StftFrame>, max_frames: usize) -> Vec<StftFrame> {
    if frames.len() <= max_frames || max_frames == 0 {
        return frames;
    }
    let stride = frames.len().div_ceil(max_frames);
    frames.into_iter().step_by(stride).take(max_frames).collect()
}

fn compute_stft(samples: &[f32], fs_hz: f64, start_ts_ns: i64) -> Vec<StftFrame> {
    let n = samples.len();
    if n < 64 {
        return Vec::new();
    }
    let cap = 1024usize.min(n);
    let mut frame_size = 1usize;
    while frame_size * 2 <= cap {
        frame_size *= 2;
    }
    if frame_size < 64 {
        return Vec::new();
    }
    let hop = (frame_size / 2).max(1);
    let mut frames = Vec::new();
    let mut start = 0usize;
    while start + frame_size <= n {
        if let Some(core) = compute_spectrum(&samples[start..start + frame_size], fs_hz) {
            if let Some(peak) = find_peaks(&core).into_iter().next() {
                let ts_ns = start_ts_ns + ((start as f64) * 1e9 / fs_hz) as i64;
                frames.push(StftFrame {
                    ts_ns,
                    top_hz: peak.freq_hz,
                    top_db: peak.mag_db,
                });
            }
        }
        start += hop;
    }
    downsample_frames(frames, STFT_MAX_FRAMES)
}

/// Direct Form II Transposed biquad section.
#[derive(Debug, Clone, Copy)]
pub struct Biquad {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Biquad {
    pub fn new(fs_hz: f64, spec: &FilterSpec) -> Result<Self, String> {
        if !(fs_hz.is_finite() && fs_hz > 0.0) {
            return Err("filter requires a positive sampling rate".into());
        }
        if !(spec.cutoff_hz.is_finite() && spec.cutoff_hz > 0.0 && spec.cutoff_hz < fs_hz / 2.0)
        {
            return Err(format!(
                "filter cutoff_hz={} must be in (0, fs/2={})",
                spec.cutoff_hz,
                fs_hz / 2.0
            ));
        }
        if !(spec.q.is_finite() && spec.q > 0.0) {
            return Err(format!("filter q={} must be > 0", spec.q));
        }
        let w0 = 2.0 * std::f64::consts::PI * spec.cutoff_hz / fs_hz;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * spec.q);
        let (b0, b1, b2) = match spec.kind.to_ascii_lowercase().as_str() {
            "lowpass" | "low" => (
                (1.0 - cos_w0) / 2.0,
                1.0 - cos_w0,
                (1.0 - cos_w0) / 2.0,
            ),
            "highpass" | "high" => (
                (1.0 + cos_w0) / 2.0,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) / 2.0,
            ),
            "bandpass" | "band" => (alpha, 0.0, -alpha),
            other => {
                return Err(format!(
                    "unknown filter kind `{other}` (use lowpass/highpass/bandpass)"
                ))
            }
        };
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;
        Ok(Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        })
    }

    pub fn process(&self, input: &[f32]) -> Vec<f32> {
        let mut out = Vec::with_capacity(input.len());
        let mut z1 = 0.0f64;
        let mut z2 = 0.0f64;
        for &x in input {
            let x = x as f64;
            let y = self.b0 * x + z1;
            z1 = self.b1 * x - self.a1 * y + z2;
            z2 = self.b2 * x - self.a2 * y;
            out.push(y as f32);
        }
        out
    }
}

pub fn apply_filter(samples: &[f32], fs_hz: f64, spec: &FilterSpec) -> Result<Vec<f32>, String> {
    let biquad = Biquad::new(fs_hz, spec)?;
    Ok(biquad.process(samples))
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&v| (v as f64) * (v as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn filter_comparison(
    req: &SpectrumRequest,
    fs_hz: f64,
    before_peak_hz: Option<f64>,
    suppressed: bool,
) -> Result<Option<FilterComparison>, String> {
    let Some(spec) = &req.filter else {
        return Ok(None);
    };
    let filtered_samples = apply_filter(&req.samples, fs_hz, spec)?;
    let before_rms = rms(&req.samples);
    let after_rms = rms(&filtered_samples);
    let attenuation_db = if before_rms > 0.0 {
        20.0 * (after_rms.max(1e-12) / before_rms).log10()
    } else {
        0.0
    };
    let after_peak_hz = if suppressed {
        None
    } else {
        compute_spectrum(&filtered_samples, fs_hz)
            .and_then(|c| find_peaks(&c).into_iter().next())
            .map(|p| p.freq_hz)
    };
    Ok(Some(FilterComparison {
        filter: spec.clone(),
        before_rms,
        after_rms,
        attenuation_db,
        before_peak_hz: if suppressed { None } else { before_peak_hz },
        after_peak_hz,
    }))
}

pub fn analyze_spectrum(req: &SpectrumRequest) -> Result<SpectrumReport, String> {
    let n = req.samples.len();
    if n < 8 {
        return Err(format!(
            "not enough samples for spectrum analysis ({n} < 8)"
        ));
    }
    let quality = req.quality.clone();
    let fs_hz = quality.effective_hz;
    if !(fs_hz.is_finite() && fs_hz > 0.0) {
        return Err(
            "sampling quality has no measured effective_hz; cannot run FFT without a time base"
                .into(),
        );
    }
    let codes: Vec<&str> = quality
        .warnings
        .iter()
        .map(|w| w.reason_code.as_str())
        .collect();
    let suppressed = is_jitter_suppressed(&quality);
    let mut notes = Vec::new();
    if suppressed {
        notes.push(format!(
            "spectral peaks suppressed: HIGH_JITTER (jitter_p95_us={:.1} > {:.1}); resample or use a hardware-timestamped stream",
            quality.jitter_p95_us, HIGH_JITTER_THRESHOLD_US
        ));
    }
    if codes.contains(&"NON_UNIFORM_STREAM") {
        notes.push(
            "NON_UNIFORM_STREAM: host-observed timestamps; peaks use measured effective_hz".into(),
        );
    }
    if codes.contains(&"GAPS_EXCEEDED") {
        notes.push("GAPS_EXCEEDED: dropped gaps present in stream".into());
    }
    if codes.contains(&"DIRTY_FRAME_DROPPED") {
        notes.push("DIRTY_FRAME_DROPPED: dirty frames were discarded before analysis".into());
    }
    if codes.contains(&"RESET_WINDOW_DROPPED") {
        notes.push("RESET_WINDOW_DROPPED: post-reset frames were discarded".into());
    }

    let fft_len_hint = n.next_power_of_two();
    if suppressed {
        let filtered = filter_comparison(req, fs_hz, None, true)?;
        return Ok(SpectrumReport {
            quality,
            sample_count: n,
            window_sec: n as f64 / fs_hz,
            fs_hz,
            resolution_hz: fs_hz / fft_len_hint as f64,
            top_peaks: Vec::new(),
            fundamental_hz: None,
            harmonics: Vec::new(),
            thd_db: None,
            thd_percent: None,
            snr_db: None,
            sinad_db: None,
            enob_bits: None,
            psd: Vec::new(),
            stft: Vec::new(),
            filtered,
            suppressed_due_to_jitter: true,
            notes,
            source: None,
        });
    }

    let core = compute_spectrum(&req.samples, fs_hz)
        .ok_or_else(|| "failed to compute FFT spectrum".to_string())?;
    let all_peaks = find_peaks(&core);
    let top_n = req.top_n.clamp(1, 20);
    let top_peaks: Vec<HarmonicPeak> = all_peaks.iter().take(top_n).cloned().collect();
    let fundamental_hz = detect_fundamental(&all_peaks, core.bin_hz);

    let metrics = fundamental_hz
        .map(|f0| harmonic_metrics(&core, fs_hz, f0))
        .unwrap_or(Metrics {
            harmonics: Vec::new(),
            thd_db: None,
            thd_percent: None,
            snr_db: None,
            sinad_db: None,
            enob_bits: None,
        });

    let psd = downsample_psd(&core);
    let stft = compute_stft(&req.samples, fs_hz, req.start_ts_ns);

    let filtered = filter_comparison(req, fs_hz, top_peaks.first().map(|p| p.freq_hz), false)?;

    Ok(SpectrumReport {
        quality,
        sample_count: n,
        window_sec: n as f64 / fs_hz,
        fs_hz,
        resolution_hz: core.bin_hz,
        top_peaks,
        fundamental_hz,
        harmonics: metrics.harmonics,
        thd_db: metrics.thd_db,
        thd_percent: metrics.thd_percent,
        snr_db: metrics.snr_db,
        sinad_db: metrics.sinad_db,
        enob_bits: metrics.enob_bits,
        psd,
        stft,
        filtered,
        suppressed_due_to_jitter: false,
        notes,
        source: None,
    })
}
