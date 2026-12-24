use core_model::{BenchError, ErrorCode};
use daemon::core::DaemonCore;
use daemon::doctor::{render_human, run_doctor};
use daemon::ipc::{default_socket_path, send_request};
use daemon::resolve_workspace_path;
use daemon::rpc::{
    ActParams, ControlParams, GrantSpec, ObserveParams, RpcEnvelope, SpectrumParams, SqlParams,
};
use dsp::FilterSpec;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

type CliResult = Result<ExitCode, (u8, BenchError)>;

fn usage_error(detail: &str) -> (u8, BenchError) {
    (
        2,
        BenchError::new(
            ErrorCode::ProbeBusy,
            detail,
            "Run `emb --help` for usage.",
        ),
    )
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err((code, err)) => {
            println!("{}", serde_json::to_string(&err).unwrap_or_default());
            ExitCode::from(code)
        }
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (arg, None),
    }
}

fn next_value(args: &[String], i: &mut usize, inline: Option<&str>) -> Result<String, (u8, BenchError)> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    if *i + 1 < args.len() {
        *i += 1;
        Ok(args[*i].clone())
    } else {
        Err(usage_error(&format!("missing value for `{}`", args[*i])))
    }
}

fn resolve_cli_workspace(
    explicit: Option<String>,
    require: bool,
) -> Result<Option<PathBuf>, (u8, BenchError)> {
    if let Some(p) = explicit {
        let mut path = PathBuf::from(&p);
        if path.is_dir() {
            path = path.join("workspace.toml");
        }
        if !path.is_file() {
            return Err((
                2,
                BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    format!("workspace.toml not found at {}", path.display()),
                    "Pass `--workspace <path>` pointing at a directory containing workspace.toml, or run `emb ctl scan`.",
                ),
            ));
        }
        return Ok(Some(std::fs::canonicalize(&path).unwrap_or(path)));
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    match resolve_workspace_path(&cwd) {
        Ok(p) => Ok(Some(p)),
        Err(e) => {
            if require {
                Err((2, e))
            } else {
                Ok(None)
            }
        }
    }
}

fn dispatch(socket: &Path, envelope: RpcEnvelope) -> CliResult {
    match send_request(socket, &envelope) {
        Ok(resp) if resp.ok => {
            let result = resp.result.unwrap_or(Value::Null);
            println!("{}", serde_json::to_string(&result).unwrap_or_default());
            Ok(ExitCode::SUCCESS)
        }
        Ok(resp) => {
            let err = resp.error.unwrap_or_else(|| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    "daemon returned an error without detail",
                    "Retry or inspect `embd` logs.",
                )
            });
            println!("{}", serde_json::to_string(&err).unwrap_or_default());
            Ok(ExitCode::from(1))
        }
        Err(e) => {
            println!("{}", serde_json::to_string(&e).unwrap_or_default());
            Ok(ExitCode::from(1))
        }
    }
}

fn run() -> CliResult {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }
    let cmd = args[0].as_str();
    let rest = &args[1..];
    match cmd {
        "--help" | "-h" | "help" => {
            print_help();
            Ok(ExitCode::SUCCESS)
        }
        "--version" | "version" => {
            println!("emb 0.1.0 (EmbeddedBench Stage 5)");
            Ok(ExitCode::SUCCESS)
        }
        "observe" => cmd_observe(rest),
        "act" => cmd_act(rest),
        "ctl" => cmd_ctl(rest),
        "doctor" => cmd_doctor(rest),
        "mcp" => cmd_mcp(rest),
        "sql" => cmd_sql(rest),
        "spectrum" => cmd_spectrum(rest),
        "export" => cmd_export(rest),
        other => Err(usage_error(&format!("unknown subcommand `{other}`"))),
    }
}

fn cmd_observe(args: &[String]) -> CliResult {
    let mut focus = None;
    let mut window_sec = None;
    let mut workspace = None;
    let mut socket = None;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--focus" => focus = Some(next_value(args, &mut i, inline)?),
            "--window-sec" => {
                let v = next_value(args, &mut i, inline)?;
                window_sec = Some(
                    v.parse::<f64>()
                        .map_err(|_| usage_error("--window-sec must be a number"))?,
                );
            }
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            other => return Err(usage_error(&format!("unknown observe flag `{other}`"))),
        }
        i += 1;
    }
    let ws = resolve_cli_workspace(workspace, true)?.expect("required workspace");
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let params = serde_json::to_value(ObserveParams {
        focus,
        window_sec,
        workspace: None,
    })
    .unwrap();
    dispatch(
        &socket,
        RpcEnvelope::new("observe", Some(ws.to_string_lossy().into_owned()), params),
    )
}

