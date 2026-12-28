//! JSON IPC request-response types shared by `embd` and the `emb` CLI.

use core_model::BenchError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct GrantSpec {
    /// `"tx"` or `"flash"`.
    pub kind: String,
    pub device_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ObserveParams {
    #[serde(default)]
    pub focus: Option<String>,
    #[serde(default)]
    pub window_sec: Option<f64>,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ActParams {
    pub device_id: String,
    #[serde(default)]
    pub port_id: Option<String>,
    pub action: String,
    #[serde(default)]
    pub payload: Option<String>,
    #[serde(default)]
    pub elf_path: Option<String>,
    #[serde(default)]
    pub ref_annotation_id: Option<String>,
    #[serde(default)]
    pub with_logic: bool,
    #[serde(default)]
    pub grants: Vec<GrantSpec>,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActResult {
    pub act_id: String,
    pub device_id: String,
    pub port_id: Option<String>,
    pub action: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpectrumParams {
    pub endpoint_id: String,
    pub channel_id: String,
    #[serde(default)]
    pub window_sec: Option<f64>,
    #[serde(default)]
    pub top_n: Option<u32>,
    #[serde(default)]
    pub filter: Option<dsp::FilterSpec>,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqlParams {
    pub sql: String,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiViewportParams {
    #[serde(default)]
    pub window_sec: Option<f64>,
    #[serde(default)]
    pub max_points: Option<usize>,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ControlParams {
    pub action: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default)]
    pub workspace: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcEnvelope {
    #[serde(default)]
    pub workspace: Option<String>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcEnvelope {
    pub fn new(method: &str, workspace: Option<String>, params: Value) -> Self {
        Self {
            workspace,
            method: method.to_string(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<BenchError>,
}

impl RpcResponse {
    pub fn ok(result: Value) -> Self {
        Self {
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(error: BenchError) -> Self {
        Self {
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}
