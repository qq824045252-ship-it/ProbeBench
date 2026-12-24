//! Unix-domain-socket JSON-line IPC (local-only by default).

use crate::core::DaemonCore;
use crate::rpc::{RpcEnvelope, RpcResponse};
use core_model::{BenchError, ErrorCode};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

pub fn default_socket_path() -> PathBuf {
    if let Ok(p) = std::env::var("EMB_SOCKET") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR") {
        if !rt.trim().is_empty() {
            return PathBuf::from(rt).join("embeddedbench/embd.sock");
        }
    }
    let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
    PathBuf::from(format!("/tmp/embeddedbench-{user}.sock"))
}

pub fn send_request(socket: &Path, envelope: &RpcEnvelope) -> Result<RpcResponse, BenchError> {
    let mut stream = UnixStream::connect(socket).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("cannot connect to daemon socket {}: {e}", socket.display()),
            "Start `embd` (or check `EMB_SOCKET` / `--socket`) and retry.",
        )
    })?;
    // Long-running requests (e.g. `act --with-logic` captures or heavy SQL)
    // must be allowed to finish even when they exceed 30 seconds. The daemon
    // either replies or closes the connection (EOF), so block on read.
    let _ = stream.set_read_timeout(None);
    let line = serde_json::to_string(envelope).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("failed to encode IPC request: {e}"),
            "Retry.",
        )
    })?;
    stream
        .write_all(line.as_bytes())
        .and_then(|_| stream.write_all(b"\n"))
        .and_then(|_| stream.flush())
        .map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("failed to send IPC request: {e}"),
                "Check that the daemon is running and retry.",
            )
        })?;
    let mut reader = BufReader::new(stream);
    let mut resp = String::new();
    reader.read_line(&mut resp).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("failed to read IPC response: {e}"),
            "Check daemon logs and retry.",
        )
    })?;
    if resp.trim().is_empty() {
        return Err(BenchError::new(
            ErrorCode::ProbeBusy,
            "daemon closed connection without a response",
            "Check daemon logs and retry.",
        ));
    }
    serde_json::from_str(&resp).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("invalid daemon response JSON: {e}"),
            "Version mismatch between `emb` and `embd`; restart the daemon.",
        )
    })
}

pub struct ServerHandle {
    pub socket_path: PathBuf,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake the accept loop (non-blocking listener sleeps briefly anyway).
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

pub fn spawn_server(socket_path: PathBuf, core: Arc<DaemonCore>) -> Result<ServerHandle, BenchError> {
    if let Some(parent) = socket_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("cannot create socket directory {}: {e}", parent.display()),
                    "Check directory permissions or pass --socket <path>.",
                )
            })?;
        }
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(&socket_path);
    }
    let listener = UnixListener::bind(&socket_path).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("cannot bind Unix socket {}: {e}", socket_path.display()),
            "Remove a stale socket or pass --socket <path>.",
        )
    })?;
    let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true).map_err(|e| {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("cannot configure Unix socket: {e}"),
            "Retry.",
        )
    })?;
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_clone = shutdown.clone();
    let socket_clone = socket_path.clone();
    let join = std::thread::Builder::new()
        .name("embd-ipc".into())
        .spawn(move || {
            while !shutdown_clone.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _addr)) => {
                        let core = core.clone();
                        std::thread::spawn(move || handle_connection(stream, core));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            let _ = std::fs::remove_file(&socket_clone);
        })
        .map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("failed to spawn IPC thread: {e}"),
                "Retry.",
            )
        })?;
    Ok(ServerHandle {
        socket_path,
        shutdown,
        join: Some(join),
    })
}

pub fn handle_connection(stream: UnixStream, core: Arc<DaemonCore>) {
    let Ok(reader_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader_stream);
    let mut writer = stream;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let response = match serde_json::from_str::<RpcEnvelope>(trimmed) {
                    Ok(env) => core.handle(env),
                    Err(e) => RpcResponse::err(BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("invalid IPC request JSON: {e}"),
                        "Send newline-delimited RpcEnvelope JSON.",
                    )),
                };
                let mut out = serde_json::to_string(&response)
                    .unwrap_or_else(|_| "{\"ok\":false}".to_string());
                out.push('\n');
                if writer.write_all(out.as_bytes()).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            Err(_) => break,
        }
    }
}
