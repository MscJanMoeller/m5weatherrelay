//! The encrypted record store: partition layout, key pinning, reset guard and the
//! record format of each setting. Independent of the hardware it runs on.

use core::ops::Range;

use crc::{CRC_32_ISO_HDLC, Crc};
use embedded_storage_async::nor_flash::{NorFlash, ReadNorFlash};
use improv_wifi_embedded::Credentials;
use sequential_storage_secure::{
    ConfigError, Error as StoreError, KeyProvider, MAX_SECRET_LEN, NonceSource, SCRATCH_SIZE,
    SecureStorage,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::types::{API_KEY_LEN, ApiKey, DeviceNames, HomeSensor, SensorId};
use crate::platform::flash::PartitionInfo;

pub const DATA_RANGE: Range<u32> = 0x9000..0xd000;
pub const METADATA_RANGE: Range<u32> = 0xd000..0xf000;
const PIN_RANGE: Range<u32> = 0xd000..0xe000;
const RESET_GUARD_RANGE: Range<u32> = 0xe000..0xf000;
const HEADER_SIZE: usize = 16;
const RESET_MARKER_SIZE: usize = 4;
const RECORD_MARKER_OFFSET: u32 = HEADER_SIZE as u32;
const NAMES_MARKER_OFFSET: u32 = RECORD_MARKER_OFFSET + RESET_MARKER_SIZE as u32;
const API_KEY_MARKER_OFFSET: u32 = NAMES_MARKER_OFFSET + RESET_MARKER_SIZE as u32;
const HOME_SENSOR_MARKER_OFFSET: u32 = API_KEY_MARKER_OFFSET + RESET_MARKER_SIZE as u32;
const MAGIC: [u8; 4] = *b"MWK1";
const CHECKSUM: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);

/// Where a setting lives in the encrypted store.
#[derive(Clone, Copy)]
pub struct Record {
    namespace: &'static str,
    name: &'static str,
    marker_offset: u32,
}

/// A setting persisted as one encrypted record.
pub trait Setting: Sized + PartialEq {
    const RECORD: Record;

    /// Encodes into `buffer` and returns the encoded length.
    fn encode(&self, buffer: &mut [u8]) -> Option<usize>;

    /// Decodes and validates stored bytes.
    fn decode(bytes: &[u8]) -> Option<Self>;
}

#[derive(Serialize, Deserialize)]
struct Wifi<'a> {
    ssid: &'a str,
    password: &'a str,
}

impl Setting for Credentials {
    const RECORD: Record = Record {
        namespace: "wifi",
        name: "credentials",
        marker_offset: RECORD_MARKER_OFFSET,
    };

    fn encode(&self, buffer: &mut [u8]) -> Option<usize> {
        let wifi = Wifi {
            ssid: self.ssid(),
            password: self.password(),
        };
        postcard::to_slice(&wifi, buffer)
            .ok()
            .map(|bytes| bytes.len())
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let wifi: Wifi<'_> = postcard::from_bytes(bytes).ok()?;
        Credentials::new(wifi.ssid, wifi.password).ok()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredNames<'a> {
    hostname: &'a str,
    device_name: &'a str,
}

impl Setting for DeviceNames {
    const RECORD: Record = Record {
        namespace: "device",
        name: "names",
        marker_offset: NAMES_MARKER_OFFSET,
    };

    fn encode(&self, buffer: &mut [u8]) -> Option<usize> {
        let names = StoredNames {
            hostname: self.hostname(),
            device_name: self.device_name(),
        };
        postcard::to_slice(&names, buffer)
            .ok()
            .map(|bytes| bytes.len())
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let names: StoredNames<'_> = postcard::from_bytes(bytes).ok()?;
        DeviceNames::new(names.hostname, names.device_name).ok()
    }
}

impl Setting for ApiKey {
    const RECORD: Record = Record {
        namespace: "api",
        name: "key",
        marker_offset: API_KEY_MARKER_OFFSET,
    };

    fn encode(&self, buffer: &mut [u8]) -> Option<usize> {
        buffer
            .get_mut(..API_KEY_LEN)?
            .copy_from_slice(self.as_bytes());
        Some(API_KEY_LEN)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        Some(ApiKey::new(bytes.try_into().ok()?))
    }
}

#[derive(Serialize, Deserialize)]
struct StoredSensor<'a> {
    vendor: &'a str,
    model_id: &'a str,
    device: u32,
}

