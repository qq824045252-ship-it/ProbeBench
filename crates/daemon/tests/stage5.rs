use core_model::{ActualState, OBSERVE_MAX_BYTES};
use daemon::core::DaemonCore;
use daemon::engine::WorkspaceRuntime;
use daemon::rpc::{ActParams, GrantSpec, RpcEnvelope};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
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

fn uart_device_toml(id: &str, pty: &str) -> String {
    format!(
        r#"
[[device]]
id = "{id}"
alias = "Stage5 MCU"
bind = {{ path = "{pty}" }}

[[device.ports]]
port_id = "uart"
kind = "uart"
baud = 115200
framing = {{ mode = "line", idle_ms = 5000 }}
parser = "csv"
channels = 1
"#
    )
}

fn logic_capture_toml(script: Option<&Path>) -> String {
    let binary = script
        .map(|p| format!("binary = \"{}\"\n", p.display()))
        .unwrap_or_default();
    format!(
        r#"
[logic_capture]
backend = "sigrok-cli"
{binary}driver = "fx2lafw"
sample_rate_hz = 1000000
channels = "D0=CS,D1=SCLK,D2=MOSI,D3=MISO"
duration_ms = 40
"#
    )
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

/// One SPI word (MOSI/MISO) in VCD form with signals CS/SCLK/MOSI/MISO.
fn spi_vcd(mosi: u8, miso: u8) -> String {
    let mut s = String::from(
        "$timescale 1 ns $end\n\
         $scope module top $end\n\
         $var wire 1 ! CS $end\n\
         $var wire 1 \" SCLK $end\n\
         $var wire 1 # MOSI $end\n\
         $var wire 1 $ MISO $end\n\
         $upscope $end\n\
         $enddefinitions $end\n\
         #0\n1!\n0\"\n0#\n0$\n",
    );
    let mut t = 100i64;
    s.push_str(&format!("#{t}\n0!\n"));
    t += 10;
    for b in (0..8).rev() {
        let mb = (mosi >> b) & 1;
        let sb = (miso >> b) & 1;
        s.push_str(&format!("#{t}\n{mb}#\n{sb}$\n"));
        t += 10;
        s.push_str(&format!("#{t}\n1\"\n"));
        t += 10;
        s.push_str(&format!("#{t}\n0\"\n"));
        t += 10;
    }
    s.push_str(&format!("#{t}\n1!\n"));
    s
}

fn i2c_vcd(addr7: u8, data: &[u8]) -> String {
    // SDA = bit 0, SCL = bit 1
    let mut s = String::from(
        "$timescale 1 ns $end\n\
         $scope module top $end\n\
         $var wire 1 ! SDA $end\n\
         $var wire 1 \" SCL $end\n\
         $upscope $end\n\
         $enddefinitions $end\n\
         #0\n1!\n1\"\n",
    );
    let mut t = 100i64;
    // start: SDA low while SCL high
    s.push_str(&format!("#{t}\n0!\n"));
    t += 100;
    let mut bytes = vec![addr7 << 1];
    bytes.extend_from_slice(data);
    for byte in bytes {
        for b in (0..8).rev() {
            s.push_str(&format!("#{t}\n0\"\n"));
            t += 50;
            let bit = (byte >> b) & 1 == 1;
            s.push_str(&format!("#{t}\n{}!\n", if bit { 1 } else { 0 }));
            t += 50;
            s.push_str(&format!("#{t}\n1\"\n"));
            t += 50;
            s.push_str(&format!("#{t}\n0\"\n"));
            t += 50;
        }
        // ack = SDA low
        s.push_str(&format!("#{t}\n0!\n"));
        t += 50;
        s.push_str(&format!("#{t}\n1\"\n"));
        t += 50;
        s.push_str(&format!("#{t}\n0\"\n"));
        t += 50;
        s.push_str(&format!("#{t}\n1!\n"));
        t += 50;
    }
    // stop: SCL high then SDA rising while SCL high
    s.push_str(&format!("#{t}\n0!\n"));
    t += 50;
    s.push_str(&format!("#{t}\n1\"\n"));
    t += 50;
    s.push_str(&format!("#{t}\n1!\n"));
    s
}

fn fake_sigrok_script(dir: &Path, fixture_vcd: &Path) -> std::path::PathBuf {
    let script = dir.join("fake-sigrok-cli");
    let content = format!(
        "#!/bin/sh\n\
         out=\"\"\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = \"--output-file\" ]; then\n\
             shift\n\
             out=\"$1\"\n\
           fi\n\
           shift\n\
         done\n\
         if [ -z \"$out\" ]; then\n\
           echo \"missing --output-file\" >&2\n\
           exit 2\n\
         fi\n\
         cp '{}' \"$out\"\n\
         exit 0\n",
        fixture_vcd.display()
    );
    std::fs::write(&script, content).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    script
}

fn slow_fake_sigrok_script(dir: &Path, fixture_vcd: &Path) -> std::path::PathBuf {
    let script = dir.join("slow-sigrok-cli");
    let content = format!(
        "#!/bin/sh\n\
         sleep 0.25\n\
         out=\"\"\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = \"--output-file\" ]; then\n\
             shift\n\
             out=\"$1\"\n\
           fi\n\
           shift\n\
         done\n\
         cp '{}' \"$out\"\n\
         exit 0\n",
        fixture_vcd.display()
    );
    std::fs::write(&script, content).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    script
}

#[test]
fn act_with_logic_cleans_temp_files_when_action_fails() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = dir.path().join("fixture.vcd");
    std::fs::write(&fixture, spi_vcd(0xA5, 0x5A)).unwrap();
    let script = fake_sigrok_script(dir.path(), &fixture);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", "/dev/ttyEMB_NONEXISTENT_99"),
        logic_capture_toml(Some(&script))
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();

    let err = rt
        .act(ActParams {
            device_id: "dev".into(),
            port_id: Some("uart".into()),
            action: "tx".into(),
            payload: Some("hi".into()),
            with_logic: true,
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .expect_err("tx on an offline port must fail");
    assert_eq!(err.code, core_model::ErrorCode::ProbeBusy);

    let tmp = dir.path().join("workspace.spt").join("logic_tmp");
    let leftovers: Vec<String> = std::fs::read_dir(&tmp)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        leftovers.is_empty(),
        "logic capture temp files leaked: {leftovers:?}"
    );
    rt.shutdown();
}

#[test]
fn concurrent_with_logic_returns_busy_error() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let fixture = dir.path().join("fixture.vcd");
    std::fs::write(&fixture, spi_vcd(0xA5, 0x5A)).unwrap();
    let script = slow_fake_sigrok_script(dir.path(), &fixture);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(Some(&script))
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let rt1 = rt.clone();
    let first = std::thread::spawn(move || {
        rt1.act(ActParams {
            device_id: "dev".into(),
            port_id: Some("uart".into()),
            action: "tx".into(),
            payload: Some("hi".into()),
            with_logic: true,
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
    });
    // Give the first call time to acquire the capture lock and start sigrok.
    assert!(wait_until(Duration::from_secs(3), || {
        dir.path().join("workspace.spt").join("logic_tmp").exists()
            && std::fs::read_dir(dir.path().join("workspace.spt").join("logic_tmp"))
                .map(|mut rd| rd.next().is_some())
                .unwrap_or(false)
    }));
    let err = rt
        .act(ActParams {
            device_id: "dev".into(),
            port_id: Some("uart".into()),
            action: "tx".into(),
            payload: Some("hi".into()),
            with_logic: true,
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .expect_err("second concurrent capture must be rejected");
    assert_eq!(err.code, core_model::ErrorCode::ProbeBusy);
    assert!(err.detail.contains("busy"), "{}", err.detail);
    let first = first.join().unwrap();
    assert!(first.is_ok(), "first capture failed: {first:?}");
    rt.shutdown();
}

#[test]
fn i2c_vcd_imports_and_decodes_through_daemon() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let vcd_path = dir.path().join("i2c.vcd");
    std::fs::write(&vcd_path, i2c_vcd(0x50, &[0x01, 0x02])).unwrap();
    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "channels": "D0=SDA,D1=SCL"
            }),
        )
        .expect("import i2c vcd");
    assert_eq!(res["i2c_transactions"], json!(1), "{res}");
    assert_eq!(res["decoded_frames"], json!(1), "{res}");
    let res = rt
        .sql(
            "SELECT protocol, summary FROM protocol_frames WHERE protocol = 'i2c'",
            10,
        )
        .unwrap();
    assert_eq!(res.row_count, 1);
    assert_eq!(res.rows[0][1], json!("I2C 0x50 W [01 02]"));
    rt.shutdown();
}