fn cmd_sql(args: &[String]) -> CliResult {
    let mut sql = None;
    let mut limit = None;
    let mut workspace = None;
    let mut socket = None;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--sql" => sql = Some(next_value(args, &mut i, inline)?),
            "--limit" => {
                let v = next_value(args, &mut i, inline)?;
                limit = Some(
                    v.parse::<u32>()
                        .map_err(|_| usage_error("--limit must be an integer"))?,
                );
            }
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            other if !other.starts_with("--") && sql.is_none() => {
                sql = Some(args[i].clone());
            }
            other => return Err(usage_error(&format!("unknown sql flag `{other}`"))),
        }
        i += 1;
    }
    let sql = sql.ok_or_else(|| usage_error("sql requires a SELECT statement"))?;
    let ws = resolve_cli_workspace(workspace, true)?.expect("required workspace");
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let params = serde_json::to_value(SqlParams {
        sql,
        limit,
        workspace: None,
    })
    .unwrap();
    dispatch(
        &socket,
        RpcEnvelope::new("sql", Some(ws.to_string_lossy().into_owned()), params),
    )
}

fn cmd_spectrum(args: &[String]) -> CliResult {
    let mut endpoint_id = None;
    let mut channel_id = None;
    let mut window_sec = None;
    let mut top_n = None;
    let mut filter_kind = None;
    let mut filter_cutoff = None;
    let mut filter_q = None;
    let mut workspace = None;
    let mut socket = None;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--endpoint-id" => endpoint_id = Some(next_value(args, &mut i, inline)?),
            "--channel-id" => channel_id = Some(next_value(args, &mut i, inline)?),
            "--window-sec" => {
                let v = next_value(args, &mut i, inline)?;
                window_sec = Some(
                    v.parse::<f64>()
                        .map_err(|_| usage_error("--window-sec must be a number"))?,
                );
            }
            "--top-n" => {
                let v = next_value(args, &mut i, inline)?;
                top_n = Some(
                    v.parse::<u32>()
                        .map_err(|_| usage_error("--top-n must be an integer"))?,
                );
            }
            "--filter-kind" => filter_kind = Some(next_value(args, &mut i, inline)?),
            "--filter-cutoff-hz" => {
                let v = next_value(args, &mut i, inline)?;
                filter_cutoff = Some(
                    v.parse::<f64>()
                        .map_err(|_| usage_error("--filter-cutoff-hz must be a number"))?,
                );
            }
            "--filter-q" => {
                let v = next_value(args, &mut i, inline)?;
                filter_q = Some(
                    v.parse::<f64>()
                        .map_err(|_| usage_error("--filter-q must be a number"))?,
                );
            }
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            other => return Err(usage_error(&format!("unknown spectrum flag `{other}`"))),
        }
        i += 1;
    }
    let endpoint_id =
        endpoint_id.ok_or_else(|| usage_error("spectrum requires --endpoint-id <EP>"))?;
    let channel_id =
        channel_id.ok_or_else(|| usage_error("spectrum requires --channel-id <CH>"))?;
    let filter = match (filter_kind, filter_cutoff) {
        (None, None) => {
            if filter_q.is_some() {
                return Err(usage_error("--filter-q requires --filter-cutoff-hz"));
            }
            None
        }
        (kind, Some(cutoff_hz)) => Some(FilterSpec {
            kind: kind.unwrap_or_else(|| "lowpass".to_string()),
            cutoff_hz,
            q: filter_q.unwrap_or(0.707_106_781_186_547_6),
        }),
        (Some(_), None) => {
            return Err(usage_error("--filter-kind requires --filter-cutoff-hz"))
        }
    };
    let ws = resolve_cli_workspace(workspace, true)?.expect("required workspace");
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let params = serde_json::to_value(SpectrumParams {
        endpoint_id,
        channel_id,
        window_sec,
        top_n,
        filter,
        workspace: None,
    })
    .unwrap();
    dispatch(
        &socket,
        RpcEnvelope::new("spectrum", Some(ws.to_string_lossy().into_owned()), params),
    )
}

