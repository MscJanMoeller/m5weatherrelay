//! The front panel's controller. `Controller` turns button gestures and `Event`s from the rest of
//! the firmware into page changes, status changes and `Command`s, and builds the `Screen`
//! to draw. It does no I/O, so every flow is host-tested. The sensor values shown come from
//! `Measurements`; `SystemStatus` is the state overlaid on the screen.

use core::fmt::Write;
use heapless::String;
use rf_sensor::model::{Measurement, MeasurementKind, MeasurementValue};

use super::{
    button::{Button, ButtonEvent},
    overlay::SystemStatus,
};
use crate::services::{
    improv::SetupStatus,
    rf::{Freshness, Measurements},
    settings::StorageStatus,
};

const ROWS_PER_PAGE: usize = 5;

const GROUPS: [&[MeasurementKind]; 4] = [
    &[MeasurementKind::Temperature, MeasurementKind::Humidity],
    &[
        MeasurementKind::WindAverage,
        MeasurementKind::WindGust,
        MeasurementKind::WindDirection,
    ],
    &[
        MeasurementKind::RainTotal,
        MeasurementKind::RainActive,
        MeasurementKind::Light,
        MeasurementKind::UvIndex,
    ],
    &[
        MeasurementKind::BatteryVoltage,
        MeasurementKind::SupercapVoltage,
    ],
];
const TITLES: [&str; 4] = ["CLIMATE", "WIND", "RAIN/SUN", "POWER"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Group {
        group: usize,
        subpage: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub lines: [String<10>; 6],
    pub home_temperature: Option<String<10>>,
    pub wifi_connected: bool,
}

impl Screen {
    pub(super) fn new() -> Self {
        Self {
            lines: core::array::from_fn(|_| String::new()),
            home_temperature: None,
            wifi_connected: false,
        }
    }
}

/// Something that happened elsewhere in the firmware and changes what the
/// panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Storage(StorageStatus),
    Setup(SetupStatus),
    WifiConnected(bool),
    /// Someone asked the device to identify itself, so it shows "find me".
    Identify,
    ResetComplete,
    ResetFailed,
}

/// What the panel asks the rest of the firmware to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Authorize Wi-Fi setup over Improv.
    AuthorizeSetup,
    /// Erase all settings and reboot; the user confirmed it at the device.
    ResetSettings,
}

#[derive(Default)]
pub struct Controller {
    page: Page,
    button: Button,
    status: SystemStatus,
}

impl Controller {
    pub fn handle(&mut self, event: Event, now_ms: u64) {
        self.status.handle(event, now_ms);
    }

    /// Feeds the button level; the button is ignored while settings are erased.
    pub fn tick(
        &mut self,
        pressed: bool,
        now_ms: u64,
        measurements: &Measurements,
    ) -> Option<Command> {
        if !self.status.accepts_button() {
            return None;
        }
        match self.button.update(pressed, now_ms)? {
            ButtonEvent::Short => self.next_page(measurements),
            ButtonEvent::Long => self.go_home(),
            ButtonEvent::Setup => return Some(Command::AuthorizeSetup),
            ButtonEvent::ResetRequested => self.status.reset_requested(),
            ButtonEvent::ResetConfirmed => {
                self.status.reset_confirmed();
                return Some(Command::ResetSettings);
            }
        }
        None
    }

    pub fn screen(&self, measurements: &Measurements, now_ms: u64) -> Screen {
        let mut screen = self.sensor_screen(measurements, now_ms);
        self.status
            .render(&mut screen, self.button.reset_pending(), now_ms);
        screen
    }

    fn go_home(&mut self) {
        self.page = Page::Home;
    }

    fn next_page(&mut self, measurements: &Measurements) {
        let first_group = match self.page {
            Page::Home => 0,
            Page::Group { group, subpage } => {
                if (subpage + 1) * ROWS_PER_PAGE < row_count(measurements, group) {
                    self.page = Page::Group {
                        group,
                        subpage: subpage + 1,
                    };
                    return;
                }
                group + 1
            }
        };
        for group in first_group..GROUPS.len() {
            if row_count(measurements, group) > 0 {
                self.page = Page::Group { group, subpage: 0 };
                return;
            }
        }
        self.go_home();
    }

