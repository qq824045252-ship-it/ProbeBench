//! Probe access arbitration (Invariant #2: long transactions are R/W exclusive)
//! plus the probe backend trait (probe-rs adapter is feature-gated; mock for tests).

use core_model::{BenchError, ErrorCode};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapRecord {
    pub start_ts_ns: i64,
    pub end_ts_ns: i64,
    pub reason: String,
}

struct ArbiterState {
    readers: usize,
    exclusive: bool,
    waiting_writers: usize,
    gaps: Vec<GapRecord>,
}

/// Per-probe reader/writer arbiter.
///
/// Normal RTT/SWD reads take shared read guards; `flash`/`reset` take an exclusive
/// guard that blocks new readers, waits for in-flight readers to drain, and records
/// a gap for the suspended interval.
pub struct ProbeArbiter {
    probe_name: String,
    state: Mutex<ArbiterState>,
    cv: Condvar,
    origin: Instant,
}

impl ProbeArbiter {
    pub fn new(probe_name: impl Into<String>) -> Self {
        Self {
            probe_name: probe_name.into(),
            state: Mutex::new(ArbiterState {
                readers: 0,
                exclusive: false,
                waiting_writers: 0,
                gaps: Vec::new(),
            }),
            cv: Condvar::new(),
            origin: Instant::now(),
        }
    }

    pub fn probe_name(&self) -> &str {
        &self.probe_name
    }

    fn now_ns(&self) -> i64 {
        self.origin.elapsed().as_nanos() as i64
    }

    /// Acquire a shared read guard (blocks while an exclusive transaction is active
    /// or a writer is waiting, giving writers priority to avoid starvation).
    pub fn begin_read(&self) -> ReadGuard<'_> {
        let mut state = self.state.lock().unwrap();
        while state.exclusive || state.waiting_writers > 0 {
            state = self.cv.wait(state).unwrap();
        }
        state.readers += 1;
        ReadGuard { arbiter: self }
    }

    /// Acquire the exclusive long-transaction guard.
    pub fn begin_exclusive(&self, reason: impl Into<String>) -> ExclusiveGuard<'_> {
        let reason = reason.into();
        let mut state = self.state.lock().unwrap();
        state.waiting_writers += 1;
        while state.exclusive || state.readers > 0 {
            state = self.cv.wait(state).unwrap();
        }
        state.waiting_writers -= 1;
        state.exclusive = true;
        let start_ts_ns = self.now_ns();
        drop(state);
        ExclusiveGuard {
            arbiter: self,
            start_ts_ns,
            reason,
        }
    }

    pub fn gaps(&self) -> Vec<GapRecord> {
        self.state.lock().unwrap().gaps.clone()
    }

    pub fn active_readers(&self) -> usize {
        self.state.lock().unwrap().readers
    }

    pub fn is_exclusive(&self) -> bool {
        self.state.lock().unwrap().exclusive
    }

    pub fn waiting_writers(&self) -> usize {
        self.state.lock().unwrap().waiting_writers
    }
}

pub struct ReadGuard<'a> {
    arbiter: &'a ProbeArbiter,
}

impl Drop for ReadGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.arbiter.state.lock().unwrap();
        state.readers = state.readers.saturating_sub(1);
        self.arbiter.cv.notify_all();
    }
}

pub struct ExclusiveGuard<'a> {
    arbiter: &'a ProbeArbiter,
    start_ts_ns: i64,
    reason: String,
}

impl ExclusiveGuard<'_> {
    pub fn start_ts_ns(&self) -> i64 {
        self.start_ts_ns
    }
}

