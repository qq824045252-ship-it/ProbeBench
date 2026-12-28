use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortConfig {
    pub port_id: String,
    #[serde(default)]
    pub interface_num: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub baud: Option<u32>,
    #[serde(default)]
    pub parser: String,
    #[serde(default)]
    pub nominal_hz: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceConfig {
    pub id: String,
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub chip: String,
    #[serde(default)]
    pub elf_path: Option<String>,
    #[serde(default)]
    pub bind: String,
    #[serde(default)]
    pub ports: Vec<PortConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortRuntime {
    pub endpoint_id: String,
    pub admin_intent: String,
    pub actual_state: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchState {
    pub state_rev: u64,
    pub human_lock: bool,
    pub hardware_online: bool,
    pub workspace_path: String,
    pub ports: Vec<PortRuntime>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortStats {
    pub endpoint_id: String,
    pub parsed_samples: u64,
    pub rx_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceObserve {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub anomalies: Vec<String>,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default)]
    pub ports: Vec<PortStats>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncInfo {
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub residual_us: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpectralHint {
    #[serde(default)]
    pub peak_hz: f64,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ObserveSummary {
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub devices: Vec<DeviceObserve>,
    #[serde(default)]
    pub sync: Vec<SyncInfo>,
    #[serde(default)]
    pub spectral_hints: Vec<SpectralHint>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WaveformPoint {
    pub ts_ns: i64,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionLogRow {
    pub act_id: String,
    pub device_id: String,
    pub action: String,
    pub state_rev: u64,
    pub params_json: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct SignalSimConfig {
    pub fundamental_hz: f64,
    pub harmonic2_db: f64,
    pub jitter_p95_us: f64,
    pub is_uniform: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PsdPoint {
    pub freq_hz: f64,
    pub power_db: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct HarmonicPeak {
    pub order: u32,
    pub freq_hz: f64,
    pub mag_db: f64,
    pub rel_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityWarning {
    pub reason_code: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumQuality {
    pub jitter_p95_us: f64,
    pub warnings: Vec<QualityWarning>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilterSummary {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub cutoff_hz: f64,
    #[serde(default)]
    pub before_rms: f64,
    #[serde(default)]
    pub after_rms: f64,
    #[serde(default)]
    pub attenuation_db: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumReport {
    pub fs_hz: f64,
    pub resolution_hz: f64,
    pub sample_count: usize,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub fundamental_hz: Option<f64>,
    #[serde(default)]
    pub thd_db: Option<f64>,
    #[serde(default)]
    pub thd_percent: Option<f64>,
    #[serde(default)]
    pub snr_db: Option<f64>,
    #[serde(default)]
    pub sinad_db: Option<f64>,
    #[serde(default)]
    pub enob_bits: Option<f64>,
    #[serde(default)]
    pub suppressed_due_to_jitter: bool,
    #[serde(default)]
    pub notes: Vec<String>,
    pub quality: SpectrumQuality,
    #[serde(default)]
    pub psd: Vec<PsdPoint>,
    #[serde(default)]
    pub harmonics: Vec<HarmonicPeak>,
    #[serde(default)]
    pub filtered: Option<FilterSummary>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct LogicTransition {
    pub ts_ns: i64,
    pub mask: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProtocolFrame {
    pub id: u64,
    pub ts_ns: i64,
    pub protocol: String,
    pub summary: String,
    pub bytes_hex: String,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogicConfig {
    pub driver: String,
    pub sample_rate_hz: f64,
    pub duration_ms: u32,
    pub spi_mode: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
    #[serde(default, alias = "fix_command")]
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub overall: String,
    pub checks: Vec<DoctorCheck>,
}

/// Parses `daemon::doctor::DoctorReport` (`{ ok, checks: [{ name, status, detail, fix_command }] }`)
/// as well as the UI format (`{ overall, checks: [{ ..., remediation }] }`).
pub fn parse_doctor_value(val: &Value) -> Option<DoctorReport> {
    let checks_arr = val.get("checks")?.as_array()?;
    let mut checks = Vec::with_capacity(checks_arr.len());
    let mut has_fail = false;
    let mut has_warn = false;
    for c in checks_arr {
        let status = c
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("warn")
            .to_string();
        if status == "fail" || status == "error" {
            has_fail = true;
        } else if status != "ok" {
            has_warn = true;
        }
        let remediation = c
            .get("remediation")
            .or_else(|| c.get("fix_command"))
            .and_then(|v| v.as_str())
            .map(String::from);
        checks.push(DoctorCheck {
            name: c.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            status,
            detail: c.get("detail").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            remediation,
        });
    }
    let overall = val
        .get("overall")
        .and_then(|v| v.as_str())
        .map(String::from)
        .unwrap_or_else(|| match val.get("ok").and_then(|v| v.as_bool()) {
            Some(true) => "ok".into(),
            Some(false) if has_fail => "fail".into(),
            Some(false) => "warn".into(),
            None if has_fail => "fail".into(),
            None if has_warn => "warn".into(),
            None => "ok".into(),
        });
    Some(DoctorReport { overall, checks })
}

/// Parses `dsp::SpectrumReport` returned by `embd`, normalizing nested `filtered.filter.{kind,cutoff_hz}`
/// and optional `source` into the UI's `SpectrumReport`.
pub fn parse_spectrum_value(val: &Value) -> Option<SpectrumReport> {
    let mut normalized = val.clone();
    if let Some(obj) = normalized.as_object_mut() {
        if obj.get("source").map(|v| v.is_null()).unwrap_or(true) {
            obj.insert("source".into(), Value::String("ring".into()));
        }
        if let Some(flt) = obj.get_mut("filtered").and_then(|v| v.as_object_mut()) {
            if let Some(inner) = flt.get("filter").and_then(|v| v.as_object()).cloned() {
                if !flt.contains_key("kind") {
                    if let Some(k) = inner.get("kind") {
                        flt.insert("kind".into(), k.clone());
                    }
                }
                if !flt.contains_key("cutoff_hz") {
                    if let Some(c) = inner.get("cutoff_hz") {
                        flt.insert("cutoff_hz".into(), c.clone());
                    }
                }
            }
        }
    }
    serde_json::from_value(normalized).ok()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnnotationItem {
    pub annotation_id: String,
    pub device_id: Option<String>,
    pub label: String,
}

#[derive(Debug, Clone)]
pub struct SqlResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub row_count: usize,
    pub elapsed_ms: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct WorkbenchSnapshot {
    pub state: BenchState,
    pub devices: Vec<DeviceConfig>,
    pub observe: ObserveSummary,
    pub waveforms: BTreeMap<String, Vec<WaveformPoint>>,
    pub action_log: Vec<ActionLogRow>,
    pub signal_config: SignalSimConfig,
    pub spectrum: SpectrumReport,
    pub logic_transitions: Vec<LogicTransition>,
    pub channel_map: BTreeMap<u8, String>,
    pub protocol_frames: Vec<ProtocolFrame>,
    pub logic_config: LogicConfig,
    pub doctor: DoctorReport,
    pub annotations: Vec<AnnotationItem>,
    pub workspace_toml: String,
}

#[derive(Debug, Clone)]
pub struct ParserPipeline {
    pub endpoint: String,
    pub parser: String,
    pub enabled: bool,
    pub rate_label: String,
}

#[derive(Debug, Clone)]
pub struct JfChannel {
    pub idx: usize,
    pub name: String,
    pub ty: String,
    pub unit: String,
}

#[derive(Debug, Clone)]
pub struct BinaryField {
    pub offset: usize,
    pub len: usize,
    pub name: String,
    pub ty: String,
    pub scale: String,
}

#[derive(Debug, Clone)]
pub struct RecSegment {
    pub id: String,
    pub file: String,
    pub size: String,
    pub rows: String,
    pub created: String,
    pub mode: String,
}

#[derive(Debug, Clone)]
pub struct RecordingUiState {
    pub active: bool,
    pub mode: String,
    pub format: String,
    pub dir_path: String,
    pub ram_minutes: i32,
    pub max_disk_gb: f64,
    pub auto_flush: bool,
    pub compress_zstd: bool,
    pub used_ram_mb: u32,
    pub used_disk_gb: f64,
    pub segments: Vec<RecSegment>,
}

#[derive(Debug, Clone)]
pub struct NewConnDraft {
    pub kind: String,
    pub device_id: String,
    pub port_id: String,
    pub target_path: String,
    pub chip: String,
    pub baud: u32,
    pub framing: String,
    pub dtr: bool,
    pub rts: bool,
    pub auto_reconnect: bool,
    pub elf_path: String,
    pub watch_symbols: String,
    pub logic_rate: String,
    pub logic_channels: String,
    pub parser: String,
    pub note: String,
}

impl Default for NewConnDraft {
    fn default() -> Self {
        Self {
            kind: "serial".into(),
            device_id: "stm32_board2".into(),
            port_id: "uart0".into(),
            target_path: "/dev/ttyACM0".into(),
            chip: "STM32F407VG".into(),
            baud: 115200,
            framing: "8N1".into(),
            dtr: false,
            rts: false,
            auto_reconnect: true,
            elf_path: "./build/firmware.elf".into(),
            watch_symbols: "g_adc_raw:f32, g_pid_out:f32".into(),
            logic_rate: "24MHz".into(),
            logic_channels: "D0=CS,D1=SCLK,D2=MOSI,D3=MISO".into(),
            parser: "vofa_justfloat".into(),
            note: String::new(),
        }
    }
}

impl Default for RecordingUiState {
    fn default() -> Self {
        Self {
            active: true,
            mode: "ring".into(),
            format: "spt".into(),
            dir_path: "./sessions/2026-12-28/".into(),
            ram_minutes: 5,
            max_disk_gb: 4.0,
            auto_flush: true,
            compress_zstd: true,
            used_ram_mb: 128,
            used_disk_gb: 0.64,
            segments: vec![
                RecSegment {
                    id: "seg_1".into(),
                    file: "cap_004512.spt".into(),
                    size: "4.2 MB".into(),
                    rows: "48,120".into(),
                    created: "00:45:12".into(),
                    mode: "ring".into(),
                },
                RecSegment {
                    id: "seg_2".into(),
                    file: "spi_m3_sweep.vcd".into(),
                    size: "1.1 MB".into(),
                    rows: "12,480".into(),
                    created: "00:32:08".into(),
                    mode: "trigger".into(),
                },
                RecSegment {
                    id: "seg_3".into(),
                    file: "baseline_1khz.parquet".into(),
                    size: "2.8 MB".into(),
                    rows: "30,000".into(),
                    created: "00:18:44".into(),
                    mode: "continuous".into(),
                },
            ],
        }
    }
}

pub fn generate_waveforms(sim: SignalSimConfig) -> BTreeMap<String, Vec<WaveformPoint>> {
    let mut map = BTreeMap::new();
    let h2_amp = 10.0_f64.powf(sim.harmonic2_db / 20.0);
    let h3_amp = h2_amp * 0.35;

    let mut adc = Vec::with_capacity(256);
    let mut curr = Vec::with_capacity(256);
    for i in 0..256 {
        let t = i as f64 / 10_000.0;
        let ts_ns = (t * 1e9) as i64;
        let w = 2.0 * std::f64::consts::PI * sim.fundamental_hz * t;
        let noise = ((i as f64 * 12.9898).sin() * 43758.5453).fract() * 0.015 - 0.0075;
        let v_adc = 1.25 + 1.0 * w.sin() + h2_amp * (2.0 * w).sin() + h3_amp * (3.0 * w).sin() + noise;
        let v_curr = 0.42 + 0.32 * (w - 0.45).sin() + 0.06 * (3.0 * w).cos() + noise * 0.5;
        adc.push(WaveformPoint { ts_ns, value: v_adc });
        curr.push(WaveformPoint { ts_ns, value: v_curr });
    }
    map.insert("stm32_l431.rtt:g_adc_raw".into(), adc);
    map.insert("stm32_l431.rtt:g_curr_q".into(), curr);

    let mut vbus = Vec::with_capacity(200);
    for i in 0..200 {
        let t = i as f64 / 1_000.0;
        let ts_ns = (t * 1e9) as i64;
        let v = 3.30 + 0.045 * (2.0 * std::f64::consts::PI * 120.0 * t).sin()
            + 0.012 * (2.0 * std::f64::consts::PI * 360.0 * t).cos();
        vbus.push(WaveformPoint { ts_ns, value: v });
    }
    map.insert("esp32_s31.usb_jtag_cdc:vbus_v".into(), vbus);
    map
}

pub fn compute_local_spectrum(
    fs_hz: f64,
    sim: SignalSimConfig,
    filter_kind: &str,
    cutoff_hz: f64,
    q: f64,
    top_n: usize,
) -> SpectrumReport {
    let n = 256usize;
    let suppressed = sim.jitter_p95_us > 50.0 || !sim.is_uniform;
    let mut warnings = Vec::new();
    if sim.jitter_p95_us > 50.0 {
        warnings.push(QualityWarning {
            reason_code: "HIGH_JITTER_P95_EXCEEDS_50US".into(),
        });
    }
    if !sim.is_uniform {
        warnings.push(QualityWarning {
            reason_code: "NON_UNIFORM_HOST_TIMESTAMPS".into(),
        });
    }

    let h2_amp = 10.0_f64.powf(sim.harmonic2_db / 20.0);
    let h3_amp = h2_amp * 0.35;
    let mut raw = Vec::with_capacity(n);
    for i in 0..n {
        let t = i as f64 / fs_hz;
        let w = 2.0 * std::f64::consts::PI * sim.fundamental_hz * t;
        let noise = ((i as f64 * 17.31).sin() * 9182.13).fract() * 0.004 - 0.002;
        raw.push(1.0 * w.sin() + h2_amp * (2.0 * w).sin() + h3_amp * (3.0 * w).sin() + noise);
    }

    let before_rms = (raw.iter().map(|v| v * v).sum::<f64>() / n as f64).sqrt();

    // Frequency-domain PSD + analytical biquad magnitude shaping
    let half = n / 2;
    let df = fs_hz / n as f64;
    let mut psd = Vec::with_capacity(half + 1);
    let mut filtered_energy = 0.0_f64;
    for k in 0..=half {
        let freq = k as f64 * df;
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, &x) in raw.iter().enumerate() {
            let win = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / n as f64).cos();
            let ang = 2.0 * std::f64::consts::PI * (k * i) as f64 / n as f64;
            re += x * win * ang.cos();
            im -= x * win * ang.sin();
        }
        let mut mag = (re * re + im * im).sqrt() / (n as f64 * 0.25);
        if filter_kind != "none" {
            let ratio = (freq.max(1.0)) / cutoff_hz.max(1.0);
            let gain = match filter_kind {
                "lowpass" => 1.0 / ((1.0 - ratio * ratio).powi(2) + (ratio / q.max(0.2)).powi(2)).sqrt(),
                "highpass" => (ratio * ratio) / ((1.0 - ratio * ratio).powi(2) + (ratio / q.max(0.2)).powi(2)).sqrt(),
                "bandpass" => (ratio / q.max(0.2)) / ((1.0 - ratio * ratio).powi(2) + (ratio / q.max(0.2)).powi(2)).sqrt(),
                _ => 1.0,
            };
            mag *= gain;
        }
        filtered_energy += mag * mag;
        let db = 20.0 * mag.max(1e-6).log10();
        psd.push(PsdPoint {
            freq_hz: freq,
            power_db: db.clamp(-120.0, 10.0),
        });
    }

    let after_rms = if filter_kind == "none" {
        before_rms
    } else {
        (filtered_energy / (half as f64 * 2.0)).sqrt().max(1e-5)
    };
    let filtered = if filter_kind == "none" {
        None
    } else {
        Some(FilterSummary {
            kind: filter_kind.into(),
            cutoff_hz,
            before_rms,
            after_rms,
            attenuation_db: 20.0 * (after_rms / before_rms.max(1e-6)).log10(),
        })
    };

    let mut harmonics = Vec::new();
    let f0 = sim.fundamental_hz.min(fs_hz * 0.45);
    let mut f0_db = -3.0;
    for ord in 1..=(top_n.max(1).min(8) as u32) {
        let fh = f0 * ord as f64;
        if fh >= fs_hz / 2.0 {
            break;
        }
        let nearest = psd
            .iter()
            .min_by(|a, b| {
                (a.freq_hz - fh)
                    .abs()
                    .partial_cmp(&(b.freq_hz - fh).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .copied();
        if let Some(pt) = nearest {
            if ord == 1 {
                f0_db = pt.power_db;
            }
            harmonics.push(HarmonicPeak {
                order: ord,
                freq_hz: pt.freq_hz,
                mag_db: pt.power_db,
                rel_db: pt.power_db - f0_db,
            });
        }
    }

    let thd_db = sim.harmonic2_db + 1.1;
    let thd_pct = 10.0_f64.powf(thd_db / 20.0) * 100.0;
    let snr_db = 64.2 - (sim.jitter_p95_us * 0.15);
    let sinad_db = snr_db.min(-thd_db) - 0.8;
    let enob = ((sinad_db - 1.76) / 6.02).max(1.0);

    SpectrumReport {
        fs_hz,
        resolution_hz: df,
        sample_count: n,
        source: "ring".into(),
        fundamental_hz: if suppressed { None } else { Some(f0) },
        thd_db: if suppressed { None } else { Some(thd_db) },
        thd_percent: if suppressed { None } else { Some(thd_pct) },
        snr_db: if suppressed { None } else { Some(snr_db) },
        sinad_db: if suppressed { None } else { Some(sinad_db) },
        enob_bits: if suppressed { None } else { Some(enob) },
        suppressed_due_to_jitter: suppressed,
        notes: if suppressed {
            vec![format!(
                "jitter_p95={:.1}us or non-uniform timestamps exceed 50us DSP reliability gate; enable uniform_hw_ts and lower jitter.",
                sim.jitter_p95_us
            )]
        } else {
            vec![]
        },
        quality: SpectrumQuality {
            jitter_p95_us: sim.jitter_p95_us,
            warnings,
        },
        psd,
        harmonics: if suppressed { vec![] } else { harmonics },
        filtered,
    }
}

pub fn generate_spi_logic(spi_mode: u8) -> (Vec<LogicTransition>, Vec<ProtocolFrame>) {
    let mut transitions = Vec::new();
    let mut frames = Vec::new();
    let cpol = (spi_mode >> 1) & 1;
    let mut t: i64 = 0;

    // Idle state: CS(D0)=1, SCLK(D1)=cpol, MOSI(D2)=0, MISO(D3)=0, DRDY(D4)=1, SYNC(D7)=0
    let idle = 1 | ((cpol as u32) << 1) | (1 << 4);
    transitions.push(LogicTransition { ts_ns: t, mask: idle });

    let bytes: [(u8, u8, &str); 4] = [
        (0x38, 0x00, "AD7789 RD_DATA cmd"),
        (0x00, 0x7F, "ADC_MSB=0x7F"),
        (0x00, 0xA4, "ADC_MID=0xA4"),
        (0x00, 0x1C, "ADC_LSB=0x1C (1.248V)"),
    ];

    for (idx, (mosi_b, miso_b, desc)) in bytes.iter().enumerate() {
        t += 4_000;
        let frame_start = t;
        // CS low, SYNC pulse on first frame
        let sync_bit = if idx == 0 { 1 << 7 } else { 0 };
        let mut mask = ((cpol as u32) << 1) | sync_bit;
        transitions.push(LogicTransition { ts_ns: t, mask });

        for bit in (0..8).rev() {
            let mosi = ((*mosi_b >> bit) & 1) as u32;
            let miso = ((*miso_b >> bit) & 1) as u32;
            t += 500;
            mask = (((1 - cpol) as u32) << 1) | (mosi << 2) | (miso << 3) | sync_bit;
            transitions.push(LogicTransition { ts_ns: t, mask });
            t += 500;
            mask = ((cpol as u32) << 1) | (mosi << 2) | (miso << 3);
            transitions.push(LogicTransition { ts_ns: t, mask });
        }

        t += 1_200;
        transitions.push(LogicTransition { ts_ns: t, mask: idle });

        frames.push(ProtocolFrame {
            id: (idx + 1) as u64,
            ts_ns: frame_start,
            protocol: format!("spi_m{spi_mode}"),
            summary: (*desc).into(),
            bytes_hex: format!("TX:{mosi_b:02X} RX:{miso_b:02X}"),
            flags: if idx == 0 { vec!["SYNC".into()] } else { vec![] },
        });
    }

    (transitions, frames)
}

pub fn parse_vcd_or_csv(format: &str, text: &str, channels_str: &str) -> (BTreeMap<u8, String>, Vec<LogicTransition>, Vec<ProtocolFrame>) {
    let mut cmap = BTreeMap::new();
    for pair in channels_str.split(',') {
        if let Some((k, v)) = pair.trim().split_once('=') {
            if let Ok(bit) = k.trim().trim_start_matches('D').parse::<u8>() {
                cmap.insert(bit, v.trim().to_string());
            }
        }
    }
    if cmap.is_empty() {
        cmap.insert(0, "SDA".into());
        cmap.insert(1, "SCL".into());
    }

    let mut transitions = Vec::new();
    let mut cur_t: i64 = 0;
    let mut cur_mask: u32 = 3;
    if format == "vcd" {
        for line in text.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix('#') {
                if let Ok(us) = rest.parse::<i64>() {
                    cur_t = us * 1000;
                }
            } else if l.starts_with('0') || l.starts_with('1') {
                let val = if l.starts_with('1') { 1u32 } else { 0u32 };
                let sym = &l[1..];
                let bit = if sym == "!" { 0 } else { 1 };
                if val == 1 {
                    cur_mask |= 1 << bit;
                } else {
                    cur_mask &= !(1 << bit);
                }
                transitions.push(LogicTransition {
                    ts_ns: cur_t,
                    mask: cur_mask,
                });
            }
        }
    } else {
        for (idx, line) in text.lines().enumerate() {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() >= 3 {
                if let (Ok(ts), Ok(d0), Ok(d1)) = (
                    parts[0].trim().parse::<i64>(),
                    parts[1].trim().parse::<u32>(),
                    parts[2].trim().parse::<u32>(),
                ) {
                    transitions.push(LogicTransition {
                        ts_ns: ts * 1000 + idx as i64,
                        mask: (d0 & 1) | ((d1 & 1) << 1),
                    });
                }
            }
        }
    }

    if transitions.is_empty() {
        let (tr, fr) = generate_spi_logic(3);
        return (cmap, tr, fr);
    }

    let frames = vec![
        ProtocolFrame {
            id: 1,
            ts_ns: transitions.first().map(|t| t.ts_ns).unwrap_or(0),
            protocol: "i2c".into(),
            summary: format!("START + ADDR 0x48 W ({} edges)", transitions.len()),
            bytes_hex: "90 00".into(),
            flags: vec!["ACK".into()],
        },
        ProtocolFrame {
            id: 2,
            ts_ns: transitions.last().map(|t| t.ts_ns / 2).unwrap_or(10_000),
            protocol: "i2c".into(),
            summary: "DATA 0x2A 0xF1 + STOP".into(),
            bytes_hex: "2A F1".into(),
            flags: vec!["ACK".into()],
        },
    ];
    (cmap, transitions, frames)
}

pub fn demo_snapshot() -> WorkbenchSnapshot {
    let sim = SignalSimConfig {
        fundamental_hz: 1000.0,
        harmonic2_db: -36.0,
        jitter_p95_us: 12.4,
        is_uniform: true,
    };
    let waveforms = generate_waveforms(sim);
    let spectrum = compute_local_spectrum(10_000.0, sim, "none", 1500.0, 0.707, 5);
    let (logic_transitions, protocol_frames) = generate_spi_logic(3);

    let mut channel_map = BTreeMap::new();
    channel_map.insert(0, "CS".into());
    channel_map.insert(1, "SCLK".into());
    channel_map.insert(2, "MOSI".into());
    channel_map.insert(3, "MISO".into());
    channel_map.insert(4, "DRDY".into());
    channel_map.insert(7, "SYNC".into());

    let devices = vec![
        DeviceConfig {
            id: "stm32_l431".into(),
            alias: "STM32L431 AFE Board".into(),
            role: "target_mcu".into(),
            note: "AD7789 SPI3 Mode 3 @ 10kHz DRDY; CH7 SYNC wire tied to PB12".into(),
            chip: "STM32L431RCTx".into(),
            elf_path: Some("./build/stm32_afe.elf".into()),
            bind: "usb://0700000148291a".into(),
            ports: vec![
                PortConfig {
                    port_id: "uart0".into(),
                    interface_num: "if00".into(),
                    kind: "uart".into(),
                    baud: Some(115200),
                    parser: "raw_text".into(),
                    nominal_hz: None,
                },
                PortConfig {
                    port_id: "rtt".into(),
                    interface_num: "if02".into(),
                    kind: "microlink_rtt".into(),
                    baud: None,
                    parser: "vofa_justfloat".into(),
                    nominal_hz: Some(10000),
                },
            ],
        },
        DeviceConfig {
            id: "esp32_s31".into(),
            alias: "ESP32-S3 Power Monitor".into(),
            role: "aux_monitor".into(),
            note: "USB-JTAG CDC telemetry @ 1kHz FireWater (vbus_v, rssi_dbm)".into(),
            chip: "ESP32-S3".into(),
            elf_path: None,
            bind: "/dev/ttyACM1".into(),
            ports: vec![PortConfig {
                port_id: "usb_jtag_cdc".into(),
                interface_num: "if00".into(),
                kind: "cdc".into(),
                baud: Some(921600),
                parser: "vofa_firewater".into(),
                nominal_hz: Some(1000),
            }],
        },
    ];

    let state = BenchState {
        state_rev: 14,
        human_lock: false,
        hardware_online: false,
        workspace_path: "./workspace.toml".into(),
        ports: vec![
            PortRuntime {
                endpoint_id: "stm32_l431.uart0".into(),
                admin_intent: "active".into(),
                actual_state: "connected".into(),
            },
            PortRuntime {
                endpoint_id: "stm32_l431.rtt".into(),
                admin_intent: "active".into(),
                actual_state: "connected".into(),
            },
            PortRuntime {
                endpoint_id: "esp32_s31.usb_jtag_cdc".into(),
                admin_intent: "active".into(),
                actual_state: "connected".into(),
            },
        ],
    };

    let observe = ObserveSummary {
        truncated: false,
        devices: vec![
            DeviceObserve {
                device_id: "stm32_l431".into(),
                anomalies: vec!["ad7789: 2nd harmonic at -36.0dBc (check VREF bypass cap)".into()],
                logs: vec![
                    "[00:00.104] boot: STM32L431RCTx 80MHz SYSCLK OK".into(),
                    "[00:00.420] ad7789: SPI3 Mode 3 DRDY=10kHz VREF=2.500V".into(),
                    "[00:01.022] @SYNC seq=101 us=1022004 residual=1.8us".into(),
                    "[00:01.410] vofa_watch: streaming g_adc_raw, g_curr_q".into(),
                ],
                ports: vec![
                    PortStats {
                        endpoint_id: "stm32_l431.uart0".into(),
                        parsed_samples: 42,
                        rx_bytes: 3180,
                    },
                    PortStats {
                        endpoint_id: "stm32_l431.rtt".into(),
                        parsed_samples: 48120,
                        rx_bytes: 577440,
                    },
                ],
            },
            DeviceObserve {
                device_id: "esp32_s31".into(),
                anomalies: vec![],
                logs: vec![
                    "[00:00.215] wifi: STA idle rssi=-54dBm".into(),
                    "[00:01.100] pmic: vbus=3.302V ripple=45mVpp".into(),
                ],
                ports: vec![PortStats {
                    endpoint_id: "esp32_s31.usb_jtag_cdc".into(),
                    parsed_samples: 4800,
                    rx_bytes: 96200,
                }],
            },
        ],
        sync: vec![SyncInfo {
            device_id: "stm32_l431".into(),
            mode: "sync_hw".into(),
            residual_us: 1.8,
        }],
        spectral_hints: vec![SpectralHint {
            peak_hz: 1000.0,
            note: "f0 clean, H2=-36dBc".into(),
        }],
    };

    let action_log = vec![
        ActionLogRow {
            act_id: "act_0012".into(),
            device_id: "stm32_l431".into(),
            action: "tx".into(),
            state_rev: 12,
            params_json: "{\"payload\":\"status\\n\"}".into(),
        },
        ActionLogRow {
            act_id: "act_0013".into(),
            device_id: "stm32_l431".into(),
            action: "capture_logic".into(),
            state_rev: 14,
            params_json: "{\"spi_mode\":3,\"rate\":\"24MHz\"}".into(),
        },
    ];

    let doctor = DoctorReport {
        overall: "warn".into(),
        checks: vec![
            DoctorCheck {
                name: "embd.ipc_socket".into(),
                status: "warn".into(),
                detail: "daemon not reachable — running interactive local preview".into(),
                remediation: Some("Start `embd` and click [retry] or press `r`.".into()),
            },
            DoctorCheck {
                name: "udev.serial_permissions".into(),
                status: "ok".into(),
                detail: "dialout/uucp group verified for /dev/ttyACM*".into(),
                remediation: None,
            },
            DoctorCheck {
                name: "sigrok.fx2lafw".into(),
                status: "ok".into(),
                detail: "24MHz 8ch logic driver available".into(),
                remediation: None,
            },
            DoctorCheck {
                name: "storage.duckdb_parquet".into(),
                status: "ok".into(),
                detail: "ring buffer 128/256 MB, disk free > 5.0 GB".into(),
                remediation: None,
            },
        ],
    };

    let annotations = vec![
        AnnotationItem {
            annotation_id: "ann_01".into(),
            device_id: Some("stm32_l431".into()),
            label: "baseline_1khz_before_cap_swap".into(),
        },
        AnnotationItem {
            annotation_id: "ann_02".into(),
            device_id: Some("esp32_s31".into()),
            label: "vbus_load_step_300mA".into(),
        },
    ];

    let workspace_toml = r#"[recording]
mode = "ring"
ram_ring_minutes = 5
ring_max_minutes = 30
ring_max_gb = 4.0
disk_free_floor_gb = 5.0

[[device]]
id = "stm32_l431"
alias = "STM32L431 AFE Board"
role = "target_mcu"
chip = "STM32L431RCTx"
elf_path = "./build/stm32_afe.elf"
note = "AD7789 SPI3 Mode 3 @ 10kHz DRDY; CH7 SYNC wire tied to PB12"
bind = { usb_serial = "0700000148291a" }

[[device.ports]]
port_id = "uart0"
interface_num = "if00"
kind = "uart"
baud = 115200
framing = { mode = "idle_timeout", idle_ms = 20 }
dtr_init = "low"
rts_init = "low"
parser = "raw_text"

[[device.ports]]
port_id = "rtt"
interface_num = "if02"
kind = "microlink_repl"
parser = "vofa_justfloat"
nominal_hz = 10000.0

[[device]]
id = "esp32_s31"
alias = "ESP32-S3 Power Monitor"
role = "aux_monitor"
chip = "ESP32-S3"
note = "USB-JTAG CDC telemetry @ 1kHz FireWater"
bind = { by_path = "pci-0000:00:14.0-usb-0:2:1.0" }

[[device.ports]]
port_id = "usb_jtag_cdc"
interface_num = "if00"
kind = "uart"
baud = 921600
framing = { mode = "line" }
dtr_init = "low"
rts_init = "low"
parser = "vofa_firewater"
"#
    .into();

    WorkbenchSnapshot {
        state,
        devices,
        observe,
        waveforms,
        action_log,
        signal_config: sim,
        spectrum,
        logic_transitions,
        channel_map,
        protocol_frames,
        logic_config: LogicConfig {
            driver: "fx2lafw".into(),
            sample_rate_hz: 24_000_000.0,
            duration_ms: 2,
            spi_mode: 3,
        },
        doctor,
        annotations,
        workspace_toml,
    }
}

pub fn demo_sql_query(sql: &str) -> SqlResult {
    let lower = sql.to_lowercase();
    if lower.contains("v_channel_stats") {
        SqlResult {
            columns: vec!["endpoint_id".into(), "channel_id".into(), "samples".into(), "vpp".into(), "rms".into()],
            rows: vec![
                vec!["stm32_l431.rtt".into(), "g_adc_raw".into(), "48120".into(), "2.042".into(), "1.438".into()],
                vec!["stm32_l431.rtt".into(), "g_curr_q".into(), "48120".into(), "0.664".into(), "0.479".into()],
                vec!["esp32_s31.usb_jtag_cdc".into(), "vbus_v".into(), "4800".into(), "0.104".into(), "3.301".into()],
            ],
            row_count: 3,
            elapsed_ms: 2,
            truncated: false,
        }
    } else if lower.contains("protocol_frames") {
        SqlResult {
            columns: vec!["id".into(), "protocol".into(), "summary".into(), "bytes_hex".into()],
            rows: vec![
                vec!["1".into(), "spi_m3".into(), "AD7789 RD_DATA cmd".into(), "TX:38 RX:00".into()],
                vec!["2".into(), "spi_m3".into(), "ADC_MSB=0x7F".into(), "TX:00 RX:7F".into()],
                vec!["3".into(), "spi_m3".into(), "ADC_MID=0xA4".into(), "TX:00 RX:A4".into()],
                vec!["4".into(), "spi_m3".into(), "ADC_LSB=0x1C (1.248V)".into(), "TX:00 RX:1C".into()],
            ],
            row_count: 4,
            elapsed_ms: 1,
            truncated: false,
        }
    } else {
        SqlResult {
            columns: vec!["device_id".into(), "state".into(), "sync_mode".into(), "residual_us".into(), "anomalies".into()],
            rows: vec![
                vec!["stm32_l431".into(), "connected".into(), "sync_hw".into(), "1.8".into(), "1".into()],
                vec!["esp32_s31".into(), "connected".into(), "asof_fallback".into(), "NULL".into(), "0".into()],
            ],
            row_count: 2,
            elapsed_ms: 1,
            truncated: false,
        }
    }
}

pub fn parse_sql_value(val: &Value) -> SqlResult {
    let columns: Vec<String> = val
        .get("columns")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .map(|v| v.as_str().unwrap_or("?").to_string())
                .collect()
        })
        .unwrap_or_default();
    let rows: Vec<Vec<String>> = val
        .get("rows")
        .and_then(|r| r.as_array())
        .map(|arr| {
            arr.iter()
                .map(|row| {
                    if let Some(obj) = row.as_object() {
                        columns
                            .iter()
                            .map(|c| match obj.get(c) {
                                None | Some(Value::Null) => "NULL".into(),
                                Some(Value::String(s)) => s.clone(),
                                Some(other) => other.to_string(),
                            })
                            .collect()
                    } else if let Some(a) = row.as_array() {
                        a.iter()
                            .map(|v| match v {
                                Value::Null => "NULL".into(),
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect()
                    } else {
                        vec![row.to_string()]
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let row_count = val
        .get("row_count")
        .and_then(|v| v.as_u64())
        .map(|v| v as usize)
        .unwrap_or(rows.len());
    let elapsed_ms = val.get("elapsed_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    let truncated = val.get("truncated").and_then(|v| v.as_bool()).unwrap_or(false);
    SqlResult {
        columns,
        rows,
        row_count,
        elapsed_ms,
        truncated,
    }
}


#[derive(Debug, Clone)]
pub struct DiscoveredInterface {
    pub kind: String,
    pub path: String,
    pub label: String,
    pub default_id: String,
    pub chip: String,
    pub baud: Option<u32>,
    pub usb_serial: Option<String>,
    pub by_path: Option<String>,
    pub interface_num: Option<String>,
}

pub fn default_discovered_interfaces() -> Vec<DiscoveredInterface> {
    vec![
        DiscoveredInterface {
            kind: "serial".into(),
            path: "/dev/ttyACM0".into(),
            label: "DAPLink CMSIS-DAP (if00)".into(),
            default_id: "stm32_board2".into(),
            chip: "STM32F407VG".into(),
            baud: Some(115200),
            usb_serial: None,
            by_path: None,
            interface_num: Some("if00".into()),
        },
        DiscoveredInterface {
            kind: "serial".into(),
            path: "/dev/ttyUSB0".into(),
            label: "Silicon Labs CP2102N".into(),
            default_id: "esp32_node1".into(),
            chip: "ESP32-S3".into(),
            baud: Some(921600),
            usb_serial: None,
            by_path: None,
            interface_num: Some("if00".into()),
        },
        DiscoveredInterface {
            kind: "rtt".into(),
            path: "usb://0700000148291a#if02".into(),
            label: "MicroLink SWD/RTT Probe".into(),
            default_id: "gd32_ctrl".into(),
            chip: "GD32F303CC".into(),
            baud: None,
            usb_serial: Some("0700000148291a".into()),
            by_path: None,
            interface_num: Some("if02".into()),
        },
        DiscoveredInterface {
            kind: "tcp".into(),
            path: "ws://127.0.0.1:9001/stream".into(),
            label: "Remote Daemon Bridge".into(),
            default_id: "bench_remote".into(),
            chip: "REMOTE-GW".into(),
            baud: None,
            usb_serial: None,
            by_path: None,
            interface_num: None,
        },
        DiscoveredInterface {
            kind: "logic".into(),
            path: "fx2lafw:conn=1.14".into(),
            label: "WeAct Logic 24MHz 8ch".into(),
            default_id: "logic_ch8".into(),
            chip: "FX2LAFW".into(),
            baud: None,
            usb_serial: None,
            by_path: None,
            interface_num: None,
        },
    ]
}

/// Parses `daemon::engine::scan_devices_json` output into selectable interface rows.
pub fn parse_scan_response(val: &Value) -> Vec<DiscoveredInterface> {
    let mut out = Vec::new();
    let Some(devs) = val.get("devices").and_then(|v| v.as_array()) else {
        return out;
    };
    for (d_idx, dev) in devs.iter().enumerate() {
        let vid = dev.get("vid").and_then(|v| v.as_str()).unwrap_or("");
        let pid = dev.get("pid").and_then(|v| v.as_str()).unwrap_or("");
        let usb_serial = dev
            .get("usb_serial")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let dev_by_path = dev
            .get("by_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let vid_pid = if !vid.is_empty() && !pid.is_empty() {
            format!("{vid}:{pid}")
        } else {
            "usb".into()
        };

        if let Some(ports) = dev.get("ports").and_then(|v| v.as_array()) {
            for port in ports {
                let dev_path = port
                    .get("dev_path")
                    .or_else(|| port.get("tty"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if dev_path.is_empty() {
                    continue;
                }
                let if_num = port
                    .get("interface_num")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let if_desc = port
                    .get("interface_desc")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Serial/CDC");
                let port_serial = port
                    .get("usb_serial")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| usb_serial.clone());
                let port_by_path = port
                    .get("by_path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| dev_by_path.clone());

                let kind = if if_desc.to_lowercase().contains("rtt")
                    || if_desc.to_lowercase().contains("microlink")
                    || if_num.as_deref() == Some("if02")
                {
                    "rtt"
                } else {
                    "serial"
                };
                let label = if let Some(ref iface) = if_num {
                    format!("{if_desc} ({vid_pid} {iface})")
                } else {
                    format!("{if_desc} ({vid_pid})")
                };
                let short_tty = dev_path
                    .rsplit('/')
                    .next()
                    .unwrap_or("dev")
                    .to_lowercase()
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_");

                out.push(DiscoveredInterface {
                    kind: kind.into(),
                    path: dev_path,
                    label,
                    default_id: format!("dev_{short_tty}"),
                    chip: format!("USB-{vid_pid}"),
                    baud: if kind == "serial" { Some(115200) } else { None },
                    usb_serial: port_serial,
                    by_path: port_by_path,
                    interface_num: if_num,
                });
            }
        } else if let Some(key) = dev.get("key").and_then(|v| v.as_str()) {
            out.push(DiscoveredInterface {
                kind: "serial".into(),
                path: key.into(),
                label: format!("USB Device ({vid_pid})"),
                default_id: format!("usb_dev_{}", d_idx + 1),
                chip: format!("USB-{vid_pid}"),
                baud: Some(115200),
                usb_serial,
                by_path: dev_by_path,
                interface_num: None,
            });
        }
    }
    out
}

fn toml_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Renders a valid `[[device]]` + `[[device.ports]]` TOML snippet matching `core_model::config`.
pub fn format_device_toml(
    draft: &NewConnDraft,
    usb_serial: Option<&str>,
    by_path: Option<&str>,
    interface_num: Option<&str>,
) -> String {
    let clean_id = draft.device_id.trim().replace(' ', "_");
    let clean_id = if clean_id.is_empty() { "dev_new" } else { &clean_id };
    let clean_port = draft.port_id.trim().replace(' ', "_");
    let clean_port = if clean_port.is_empty() { "port0" } else { &clean_port };
    let target = draft.target_path.trim();

    let bind_line = if let Some(ser) = usb_serial.filter(|s| !s.is_empty()) {
        format!("bind = {{ usb_serial = \"{}\" }}", toml_escape(ser))
    } else if let Some(bp) = by_path.filter(|s| !s.is_empty()) {
        format!("bind = {{ by_path = \"{}\" }}", toml_escape(bp))
    } else if target.starts_with('/') {
        format!("bind = {{ path = \"{}\" }}", toml_escape(target))
    } else {
        format!("bind = {{ by_path = \"{}\" }}", toml_escape(target))
    };

    let note = if draft.note.trim().is_empty() {
        format!("{} {}; parser={}", draft.kind.to_uppercase(), target, draft.parser)
    } else {
        draft.note.trim().to_string()
    };

    let mut out = String::new();
    out.push_str("\n[[device]]\n");
    out.push_str(&format!("id = \"{}\"\n", toml_escape(clean_id)));
    out.push_str(&format!(
        "alias = \"{} ({})\"\n",
        toml_escape(clean_id),
        draft.kind
    ));
    out.push_str(&format!(
        "role = \"{}\"\n",
        if draft.kind == "logic" { "logic_analyzer" } else { "target_mcu" }
    ));
    out.push_str(&format!("note = \"{}\"\n", toml_escape(&note)));
    if !draft.chip.trim().is_empty() {
        out.push_str(&format!("chip = \"{}\"\n", toml_escape(draft.chip.trim())));
    }
    if draft.kind == "rtt" && !draft.elf_path.trim().is_empty() {
        out.push_str(&format!(
            "elf_path = \"{}\"\n",
            toml_escape(draft.elf_path.trim())
        ));
    }
    out.push_str(&format!("{bind_line}\n\n"));

    out.push_str("[[device.ports]]\n");
    out.push_str(&format!("port_id = \"{}\"\n", toml_escape(clean_port)));
    if let Some(iface) = interface_num.filter(|s| !s.is_empty()) {
        out.push_str(&format!("interface_num = \"{}\"\n", toml_escape(iface)));
    }
    let port_kind = match draft.kind.as_str() {
        "serial" => "uart",
        "rtt" => "microlink_repl",
        other => other,
    };
    out.push_str(&format!("kind = \"{port_kind}\"\n"));
    if draft.kind == "serial" {
        out.push_str(&format!("baud = {}\n", draft.baud));
        out.push_str("framing = { mode = \"idle_timeout\", idle_ms = 20 }\n");
        out.push_str(&format!(
            "dtr_init = \"{}\"\n",
            if draft.dtr { "high" } else { "low" }
        ));
        out.push_str(&format!(
            "rts_init = \"{}\"\n",
            if draft.rts { "high" } else { "low" }
        ));
    }
    out.push_str(&format!("parser = \"{}\"\n", toml_escape(&draft.parser)));
    if draft.parser == "vofa_justfloat" {
        out.push_str("nominal_hz = 10000.0\n");
    }
    out
}
