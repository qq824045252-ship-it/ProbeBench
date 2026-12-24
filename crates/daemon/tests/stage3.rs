use core_model::ActualState;
use daemon::core::DaemonCore;
use daemon::engine::WorkspaceRuntime;
use daemon::mcp;
use daemon::rpc::SpectrumParams;
use pipeline::JUSTFLOAT_TAIL;
use serde_json::{json, Value};
use std::io::Cursor;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use transport::pty::PtyPair;

fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

fn recording_header() -> &'static str {
    r#"
[recording]
mode = "ring"
ram_ring_minutes = 5
ring_max_minutes = 30
ring_max_gb = 4.0
disk_free_floor_gb = 5.0
"#
}

fn csv_device_toml(id: &str, pty: &str) -> String {
    format!(
        r#"
[[device]]
id = "{id}"
alias = "Stage3 MCU"
note = "spectrum test"
bind = {{ path = "{pty}" }}

[[device.ports]]
port_id = "uart"
kind = "uart"
baud = 115200
framing = {{ mode = "line" }}
parser = "csv"
channels = 2
"#
    )
}

fn justfloat_device_toml(id: &str, pty: &str) -> String {
    format!(
        r#"
[[device]]
id = "{id}"
alias = "JustFloat Stage3"
bind = {{ path = "{pty}" }}

[[device.ports]]
port_id = "rtt"
kind = "microlink_repl"
auto_init_mode = "vofa_watch"
parser = "vofa_justfloat"
nominal_hz = 1000.0
channels = 2
watch_symbols = [
  {{ name = "g_adc_raw", type = "f32" }},
  {{ name = "g_curr_q", type = "f32" }},
]
"#
    )
}

fn jf(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&JUSTFLOAT_TAIL);
    out
}

fn wait_connected(rt: &WorkspaceRuntime, endpoints: &[&str]) {
    let ok = wait_until(Duration::from_secs(3), || {
        let snap = rt.state_snapshot();
        endpoints.iter().all(|ep| {
            snap.ports
                .iter()
                .any(|p| p.endpoint_id.0 == *ep && p.actual_state == ActualState::Connected)
        })
    });
    assert!(ok, "endpoints {endpoints:?} did not connect: {:?}", rt.state_snapshot());
}

/// Feed paced CSV lines with spin-wait pacing so host arrival jitter stays low.
fn feed_csv_paced(pty: &PtyPair, n: usize, interval: Duration, freq_hz: f64) {
    let start = Instant::now();
    for i in 0..n {
        let target = start + interval * (i as u32 + 1);
        while Instant::now() < target {
            std::hint::spin_loop();
        }
        let t = i as f64 * interval.as_secs_f64();
        let v = (2.0 * std::f64::consts::PI * freq_hz * t).sin();
        pty.write_master(format!("{v:.6},{:.6}\n", -v).as_bytes())
            .unwrap();
    }
}