fn cmd_export(args: &[String]) -> CliResult {
    let mut table = None;
    let mut format = None;
    let mut out = None;
    let mut since_ns = None;
    let mut until_ns = None;
    let mut limit = None;
    let mut workspace = None;
    let mut socket = None;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--table" | "--kind" | "--dataset" => {
                table = Some(next_value(args, &mut i, inline)?)
            }
            "--format" => format = Some(next_value(args, &mut i, inline)?),
            "--out" | "--output" | "--path" => {
                out = Some(next_value(args, &mut i, inline)?)
            }
            "--since-ns" => {
                since_ns = Some(
                    next_value(args, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--since-ns must be integer ns"))?,
                )
            }
            "--until-ns" => {
                until_ns = Some(
                    next_value(args, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--until-ns must be integer ns"))?,
                )
            }
            "--limit" => {
                limit = Some(
                    next_value(args, &mut i, inline)?
                        .parse::<u64>()
                        .map_err(|_| usage_error("--limit must be an integer"))?,
                )
            }
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            other => return Err(usage_error(&format!("unknown export flag `{other}`"))),
        }
        i += 1;
    }
    let table = table.ok_or_else(|| {
        usage_error("export requires --table <samples|events|frames> (aliases: --kind/--dataset)")
    })?;
    let mut params = json!({
        "table": table,
        "format": format.unwrap_or_else(|| "csv".to_string()),
    });
    if let Some(out) = out {
        params["out"] = json!(out);
    }
    if let Some(since) = since_ns {
        params["since_ns"] = json!(since);
    }
    if let Some(until) = until_ns {
        params["until_ns"] = json!(until);
    }
    if let Some(limit) = limit {
        params["limit"] = json!(limit);
    }
    let ws = resolve_cli_workspace(workspace, true)?.expect("required workspace");
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let cp = ControlParams {
        action: "export".to_string(),
        device_id: None,
        params,
        workspace: None,
    };
    dispatch(
        &socket,
        RpcEnvelope::new(
            "control",
            Some(ws.to_string_lossy().into_owned()),
            serde_json::to_value(cp).unwrap(),
        ),
    )
}

fn cmd_act(args: &[String]) -> CliResult {
    let mut device_id = None;
    let mut action = None;
    let mut port_id = None;
    let mut payload = None;
    let mut elf_path = None;
    let mut ref_annotation_id = None;
    let mut with_logic = false;
    let mut grants = Vec::new();
    let mut workspace = None;
    let mut socket = None;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--device-id" => device_id = Some(next_value(args, &mut i, inline)?),
            "--action" => action = Some(next_value(args, &mut i, inline)?),
            "--port-id" => port_id = Some(next_value(args, &mut i, inline)?),
            "--payload" => payload = Some(next_value(args, &mut i, inline)?),
            "--elf-path" => elf_path = Some(next_value(args, &mut i, inline)?),
            "--ref-annotation-id" => ref_annotation_id = Some(next_value(args, &mut i, inline)?),
            "--with-logic" => with_logic = true,
            "--grant-tx" => {
                let v = next_value(args, &mut i, inline)?;
                grants.push(GrantSpec {
                    kind: "tx".into(),
                    device_id: v,
                });
            }
            "--grant-flash" => {
                let v = next_value(args, &mut i, inline)?;
                grants.push(GrantSpec {
                    kind: "flash".into(),
                    device_id: v,
                });
            }
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            other => return Err(usage_error(&format!("unknown act flag `{other}`"))),
        }
        i += 1;
    }
    let device_id = device_id.ok_or_else(|| usage_error("act requires --device-id <id>"))?;
    let action = action.ok_or_else(|| {
        usage_error("act requires --action <tx|repl_exec|flash|reset|release_probe|reattach>")
    })?;
    let ws = resolve_cli_workspace(workspace, true)?.expect("required workspace");
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let params = ActParams {
        device_id,
        port_id,
        action,
        payload,
        elf_path,
        ref_annotation_id,
        with_logic,
        grants,
        workspace: None,
    };
    dispatch(
        &socket,
        RpcEnvelope::new(
            "act",
            Some(ws.to_string_lossy().into_owned()),
            serde_json::to_value(params).unwrap(),
        ),
    )
}