#[test]
fn import_rejects_oversized_vcd_with_structured_error() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let big = dir.path().join("huge.vcd");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(storage::MAX_VCD_BYTES as u64 + 1).unwrap();
    drop(f);
    let err = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({"path": big.to_str().unwrap()}),
        )
        .expect_err("oversized VCD must be rejected");
    assert_eq!(err.code, core_model::ErrorCode::ProbeBusy);
    assert!(err.detail.contains("too large"), "{}", err.detail);
    rt.shutdown();
}

#[test]
fn act_with_logic_captures_imports_decodes_and_observes_edges() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let fixture = dir.path().join("fixture.vcd");
    std::fs::write(&fixture, spi_vcd(0xA5, 0x5A)).unwrap();
    let script = fake_sigrok_script(dir.path(), &fixture);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(Some(&script))
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let res = rt
        .act(ActParams {
            device_id: "dev".into(),
            port_id: Some("uart".into()),
            action: "tx".into(),
            payload: Some("hi".into()),
            with_logic: true,
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .expect("act --with-logic");
    let logic = &res.after["logic"];
    assert_eq!(logic["backend"], json!("sigrok-cli"), "{logic}");
    assert!(logic["transitions"].as_u64().unwrap() >= 1);
    assert_eq!(logic["spi_words"], json!(1), "{logic}");
    assert!(logic["decoded_frames"].as_u64().unwrap() >= 1);
    let frames = logic["frames"].as_array().unwrap();
    assert!(
        frames
            .iter()
            .any(|f| f["summary"].as_str().unwrap().contains("MOSI=0xA5")),
        "{frames:?}"
    );
    assert!(
        rt.action_log()
            .last()
            .unwrap()
            .after_summary
            .contains("spi_words"),
        "action_log after summary must include logic result"
    );

    let frames = rt
        .sql("SELECT protocol, summary FROM protocol_frames", 10)
        .unwrap();
    assert!(frames.row_count >= 1, "{frames:?}");
    assert_eq!(frames.rows[0][0], json!("spi"));

    let summary = rt.observe(None, 10.0);
    let edges = summary.digital_edges.as_ref().expect("digital edges in observe");
    assert!(
        edges
            .iter()
            .any(|e| e.signal_name == "CS" && e.transitions >= 2),
        "{edges:?}"
    );
    assert!(
        edges
            .iter()
            .any(|e| e.signal_name == "SCLK" && e.transitions >= 8),
        "{edges:?}"
    );
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(encoded.len() <= OBSERVE_MAX_BYTES, "{} bytes", encoded.len());

    let spt_segments = dir.path().join("workspace.spt").join("segments");
    let has_digital = std::fs::read_dir(&spt_segments)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("digital_")
        });
    assert!(has_digital, "digital parquet segment missing");
    rt.shutdown();
}

#[test]
fn control_import_vcd_csv_and_duckdb_alignment() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let vcd_path = dir.path().join("capture.vcd");
    std::fs::write(&vcd_path, spi_vcd(0x3C, 0xC3)).unwrap();
    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "anchor_ns": 0,
                "time_offset_ns": 5_000_000,
                "time_scale": 1.0
            }),
        )
        .expect("import_vcd");
    assert_eq!(res["imported"], json!(true), "{res}");
    assert_eq!(res["format"], json!("vcd"));
    assert_eq!(res["device_id"], json!("dev"));
    assert_eq!(res["spi_words"], json!(1), "{res}");
    assert!(res["transitions"].as_u64().unwrap() > 0);

    let res = rt
        .sql("SELECT count(*) AS n FROM digital", 10)
        .unwrap();
    assert!(res.rows[0][0].as_u64().unwrap() > 0);
    let res = rt
        .sql(
            "SELECT aligned_ts_ns FROM v_digital_aligned ORDER BY aligned_ts_ns LIMIT 1",
            10,
        )
        .unwrap();
    assert_eq!(res.rows[0][0], json!(5_000_000));
    let res = rt
        .sql(
            "SELECT signal_name FROM digital_signal_map ORDER BY bit_index",
            10,
        )
        .unwrap();
    let names: Vec<&str> = res.rows.iter().map(|r| r[0].as_str().unwrap()).collect();
    assert_eq!(names, vec!["CS", "SCLK", "MOSI", "MISO"]);

    let summary = rt.observe(None, 10.0);
    let edges = summary.digital_edges.as_ref().expect("edges after import");
    assert!(edges.iter().any(|e| e.signal_name == "SCLK"), "{edges:?}");

    let csv_path = dir.path().join("capture.csv");
    std::fs::write(
        &csv_path,
        "time_ns,CS,SCLK,MOSI,MISO\n0,1,0,0,0\n100,0,0,0,0\n110,0,1,1,0\n",
    )
    .unwrap();
    let res = rt
        .control(
            "import_csv",
            Some("dev"),
            json!({"path": csv_path.to_str().unwrap(), "time_offset_ns": 6_000_000}),
        )
        .expect("import_csv");
    assert_eq!(res["imported"], json!(true), "{res}");
    assert_eq!(res["format"], json!("csv"));
    assert!(res["transitions"].as_u64().unwrap() >= 1);
    rt.shutdown();
}

