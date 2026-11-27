use core::{
    cell::RefCell,
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

use embassy_net::Stack;
use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex},
    channel::Channel,
    signal::Signal,
};
use embassy_time::{Duration, Timer, WithTimeout};
use esp_radio::wifi::{
    AuthenticationMethod, AuthenticationMethodConfig, Config, WifiController, scan::ScanConfig,
    sta::StationConfig,
};
use improv_wifi_embedded::{
    Credentials, RpcError,
    ble::{Network, Networks},
};
use m5weatherrelay::settings::{
    esp32c6::{self, SettingsStorage},
    names::{self, Names},
};

pub static WIFI_CONNECTED: AtomicBool = AtomicBool::new(false);
pub static STORAGE_STATUS: AtomicU8 = AtomicU8::new(0);
pub static SETUP_STATUS: AtomicU8 = AtomicU8::new(0);
pub static RESET_STATUS: AtomicU8 = AtomicU8::new(0);
pub static SETUP: Signal<CriticalSectionRawMutex, ()> = Signal::new();
pub static CREDENTIALS: Channel<CriticalSectionRawMutex, Credentials, 1> = Channel::new();
pub static OUTCOME: Signal<CriticalSectionRawMutex, Outcome> = Signal::new();
pub static CONTROL: Channel<CriticalSectionRawMutex, Control, 1> = Channel::new();
pub static SCAN_OUTCOME: Signal<CriticalSectionRawMutex, Result<Networks, RpcError>> =
    Signal::new();
pub static NAME_OUTCOME: Signal<CriticalSectionRawMutex, Result<(), RpcError>> = Signal::new();
pub static IDENTIFY: AtomicBool = AtomicBool::new(false);
static NAMES: Mutex<CriticalSectionRawMutex, RefCell<Option<Names>>> =
    Mutex::new(RefCell::new(None));

pub enum Control {
    Scan,
    SetNames(Names),
    ResetSecureStorage,
}

pub fn names() -> Names {
    NAMES.lock(|names| names.borrow().as_ref().expect("names initialized").clone())
}

pub fn initialize_names(storage: &mut Option<SettingsStorage>) {
    let names = match storage.as_mut().and_then(SettingsStorage::names) {
        Some(mut slots) => match names::load(&mut slots) {
            Ok(Some(loaded)) => {
                if loaded.recovered_corrupt_slot {
                    esp_println::println!("Settings: recovered the previous valid names");
                }
                loaded.names
            }
            Ok(None) => Names::default(),
            Err(error) => {
                esp_println::println!("Settings: cannot load device names: {:?}", error);
                Names::default()
            }
        },
        None => {
            esp_println::println!("Settings: name storage is unavailable");
            Names::default()
        }
    };
    NAMES.lock(|shared| *shared.borrow_mut() = Some(names));
}

#[derive(Clone, Copy)]
pub enum Outcome {
    Connected,
    ConnectionFailed,
    StorageFailed,
}