fn cmd_ctl(args: &[String]) -> CliResult {
    if args.is_empty() {
        return Err(usage_error(
            "ctl requires an action: scan|apply-config|update-note|add-annotation|import-vcd|import-csv|capture-logic|lock|unlock|pause|resume",
        ));
    }
    let sub = args[0].as_str();
    let rest = &args[1..];
    let mut workspace = None;
    let mut socket = None;
    let mut device_id = None;
    let mut port_id = None;
    let mut file = None;
    let mut toml_str = None;
    let mut note = None;
    let mut label = None;
    let mut start_ts = None;
    let mut end_ts = None;
    let mut bank_id = None;
    let mut anchor_ns = None;
    let mut time_offset_ns = None;
    let mut time_scale = None;
    let mut sample_rate_hz = None;
    let mut channels = None;
    let mut duration_ms = None;
    let mut spi_mode = None;
    let mut i = 0;
    while i < rest.len() {
        let (key, inline) = split_flag(&rest[i]);
        match key {
            "--workspace" => workspace = Some(next_value(rest, &mut i, inline)?),
            "--socket" => socket = Some(next_value(rest, &mut i, inline)?),
            "--device-id" => device_id = Some(next_value(rest, &mut i, inline)?),
            "--port-id" => port_id = Some(next_value(rest, &mut i, inline)?),
            "--file" => file = Some(next_value(rest, &mut i, inline)?),
            "--toml" => toml_str = Some(next_value(rest, &mut i, inline)?),
            "--note" => note = Some(next_value(rest, &mut i, inline)?),
            "--label" => label = Some(next_value(rest, &mut i, inline)?),
            "--start-ts" => {
                start_ts = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--start-ts must be integer ns"))?,
                )
            }
            "--end-ts" => {
                end_ts = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--end-ts must be integer ns"))?,
                )
            }
            "--bank-id" => {
                bank_id = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<u8>()
                        .map_err(|_| usage_error("--bank-id must be 0..255"))?,
                )
            }
            "--anchor-ns" => {
                anchor_ns = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--anchor-ns must be integer ns"))?,
                )
            }
            "--time-offset-ns" => {
                time_offset_ns = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<i64>()
                        .map_err(|_| usage_error("--time-offset-ns must be integer ns"))?,
                )
            }
            "--time-scale" => {
                time_scale = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<f64>()
                        .map_err(|_| usage_error("--time-scale must be a number"))?,
                )
            }
            "--sample-rate-hz" => {
                sample_rate_hz = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<f64>()
                        .map_err(|_| usage_error("--sample-rate-hz must be a number"))?,
                )
            }
            "--channels" => channels = Some(next_value(rest, &mut i, inline)?),
            "--duration-ms" => {
                duration_ms = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<u64>()
                        .map_err(|_| usage_error("--duration-ms must be an integer"))?,
                )
            }
            "--spi-mode" => {
                spi_mode = Some(
                    next_value(rest, &mut i, inline)?
                        .parse::<u8>()
                        .map_err(|_| usage_error("--spi-mode must be 0..3"))?,
                )
            }
            other => return Err(usage_error(&format!("unknown ctl flag `{other}`"))),
        }
        i += 1;
    }
    let socket = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    let (action, params, ws_required) = match sub {
        "scan" => ("scan", json!({}), false),
        "lock" => ("lock", json!({}), true),
        "unlock" => ("unlock", json!({}), true),
        "pause" | "resume" => {
            if device_id.is_none() {
                return Err(usage_error(&format!("{sub} requires --device-id <id>")));
            }
            let mut p = json!({});
            if let Some(pid) = port_id.clone() {
                p["port_id"] = json!(pid);
            }
            (
                if sub == "pause" { "pause" } else { "resume" },
                p,
                true,
            )
        }
        "apply-config" => {
            let content = if let Some(t) = toml_str {
                t
            } else if let Some(f) = file {
                std::fs::read_to_string(&f)
                    .map_err(|e| usage_error(&format!("cannot read {}: {e}", f)))?
            } else {
                return Err(usage_error(
                    "apply-config requires --file <workspace.toml> or --toml <string>",
                ));
            };
            ("apply_config", json!({"config_toml": content}), true)
        }
        "update-note" => {
            if device_id.is_none() {
                return Err(usage_error("update-note requires --device-id <id>"));
            }
            let n = note.ok_or_else(|| usage_error("update-note requires --note <text>"))?;
            ("update_note", json!({"note": n}), true)
        }
        "add-annotation" => {
            let l = label.ok_or_else(|| usage_error("add-annotation requires --label <text>"))?;
            let s = start_ts.ok_or_else(|| usage_error("add-annotation requires --start-ts <ns>"))?;
            let e = end_ts.ok_or_else(|| usage_error("add-annotation requires --end-ts <ns>"))?;
            (
                "add_annotation",
                json!({"label": l, "start_ts_ns": s, "end_ts_ns": e}),
                true,
            )
        }
        "capture-logic" => {
            let mut p = json!({});
            if let Some(d) = duration_ms {
                p["duration_ms"] = json!(d);
            }
            if let Some(r) = sample_rate_hz {
                p["sample_rate_hz"] = json!(r as u64);
            }
            if let Some(m) = spi_mode {
                if m > 3 {
                    return Err(usage_error("--spi-mode must be 0..3"));
                }
                p["spi_mode"] = json!(m);
            }
            ("capture_logic", p, true)
        }
        "import-vcd" | "import-csv" => {
            let f = file.ok_or_else(|| usage_error(&format!("{sub} requires --file <path>")))?;
            let mut p = json!({"path": f});
            if let Some(b) = bank_id {
                p["bank_id"] = json!(b);
            }
            if let Some(a) = anchor_ns {
                p["anchor_ns"] = json!(a);
            }
            if let Some(o) = time_offset_ns {
                p["time_offset_ns"] = json!(o);
            }
            if let Some(s) = time_scale {
                p["time_scale"] = json!(s);
            }
            if let Some(r) = sample_rate_hz {
                p["sample_rate_hz"] = json!(r);
            }
            if let Some(c) = channels.clone() {
                p["channels"] = json!(c);
            }
            if let Some(m) = spi_mode {
                if m > 3 {
                    return Err(usage_error("--spi-mode must be 0..3"));
                }
                p["spi_mode"] = json!(m);
            }
            (
                if sub == "import-vcd" {
                    "import_vcd"
                } else {
                    "import_csv"
                },
                p,
                true,
            )
        }
        other => return Err(usage_error(&format!("unknown ctl action `{other}`"))),
    };
    let ws = if ws_required {
        Some(resolve_cli_workspace(workspace, true)?.expect("required workspace"))
    } else {
        resolve_cli_workspace(workspace, false)?
    };
    let envelope_ws = ws.map(|p| p.to_string_lossy().into_owned());
    let cp = ControlParams {
        action: action.to_string(),
        device_id,
        params,
        workspace: None,
    };
    let envelope = RpcEnvelope::new("control", envelope_ws, serde_json::to_value(cp).unwrap());
    if sub == "scan" {
        // `emb ctl scan` is the cold-start discovery command: if no daemon is
        // running yet, enumerate USB serial devices locally instead of failing.
        return match send_request(&socket, &envelope) {
            Ok(resp) if resp.ok => {
                println!(
                    "{}",
                    serde_json::to_string(&resp.result.unwrap_or(Value::Null)).unwrap_or_default()
                );
                Ok(ExitCode::SUCCESS)
            }
            Ok(resp) => {
                let err = resp.error.unwrap_or_else(|| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        "daemon returned an error without detail",
                        "Retry or inspect `embd` logs.",
                    )
                });
                println!("{}", serde_json::to_string(&err).unwrap_or_default());
                Ok(ExitCode::from(1))
            }
            Err(_) => {
                let scan = daemon::engine::scan_devices_json(
                    &transport::discovery::DiscoveryRoots::system(),
                );
                println!("{}", serde_json::to_string(&scan).unwrap_or_default());
                Ok(ExitCode::SUCCESS)
            }
        };
    }
    dispatch(&socket, envelope)
}

