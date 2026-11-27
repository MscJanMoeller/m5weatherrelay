use super::*;
use core::{future::Future, pin::pin, task::Poll};
use embedded_storage_async::nor_flash::{
    ErrorType, NorFlashError, NorFlashErrorKind, ReadNorFlash,
};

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

struct Flash([u8; 8192]);
impl ErrorType for Flash {
    type Error = FlashError;
}
impl ReadNorFlash for Flash {
    const READ_SIZE: usize = 4;
    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        bytes.copy_from_slice(self.0.get(start..start + bytes.len()).ok_or(FlashError)?);
        Ok(())
    }
    fn capacity(&self) -> usize {
        self.0.len()
    }
}
impl NorFlash for Flash {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = 4096;
    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        let start = offset as usize;
        for (old, new) in self
            .0
            .get_mut(start..start + bytes.len())
            .ok_or(FlashError)?
            .iter_mut()
            .zip(bytes)
        {
            *old &= *new;
        }
        Ok(())
    }
    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.0
            .get_mut(from as usize..to as usize)
            .ok_or(FlashError)?
            .fill(0xff);
        Ok(())
    }
}
impl MultiwriteNorFlash for Flash {}

struct TestKey(bool);
impl KeyProvider for TestKey {
    type Error = &'static str;
    fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error> {
        if !self.0 {
            return Err("unavailable");
        }
        output.fill(0x71);
        Ok(())
    }
}
struct TestNonce(u8);
impl NonceSource for TestNonce {
    type Error = &'static str;
    fn fill_nonce(&mut self, nonce: &mut [u8; NONCE_LEN]) -> Result<(), Self::Error> {
        if self.0 == u8::MAX {
            return Err("entropy unavailable");
        }
        self.0 += 1;
        nonce.fill(self.0);
        Ok(())
    }
}

fn store() -> SecureStorage<Flash, TestKey, TestNonce> {
    SecureStorage::new(Flash([0xff; 8192]), 0..8192, TestKey(true), TestNonce(0)).unwrap()
}

#[test]
fn logical_store_roundtrips_and_removes_without_plaintext_on_flash() {
    let mut store = store();
    let mut scratch = [0; SCRATCH_SIZE];
    let mut output = [0; MAX_SECRET_LEN];
    let value = b"example wifi password";
    run(store.set_secret("wifi", "password", value, &mut scratch)).unwrap();
    assert!(!store.map.flash().0.windows(value.len()).any(|x| x == value));
    assert_eq!(
        run(store.get_secret("wifi", "password", &mut output, &mut scratch)).unwrap(),
        value.len()
    );
    assert_eq!(&output[..value.len()], value);
    assert!(matches!(
        run(store.get_secret("other", "password", &mut output, &mut scratch)),
        Err(Error::Missing)
    ));
    run(store.set_secret("wifi", "password", b"new", &mut scratch)).unwrap();
    assert_eq!(
        run(store.get_secret("wifi", "password", &mut output, &mut scratch)).unwrap(),
        3
    );
    assert_eq!(&output[..3], b"new");
    let (flash, _) = store.map.destroy();
    let mut store = SecureStorage::new(flash, 0..8192, TestKey(true), TestNonce(2)).unwrap();
    assert_eq!(
        run(store.get_secret("wifi", "password", &mut output, &mut scratch)).unwrap(),
        3
    );
    assert_eq!(&output[..3], b"new");
    run(store.remove_secret("wifi", "password", &mut scratch)).unwrap();
    assert!(matches!(
        run(store.get_secret("wifi", "password", &mut output, &mut scratch)),
        Err(Error::Missing)
    ));
    assert!(matches!(
        run(store.remove_secret("wifi", "password", &mut scratch)),
        Err(Error::Missing)
    ));
}