#[test]
fn live_context_rpc_includes_edges_actions_and_protocol_frames() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let vcd_path = dir.path().join("capture.vcd");
    std::fs::write(&vcd_path, spi_vcd(0xA5, 0x5A)).unwrap();

    let core = DaemonCore::new();
    let ws_path = core
        .resolve_workspace(Some(ws.to_string_lossy().as_ref()))
        .unwrap();
    let rt = core.get_or_open_runtime(&ws_path).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    rt.control(
        "import_vcd",
        Some("dev"),
        json!({"path": vcd_path.to_str().unwrap()}),
    )
    .unwrap();
    rt.act(ActParams {
        device_id: "dev".into(),
        port_id: Some("uart".into()),
        action: "tx".into(),
        payload: Some("hi".into()),
        grants: vec![GrantSpec {
            kind: "tx".into(),
            device_id: "dev".into(),
        }],
        ..Default::default()
    })
    .unwrap();

    let resp = core.handle(RpcEnvelope::new(
        "live_context",
        Some(ws_path.to_string_lossy().into_owned()),
        json!({}),
    ));
    assert!(resp.ok, "{:?}", resp.error);
    let live = resp.result.unwrap();
    assert!(live["observe"]["devices"].is_array(), "{live}");
    assert!(live.get("spectral_hints").is_some());
    assert!(live.get("digital_edges").is_some());
    let actions = live["action_log"].as_array().unwrap();
    assert!(!actions.is_empty(), "{live}");
    assert_eq!(actions.last().unwrap()["action"], json!("tx"));
    let frames = live["protocol_frames"].as_array().unwrap();
    assert!(!frames.is_empty(), "{live}");
    assert_eq!(frames[0]["protocol"], json!("spi"));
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
fn cli_ctl_import_vcd_queries_digital() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let vcd_path = dir.path().join("capture.vcd");
    std::fs::write(&vcd_path, spi_vcd(0xA5, 0x5A)).unwrap();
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

    let out = run_emb(
        &[
            "ctl",
            "import-vcd",
            "--file",
            vcd_path.to_str().unwrap(),
            "--device-id",
            "dev",
            "--anchor-ns",
            "0",
            "--time-offset-ns",
            "1000000",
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
    assert_eq!(v["imported"], json!(true), "{v}");
    assert_eq!(v["spi_words"], json!(1));

    let out = run_emb(
        &["sql", "SELECT count(*) AS n FROM digital", "--workspace", ws.to_str().unwrap()],
        dir.path(),
        &socket,
    );
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["rows"][0][0].as_u64().unwrap() > 0);

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn stress_200k_samples_daemon_realtime_path() {
    let dir = tempfile::tempdir().unwrap();
    let pty = Arc::new(PtyPair::new().unwrap());
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let n = 200_000usize;
    let mut payload = String::with_capacity(n * 8);
    for i in 0..n {
        payload.push_str(&format!("{}\n", i % 1000));
    }
    let pty_writer = pty.clone();
    let t0 = Instant::now();
    let writer = std::thread::spawn(move || {
        let bytes = payload.as_bytes();
        for chunk in bytes.chunks(4096) {
            pty_writer.write_master(chunk).unwrap();
        }
    });
    let arrived = wait_until(Duration::from_secs(60), || {
        rt.sample_count("dev.uart", "ch0") >= n
    });
    writer.join().unwrap();
    let ingest_elapsed = t0.elapsed();
    assert!(
        arrived,
        "only {} samples arrived in {:?}",
        rt.sample_count("dev.uart", "ch0"),
        ingest_elapsed
    );
    println!(
        "200k daemon realtime ingest: {:?} ({:.0} samples/s)",
        ingest_elapsed,
        n as f64 / ingest_elapsed.as_secs_f64()
    );
    assert!(
        ingest_elapsed < Duration::from_secs(60),
        "ingest too slow: {ingest_elapsed:?}"
    );

    // The ring count can reach `n` one chunk before that chunk is persisted,
    // so flush until the persisted count catches up instead of racing it.
    let persisted_ok = wait_until(Duration::from_secs(5), || {
        rt.flush_storage().expect("flush storage");
        rt.sql("SELECT count(*) AS n FROM samples", 10)
            .map(|r| r.rows[0][0] == json!(n))
            .unwrap_or(false)
    });
    let res = rt
        .sql("SELECT count(*) AS n FROM samples", 10)
        .expect("sql count");
    assert!(persisted_ok, "persisted samples {} != {}", res.rows[0][0], n);
    assert_eq!(res.rows[0][0], json!(n));
    let summary = rt.observe(None, 10.0);
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(encoded.len() <= OBSERVE_MAX_BYTES, "{} bytes", encoded.len());
    rt.shutdown();
}

#[test]
fn hw_sync_fits_rtt_anchors_and_remaps_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    // Firmware RTT lines with 4-beat pattern anchors.
    let mut rtt_lines = String::new();
    for seq in 0..8u32 {
        rtt_lines.push_str(&format!(
            "@SYNC seq={} us={}\n",
            seq,
            1_000_000u64 + seq as u64 * 200_000
        ));
    }
    pty.write_master(rtt_lines.as_bytes()).unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8),
        "anchors not captured: {:?}",
        rt.sync_anchors()
    );

    // Synthetic VCD at 1 MHz: D0=TXD toggle, D7=SYNC 20us wide / 5us narrow pulses.
    let fs = 1_000_000.0f64;
    let offset_us = 900_000.0f64;
    let scale = 1.0 + 20e-6;
    let mut vcd = String::from(
        "$timescale 1 us $end\n$scope module top $end\n$var wire 1 ! D0 $end\n$var wire 1 \" D7 $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n",
    );
    for seq in 0..8u32 {
        let mcu_us = 1_000_000f64 + seq as f64 * 200_000.0;
        let rise = ((mcu_us - offset_us) / scale).round() as i64;
        let width_samples = if seq % 4 == 0 { 20 } else { 5 };
        vcd.push_str(&format!("#{}\n1\"\n#{}\n0\"\n", rise, rise + width_samples));
    }
    vcd.push_str("#1700000\n1!\n#1800000\n0!\n");
    let vcd_path = dir.path().join("hw_sync.vcd");
    std::fs::write(&vcd_path, vcd).unwrap();

    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "sample_rate_hz": fs,
                "time_offset_ns": 0,
                "channels": "D0=TXD,D7=SYNC"
            }),
        )
        .expect("import vcd with hw sync");
    let sync = &res["sync"];
    assert_eq!(sync["mode"], json!("sync_hw"), "{res}");
    let matched = sync["matched_anchors"].as_u64().unwrap();
    assert!(matched >= 2, "matched {matched}");
    let residual = sync["residual_us"].as_f64().unwrap();
    assert!(residual < 1.0, "residual {residual}");
    let ch_offset = sync["offset_us"].as_f64().unwrap();
    assert!((ch_offset - offset_us).abs() < 2.0, "offset {ch_offset}");
    let signals = res["signals"].as_array().unwrap();
    assert!(
        signals.iter().any(|s| s["name"] == "SYNC" && s["bit"] == 7),
        "{signals:?}"
    );

    // Observe annotates digital edges with the hardware sync calibration.
    let summary = rt.observe(None, 10.0);
    let edges = summary.digital_edges.as_ref().expect("edges");
    assert_eq!(edges[0].sync_mode.as_deref(), Some("sync_hw"));
    assert!(edges[0].sync_residual_us.unwrap() < 1.0);
    rt.shutdown();
}