fn cmd_doctor(args: &[String]) -> CliResult {
    let mut workspace = None;
    let mut json_out = false;
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--json" => json_out = true,
            other => return Err(usage_error(&format!("unknown doctor flag `{other}`"))),
        }
        i += 1;
    }
    let ws_path = workspace.map(|p| {
        let mut path = PathBuf::from(p);
        if path.is_dir() {
            path = path.join("workspace.toml");
        }
        path
    });
    let report = run_doctor(ws_path.as_deref());
    if json_out {
        println!("{}", serde_json::to_string(&report).unwrap_or_default());
    } else {
        print!("{}", render_human(&report));
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_mcp(args: &[String]) -> CliResult {
    let mut workspace = None;
    let mut socket = None;
    let mut grants = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let (key, inline) = split_flag(&args[i]);
        match key {
            "--workspace" => workspace = Some(next_value(args, &mut i, inline)?),
            "--socket" => socket = Some(next_value(args, &mut i, inline)?),
            "--grant-tx" => {
                let v = next_value(args, &mut i, inline)?;
                grants.push(GrantSpec {
                    kind: "tx".into(),
                    device_id: v,
                });
            }
            "--grant-flash" => {
                let v = next_value(args, &mut i, inline)?;
                grants.push(GrantSpec {
                    kind: "flash".into(),
                    device_id: v,
                });
            }
            other => return Err(usage_error(&format!("unknown mcp flag `{other}`"))),
        }
        i += 1;
    }
    let ws = resolve_cli_workspace(workspace, false)?;
    let socket_path = socket.map(PathBuf::from).unwrap_or_else(default_socket_path);
    // Prefer proxying to the running daemon: opening a second in-process
    // runtime would fight the daemon for the same serial/probe devices.
    if daemon::mcp::daemon_reachable(&socket_path) {
        let dispatcher: std::sync::Arc<dyn daemon::mcp::RpcDispatch> =
            std::sync::Arc::new(daemon::mcp::IpcProxy {
                socket: socket_path,
            });
        daemon::mcp::serve_stdio_process(dispatcher, ws, grants).map_err(|e| {
            (
                1,
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("MCP stdio error: {e}"),
                    "Retry.",
                ),
            )
        })?;
        return Ok(ExitCode::SUCCESS);
    }
    let core = DaemonCore::new();
    if let Some(p) = &ws {
        let _ = core.resolve_workspace(Some(p.to_string_lossy().as_ref()));
    }
    let dispatcher: std::sync::Arc<dyn daemon::mcp::RpcDispatch> = core;
    daemon::mcp::serve_stdio_process(dispatcher, ws, grants).map_err(|e| {
        (
            1,
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("MCP stdio error: {e}"),
                "Retry.",
            ),
        )
    })?;
    Ok(ExitCode::SUCCESS)
}

