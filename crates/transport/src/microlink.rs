//! MicroLink REPL preset (`>>>` prompt -> auto `RTTView.start()` / `vofa.send`).

use std::time::{Duration, Instant};

pub const MICROLINK_PROMPT: &[u8] = b">>>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoInitMode {
    RttStart,
    VofaWatch,
}

impl AutoInitMode {
    pub fn from_config(value: Option<&str>) -> Self {
        match value.unwrap_or("vofa_watch") {
            "rtt_start" => AutoInitMode::RttStart,
            _ => AutoInitMode::VofaWatch,
        }
    }
}

/// Stateful REPL preset: waits for the MicroLink prompt, emits init commands once,
/// and can re-emit them after flash/reset to restore sampling.
#[derive(Debug, Clone)]
pub struct MicrolinkReplPreset {
    mode: AutoInitMode,
    watch_symbols: Vec<String>,
    tail: Vec<u8>,
    initialized: bool,
    init_count: u32,
}

impl MicrolinkReplPreset {
    pub fn new(mode: Option<&str>, watch_symbols: &[String]) -> Self {
        Self {
            mode: AutoInitMode::from_config(mode),
            watch_symbols: watch_symbols.to_vec(),
            tail: Vec::new(),
            initialized: false,
            init_count: 0,
        }
    }

    pub fn mode(&self) -> AutoInitMode {
        self.mode
    }

    pub fn initialized(&self) -> bool {
        self.initialized
    }

    pub fn init_count(&self) -> u32 {
        self.init_count
    }

    /// Commands to send when the prompt is detected (or after flash recovery).
    pub fn init_commands(&self) -> Vec<String> {
        // MicroPython REPL: evaluate `RTTView.start` alone only returns the
        // bound method object; call it with `()` to actually start RTTView.
        let mut cmds = vec!["RTTView.start()".to_string()];
        match self.mode {
            AutoInitMode::RttStart => {}
            AutoInitMode::VofaWatch => {
                if self.watch_symbols.is_empty() {
                    cmds.push("vofa.send".to_string());
                } else {
                    cmds.push(format!("vofa.send({})", self.watch_symbols.join(",")));
                }
            }
        }
        cmds
    }

    /// Feed incoming RX bytes; returns commands to transmit when the prompt appears.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        if self.initialized {
            return Vec::new();
        }
        let mut window = self.tail.clone();
        window.extend_from_slice(bytes);
        let found = window.windows(MICROLINK_PROMPT.len()).any(|w| w == MICROLINK_PROMPT);
        if found {
            self.initialized = true;
            self.init_count += 1;
            self.tail.clear();
            return self.init_commands();
        }
        // Keep only the last prompt.len()-1 bytes as overlap.
        let keep = MICROLINK_PROMPT.len().saturating_sub(1);
        if window.len() > keep {
            window.drain(..window.len() - keep);
        }
        self.tail = window;
        Vec::new()
    }

    /// After flash/reset, force re-sending the init sequence to restore sampling.
    pub fn reset_after_flash(&mut self) -> Vec<String> {
        self.initialized = false;
        self.tail.clear();
        self.init_count += 1;
        self.init_commands()
    }
}

/// Preset command list without state (used by tests and docs).
pub fn microlink_preset_commands(mode: Option<&str>, watch_symbols: &[String]) -> Vec<String> {
    MicrolinkReplPreset::new(mode, watch_symbols).init_commands()
}

/// Reconnect backoff shared by serial workers.
#[derive(Debug, Clone, Copy)]
pub struct ReconnectPolicy {
    pub initial: Duration,
    pub max: Duration,
}

impl Default for ReconnectPolicy {
    fn default() -> Self {
        Self {
            initial: Duration::from_millis(50),
            max: Duration::from_secs(2),
        }
    }
}

impl ReconnectPolicy {
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = 1u32.checked_shl(attempt.min(8)).unwrap_or(256);
        self.initial.saturating_mul(factor).min(self.max)
    }
}

/// Wait until `deadline` while checking a cancellation closure (test helper).
pub fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_prompt_then_emits_vofa_watch_commands() {
        let symbols = vec!["g_adc_raw".to_string(), "g_curr_q".to_string()];
        let mut preset = MicrolinkReplPreset::new(Some("vofa_watch"), &symbols);
        // Prompt split across chunks must still be detected.
        assert!(preset.feed(b"boot...\r\n>>").is_empty());
        let cmds = preset.feed(b"> ready\r\n");
        assert_eq!(
            cmds,
            vec!["RTTView.start()".to_string(), "vofa.send(g_adc_raw,g_curr_q)".to_string()]
        );
        assert!(preset.initialized());
        assert!(preset.feed(b">>>").is_empty(), "init must only fire once per boot");

        // After flash, commands are re-emitted.
        let re = preset.reset_after_flash();
        assert_eq!(re.len(), 2);
        assert_eq!(preset.init_count(), 2);
    }

    #[test]
    fn rtt_start_mode_only_sends_rttview() {
        let mut preset = MicrolinkReplPreset::new(Some("rtt_start"), &[]);
        assert_eq!(preset.feed(b">>>"), vec!["RTTView.start()".to_string()]);
    }

    #[test]
    fn reconnect_backoff_is_bounded() {
        let p = ReconnectPolicy::default();
        assert_eq!(p.delay(0), Duration::from_millis(50));
        assert_eq!(p.delay(3), Duration::from_millis(400));
        assert_eq!(p.delay(20), p.max);
    }
}