    fn sensor_screen(&self, measurements: &Measurements, now_ms: u64) -> Screen {
        let mut screen = Screen::new();
        match self.page {
            Page::Home => {
                let _ = screen.lines[0].push_str("HOME");
                if let Some(home) = measurements.home_sensor() {
                    let device = measurements.device(home);
                    let mark = device.map_or('?', |device| {
                        freshness_mark(measurements.freshness(device, now_ms))
                    });
                    write!(screen.lines[0], " 01{mark}").expect("home header fits");
                    let value =
                        |kind| device.and_then(|device| measurements.value(device, kind, now_ms));
                    screen.home_temperature = Some(value_text(
                        MeasurementKind::Temperature,
                        value(MeasurementKind::Temperature),
                        false,
                    ));
                    screen.lines[4] = value_text(
                        MeasurementKind::Humidity,
                        value(MeasurementKind::Humidity),
                        true,
                    );
                } else {
                    screen.lines[2].push_str("SET HOME").expect("message fits");
                }
            }
            Page::Group { group, subpage } => {
                screen.lines[0].push_str(TITLES[group]).expect("title fits");
                let mut row = 0;
                for device in measurements.devices() {
                    if group == 0 && Some(device.id()) == measurements.home_sensor() {
                        continue;
                    }
                    for &kind in GROUPS[group] {
                        if !device.capabilities().contains(&kind) {
                            continue;
                        }
                        if row >= subpage * ROWS_PER_PAGE && row < (subpage + 1) * ROWS_PER_PAGE {
                            let mark = freshness_mark(measurements.freshness(device, now_ms));
                            let value = measurements.value(device, kind, now_ms);
                            let alias = device.alias();
                            let line = &mut screen.lines[row - subpage * ROWS_PER_PAGE + 1];
                            line.push(char::from(alias[0])).expect("alias fits");
                            line.push(char::from(alias[1])).expect("alias fits");
                            line.push(mark).expect("freshness mark fits");
                            line.push_str(&value_text(kind, value, true))
                                .expect("formatted measurement fits");
                        }
                        row += 1;
                    }
                }
            }
        }
        screen
    }
}

fn row_count(measurements: &Measurements, group: usize) -> usize {
    measurements
        .devices()
        .iter()
        .filter(|device| group != 0 || Some(device.id()) != measurements.home_sensor())
        .map(|device| {
            GROUPS[group]
                .iter()
                .filter(|kind| device.capabilities().contains(kind))
                .count()
        })
        .sum()
}

fn freshness_mark(freshness: Freshness) -> char {
    match freshness {
        Freshness::Fresh => ' ',
        Freshness::Stale => '!',
        Freshness::Unknown => '?',
    }
}