fn print_help() {
    println!(
        "EmbeddedBench `emb` CLI (Stage 5)\n\
         \n\
         Usage:\n\
         \x20 emb observe [--focus <device|annotation>] [--window-sec N] [--workspace PATH]\n\
         \x20 emb spectrum --endpoint-id EP --channel-id CH [--window-sec N] [--top-n N]\n\
         \x20              [--filter-kind lowpass|highpass|bandpass --filter-cutoff-hz F [--filter-q Q]]\n\
         \x20              [--workspace PATH]\n\
         \x20 emb sql [--sql] <SELECT ...> [--limit N] [--workspace PATH]\n\
         \x20 emb export --table samples|events|frames [--format csv|jsonl] [--out FILE]\n\
         \x20            [--since-ns N] [--until-ns N] [--limit N] [--workspace PATH]\n\
         \x20 emb act --device-id <dev> --action <tx|repl_exec|flash|reset|release_probe|reattach>\n\
         \x20         [--port-id <port>] [--payload STR] [--elf-path FILE] [--ref-annotation-id ID]\n\
         \x20         [--with-logic] [--grant-tx=<dev>]... [--grant-flash=<dev>]... [--workspace PATH]\n\
         \x20 emb ctl scan | apply-config --file FILE | update-note --device-id D --note TEXT |\n\
         \x20         add-annotation --label L --start-ts NS --end-ts NS [--device-id D]\n\
         \x20         capture-logic --device-id D [--duration-ms N] [--sample-rate-hz F]\n\
         \x20         import-vcd --file F [--device-id D] [--bank-id N] [--anchor-ns N] [--time-offset-ns N] [--time-scale F]\n\
         \x20                    [--sample-rate-hz F] [--channels D1=UART_TX,D2=SYNC]\n\
         \x20         import-csv --file F [--device-id D] [--bank-id N] [--anchor-ns N] [--time-offset-ns N] [--time-scale F]\n\
         \x20                    [--sample-rate-hz F] [--channels D1=UART_TX,D2=SYNC]\n\
         \x20         lock | unlock | pause --device-id D [--port-id P] | resume --device-id D [--port-id P]\n\
         \x20 emb doctor [--json] [--workspace PATH]\n\
         \x20 emb mcp [--workspace PATH] [--socket PATH] [--grant-tx=<dev>] [--grant-flash=<dev>]\n\
         \n\
         Workspace resolution walks upward from cwd for workspace.toml and never falls back.\n\
         IPC uses a local Unix socket ($EMB_SOCKET overrides). Start `embd` first."
    );
}
