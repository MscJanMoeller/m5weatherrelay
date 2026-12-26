# sequential-storage-secure

**Experimental.** A `no_std`, allocation-free store for small secrets on NOR
flash: authenticated encryption (XChaCha20-Poly1305) on top of a
[`sequential-storage`](https://docs.rs/sequential-storage/8.0.2/sequential_storage/)
map. It has no chip-specific dependency.

## Usage

You provide:

- `flash`: an `embedded-storage-async` `NorFlash`. Wrap a blocking driver in
  `embassy_embedded_hal::adapter::BlockingAsync`.
- `KeyProvider`: derives a 32-byte key, ideally from a hardware-protected root
  such as [esp32-efuse-keys](../esp32-efuse-keys/README.md).
- `NonceSource`: a cryptographically secure random generator.

```rust
use core::ops::Range;
use embedded_storage_async::nor_flash::NorFlash;
use sequential_storage_secure::{KeyProvider, NonceSource, SCRATCH_SIZE, SecureStorage};

async fn demo<F: NorFlash>(
    flash: F,
    range: Range<u32>,
    key: impl KeyProvider,
    random: impl NonceSource,
) {
    let mut store = SecureStorage::new(flash, range, key, random).expect("valid range");
    let mut scratch = [0; SCRATCH_SIZE];
    let _ = store
        .set_secret("wifi", "password", b"secret", &mut scratch)
        .await;
    let mut output = [0; 64];
    if let Ok(length) = store
        .get_secret("wifi", "password", &mut output, &mut scratch)
        .await
    {
        let _secret = &output[..length];
    }
}
```

`remove_secret` needs a `MultiwriteNorFlash`. Namespaces and names are up to 64
bytes, values up to 512. `get_secret` leaves the output unchanged on error; the
caller clears the plaintext it received.

## Flash range

Use a dedicated partition of at least two erase sectors. The crate checks bounds
only, not overlap with firmware or other partitions. The map must see real erase
and write behaviour, so this is not a transparent flash-encryption layer;
`esp-storage` accesses raw flash even when hardware flash encryption is enabled.

## Record format

`version:u8 || length:u16_le || nonce:[u8;24] || ciphertext || tag:[u8;16]`

The tag also covers the version, length, namespace and name. Names and lengths
are stored in clear.

## Limitations

- Nonces are 192 random bits: collisions are improbable, not impossible (about
  `q²/2^193` for `q` writes under one key). Random generator state must not
  repeat after a reboot.
- Interrupted writes are recovered by `sequential-storage`. A corrupt item may be
  skipped, exposing an older value or reporting `Missing`.
- No protection against rollback or deletion. Removing is logical; old ciphertext
  can stay on flash.
- Behaviour under real power loss has not been tested on hardware.

## Test

```sh
cargo test -p sequential-storage-secure --target <host-triple>
```

Tests use in-memory flash and test-only keys and nonces.

License: [MIT](../../LICENSE)