pub async fn run(
    mut controller: WifiController<'static>,
    stack: Stack<'static>,
    mut storage: Option<SettingsStorage>,
    mut storage_failed: bool,
) {
    let mut previous = match storage.as_mut() {
        Some(storage) if storage.wifi_available() => {
            STORAGE_STATUS.store(1, Ordering::Relaxed);
            match storage.load_wifi().await {
                Ok(Some(credentials)) => Some(credentials),
                Ok(None) => None,
                Err(error) => {
                    storage_failed = true;
                    STORAGE_STATUS.store(2, Ordering::Relaxed);
                    esp_println::println!(
                        "Settings: cannot load encrypted configuration: {:?}",
                        error
                    );
                    None
                }
            }
        }
        _ => {
            storage_failed = true;
            STORAGE_STATUS.store(2, Ordering::Relaxed);
            esp_println::println!("Settings: encrypted storage is unavailable");
            None
        }
    };
    let mut candidate = previous.clone();
    let mut submitted = false;

    loop {
        let current = match candidate.take() {
            Some(credentials) => credentials,
            None => loop {
                match embassy_futures::select::select(CREDENTIALS.receive(), CONTROL.receive())
                    .await
                {
                    embassy_futures::select::Either::First(credentials) => {
                        submitted = true;
                        break credentials;
                    }
                    embassy_futures::select::Either::Second(control) => {
                        handle_control(control, &mut controller, &mut storage).await;
                    }
                }
            },
        };
        let result = if submitted {
            connect(&mut controller, stack, &current).await
        } else {
            match embassy_futures::select::select3(
                connect(&mut controller, stack, &current),
                CREDENTIALS.receive(),
                CONTROL.receive(),
            )
            .await
            {
                embassy_futures::select::Either3::First(result) => result,
                embassy_futures::select::Either3::Second(next) => {
                    candidate = Some(next);
                    submitted = true;
                    continue;
                }
                embassy_futures::select::Either3::Third(control) => {
                    handle_control(control, &mut controller, &mut storage).await;
                    candidate = Some(current);
                    continue;
                }
            }
        };
        if result.is_ok() {
            WIFI_CONNECTED.store(true, Ordering::Relaxed);
            if submitted {
                let saved = match storage.as_mut() {
                    Some(storage) if !storage_failed && storage.wifi_available() => {
                        match storage.save_wifi(&current).await {
                            Ok(()) => {
                                STORAGE_STATUS.store(1, Ordering::Relaxed);
                                true
                            }
                            Err(error) => {
                                storage_failed = true;
                                STORAGE_STATUS.store(2, Ordering::Relaxed);
                                esp_println::println!(
                                    "Settings: failed to save encrypted configuration: {:?}",
                                    error
                                );
                                false
                            }
                        }
                    }
                    _ => {
                        esp_println::println!(
                            "Settings: connected, but credentials will be lost on reboot"
                        );
                        false
                    }
                };
                OUTCOME.signal(if saved {
                    Outcome::Connected
                } else {
                    Outcome::StorageFailed
                });
                previous = Some(current);
            }
            submitted = false;
            loop {
                match embassy_futures::select::select4(
                    CREDENTIALS.receive(),
                    controller.wait_for_disconnect_async(),
                    stack.wait_config_down(),
                    CONTROL.receive(),
                )
                .await
                {
                    embassy_futures::select::Either4::First(next) => {
                        candidate = Some(next);
                        submitted = true;
                        break;
                    }
                    embassy_futures::select::Either4::Second(reason) => {
                        esp_println::println!("Wi-Fi: disconnected: {:?}", reason);
                        candidate = previous.clone();
                        break;
                    }
                    embassy_futures::select::Either4::Third(()) => {
                        esp_println::println!("Wi-Fi: IPv4 configuration lost");
                        candidate = previous.clone();
                        break;
                    }
                    embassy_futures::select::Either4::Fourth(control) => {
                        handle_control(control, &mut controller, &mut storage).await;
                        if !controller.is_connected() {
                            esp_println::println!(
                                "Wi-Fi: disconnected while processing control request"
                            );
                            candidate = previous.clone();
                            break;
                        }
                    }
                }
            }
            WIFI_CONNECTED.store(false, Ordering::Relaxed);
        } else {
            esp_println::println!("Wi-Fi: connection or DHCP failed: {:?}", result);
            if submitted {
                OUTCOME.signal(Outcome::ConnectionFailed);
            }
            candidate = previous.clone();
            submitted = false;
            match embassy_futures::select::select3(
                CREDENTIALS.receive(),
                Timer::after(Duration::from_secs(10)),
                CONTROL.receive(),
            )
            .await
            {
                embassy_futures::select::Either3::First(next) => {
                    candidate = Some(next);
                    submitted = true;
                }
                embassy_futures::select::Either3::Second(()) => {}
                embassy_futures::select::Either3::Third(control) => {
                    handle_control(control, &mut controller, &mut storage).await;
                }
            }
        }
    }
}

