//! Owns the encrypted settings storage and serializes every change to it.

use embassy_time::{Duration, Timer};

use super::{
    ApiKey, DeviceNames, HomeSensor, KnownSensors, StorageStatus, UpdateError, WifiCredentials,
    messages::Request,
    resources::Resources,
    storage::{Error as StorageError, Storage},
    task::Hardware,
};
use crate::{
    log_error, log_warn,
    platform::{flash::Flash, security::KeySource},
};

/// How long the front panel can show the result of a reset before the device restarts.
const RESTART_DELAY: Duration = Duration::from_secs(2);

pub(super) struct Service {
    storage: Option<Storage>,
    /// Sticky: set by the first storage error, cleared only by a reboot.
    failed: bool,
    resources: &'static Resources,
}

impl Service {
    /// Opens the storage. The secure entropy source needs the radio, which `main` has set up
    /// before it spawns any service.
    pub async fn new(hardware: Hardware, resources: &'static Resources) -> Self {
        let hmac = hardware.hmac;
        #[cfg(feature = "efuse-diagnostics")]
        let hmac = {
            let mut hmac = hmac;
            crate::platform::diagnostics::log_efuse(hmac.reborrow());
            hmac
        };
        let mut storage = match Storage::new(Flash::new(hardware.flash), KeySource::new(hmac)).await
        {
            Ok(storage) => Some(storage),
            Err(error) => {
                log_error!("Settings: flash storage initialization failed: {:?}", error);
                None
            }
        };
        if let Some(storage) = storage.as_mut() {
            storage.initialize_entropy();
        }
        Self {
            storage,
            failed: false,
            resources,
        }
    }

    pub async fn run(mut self) -> ! {
        let resources = self.resources;
        self.load().await;
        loop {
            let request = resources.requests.next().await;
            let restart = matches!(request, Request::Reset);
            let result = match request {
                Request::SaveWifi(credentials) => self.save_wifi(&credentials).await,
                Request::SetDeviceNames(names) => self.set_device_names(names).await,
                Request::SetHomeSensor(sensor) => self.set_home_sensor(sensor).await,
                Request::SetKnownSensors(sensors) => self.set_known_sensors(&sensors).await,
                Request::SetApiKey { expected, key } => self.set_api_key(expected, key).await,
                Request::Reset => self.reset().await,
            };
            resources.requests.reply(result);
            if restart && result.is_ok() {
                Timer::after(RESTART_DELAY).await;
                esp_hal::system::software_reset();
            }
        }
    }

    /// Loads all settings once and publishes them. Defaults apply for anything that could not
    /// be loaded.
    async fn load(&mut self) {
        let resources = self.resources;
        let mut names = DeviceNames::default();
        let mut wifi = None;
        let mut sensors = KnownSensors::default();
        if let Some(storage) = self.writable() {
            let loaded_names = storage.load::<DeviceNames>().await;
            let loaded_wifi = storage.load::<WifiCredentials>().await;
            let loaded_key = storage.load::<ApiKey>().await;
            let loaded_home = storage.load::<HomeSensor>().await;
            let loaded_sensors = storage.load::<KnownSensors>().await;
            resources
                .storage_status
                .sender()
                .send(StorageStatus::Available);
            match loaded_names {
                Ok(Some(loaded)) => names = loaded,
                Ok(None) => {}
                Err(error) => self.fail("cannot load device names", &error),
            }
            match loaded_wifi {
                Ok(loaded) => wifi = loaded,
                Err(error) => self.fail("cannot load encrypted configuration", &error),
            }
            match loaded_key {
                Ok(Some(key)) => resources.api_key.sender().send(key),
                Ok(None) => {}
                Err(error) => self.fail("cannot load API key", &error),
            }
            match loaded_home {
                Ok(Some(sensor)) => resources.home_sensor.sender().send(sensor),
                Ok(None) => {}
                Err(error) => self.fail("cannot load home sensor", &error),
            }
            match loaded_sensors {
                Ok(Some(loaded)) => sensors = loaded,
                Ok(None) => {}
                Err(error) => self.fail("cannot load known sensors", &error),
            }
        } else {
            self.fail("cannot use encrypted storage", &StorageError::Unavailable);
        }
        resources.device_names.sender().send(names);
        resources.loaded_wifi.signal(wifi);
        resources.loaded_sensors.signal(sensors);
        resources.ready.publish();
    }

