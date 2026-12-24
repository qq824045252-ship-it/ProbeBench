//! EmbeddedBench MCP Server (stdio, newline-delimited JSON-RPC 2.0).
//!
//! Exposes exactly the 5 frozen primitives plus the auxiliary
//! `embeddedbench://live-context` resource. Server instructions are embedded
//! from `server_instructions.md` (< 1.5 KB budget).

use crate::core::DaemonCore;
use crate::rpc::{
    ActParams, ControlParams, GrantSpec, ObserveParams, RpcEnvelope, RpcResponse, SpectrumParams,
};
use core_model::{BenchError, ErrorCode};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// Request dispatcher shared by the in-process MCP server and the IPC proxy.
pub trait RpcDispatch: Send + Sync {
    fn dispatch(&self, env: RpcEnvelope) -> RpcResponse;
}

impl RpcDispatch for DaemonCore {
    fn dispatch(&self, env: RpcEnvelope) -> RpcResponse {
        self.handle(env)
    }
}

/// Forwards MCP tool calls to an already-running `embd` over its Unix socket so
/// the MCP process never opens serial/probe devices a second time.
pub struct IpcProxy {
    pub socket: PathBuf,
}

impl RpcDispatch for IpcProxy {
    fn dispatch(&self, env: RpcEnvelope) -> RpcResponse {
        match crate::ipc::send_request(&self.socket, &env) {
            Ok(resp) => resp,
            Err(e) => RpcResponse::err(e),
        }
    }
}

pub const SERVER_INSTRUCTIONS: &str = include_str!("../server_instructions.md");

pub const TOOL_NAMES: &[&str] = &[
    "bench_observe",
    "bench_act",
    "bench_spectrum",
    "bench_sql",
    "bench_control",
];

const TOOL_SCHEMAS: &[(&str, &str, &str)] = &[
    (
        "bench_observe",
        include_str!("../../../schemas/tools/bench_observe.json"),
        "ReadOnly zero-arg wide-angle snapshot (< 1.5 KB ObserveSummary). Call this first before editing firmware or acting.",
    ),
    (
        "bench_act",
        include_str!("../../../schemas/tools/bench_act.json"),
        "LiveWrite hardware mutation primitive (tx/repl_exec/flash/reset/release_probe/reattach) with tiered session grants and before/after summaries.",
    ),
    (
        "bench_spectrum",
        include_str!("../../../schemas/tools/bench_spectrum.json"),
        "ReadOnly Stage 3 spectral diagnostics with mandatory SamplingQuality.",
    ),
    (
        "bench_sql",
        include_str!("../../../schemas/tools/bench_sql.json"),
        "ReadOnly Stage 2 DuckDB query after hot_tail flush, including action_log history.",
    ),
    (
        "bench_control",
        include_str!("../../../schemas/tools/bench_control.json"),
        "LocalMeta hardware discovery and session metadata management (never writes to MCU).",
    ),
];

fn mcp_tool_result(result: Result<Value, BenchError>) -> Value {
    match result {
        Ok(v) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string(&v).unwrap_or_else(|_| "{}".to_string()),
            }],
            "structuredContent": v,
            "isError": false,
        }),
        Err(e) => json!({
            "content": [{
                "type": "text",
                "text": serde_json::to_string(&e).unwrap_or_else(|_| "{}".to_string()),
            }],
            "isError": true,
        }),
    }
}

fn response_result(resp: RpcResponse) -> Result<Value, BenchError> {
    if resp.ok {
        Ok(resp.result.unwrap_or(Value::Null))
    } else {
        Err(resp.error.unwrap_or_else(|| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                "daemon returned an error without detail",
                "Retry or inspect `embd` logs.",
            )
        }))
    }
}

fn merge_workspace(
    arg_workspace: Option<String>,
    default_workspace: &Option<PathBuf>,
) -> Option<String> {
    arg_workspace.or_else(|| {
        default_workspace
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
    })
}

fn call_tool(
    name: &str,
    args: &Value,
    core: &dyn RpcDispatch,
    default_workspace: &Option<PathBuf>,
    session_grants: &[GrantSpec],
) -> Result<Value, BenchError> {
    match name {
        "bench_observe" => {
            let mut p: ObserveParams = serde_json::from_value(args.clone()).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("invalid bench_observe arguments: {e}"),
                    "Pass optional focus/window_sec/workspace per schema.",
                )
            })?;
            let ws = merge_workspace(p.workspace.take(), default_workspace);
            let env = RpcEnvelope::new(
                "observe",
                ws,
                serde_json::to_value(&p).unwrap_or_else(|_| json!({})),
            );
            response_result(core.dispatch(env))
        }
        "bench_act" => {
            let mut p: ActParams = serde_json::from_value(args.clone()).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("invalid bench_act arguments: {e}"),
                    "Pass device_id, action and optional fields per schema.",
                )
            })?;
            // Grants are session-level capabilities supplied by the operator
            // when starting `emb mcp --grant-tx/--grant-flash`; never accept
            // self-granted permissions from model-provided tool arguments.
            p.grants.clear();
            for g in session_grants {
                if !p.grants.iter().any(|existing| existing == g) {
                    p.grants.push(g.clone());
                }
            }
            let ws = merge_workspace(p.workspace.take(), default_workspace);
            let env = RpcEnvelope::new(
                "act",
                ws,
                serde_json::to_value(&p).unwrap_or_else(|_| json!({})),
            );
            response_result(core.dispatch(env))
        }
        "bench_control" => {
            let mut p: ControlParams = serde_json::from_value(args.clone()).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("invalid bench_control arguments: {e}"),
                    "Pass action and optional device_id/params per schema.",
                )
            })?;
            let ws = merge_workspace(p.workspace.take(), default_workspace);
            let env = RpcEnvelope::new(
                "control",
                ws,
                serde_json::to_value(&p).unwrap_or_else(|_| json!({})),
            );
            response_result(core.dispatch(env))
        }
        "bench_spectrum" => {
            let mut p: SpectrumParams = serde_json::from_value(args.clone()).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("invalid bench_spectrum arguments: {e}"),
                    "Pass endpoint_id, channel_id and optional window_sec/top_n/filter/workspace per schema.",
                )
            })?;
            let ws = merge_workspace(p.workspace.take(), default_workspace);
            let env = RpcEnvelope::new(
                "spectrum",
                ws,
                serde_json::to_value(&p).unwrap_or_else(|_| json!({})),
            );
            response_result(core.dispatch(env))
        }
        "bench_sql" => {
            let mut p: crate::rpc::SqlParams = serde_json::from_value(args.clone()).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("invalid bench_sql arguments: {e}"),
                    "Pass sql and optional limit/workspace per schema.",
                )
            })?;
            let ws = merge_workspace(p.workspace.take(), default_workspace);
            let env = RpcEnvelope::new(
                "sql",
                ws,
                serde_json::to_value(&p).unwrap_or_else(|_| json!({})),
            );
            response_result(core.dispatch(env))
        }
        other => Err(BenchError::new(
            ErrorCode::ProbeBusy,
            format!("unknown tool `{other}`"),
            "Use one of: bench_observe, bench_act, bench_spectrum, bench_sql, bench_control.",
        )),
    }
}