async fn handle_control(
    control: Control,
    controller: &mut WifiController<'static>,
    storage: &mut Option<SettingsStorage>,
) {
    match control {
        Control::Scan => {
            if !WIFI_CONNECTED.load(Ordering::Relaxed) {
                match controller
                    .disconnect_async()
                    .with_timeout(Duration::from_secs(5))
                    .await
                {
                    Ok(Ok(_)) | Ok(Err(esp_radio::wifi::WifiError::NotConnected)) => {}
                    result => {
                        esp_println::println!("Wi-Fi: cannot prepare scan: {:?}", result);
                        SCAN_OUTCOME.signal(Err(RpcError::Unknown));
                        return;
                    }
                }
            }
            const MAX_RADIO_SCAN_RESULTS: usize = 128;
            let result = controller
                .scan_async(&ScanConfig::default().with_max(MAX_RADIO_SCAN_RESULTS))
                .with_timeout(Duration::from_secs(15))
                .await;
            match result {
                Ok(Ok(mut found)) => {
                    esp_println::println!("Wi-Fi: scan found {} access points", found.len());
                    if found.len() == MAX_RADIO_SCAN_RESULTS {
                        esp_println::println!(
                            "Wi-Fi: radio scan is limited to {} access points",
                            MAX_RADIO_SCAN_RESULTS
                        );
                    }
                    for ap in &found {
                        let ssid = ap.ssid.as_str();
                        if ap.ssid.is_empty() {
                            esp_println::println!(
                                "Wi-Fi: scan SSID <hidden>, RSSI {} dBm",
                                ap.signal_strength
                            );
                        } else if ssid.len() != ap.ssid.len() {
                            esp_println::println!(
                                "Wi-Fi: scan SSID <non-UTF-8>, RSSI {} dBm",
                                ap.signal_strength
                            );
                        } else {
                            esp_println::println!(
                                "Wi-Fi: scan SSID {:?}, RSSI {} dBm",
                                ssid,
                                ap.signal_strength
                            );
                        }
                    }
                    found.sort_unstable_by(|a, b| b.signal_strength.cmp(&a.signal_strength));
                    let mut networks = Networks::new();
                    for ap in found {
                        let ssid = ap.ssid.as_str();
                        if ssid.is_empty() || ssid.len() != ap.ssid.len() {
                            continue;
                        }
                        let authentication = match ap.auth_method {
                            Some(AuthenticationMethod::None) => "NO",
                            Some(AuthenticationMethod::Wep) => "WEP",
                            Some(AuthenticationMethod::Wpa) => "WPA",
                            Some(AuthenticationMethod::Wpa2Personal) => "WPA2",
                            Some(AuthenticationMethod::WpaWpa2Personal) => "WPA/WPA2",
                            Some(AuthenticationMethod::Wpa2Enterprise) => "WPA2 EAP",
                            Some(
                                AuthenticationMethod::Wpa3Personal
                                | AuthenticationMethod::Wpa3ExtPsk
                                | AuthenticationMethod::Wpa3Enterprise
                                | AuthenticationMethod::Wpa3EntSuiteB192Bit,
                            ) => "WPA3",
                            Some(
                                AuthenticationMethod::Wpa2Wpa3Personal
                                | AuthenticationMethod::Wpa3ExtPskMixed,
                            ) => "WPA2/WPA3",
                            Some(AuthenticationMethod::Wpa2Wpa3Enterprise) => "WPA2 EAP/WPA3",
                            Some(AuthenticationMethod::WpaEnterprise) => "WPA",
                            Some(AuthenticationMethod::WapiPersonal) => "WAPI",
                            _ => {
                                esp_println::println!(
                                    "Wi-Fi: omitting unsupported scan authentication type"
                                );
                                continue;
                            }
                        };
                        if networks
                            .iter()
                            .any(|network: &Network| network.ssid.as_str() == ssid)
                        {
                            continue;
                        }
                        let Ok(ssid) = heapless::String::try_from(ssid) else {
                            esp_println::println!("Wi-Fi: omitting overlong scan SSID");
                            continue;
                        };
                        if networks
                            .push(Network {
                                ssid,
                                rssi: ap.signal_strength,
                                authentication,
                            })
                            .is_err()
                        {
                            esp_println::println!(
                                "Wi-Fi: scan results truncated to strongest networks"
                            );
                            break;
                        }
                    }
                    SCAN_OUTCOME.signal(Ok(networks));
                }
                other => {
                    esp_println::println!("Wi-Fi: scan failed: {:?}", other);
                    SCAN_OUTCOME.signal(Err(RpcError::Unknown));
                }
            }
        }
        Control::SetNames(names) => {
            let result = match storage.as_mut().and_then(SettingsStorage::names) {
                Some(mut slots) => match names::save(&mut slots, &names) {
                    Ok(()) => {
                        NAMES.lock(|shared| *shared.borrow_mut() = Some(names));
                        Ok(())
                    }
                    Err(error) => {
                        esp_println::println!("Settings: failed to save names: {:?}", error);
                        Err(RpcError::Unknown)
                    }
                },
                None => {
                    esp_println::println!("Settings: name storage is unavailable");
                    Err(RpcError::Unknown)
                }
            };
            NAME_OUTCOME.signal(result);
        }
        Control::ResetSecureStorage => {
            let result = match storage.as_mut() {
                Some(storage) => storage.reset_wifi_storage().await,
                None => Err(esp32c6::Error::Unavailable),
            };
            match result {
                Ok(()) => {
                    esp_println::println!("Settings: secure storage reset; rebooting");
                    RESET_STATUS.store(3, Ordering::Relaxed);
                    Timer::after(Duration::from_secs(2)).await;
                    esp_hal::system::software_reset();
                }
                Err(error) => {
                    RESET_STATUS.store(2, Ordering::Relaxed);
                    STORAGE_STATUS.store(2, Ordering::Relaxed);
                    esp_println::println!("Settings: secure storage reset failed: {:?}", error);
                }
            }
        }
    }
}

