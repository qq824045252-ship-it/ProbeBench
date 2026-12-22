use core_model::SamplingQuality;
use dsp::{
    analyze_spectrum, apply_filter, dominant_peak, evaluate_quality, FilterSpec, SpectrumRequest,
};

fn uniform_quality(fs_hz: f64) -> SamplingQuality {
    SamplingQuality {
        is_uniform: true,
        nominal_hz: Some(fs_hz),
        effective_hz: fs_hz,
        jitter_p95_us: 0.0,
        dropped_gaps: 0,
        max_allowed_gaps: 3,
        resampled: false,
        warnings: Vec::new(),
    }
}

fn sine_wave(fs_hz: f64, n: usize, freq_hz: f64, amp: f64) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let t = i as f64 / fs_hz;
            (amp * (2.0 * std::f64::consts::PI * freq_hz * t).sin()) as f32
        })
        .collect()
}

fn request(samples: Vec<f32>, quality: SamplingQuality) -> SpectrumRequest {
    SpectrumRequest {
        samples,
        quality,
        top_n: 5,
        start_ts_ns: 0,
        filter: None,
    }
}

#[test]
fn known_sine_peak_and_metrics_are_accurate() {
    let fs = 100_000.0;
    let n = 4096;
    let samples = sine_wave(fs, n, 1000.0, 1.0);
    let report = analyze_spectrum(&request(samples, uniform_quality(fs))).unwrap();
    assert!(!report.suppressed_due_to_jitter);
    assert_eq!(report.sample_count, n);
    assert!((report.window_sec - n as f64 / fs).abs() < 1e-9);

    let top = report.top_peaks.first().expect("top peak");
    assert!(
        (top.freq_hz - 1000.0).abs() < 1.5,
        "peak freq {} Hz",
        top.freq_hz
    );
    assert!(
        (top.mag_db - 0.0).abs() < 0.5,
        "peak mag {} dB",
        top.mag_db
    );
    assert!(
        (report.fundamental_hz.unwrap() - 1000.0).abs() < 1.5,
        "fundamental {:?}",
        report.fundamental_hz
    );

    // A pure sine has negligible harmonic distortion.
    assert!(report.thd_db.unwrap() < -60.0, "thd {:?}", report.thd_db);
    assert!(report.thd_percent.unwrap() < 0.1);
    assert!(report.snr_db.unwrap() > 60.0, "snr {:?}", report.snr_db);
    assert!(report.sinad_db.unwrap() > 60.0, "sinad {:?}", report.sinad_db);
    assert!(report.enob_bits.unwrap() > 8.0, "enob {:?}", report.enob_bits);

    assert!(!report.psd.is_empty() && report.psd.len() <= dsp::PSD_MAX_POINTS);
    let max_psd = report
        .psd
        .iter()
        .max_by(|a, b| a.power_db.partial_cmp(&b.power_db).unwrap())
        .unwrap();
    assert!(
        (max_psd.freq_hz - 1000.0).abs() < 2.0 * report.resolution_hz,
        "psd peak {} Hz",
        max_psd.freq_hz
    );

    assert!(!report.stft.is_empty());
    for frame in &report.stft {
        assert!(
            (frame.top_hz - 1000.0).abs() < 30.0,
            "stft frame top {} Hz",
            frame.top_hz
        );
    }
}

#[test]
fn harmonic_thd_snr_sinad_enob_match_known_amplitudes() {
    let fs = 100_000.0;
    let n = 4096;
    let samples: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / fs;
            let w = 2.0 * std::f64::consts::PI;
            let v = (w * 1000.0 * t).sin()
                + 0.1 * (w * 3000.0 * t).sin()
                + 0.05 * (w * 5000.0 * t).sin();
            v as f32
        })
        .collect();
    let report = analyze_spectrum(&request(samples, uniform_quality(fs))).unwrap();
    let f0 = report.fundamental_hz.unwrap();
    assert!((f0 - 1000.0).abs() < 1.5, "f0 {f0}");

    // THD = sqrt(0.1^2 + 0.05^2) / 1.0 = 11.18% (-19.03 dB).
    let thd_percent = report.thd_percent.unwrap();
    let thd_db = report.thd_db.unwrap();
    assert!(
        (thd_percent - 11.18).abs() < 1.0,
        "thd percent {thd_percent}"
    );
    assert!((thd_db - (-19.03)).abs() < 1.0, "thd db {thd_db}");

    let h3 = report.harmonics.iter().find(|h| h.order == 3).unwrap();
    let h5 = report.harmonics.iter().find(|h| h.order == 5).unwrap();
    assert!((h3.rel_db - (-20.0)).abs() < 1.5, "h3 {}", h3.rel_db);
    assert!((h5.rel_db - (-26.02)).abs() < 1.5, "h5 {}", h5.rel_db);
    assert!((h3.freq_hz - 3000.0).abs() < 4.0, "h3 freq {}", h3.freq_hz);
    assert!((h5.freq_hz - 5000.0).abs() < 4.0, "h5 freq {}", h5.freq_hz);

    // Distortion dominates: SINAD ~= -THD_dB ~= 19 dB.
    let sinad = report.sinad_db.unwrap();
    assert!((15.0..=23.0).contains(&sinad), "sinad {sinad}");
    let enob = report.enob_bits.unwrap();
    assert!((2.0..=3.6).contains(&enob), "enob {enob}");
    assert!(report.snr_db.unwrap() > 40.0, "snr {:?}", report.snr_db);
}

