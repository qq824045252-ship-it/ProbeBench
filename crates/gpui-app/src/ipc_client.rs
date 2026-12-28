use core_model::BenchError;
use daemon::ipc::{default_socket_path, send_request};
use daemon::rpc::{
    ActParams, ControlParams, GrantSpec, ObserveParams, RpcEnvelope, RpcResponse, SpectrumParams,
    SqlParams, UiViewportParams,
};
use serde_json::{json, Value};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct IpcClient {
    socket: PathBuf,
    workspace: Option<String>,
}

impl Default for IpcClient {
    fn default() -> Self {
        Self {
            socket: default_socket_path(),
            workspace: None,
        }
    }
}

impl IpcClient {
    pub fn new(socket: PathBuf, workspace: Option<String>) -> Self {
        Self { socket, workspace }
    }

    #[allow(dead_code)]
    pub fn workspace(&self) -> Option<&str> {
        self.workspace.as_deref()
    }

    #[allow(dead_code)]
    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket
    }

    #[allow(dead_code)]
    pub fn set_workspace(&mut self, workspace: Option<String>) {
        self.workspace = workspace;
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, BenchError> {
        let env = RpcEnvelope::new(method, self.workspace.clone(), params);
        let resp: RpcResponse = send_request(&self.socket, &env)?;
        if resp.ok {
            Ok(resp.result.unwrap_or(Value::Null))
        } else {
            Err(resp.error.unwrap_or_else(|| {
                BenchError::new(
                    core_model::ErrorCode::ProbeBusy,
                    format!("RPC `{method}` returned ok=false without error detail"),
                    "Inspect embd logs and retry.",
                )
            }))
        }
    }

    #[allow(dead_code)]
    pub fn observe(
        &self,
        focus: Option<String>,
        window_sec: Option<f64>,
    ) -> Result<Value, BenchError> {
        let p = ObserveParams {
            focus,
            window_sec,
            workspace: self.workspace.clone(),
        };
        self.call("observe", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn ui_snapshot(&self) -> Result<Value, BenchError> {
        self.call("ui_snapshot", json!({}))
    }

    pub fn ui_viewport(&self, window_sec: f64, max_points: usize) -> Result<Value, BenchError> {
        let p = UiViewportParams {
            window_sec: Some(window_sec),
            max_points: Some(max_points),
            workspace: self.workspace.clone(),
        };
        self.call("ui_viewport", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn act(
        &self,
        device_id: String,
        action: String,
        payload: Option<String>,
        with_logic: bool,
        grants: Vec<GrantSpec>,
    ) -> Result<Value, BenchError> {
        let p = ActParams {
            device_id,
            port_id: None,
            action,
            payload,
            elf_path: None,
            ref_annotation_id: None,
            with_logic,
            grants,
            workspace: self.workspace.clone(),
        };
        self.call("act", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn spectrum(
        &self,
        endpoint_id: String,
        channel_id: String,
        top_n: u32,
        filter: Option<dsp::FilterSpec>,
    ) -> Result<Value, BenchError> {
        let p = SpectrumParams {
            endpoint_id,
            channel_id,
            window_sec: None,
            top_n: Some(top_n),
            filter,
            workspace: self.workspace.clone(),
        };
        self.call("spectrum", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn sql(&self, sql: String, limit: u32) -> Result<Value, BenchError> {
        let p = SqlParams {
            sql,
            limit: Some(limit),
            workspace: self.workspace.clone(),
        };
        self.call("sql", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn control(
        &self,
        action: &str,
        device_id: Option<String>,
        params: Value,
    ) -> Result<Value, BenchError> {
        let p = ControlParams {
            action: action.to_string(),
            device_id,
            params,
            workspace: self.workspace.clone(),
        };
        self.call("control", serde_json::to_value(p).unwrap_or(json!({})))
    }

    pub fn doctor(&self) -> Result<Value, BenchError> {
        self.call("doctor", json!({}))
    }
}