/// Build a VCD with PA2 SYNC pulses (20us wide every 4th beat, else 5us).
fn sync_vcd(offset_us: f64, scale: f64, anchors: &[(u32, u64)]) -> String {
    let mut vcd = String::from(
        "$timescale 1 us $end\n$scope module top $end\n$var wire 1 ! TXD $end\n$var wire 1 \" SYNC $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n",
    );
    for (seq, mcu_us) in anchors {
        let rise = ((*mcu_us as f64 - offset_us) / scale).round() as i64;
        let width = if seq % 4 == 0 { 20 } else { 5 };
        vcd.push_str(&format!("#{}\n1\"\n#{}\n0\"\n", rise, rise + width));
    }
    vcd.push_str("#1900000\n1!\n#2000000\n0!\n");
    vcd
}

/// Fake sigrok that writes scripted outputs in sequence (one per call).
fn scripted_sigrok(dir: &Path, fixtures: &[std::path::PathBuf]) -> std::path::PathBuf {
    let counter = dir.join("sigrok-call-count");
    let script = dir.join("scripted-sigrok-cli");
    let list = fixtures
        .iter()
        .map(|p| format!("'{}'", p.display()))
        .collect::<Vec<_>>()
        .join(" ");
    let content = format!(
        "#!/bin/sh\n\
         out=\"\"\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = \"--output-file\" ]; then shift; out=\"$1\"; fi\n\
           shift\n\
         done\n\
         n=$(cat '{counter}' 2>/dev/null || echo 0)\n\
         n=$((n + 1))\n\
         echo $n > '{counter}'\n\
         set -- {list}\n\
         eval \"f=\\${{$n}}\"\n\
         [ -z \"$f\" ] && f=\"$1\"\n\
         cp \"$f\" \"$out\"\n\
         exit 0\n",
        counter = counter.display(),
        list = list
    );
    std::fs::write(&script, content).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    script
}

#[test]
fn control_capture_logic_is_read_only_and_syncs_pa2() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let anchors: Vec<(u32, u64)> = (0..8u32)
        .map(|s| (s, 1_000_000 + s as u64 * 200_000))
        .collect();
    let fixture = dir.path().join("sync.vcd");
    std::fs::write(&fixture, sync_vcd(900_000.0, 1.00002, &anchors)).unwrap();
    let script = fake_sigrok_script(dir.path(), &fixture);
    // Sync-named channel D1 (not bit 7) to prove name-based selection.
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        format!(
            "\n[logic_capture]\nbackend = \"sigrok-cli\"\nbinary = \"{}\"\ndriver = \"fx2lafw\"\nsample_rate_hz = 1000000\nchannels = \"D0=TXD,D1=SYNC\"\nduration_ms = 40\n",
            script.display()
        )
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let mut rtt_lines = String::new();
    for (seq, us) in &anchors {
        rtt_lines.push_str(&format!("@SYNC seq={seq} us={us}\n"));
    }
    pty.write_master(rtt_lines.as_bytes()).unwrap();
    assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));

    // Read-only capture: no grant required, no MCU write.
    let res = rt
        .control("capture_logic", Some("dev"), json!({"duration_ms": 40}))
        .expect("capture_logic control");
    assert_eq!(res["read_only"], json!(true), "{res}");
    assert_eq!(res["action"], json!("capture_logic"), "{res}");
    let sync = &res["sync"];
    assert_eq!(sync["mode"], json!("sync_hw"), "{res}");
    assert!(sync["matched_anchors"].as_u64().unwrap() >= 2, "{res}");
    assert!(sync["residual_us"].as_f64().unwrap() < 1.0, "{res}");

    // PA2 sync anchors are persisted and queryable via SQL.
    let n = rt.sql("SELECT count(*) AS n FROM sync_anchors", 10).unwrap();
    assert_eq!(n.rows[0][0], json!(8), "{n:?}");

    // Observe exposes compact sync health so the AI can judge trustworthiness.
    let summary = rt.observe(None, 10.0);
    let sync = summary.sync.as_ref().expect("sync health in observe");
    assert_eq!(sync[0].device_id, "dev", "{sync:?}");
    assert_eq!(sync[0].mode, "sync_hw", "{sync:?}");
    assert!(sync[0].residual_us.unwrap() < 1.0, "{sync:?}");
    assert!(sync[0].anchors.unwrap() >= 2, "{sync:?}");
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(encoded.len() <= OBSERVE_MAX_BYTES, "{} bytes", encoded.len());
    // Action log must not contain a write operation for read-only capture.
    assert!(rt
        .action_log()
        .iter()
        .all(|r| r.action != "capture_logic" && r.action != "tx"));
    rt.shutdown();
}

