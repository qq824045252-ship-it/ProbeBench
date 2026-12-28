use core_model::{AdminIntent, BenchError, ErrorCode};
use std::collections::HashSet;

pub mod backpressure;
pub mod decode;
pub mod protocol;
pub mod ring;
pub mod sampling;
pub mod state;
pub mod sync_align;
pub mod write_queue;

pub const JUSTFLOAT_TAIL: [u8; 4] = [0x00, 0x00, 0x80, 0x7f];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GrantLevel {
    Tx,
    Flash,
}

/// Headless-first authorization guard enforcing `人 > AI` and immediate `GRANT_REQUIRED`.
#[derive(Debug, Default)]
pub struct AuthGuard {
    pub human_lock: bool,
    pub gpui_online: bool,
    grants: HashSet<(String, GrantLevel)>,
}

impl AuthGuard {
    pub fn grant(&mut self, device_id: impl Into<String>, level: GrantLevel) {
        self.grants.insert((device_id.into(), level));
    }

    pub fn check_write(
        &self,
        device_id: &str,
        intent: AdminIntent,
        required: GrantLevel,
    ) -> Result<(), BenchError> {
        if self.human_lock {
            return Err(BenchError::new(
                ErrorCode::LockedByHuman,
                "human takeover lock is active",
                "Do not retry; ask the human to run `emb ctl unlock` (or run it yourself).",
            ));
        }
        if intent == AdminIntent::PausedByHuman {
            return Err(BenchError::new(
                ErrorCode::PausedByHuman,
                format!("device `{device_id}` was paused by human"),
                format!("Do not reconnect or retry; ask the human to run `emb ctl resume --device-id {device_id}` (or run it yourself)."),
            ));
        }
        if intent == AdminIntent::ReleasedToExternal {
            return Err(BenchError::new(
                ErrorCode::ProbeBusy,
                format!("device `{device_id}` is released to an external tool"),
                "Do not retry while released; call `emb act --action reattach` after the external IDE finishes.",
            ));
        }
        if self.grants.contains(&(device_id.to_string(), required))
            || (required == GrantLevel::Tx && self.grants.contains(&(device_id.to_string(), GrantLevel::Flash)))
        {
            return Ok(());
        }
        let flag = match required {
            GrantLevel::Tx => format!("--grant-tx={device_id}"),
            GrantLevel::Flash => format!("--grant-flash={device_id}"),
        };
        if !self.gpui_online {
            return Err(BenchError::new(
                ErrorCode::GrantRequired,
                format!("headless write to `{device_id}` lacks session grant"),
                format!("Re-run with `{flag}` to explicitly grant this session."),
            ));
        }
        Err(BenchError::new(
            ErrorCode::GrantRequired,
            format!("awaiting human approval for `{device_id}`"),
            format!("Approve via UI or re-run with `{flag}`."),
        ))
    }
}

/// Validates and parses one VOFA+ JustFloat frame (excluding tail), rejecting NaN/Inf and wrong length.
pub fn parse_justfloat_frame(frame: &[u8], expected_channels: usize) -> Option<Vec<f32>> {
    if frame.len() != expected_channels * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(expected_channels);
    for chunk in frame.as_chunks::<4>().0 {
        let val = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        if !val.is_finite() {
            return None;
        }
        out.push(val);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_guard_precedence() {
        let mut g = AuthGuard::default();
        g.grant("mcu1", GrantLevel::Flash);
        assert!(g.check_write("mcu1", AdminIntent::Auto, GrantLevel::Tx).is_ok());

        let paused = g.check_write("mcu1", AdminIntent::PausedByHuman, GrantLevel::Tx).unwrap_err();
        assert_eq!(paused.code, ErrorCode::PausedByHuman);

        g.human_lock = true;
        let locked = g.check_write("mcu1", AdminIntent::Auto, GrantLevel::Tx).unwrap_err();
        assert_eq!(locked.code, ErrorCode::LockedByHuman);
    }

    #[test]
    fn headless_returns_grant_required_immediately() {
        let g = AuthGuard::default();
        let err = g.check_write("mcu2", AdminIntent::Auto, GrantLevel::Flash).unwrap_err();
        assert_eq!(err.code, ErrorCode::GrantRequired);
        assert!(err.recovery_hint.contains("--grant-flash=mcu2"));
    }

    #[test]
    fn justfloat_rejects_nan_and_wrong_length() {
        let good: Vec<u8> = [1.5f32.to_le_bytes(), (-2.0f32).to_le_bytes()].concat();
        assert_eq!(parse_justfloat_frame(&good, 2), Some(vec![1.5, -2.0]));
        let nan: Vec<u8> = [f32::NAN.to_le_bytes(), 1.0f32.to_le_bytes()].concat();
        assert_eq!(parse_justfloat_frame(&nan, 2), None);
        assert_eq!(parse_justfloat_frame(&good[..4], 2), None);
    }
}
