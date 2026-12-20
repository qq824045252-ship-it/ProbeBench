//! `pty` pseudo-serial fixture used by Stage 0/1 regression tests.
//!
//! The fake device side writes/reads the master fd; the daemon under test opens
//! [`PtyPair::slave_path`] exactly like a real `/dev/ttyACM*` serial port.

use core_model::{BenchError, ErrorCode};
use nix::fcntl::{fcntl, FcntlArg, OFlag};
use nix::poll::{poll, PollFd, PollFlags, PollTimeout};
use nix::pty::openpty;
use nix::sys::termios::{cfmakeraw, tcgetattr, tcsetattr, SetArg};
use nix::unistd::{read, write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct PtyPair {
    master: OwnedFd,
    slave: OwnedFd,
    slave_path: PathBuf,
}

impl PtyPair {
    pub fn new() -> Result<Self, BenchError> {
        let pty = openpty(None, None).map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("failed to allocate pty pair: {e}"),
                "Check that /dev/ptmx is available and the process has permission to open it.",
            )
        })?;
        // Put the slave in raw mode so no echo / line discipline interferes.
        if let Ok(mut termios) = tcgetattr(&pty.slave) {
            cfmakeraw(&mut termios);
            let _ = tcsetattr(&pty.slave, SetArg::TCSANOW, &termios);
        }
        // Keep the master non-blocking for deterministic fixture writes.
        if let Ok(flags) = fcntl(&pty.master, FcntlArg::F_GETFL) {
            let mut flags = OFlag::from_bits_truncate(flags);
            flags.insert(OFlag::O_NONBLOCK);
            let _ = fcntl(&pty.master, FcntlArg::F_SETFL(flags));
        }
        let slave_path = std::fs::read_link(format!("/proc/self/fd/{}", pty.slave.as_raw_fd()))
            .map_err(|e| {
                BenchError::new(
                    ErrorCode::ProbeBusy,
                    format!("failed to resolve pty slave path: {e}"),
                    "Ensure /proc is mounted.",
                )
            })?;
        Ok(Self {
            master: pty.master,
            slave: pty.slave,
            slave_path,
        })
    }

    pub fn slave_path(&self) -> &Path {
        &self.slave_path
    }

    pub fn slave_path_string(&self) -> String {
        self.slave_path.to_string_lossy().into_owned()
    }

    pub fn master_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.master.as_fd()
    }

    /// Write bytes from the fake-device side into the serial slave's RX stream.
    pub fn write_master(&self, data: &[u8]) -> Result<(), BenchError> {
        let mut off = 0;
        while off < data.len() {
            match write(self.master.as_fd(), &data[off..]) {
                Ok(0) => break,
                Ok(n) => off += n,
                Err(nix::errno::Errno::EAGAIN) => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(nix::errno::Errno::EINTR) => continue,
                Err(e) => {
                    return Err(BenchError::new(
                        ErrorCode::ProbeBusy,
                        format!("pty master write failed: {e}"),
                        "The pty fixture may have been closed.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Read bytes that the daemon wrote to the serial slave (TX side of fixture).
    pub fn read_master_timeout(
        &self,
        buf: &mut [u8],
        timeout: Duration,
    ) -> Result<usize, BenchError> {
        let mut fds = [PollFd::new(self.master.as_fd(), PollFlags::POLLIN)];
        let ms = timeout.as_millis().min(i32::MAX as u128) as u16;
        let ready = poll(&mut fds, PollTimeout::from(ms)).map_err(|e| {
            BenchError::new(
                ErrorCode::ProbeBusy,
                format!("pty poll failed: {e}"),
                "The pty fixture may have been closed.",
            )
        })?;
        if ready == 0 || !fds[0].revents().unwrap_or(PollFlags::empty()).contains(PollFlags::POLLIN)
        {
            return Ok(0);
        }
        match read(self.master.as_fd(), buf) {
            Ok(n) => Ok(n),
            Err(nix::errno::Errno::EAGAIN) => Ok(0),
            Err(nix::errno::Errno::EINTR) => Ok(0),
            Err(e) => Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("pty master read failed: {e}"),
                "The pty fixture may have been closed.",
            )),
        }
    }

    /// Read until `needle` appears or `timeout` elapses (helper for REPL/init assertions).
    pub fn read_master_until(&self, needle: &[u8], timeout: Duration) -> Vec<u8> {
        let deadline = std::time::Instant::now() + timeout;
        let mut acc = Vec::new();
        while std::time::Instant::now() < deadline {
            let mut buf = [0u8; 1024];
            if let Ok(n) = self.read_master_timeout(&mut buf, Duration::from_millis(10)) {
                if n > 0 {
                    acc.extend_from_slice(&buf[..n]);
                    if acc.windows(needle.len()).any(|w| w == needle) {
                        break;
                    }
                }
            }
        }
        acc
    }

    /// Keep the slave fd alive for the lifetime of the fixture; expose raw fd for tests.
    pub fn slave_raw_fd(&self) -> i32 {
        self.slave.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serial::{SerialConfig, SerialTransport};
    use crate::Transport;

    #[test]
    fn pty_roundtrip_through_serial_transport() {
        let pty = PtyPair::new().unwrap();
        let mut transport =
            SerialTransport::open_path(pty.slave_path_string().as_str(), &SerialConfig::default())
                .unwrap();
        pty.write_master(b"hello\n").unwrap();
        let mut buf = [0u8; 64];
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut got = Vec::new();
        while got.len() < 6 && std::time::Instant::now() < deadline {
            let n = transport.read_chunk(&mut buf).unwrap();
            if n > 0 {
                got.extend_from_slice(&buf[..n]);
            }
        }
        assert_eq!(got, b"hello\n");

        transport.write_all(b"world").unwrap();
        let mut rx = [0u8; 32];
        let n = pty
            .read_master_timeout(&mut rx, Duration::from_millis(500))
            .unwrap();
        assert_eq!(&rx[..n], b"world");
        transport.close();
    }
}