#[test]
fn capture_logic_auto_extends_when_sync_anchors_insufficient() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let anchors: Vec<(u32, u64)> = (0..8u32)
        .map(|s| (s, 1_000_000 + s as u64 * 200_000))
        .collect();
    // First capture has no SYNC pulses (NO_SYNC_PULSE), second is valid.
    let no_sync = dir.path().join("nosync.vcd");
    std::fs::write(
        &no_sync,
        "$timescale 1 us $end\n$scope module top $end\n$var wire 1 ! TXD $end\n$var wire 1 \" SYNC $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n#10\n1!\n#20\n0!\n",
    )
    .unwrap();
    let good = dir.path().join("good.vcd");
    std::fs::write(&good, sync_vcd(900_000.0, 1.0, &anchors)).unwrap();
    let script = scripted_sigrok(dir.path(), &[no_sync, good]);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        format!(
            "\n[logic_capture]\nbackend = \"sigrok-cli\"\nbinary = \"{}\"\ndriver = \"fx2lafw\"\nsample_rate_hz = 1000000\nchannels = \"D0=TXD,D1=SYNC\"\nduration_ms = 40\n",
            script.display()
        )
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let mut rtt_lines = String::new();
    for (seq, us) in &anchors {
        rtt_lines.push_str(&format!("@SYNC seq={seq} us={us}\n"));
    }
    pty.write_master(rtt_lines.as_bytes()).unwrap();
    assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));

    let res = rt
        .control("capture_logic", Some("dev"), json!({"duration_ms": 40}))
        .expect("capture_logic with retry");
    assert_eq!(res["sync"]["mode"], json!("sync_hw"), "{res}");
    assert!(
        res["auto_extended_ms"].as_u64().is_some(),
        "expected retry marker: {res}"
    );
    rt.shutdown();
}

#[test]
fn logic_watch_auto_captures_fresh_edges_and_yields_to_explicit_capture() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let anchors: Vec<(u32, u64)> = (0..8u32)
        .map(|s| (s, 1_000_000 + s as u64 * 200_000))
        .collect();
    let fixture = dir.path().join("sync.vcd");
    std::fs::write(&fixture, sync_vcd(900_000.0, 1.0, &anchors)).unwrap();
    let script = fake_sigrok_script(dir.path(), &fixture);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        format!(
            "\n[logic_capture]\nbackend = \"sigrok-cli\"\nbinary = \"{}\"\ndriver = \"fx2lafw\"\nsample_rate_hz = 1000000\nchannels = \"D0=TXD,D1=SYNC\"\nduration_ms = 40\nauto_capture_interval_ms = 20\n",
            script.display()
        )
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let mut rtt_lines = String::new();
    for (seq, us) in &anchors {
        rtt_lines.push_str(&format!("@SYNC seq={seq} us={us}\n"));
    }
    pty.write_master(rtt_lines.as_bytes()).unwrap();
    assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));

    // No explicit capture call: the watch loop must ingest aligned windows on
    // its own so observe/SQL have fresh edges and decoded frames.
    assert!(wait_until(Duration::from_secs(6), || {
        let summary = rt.observe(None, 10.0);
        summary
            .sync
            .as_ref()
            .map(|s| s.iter().any(|x| x.mode == "sync_hw"))
            .unwrap_or(false)
            && summary.digital_edges.is_some()
    }));
    let aligned = rt
        .sql("SELECT count(*) AS n FROM v_digital_aligned", 10)
        .unwrap();
    assert!(
        aligned.rows[0][0].as_i64().unwrap_or(0) > 0,
        "watch did not ingest aligned digital samples: {aligned:?}"
    );
    assert!(rt.action_log().is_empty(), "watch must stay read-only");

    // An explicit capture pauses the watch and still succeeds instead of busy.
    let res = rt
        .control("capture_logic", Some("dev"), json!({"duration_ms": 40}))
        .expect("explicit capture should preempt background watch");
    assert_eq!(res["sync"]["mode"], json!("sync_hw"), "{res}");

    // Shutdown must stop the watch thread; SQL count stays stable afterwards.
    rt.shutdown();
    let n1 = rt
        .sql("SELECT count(*) AS n FROM v_digital_aligned", 10)
        .unwrap()
        .rows[0][0]
        .as_i64()
        .unwrap();
    std::thread::sleep(Duration::from_millis(120));
    let n2 = rt
        .sql("SELECT count(*) AS n FROM v_digital_aligned", 10)
        .unwrap()
        .rows[0][0]
        .as_i64()
        .unwrap();
    assert_eq!(n1, n2, "watch kept capturing after shutdown");
}

