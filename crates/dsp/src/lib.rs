use core_model::{QualityWarning, SamplingQuality};

#[derive(Debug, Clone)]
pub struct SpectrumRequest {
    pub samples: Vec<f32>,
    pub quality: SamplingQuality,
    pub top_n: usize,
}

#[derive(Debug, Clone)]
pub struct HarmonicPeak {
    pub freq_hz: f64,
    pub mag_db: f64,
}

#[derive(Debug, Clone)]
pub struct SpectrumReport {
    pub quality: SamplingQuality,
    pub top_peaks: Vec<HarmonicPeak>,
    pub thd_db: Option<f64>,
    pub suppressed_due_to_jitter: bool,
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
            suggested_action: "Switch to a hardware-timestamped DMA/RTT channel or explicitly resample.".into(),
        });
    }
    if jitter_p95_us > 50.0 {
        warnings.push(QualityWarning {
            reason_code: "HIGH_JITTER".into(),
            suggested_action: "Lower polling rate or avoid trusting kHz-range FFT peaks from this stream.".into(),
        });
    }
    if dropped_gaps > max_allowed_gaps {
        warnings.push(QualityWarning {
            reason_code: "GAPS_EXCEEDED".into(),
            suggested_action: "Inspect dropped_bytes/gaps before comparing spectral magnitudes.".into(),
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