#[test]
fn jittery_justfloat_spectrum_warns_and_suppresses_fake_peaks() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        justfloat_device_toml("jf", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["jf.rtt"]);

    // Dirty frames plus deliberately irregular frame spacing -> HIGH_JITTER.
    pty.write_master(&jf(&[1.0, 2.0, 3.0])).unwrap();
    pty.write_master(&jf(&[f32::NAN, 1.0])).unwrap();
    for i in 0..96 {
        let t = i as f64 * 0.001;
        let v = (2.0 * std::f64::consts::PI * 100.0 * t).sin() as f32;
        pty.write_master(&jf(&[v, -v])).unwrap();
        if i % 8 == 0 {
            std::thread::sleep(Duration::from_millis(3));
        } else if i % 5 == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    assert!(
        wait_until(Duration::from_secs(3), || {
            rt.sample_count("jf.rtt", "g_adc_raw") >= 80
        }),
        "samples not decoded: {}",
        rt.sample_count("jf.rtt", "g_adc_raw")
    );

    let report = rt
        .spectrum(&SpectrumParams {
            endpoint_id: "jf.rtt".into(),
            channel_id: "g_adc_raw".into(),
            window_sec: Some(10.0),
            top_n: Some(5),
            filter: None,
            workspace: None,
        })
        .expect("spectrum on JustFloat stream");
    assert!(
        report.suppressed_due_to_jitter,
        "jittery JustFloat must suppress peaks; quality={:?}",
        report.quality
    );
    assert!(report.top_peaks.is_empty(), "{:?}", report.top_peaks);
    assert!(report.fundamental_hz.is_none());
    let codes: Vec<&str> = report
        .quality
        .warnings
        .iter()
        .map(|w| w.reason_code.as_str())
        .collect();
    assert!(codes.contains(&"NON_UNIFORM_STREAM"), "{codes:?}");
    assert!(codes.contains(&"HIGH_JITTER"), "{codes:?}");
    assert!(codes.contains(&"DIRTY_FRAME_DROPPED"), "{codes:?}");

    // Observe carries the structured quality anomaly and suppresses hints.
    let summary = rt.observe(None, 10.0);
    assert!(
        summary.spectral_hints.is_none(),
        "suppressed stream must not publish hints: {:?}",
        summary.spectral_hints
    );
    let anomalies: Vec<&str> = summary.devices[0]
        .anomalies
        .iter()
        .map(|s| s.as_str())
        .collect();
    assert!(
        anomalies.iter().any(|a| a.contains("QUALITY jf.rtt: HIGH_JITTER")),
        "{anomalies:?}"
    );
    rt.shutdown();
}

#[test]
fn spectrum_mcp_observe_hints_and_filter_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        csv_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let core = DaemonCore::new();
    let ws_path = core
        .resolve_workspace(Some(ws.to_string_lossy().as_ref()))
        .unwrap();
    let rt = core.get_or_open_runtime(&ws_path).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    // 4 ms pacing (~250 Hz): 10% period threshold is 400 us, comfortably above
    // normal host scheduling jitter, so this stream is spectral-trustworthy.
    feed_csv_paced(&pty, 160, Duration::from_millis(4), 20.0);
    assert!(
        wait_until(Duration::from_secs(3), || {
            rt.sample_count("dev.uart", "ch0") >= 150
        }),
        "samples not decoded: {}",
        rt.sample_count("dev.uart", "ch0")
    );
    let q = rt.sampling_quality("dev.uart").unwrap();
    println!("csv quality: {q:?}");

    // MCP bench_spectrum with filter comparison.
    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({
            "jsonrpc":"2.0","id":2,"method":"tools/call",
            "params":{
                "name":"bench_spectrum",
                "arguments":{
                    "endpoint_id":"dev.uart",
                    "channel_id":"ch0",
                    "window_sec":10.0,
                    "top_n":5,
                    "filter":{"kind":"lowpass","cutoff_hz":80.0,"q":0.707}
                }
            }
        }),
    ]
    .iter()
    .map(|v| v.to_string())
    .collect::<Vec<_>>()
    .join("\n")
        + "\n";
    let mut out = Vec::new();
    mcp::serve_stdio(
        Cursor::new(input.into_bytes()),
        &mut out,
        core.clone(),
        Some(ws_path.clone()),
        vec![],
    )
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    let responses: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let result = &responses[1]["result"];
    assert_eq!(result["isError"], json!(false), "{result}");
    let report = &result["structuredContent"];
    assert!(report["quality"].is_object());
    assert!(report["sample_count"].as_u64().unwrap() >= 150);
    assert_eq!(report["filtered"]["filter"]["kind"], json!("lowpass"));
    assert!(report["filtered"]["attenuation_db"].is_number());

    let suppressed = report["suppressed_due_to_jitter"].as_bool().unwrap();
    if suppressed {
        assert!(report["top_peaks"].as_array().unwrap().is_empty());
        assert!(report["psd"].as_array().unwrap().is_empty());
        assert!(report["stft"].as_array().unwrap().is_empty());
        assert!(report["filtered"]["after_peak_hz"].is_null());
        let codes: Vec<&str> = report["quality"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|w| w["reason_code"].as_str())
            .collect();
        assert!(codes.contains(&"HIGH_JITTER"), "{codes:?}");
    } else {
        assert!(!report["psd"].as_array().unwrap().is_empty());
        assert!(!report["stft"].as_array().unwrap().is_empty());
        let top = &report["top_peaks"][0];
        let freq = top["freq_hz"].as_f64().unwrap();
        assert!((freq - 20.0).abs() < 5.0, "peak {freq} Hz");
        assert_eq!(report["fundamental_hz"].as_f64().unwrap().round(), 20.0);
        // Low-pass at 80 Hz keeps the 20 Hz tone and reports the comparison.
        let after = report["filtered"]["after_peak_hz"].as_f64().unwrap();
        assert!((after - 20.0).abs() < 5.0, "filtered peak {after} Hz");
    }

    // Observe mounts spectral_hints when the stream quality is trustworthy.
    let summary = rt.observe(None, 10.0);
    if suppressed {
        assert!(summary.spectral_hints.is_none());
    } else {
        let hints = summary.spectral_hints.as_ref().expect("spectral hints");
        assert!(!hints.is_empty());
        let hint = &hints[0];
        assert_eq!(hint.endpoint_id.0, "dev.uart");
        assert_eq!(hint.channel_id, "ch0");
        assert!((hint.peak_hz - 20.0).abs() < 5.0, "hint {}", hint.peak_hz);
        let encoded = serde_json::to_vec(&summary).unwrap();
        assert!(encoded.len() <= core_model::OBSERVE_MAX_BYTES);
    }
    core.shutdown_all();
}