#[test]
fn observe_reports_history_hint_after_restart_and_watch_status() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let anchors: Vec<(u32, u64)> = (0..8u32)
        .map(|s| (s, 1_000_000 + s as u64 * 200_000))
        .collect();
    let fixture = dir.path().join("sync.vcd");
    std::fs::write(&fixture, sync_vcd(900_000.0, 1.0, &anchors)).unwrap();
    let script = fake_sigrok_script(dir.path(), &fixture);
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        format!(
            "\n[logic_capture]\nbackend = \"sigrok-cli\"\nbinary = \"{}\"\ndriver = \"fx2lafw\"\nsample_rate_hz = 1000000\nchannels = \"D0=TXD,D1=SYNC\"\nduration_ms = 40\nauto_capture_interval_ms = 20\n",
            script.display()
        )
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, &toml).unwrap();
    {
        let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
        wait_connected(&rt, &["dev.uart"]);
        let mut rtt_lines = String::new();
        for (seq, us) in &anchors {
            rtt_lines.push_str(&format!("@SYNC seq={seq} us={us}\n"));
        }
        pty.write_master(rtt_lines.as_bytes()).unwrap();
        assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));
        assert!(wait_until(Duration::from_secs(6), || {
            let s = rt.observe(None, 10.0);
            s.logic_watch
                .as_ref()
                .map(|w| w.enabled && w.captures > 0)
                .unwrap_or(false)
        }));
        let summary = rt.observe(None, 10.0);
        let watch = summary.logic_watch.as_ref().expect("logic watch status");
        assert!(watch.enabled, "{watch:?}");
        assert_eq!(watch.interval_ms, Some(20), "{watch:?}");
        assert_eq!(watch.duration_ms, Some(40), "{watch:?}");
        assert!(watch.captures > 0, "{watch:?}");
        assert!(watch.last_capture_ts_ns.is_some(), "{watch:?}");
        let hist = summary.history.as_ref().expect("history totals");
        assert!(!hist.ring_empty, "ring has data: {hist:?}");
        assert!(hist.protocol_frames > 0 || hist.segments > 0, "{hist:?}");
        rt.shutdown();
    }
    // Fresh runtime (simulated daemon restart) without the background watch:
    // the RAM ring is empty, but the `.spt` package still holds
    // frames/anchors/segments -> history hint tells the AI to query SQL.
    let toml_no_watch = toml.replace("auto_capture_interval_ms = 20\n", "");
    std::fs::write(&ws, toml_no_watch).unwrap();
    let rt2 = WorkspaceRuntime::open(ws).unwrap();
    let summary = rt2.observe(None, 10.0);
    let history = summary.history.as_ref().expect("history hint after restart");
    assert!(history.ring_empty, "{history:?}");
    assert!(history.protocol_frames > 0 || history.segments > 0, "{history:?}");
    assert!(history.sync_anchors >= 8, "{history:?}");
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(encoded.len() <= OBSERVE_MAX_BYTES, "{} bytes", encoded.len());
    rt2.shutdown();
}

#[test]
fn observe_sync_health_reports_reason_code_on_degraded_align() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    // No SYNC pulses -> fallback with NO_SYNC_PULSE reason.
    let vcd_path = dir.path().join("nosync.vcd");
    std::fs::write(
        &vcd_path,
        "$timescale 1 us $end\n$scope module top $end\n$var wire 1 ! TXD $end\n$var wire 1 \" SYNC $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n0\"\n#10\n1!\n#20\n0!\n",
    )
    .unwrap();
    rt.control(
        "import_vcd",
        Some("dev"),
        json!({
            "path": vcd_path.to_str().unwrap(),
            "sample_rate_hz": 1_000_000.0,
            "channels": "D0=TXD,D1=SYNC"
        }),
    )
    .unwrap();
    let summary = rt.observe(None, 10.0);
    let sync = summary.sync.as_ref().expect("sync health present");
    assert_eq!(sync[0].mode, "asof_fallback", "{sync:?}");
    assert_eq!(sync[0].reason_code.as_deref(), Some("NO_SYNC_PULSE"), "{sync:?}");
    assert!(sync[0].residual_us.is_none(), "{sync:?}");
    rt.shutdown();
}

#[test]
fn sync_anchors_persist_across_restart_for_offline_align() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let anchors: Vec<(u32, u64)> = (0..8u32)
        .map(|s| (s, 1_000_000 + s as u64 * 200_000))
        .collect();
    {
        let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
        wait_connected(&rt, &["dev.uart"]);
        let mut rtt_lines = String::new();
        for (seq, us) in &anchors {
            rtt_lines.push_str(&format!("@SYNC seq={seq} us={us}\n"));
        }
        pty.write_master(rtt_lines.as_bytes()).unwrap();
        assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));
        rt.shutdown();
    }
    // Simulate a daemon restart: fresh runtime, RAM ring empty at open.
    let rt2 = WorkspaceRuntime::open(ws).unwrap();
    assert_eq!(rt2.sync_anchors().len(), 8, "persisted anchors not hydrated");

    let vcd_path = dir.path().join("offline.vcd");
    std::fs::write(&vcd_path, sync_vcd(900_000.0, 1.00002, &anchors)).unwrap();
    let res = rt2
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "sample_rate_hz": 1_000_000.0,
                "time_offset_ns": 0,
                "channels": "D0=TXD,D1=SYNC"
            }),
        )
        .expect("offline import after restart");
    assert_eq!(res["sync"]["mode"], json!("sync_hw"), "{res}");
    assert!(res["sync"]["residual_us"].as_f64().unwrap() < 1.0, "{res}");
    rt2.shutdown();
}

#[test]
fn stale_logic_tmp_is_cleaned_on_runtime_open() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let tmp = dir.path().join("workspace.spt").join("logic_tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("ctl-1.vcd"), b"stale vcd").unwrap();
    std::fs::write(tmp.join("ctl-1.stderr.log"), b"stale log").unwrap();

    let rt = WorkspaceRuntime::open(ws).unwrap();
    let mut leftover: Vec<String> = std::fs::read_dir(&tmp)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    leftover.sort();
    assert!(leftover.is_empty(), "stale capture files not cleaned: {leftover:?}");
    rt.shutdown();
}


#[test]
fn v_frame_pins_joins_protocol_frames_with_pin_levels() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let vcd_path = dir.path().join("capture.vcd");
    std::fs::write(&vcd_path, spi_vcd(0xA5, 0x5A)).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    rt.control(
        "import_vcd",
        Some("dev"),
        json!({
            "path": vcd_path.to_str().unwrap(),
            "anchor_ns": 0,
            "time_offset_ns": 1_000_000
        }),
    )
    .unwrap();

    let res = rt
        .sql(
            "SELECT protocol, summary, mask, signal_map_json FROM v_frame_pins ORDER BY ts_ns",
            10,
        )
        .expect("v_frame_pins query");
    assert!(res.row_count >= 1, "{res:?}");
    assert_eq!(res.rows[0][0], json!("spi"), "{res:?}");
    assert!(
        res.rows[0][1].as_str().unwrap().contains("MOSI=0xA5"),
        "{res:?}"
    );
    assert!(res.rows[0][2].as_u64().is_some(), "pin mask missing: {res:?}");
    assert!(
        res.rows[0][3].as_str().unwrap().contains("SCLK"),
        "signal map missing: {res:?}"
    );
    rt.shutdown();
}

