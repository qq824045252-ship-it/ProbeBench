use core_model::{BenchError, EndpointId};

pub mod discovery;
pub mod microlink;
pub mod probe;
pub mod pty;
#[cfg(feature = "probe-rs-backend")]
pub mod probe_rs_backend;
pub mod serial;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortKind {
    Uart,
    RttVcp,
    MicrolinkRepl,
    RttSwd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPort {
    pub endpoint_id: EndpointId,
    pub path: String,
    pub kind: PortKind,
    pub usb_serial: Option<String>,
    pub interface_num: Option<String>,
}

/// Hardware transport abstraction implemented by serialport, probe-rs, and `pty` test stubs.
pub trait Transport {
    fn open(&mut self) -> Result<(), BenchError>;
    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BenchError>;
    fn write_all(&mut self, data: &[u8]) -> Result<(), BenchError>;
    fn close(&mut self);
}

/// In-memory loopback stub used for deterministic Stage 0/1 regression tests without real boards.
pub struct LoopbackStub {
    pub rx_queue: Vec<u8>,
    pub tx_log: Vec<u8>,
    opened: bool,
}

impl LoopbackStub {
    pub fn new(initial_rx: Vec<u8>) -> Self {
        Self {
            rx_queue: initial_rx,
            tx_log: Vec::new(),
            opened: false,
        }
    }
}

impl Transport for LoopbackStub {
    fn open(&mut self) -> Result<(), BenchError> {
        self.opened = true;
        Ok(())
    }

    fn read_chunk(&mut self, buf: &mut [u8]) -> Result<usize, BenchError> {
        let n = buf.len().min(self.rx_queue.len());
        buf[..n].copy_from_slice(&self.rx_queue[..n]);
        self.rx_queue.drain(..n);
        Ok(n)
    }

    fn write_all(&mut self, data: &[u8]) -> Result<(), BenchError> {
        self.tx_log.extend_from_slice(data);
        Ok(())
    }

    fn close(&mut self) {
        self.opened = false;
    }
}
