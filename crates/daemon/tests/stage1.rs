use core_model::{ActualState, AdminIntent, ErrorCode, OBSERVE_MAX_BYTES};
use daemon::core::DaemonCore;
use daemon::engine::WorkspaceRuntime;
use daemon::ipc::{send_request, spawn_server};
use daemon::mcp;
use daemon::rpc::{ActParams, GrantSpec, RpcEnvelope};
use pipeline::JUSTFLOAT_TAIL;
use serde_json::{json, Value};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use transport::probe::{MockProbeBackend, ProbeBackend};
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

fn jf(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&JUSTFLOAT_TAIL);
    out
}

fn write_workspace(dir: &Path, content: &str) -> PathBuf {
    let path = dir.join("workspace.toml");
    std::fs::write(&path, content).unwrap();
    path
}

fn uart_device_toml(id: &str, alias: &str, note: &str, pty: &str) -> String {
    format!(
        r#"
[[device]]
id = "{id}"
alias = "{alias}"
note = "{note}"
bind = {{ path = "{pty}" }}

[[device.ports]]
port_id = "uart"
kind = "uart"
baud = 115200
parser = "raw_text"
framing = {{ mode = "idle_timeout", idle_ms = 20 }}
dtr_init = "low"
rts_init = "low"
"#
    )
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

fn build_elf(path: &Path, pad_bytes: usize) {
    use object::write::{Object as WriteObject, Symbol, SymbolSection};
    use object::{Architecture, BinaryFormat, Endianness, SymbolFlags, SymbolKind, SymbolScope};
    let mut obj = WriteObject::new(BinaryFormat::Elf, Architecture::Arm, Endianness::Little);
    let section = obj.add_section(Vec::new(), b".data".to_vec(), object::SectionKind::Data);
    let add = |obj: &mut WriteObject, name: &str, size: u64| {
        let id = obj.add_symbol(Symbol {
            name: name.as_bytes().to_vec(),
            value: 0,
            size: 0,
            kind: SymbolKind::Data,
            scope: SymbolScope::Linkage,
            weak: false,
            section: SymbolSection::Undefined,
            flags: SymbolFlags::None,
        });
        let data = vec![0u8; size as usize];
        obj.add_symbol_data(id, section, &data, 4);
    };
    if pad_bytes > 0 {
        add(&mut obj, "padding", pad_bytes as u64);
    }
    add(&mut obj, "g_adc_raw", 4);
    add(&mut obj, "g_curr_q", 4);
    std::fs::write(path, obj.write().expect("write ELF")).unwrap();
}

#[test]
fn pty_concurrent_streams_observe_quality_and_budget() {
    let dir = tempfile::tempdir().unwrap();
    let pty1 = PtyPair::new().unwrap();
    let pty2 = PtyPair::new().unwrap();
    let pty3 = PtyPair::new().unwrap();
    let mut toml = recording_header().to_string();
    toml.push_str(&uart_device_toml(
        "dev1",
        "MCU One",
        "board one",
        &pty1.slave_path_string(),
    ));
    toml.push_str(&uart_device_toml(
        "dev2",
        "MCU Two",
        "board two",
        &pty2.slave_path_string(),
    ));
    toml.push_str(&format!(
        r#"
[[device]]
id = "mcu_b"
alias = "JustFloat MCU"
note = "rtt board"
bind = {{ path = "{path}" }}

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
"#,
        path = pty3.slave_path_string()
    ));
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev1.uart", "dev2.uart", "mcu_b.rtt"]);

    let p1 = Arc::new(pty1);
    let p2 = Arc::new(pty2);
    let p3 = Arc::new(pty3);

    let mut writers = Vec::new();
    {
        let p = p1.clone();
        writers.push(std::thread::spawn(move || {
            for i in 0..120 {
                let line = format!("heartbeat seq={i} ok\n");
                p.write_master(line.as_bytes()).unwrap();
                if i % 20 == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            p.write_master(b"ERR: SPI timeout\nSPIKE: +2.4V\nboot done\n")
                .unwrap();
        }));
    }
    {
        let p = p2.clone();
        writers.push(std::thread::spawn(move || {
            for i in 0..120 {
                p.write_master(format!("status ok {i}\n").as_bytes()).unwrap();
                if i % 20 == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            p.write_master(b"ERROR: sensor missing\n").unwrap();
        }));
    }
    {
        let p = p3.clone();
        writers.push(std::thread::spawn(move || {
            // Dirty frames (wrong length, NaN) mixed with valid frames.
            p.write_master(&jf(&[1.0, 2.0, 3.0])).unwrap();
            p.write_master(&jf(&[f32::NAN, 1.0])).unwrap();
            for i in 0..120 {
                p.write_master(&jf(&[i as f32, -(i as f32)])).unwrap();
                if i % 10 == 0 {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }));
    }
    for w in writers {
        w.join().unwrap();
    }

    assert!(
        wait_until(Duration::from_secs(3), || {
            rt.sample_count("mcu_b.rtt", "g_adc_raw") >= 100
                && rt
                    .ring_logs_for_device("dev1", i64::MAX / 2, i64::MAX / 2)
                    .len()
                    >= 100
        }),
        "streams did not arrive: samples={} logs={}",
        rt.sample_count("mcu_b.rtt", "g_adc_raw"),
        rt.ring_logs_for_device("dev1", i64::MAX / 2, i64::MAX / 2).len()
    );

    let q = rt.sampling_quality("mcu_b.rtt").unwrap();
    assert!(!q.is_uniform, "JustFloat must never be marked uniform");
    assert_eq!(q.nominal_hz, Some(1000.0));
    assert!(q.effective_hz > 0.0, "effective_hz={}", q.effective_hz);
    assert!(q.jitter_p95_us >= 0.0);
    let codes: Vec<&str> = q.warnings.iter().map(|w| w.reason_code.as_str()).collect();
    assert!(codes.contains(&"NON_UNIFORM_STREAM"), "{codes:?}");
    assert!(codes.contains(&"DIRTY_FRAME_DROPPED"), "{codes:?}");
    assert!(rt.sample_count("mcu_b.rtt", "g_adc_raw") >= 100);

    let summary = rt.observe(None, 10.0);
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(
        encoded.len() <= OBSERVE_MAX_BYTES,
        "observe summary {} bytes > {}",
        encoded.len(),
        OBSERVE_MAX_BYTES
    );
    assert_eq!(summary.devices.len(), 3);
    assert_eq!(summary.focus_window, "last 10.0s");
    assert!(summary.state_rev > 0);
    let dev1 = summary
        .devices
        .iter()
        .find(|d| d.device_id == "dev1")
        .unwrap();
    assert!(
        dev1.logs.iter().any(|l| l.contains("[x120] heartbeat seq=# ok")),
        "heartbeats not folded: {:?}",
        dev1.logs
    );
    assert!(dev1.anomalies.iter().any(|a| a.contains("ERR: SPI timeout")));
    assert!(dev1.anomalies.iter().any(|a| a.contains("SPIKE: +2.4V")));
    let dev2 = summary
        .devices
        .iter()
        .find(|d| d.device_id == "dev2")
        .unwrap();
    assert!(dev2.anomalies.iter().any(|a| a.contains("ERROR: sensor missing")));
    let mcu_b = summary
        .devices
        .iter()
        .find(|d| d.device_id == "mcu_b")
        .unwrap();
    assert!(
        mcu_b
            .anomalies
            .iter()
            .any(|a| a.contains("QUALITY mcu_b.rtt: DIRTY_FRAME_DROPPED")),
        "{:?}",
        mcu_b.anomalies
    );
    rt.shutdown();
}

#[test]
fn microlink_repl_prompt_sends_init_preset() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        r#"{header}
[[device]]
id = "ml"
alias = "MicroLink"
bind = {{ path = "{path}" }}

[[device.ports]]
port_id = "repl"
kind = "microlink_repl"
auto_init_mode = "vofa_watch"
parser = "vofa_justfloat"
nominal_hz = 1000.0
channels = 2
watch_symbols = [
  {{ name = "g_adc_raw", type = "f32" }},
  {{ name = "g_curr_q", type = "f32" }},
]
"#,
        header = recording_header(),
        path = pty.slave_path_string()
    );
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["ml.repl"]);

    // On connect the worker should send a bare newline to wake the MicroPython
    // REPL prompt without requiring manual `emb act tx`.
    let wake = pty.read_master_until(b"\n", Duration::from_secs(1));
    assert!(
        wake.contains(&b'\n'),
        "microlink_repl should send a wake newline on connect: {wake:?}"
    );

    pty.write_master(b"boot...\r\n>>> ").unwrap();
    let out = pty.read_master_until(b"vofa.send(g_adc_raw,g_curr_q)", Duration::from_secs(2));
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("RTTView.start()") && text.contains("vofa.send(g_adc_raw,g_curr_q)"),
        "microlink init commands missing: {text:?}"
    );

    // Sampling still decodes frames after the REPL prompt. The prompt bytes
    // themselves are dirty JustFloat garbage, so the first tail-bounded frame is
    // dropped and the next clean frame decodes.
    pty.write_master(&jf(&[1.5, -2.5])).unwrap();
    pty.write_master(&jf(&[2.5, -3.5])).unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        rt.sample_count("ml.repl", "g_adc_raw") >= 1
    }));
    rt.shutdown();
}

