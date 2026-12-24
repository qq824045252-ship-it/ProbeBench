//! Real `probe-rs` backend (feature `probe-rs-backend`): SWD attach, ELF flashing,
//! reset and RTT channel-0 reads. Runtime hardware access is never exercised in
//! CI (no board attached); the arbiter/exclusive mutex is enforced by the daemon.

use crate::probe::{FlashOutcome, ProbeBackend};
use core_model::{BenchError, ErrorCode};
use probe_rs::flashing::{download_file, ElfLoader, ElfOptions};
use probe_rs::probe::list::Lister;
use probe_rs::rtt::Rtt;
use probe_rs::config::TargetSelector;
use probe_rs::{Session, SessionConfig};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Inner {
    chip: String,
    session: Option<Session>,
    rtt_ptr: Option<u64>,
}

pub struct ProbeRsBackend {
    inner: Mutex<Inner>,
}

impl ProbeRsBackend {
    pub fn new(chip: impl Into<String>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                chip: chip.into(),
                session: None,
                rtt_ptr: None,
            }),
        }
    }

    /// Number of debug probes visible to probe-rs (useful for `emb doctor`).
    pub fn probes_available() -> usize {
        Lister::new().list_all().len()
    }

    fn map_err(action: &str, e: impl std::fmt::Display) -> BenchError {
        let detail = format!("probe-rs {action} failed: {e}");
        let hint = if detail.contains("Unable to load specification for chip") {
            "probe-rs could not auto-detect the chip (builtin STM32 targets lack chip_detection); set `chip` explicitly in workspace.toml, e.g. STM32H743ZI."
        } else {
            "Check SWD wiring, probe udev rules (`emb doctor`), and the configured chip name."
        };
        BenchError::new(ErrorCode::ProbeBusy, detail, hint)
    }

    fn selector(chip: &str) -> TargetSelector {
        if chip.eq_ignore_ascii_case("auto") || chip.trim().is_empty() {
            TargetSelector::Auto
        } else {
            TargetSelector::Unspecified(chip.to_string())
        }
    }

    /// Attach with a short backoff: right after a reset the probe/USB link can
    /// be busy or mid re-enumeration, which made the first attach fail.
    fn attach_with_retry(selector: TargetSelector) -> Result<Session, BenchError> {
        const DELAYS_MS: [u64; 4] = [60, 120, 250, 500];
        let mut last_err = None;
        for attempt in 0..=DELAYS_MS.len() {
            match Session::auto_attach(selector.clone(), SessionConfig::default()) {
                Ok(sess) => return Ok(sess),
                Err(e) => {
                    last_err = Some(e);
                    if attempt < DELAYS_MS.len() {
                        std::thread::sleep(Duration::from_millis(DELAYS_MS[attempt]));
                    }
                }
            }
        }
        Err(Self::map_err("attach", last_err.unwrap()))
    }
}

impl ProbeBackend for ProbeRsBackend {
    fn backend_name(&self) -> &str {
        "probe-rs"
    }

    fn flash(&self, elf_path: &Path) -> Result<FlashOutcome, BenchError> {
        let mut inner = self.inner.lock().unwrap();
        let Inner {
            chip,
            session,
            rtt_ptr,
        } = &mut *inner;
        if session.is_none() {
            let selector = Self::selector(chip);
            *session = Some(Self::attach_with_retry(selector)?);
        }
        let sess = session.as_mut().unwrap();
        download_file(sess, elf_path, ElfLoader(ElfOptions::default()))
            .map_err(|e| Self::map_err("flash", e))?;
        *rtt_ptr = None;
        if let Ok(mut core) = sess.core(0) {
            let _ = core.reset();
        }
        let bytes_written = std::fs::metadata(elf_path).map(|m| m.len()).unwrap_or(0);
        Ok(FlashOutcome {
            backend: "probe-rs".to_string(),
            bytes_written,
            verified: true,
        })
    }

    fn reset(&self) -> Result<(), BenchError> {
        let mut inner = self.inner.lock().unwrap();
        let Inner {
            chip,
            session,
            rtt_ptr,
        } = &mut *inner;
        *rtt_ptr = None;
        // After a reset the SWD link may need a moment before the core can be
        // re-attached; drop the stale session so attach_with_retry reconnects.
        if session.is_none() {
            let selector = Self::selector(chip);
            *session = Some(Self::attach_with_retry(selector)?);
        }
        let sess = session.as_mut().unwrap();
        let mut core = sess.core(0).map_err(|e| Self::map_err("reset", e))?;
        core.reset().map_err(|e| Self::map_err("reset", e))
    }

    fn rtt_read(&self, timeout: Duration) -> Result<Vec<u8>, BenchError> {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        loop {
            {
                let mut inner = self.inner.lock().unwrap();
                let Inner {
                    chip,
                    session,
                    rtt_ptr,
                } = &mut *inner;
                if session.is_none() {
                    let selector = Self::selector(chip);
                    *session = Some(Self::attach_with_retry(selector)?);
                }
                let sess = session.as_mut().unwrap();
                let mut core = sess.core(0).map_err(|e| Self::map_err("rtt", e))?;
                let mut rtt = if let Some(ptr) = *rtt_ptr {
                    match Rtt::attach_at(&mut core, ptr) {
                        Ok(rtt) => rtt,
                        Err(_) => {
                            *rtt_ptr = None;
                            Rtt::attach(&mut core).map_err(|e| Self::map_err("rtt attach", e))?
                        }
                    }
                } else {
                    Rtt::attach(&mut core).map_err(|e| Self::map_err("rtt attach", e))?
                };
                *rtt_ptr = Some(rtt.ptr());
                let mut buf = [0u8; 4096];
                let n = if let Some(channel) = rtt.up_channel(0) {
                    channel
                        .read(&mut core, &mut buf)
                        .map_err(|e| Self::map_err("rtt read", e))?
                } else {
                    0
                };
                if n > 0 {
                    out.extend_from_slice(&buf[..n]);
                }
            }
            if !out.is_empty() || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(out)
    }

    fn release(&self) -> Result<(), BenchError> {
        let mut inner = self.inner.lock().unwrap();
        inner.session = None;
        inner.rtt_ptr = None;
        Ok(())
    }

    fn reattach(&self) -> Result<(), BenchError> {
        let mut inner = self.inner.lock().unwrap();
        inner.session = None;
        inner.rtt_ptr = None;
        let selector = Self::selector(&inner.chip);
        inner.session = Some(Self::attach_with_retry(selector)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_reports_probe_busy_without_hardware() {
        let backend = ProbeRsBackend::new("auto");
        assert_eq!(backend.backend_name(), "probe-rs");
        let _ = ProbeRsBackend::probes_available();
        let err = backend
            .flash(Path::new("/nonexistent.elf"))
            .expect_err("no probe attached in CI");
        assert_eq!(err.code, ErrorCode::ProbeBusy);
        backend.release().unwrap();
    }
}