fn spi_mode1_vcd(mosi: u8) -> String {
    let mut s = String::from(
        "$timescale 1 ns $end\n\
         $scope module top $end\n\
         $var wire 1 ! CS $end\n\
         $var wire 1 \" SCLK $end\n\
         $var wire 1 # MOSI $end\n\
         $upscope $end\n\
         $enddefinitions $end\n\
         #0\n1!\n0\"\n0#\n",
    );
    let mut t = 100i64;
    s.push_str(&format!("#{t}\n0!\n"));
    t += 10;
    for b in (0..8).rev() {
        // Mode 1: data changes between the rising (launch) and falling
        // (sample) edge. Mode 0 samples the rising edge and sees the old bit.
        s.push_str(&format!("#{t}\n1\"\n"));
        t += 5;
        let bit = (mosi >> b) & 1;
        s.push_str(&format!("#{t}\n{bit}#\n"));
        t += 5;
        s.push_str(&format!("#{t}\n0\"\n"));
        t += 10;
    }
    s.push_str(&format!("#{t}\n1!\n"));
    s
}

#[test]
fn import_vcd_spi_mode_1_samples_falling_edge() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        logic_capture_toml(None)
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let vcd_path = dir.path().join("mode1.vcd");
    std::fs::write(&vcd_path, spi_mode1_vcd(0xA5)).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "anchor_ns": 0,
                "time_offset_ns": 1_000_000,
                "sample_rate_hz": 1_000_000.0,
                "channels": "D0=CS,D1=SCLK,D2=MOSI",
                "spi_mode": 1
            }),
        )
        .unwrap();
    assert_eq!(res["spi_words"], json!(1), "{res}");
    let rows = rt
        .sql(
            "SELECT summary FROM protocol_frames WHERE protocol='spi' ORDER BY id DESC LIMIT 1",
            10,
        )
        .unwrap();
    assert!(
        rows.rows[0][0].as_str().unwrap().contains("MOSI=0xA5"),
        "{rows:?}"
    );

    // Mode 0 samples the rising edge (old bit) -> shifted 0x52, proving the
    // spi_mode argument actually selects the sampling edge.
    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "anchor_ns": 0,
                "time_offset_ns": 1_000_000,
                "sample_rate_hz": 1_000_000.0,
                "channels": "D0=CS,D1=SCLK,D2=MOSI",
                "spi_mode": 0
            }),
        )
        .unwrap();
    assert_eq!(res["spi_words"], json!(1), "{res}");
    let rows = rt
        .sql(
            "SELECT summary FROM protocol_frames WHERE protocol='spi' ORDER BY id DESC LIMIT 1",
            10,
        )
        .unwrap();
    assert!(
        rows.rows[0][0].as_str().unwrap().contains("MOSI=0x52"),
        "{rows:?}"
    );
    rt.shutdown();
}

#[test]
fn export_streams_over_64kb_via_control_and_cli() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    {
        let spt = storage::spt_dir_for_workspace(&ws);
        let store = storage::SptStore::open(&spt, storage::SptConfig::default()).unwrap();
        let mut samples = Vec::new();
        for i in 0..5000i64 {
            samples.push(core_model::SamplePoint {
                endpoint_id: core_model::EndpointId("dev.uart".into()),
                channel_id: "ch0".into(),
                ts_ns: i * 1_000_000,
                value: i as f64,
                flags: 0,
            });
        }
        store.append_samples(&samples).unwrap();
        store.flush().unwrap();
        store
            .meta()
            .insert_protocol_frame("dev", "spi", 123, "SPI MOSI=0xA5", "a55a", "[]")
            .unwrap();
    }

    let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
    let csv_path = dir.path().join("samples.csv");
    let res = rt
        .control(
            "export",
            None,
            json!({
                "table": "samples",
                "format": "csv",
                "path": csv_path.to_str().unwrap()
            }),
        )
        .unwrap();
    assert_eq!(res["rows"], json!(5000), "{res}");
    assert!(res["bytes"].as_u64().unwrap() > 64 * 1024, "{res}");
    assert_eq!(res["truncated"], json!(false), "{res}");
    let bytes = std::fs::metadata(&csv_path).unwrap().len();
    assert!(bytes > 64 * 1024, "{bytes}");
    assert_eq!(std::fs::read_to_string(&csv_path).unwrap().lines().count(), 5001);

    let jsonl_path = dir.path().join("frames.jsonl");
    let res = rt
        .control(
            "export",
            None,
            json!({
                "table": "frames",
                "format": "jsonl",
                "path": jsonl_path.to_str().unwrap()
            }),
        )
        .unwrap();
    assert_eq!(res["rows"], json!(1), "{res}");
    let txt = std::fs::read_to_string(&jsonl_path).unwrap();
    assert!(txt.contains("\"protocol\":\"spi\""), "{txt}");
    rt.shutdown();

    // CLI `emb export` through a running daemon.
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
    let cli_csv = dir.path().join("cli.csv");
    let out = run_emb(
        &[
            "export",
            "--table",
            "samples",
            "--format",
            "csv",
            "--out",
            cli_csv.to_str().unwrap(),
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
    assert_eq!(v["rows"], json!(5000), "{v}");
    assert!(std::fs::metadata(&cli_csv).unwrap().len() > 64 * 1024);
    let _ = child.kill();
    let _ = child.wait();
}

/// Build a VCD containing a UART TX text stream on D0 plus PA2 SYNC pulses on
/// D1. `offset_us`/`scale` map MCU microseconds onto VCD nanoseconds.
fn uart_and_sync_vcd(
    text: &str,
    offset_us: f64,
    scale: f64,
    anchors: &[(u32, u64)],
) -> String {
    // UART 8N1 at 115200 baud, LSB-first, idle high.
    let bit_ns = 1e9 / 115200.0;
    let mut tx: Vec<(i64, u8)> = Vec::new();
    let mut t = 1000.0f64;
    for ch in text.bytes() {
        let mut bits: Vec<u8> = vec![0]; // start bit
        for b in 0..8 {
            bits.push((ch >> b) & 1);
        }
        bits.push(1); // stop bit
        for b in bits {
            tx.push((t.round() as i64, b));
            t += bit_ns;
        }
    }
    let mut vcd = String::from(
        "$timescale 1 ns $end\n$scope module top $end\n$var wire 1 ! TXD $end\n$var wire 1 \" SYNC $end\n$upscope $end\n$enddefinitions $end\n#0\n1!\n0\"\n",
    );
    let mut events: Vec<(i64, char, u8)> = Vec::new();
    for &(ts, v) in &tx {
        events.push((ts, '!', v));
    }
    for (seq, mcu_us) in anchors {
        let rise = ((*mcu_us as f64 - offset_us) / scale * 1000.0).round() as i64;
        let width = if seq % 4 == 0 { 20_000 } else { 5_000 };
        events.push((rise, '"', 1));
        events.push((rise + width, '"', 0));
    }
    events.sort_by_key(|e| e.0);
    for (ts, id, v) in events {
        vcd.push_str(&format!("#{ts}\n{v}{id}\n"));
    }
    vcd
}

#[test]
fn hw_sync_prefers_capture_embedded_uart_anchors_over_stale_ring_anchors() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string()),
        "\n[logic_capture]\nbackend = \"sigrok-cli\"\ndriver = \"fx2lafw\"\nsample_rate_hz = 4000000\nchannels = \"D0=TXD,D1=SYNC\"\nduration_ms = 40\n"
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    // Stale anchors from an earlier session/boot with irregular cadence: pairing
    // the capture's SYNC pulses against these inflates the OLS residual.
    let mut stale_lines = String::new();
    for s in 0..8u32 {
        let jitter = if s % 2 == 1 { 8_000 } else { 0 };
        stale_lines.push_str(&format!(
            "@SYNC seq={} us={}\n",
            s,
            1_000_000u64 + s as u64 * 200_000 + jitter
        ));
    }
    pty.write_master(stale_lines.as_bytes()).unwrap();
    assert!(wait_until(Duration::from_secs(3), || rt.sync_anchors().len() >= 8));

    // Fresh anchors embedded in the same capture's UART TX stream, regular
    // 200 ms cadence in a much later MCU boot range.
    let fs = 4_000_000.0f64;
    let offset_us = 49_000_000.0f64;
    let scale = 1.0 + 20e-6;
    let anchors: Vec<(u32, u64)> = (100..108u32)
        .map(|s| (s, 50_000_000 + (s - 100) as u64 * 200_000))
        .collect();
    let mut text = String::new();
    for (seq, us) in &anchors {
        text.push_str(&format!("@SYNC seq={seq} us={us}\r\n"));
    }
    let vcd_path = dir.path().join("capture.vcd");
    std::fs::write(&vcd_path, uart_and_sync_vcd(&text, offset_us, scale, &anchors)).unwrap();

    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "sample_rate_hz": fs,
                "time_offset_ns": 0,
                "channels": "D0=TXD,D1=SYNC"
            }),
        )
        .expect("import vcd");
    let sync = &res["sync"];
    assert_eq!(sync["mode"], json!("sync_hw"), "{res}");
    assert!(sync["residual_us"].as_f64().unwrap() < 1.0, "{res}");
    let matched = sync["matched_anchors"].as_u64().unwrap();
    assert!(matched >= 4, "matched {matched}: {res}");
    let ch_offset = sync["offset_us"].as_f64().unwrap();
    assert!((ch_offset - offset_us).abs() < 5.0, "offset {ch_offset}: {res}");

    // Fresh anchors from the capture are also persisted for later offline use.
    let n = rt.sql("SELECT count(*) AS n FROM sync_anchors", 10).unwrap();
    assert!(n.rows[0][0].as_i64().unwrap() >= 16, "{n:?}");
    rt.shutdown();
}