#[test]
fn flash_long_transaction_blocks_reads_hot_reloads_elf_and_reinits_microlink() {
    let dir = tempfile::tempdir().unwrap();
    build_elf(&dir.path().join("old.elf"), 0);
    build_elf(&dir.path().join("new.elf"), 16);
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        r#"{header}
[[device]]
id = "dev"
alias = "Flash MCU"
note = "probe test"
elf_path = "./old.elf"
bind = {{ path = "{path}" }}

[[device.ports]]
port_id = "rtt"
kind = "rtt_swd"
parser = "vofa_justfloat"
nominal_hz = 1000.0
channels = 2

[[device.ports]]
port_id = "repl"
kind = "microlink_repl"
auto_init_mode = "vofa_watch"
parser = "vofa_justfloat"
channels = 2
path = "{path}"
watch_symbols = [
  {{ name = "g_adc_raw", type = "f32" }},
  {{ name = "g_curr_q", type = "f32" }},
]
"#,
        header = recording_header(),
        path = pty.slave_path_string()
    );
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws).unwrap();
    let mock = Arc::new(MockProbeBackend::with_flash_delay(Duration::from_millis(120)));
    let backend: Arc<dyn ProbeBackend> = mock.clone();
    rt.register_probe_backend("dev", backend);
    wait_connected(&rt, &["dev.rtt", "dev.repl"]);

    let initial_watches = rt.resolved_watches("dev");
    assert_eq!(initial_watches.len(), 2, "initial ELF symbols must resolve");
    let initial_addr = initial_watches[0].address;

    mock.push_rtt(&jf(&[1.0, 2.0]));
    assert!(wait_until(Duration::from_secs(2), || {
        rt.sample_count("dev.rtt", "ch0") >= 1
    }));

    let params = ActParams {
        device_id: "dev".into(),
        action: "flash".into(),
        elf_path: Some("./new.elf".into()),
        grants: vec![GrantSpec {
            kind: "flash".into(),
            device_id: "dev".into(),
        }],
        ..Default::default()
    };
    let rt_act = rt.clone();
    let act_handle = std::thread::spawn(move || rt_act.act(params));

    let arbiter = rt.probe_arbiter("dev");
    assert!(
        wait_until(Duration::from_secs(2), || arbiter.is_exclusive()),
        "flash never acquired exclusive probe lock"
    );
    assert!(
        wait_until(Duration::from_secs(1), || {
            rt.state_snapshot()
                .ports
                .iter()
                .any(|p| p.endpoint_id.0 == "dev.rtt" && p.actual_state == ActualState::SuspendedByFlash)
        }),
        "port state not SuspendedByFlash during flash"
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let a2 = arbiter.clone();
    let t0 = Instant::now();
    let reader = std::thread::spawn(move || {
        let _guard = a2.begin_read();
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(Duration::from_millis(30)).is_err(),
        "RTT reader must block while flash exclusive guard is held"
    );
    let result = act_handle.join().unwrap().expect("flash act succeeds");
    reader.join().unwrap();
    let blocked_for = t0.elapsed();
    assert!(
        blocked_for >= Duration::from_millis(40),
        "reader was not blocked for the flash window: {blocked_for:?}"
    );

    assert_eq!(result.action, "flash");
    assert!(result.before.is_object() && result.after.is_object());
    assert_eq!(result.after["flash"]["verified"], json!(true));
    assert_eq!(result.after["symbols_reloaded"], json!(true));
    assert_eq!(result.after["symbol_count"], json!(2));
    assert!(result.after["gaps_recorded"].as_u64().unwrap() >= 2);
    let cmds = result.after["microlink_reinit_commands"]
        .as_array()
        .unwrap();
    assert!(cmds.iter().any(|c| c == "RTTView.start()"), "{cmds:?}");
    assert!(
        cmds.iter().any(|c| c == "vofa.send(g_adc_raw,g_curr_q)"),
        "{cmds:?}"
    );
    assert_eq!(mock.flash_calls(), 1);
    assert!(mock
        .last_flash_path()
        .unwrap()
        .ends_with("new.elf"));

    let new_watches = rt.resolved_watches("dev");
    assert_eq!(new_watches.len(), 2);
    assert_ne!(
        new_watches[0].address, initial_addr,
        "ELF hot reload must update watch symbol addresses"
    );
    assert!(wait_connected_check(&rt, &["dev.rtt", "dev.repl"]));
    let gaps = rt.ring_gaps();
    assert!(gaps
        .iter()
        .any(|g| g.endpoint_id == "dev.rtt" && g.reason == "flash"));
    assert!(gaps
        .iter()
        .any(|g| g.endpoint_id == "dev.repl" && g.reason == "flash"));
    assert_eq!(arbiter.gaps().len(), 1);

    let out = pty.read_master_until(b"vofa.send(g_adc_raw,g_curr_q)", Duration::from_secs(2));
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("RTTView.start()") && text.contains("vofa.send(g_adc_raw,g_curr_q)"),
        "microlink reinit after flash missing: {text:?}"
    );

    // Failed flash restores port state and still records a gap.
    mock.fail_next_flash();
    let params_fail = ActParams {
        device_id: "dev".into(),
        action: "flash".into(),
        elf_path: Some("./new.elf".into()),
        grants: vec![GrantSpec {
            kind: "flash".into(),
            device_id: "dev".into(),
        }],
        ..Default::default()
    };
    let err = rt.act(params_fail).unwrap_err();
    assert_eq!(err.code, ErrorCode::ProbeBusy);
    assert_eq!(mock.flash_calls(), 2);
    assert!(wait_connected_check(&rt, &["dev.rtt", "dev.repl"]));
    assert_eq!(arbiter.gaps().len(), 2);
    rt.shutdown();
}

