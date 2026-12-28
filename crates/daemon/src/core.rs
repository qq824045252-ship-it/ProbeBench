//! Daemon core: workspace routing (strict, never silently falls back), runtime
//! lifecycle and request dispatch shared by the Unix-socket IPC server and the
//! `emb` CLI.

use crate::config::normalize_workspace_path;
use crate::doctor::run_doctor;
use crate::engine::{scan_devices_json, WorkspaceRuntime};
use crate::rpc::{
    ActParams, ControlParams, ObserveParams, RpcEnvelope, RpcResponse, SpectrumParams, SqlParams,
    UiViewportParams,
};
use core_model::{BenchError, ErrorCode};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use transport::discovery::DiscoveryRoots;

pub struct DaemonCore {
    runtimes: Mutex<HashMap<PathBuf, Arc<WorkspaceRuntime>>>,
    active: Mutex<Option<PathBuf>>,
    roots: DiscoveryRoots,
}

impl DaemonCore {
    pub fn new() -> Arc<Self> {
        Self::with_roots(DiscoveryRoots::system())
    }

    pub fn with_roots(roots: DiscoveryRoots) -> Arc<Self> {
        Arc::new(Self {
            runtimes: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            roots,
        })
    }

    pub fn roots(&self) -> &DiscoveryRoots {
        &self.roots
    }

    pub fn active_workspace(&self) -> Option<PathBuf> {
        self.active.lock().unwrap().clone()
    }

    /// Resolve a workspace path strictly. An explicit path that does not exist
    /// returns `WORKSPACE_NOT_FOUND` and never falls back to the active project.
    pub fn resolve_workspace(&self, explicit: Option<&str>) -> Result<PathBuf, BenchError> {
        if let Some(p) = explicit {
            let mut path = PathBuf::from(p);
            if path.is_dir() {
                path = path.join("workspace.toml");
            }
            if !path.is_file() {
                return Err(BenchError::new(
                    ErrorCode::WorkspaceNotFound,
                    format!("workspace.toml not found at {}", path.display()),
                    "Pass `--workspace <path>` to a directory containing workspace.toml, or run `emb ctl scan`.",
                ));
            }
            let canon = std::fs::canonicalize(&path).unwrap_or(path);
            *self.active.lock().unwrap() = Some(canon.clone());
            Ok(canon)
        } else if let Some(active) = self.active.lock().unwrap().clone() {
            Ok(active)
        } else {
            Err(BenchError::new(
                ErrorCode::WorkspaceNotFound,
                "no workspace specified and no active workspace",
                "Run `emb` from a directory containing workspace.toml, pass `--workspace <path>`, or run `emb ctl scan`.",
            ))
        }
    }

    pub fn get_or_open_runtime(&self, workspace: &Path) -> Result<Arc<WorkspaceRuntime>, BenchError> {
        let path = normalize_workspace_path(workspace);
        let canon = std::fs::canonicalize(&path).unwrap_or(path);
        let mut runtimes = self.runtimes.lock().unwrap();
        if let Some(rt) = runtimes.get(&canon) {
            return Ok(rt.clone());
        }
        let rt = WorkspaceRuntime::open_with_roots(canon.clone(), self.roots.clone())?;
        runtimes.insert(canon, rt.clone());
        Ok(rt)
    }

    pub fn runtime_for_workspace(
        &self,
        workspace: &Path,
    ) -> Result<Arc<WorkspaceRuntime>, BenchError> {
        self.get_or_open_runtime(workspace)
    }

    pub fn handle(&self, env: RpcEnvelope) -> RpcResponse {
        match self.handle_inner(env) {
            Ok(v) => RpcResponse::ok(v),
            Err(e) => RpcResponse::err(e),
        }
    }