impl Setting for HomeSensor {
    const RECORD: Record = Record {
        namespace: "device",
        name: "home_sensor",
        marker_offset: HOME_SENSOR_MARKER_OFFSET,
    };

    fn encode(&self, buffer: &mut [u8]) -> Option<usize> {
        let stored = self.0.as_ref().map(|sensor| StoredSensor {
            vendor: sensor.vendor(),
            model_id: sensor.model_id(),
            device: sensor.device(),
        });
        postcard::to_slice(&stored, buffer)
            .ok()
            .map(|bytes| bytes.len())
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let stored: Option<StoredSensor<'_>> = postcard::from_bytes(bytes).ok()?;
        match stored {
            None => Some(Self(None)),
            Some(sensor) => SensorId::new(sensor.vendor, sensor.model_id, sensor.device)
                .map(|id| Self(Some(id))),
        }
    }
}

#[derive(Debug)]
pub enum MetadataError<E> {
    Flash(E),
    ResetRequired,
    AlreadyPinned,
    VerificationFailed,
}

#[derive(Debug)]
pub enum Error<F, K, R> {
    // The payloads are only printed through `Debug`, which the dead-code analysis ignores.
    #[allow(dead_code)]
    Configuration(ConfigError),
    Metadata(MetadataError<F>),
    #[allow(dead_code)]
    Storage(StoreError<F, K, R>),
    /// The record authenticated but does not hold a valid setting.
    #[allow(dead_code)]
    InvalidRecord(&'static str),
    UnexpectedRecord,
    MissingRecord,
    Serialization,
    VerificationFailed,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PartitionError {
    Missing,
    Invalid,
}

pub fn validate_partitions<I: Iterator<Item = PartitionInfo>>(
    partitions: impl Fn() -> I,
    capacity: u32,
) -> Result<(), PartitionError> {
    for (name, expected) in [
        (b"settings".as_slice(), DATA_RANGE),
        (b"keymeta", METADATA_RANGE),
    ] {
        let matches_name = |entry: &PartitionInfo| {
            entry.label.starts_with(name)
                && entry.label[name.len()..]
                    .iter()
                    .all(|byte| *byte == 0 || *byte == 0xff)
        };
        let mut matches = partitions().filter(matches_name);
        let entry = matches.next().ok_or(PartitionError::Missing)?;
        let end = entry
            .offset
            .checked_add(entry.size)
            .ok_or(PartitionError::Invalid)?;
        if matches.next().is_some()
            || entry.kind != 1
            || entry.subtype != 6
            || entry.flags & 0x03 != 0
            || entry.offset != expected.start
            || end != expected.end
            || end > capacity
        {
            return Err(PartitionError::Invalid);
        }
        for other in partitions().filter(|other| !matches_name(other)) {
            let other_end = other
                .offset
                .checked_add(other.size)
                .ok_or(PartitionError::Invalid)?;
            if entry.offset < other_end && other.offset < end {
                return Err(PartitionError::Invalid);
            }
        }
    }
    Ok(())
}

fn header(key_id: u8) -> [u8; HEADER_SIZE] {
    let mut result = [0xff; HEADER_SIZE];
    result[..4].copy_from_slice(&MAGIC);
    result[4] = key_id;
    let checksum = CHECKSUM.checksum(&result[..8]);
    result[8..12].copy_from_slice(&checksum.to_le_bytes());
    result
}

async fn erased<F: ReadNorFlash>(
    flash: &mut F,
    range: Range<u32>,
) -> Result<bool, MetadataError<F::Error>> {
    let mut buffer = [0; 256];
    for offset in (range.start..range.end).step_by(buffer.len()) {
        flash
            .read(offset, &mut buffer)
            .await
            .map_err(MetadataError::Flash)?;
        if buffer.iter().any(|byte| *byte != 0xff) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub async fn read_pin<F: NorFlash>(flash: &mut F) -> Result<Option<u8>, MetadataError<F::Error>> {
    if !erased(flash, RESET_GUARD_RANGE).await? {
        return Err(MetadataError::ResetRequired);
    }
    let mut bytes = [0; HEADER_SIZE];
    flash
        .read(METADATA_RANGE.start, &mut bytes)
        .await
        .map_err(MetadataError::Flash)?;
    if bytes.iter().all(|byte| *byte == 0xff) {
        if erased(flash, PIN_RANGE).await? && erased(flash, DATA_RANGE).await? {
            return Ok(None);
        }
        return Err(MetadataError::ResetRequired);
    }
    let key_id = bytes[4];
    if bytes[..HEADER_SIZE] != header(key_id) {
        return Err(MetadataError::ResetRequired);
    }
    Ok(Some(key_id))
}

pub async fn write_pin<F: NorFlash>(
    flash: &mut F,
    key_id: u8,
) -> Result<(), MetadataError<F::Error>> {
    if read_pin(flash).await?.is_some() {
        return Err(MetadataError::AlreadyPinned);
    }
    flash
        .write(METADATA_RANGE.start, &header(key_id))
        .await
        .map_err(MetadataError::Flash)?;
    if read_pin(flash).await? != Some(key_id) {
        return Err(MetadataError::VerificationFailed);
    }
    Ok(())
}

/// Called only after explicit physical confirmation.
pub async fn reset<F: NorFlash>(flash: &mut F) -> Result<(), MetadataError<F::Error>> {
    let marker_offset = RESET_GUARD_RANGE.start;
    let mut marker = [0; RESET_MARKER_SIZE];
    flash
        .read(marker_offset, &mut marker)
        .await
        .map_err(MetadataError::Flash)?;
    if marker == [0xff; RESET_MARKER_SIZE] {
        flash
            .write(marker_offset, &[0; RESET_MARKER_SIZE])
            .await
            .map_err(MetadataError::Flash)?;
        flash
            .read(marker_offset, &mut marker)
            .await
            .map_err(MetadataError::Flash)?;
        if marker != [0; RESET_MARKER_SIZE] {
            return Err(MetadataError::VerificationFailed);
        }
    }
    flash
        .erase(DATA_RANGE.start, DATA_RANGE.end)
        .await
        .map_err(MetadataError::Flash)?;
    if !erased(flash, DATA_RANGE).await? {
        return Err(MetadataError::VerificationFailed);
    }
    flash
        .erase(PIN_RANGE.start, PIN_RANGE.end)
        .await
        .map_err(MetadataError::Flash)?;
    if !erased(flash, PIN_RANGE).await? {
        return Err(MetadataError::VerificationFailed);
    }
    flash
        .erase(RESET_GUARD_RANGE.start, RESET_GUARD_RANGE.end)
        .await
        .map_err(MetadataError::Flash)?;
    if !erased(flash, RESET_GUARD_RANGE).await? {
        return Err(MetadataError::VerificationFailed);
    }
    Ok(())
}

async fn record_started<F: ReadNorFlash>(
    flash: &mut F,
    marker_offset: u32,
) -> Result<bool, MetadataError<F::Error>> {
    let mut marker = [0; RESET_MARKER_SIZE];
    flash
        .read(METADATA_RANGE.start + marker_offset, &mut marker)
        .await
        .map_err(MetadataError::Flash)?;
    Ok(marker != [0xff; RESET_MARKER_SIZE])
}

async fn mark_record_started<F: NorFlash>(
    flash: &mut F,
    record: Record,
) -> Result<(), MetadataError<F::Error>> {
    let offset = METADATA_RANGE.start + record.marker_offset;
    flash
        .write(offset, &[0; RESET_MARKER_SIZE])
        .await
        .map_err(MetadataError::Flash)?;
    let mut marker = [0xff; RESET_MARKER_SIZE];
    flash
        .read(offset, &mut marker)
        .await
        .map_err(MetadataError::Flash)?;
    if marker != [0; RESET_MARKER_SIZE] {
        return Err(MetadataError::VerificationFailed);
    }
    Ok(())
}

/// A record that was saved before must still be there; one that was not must be absent.
pub async fn load<T: Setting, F: NorFlash, K: KeyProvider, R: NonceSource>(
    mut flash: F,
    key: K,
    random: R,
) -> Result<Option<T>, Error<F::Error, K::Error, R::Error>> {
    let record = T::RECORD;
    let recorded = record_started(&mut flash, record.marker_offset)
        .await
        .map_err(Error::Metadata)?;
    let mut store =
        SecureStorage::new(flash, DATA_RANGE, key, random).map_err(Error::Configuration)?;
    let mut scratch = [0; SCRATCH_SIZE];
    let mut plaintext = Zeroizing::new([0; MAX_SECRET_LEN]);
    match store
        .get_secret(record.namespace, record.name, &mut *plaintext, &mut scratch)
        .await
    {
        Ok(_) if !recorded => Err(Error::UnexpectedRecord),
        Ok(len) => T::decode(&plaintext[..len])
            .map(Some)
            .ok_or(Error::InvalidRecord(record.name)),
        Err(StoreError::Missing) if recorded => Err(Error::MissingRecord),
        Err(StoreError::Missing) => Ok(None),
        Err(error) => Err(Error::Storage(error)),
    }
}

/// Replaces the record after verifying that the stored one is intact and readable
/// with this key, then reads the new value back to verify it.
pub async fn save<T: Setting, F: NorFlash, K: KeyProvider, R: NonceSource>(
    mut flash: F,
    mut key: K,
    mut random: R,
    value: &T,
) -> Result<(), Error<F::Error, K::Error, R::Error>> {
    let record = T::RECORD;
    let recorded = record_started(&mut flash, record.marker_offset)
        .await
        .map_err(Error::Metadata)?;
    load::<T, _, _, _>(&mut flash, &mut key, &mut random).await?;
    if !recorded {
        mark_record_started(&mut flash, record)
            .await
            .map_err(Error::Metadata)?;
    }
    let mut store =
        SecureStorage::new(flash, DATA_RANGE, key, random).map_err(Error::Configuration)?;
    let mut scratch = [0; SCRATCH_SIZE];
    let mut plaintext = Zeroizing::new([0; MAX_SECRET_LEN]);
    let encoded_len = value.encode(&mut *plaintext).ok_or(Error::Serialization)?;
    store
        .set_secret(
            record.namespace,
            record.name,
            &plaintext[..encoded_len],
            &mut scratch,
        )
        .await
        .map_err(Error::Storage)?;
    let len = store
        .get_secret(record.namespace, record.name, &mut *plaintext, &mut scratch)
        .await
        .map_err(Error::Storage)?;
    if len != encoded_len || T::decode(&plaintext[..len]).as_ref() != Some(value) {
        return Err(Error::VerificationFailed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::{future::Future, pin::pin, task::Poll};
    use embedded_storage_async::nor_flash::{ErrorType, NorFlashError, NorFlashErrorKind};

    fn run<F: Future>(future: F) -> F::Output {
        let mut context = core::task::Context::from_waker(std::task::Waker::noop());
        match pin!(future).poll(&mut context) {
            Poll::Ready(value) => value,
            Poll::Pending => panic!("test flash unexpectedly blocked"),
        }
    }

    #[derive(Debug)]
    struct FlashError;

    impl NorFlashError for FlashError {
        fn kind(&self) -> NorFlashErrorKind {
            NorFlashErrorKind::Other
        }
    }

    struct Flash {
        bytes: [u8; 0x10000],
        fail_erase_at: Option<u32>,
        data_erase_count: usize,
    }

    impl Flash {
        fn new() -> Self {
            Self {
                bytes: [0xff; 0x10000],
                fail_erase_at: None,
                data_erase_count: 0,
            }
        }
    }

    impl ErrorType for Flash {
        type Error = FlashError;
    }

    impl ReadNorFlash for Flash {
        const READ_SIZE: usize = 4;

        async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
            let start = offset as usize;
            bytes.copy_from_slice(
                self.bytes
                    .get(start..start + bytes.len())
                    .ok_or(FlashError)?,
            );
            Ok(())
        }

        fn capacity(&self) -> usize {
            self.bytes.len()
        }
    }

    impl NorFlash for Flash {
        const WRITE_SIZE: usize = 4;
        const ERASE_SIZE: usize = 0x1000;

        async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
            let start = offset as usize;
            for (stored, value) in self
                .bytes
                .get_mut(start..start + bytes.len())
                .ok_or(FlashError)?
                .iter_mut()
                .zip(bytes)
            {
                *stored &= *value;
            }
            Ok(())
        }

        async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
            if self.fail_erase_at == Some(from) {
                return Err(FlashError);
            }
            self.bytes
                .get_mut(from as usize..to as usize)
                .ok_or(FlashError)?
                .fill(0xff);
            if DATA_RANGE.contains(&from) {
                self.data_erase_count += 1;
            }
            Ok(())
        }
    }

    struct TestKey(u8);

    impl KeyProvider for TestKey {
        type Error = core::convert::Infallible;

        fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error> {
            output.fill(self.0);
            Ok(())
        }
    }

    struct TestNonce(u8);

    impl NonceSource for TestNonce {
        type Error = core::convert::Infallible;

        fn fill_nonce(&mut self, nonce: &mut [u8; 24]) -> Result<(), Self::Error> {
            nonce.fill(self.0);
            self.0 += 1;
            Ok(())
        }
    }

    // Typed shorthands so each test names the setting, not the generic parameters.
    async fn load<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
    ) -> Result<Option<Credentials>, Error<F::Error, K::Error, R::Error>> {
        super::load(flash, key, random).await
    }

    async fn save<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
        credentials: &Credentials,
    ) -> Result<(), Error<F::Error, K::Error, R::Error>> {
        super::save(flash, key, random, credentials).await
    }

    async fn load_names<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
    ) -> Result<Option<DeviceNames>, Error<F::Error, K::Error, R::Error>> {
        super::load(flash, key, random).await
    }

