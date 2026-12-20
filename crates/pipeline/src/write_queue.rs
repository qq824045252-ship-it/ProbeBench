//! Per-device single serial transaction write queue.
//!
//! All writes to one physical port go through one worker thread in FIFO order so
//! payloads can never interleave (Invariant #2).

use core_model::{BenchError, ErrorCode};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use transport::Transport;

struct WriteJob {
    data: Vec<u8>,
    reply: Option<mpsc::Sender<Result<(), BenchError>>>,
}

pub struct WriteQueue {
    tx: Option<mpsc::Sender<WriteJob>>,
    handle: Option<JoinHandle<()>>,
}

impl WriteQueue {
    pub fn spawn(writer: Arc<Mutex<Box<dyn Transport + Send>>>) -> Self {
        let (tx, rx) = mpsc::channel::<WriteJob>();
        let handle = std::thread::Builder::new()
            .name("emb-write-queue".into())
            .spawn(move || {
                for job in rx {
                    let result = {
                        let mut guard = match writer.lock() {
                            Ok(g) => g,
                            Err(_) => {
                                if let Some(reply) = job.reply {
                                    let _ = reply.send(Err(BenchError::new(
                                        ErrorCode::ProbeBusy,
                                        "transport mutex poisoned",
                                        "Restart the daemon.",
                                    )));
                                }
                                continue;
                            }
                        };
                        guard.write_all(&job.data)
                    };
                    if let Some(reply) = job.reply {
                        let _ = reply.send(result);
                    }
                }
            })
            .expect("spawn write queue thread");
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    /// Enqueue and wait for the write result (bounded by the underlying timeout).
    pub fn enqueue(&self, data: Vec<u8>) -> Result<(), BenchError> {
        self.enqueue_timeout(data, Duration::from_secs(5))
    }

    pub fn enqueue_timeout(&self, data: Vec<u8>, timeout: Duration) -> Result<(), BenchError> {
        let Some(tx) = &self.tx else {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                "write queue is shut down",
                "Reconnect the port or restart the daemon.",
            ));
        };
        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(WriteJob {
            data,
            reply: Some(reply_tx),
        })
        .map_err(|_| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                "write queue worker stopped",
                "Reconnect the port or restart the daemon.",
            )
        })?;
        match reply_rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(RecvTimeoutError::Timeout) => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                "write timed out waiting for serial port",
                "Check that the port is not blocked by an external program.",
            )),
            Err(RecvTimeoutError::Disconnected) => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                "write queue worker stopped",
                "Reconnect the port or restart the daemon.",
            )),
        }
    }

    /// Fire-and-forget enqueue (used for MicroLink init commands).
    pub fn enqueue_async(&self, data: Vec<u8>) -> Result<(), BenchError> {
        let Some(tx) = &self.tx else {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                "write queue is shut down",
                "Reconnect the port or restart the daemon.",
            ));
        };
        tx.send(WriteJob { data, reply: None }).map_err(|_| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                "write queue worker stopped",
                "Reconnect the port or restart the daemon.",
            )
        })
    }

    pub fn shutdown(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WriteQueue {
    fn drop(&mut self) {
        self.tx.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_model::BenchError;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct RecordingTransport {
        out: Arc<Mutex<Vec<u8>>>,
        in_flight: Arc<AtomicUsize>,
        overlap: Arc<AtomicUsize>,
    }

    impl Transport for RecordingTransport {
        fn open(&mut self) -> Result<(), BenchError> {
            Ok(())
        }
        fn read_chunk(&mut self, _buf: &mut [u8]) -> Result<usize, BenchError> {
            Ok(0)
        }
        fn write_all(&mut self, data: &[u8]) -> Result<(), BenchError> {
            if self.in_flight.fetch_add(1, Ordering::SeqCst) != 0 {
                self.overlap.fetch_add(1, Ordering::SeqCst);
            }
            // Write in two chunks with a pause to expose any interleaving.
            let mid = data.len() / 2;
            self.out.lock().unwrap().extend_from_slice(&data[..mid]);
            std::thread::sleep(Duration::from_micros(200));
            self.out.lock().unwrap().extend_from_slice(&data[mid..]);
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }
        fn close(&mut self) {}
    }

    #[test]
    fn concurrent_enqueues_never_interleave_and_keep_fifo() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let overlap = Arc::new(AtomicUsize::new(0));
        let transport: Box<dyn Transport + Send> = Box::new(RecordingTransport {
            out: out.clone(),
            in_flight,
            overlap: overlap.clone(),
        });
        let writer = Arc::new(Mutex::new(transport));
        let queue = Arc::new(WriteQueue::spawn(writer));
        let mut handles = Vec::new();
        for t in 0..4 {
            let q = queue.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10 {
                    let payload = format!("<{t}:{i}>").into_bytes();
                    q.enqueue(payload).unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(overlap.load(Ordering::SeqCst), 0, "writes overlapped");
        let bytes = out.lock().unwrap().clone();
        let text = String::from_utf8(bytes).unwrap();
        // Every payload must appear intact and contiguous.
        let mut pos = 0;
        let mut count = 0;
        while pos < text.len() {
            let end = text[pos..].find('>').map(|i| pos + i + 1).unwrap();
            let piece = &text[pos..end];
            assert!(piece.starts_with('<') && piece.ends_with('>'), "interleaved: {piece}");
            pos = end;
            count += 1;
        }
        assert_eq!(count, 40);
    }
}
