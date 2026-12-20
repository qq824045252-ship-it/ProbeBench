//! Real Linux serial transport (`serialport`, no libudev dependency) with
//! DTR/RTS initial levels and bounded read timeouts.

use crate::Transport;
use core_model::{BenchError, ErrorCode};
use std::io::{ErrorKind, Read, Write};
use std::time::Duration;

#[derive(Debug, Clone, Copy)]
pub struct SerialConfig {
    pub baud: u32,
    /// Keep DTR de-asserted (low) on open to avoid accidental MCU reset.
    pub dtr_low: bool,
    /// Keep RTS de-asserted (low) on open.
    pub rts_low: bool,
    pub read_timeout_ms: u64,
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self {
            baud: 115200,
            dtr_low: true,
            rts_low: true,
            read_timeout_ms: 20,
        }
    }
}

pub struct SerialTransport {
    path: String,
    config: SerialConfig,
    port: Option<Box<dyn serialport::SerialPort>>,
}

impl SerialTransport {
    /// Construct a transport bound to `path`; actual open happens in [`Transport::open`]
    /// so reconnect logic can retry uniformly.
    pub fn new(path: impl Into<String>, config: SerialConfig) -> Self {
        Self {
            path: path.into(),
            config,
            port: None,
        }
    }

    /// Convenience constructor that opens immediately.
    pub fn open_path(path: &str, config: &SerialConfig) -> Result<Self, BenchError> {
        let mut t = Self::new(path, *config);
        t.open()?;
        Ok(t)
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn set_dtr(&mut self, low: bool) -> Result<(), BenchError> {
        if let Some(port) = self.port.as_mut() {
            // serialport's bool maps to the DTR control line assertion; pty slaves
            // may reject the ioctl, which is fine for virtual fixtures.
            let _ = port.write_data_terminal_ready(!low);
        }
        Ok(())
    }

    pub fn set_rts(&mut self, low: bool) -> Result<(), BenchError> {
        if let Some(port) = self.port.as_mut() {
            let _ = port.write_request_to_send(!low);
        }
        Ok(())
    }

    fn map_err(&self, action: &str, e: impl std::fmt::Display) -> BenchError {
        BenchError::new(
            ErrorCode::ProbeBusy,
            format!("serial {action} `{}` failed: {e}", self.path),
            "Check cable/permissions (`emb doctor`) and that the port is not opened by another process.",
        )
    }
}

impl Transport for SerialTransport {
    fn open(&mut self) -> Result<(), BenchError> {
        if self.port.is_some() {
            return Ok(());
        }
        let mut port = serialport::new(&self.path, self.config.baud)
            .timeout(Duration::from_millis(self.config.read_timeout_ms))
            .open()
            .map_err(|e| self.map_err("open", e))?;
        // Best-effort initial control-line levels (pty/virtual ports may not support ioctl).
        let _ = port.write_data_terminal_ready(!self.config.dtr_low);
        let _ = port.write_request_to_send(!self.config.rts_low);
        self.port = Some(port);
        Ok(())
    }

    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BenchError> {
        let Some(port) = self.port.as_mut() else {
            return Err(self.map_err("read", "port is closed"));
        };
        match port.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => Ok(0),
            Err(e) if e.kind() == ErrorKind::Interrupted => Ok(0),
            Err(e) => Err(self.map_err("read", e)),
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), BenchError> {
        let path = self.path.clone();
        let Some(port) = self.port.as_mut() else {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("serial write `{path}` failed: port is closed"),
                "Reconnect the serial port or run `emb doctor`.",
            ));
        };
        let map = |action: &str, e: std::io::Error| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("serial {action} `{path}` failed: {e}"),
                "Check cable/permissions (`emb doctor`) and that the port is not opened by another process.",
            )
        };
        port.write_all(data).map_err(|e| map("write", e))?;
        port.flush().map_err(|e| map("flush", e))
    }

    fn close(&mut self) {
        self.port = None;
    }
}