fn wait_connected_check(rt: &WorkspaceRuntime, endpoints: &[&str]) -> bool {
    wait_until(Duration::from_secs(2), || {
        let snap = rt.state_snapshot();
        endpoints.iter().all(|ep| {
            snap.ports
                .iter()
                .any(|p| p.endpoint_id.0 == *ep && p.actual_state == ActualState::Connected)
        })
    })
}

#[test]
fn headless_grants_workspace_routing_and_human_precedence() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let pty_a = PtyPair::new().unwrap();
    let pty_b = PtyPair::new().unwrap();
    let ws_a = write_workspace(
        dir_a.path(),
        &format!(
            "{}{}",
            recording_header(),
            uart_device_toml("dev", "MCU A", "a", &pty_a.slave_path_string())
        ),
    );
    let ws_b = write_workspace(
        dir_b.path(),
        &format!(
            "{}{}",
            recording_header(),
            uart_device_toml("dev", "MCU B", "b", &pty_b.slave_path_string())
        ),
    );

    let core = DaemonCore::new();
    let rt_a = core.get_or_open_runtime(&ws_a).unwrap();
    wait_connected(&rt_a, &["dev.uart"]);

    // Zero-arg observe through IPC dispatch (explicit workspace).
    let resp = core.handle(RpcEnvelope::new(
        "observe",
        Some(ws_a.to_string_lossy().into_owned()),
        json!({}),
    ));
    assert!(resp.ok, "{:?}", resp.error);
    assert_eq!(core.active_workspace().unwrap(), std::fs::canonicalize(&ws_a).unwrap());

    // Missing explicit workspace never falls back to active workspace.
    let missing = dir_a.path().join("does-not-exist");
    let resp = core.handle(RpcEnvelope::new(
        "observe",
        Some(missing.to_string_lossy().into_owned()),
        json!({}),
    ));
    assert!(!resp.ok);
    assert_eq!(resp.error.unwrap().code, ErrorCode::WorkspaceNotFound);
    assert_eq!(
        core.active_workspace().unwrap(),
        std::fs::canonicalize(&ws_a).unwrap(),
        "active workspace must not change on failed explicit route"
    );

    // Switching to B is smooth; A's runtime stays cached.
    let resp = core.handle(RpcEnvelope::new(
        "observe",
        Some(ws_b.to_string_lossy().into_owned()),
        json!({}),
    ));
    assert!(resp.ok, "{:?}", resp.error);
    assert_eq!(core.active_workspace().unwrap(), std::fs::canonicalize(&ws_b).unwrap());

    // Headless write without grants returns GRANT_REQUIRED immediately.
    let err = rt_a
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("hi".into()),
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::GrantRequired);
    assert!(err.recovery_hint.contains("--grant-tx=dev"), "{}", err.recovery_hint);

    let err = rt_a
        .act(ActParams {
            device_id: "dev".into(),
            action: "flash".into(),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::GrantRequired);
    assert!(
        err.recovery_hint.contains("--grant-flash=dev"),
        "tx grant must not satisfy flash: {}",
        err.recovery_hint
    );

    // Human lock takes precedence over valid grants.
    rt_a.set_human_lock(true);
    let err = rt_a
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("hi".into()),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::LockedByHuman);
    rt_a.set_human_lock(false);

    // PausedByHuman blocks AI even with a grant.
    rt_a.set_port_admin_intent("dev.uart", AdminIntent::PausedByHuman);
    let err = rt_a
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("hi".into()),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::PausedByHuman);
    rt_a.set_port_admin_intent("dev.uart", AdminIntent::Auto);

    // Valid grant succeeds and returns before/after summaries.
    let res = rt_a
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("hi".into()),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.action, "tx");
    assert!(res.before.is_object());
    assert_eq!(res.after["bytes_sent"], json!(2));
    assert!(res.after["state_rev"].as_u64().unwrap() >= res.before["state_rev"].as_u64().unwrap());

    core.shutdown_all();
}