fn write_json_line<W: Write>(writer: &mut W, value: &Value) -> std::io::Result<()> {
    writeln!(writer, "{}", value)?;
    writer.flush()
}

fn write_rpc_response<W: Write>(
    writer: &mut W,
    id: &Value,
    result: Result<Value, (i64, String)>,
) -> std::io::Result<()> {
    let response = match result {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    };
    write_json_line(writer, &response)
}

/// Serve MCP over any buffered reader/writer (generic for deterministic tests).
pub fn serve_stdio<R: BufRead, W: Write>(
    mut reader: R,
    mut writer: W,
    core: Arc<dyn RpcDispatch>,
    default_workspace: Option<PathBuf>,
    session_grants: Vec<GrantSpec>,
) -> std::io::Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                write_rpc_response(
                    &mut writer,
                    &Value::Null,
                    Err((-32700, format!("Parse error: {e}"))),
                )?;
                continue;
            }
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
        if method.starts_with("notifications/") {
            continue;
        }
        let result: Result<Value, (i64, String)> = match method {
            "initialize" => {
                let version = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2024-11-05");
                Ok(json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {},
                        "resources": {},
                    },
                    "serverInfo": {
                        "name": "embeddedbench",
                        "version": "0.1.0",
                    },
                    "instructions": SERVER_INSTRUCTIONS,
                }))
            }
            "ping" => Ok(json!({})),
            "tools/list" => {
                let tools: Vec<Value> = TOOL_SCHEMAS
                    .iter()
                    .map(|(name, schema_str, desc)| {
                        let schema: Value =
                            serde_json::from_str(schema_str).unwrap_or_else(|_| json!({}));
                        json!({
                            "name": name,
                            "description": desc,
                            "inputSchema": schema,
                        })
                    })
                    .collect();
                Ok(json!({"tools": tools}))
            }
            "tools/call" => {
                let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !TOOL_NAMES.contains(&name) {
                    Err((-32602, format!("unknown tool `{name}`")))
                } else {
                    let value = call_tool(
                        name,
                        &args,
                        core.as_ref(),
                        &default_workspace,
                        &session_grants,
                    );
                    Ok(mcp_tool_result(value))
                }
            }
            "resources/list" => Ok(json!({
                "resources": [{
                    "uri": "embeddedbench://live-context",
                    "name": "Live Context",
                    "description": "Auxiliary live EmbeddedBench context snapshot (prefer bench_observe).",
                    "mimeType": "application/json",
                }]
            })),
            "resources/read" => {
                let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                if uri != "embeddedbench://live-context" {
                    Err((-32602, format!("unknown resource `{uri}`")))
                } else {
                    let ws = default_workspace
                        .as_ref()
                        .map(|p| p.to_string_lossy().into_owned());
                    let env = RpcEnvelope::new("live_context", ws, json!({}));
                    let resp = core.dispatch(env);
                    let value = if resp.ok {
                        resp.result.unwrap_or(Value::Null)
                    } else {
                        json!({"error": resp.error})
                    };
                    let text = serde_json::to_string(&value).unwrap_or_default();
                    Ok(json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": text,
                        }]
                    }))
                }
            }
            other => Err((-32601, format!("Method not found: {other}"))),
        };
        if let Some(id) = id {
            write_rpc_response(&mut writer, &id, result)?;
        }
    }
    Ok(())
}

/// Convenience wrapper using process stdin/stdout.
pub fn serve_stdio_process(
    core: Arc<dyn RpcDispatch>,
    default_workspace: Option<PathBuf>,
    session_grants: Vec<GrantSpec>,
) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_stdio(
        stdin.lock(),
        stdout.lock(),
        core,
        default_workspace,
        session_grants,
    )
}

/// True when an `embd` IPC socket accepts a ping.
pub fn daemon_reachable(socket: &std::path::Path) -> bool {
    let env = RpcEnvelope::new("ping", None, json!({}));
    matches!(crate::ipc::send_request(socket, &env), Ok(resp) if resp.ok)
}
