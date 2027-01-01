//! System state that the HMI overlays on the sensor screen. The board's boot LED
//! is not controllable, so reset feedback uses only the display, not the separate
//! RGB LED. `SystemStatus` is the model: it changes only through `Event`s and the
//! reset gestures, and `render` is the single place that decides the overlay.

use super::controller::{Event, Screen};
use crate::services::{improv::SetupStatus, settings::StorageStatus};

const IDENTIFY_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResetStatus {
    #[default]
    Idle,
    Resetting,
    Failed,
    Complete,
}

impl ResetStatus {
    /// The button is ignored while settings are erased and the device restarts.
    pub fn accepts_button(self) -> bool {
        !matches!(self, Self::Resetting | Self::Complete)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemStatus {
    reset: ResetStatus,
    setup: SetupStatus,
    storage: StorageStatus,
    identify_until_ms: u64,
    wifi_connected: bool,
}

impl SystemStatus {
    pub fn accepts_button(&self) -> bool {
        self.reset.accepts_button()
    }

    pub fn handle(&mut self, event: Event, now_ms: u64) {
        match event {
            Event::Storage(storage) => self.storage = storage,
            Event::Setup(setup) => self.setup = setup,
            Event::WifiConnected(connected) => self.wifi_connected = connected,
            Event::Identify => self.identify_until_ms = now_ms.saturating_add(IDENTIFY_MS),
            Event::ResetComplete => self.reset = ResetStatus::Complete,
            Event::ResetFailed => self.reset = ResetStatus::Failed,
        }
    }

    /// A new reset request clears the feedback of an earlier failure.
    pub(super) fn reset_requested(&mut self) {
        self.reset = ResetStatus::Idle;
    }

    pub(super) fn reset_confirmed(&mut self) {
        self.reset = ResetStatus::Resetting;
    }

    /// `reset_confirmation`: the button asked for a reset and waits for it to be
    /// confirmed. Reset feedback wins over a status banner, which replaces the
    /// first line.
    pub fn render(&self, screen: &mut Screen, reset_confirmation: bool, now_ms: u64) {
        screen.wifi_connected = self.wifi_connected;
        if self.render_reset(screen, reset_confirmation) {
            return;
        }
        let banner = if now_ms < self.identify_until_ms {
            Some("FIND ME")
        } else {
            match (self.setup, self.storage) {
                (SetupStatus::Authorized, _) => Some("SETUP OK"),
                (SetupStatus::Provisioning, _) => Some("CONNECT"),
                (SetupStatus::Idle, StorageStatus::Failed) => Some("CFG ERROR"),
                _ => None,
            }
        };
        if let Some(banner) = banner {
            set_line(screen, 0, banner);
        }
    }

    /// Returns true when reset feedback takes precedence over the normal status.
    fn render_reset(&self, screen: &mut Screen, reset_confirmation: bool) -> bool {
        let text = match self.reset {
            ResetStatus::Resetting => "RESETTING",
            ResetStatus::Complete => "RESET OK",
            _ if reset_confirmation => {
                screen.home_temperature = None;
                for index in 0..screen.lines.len() {
                    set_line(screen, index, "");
                }
                set_line(screen, 0, "RESET ALL");
                set_line(screen, 1, "RELEASE");
                set_line(screen, 2, "HOLD 3 SEC");
                return true;
            }
            ResetStatus::Failed => "RST FAILED",
            ResetStatus::Idle => return false,
        };
        set_line(screen, 0, text);
        true
    }
}

fn set_line(screen: &mut Screen, index: usize, text: &str) {
    screen.lines[index].clear();
    screen.lines[index].push_str(text).expect("status fits");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn banner(status: &SystemStatus, now_ms: u64) -> heapless::String<10> {
        let mut screen = Screen::new();
        screen.lines[0].push_str("HOME").unwrap();
        status.render(&mut screen, false, now_ms);
        screen.lines[0].clone()
    }

    #[test]
    fn banners_follow_a_fixed_precedence_below_reset_feedback() {
        let mut status = SystemStatus::default();
        assert_eq!(banner(&status, 0), "HOME");
        status.handle(Event::Storage(StorageStatus::Failed), 0);
        assert_eq!(banner(&status, 0), "CFG ERROR");
        status.handle(Event::Setup(SetupStatus::Provisioning), 0);
        assert_eq!(banner(&status, 0), "CONNECT");
        status.handle(Event::Setup(SetupStatus::Authorized), 0);
        assert_eq!(banner(&status, 0), "SETUP OK");
        status.handle(Event::Identify, 0);
        assert_eq!(banner(&status, 0), "FIND ME");
        status.reset_confirmed();
        assert_eq!(banner(&status, 0), "RESETTING");
    }

    #[test]
    fn identify_lasts_five_seconds() {
        let mut status = SystemStatus::default();
        status.handle(Event::Identify, 1_000);
        assert_eq!(banner(&status, 5_999), "FIND ME");
        assert_eq!(banner(&status, 6_000), "HOME");
    }

    #[test]
    fn wifi_connectivity_is_shown_on_every_screen() {
        let mut status = SystemStatus::default();
        let mut screen = Screen::new();
        status.handle(Event::WifiConnected(true), 0);
        status.render(&mut screen, false, 0);
        assert!(screen.wifi_connected);
        status.handle(Event::WifiConnected(false), 0);
        status.render(&mut screen, false, 0);
        assert!(!screen.wifi_connected);
    }

    #[test]
    fn reset_state_controls_button_and_oled_feedback() {
        let mut screen = Screen::new();
        screen.home_temperature = Some(heapless::String::try_from("21C").unwrap());
        SystemStatus::default().render(&mut screen, true, 0);
        assert_eq!(screen.lines[0], "RESET ALL");
        assert_eq!(screen.lines[1], "RELEASE");
        assert_eq!(screen.lines[2], "HOLD 3 SEC");
        assert!(screen.home_temperature.is_none());

        for (event, text) in [
            (None, "RESETTING"),
            (Some(Event::ResetFailed), "RST FAILED"),
            (Some(Event::ResetComplete), "RESET OK"),
        ] {
            let mut status = SystemStatus::default();
            match event {
                Some(event) => status.handle(event, 0),
                None => status.reset_confirmed(),
            }
            assert_eq!(status.accepts_button(), event == Some(Event::ResetFailed));
            status.render(&mut screen, false, 0);
            assert_eq!(screen.lines[0], text);
        }
    }

    #[test]
    fn a_confirmation_does_not_override_a_running_reset() {
        let mut status = SystemStatus::default();
        status.reset_confirmed();
        let mut screen = Screen::new();
        status.render(&mut screen, true, 0);
        assert_eq!(screen.lines[0], "RESETTING");
    }
}