#[test]
fn empty_maximum_and_error_paths() {
    let mut store = store();
    let mut scratch = [0; SCRATCH_SIZE];
    let mut output = [0; MAX_SECRET_LEN];
    run(store.set_secret("", "", &[], &mut scratch)).unwrap();
    assert_eq!(
        run(store.get_secret("", "", &mut output, &mut scratch)).unwrap(),
        0
    );
    let value = [0x42; MAX_SECRET_LEN];
    run(store.set_secret("n", "k", &value, &mut scratch)).unwrap();
    assert_eq!(
        run(store.get_secret("n", "k", &mut output, &mut scratch)).unwrap(),
        MAX_SECRET_LEN
    );
    assert_eq!(output, value);
    let mut too_small = [0x99; 1];
    assert!(matches!(
        run(store.get_secret("n", "k", &mut too_small, &mut scratch)),
        Err(Error::BufferTooSmall)
    ));
    assert_eq!(too_small, [0x99]);
    assert!(matches!(
        run(store.set_secret("n", "k", &[0; MAX_SECRET_LEN + 1], &mut scratch)),
        Err(Error::ValueTooLarge)
    ));
    assert!(matches!(
        run(store.set_secret("n", "k", b"x", &mut [0; 8])),
        Err(Error::BufferTooSmall)
    ));
    store.random.0 = u8::MAX;
    assert!(matches!(
        run(store.set_secret("n", "k", b"x", &mut scratch)),
        Err(Error::Random("entropy unavailable"))
    ));
    store.random.0 = 0;
    store.key.0 = false;
    assert!(matches!(
        run(store.get_secret("n", "k", &mut output, &mut scratch)),
        Err(Error::Key("unavailable"))
    ));
    assert!(matches!(
        run(store.set_secret("n", "k", b"x", &mut scratch)),
        Err(Error::Key("unavailable"))
    ));
}

#[test]
fn rejects_invalid_flash_ranges() {
    assert!(matches!(
        SecureStorage::new(
            Flash([0xff; 8192]),
            Range {
                start: 4096,
                end: 0
            },
            TestKey(true),
            TestNonce(0)
        ),
        Err(ConfigError::OutOfBounds)
    ));
    assert!(matches!(
        SecureStorage::new(Flash([0xff; 8192]), 0..12288, TestKey(true), TestNonce(0)),
        Err(ConfigError::OutOfBounds)
    ));
}

#[test]
fn record_authentication_and_malformed_inputs() {
    let id = record_key("wifi", "password").unwrap();
    let key = [1; 32];
    let mut record = [0; MAX_RECORD_LEN];
    let len = encode(&id, &key, &[2; NONCE_LEN], b"secret", &mut record).unwrap();
    assert_eq!(len, 3 + 24 + 6 + 16);
    assert_eq!(&record[..3], &[1, 6, 0]);
    assert_eq!(&record[3..27], &[2; 24]);
    let mut output = [0xa5; 32];
    assert_eq!(decode(&id, &key, &record[..len], &mut output), Ok(6));
    assert_eq!(&output[..6], b"secret");

    for changed in [HEADER_LEN, HEADER_LEN + NONCE_LEN, len - 1] {
        let mut tampered = record;
        tampered[changed] ^= 1;
        output.fill(0xa5);
        assert_eq!(
            decode(&id, &key, &tampered[..len], &mut output),
            Err(RecordError::Authentication)
        );
        assert_eq!(output, [0xa5; 32]);
    }
    for wrong_id in [
        record_key("other", "password").unwrap(),
        record_key("wifi", "other").unwrap(),
    ] {
        assert_eq!(
            decode(&wrong_id, &key, &record[..len], &mut output),
            Err(RecordError::Authentication)
        );
    }
    assert_eq!(
        decode(&id, &[3; 32], &record[..len], &mut output),
        Err(RecordError::Authentication)
    );
    for n in 0..len {
        assert_eq!(
            decode(&id, &key, &record[..n], &mut output),
            Err(RecordError::Invalid)
        );
    }
    let mut malformed = record;
    malformed[0] = 2;
    assert_eq!(
        decode(&id, &key, &malformed[..len], &mut output),
        Err(RecordError::Invalid)
    );
    malformed = record;
    malformed[1..3].copy_from_slice(&u16::MAX.to_le_bytes());
    assert_eq!(
        decode(&id, &key, &malformed[..len], &mut output),
        Err(RecordError::Invalid)
    );
    malformed = record;
    malformed[1..3].copy_from_slice(&5u16.to_le_bytes());
    assert_eq!(
        decode(&id, &key, &malformed[..len - 1], &mut output),
        Err(RecordError::Authentication)
    );
    assert_ne!(
        record_key("ab", "c").unwrap(),
        record_key("a", "bc").unwrap()
    );
    assert!(record_key(&"x".repeat(MAX_NAME_LEN + 1), "key").is_none());
}
