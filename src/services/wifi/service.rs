//! The Wi-Fi service: `Service` decides when to connect, retry or answer a scan request; the
//! `Wlan` interface (see `wlan`) performs the radio and IP operations and knows nothing about
//! Improv. Persisting credentials is delegated to the settings service.

use embassy_futures::select::{Either, Either3, Either4, select, select3, select4};
use embassy_time::{Duration, Ticker, Timer};

use super::{messages::SubmissionOutcome, resources::Resources, task::Hardware, wlan::Wlan};
use crate::log_warn;
use crate::services::settings::{SettingsHandle, WifiCredentials};

const RETRY_DELAY: Duration = Duration::from_secs(10);
/// How often the signal strength is read while connected.
const SIGNAL_INTERVAL: Duration = Duration::from_secs(10);

enum State {
    /// Nothing to connect to until the user submits credentials.
    Unconfigured,
    /// `submitted` credentials come from the user: their result is reported
    /// and they are persisted once they connect.
    Connecting {
        credentials: WifiCredentials,
        submitted: bool,
    },
    Connected,
    /// Waiting before another attempt after a failed connection.
    Backoff,
}

impl State {
    fn submitted(credentials: WifiCredentials) -> Self {
        Self::Connecting {
            credentials,
            submitted: true,
        }
    }
}

/// Keeps the device connected: owns the connection policy that `State` steps through.
pub(super) struct Service {
    resources: &'static Resources,
    wlan: Wlan,
    settings: SettingsHandle,
    /// Credentials that last connected or were loaded from storage.
    known: Option<WifiCredentials>,
}

impl Service {
    pub(super) fn new(
        hardware: Hardware,
        settings: SettingsHandle,
        resources: &'static Resources,
    ) -> Self {
        Self {
            resources,
            wlan: Wlan::new(hardware.controller, hardware.stack),
            settings,
            known: None,
        }
    }

    pub(super) async fn run(mut self) -> ! {
        self.resources.ready.publish();
        self.known = self.resources.start.wait().await;
        let mut state = self.state_for_known_credentials();
        loop {
            state = match state {
                State::Unconfigured => self.wait_for_credentials().await,
                State::Connecting {
                    credentials,
                    submitted,
                } => self.connect(credentials, submitted).await,
                State::Connected => self.stay_connected().await,
                State::Backoff => self.back_off().await,
            };
        }
    }

    /// Connects again with the known credentials, if there are any.
    fn state_for_known_credentials(&self) -> State {
        match &self.known {
            Some(credentials) => State::Connecting {
                credentials: credentials.clone(),
                submitted: false,
            },
            None => State::Unconfigured,
        }
    }

    fn set_link(&self, connected: bool) {
        self.resources.link.sender().send(connected);
    }

    fn publish_signal(&self, dbm: Option<i32>) {
        self.resources.signal.lock(|signal| signal.set(dbm));
    }

    /// Answers a scan request, which may arrive in any state.
    async fn serve_scan_request(&mut self) {
        let access_points = self.wlan.scan().await;
        self.resources.scans.reply(access_points);
    }

    async fn wait_for_credentials(&mut self) -> State {
        let resources = self.resources;
        loop {
            match select(resources.submissions.receive(), resources.scans.next()).await {
                Either::First(credentials) => return State::submitted(credentials),
                Either::Second(()) => self.serve_scan_request().await,
            }
        }
    }

    async fn connect(&mut self, credentials: WifiCredentials, submitted: bool) -> State {
        let resources = self.resources;
        let names = self.settings.device_names().await;
        let connect = self.wlan.connect(&credentials, names.hostname());
        let result = if submitted {
            connect.await
        } else {
            // Stored credentials are only a guess; new ones from the user take over.
            match select3(
                connect,
                resources.submissions.receive(),
                resources.scans.next(),
            )
            .await
            {
                Either3::First(result) => result,
                Either3::Second(next) => return State::submitted(next),
                Either3::Third(()) => {
                    self.serve_scan_request().await;
                    return State::Connecting {
                        credentials,
                        submitted,
                    };
                }
            }
        };
        match result {
            Ok(()) => {
                self.set_link(true);
                self.publish_signal(self.wlan.rssi());
                if submitted {
                    let saved = self.settings.save_wifi(credentials.clone()).await;
                    resources.outcome.signal(match saved {
                        Ok(()) => SubmissionOutcome::Connected,
                        Err(_) => SubmissionOutcome::StorageFailed,
                    });
                    self.known = Some(credentials);
                }
                State::Connected
            }
            Err(error) => {
                log_warn!("Wi-Fi: connection or DHCP failed: {:?}", error);
                if submitted {
                    resources
                        .outcome
                        .signal(SubmissionOutcome::ConnectionFailed);
                }
                State::Backoff
            }
        }
    }

    async fn stay_connected(&mut self) -> State {
        let resources = self.resources;
        let mut signal = Ticker::every(SIGNAL_INTERVAL);
        let next = loop {
            match select4(
                resources.submissions.receive(),
                self.wlan.wait_for_link_loss(),
                resources.scans.next(),
                signal.next(),
            )
            .await
            {
                Either4::First(next) => break State::submitted(next),
                Either4::Second(()) => break self.state_for_known_credentials(),
                Either4::Third(()) => {
                    self.serve_scan_request().await;
                    if !self.wlan.is_associated() {
                        log_warn!("Wi-Fi: disconnected while scanning");
                        break self.state_for_known_credentials();
                    }
                }
                Either4::Fourth(()) => self.publish_signal(self.wlan.rssi()),
            }
        };
        self.set_link(false);
        self.publish_signal(None);
        next
    }

    async fn back_off(&mut self) -> State {
        let resources = self.resources;
        match select3(
            resources.submissions.receive(),
            Timer::after(RETRY_DELAY),
            resources.scans.next(),
        )
        .await
        {
            Either3::First(next) => State::submitted(next),
            Either3::Second(()) => self.state_for_known_credentials(),
            Either3::Third(()) => {
                self.serve_scan_request().await;
                self.state_for_known_credentials()
            }
        }
    }
}