async fn connect(
    controller: &mut WifiController<'static>,
    stack: Stack<'static>,
    credentials: &Credentials,
) -> Result<(), &'static str> {
    match controller
        .disconnect_async()
        .with_timeout(Duration::from_secs(5))
        .await
    {
        Ok(Ok(_)) | Ok(Err(esp_radio::wifi::WifiError::NotConnected)) => {}
        Ok(Err(_)) => return Err("disconnect error"),
        Err(_) => return Err("disconnect timeout"),
    }
    stack
        .wait_config_down()
        .with_timeout(Duration::from_secs(5))
        .await
        .map_err(|_| "DHCP shutdown timeout")?;
    let mut dhcp = embassy_net::DhcpConfig::default();
    dhcp.hostname = Some(
        names()
            .hostname()
            .try_into()
            .map_err(|_| "invalid DHCP hostname")?,
    );
    stack.set_config_v4(embassy_net::ConfigV4::Dhcp(dhcp));
    let auth = if credentials.password().is_empty() {
        AuthenticationMethodConfig::Open
    } else {
        AuthenticationMethodConfig::Wpa2Personal(
            credentials
                .password()
                .try_into()
                .map_err(|_| "invalid password")?,
        )
    };
    let config = Config::Station(
        StationConfig::default()
            .with_ssid(credentials.ssid().try_into().map_err(|_| "invalid SSID")?)
            .with_authentication(auth),
    );
    controller
        .set_config(&config)
        .map_err(|_| "invalid Wi-Fi configuration")?;
    controller
        .connect_async()
        .with_timeout(Duration::from_secs(20))
        .await
        .map_err(|_| "connection timeout")?
        .map_err(|_| "connection rejected")?;
    stack
        .wait_config_up()
        .with_timeout(Duration::from_secs(20))
        .await
        .map_err(|_| "DHCP timeout")?;
    esp_println::println!("Wi-Fi: connected with an IPv4 address");
    Ok(())
}
