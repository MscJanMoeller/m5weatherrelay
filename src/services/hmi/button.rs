//! Debounced single-button gestures: short, long, setup and confirmed reset.

const DEBOUNCE_MS: u64 = 30;
const LONG_PRESS_MS: u64 = 800;
const SETUP_PRESS_MS: u64 = 3_000;
const RESET_REQUEST_MS: u64 = 10_000;
const RESET_CONFIRM_MS: u64 = 3_000;
const RESET_CONFIRM_WINDOW_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonEvent {
    Short,
    Long,
    Setup,
    ResetRequested,
    ResetConfirmed,
}

/// What keeping the button held leads to next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Setup,
    Reset,
}

pub struct Button {
    raw: bool,
    stable: bool,
    changed_at_ms: u64,
    pressed_at_ms: u64,
    long_fired: bool,
    setup_fired: bool,
    reset_fired: bool,
    reset_deadline_ms: Option<u64>,
    confirmation_released: bool,
}

impl Button {
    pub const fn new() -> Self {
        Self {
            raw: false,
            stable: false,
            changed_at_ms: 0,
            pressed_at_ms: 0,
            long_fired: false,
            setup_fired: false,
            reset_fired: false,
            reset_deadline_ms: None,
            confirmation_released: false,
        }
    }

    pub fn reset_pending(&self) -> bool {
        self.reset_deadline_ms.is_some()
    }

    pub fn pressed(&self) -> bool {
        self.stable
    }

    /// The next step of a hold that has passed the long press, until the reset is requested.
    pub fn holding(&self) -> Option<Hold> {
        if !self.stable || self.reset_pending() {
            return None;
        }
        match (self.long_fired, self.setup_fired, self.reset_fired) {
            (true, false, _) => Some(Hold::Setup),
            (true, true, false) => Some(Hold::Reset),
            _ => None,
        }
    }

    pub fn update(&mut self, pressed: bool, now_ms: u64) -> Option<ButtonEvent> {
        if pressed != self.raw {
            self.raw = pressed;
            self.changed_at_ms = now_ms;
        }
        if self
            .reset_deadline_ms
            .is_some_and(|deadline| now_ms >= deadline)
        {
            self.finish_reset();
        }
        if self.raw != self.stable && now_ms.saturating_sub(self.changed_at_ms) >= DEBOUNCE_MS {
            self.stable = self.raw;
            if self.stable {
                self.pressed_at_ms = self.changed_at_ms;
                self.long_fired = false;
                self.setup_fired = false;
                self.reset_fired = false;
            } else if self.reset_deadline_ms.is_some() {
                self.confirmation_released = true;
            } else if !self.long_fired {
                return Some(
                    if self.changed_at_ms.saturating_sub(self.pressed_at_ms) >= LONG_PRESS_MS {
                        ButtonEvent::Long
                    } else {
                        ButtonEvent::Short
                    },
                );
            }
        }
        if self.reset_deadline_ms.is_some() {
            if self.confirmation_released
                && self.stable
                && self.raw
                && now_ms.saturating_sub(self.pressed_at_ms) >= RESET_CONFIRM_MS
            {
                self.finish_reset();
                return Some(ButtonEvent::ResetConfirmed);
            }
            return None;
        }
        if self.stable
            && self.raw
            && !self.long_fired
            && now_ms.saturating_sub(self.pressed_at_ms) >= LONG_PRESS_MS
        {
            self.long_fired = true;
            return Some(ButtonEvent::Long);
        }
        if self.stable
            && self.raw
            && !self.setup_fired
            && now_ms.saturating_sub(self.pressed_at_ms) >= SETUP_PRESS_MS
        {
            self.setup_fired = true;
            return Some(ButtonEvent::Setup);
        }
        if self.stable
            && self.raw
            && !self.reset_fired
            && now_ms.saturating_sub(self.pressed_at_ms) >= RESET_REQUEST_MS
        {
            self.reset_fired = true;
            self.reset_deadline_ms = Some(now_ms.saturating_add(RESET_CONFIRM_WINDOW_MS));
            self.confirmation_released = false;
            return Some(ButtonEvent::ResetRequested);
        }
        None
    }

    fn finish_reset(&mut self) {
        self.reset_deadline_ms = None;
        self.confirmation_released = false;
        self.long_fired = true;
        self.setup_fired = true;
        self.reset_fired = true;
    }
}

impl Default for Button {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounces_short_press_and_reports_long_press_once() {
        let mut button = Button::new();
        assert_eq!(button.update(true, 10), None);
        assert_eq!(button.update(false, 20), None);
        assert_eq!(button.update(true, 30), None);
        assert_eq!(button.update(true, 60), None);
        assert_eq!(button.update(false, 120), None);
        assert_eq!(button.update(false, 150), Some(ButtonEvent::Short));
        assert_eq!(button.update(true, 200), None);
        assert_eq!(button.update(true, 230), None);
        assert_eq!(button.update(true, 999), None);
        assert_eq!(button.update(true, 1000), Some(ButtonEvent::Long));
        assert_eq!(button.update(false, 1010), None);
        assert_eq!(button.update(false, 1040), None);
    }

    #[test]
    fn release_just_before_long_threshold_remains_short() {
        let mut button = Button::new();
        button.update(true, 0);
        button.update(true, 30);
        button.update(false, 799);
        assert_eq!(button.update(false, 829), Some(ButtonEvent::Short));
    }

    #[test]
    fn setup_hold_preserves_home_event_without_repeating_or_advancing() {
        let mut button = Button::new();
        assert_eq!(button.update(true, 0), None);
        assert_eq!(button.update(true, 30), None);
        assert_eq!(button.update(true, 800), Some(ButtonEvent::Long));
        assert_eq!(button.update(true, 2_999), None);
        assert_eq!(button.update(true, 3_000), Some(ButtonEvent::Setup));
        assert_eq!(button.update(true, 4_000), None);
        assert_eq!(button.update(false, 4_010), None);
        assert_eq!(button.update(false, 4_040), None);
    }

    #[test]
    fn reset_requires_release_and_a_second_confirmed_hold() {
        let mut button = Button::new();
        button.update(true, 0);
        button.update(true, 30);
        assert_eq!(button.update(true, 800), Some(ButtonEvent::Long));
        assert_eq!(button.update(true, 3_000), Some(ButtonEvent::Setup));
        assert_eq!(
            button.update(true, 10_000),
            Some(ButtonEvent::ResetRequested)
        );
        assert!(button.reset_pending());
        assert_eq!(button.update(true, 11_000), None);
        assert_eq!(button.update(false, 11_010), None);
        assert_eq!(button.update(false, 11_040), None);
        assert_eq!(button.update(true, 12_000), None);
        assert_eq!(button.update(true, 12_030), None);
        assert_eq!(button.update(true, 14_999), None);
        assert_eq!(
            button.update(true, 15_000),
            Some(ButtonEvent::ResetConfirmed)
        );
        assert!(!button.reset_pending());
        assert_eq!(button.update(true, 16_000), None);
    }

    #[test]
    fn reset_confirmation_expires_without_erasing() {
        let mut button = Button::new();
        button.update(true, 0);
        button.update(true, 30);
        button.update(true, 800);
        button.update(true, 3_000);
        assert_eq!(
            button.update(true, 10_000),
            Some(ButtonEvent::ResetRequested)
        );
        button.update(false, 11_000);
        button.update(false, 11_030);
        button.update(true, 19_000);
        button.update(true, 19_030);
        assert_eq!(button.update(true, 20_000), None);
        assert!(!button.reset_pending());
        assert_eq!(button.update(true, 22_000), None);
    }
}
