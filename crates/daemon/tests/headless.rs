use core_model::{ActualState, AdminIntent, ErrorCode};
use daemon::engine::WorkspaceRuntime;
use daemon::rpc::{ActParams, GrantSpec};
use serde_json::{json, Value};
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

fn workspace_toml(pty: &str) -> String {
    format!(
        r#"
[recording]
mode = "ring"
ram_ring_minutes = 5
ring_max_minutes = 30
ring_max_gb = 4.0
disk_free_floor_gb = 5.0

[[device]]
id = "dev"
alias = "Headless MCU"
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

fn wait_connected(rt: &WorkspaceRuntime) {
    let ok = wait_until(Duration::from_secs(3), || {
        rt.state_snapshot().ports.iter().any(|p| {
            p.endpoint_id.0 == "dev.uart" && p.actual_state == ActualState::Connected
        })
    });
    assert!(ok, "port did not connect: {:?}", rt.state_snapshot());
}

fn tx(rt: &WorkspaceRuntime) -> Result<daemon::rpc::ActResult, core_model::BenchError> {
    rt.act(ActParams {
        device_id: "dev".into(),
        port_id: Some("uart".into()),
        action: "tx".into(),
        payload: Some("x".into()),
        grants: vec![GrantSpec {
            kind: "tx".into(),
            device_id: "dev".into(),
        }],
        ..Default::default()
    })
}

#[test]
fn lock_unlock_pause_resume_state_machine() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, workspace_toml(&pty.slave_path_string())).unwrap();
    let rt = WorkspaceRuntime::open(ws).unwrap();
    wait_connected(&rt);

    tx(&rt).expect("baseline tx works");

    let res = rt.control("lock", None, json!({})).unwrap();
    assert_eq!(res["human_lock"], json!(true));
    assert!(rt.state_snapshot().human_lock);
    let err = tx(&rt).unwrap_err();
    assert_eq!(err.code, ErrorCode::LockedByHuman, "{err:?}");

    rt.control("unlock", None, json!({})).unwrap();
    assert!(!rt.state_snapshot().human_lock);
    tx(&rt).expect("tx works after unlock");

    let res = rt
        .control("pause", Some("dev"), json!({"port_id": "uart"}))
        .unwrap();
    assert_eq!(res["action"], json!("pause"));
    assert_eq!(res["ports"], json!(["dev.uart"]));
    let snap = rt.state_snapshot();
    let port = snap.ports.iter().find(|p| p.endpoint_id.0 == "dev.uart").unwrap();
    assert_eq!(port.admin_intent, AdminIntent::PausedByHuman);
    assert_eq!(port.actual_state, ActualState::Offline);
    let err = tx(&rt).unwrap_err();
    assert_eq!(err.code, ErrorCode::PausedByHuman, "{err:?}");

    let res = rt
        .control("resume", Some("dev"), json!({"port_id": "uart"}))
        .unwrap();
    assert_eq!(res["action"], json!("resume"));
    let snap = rt.state_snapshot();
    let port = snap.ports.iter().find(|p| p.endpoint_id.0 == "dev.uart").unwrap();
    assert_eq!(port.admin_intent, AdminIntent::Auto);
    assert_eq!(port.actual_state, ActualState::Connected);
    tx(&rt).expect("tx works after resume");

    // Unknown port / missing device_id are structured errors.
    let err = rt
        .control("pause", Some("dev"), json!({"port_id": "nope"}))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ProbeBusy);
    let err = rt.control("pause", None, json!({})).unwrap_err();
    assert!(err.detail.contains("requires device_id"));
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
fn cli_ctl_lock_pause_resume_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, workspace_toml(&pty.slave_path_string())).unwrap();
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
    std::thread::sleep(Duration::from_millis(200));

    let ws_str = ws.to_str().unwrap();
    let out = run_emb(&["ctl", "lock", "--workspace", ws_str], dir.path(), &socket);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["human_lock"], json!(true));

    let out = run_emb(
        &[
            "act", "--device-id", "dev", "--port-id", "uart", "--action", "tx",
            "--payload", "x", "--grant-tx=dev", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(!out.status.success());
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("LOCKED_BY_HUMAN"), "{err}");

    let out = run_emb(&["ctl", "unlock", "--workspace", ws_str], dir.path(), &socket);
    assert!(out.status.success());
    let out = run_emb(
        &[
            "act", "--device-id", "dev", "--port-id", "uart", "--action", "tx",
            "--payload", "x", "--grant-tx=dev", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));

    let out = run_emb(
        &[
            "ctl", "pause", "--device-id", "dev", "--port-id", "uart", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["action"], json!("pause"));

    let out = run_emb(
        &[
            "act", "--device-id", "dev", "--port-id", "uart", "--action", "tx",
            "--payload", "x", "--grant-tx=dev", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(!out.status.success());
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["code"], json!("PAUSED_BY_HUMAN"), "{err}");

    let out = run_emb(
        &[
            "ctl", "resume", "--device-id", "dev", "--port-id", "uart", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["action"], json!("resume"));

    let out = run_emb(
        &[
            "act", "--device-id", "dev", "--port-id", "uart", "--action", "tx",
            "--payload", "x", "--grant-tx=dev", "--workspace", ws_str,
        ],
        dir.path(),
        &socket,
    );
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));

    let _ = child.kill();
    let _ = child.wait();
}