#[test]
fn control_actions_apply_config_update_note_and_annotations() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "MCU", "old note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    let rev_before = rt.state_snapshot().state_rev;

    // update_note persists to workspace.toml and is visible in observe.
    let res = rt
        .control("update_note", Some("dev"), json!({"note": "new note"}))
        .unwrap();
    assert_eq!(res["note"], json!("new note"));
    let on_disk = std::fs::read_to_string(&ws).unwrap();
    assert!(on_disk.contains("new note"), "workspace.toml not persisted");
    assert!(rt.state_snapshot().state_rev > rev_before);
    let obs = rt.observe(None, 10.0);
    assert_eq!(obs.devices[0].note.as_deref(), Some("new note"));

    // add_annotation makes observe focus that window with the label.
    let ann = rt
        .control(
            "add_annotation",
            None,
            json!({
                "device_id": "dev",
                "start_ts_ns": 0,
                "end_ts_ns": 1_000_000_000,
                "label": "spike window"
            }),
        )
        .unwrap();
    assert_eq!(ann["annotation_id"], json!("ann-1"));
    let obs = rt.observe(None, 10.0);
    assert!(
        obs.focus_window.contains("annotation:ann-1"),
        "focus_window={}",
        obs.focus_window
    );
    assert!(obs.devices[0]
        .anomalies
        .iter()
        .any(|a| a.contains("ANNOTATION: spike window")));

    // bench_act with ref_annotation_id marks it processed.
    let res = rt
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("x".into()),
            ref_annotation_id: Some("ann-1".into()),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.after["annotation_processed"], json!(true));
    let obs = rt.observe(None, 10.0);
    assert_eq!(obs.focus_window, "last 10.0s");

    // apply_config adds a device without restarting unchanged workers.
    let pty2 = PtyPair::new().unwrap();
    let mut new_toml = toml.clone();
    new_toml.push_str(&uart_device_toml(
        "dev2",
        "MCU 2",
        "second",
        &pty2.slave_path_string(),
    ));
    let applied = rt
        .control("apply_config", None, json!({"config_toml": new_toml}))
        .unwrap();
    assert_eq!(applied["kept"], json!(["dev.uart"]));
    assert_eq!(applied["started"], json!(["dev2.uart"]));
    assert_eq!(applied["stopped"], json!([]));
    wait_connected(&rt, &["dev2.uart"]);
    pty2.write_master(b"hello dev2\n").unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        rt.ring_logs_for_device("dev2", i64::MAX / 2, i64::MAX / 2)
            .iter()
            .any(|l| l.text.contains("hello dev2"))
    }));
    // Existing worker kept streaming.
    pty.write_master(b"still alive\n").unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        rt.ring_logs_for_device("dev", i64::MAX / 2, i64::MAX / 2)
            .iter()
            .any(|l| l.text.contains("still alive"))
    }));

    // Removing dev2 stops its worker and removes state.
    let applied = rt
        .control("apply_config", None, json!({"config_toml": toml.clone()}))
        .unwrap();
    assert_eq!(applied["stopped"], json!(["dev2.uart"]));
    assert!(applied["kept"].as_array().unwrap().iter().any(|v| v == "dev.uart"));
    assert!(rt
        .state_snapshot()
        .ports
        .iter()
        .all(|p| p.endpoint_id.0 != "dev2.uart"));

    // scan works; import_vcd reports a structured error for a missing file.
    let scan = rt.control("scan", None, json!({})).unwrap();
    assert!(scan["devices"].is_array());
    let err = rt.control("import_vcd", None, json!({"path": "x.vcd"})).unwrap_err();
    assert_eq!(err.code, ErrorCode::ProbeBusy);
    assert!(err.detail.contains("cannot read"));

    // Invalid config is rejected without changing current config.
    let err = rt
        .control("apply_config", None, json!({"config_toml": "not = [valid"}))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::WorkspaceNotFound);
    assert_eq!(rt.observe(None, 10.0).devices.len(), 1);
    rt.shutdown();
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
fn cli_end_to_end_and_workspace_not_found_gate() {
    let dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("embd.sock");
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "CLI MCU", "cli note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);

    // Cold-start `emb ctl scan` works even before the daemon is running.
    let out = run_emb(&["ctl", "scan"], dir.path(), &socket);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let local_scan: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(local_scan["devices"].is_array());

    let mut child = Command::new(env!("CARGO_BIN_EXE_embd"))
        .arg("--socket")
        .arg(&socket)
        .arg("--workspace")
        .arg(&ws)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || socket.exists()),
        "embd did not create socket"
    );

    // observe from workspace cwd.
    let out = run_emb(&["observe"], dir.path(), &socket);
    assert!(out.status.success(), "stderr={}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["devices"].is_array());
    assert_eq!(v["devices"][0]["device_id"], json!("dev"));

    // act without grants -> headless GRANT_REQUIRED.
    let out = run_emb(
        &["act", "--device-id", "dev", "--action", "tx", "--payload", "hi"],
        dir.path(),
        &socket,
    );
    assert!(!out.status.success());
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("GRANT_REQUIRED"));
    assert!(err["recovery_hint"].as_str().unwrap().contains("--grant-tx=dev"));

    // act with explicit --grant-tx succeeds with before/after summary.
    let out = run_emb(
        &[
            "act",
            "--device-id",
            "dev",
            "--action",
            "tx",
            "--payload",
            "hi",
            "--grant-tx=dev",
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["before"].is_object() && v["after"].is_object());
    assert_eq!(v["after"]["bytes_sent"], json!(2));
    let got = pty.read_master_until(b"hi", Duration::from_secs(2));
    assert!(String::from_utf8_lossy(&got).contains("hi"));

    // ctl update-note persists through the daemon.
    let out = run_emb(
        &[
            "ctl",
            "update-note",
            "--device-id",
            "dev",
            "--note",
            "updated via cli",
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    assert!(std::fs::read_to_string(&ws).unwrap().contains("updated via cli"));

    // ctl apply-config persists a full replacement config through the daemon.
    let applied_toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "CLI MCU", "applied via cli", &pty.slave_path_string())
    );
    let applied_file = dir.path().join("applied.toml");
    std::fs::write(&applied_file, &applied_toml).unwrap();
    let out = run_emb(
        &[
            "ctl",
            "apply-config",
            "--file",
            applied_file.to_str().unwrap(),
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    assert!(std::fs::read_to_string(&ws).unwrap().contains("applied via cli"));
    let out = run_emb(&["observe"], dir.path(), &socket);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["devices"][0]["note"], json!("applied via cli"));

    // ctl add-annotation then observe focuses it.
    let out = run_emb(
        &[
            "ctl",
            "add-annotation",
            "--device-id",
            "dev",
            "--label",
            "cli window",
            "--start-ts",
            "0",
            "--end-ts",
            "1000000000",
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let out = run_emb(&["observe"], dir.path(), &socket);
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["focus_window"]
        .as_str()
        .unwrap()
        .contains("annotation:ann-1"));

    // ctl scan works without needing an existing workspace.
    let out = run_emb(&["ctl", "scan"], other_dir.path(), &socket);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["devices"].is_array());

    // No workspace upward -> WORKSPACE_NOT_FOUND (exit 2, no silent fallback).
    let out = run_emb(&["observe"], other_dir.path(), &socket);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("WORKSPACE_NOT_FOUND"));
    assert!(err["recovery_hint"].as_str().unwrap().contains("--workspace"));

    // Explicit missing workspace also returns WORKSPACE_NOT_FOUND.
    let out = run_emb(
        &["observe", "--workspace", "/nonexistent/workspace.toml"],
        dir.path(),
        &socket,
    );
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("WORKSPACE_NOT_FOUND"));

    // doctor works standalone.
    let out = run_emb(&["doctor", "--json"], other_dir.path(), &socket);
    assert!(out.status.success());
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["checks"].is_array());

    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn ipc_socket_server_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "IPC MCU", "ipc note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);
    let socket = dir.path().join("ipc.sock");
    let core = DaemonCore::new();
    let handle = spawn_server(socket.clone(), core.clone()).unwrap();

    let resp = daemon::ipc::send_request(
        &socket,
        &RpcEnvelope::new(
            "observe",
            Some(ws.to_string_lossy().into_owned()),
            json!({}),
        ),
    )
    .unwrap();
    assert!(resp.ok, "{:?}", resp.error);
    let summary = resp.result.unwrap();
    assert_eq!(summary["devices"][0]["device_id"], json!("dev"));

    // Doctor works over IPC too.
    let resp = send_request(&socket, &RpcEnvelope::new("doctor", None, json!({}))).unwrap();
    assert!(resp.ok);
    assert!(resp.result.unwrap()["checks"].is_array());

    drop(handle);
    assert!(!socket.exists(), "server should remove socket on shutdown");
}