fn value_text(kind: MeasurementKind, measurement: Option<Measurement>, label: bool) -> String<10> {
    let (prefix, unit, decimals) = match kind {
        MeasurementKind::Temperature => ("T", "C", 1),
        MeasurementKind::Humidity => ("H", "%", 0),
        MeasurementKind::WindAverage => ("A", "m/s", 1),
        MeasurementKind::WindGust => ("G", "m/s", 1),
        MeasurementKind::WindDirection => ("D", "deg", 0),
        MeasurementKind::Light => ("L", "lx", 0),
        MeasurementKind::UvIndex => ("U", "", 1),
        MeasurementKind::RainTotal => ("R", "mm", 1),
        MeasurementKind::BatteryVoltage => ("B", "V", 2),
        MeasurementKind::SupercapVoltage => ("S", "V", 2),
        MeasurementKind::RainActive => ("r", "", 0),
    };
    let prefix = if label { prefix } else { "" };
    let max_len = if label { 7 } else { 10 };
    let mut result = String::<10>::new();
    match measurement.map(|item| item.value()) {
        None => {
            write!(result, "{prefix}--{unit}").expect("placeholder fits");
        }
        Some(MeasurementValue::Binary(value)) => {
            write!(result, "{prefix}{}", if value { "ON" } else { "OFF" })
                .expect("binary value fits");
        }
        Some(MeasurementValue::Numeric(value)) => {
            let (value, unit, decimals) = if kind == MeasurementKind::Light && value.abs() >= 1000.0
            {
                (value / 1000.0, "klx", 1)
            } else {
                (value, unit, decimals)
            };
            for precision in (0..=decimals).rev() {
                let mut candidate = String::<64>::new();
                if write!(candidate, "{prefix}{value:.precision$}{unit}").is_ok()
                    && candidate.len() <= max_len
                {
                    result.push_str(&candidate).expect("bounded value fits");
                    return result;
                }
            }
            write!(result, "{prefix}{}OVF", if value < 0.0 { "-" } else { "+" })
                .expect("overflow marker fits");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::rf::test_support::*;
    use rf_sensor::model::Sample;

    #[test]
    fn home_requires_the_configured_sensor_and_never_uses_another() {
        let controller = Controller::default();
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(2), &ALL_KINDS, None, 0)
            .unwrap();
        assert_eq!(controller.screen(&measurements, 0).lines[2], "SET HOME");
        let mut measurements = Measurements::new(Some(id(1)));
        measurements
            .update(&sample(2), &ALL_KINDS, None, 0)
            .unwrap();
        assert_eq!(
            controller
                .screen(&measurements, 0)
                .home_temperature
                .as_deref(),
            Some("--C")
        );
        measurements
            .update(&sample(1), &ALL_KINDS, None, 0)
            .unwrap();
        let screen = controller.screen(&measurements, 0);
        assert_eq!(screen.lines[0], "HOME 01?");
        assert_eq!(screen.home_temperature.as_deref(), Some("21.4C"));
        assert_eq!(screen.lines[4], "H63%");
    }

    #[test]
    fn groups_and_packs_measurements_across_sensors() {
        let mut measurements = Measurements::new(Some(id(1)));
        measurements
            .update(&sample(1), &ALL_KINDS, timeout_ms(1000), 0)
            .unwrap();
        measurements
            .update(&sample(2), &ALL_KINDS, timeout_ms(1000), 0)
            .unwrap();
        let mut controller = Controller::default();
        controller.next_page(&measurements);
        let climate = controller.screen(&measurements, 0);
        assert_eq!(climate.lines[0], "CLIMATE");
        assert_eq!(climate.lines[1], "02 T21.4C");
        assert_eq!(climate.lines[2], "02 H63%");
        controller.next_page(&measurements);
        let wind = controller.screen(&measurements, 0);
        assert_eq!(wind.lines[0], "WIND");
        assert_eq!(wind.lines[1], "01 A3.2m/s");
        assert_eq!(wind.lines[5], "02 G6.1m/s");
        controller.next_page(&measurements);
        let wind_next = controller.screen(&measurements, 0);
        assert_eq!(wind_next.lines[1], "02 D270deg");
        controller.next_page(&measurements);
        let rain = controller.screen(&measurements, 0);
        assert_eq!(rain.lines[1], "01 R12.3mm");
        assert_eq!(rain.lines[2], "01 rON");
        assert_eq!(rain.lines[3], "01 L12klx");
        assert_eq!(rain.lines[4], "01 U5.2");
        controller.next_page(&measurements);
        assert_eq!(controller.screen(&measurements, 0).lines[0], "RAIN/SUN");
        controller.next_page(&measurements);
        let power = controller.screen(&measurements, 0);
        assert_eq!(power.lines[1], "01 B1.32V");
        assert_eq!(power.lines[2], "01 S4.85V");
        controller.next_page(&measurements);
        assert_eq!(controller.screen(&measurements, 0).lines[0], "HOME 01 ");
    }

    #[test]
    fn stale_devices_are_marked_and_show_no_values() {
        let mut measurements = Measurements::new(Some(id(1)));
        measurements
            .update(&sample(1), &ALL_KINDS, timeout_ms(1000), 100)
            .unwrap();
        let mut controller = Controller::default();
        let fresh = controller.screen(&measurements, 1099);
        assert_eq!(fresh.lines[0], "HOME 01 ");
        assert_eq!(fresh.lines[4], "H63%");
        let expired = controller.screen(&measurements, 1100);
        assert_eq!(expired.lines[0], "HOME 01!");
        assert_eq!(expired.home_temperature.as_deref(), Some("--C"));
        assert_eq!(expired.lines[4], "H--%");
        controller.next_page(&measurements);
        assert_eq!(controller.screen(&measurements, 1100).lines[1], "01!A--m/s");
    }

    /// Feeds the button level every 10 ms from `from` to `to` and collects the commands.
    fn drive(
        controller: &mut Controller,
        measurements: &Measurements,
        pressed: bool,
        from: u64,
        to: u64,
    ) -> std::vec::Vec<Command> {
        (from..=to)
            .step_by(10)
            .filter_map(|now| controller.tick(pressed, now, measurements))
            .collect()
    }

    #[test]
    fn a_three_second_hold_authorizes_setup_once() {
        let measurements = Measurements::new(None);
        let mut controller = Controller::default();
        assert!(drive(&mut controller, &measurements, true, 0, 2_990).is_empty());
        assert_eq!(
            drive(&mut controller, &measurements, true, 3_000, 6_000),
            [Command::AuthorizeSetup]
        );
    }

    #[test]
    fn a_reset_needs_a_request_and_a_confirmed_second_hold() {
        let measurements = Measurements::new(None);
        let mut controller = Controller::default();
        // The first hold passes the setup threshold on its way to the request.
        assert_eq!(
            drive(&mut controller, &measurements, true, 0, 10_000),
            [Command::AuthorizeSetup]
        );
        assert_eq!(
            controller.screen(&measurements, 10_000).lines[0],
            "RESET ALL"
        );
        assert!(drive(&mut controller, &measurements, false, 10_010, 11_000).is_empty());
        assert_eq!(
            drive(&mut controller, &measurements, true, 11_010, 15_000),
            [Command::ResetSettings]
        );
        assert_eq!(
            controller.screen(&measurements, 15_000).lines[0],
            "RESETTING"
        );
        assert!(drive(&mut controller, &measurements, false, 15_010, 16_000).is_empty());
        controller.handle(Event::ResetFailed, 16_000);
        assert_eq!(
            controller.screen(&measurements, 16_000).lines[0],
            "RST FAILED"
        );
        controller.handle(Event::ResetComplete, 17_000);
        assert_eq!(
            controller.screen(&measurements, 17_000).lines[0],
            "RESET OK"
        );
    }

    #[test]
    fn an_unconfirmed_reset_request_expires_and_clears_an_earlier_failure() {
        let measurements = Measurements::new(None);
        let mut controller = Controller::default();
        controller.handle(Event::ResetFailed, 0);
        assert_eq!(controller.screen(&measurements, 0).lines[0], "RST FAILED");
        drive(&mut controller, &measurements, true, 10, 10_010);
        assert_eq!(
            controller.screen(&measurements, 10_010).lines[0],
            "RESET ALL"
        );
        assert!(drive(&mut controller, &measurements, false, 10_020, 20_100).is_empty());
        assert_eq!(controller.screen(&measurements, 20_100).lines[0], "HOME");
    }

    #[test]
    fn formatting_is_bounded_and_reports_overflow() {
        assert_eq!(
            value_text(
                MeasurementKind::WindAverage,
                Some(number(MeasurementKind::WindAverage, 123.4)),
                true
            ),
            "A123m/s"
        );
        assert_eq!(
            value_text(
                MeasurementKind::WindAverage,
                Some(number(MeasurementKind::WindAverage, f32::MAX)),
                true
            ),
            "A+OVF"
        );
        assert_eq!(
            value_text(
                MeasurementKind::Temperature,
                Some(number(MeasurementKind::Temperature, -f32::MAX)),
                true
            ),
            "T-OVF"
        );
        assert_eq!(
            value_text(
                MeasurementKind::Light,
                Some(number(MeasurementKind::Light, 12000.0)),
                true,
            ),
            "L12klx"
        );
    }

    #[test]
    fn validated_ws90_packet_populates_all_pages() {
        let registry = crate::services::rf::test_support::registry().unwrap();
        let profile = registry
            .select_profile(rf_ecowitt::profiles::WS90_868_ID)
            .unwrap();
        let decoded = profile
            .decode(&ws90_packet(), |_| panic!("unexpected diagnostic"))
            .unwrap();
        let mut measurements = Measurements::new(Some(decoded.data.device()));
        measurements
            .update(
                &decoded.data,
                decoded.capabilities,
                decoded.stale_after,
                100,
            )
            .unwrap();
        let mut controller = Controller::default();
        let home = controller.screen(&measurements, 100);
        assert_eq!(home.home_temperature.as_deref(), Some("9.0C"));
        assert_eq!(home.lines[4], "H79%");
        controller.next_page(&measurements);
        let wind = controller.screen(&measurements, 100);
        assert_eq!(wind.lines[0], "WIND");
        assert_eq!(wind.lines[1], "01 A0.9m/s");
        assert_eq!(wind.lines[2], "01 G1.8m/s");
        assert_eq!(wind.lines[3], "01 D75deg");
        controller.next_page(&measurements);
        let rain = controller.screen(&measurements, 100);
        assert_eq!(rain.lines[1], "01 R0.8mm");
        assert_eq!(rain.lines[2], "01 rON");
        assert_eq!(rain.lines[3], "01 L0lx");
        assert_eq!(rain.lines[4], "01 U0.0");
        controller.next_page(&measurements);
        let power = controller.screen(&measurements, 100);
        assert_eq!(power.lines[1], "01 B2.20V");
        assert_eq!(power.lines[2], "01 S2.10V");
        controller.next_page(&measurements);
        assert_eq!(controller.screen(&measurements, 100).lines[0], "HOME 01 ");
    }
}