/// VCD with self-describing PA2 SYNC frames only (no UART TX channel):
/// 40 us preamble + 32 bits (LSB first) encoded as 5 us (0) / 20 us (1)
/// pulses separated by 20 us low gaps. Each entry is (time_us, mcu_us): the
/// edge time in the capture vs the MCU microsecond value carried by the frame.
fn self_describing_sync_vcd(frames_us: &[(u64, u64)]) -> String {
    let mut vcd = String::from(
        "$timescale 1 us $end\n$scope module top $end\n$var wire 1 ! SYNC $end\n$upscope $end\n$enddefinitions $end\n#0\n0!\n",
    );
    let mut events: Vec<(i64, u8)> = Vec::new();
    for &(time_us, mcu_us) in frames_us {
        let mut t = time_us as i64;
        events.push((t, 1));
        events.push((t + 40, 0));
        t += 60;
        for b in 0..32u32 {
            let w = if (mcu_us >> b) & 1 == 1 { 20 } else { 5 };
            events.push((t, 1));
            events.push((t + w, 0));
            t += w + 20;
        }
    }
    events.sort_by_key(|e| e.0);
    for (ts, v) in events {
        vcd.push_str(&format!("#{ts}\n{v}!\n"));
    }
    vcd
}

#[test]
fn hw_sync_works_from_self_describing_sync_line_without_uart_tx() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", &pty.slave_path_string())
    );
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, toml).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    // Two frames, 200 ms apart, encoded directly on SYNC. No UART TX channel in
    // the capture at all — hardware sync must stand on the SYNC wire alone.
    let fs = 24_000_000.0f64;
    let base_us = 3_000_000_000u64;
    let frames = [
        (10_000u64, base_us & 0xFFFF_FFFF),
        (210_000u64, (base_us + 200_000) & 0xFFFF_FFFF),
    ];
    let vcd_path = dir.path().join("selfsync.vcd");
    std::fs::write(&vcd_path, self_describing_sync_vcd(&frames)).unwrap();

    let res = rt
        .control(
            "import_vcd",
            Some("dev"),
            json!({
                "path": vcd_path.to_str().unwrap(),
                "sample_rate_hz": fs,
                "time_offset_ns": 0,
                "channels": "D0=SYNC"
            }),
        )
        .expect("import self-describing sync vcd");
    let sync = &res["sync"];
    assert_eq!(sync["mode"], json!("sync_hw"), "{res}");
    assert!(sync["residual_us"].as_f64().unwrap() < 1.0, "{res}");
    assert!(sync["matched_anchors"].as_u64().unwrap() >= 2, "{res}");
    let scale = sync["time_scale_us_per_sample"].as_f64().unwrap();
    assert!((scale - 1e6 / fs).abs() < 1e-9, "scale {scale}: {res}");
    // Sample 0 (capture time 0) corresponds to MCU us 3_000_000_000 - 10_000
    // because the first frame rises at capture time 10 ms (within 1 us).
    let offset = sync["offset_us"].as_f64().unwrap();
    assert!(
        (offset - (3_000_000_000.0 - 10_000.0)).abs() < 1.0,
        "offset {offset}: {res}"
    );
    rt.shutdown();
}