#[test]
fn mcp_stdio_tools_resources_instructions_and_grants() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "MCP MCU", "mcp note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);
    let core = DaemonCore::new();
    let ws_path = core
        .resolve_workspace(Some(ws.to_string_lossy().as_ref()))
        .unwrap();
    let rt = core.get_or_open_runtime(&ws_path).unwrap();
    wait_connected(&rt, &["dev.uart"]);

    let input = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"bench_observe","arguments":{}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"bench_act","arguments":{"device_id":"dev","action":"tx","payload":"hi"}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"bench_control","arguments":{"action":"scan"}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"resources/list"}),
        json!({"jsonrpc":"2.0","id":7,"method":"resources/read","params":{"uri":"embeddedbench://live-context"}}),
        json!({"jsonrpc":"2.0","id":8,"method":"no/such_method"}),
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
    assert_eq!(responses.len(), 8, "notification must not produce a response");
    assert_eq!(responses[0]["id"], json!(1));
    let instructions = responses[0]["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains("bench_observe"));
    assert!(instructions.len() <= 1536, "instructions {} bytes", instructions.len());
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], json!("embeddedbench"));

    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        vec![
            "bench_observe",
            "bench_act",
            "bench_spectrum",
            "bench_sql",
            "bench_control"
        ]
    );
    assert!(tools[0]["inputSchema"]["properties"]["focus"].is_object());

    // Zero-arg bench_observe returns an ObserveSummary under budget.
    assert_eq!(responses[2]["result"]["isError"], json!(false));
    let observe_text = responses[2]["result"]["content"][0]["text"].as_str().unwrap();
    let observe: Value = serde_json::from_str(observe_text).unwrap();
    assert!(observe["devices"].is_array());
    assert!(observe_text.len() <= OBSERVE_MAX_BYTES, "{} bytes", observe_text.len());
    assert!(responses[2]["result"]["structuredContent"]["devices"].is_array());

    // bench_act without grant returns structured GRANT_REQUIRED tool error.
    assert_eq!(responses[3]["result"]["isError"], json!(true));
    let err_text = responses[3]["result"]["content"][0]["text"].as_str().unwrap();
    let err: Value = serde_json::from_str(err_text).unwrap();
    assert_eq!(err["code"], json!("GRANT_REQUIRED"));

    // bench_control scan works.
    assert_eq!(responses[4]["result"]["isError"], json!(false));
    let scan_text = responses[4]["result"]["content"][0]["text"].as_str().unwrap();
    let scan: Value = serde_json::from_str(scan_text).unwrap();
    assert!(scan["devices"].is_array());

    // resources list/read.
    assert_eq!(
        responses[5]["result"]["resources"][0]["uri"],
        json!("embeddedbench://live-context")
    );
    let live = responses[6]["result"]["contents"][0]["text"].as_str().unwrap();
    assert!(live.contains("devices"));
    assert_eq!(responses[7]["error"]["code"], json!(-32601));

    // With a session grant, bench_act succeeds and returns before/after.
    let input2 = json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "bench_act",
            "arguments": {"device_id": "dev", "action": "tx", "payload": "hi"}
        }
    })
    .to_string()
        + "\n";
    let mut out2 = Vec::new();
    mcp::serve_stdio(
        Cursor::new(input2.into_bytes()),
        &mut out2,
        core.clone(),
        Some(ws_path.clone()),
        vec![GrantSpec {
            kind: "tx".into(),
            device_id: "dev".into(),
        }],
    )
    .unwrap();
    let resp: Value = serde_json::from_slice(&out2).unwrap();
    assert_eq!(resp["result"]["isError"], json!(false), "{resp}");
    let act_text = resp["result"]["content"][0]["text"].as_str().unwrap();
    let act: Value = serde_json::from_str(act_text).unwrap();
    assert!(act["before"].is_object() && act["after"].is_object());
    assert_eq!(act["after"]["bytes_sent"], json!(2));

    core.shutdown_all();
}

