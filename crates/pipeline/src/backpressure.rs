//! Bounded ingress channel with explicit backpressure drop accounting.

use core_model::{BenchError, ErrorCode};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, TrySendError};
use std::sync::Arc;

pub struct BackpressureChannel<T> {
    tx: mpsc::SyncSender<T>,
    dropped_frames: Arc<AtomicU64>,
    dropped_bytes: Arc<AtomicU64>,
}

impl<T> BackpressureChannel<T> {
    pub fn new(capacity: usize) -> (Self, mpsc::Receiver<T>) {
        let (tx, rx) = mpsc::sync_channel(capacity.max(1));
        (
            Self {
                tx,
                dropped_frames: Arc::new(AtomicU64::new(0)),
                dropped_bytes: Arc::new(AtomicU64::new(0)),
            },
            rx,
        )
    }

    /// Try to enqueue one item; on a full queue increments dropped counters and
    /// returns the frozen `BACKPRESSURE_DROPPED` error.
    pub fn try_send(&self, item: T, byte_len: usize) -> Result<(), BenchError> {
        match self.tx.try_send(item) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.dropped_frames.fetch_add(1, Ordering::SeqCst);
                self.dropped_bytes
                    .fetch_add(byte_len as u64, Ordering::SeqCst);
                Err(BenchError::new(
                    ErrorCode::BackpressureDropped,
                    "bounded ingress channel is full; frame dropped",
                    "Slow down the source or inspect consumer lag; gaps were recorded.",
                ))
            }
            Err(TrySendError::Disconnected(_)) => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                "ingress channel consumer stopped",
                "Restart the daemon.",
            )),
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::SeqCst)
    }

    pub fn dropped_bytes(&self) -> u64 {
        self.dropped_bytes.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_channel_reports_backpressure_and_counts_drops() {
        let (tx, rx) = BackpressureChannel::new(1);
        tx.try_send(1u32, 4).unwrap();
        let err = tx.try_send(2u32, 8).unwrap_err();
        assert_eq!(err.code, ErrorCode::BackpressureDropped);
        assert_eq!(tx.dropped_frames(), 1);
        assert_eq!(tx.dropped_bytes(), 8);
        assert_eq!(rx.recv().unwrap(), 1);
        tx.try_send(3u32, 4).unwrap();
        assert_eq!(rx.recv().unwrap(), 3);
    }
}
