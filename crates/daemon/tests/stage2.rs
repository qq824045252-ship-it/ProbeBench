use core_model::ActualState;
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

fn workspace_toml(pty_path: &str) -> String {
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
alias = "Stage2 MCU"
bind = {{ path = "{pty_path}" }}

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

#[test]
fn runtime_persists_parquet_sql_and_action_log() {
    let dir = tempfile::tempdir().unwrap();
    let pty = PtyPair::new().unwrap();
    let ws = dir.path().join("workspace.toml");
    std::fs::write(&ws, workspace_toml(&pty.slave_path_string())).unwrap();

    let rt = WorkspaceRuntime::open(ws.clone()).unwrap();
    assert!(
        wait_until(Duration::from_secs(3), || {
            rt.state_snapshot().ports.iter().any(|p| {
                p.endpoint_id.0 == "dev.uart" && p.actual_state == ActualState::Connected
            })
        }),
        "port not connected: {:?}",
        rt.state_snapshot()
    );

    for i in 0..20 {
        pty.write_master(format!("{}.0,{}.0\n", i, i + 1).as_bytes())
            .unwrap();
    }
    assert!(
        wait_until(Duration::from_secs(3), || {
            rt.sample_count("dev.uart", "ch0") >= 20
        }),
        "samples not decoded: {}",
        rt.sample_count("dev.uart", "ch0")
    );

    let res = rt
        .sql("SELECT count(*) AS c FROM samples", 10)
        .expect("sql samples");
    assert_eq!(res.columns, vec!["c"]);
    assert_eq!(res.rows[0][0], json!(40));

    let res = rt
        .sql("SELECT count(*) AS c FROM events", 10)
        .expect("sql events");
    assert!(res.rows[0][0].as_u64().unwrap() >= 1);

    let act = rt
        .act(ActParams {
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
        .expect("act tx");
    assert_eq!(act.action, "tx");

    let res = rt
        .sql(
            "SELECT act_id, action FROM action_log WHERE act_id = 'act-1'",
            10,
        )
        .expect("sql action_log");
    assert_eq!(res.row_count, 1);
    assert_eq!(res.rows[0][0], json!("act-1"));
    assert_eq!(res.rows[0][1], json!("tx"));

    // ASOF JOIN SamplePoint x RawEvent over Parquet segments.
    let res = rt
        .sql(
            "SELECT s.ts_ns, s.value, e.payload FROM samples s \
             ASOF JOIN events e ON s.ts_ns >= e.ts_ns ORDER BY s.ts_ns",
            5,
        )
        .expect("asof join");
    assert!(res.row_count > 0);

    let spt = dir.path().join("workspace.spt");
    assert!(spt.join("meta.sqlite").is_file());
    assert!(spt.join("hot_tail.bin").is_file());
    let has_parquet = spt
        .join("segments")
        .read_dir()
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| e.path().extension().and_then(|x| x.to_str()) == Some("parquet"));
    assert!(has_parquet, "no parquet segment written");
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
fn cli_sql_queries_live_daemon() {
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

    let out = run_emb(&["sql", "SELECT 1 AS x"], dir.path(), &socket);
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["columns"], json!(["x"]));
    assert_eq!(v["rows"], json!([[1]]));

    // Action through daemon is visible via action_log.
    let out = run_emb(
        &[
            "act",
            "--device-id",
            "dev",
            "--port-id",
            "uart",
            "--action",
            "tx",
            "--payload",
            "hi",
            "--grant-tx=dev",
        ],
        dir.path(),
        &socket,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let out = run_emb(
        &["sql", "SELECT act_id, action FROM action_log"],
        dir.path(),
        &socket,
    );
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["rows"][0][0], json!("act-1"));
    assert_eq!(v["rows"][0][1], json!("tx"));

    let _ = child.kill();
    let _ = child.wait();
}