fn run_emb(args: &[&str], cwd: &Path, socket: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_emb"))
        .args(args)
        .current_dir(cwd)
        .env("EMB_SOCKET", socket)
        .output()
        .unwrap()
}

#[test]
fn cli_spectrum_queries_live_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        csv_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let socket = dir.path().join("embd.sock");

    let mut child = Command::new(env!("CARGO_BIN_EXE_embd"))
        .args([
            "--socket",
            socket.to_str().unwrap(),
            "--workspace",
            ws.to_str().unwrap(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(wait_until(Duration::from_secs(3), || socket.exists()));

    // Wait for the daemon to open the PTY, then feed paced samples.
    std::thread::sleep(Duration::from_millis(150));
    feed_csv_paced(&pty, 128, Duration::from_millis(4), 20.0);
    std::thread::sleep(Duration::from_millis(100));

    let out = run_emb(
        &[
            "spectrum",
            "--endpoint-id",
            "dev.uart",
            "--channel-id",
            "ch0",
            "--window-sec",
            "10",
            "--top-n",
            "3",
            "--filter-kind",
            "lowpass",
            "--filter-cutoff-hz",
            "80",
            "--workspace",
            ws.to_str().unwrap(),
        ],
        dir.path(),
        &socket,
    );
    assert!(
        out.status.success(),
        "stderr={} stdout={}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["quality"].is_object(), "{v}");
    assert!(v["sample_count"].as_u64().unwrap() >= 100, "{v}");
    assert!(v["top_peaks"].is_array());
    assert!(v["psd"].is_array());
    assert!(v["stft"].is_array());
    assert_eq!(v["filtered"]["filter"]["kind"], json!("lowpass"));
    assert!(v["filtered"]["attenuation_db"].is_number());
    assert!(v["suppressed_due_to_jitter"].is_boolean());

    // Unknown endpoint returns a structured error.
    let out = run_emb(
        &[
            "spectrum",
            "--endpoint-id",
            "nope.uart",
            "--channel-id",
            "ch0",
            "--workspace",
            ws.to_str().unwrap(),
        ],
        dir.path(),
        &socket,
    );
    assert!(!out.status.success());
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("PROBE_BUSY"));
    assert!(err["detail"].as_str().unwrap().contains("unknown endpoint"));

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn offline_spectrum_falls_back_to_spt_with_dynamic_channel() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        format!(
            r#"
[[device]]
id = "dev"
alias = "Offline KV"
bind = {{ path = "{}" }}

[[device.ports]]
port_id = "uart"
kind = "uart"
baud = 115200
framing = {{ mode = "line" }}
parser = "kv"
channels = 1
"#,
            pty.slave_path_string()
        )
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, &toml).unwrap();
    {
        let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
        wait_connected(&rt, &["dev.uart"]);
        // Paced KV frames at 250 Hz producing the dynamic channel `v`.
        let start = Instant::now();
        for i in 0..160u32 {
            let target = start + Duration::from_millis(4 * (i as u64 + 1));
            while Instant::now() < target {
                std::hint::spin_loop();
            }
            let t = i as f64 * 0.004;
            let v = (2.0 * std::f64::consts::PI * 20.0 * t).sin();
            pty.write_master(format!("v={v:.6}\n").as_bytes()).unwrap();
        }
        assert!(
            wait_until(Duration::from_secs(3), || {
                rt.sample_count("dev.uart", "v") >= 150
            }),
            "samples not decoded: {}",
            rt.sample_count("dev.uart", "v")
        );
        rt.flush_storage().unwrap();
        rt.shutdown();
    }

    // Reopen with the device disconnected: RAM ring starts empty and the port
    // stays offline. Spectrum must fall back to the persisted `.spt` samples,
    // and the dynamic KV channel must still be resolvable from meta.sqlite.
    let offline = toml.replace(
        &pty.slave_path_string(),
        "/nonexistent/pb-offline-device",
    );
    std::fs::write(&ws, offline).unwrap();
    let rt2 = WorkspaceRuntime::open(ws.clone()).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        rt2.state_snapshot()
            .ports
            .iter()
            .all(|p| p.actual_state != ActualState::Connected)
    }));
    let report = rt2
        .spectrum(&SpectrumParams {
            endpoint_id: "dev.uart".into(),
            channel_id: "v".into(),
            window_sec: Some(10.0),
            top_n: Some(3),
            filter: None,
            workspace: None,
        })
        .expect("offline spectrum fallback to .spt");
    assert_eq!(report.source.as_deref(), Some("spt"), "{report:?}");
    assert!(report.sample_count >= 150, "sample_count={}", report.sample_count);
    assert!(
        report.quality.effective_hz > 100.0,
        "effective_hz={}",
        report.quality.effective_hz
    );
    let codes: Vec<&str> = report
        .quality
        .warnings
        .iter()
        .map(|w| w.reason_code.as_str())
        .collect();
    assert!(codes.contains(&"NON_UNIFORM_STREAM"), "{codes:?}");

    let summary = rt2.observe(None, 10.0);
    assert_eq!(summary.hardware.as_deref(), Some("offline"), "{summary:?}");
    assert!(
        summary
            .offline_hint
            .as_deref()
            .unwrap_or("")
            .contains("bench_spectrum"),
        "{summary:?}"
    );
    let hist = summary.history.as_ref().expect("history hint");
    assert!(hist.samples >= 150, "{hist:?}");
    assert!(hist.events > 0, "{hist:?}");
    assert!(hist.ring_empty, "{hist:?}");
    assert!(
        !summary.devices[0].logs.is_empty()
            && summary.devices[0].logs.iter().any(|l| l.contains("v=")),
        "tail logs from .spt missing: {:?}",
        summary.devices[0].logs
    );
    assert!(
        !summary.devices[0]
            .anomalies
            .iter()
            .any(|a| a.starts_with("PORT ")),
        "offline port anomaly spam: {:?}",
        summary.devices[0].anomalies
    );
    assert!(
        serde_json::to_vec(&summary).unwrap().len() <= core_model::OBSERVE_MAX_BYTES,
        "observe exceeds 1.5KB budget"
    );
    let sql = rt2.sql("SELECT count(*) AS n FROM samples", 10).unwrap();
    assert!(sql.rows[0][0].as_u64().unwrap() >= 150);
    rt2.shutdown();
}