impl Drop for ExclusiveGuard<'_> {
    fn drop(&mut self) {
        let end_ts_ns = self.arbiter.now_ns();
        let mut state = self.arbiter.state.lock().unwrap();
        state.exclusive = false;
        state.gaps.push(GapRecord {
            start_ts_ns: self.start_ts_ns,
            end_ts_ns,
            reason: self.reason.clone(),
        });
        self.arbiter.cv.notify_all();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlashOutcome {
    pub backend: String,
    pub bytes_written: u64,
    pub verified: bool,
}

/// Hardware probe operations. Implementations must be `Send + Sync`; the daemon
/// wraps every long operation in a [`ProbeArbiter`] exclusive guard.
pub trait ProbeBackend: Send + Sync {
    fn backend_name(&self) -> &str;
    fn flash(&self, elf_path: &Path) -> Result<FlashOutcome, BenchError>;
    fn reset(&self) -> Result<(), BenchError>;
    fn rtt_read(&self, timeout: Duration) -> Result<Vec<u8>, BenchError>;
    fn release(&self) -> Result<(), BenchError>;
    fn reattach(&self) -> Result<(), BenchError>;
}

/// Deterministic probe backend for pty/CI regressions (records call counts).
pub struct MockProbeBackend {
    name: String,
    state: Mutex<MockProbeState>,
    rtt_rx: Mutex<VecDeque<u8>>,
    flash_calls: AtomicU32,
    reset_calls: AtomicU32,
    release_calls: AtomicU32,
    reattach_calls: AtomicU32,
    flash_delay: Duration,
}

#[derive(Default)]
struct MockProbeState {
    fail_next_flash: bool,
    last_flash_path: Option<String>,
}

impl MockProbeBackend {
    pub fn new() -> Self {
        Self {
            name: "mock-probe".into(),
            state: Mutex::new(MockProbeState::default()),
            rtt_rx: Mutex::new(VecDeque::new()),
            flash_calls: AtomicU32::new(0),
            reset_calls: AtomicU32::new(0),
            release_calls: AtomicU32::new(0),
            reattach_calls: AtomicU32::new(0),
            flash_delay: Duration::from_millis(80),
        }
    }

    pub fn with_flash_delay(delay: Duration) -> Self {
        let mut m = Self::new();
        m.flash_delay = delay;
        m
    }

    pub fn push_rtt(&self, bytes: &[u8]) {
        let mut q = self.rtt_rx.lock().unwrap();
        q.extend(bytes.iter().copied());
    }

    pub fn fail_next_flash(&self) {
        self.state.lock().unwrap().fail_next_flash = true;
    }

    pub fn flash_calls(&self) -> u32 {
        self.flash_calls.load(Ordering::SeqCst)
    }

    pub fn reset_calls(&self) -> u32 {
        self.reset_calls.load(Ordering::SeqCst)
    }

    pub fn release_calls(&self) -> u32 {
        self.release_calls.load(Ordering::SeqCst)
    }

    pub fn reattach_calls(&self) -> u32 {
        self.reattach_calls.load(Ordering::SeqCst)
    }

    pub fn last_flash_path(&self) -> Option<String> {
        self.state.lock().unwrap().last_flash_path.clone()
    }
}

impl Default for MockProbeBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl ProbeBackend for MockProbeBackend {
    fn backend_name(&self) -> &str {
        &self.name
    }

    fn flash(&self, elf_path: &Path) -> Result<FlashOutcome, BenchError> {
        self.flash_calls.fetch_add(1, Ordering::SeqCst);
        {
            let mut state = self.state.lock().unwrap();
            state.last_flash_path = Some(elf_path.to_string_lossy().into_owned());
            if state.fail_next_flash {
                state.fail_next_flash = false;
                return Err(BenchError::new(
                    ErrorCode::ProbeBusy,
                    "mock flash failure",
                    "Reconnect probe and retry.",
                ));
            }
        }
        // Simulate a second-scale long transaction window for mutex tests.
        std::thread::sleep(self.flash_delay);
        let bytes_written = std::fs::metadata(elf_path).map(|m| m.len()).unwrap_or(0);
        Ok(FlashOutcome {
            backend: self.name.clone(),
            bytes_written,
            verified: true,
        })
    }

    fn reset(&self) -> Result<(), BenchError> {
        self.reset_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn rtt_read(&self, timeout: Duration) -> Result<Vec<u8>, BenchError> {
        let deadline = Instant::now() + timeout;
        loop {
            {
                let mut q = self.rtt_rx.lock().unwrap();
                if !q.is_empty() {
                    let out: Vec<u8> = q.drain(..).collect();
                    return Ok(out);
                }
            }
            if Instant::now() >= deadline {
                return Ok(Vec::new());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn release(&self) -> Result<(), BenchError> {
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn reattach(&self) -> Result<(), BenchError> {
        self.reattach_calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{mpsc, Arc};

    #[test]
    fn exclusive_guard_waits_for_readers_and_blocks_new_reads() {
        let arbiter = Arc::new(ProbeArbiter::new("probe0"));
        let inside = Arc::new(AtomicU32::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let a = arbiter.clone();
            let inside = inside.clone();
            let stop = stop.clone();
            handles.push(std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    let _g = a.begin_read();
                    inside.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(4));
                    inside.fetch_sub(1, Ordering::SeqCst);
                }
            }));
        }

        // Wait until readers are active.
        let deadline = Instant::now() + Duration::from_secs(2);
        while arbiter.active_readers() == 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(arbiter.active_readers() > 0);

        // Writer takes exclusive; while held no reader may be inside.
        let (tx, rx) = mpsc::channel();
        let a2 = arbiter.clone();
        let inside2 = inside.clone();
        let writer = std::thread::spawn(move || {
            let _ex = a2.begin_exclusive("flash");
            let readers_inside = inside2.load(Ordering::SeqCst);
            // A new reader must block while exclusive is held.
            let (rtx, rrx) = mpsc::channel();
            let a3 = a2.clone();
            std::thread::spawn(move || {
                let _g = a3.begin_read();
                let _ = rtx.send(());
            });
            let blocked = rrx.recv_timeout(Duration::from_millis(80)).is_err();
            let gaps_during = a2.gaps().len();
            let _ = tx.send((readers_inside, blocked, gaps_during));
            std::thread::sleep(Duration::from_millis(30));
        });
        let (readers_inside, blocked, gaps_during) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(readers_inside, 0, "exclusive guard must wait for readers to drain");
        assert!(blocked, "new readers must block during exclusive transaction");
        assert_eq!(gaps_during, 0, "gap is recorded when exclusive guard drops");
        writer.join().unwrap();

        let gaps = arbiter.gaps();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].reason, "flash");
        assert!(gaps[0].end_ts_ns >= gaps[0].start_ts_ns);

        stop.store(true, Ordering::SeqCst);
        for h in handles {
            h.join().unwrap();
        }
    }

    #[test]
    fn writers_are_preferred_over_new_readers() {
        let arbiter = Arc::new(ProbeArbiter::new("probe1"));
        let reader = arbiter.begin_read();
        let (started_tx, started_rx) = mpsc::channel();
        let a2 = arbiter.clone();
        let writer = std::thread::spawn(move || {
            let _ex = a2.begin_exclusive("reset");
            let _ = started_tx.send(());
        });
        // Give writer a moment to queue itself.
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(arbiter.waiting_writers(), 1);
        // New reader must wait behind the queued writer.
        let (rtx, rrx) = mpsc::channel();
        let a3 = arbiter.clone();
        std::thread::spawn(move || {
            let _g = a3.begin_read();
            let _ = rtx.send(());
        });
        assert!(rrx.recv_timeout(Duration::from_millis(50)).is_err());
        drop(reader);
        writer.join().unwrap();
        started_rx.recv_timeout(Duration::from_millis(200)).unwrap();
        // Writer has finished; reader proceeds.
        rrx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(arbiter.gaps().len(), 1);
    }

    #[test]
    fn mock_probe_records_calls_and_rtt_bytes() {
        let mock = MockProbeBackend::new();
        mock.push_rtt(b"abc");
        assert_eq!(mock.rtt_read(Duration::from_millis(10)).unwrap(), b"abc");
        assert!(mock.rtt_read(Duration::from_millis(5)).unwrap().is_empty());
        let out = mock.flash(Path::new("/nonexistent.elf")).unwrap();
        assert_eq!(mock.flash_calls(), 1);
        assert_eq!(out.backend, "mock-probe");
        mock.reset().unwrap();
        mock.release().unwrap();
        mock.reattach().unwrap();
        assert_eq!(mock.reset_calls(), 1);
        assert_eq!(mock.release_calls(), 1);
        assert_eq!(mock.reattach_calls(), 1);
    }
}