#[test]
fn jittered_nonuniform_stream_suppresses_fake_peaks() {
    let fs = 10_000.0;
    let samples = sine_wave(fs, 2048, 500.0, 1.0);
    let quality = evaluate_quality(None, fs, 250.0, 0, 3, false);
    let codes: Vec<&str> = quality
        .warnings
        .iter()
        .map(|w| w.reason_code.as_str())
        .collect();
    assert!(codes.contains(&"NON_UNIFORM_STREAM"));
    assert!(codes.contains(&"HIGH_JITTER"));

    let report = analyze_spectrum(&request(samples, quality)).unwrap();
    assert!(report.suppressed_due_to_jitter);
    assert!(report.top_peaks.is_empty(), "peaks must be suppressed");
    assert!(report.fundamental_hz.is_none());
    assert!(report.harmonics.is_empty());
    assert!(report.thd_db.is_none());
    assert!(report.snr_db.is_none());
    assert!(report.psd.is_empty());
    assert!(!report.notes.is_empty());
    let report_codes: Vec<&str> = report
        .quality
        .warnings
        .iter()
        .map(|w| w.reason_code.as_str())
        .collect();
    assert!(report_codes.contains(&"HIGH_JITTER"));
    assert!(report_codes.contains(&"NON_UNIFORM_STREAM"));
}

#[test]
fn low_jitter_nonuniform_stream_keeps_peaks_with_warning() {
    let fs = 10_000.0;
    let samples = sine_wave(fs, 2048, 500.0, 1.0);
    let quality = evaluate_quality(Some(fs), fs, 5.0, 0, 3, false);
    let report = analyze_spectrum(&request(samples, quality)).unwrap();
    assert!(!report.suppressed_due_to_jitter);
    let top = report.top_peaks.first().unwrap();
    assert!((top.freq_hz - 500.0).abs() < 2.0, "peak {}", top.freq_hz);
    assert!(report
        .quality
        .warnings
        .iter()
        .any(|w| w.reason_code == "NON_UNIFORM_STREAM"));
    assert!(report.notes.iter().any(|n| n.contains("NON_UNIFORM_STREAM")));
}

#[test]
fn biquad_lowpass_and_highpass_filter_comparison() {
    let fs = 48_000.0;
    let n = 4800;
    let w = 2.0 * std::f64::consts::PI;
    let samples: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f64 / fs;
            (0.8 * (w * 100.0 * t).sin() + 0.8 * (w * 5000.0 * t).sin()) as f32
        })
        .collect();

    let mut req = request(samples.clone(), uniform_quality(fs));
    req.filter = Some(FilterSpec {
        kind: "lowpass".into(),
        cutoff_hz: 500.0,
        q: 0.707,
    });
    let report = analyze_spectrum(&req).unwrap();
    let cmp = report.filtered.expect("filter comparison");
    assert!(
        cmp.attenuation_db < -3.0,
        "lowpass attenuation {}",
        cmp.attenuation_db
    );
    let after_lp = cmp.after_peak_hz.expect("after lowpass peak");
    assert!(
        (after_lp - 100.0).abs() < 10.0,
        "after lowpass peak {after_lp}"
    );

    let hp = FilterSpec {
        kind: "highpass".into(),
        cutoff_hz: 500.0,
        q: 0.707,
    };
    let filtered = apply_filter(&samples, fs, &hp).unwrap();
    let peak = dominant_peak(&filtered, fs).unwrap();
    assert!(
        (peak.freq_hz - 5000.0).abs() < 60.0,
        "highpass peak {}",
        peak.freq_hz
    );
    let before_rms = (samples.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()
        / samples.len() as f64)
        .sqrt();
    let after_rms = (filtered.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()
        / filtered.len() as f64)
        .sqrt();
    assert!(after_rms < before_rms, "highpass should remove 100 Hz energy");
}
