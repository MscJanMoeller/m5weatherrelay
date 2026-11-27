//! Credential storage and persistent eFuse key selection.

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

use super::{PartitionError, PartitionInfo};

pub const DATA_RANGE: Range<u32> = 0x9000..0xb000;
pub const METADATA_RANGE: Range<u32> = 0xd000..0xf000;
const PIN_RANGE: Range<u32> = 0xd000..0xe000;
const RESET_GUARD_RANGE: Range<u32> = 0xe000..0xf000;
const HEADER_SIZE: usize = 16;
const RESET_MARKER_SIZE: usize = 4;
const RECORD_MARKER_OFFSET: u32 = HEADER_SIZE as u32;
const MAGIC: [u8; 4] = *b"MWK1";
const CHECKSUM: Crc<u32> = Crc::<u32>::new(&CRC_32_ISO_HDLC);
const NAMESPACE: &str = "wifi";
const NAME: &str = "credentials";

#[derive(Debug)]
pub enum MetadataError<E> {
    Flash(E),
    ResetRequired,
    AlreadyPinned,
    VerificationFailed,
}

#[derive(Debug)]
pub enum Error<F, K, R> {
    Configuration(ConfigError),
    Metadata(MetadataError<F>),
    Storage(StoreError<F, K, R>),
    InvalidCredentials,
    UnexpectedRecord,
    MissingRecord,
    Serialization,
    VerificationFailed,
}

#[derive(Serialize, Deserialize)]
struct Wifi<'a> {
    ssid: &'a str,
    password: &'a str,
}

pub fn validate_partitions<I: Iterator<Item = PartitionInfo>>(
    partitions: impl Fn() -> I,
    capacity: u32,
) -> Result<(), PartitionError> {
    for (name, expected) in [
        (b"credentials".as_slice(), DATA_RANGE),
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
    }

    impl Flash {
        fn new() -> Self {
            Self {
                bytes: [0xff; 0x10000],
                fail_erase_at: None,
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
        let data = partition(b"credentials", DATA_RANGE);
        let metadata = partition(b"keymeta", METADATA_RANGE);
        let names = partition(b"names", 0xb000..0xd000);
        assert_eq!(
            validate_partitions(|| [data, names, metadata].into_iter(), 0x10000),
            Ok(())
        );
        assert_eq!(
            validate_partitions(|| [data, names].into_iter(), 0x10000),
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
    fn interrupted_reset_requires_confirmation_again_and_preserves_names() {
        let mut flash = Flash::new();
        run(write_pin(&mut flash, 5)).unwrap();
        flash.bytes[DATA_RANGE.start as usize] = 0;
        flash.bytes[0xb000] = 0x12;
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
        assert_eq!(flash.bytes[0xb000], 0x12);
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

async fn record_started<F: ReadNorFlash>(flash: &mut F) -> Result<bool, MetadataError<F::Error>> {
    let mut marker = [0; RESET_MARKER_SIZE];
    flash
        .read(METADATA_RANGE.start + RECORD_MARKER_OFFSET, &mut marker)
        .await
        .map_err(MetadataError::Flash)?;
    Ok(marker != [0xff; RESET_MARKER_SIZE])
}

pub async fn load<F: NorFlash, K: KeyProvider, R: NonceSource>(
    mut flash: F,
    key: K,
    random: R,
) -> Result<Option<Credentials>, Error<F::Error, K::Error, R::Error>> {
    let recorded = record_started(&mut flash).await.map_err(Error::Metadata)?;
    let mut store =
        SecureStorage::new(flash, DATA_RANGE, key, random).map_err(Error::Configuration)?;
    let mut scratch = [0; SCRATCH_SIZE];
    let mut plaintext = Zeroizing::new([0; MAX_SECRET_LEN]);
    match store
        .get_secret(NAMESPACE, NAME, &mut *plaintext, &mut scratch)
        .await
    {
        Ok(_) if !recorded => Err(Error::UnexpectedRecord),
        Ok(len) => {
            let wifi: Wifi<'_> =
                postcard::from_bytes(&plaintext[..len]).map_err(|_| Error::InvalidCredentials)?;
            Credentials::new(wifi.ssid, wifi.password)
                .map(Some)
                .map_err(|_| Error::InvalidCredentials)
        }
        Err(StoreError::Missing) if recorded => Err(Error::MissingRecord),
        Err(StoreError::Missing) => Ok(None),
        Err(error) => Err(Error::Storage(error)),
    }
}

pub async fn save<F: NorFlash, K: KeyProvider, R: NonceSource>(
    mut flash: F,
    key: K,
    random: R,
    credentials: &Credentials,
) -> Result<(), Error<F::Error, K::Error, R::Error>> {
    let recorded = record_started(&mut flash).await.map_err(Error::Metadata)?;
    if !recorded {
        let offset = METADATA_RANGE.start + RECORD_MARKER_OFFSET;
        flash
            .write(offset, &[0; RESET_MARKER_SIZE])
            .await
            .map_err(|error| Error::Metadata(MetadataError::Flash(error)))?;
        let mut marker = [0xff; RESET_MARKER_SIZE];
        flash
            .read(offset, &mut marker)
            .await
            .map_err(|error| Error::Metadata(MetadataError::Flash(error)))?;
        if marker != [0; RESET_MARKER_SIZE] {
            return Err(Error::Metadata(MetadataError::VerificationFailed));
        }
    }
    let mut store =
        SecureStorage::new(flash, DATA_RANGE, key, random).map_err(Error::Configuration)?;
    let mut scratch = [0; SCRATCH_SIZE];
    let mut plaintext = Zeroizing::new([0; MAX_SECRET_LEN]);
    match store
        .get_secret(NAMESPACE, NAME, &mut *plaintext, &mut scratch)
        .await
    {
        Ok(_) if !recorded => return Err(Error::UnexpectedRecord),
        Ok(len) => {
            let wifi: Wifi<'_> =
                postcard::from_bytes(&plaintext[..len]).map_err(|_| Error::InvalidCredentials)?;
            Credentials::new(wifi.ssid, wifi.password).map_err(|_| Error::InvalidCredentials)?;
        }
        Err(StoreError::Missing) if recorded => return Err(Error::MissingRecord),
        Err(StoreError::Missing) => {}
        Err(error) => return Err(Error::Storage(error)),
    }
    let encoded = postcard::to_slice(
        &Wifi {
            ssid: credentials.ssid(),
            password: credentials.password(),
        },
        &mut *plaintext,
    )
    .map_err(|_| Error::Serialization)?;
    store
        .set_secret(NAMESPACE, NAME, encoded, &mut scratch)
        .await
        .map_err(Error::Storage)?;
    let expected_len = encoded.len();
    let len = store
        .get_secret(NAMESPACE, NAME, &mut *plaintext, &mut scratch)
        .await
        .map_err(Error::Storage)?;
    if len != expected_len {
        return Err(Error::VerificationFailed);
    }
    let wifi: Wifi<'_> =
        postcard::from_bytes(&plaintext[..len]).map_err(|_| Error::VerificationFailed)?;
    if wifi.ssid != credentials.ssid() || wifi.password != credentials.password() {
        return Err(Error::VerificationFailed);
    }
    Ok(())
}
