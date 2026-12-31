//! Decides when the radio is restarted: soon after a fault, or when no sensor is heard for long,
//! as a radio that stopped receiving reports no error.

/// The WS90 sends every 8.8 s, so this much silence is worth a restart.
pub const SILENCE_TIMEOUT_MS: u64 = 5 * 60_000;
/// Pause after a fault, which also separates failed restarts.
pub const RETRY_DELAY_MS: u64 = 10_000;

/// The default is a radio that is not listening yet and is due to be started.
#[derive(Debug, Default)]
pub struct RadioHealth {
    listening: bool,
    restart_at_ms: u64,
}

impl RadioHealth {
    /// The radio was started or a sensor was heard.
    pub fn works(&mut self, now_ms: u64) {
        self.listening = true;
        self.restart_at_ms = now_ms.saturating_add(SILENCE_TIMEOUT_MS);
    }

    /// A radio operation failed.
    pub fn failed(&mut self, now_ms: u64) {
        self.listening = false;
        self.restart_at_ms = now_ms.saturating_add(RETRY_DELAY_MS);
    }

    pub fn is_listening(&self) -> bool {
        self.listening
    }

    pub fn restart_at_ms(&self) -> u64 {
        self.restart_at_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fault_restarts_the_radio_soon_and_silence_restarts_it_later() {
        let mut health = RadioHealth::default();
        assert!(!health.is_listening());
        assert_eq!(health.restart_at_ms(), 0);
        health.works(1_000);
        assert_eq!(health.restart_at_ms(), 1_000 + SILENCE_TIMEOUT_MS);
        health.works(2_000);
        assert_eq!(health.restart_at_ms(), 2_000 + SILENCE_TIMEOUT_MS);
        health.failed(3_000);
        assert!(!health.is_listening());
        assert_eq!(health.restart_at_ms(), 3_000 + RETRY_DELAY_MS);
    }
}