    /// The single check for whether settings may be written. A storage error
    /// is sticky: nothing is written again until a reset or reboot.
    fn writable(&mut self) -> Option<&mut Storage> {
        if self.failed {
            return None;
        }
        self.storage.as_mut().filter(|storage| storage.available())
    }

    fn fail(&mut self, message: &str, error: &StorageError) {
        self.failed = true;
        self.resources
            .storage_status
            .sender()
            .send(StorageStatus::Failed);
        log_error!("Settings: {}: {:?}", message, error);
    }

    async fn save_wifi(&mut self, credentials: &WifiCredentials) -> Result<(), UpdateError> {
        match self.writable() {
            Some(storage) => match storage.save(credentials).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    self.fail("failed to save encrypted configuration", &error);
                    Err(UpdateError::StorageFailed)
                }
            },
            None => {
                log_warn!("Settings: connected, but credentials will be lost on reboot");
                Err(UpdateError::StorageFailed)
            }
        }
    }

    async fn set_device_names(&mut self, names: DeviceNames) -> Result<(), UpdateError> {
        match self.writable() {
            Some(storage) => match storage.save(&names).await {
                Ok(()) => {
                    self.resources.device_names.sender().send(names);
                    Ok(())
                }
                Err(error) => {
                    self.fail("failed to save names", &error);
                    Err(UpdateError::StorageFailed)
                }
            },
            None => {
                log_warn!("Settings: encrypted storage is unavailable");
                Err(UpdateError::StorageFailed)
            }
        }
    }

    async fn set_home_sensor(&mut self, sensor: HomeSensor) -> Result<(), UpdateError> {
        match self.writable() {
            Some(storage) => match storage.save(&sensor).await {
                Ok(()) => {
                    self.resources.home_sensor.sender().send(sensor);
                    Ok(())
                }
                Err(error) => {
                    self.fail("failed to save home sensor", &error);
                    Err(UpdateError::StorageFailed)
                }
            },
            None => {
                log_warn!("Settings: encrypted storage is unavailable");
                Err(UpdateError::StorageFailed)
            }
        }
    }

    async fn set_known_sensors(&mut self, sensors: &KnownSensors) -> Result<(), UpdateError> {
        match self.writable() {
            Some(storage) => match storage.save(sensors).await {
                Ok(()) => Ok(()),
                Err(error) => {
                    self.fail("failed to save known sensors", &error);
                    Err(UpdateError::StorageFailed)
                }
            },
            None => {
                log_warn!("Settings: encrypted storage is unavailable");
                Err(UpdateError::StorageFailed)
            }
        }
    }

    async fn set_api_key(
        &mut self,
        expected: Option<ApiKey>,
        key: ApiKey,
    ) -> Result<(), UpdateError> {
        if self.resources.api_key.try_get() != expected {
            return Err(UpdateError::KeyReplaced);
        }
        match self.writable() {
            Some(storage) => match storage.save(&key).await {
                Ok(()) => {
                    self.resources.api_key.sender().send(key);
                    Ok(())
                }
                Err(error) => {
                    self.fail("failed to save API key", &error);
                    Err(UpdateError::StorageFailed)
                }
            },
            None => {
                log_warn!("Settings: encrypted storage is unavailable");
                Err(UpdateError::StorageFailed)
            }
        }
    }

    /// Reset must work even when storage has failed, as it is the recovery path.
    async fn reset(&mut self) -> Result<(), UpdateError> {
        let result = match self.storage.as_mut() {
            Some(storage) => storage.reset().await,
            None => Err(StorageError::Unavailable),
        };
        match result {
            Ok(()) => {
                log_warn!("Settings: secure storage reset; rebooting");
                Ok(())
            }
            Err(error) => {
                self.fail("secure storage reset failed", &error);
                Err(UpdateError::StorageFailed)
            }
        }
    }
}