    async fn save_names<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
        names: &DeviceNames,
    ) -> Result<(), Error<F::Error, K::Error, R::Error>> {
        super::save(flash, key, random, names).await
    }

    async fn load_key<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
    ) -> Result<Option<ApiKey>, Error<F::Error, K::Error, R::Error>> {
        super::load(flash, key, random).await
    }

    async fn save_key<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
        api_key: &ApiKey,
    ) -> Result<(), Error<F::Error, K::Error, R::Error>> {
        super::save(flash, key, random, api_key).await
    }

    async fn load_home<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
    ) -> Result<Option<HomeSensor>, Error<F::Error, K::Error, R::Error>> {
        super::load(flash, key, random).await
    }

    async fn save_home<F: NorFlash, K: KeyProvider, R: NonceSource>(
        flash: F,
        key: K,
        random: R,
        home: &HomeSensor,
    ) -> Result<(), Error<F::Error, K::Error, R::Error>> {
        super::save(flash, key, random, home).await
    }

    fn partition(name: &[u8], range: Range<u32>) -> PartitionInfo {
        let mut label = [0; 16];
        label[..name.len()].copy_from_slice(name);
        PartitionInfo {
            label,
            kind: 1,
            subtype: 6,
            offset: range.start,
            size: range.end - range.start,
            flags: 0,
        }
    }

    #[test]
    fn validates_both_reserved_partitions_and_rejects_overlap() {
        let data = partition(b"settings", DATA_RANGE);
        let metadata = partition(b"keymeta", METADATA_RANGE);
        assert_eq!(
            validate_partitions(|| [data, metadata].into_iter(), 0x10000),
            Ok(())
        );
        let old_data = partition(b"credentials", DATA_RANGE);
        assert_eq!(
            validate_partitions(|| [old_data, metadata].into_iter(), 0x10000),
            Err(PartitionError::Missing)
        );
        assert_eq!(
            validate_partitions(|| [data].into_iter(), 0x10000),
            Err(PartitionError::Missing)
        );
        assert_eq!(
            validate_partitions(
                || [data, metadata, partition(b"other", 0xa000..0xc000)].into_iter(),
                0x10000,
            ),
            Err(PartitionError::Invalid)
        );
        assert_eq!(
            validate_partitions(
                || [
                    data,
                    PartitionInfo {
                        flags: 1,
                        ..metadata
                    }
                ]
                .into_iter(),
                0x10000,
            ),
            Err(PartitionError::Invalid)
        );
    }

    #[test]
    fn pin_is_persistent_and_dirty_unpinned_data_requires_reset() {
        let mut flash = Flash::new();
        assert!(matches!(run(read_pin(&mut flash)), Ok(None)));
        run(write_pin(&mut flash, 5)).unwrap();
        assert!(matches!(run(read_pin(&mut flash)), Ok(Some(5))));
        assert!(matches!(
            run(write_pin(&mut flash, 4)),
            Err(MetadataError::AlreadyPinned)
        ));
        flash.bytes[METADATA_RANGE.start as usize + 4] = 4;
        assert!(matches!(
            run(read_pin(&mut flash)),
            Err(MetadataError::ResetRequired)
        ));

        let mut flash = Flash::new();
        flash.bytes[DATA_RANGE.start as usize] = 0;
        assert!(matches!(
            run(read_pin(&mut flash)),
            Err(MetadataError::ResetRequired)
        ));
    }

    #[test]
    fn interrupted_reset_requires_confirmation_again_and_erases_all_settings() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        flash.bytes[DATA_RANGE.start as usize] = 0;
        flash.bytes[DATA_RANGE.end as usize - 1] = 0x12;
        flash.fail_erase_at = Some(DATA_RANGE.start);
        assert!(matches!(
            run(reset(&mut flash)),
            Err(MetadataError::Flash(_))
        ));
        assert!(matches!(
            run(read_pin(&mut flash)),
            Err(MetadataError::ResetRequired)
        ));
        flash.fail_erase_at = None;
        run(reset(&mut flash)).unwrap();
        assert!(matches!(run(read_pin(&mut flash)), Ok(None)));
        assert_eq!(flash.bytes[DATA_RANGE.end as usize - 1], 0xff);
    }

    #[test]
    fn reset_guard_survives_interrupted_pin_sector_erase() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        let credentials = Credentials::new("network", "test-password").unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(1), &credentials)).unwrap();

        flash.bytes[RESET_GUARD_RANGE.start as usize..RESET_GUARD_RANGE.start as usize + 4].fill(0);
        flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize].fill(0xff);
        // Simulate a torn pin-sector erase that leaves a valid header but erases its record marker.
        flash.bytes[PIN_RANGE.start as usize + RECORD_MARKER_OFFSET as usize] = 0xff;
        assert!(matches!(
            run(read_pin(&mut flash)),
            Err(MetadataError::ResetRequired)
        ));

        flash.bytes[PIN_RANGE.start as usize..PIN_RANGE.end as usize].fill(0xff);
        flash.bytes[RESET_GUARD_RANGE.start as usize] = 0xff;
        assert!(matches!(
            run(read_pin(&mut flash)),
            Err(MetadataError::ResetRequired)
        ));
        run(reset(&mut flash)).unwrap();
        assert!(matches!(run(read_pin(&mut flash)), Ok(None)));
    }

    #[test]
    fn failed_erase_at_each_reset_stage_requires_another_confirmation() {
        for offset in [DATA_RANGE.start, PIN_RANGE.start, RESET_GUARD_RANGE.start] {
            let mut flash = Flash::new();
            run(write_pin(&mut flash, 5)).unwrap();
            flash.bytes[DATA_RANGE.start as usize] = 0;
            flash.fail_erase_at = Some(offset);
            assert!(matches!(
                run(reset(&mut flash)),
                Err(MetadataError::Flash(_))
            ));
            assert!(matches!(
                run(read_pin(&mut flash)),
                Err(MetadataError::ResetRequired)
            ));
            flash.fail_erase_at = None;
            run(reset(&mut flash)).unwrap();
            assert!(matches!(run(read_pin(&mut flash)), Ok(None)));
        }
    }

    #[test]
    fn credentials_roundtrip_and_wrong_key_is_rejected() {
        let mut flash = Flash::new();
        let credentials = Credentials::new("network", "test-password").unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(1), &credentials)).unwrap();
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(2))).unwrap(),
            Some(credentials.clone())
        );
        assert!(matches!(
            run(load(&mut flash, TestKey(2), TestNonce(3))),
            Err(Error::Storage(StoreError::Authentication))
        ));
        let replacement = Credentials::new("network", "new-password").unwrap();
        assert!(matches!(
            run(save(&mut flash, TestKey(2), TestNonce(4), &replacement)),
            Err(Error::Storage(StoreError::Authentication))
        ));
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(5))).unwrap(),
            Some(credentials)
        );
        run(save(&mut flash, TestKey(1), TestNonce(6), &replacement)).unwrap();
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(7))).unwrap(),
            Some(replacement)
        );
        assert!(
            !flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize]
                .windows(b"test-password".len())
                .any(|bytes| bytes == b"test-password")
        );
    }

    #[test]
    fn missing_previously_saved_record_is_not_treated_as_fresh_storage() {
        let mut flash = Flash::new();
        let credentials = Credentials::new("network", "test-password").unwrap();
        run(write_pin(&mut flash, 5)).unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(1), &credentials)).unwrap();
        flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize].fill(0xff);
        assert!(matches!(
            run(load(&mut flash, TestKey(1), TestNonce(2))),
            Err(Error::MissingRecord)
        ));
        assert!(matches!(
            run(save(&mut flash, TestKey(1), TestNonce(3), &credentials)),
            Err(Error::MissingRecord)
        ));
    }

    #[test]
    fn unexpected_records_remain_invalid_after_rejected_saves() {
        let mut flash = Flash::new();
        let credentials = Credentials::new("network", "test-password").unwrap();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        run(write_pin(&mut flash, 5)).unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(1), &credentials)).unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(2), &names)).unwrap();
        let marker_start = METADATA_RANGE.start as usize + RECORD_MARKER_OFFSET as usize;
        flash.bytes[marker_start..marker_start + 2 * RESET_MARKER_SIZE].fill(0xff);

        assert!(matches!(
            run(save(&mut flash, TestKey(1), TestNonce(3), &credentials)),
            Err(Error::UnexpectedRecord)
        ));
        assert!(matches!(
            run(save_names(&mut flash, TestKey(1), TestNonce(4), &names)),
            Err(Error::UnexpectedRecord)
        ));
        assert!(matches!(
            run(load(&mut flash, TestKey(1), TestNonce(5))),
            Err(Error::UnexpectedRecord)
        ));
        assert!(matches!(
            run(load_names(&mut flash, TestKey(1), TestNonce(6))),
            Err(Error::UnexpectedRecord)
        ));
    }

    #[test]
    fn names_roundtrip_in_the_encrypted_store() {
        let mut flash = Flash::new();
        let credentials = Credentials::new("network", "test-password").unwrap();
        let names = DeviceNames::new("weather-relay", "Garden relay").unwrap();
        run(write_pin(&mut flash, 5)).unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(1), &credentials)).unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(2), &names)).unwrap();
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(3))).unwrap(),
            Some(credentials)
        );
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(names.clone())
        );
        assert!(
            !flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize]
                .windows(names.device_name().len())
                .any(|bytes| bytes == names.device_name().as_bytes())
        );
        let updated = DeviceNames::new("new-relay", "Updated").unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(5), &updated)).unwrap();
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(6))).unwrap(),
            Some(updated)
        );
    }

    #[test]
    fn wifi_can_be_added_after_names() {
        let mut flash = Flash::new();
        let credentials = Credentials::new("network", "test-password").unwrap();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        run(write_pin(&mut flash, 5)).unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(1), &names)).unwrap();
        run(save(&mut flash, TestKey(1), TestNonce(2), &credentials)).unwrap();
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(3))).unwrap(),
            Some(credentials)
        );
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(names)
        );
    }

    #[test]
    fn wrong_key_and_missing_name_record_do_not_overwrite_settings() {
        let mut flash = Flash::new();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        run(write_pin(&mut flash, 5)).unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(1), &names)).unwrap();
        assert!(matches!(
            run(load_names(&mut flash, TestKey(2), TestNonce(2))),
            Err(Error::Storage(StoreError::Authentication))
        ));
        assert!(matches!(
            run(save_names(&mut flash, TestKey(2), TestNonce(3), &names)),
            Err(Error::Storage(StoreError::Authentication))
        ));
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(names.clone())
        );
        flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize].fill(0xff);
        assert!(matches!(
            run(save_names(&mut flash, TestKey(1), TestNonce(5), &names)),
            Err(Error::MissingRecord)
        ));
    }

    #[test]
    fn api_key_roundtrips_encrypted_and_independent_of_the_other_settings() {
        let mut flash = Flash::new();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        let api_key = ApiKey::new([0x5a; API_KEY_LEN]);
        run(write_pin(&mut flash, 5)).unwrap();
        assert_eq!(
            run(load_key(&mut flash, TestKey(1), TestNonce(1))).unwrap(),
            None
        );
        run(save_names(&mut flash, TestKey(1), TestNonce(2), &names)).unwrap();
        run(save_key(&mut flash, TestKey(1), TestNonce(3), &api_key)).unwrap();
        assert_eq!(
            run(load_key(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(api_key.clone())
        );
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(5))).unwrap(),
            Some(names)
        );
        assert!(
            !flash.bytes[DATA_RANGE.start as usize..DATA_RANGE.end as usize]
                .windows(API_KEY_LEN)
                .any(|bytes| bytes == api_key.as_bytes())
        );
        assert!(ApiKey::decode(&[0; API_KEY_LEN - 1]).is_none());
        assert!(ApiKey::decode(&[0; API_KEY_LEN + 1]).is_none());
        assert_eq!(std::format!("{api_key:?}"), "ApiKey(..)");
    }

    #[test]
    fn the_home_sensor_keeps_its_choice_apart_from_the_default_and_the_other_settings() {
        let mut flash = Flash::new();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        let sensor = HomeSensor(Some(SensorId::new("Ecowitt", "WS90", 0x01136c).unwrap()));
        run(write_pin(&mut flash, 5)).unwrap();
        run(save_names(&mut flash, TestKey(1), TestNonce(1), &names)).unwrap();
        // Never chosen is not the same as having chosen none.
        assert_eq!(
            run(load_home(&mut flash, TestKey(1), TestNonce(2))).unwrap(),
            None
        );
        run(save_home(&mut flash, TestKey(1), TestNonce(3), &sensor)).unwrap();
        assert_eq!(
            run(load_home(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(sensor)
        );
        run(save_home(
            &mut flash,
            TestKey(1),
            TestNonce(5),
            &HomeSensor(None),
        ))
        .unwrap();
        assert_eq!(
            run(load_home(&mut flash, TestKey(1), TestNonce(6))).unwrap(),
            Some(HomeSensor(None))
        );
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(7))).unwrap(),
            Some(names)
        );
    }

    #[test]
    fn reads_the_home_sensor_in_its_stored_format_and_leaves_older_stores_alone() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        // An older store, from before the home sensor could be chosen, has no such record.
        flash.bytes[0xd010..0xd01c].fill(0);
        assert_eq!(
            run(load_home(&mut flash, TestKey(1), TestNonce(1))).unwrap(),
            None
        );
        flash.bytes[0xd01c..0xd020].fill(0);
        {
            let mut store =
                SecureStorage::new(&mut flash, 0x9000..0xd000, TestKey(1), TestNonce(2)).unwrap();
            let mut scratch = [0; SCRATCH_SIZE];
            run(store.set_secret(
                "device",
                "home_sensor",
                b"\x01\x07Ecowitt\x04WS90\xec\xa6\x04",
                &mut scratch,
            ))
            .unwrap();
        }
        assert_eq!(
            run(load_home(&mut flash, TestKey(1), TestNonce(3))).unwrap(),
            Some(HomeSensor(Some(
                SensorId::new("Ecowitt", "WS90", 0x01136c).unwrap()
            )))
        );
    }

    #[test]
    fn reads_existing_settings_records_without_changing_the_flash_format() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        flash.bytes[0xd010..0xd01c].fill(0);
        {
            let mut store =
                SecureStorage::new(&mut flash, 0x9000..0xd000, TestKey(1), TestNonce(1)).unwrap();
            let mut scratch = [0; SCRATCH_SIZE];
            run(store.set_secret(
                "wifi",
                "credentials",
                b"\x07network\x0dtest-password",
                &mut scratch,
            ))
            .unwrap();
            run(store.set_secret(
                "device",
                "names",
                b"\x05relay\x0dWeather relay",
                &mut scratch,
            ))
            .unwrap();
            run(store.set_secret("api", "key", &[0x42; 32], &mut scratch)).unwrap();
        }
        assert_eq!(
            run(load(&mut flash, TestKey(1), TestNonce(3))).unwrap(),
            Some(Credentials::new("network", "test-password").unwrap())
        );
        assert_eq!(
            run(load_names(&mut flash, TestKey(1), TestNonce(4))).unwrap(),
            Some(DeviceNames::new("relay", "Weather relay").unwrap())
        );
        assert_eq!(
            run(load_key(&mut flash, TestKey(1), TestNonce(5))).unwrap(),
            Some(ApiKey::new([0x42; API_KEY_LEN]))
        );
    }

    #[test]
    fn all_settings_survive_repeated_updates_and_compaction() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        for i in 0..80 {
            let hostname = std::format!("relay-{i}");
            let ssid = std::format!("network-{i}");
            let names = DeviceNames::new(&hostname, "Weather relay").unwrap();
            let credentials = Credentials::new(&ssid, "test-password").unwrap();
            let api_key = ApiKey::new([i; API_KEY_LEN]);
            run(save(
                &mut flash,
                TestKey(1),
                TestNonce(i * 3 + 1),
                &credentials,
            ))
            .unwrap();
            run(save_names(
                &mut flash,
                TestKey(1),
                TestNonce(i * 3 + 2),
                &names,
            ))
            .unwrap();
            run(save_key(
                &mut flash,
                TestKey(1),
                TestNonce(i * 3 + 3),
                &api_key,
            ))
            .unwrap();
            assert_eq!(
                run(load(&mut flash, TestKey(1), TestNonce(250))).unwrap(),
                Some(credentials)
            );
            assert_eq!(
                run(load_names(&mut flash, TestKey(1), TestNonce(251))).unwrap(),
                Some(names)
            );
            assert_eq!(
                run(load_key(&mut flash, TestKey(1), TestNonce(252))).unwrap(),
                Some(api_key)
            );
        }
        assert!(flash.data_erase_count > 4);
    }
}