#[test]
fn docs_and_instructions_contracts() {
    let agents = include_str!("../../../AGENTS.md");
    assert!(agents.contains("emb observe"));
    assert!(agents.contains("sampling_quality"));
    assert!(agents.contains("--grant-tx"));
    assert!(agents.contains("WORKSPACE_NOT_FOUND"));
    let instructions = mcp::SERVER_INSTRUCTIONS;
    assert!(instructions.len() <= 1536, "instructions {} bytes", instructions.len());
    assert!(instructions.contains("bench_observe"));
    assert!(instructions.contains("GRANT_REQUIRED"));

    let report = daemon::doctor::run_doctor(None);
    let names: Vec<&str> = report.checks.iter().map(|c| c.name.as_str()).collect();
    for expected in [
        "serial_group",
        "cmsis_dap_udev",
        "libduckdb",
        "logic_capture_cli",
        "serial_devices",
    ] {
        assert!(names.contains(&expected), "{names:?}");
    }
    for check in &report.checks {
        if check.status != "ok" {
            assert!(check.fix_command.is_some(), "{} lacks fix command", check.name);
        }
    }
}

#[test]
fn release_reattach_and_reset_actions() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "Rel MCU", "rel note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws).unwrap();
    let mock = Arc::new(MockProbeBackend::with_flash_delay(Duration::from_millis(5)));
    let backend: Arc<dyn ProbeBackend> = mock.clone();
    rt.register_probe_backend("dev", backend);
    wait_connected(&rt, &["dev.uart"]);

    let grant_flash = vec![GrantSpec {
        kind: "flash".into(),
        device_id: "dev".into(),
    }];
    let res = rt
        .act(ActParams {
            device_id: "dev".into(),
            action: "release_probe".into(),
            grants: grant_flash.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.after["released"], json!(true));
    let snap = rt.state_snapshot();
    let port = snap.ports.iter().find(|p| p.endpoint_id.0 == "dev.uart").unwrap();
    assert_eq!(port.admin_intent, AdminIntent::ReleasedToExternal);
    assert_eq!(port.actual_state, ActualState::Offline);
    assert_eq!(mock.release_calls(), 1);

    // AI writes while released are rejected instead of silently hitting a closed port.
    let err = rt
        .act(ActParams {
            device_id: "dev".into(),
            action: "tx".into(),
            payload: Some("hi".into()),
            grants: vec![GrantSpec {
                kind: "tx".into(),
                device_id: "dev".into(),
            }],
            ..Default::default()
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ProbeBusy);
    assert!(err.recovery_hint.contains("reattach"));

    let res = rt
        .act(ActParams {
            device_id: "dev".into(),
            action: "reattach".into(),
            grants: grant_flash.clone(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.after["reattached"], json!(true));
    assert_eq!(mock.reattach_calls(), 1);
    assert!(wait_connected_check(&rt, &["dev.uart"]));

    let res = rt
        .act(ActParams {
            device_id: "dev".into(),
            action: "reset".into(),
            grants: grant_flash,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(res.after["reset"], json!(true));
    assert_eq!(mock.reset_calls(), 1);
    assert!(wait_connected_check(&rt, &["dev.uart"]));
    rt.shutdown();
}

#[test]
fn observe_budget_truncates_and_preserves_anomalies() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let toml = format!(
        "{}{}",
        recording_header(),
        uart_device_toml("dev", "Budget MCU", "budget note", &pty.slave_path_string())
    );
    let ws = write_workspace(dir.path(), &toml);
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt, &["dev.uart"]);
    let long_note = "long manual note ".repeat(80);
    rt.control("update_note", Some("dev"), json!({"note": long_note}))
        .unwrap();
    for i in 0..60 {
        pty.write_master(format!("regular log line {i} padding padding\n").as_bytes())
            .unwrap();
    }
    pty.write_master(b"ERR: SPI timeout\n").unwrap();
    assert!(wait_until(Duration::from_secs(2), || {
        rt.ring_logs_for_device("dev", i64::MAX / 2, i64::MAX / 2)
            .len()
            >= 50
    }));
    let summary = rt.observe(None, 10.0);
    let encoded = serde_json::to_vec(&summary).unwrap();
    assert!(encoded.len() <= OBSERVE_MAX_BYTES, "{} bytes", encoded.len());
    assert!(summary.truncated, "expected truncation for long note + logs");
    let dev = &summary.devices[0];
    assert!(dev.anomalies.iter().any(|a| a.contains("ERR: SPI timeout")));
    rt.shutdown();
}