    fn handle_inner(&self, env: RpcEnvelope) -> Result<Value, BenchError> {
        let method = env.method.as_str();
        match method {
            "ping" => Ok(json!({"pong": true})),
            "doctor" => {
                let report = match env.workspace.as_deref() {
                    Some(p) => {
                        let path = normalize_workspace_path(Path::new(p));
                        run_doctor(Some(&path))
                    }
                    None => run_doctor(None),
                };
                serde_json::to_value(report).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to serialize doctor report: {e}"),
                        "Retry.",
                    )
                })
            }
            "control" => {
                let cp: ControlParams = serde_json::from_value(env.params.clone()).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid control params: {e}"),
                        "Run `emb --help` to check command parameters.",
                    )
                })?;
                if cp.action == "scan"
                    && env.workspace.is_none()
                    && cp.workspace.is_none()
                    && self.active.lock().unwrap().is_none()
                {
                    return Ok(scan_devices_json(&self.roots));
                }
                let ws_arg = env.workspace.clone().or(cp.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                rt.control(&cp.action, cp.device_id.as_deref(), cp.params)
            }
            "observe" => {
                let p: ObserveParams = serde_json::from_value(env.params.clone()).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid observe params: {e}"),
                        "Run `emb --help` to check command parameters.",
                    )
                })?;
                let ws_arg = env.workspace.clone().or(p.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                let summary = rt.observe(p.focus, p.window_sec.unwrap_or(10.0));
                serde_json::to_value(summary).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to serialize observe summary: {e}"),
                        "Retry.",
                    )
                })
            }
            "act" => {
                let p: ActParams = serde_json::from_value(env.params.clone()).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid act params: {e}"),
                        "Run `emb --help` to check command parameters.",
                    )
                })?;
                let ws_arg = env.workspace.clone().or(p.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                let res = rt.act(p)?;
                serde_json::to_value(res).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to serialize act result: {e}"),
                        "Retry.",
                    )
                })
            }
            "sql" => {
                let p: SqlParams = serde_json::from_value(env.params.clone()).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid sql params: {e}"),
                        "Pass sql and optional limit/workspace per schema.",
                    )
                })?;
                let ws_arg = env.workspace.clone().or(p.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                let limit = p.limit.unwrap_or(200).clamp(1, 2000) as usize;
                let res = rt.sql(&p.sql, limit)?;
                serde_json::to_value(res).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to serialize sql result: {e}"),
                        "Retry.",
                    )
                })
            }
            "spectrum" => {
                let p: SpectrumParams = serde_json::from_value(env.params.clone()).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid spectrum params: {e}"),
                        "Pass endpoint_id, channel_id and optional window_sec/top_n/filter/workspace per schema.",
                    )
                })?;
                let ws_arg = env.workspace.clone().or(p.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                let res = rt.spectrum(&p)?;
                serde_json::to_value(res).map_err(|e| {
                    BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("failed to serialize spectrum report: {e}"),
                        "Retry.",
                    )
                })
            }
            "live_context" => {
                let ws = self.resolve_workspace(env.workspace.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                Ok(rt.live_context())
            }
            "ui_snapshot" => {
                let ws = self.resolve_workspace(env.workspace.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                Ok(rt.ui_snapshot())
            }
            "ui_viewport" => {
                let p: UiViewportParams = serde_json::from_value(env.params.clone()).unwrap_or_default();
                let ws_arg = env.workspace.clone().or(p.workspace.clone());
                let ws = self.resolve_workspace(ws_arg.as_deref())?;
                let rt = self.get_or_open_runtime(&ws)?;
                Ok(rt.ui_viewport(
                    p.window_sec.unwrap_or(5.0),
                    p.max_points.unwrap_or(480),
                ))
            }
            other => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("unknown IPC method `{other}`"),
                "Use ping, doctor, observe, act, control, sql, spectrum, live_context, ui_snapshot, or ui_viewport.",
            )),
        }
    }

    pub fn shutdown_all(&self) {
        let runtimes: Vec<Arc<WorkspaceRuntime>> =
            self.runtimes.lock().unwrap().values().cloned().collect();
        for rt in runtimes {
            rt.shutdown();
        }
        self.runtimes.lock().unwrap().clear();
    }
}

impl Drop for DaemonCore {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}
