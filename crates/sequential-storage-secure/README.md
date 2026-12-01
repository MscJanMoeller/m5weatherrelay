# sequential-storage-secure (experimental)

This independent `no_std` crate stores explicitly selected secrets as encrypted
logical records in a `sequential-storage` map. It requires no allocator or
ESP-IDF. The main firmware uses it for settings, including Wi-Fi credentials.

**Not production-ready.** The firmware storage integration has not been
validated on hardware. eFuse keys must be provisioned externally with `espefuse`; see its
[documentation](../esp32-efuse-keys/README.md) before use.

## Architecture

The core accepts an `embedded-storage-async` NOR flash, a `KeyProvider`, and a
`NonceSource`. It exposes asynchronous `set_secret`, `get_secret`, and
`remove_secret` operations using a caller-supplied scratch buffer of at least
`SCRATCH_SIZE` bytes. Names are limited to 64 bytes each and values to 512
bytes. A successful read copies authenticated plaintext to the caller's output;
errors leave that output unchanged. The caller must clear its own plaintext.
Internal plaintext and derived key buffers are zeroized on drop.

The map uses a dedicated range, not a transparent flash-encryption adapter.
The map must see actual erased bytes and NOR write/erase behavior; encrypting
individual raw writes would break its markers, alignment and recovery rules.
For blocking `embedded-storage` implementations, use the existing
`embassy_embedded_hal::adapter::BlockingAsync` adapter. The firmware uses this
with `esp-storage`, the ESP32 key provider, and a pinned key ID; see
[`store.rs`](../../src/storage/store.rs), [`secure.rs`](../../src/storage/secure.rs)
and the [security adapter](../../src/platform/security.rs).

The range must be a dedicated, non-overlapping partition of at least two erase
sectors, within flash capacity. Validate the partition table, permissions, and
flash-encryption mode before passing the range; checking its bounds cannot
detect overlap with firmware or other partitions. `esp-storage` NOR traits
access unencrypted flash, even when hardware flash encryption is enabled.
Changing partition layouts can destroy existing data.

Another chip can provide a hardware-backed `KeyProvider` and a cryptographically
secure `NonceSource`, and use an appropriate NOR driver. The core does not
depend on ESP-specific types or crates. The ESP32 provider has no runtime
dependency on this storage crate; the firmware supplies application-side
adapters for key derivation and nonces.

## Record format and limitations

Each record is `version:u8 || plaintext_len:u16_le || nonce:[u8;24] ||
ciphertext || tag:[u8;16]`. AAD is the version and length followed by a fixed
130-byte key encoding: one byte each for namespace and name lengths, then the
namespace and name each padded to 64 bytes. Names and lengths are visible.
Records with unsupported versions or invalid lengths are rejected. The AEAD
authenticates the version, lengths, namespace, name and ciphertext.

Each write requires an independently generated 192-bit hardware-random nonce.
Random nonces do **not** give a mathematical guarantee of uniqueness. For
`q` independent writes under the same key, collision probability is
approximately `q*(q-1)/2^193`; this includes writes across applications using
the same root and derivation domain. Reboots must not repeat RNG state. Do not
use this scheme where even this probabilistic collision risk is unacceptable.

`sequential-storage` provides recovery for interrupted writes and may ignore
items whose storage CRC is corrupt, potentially exposing an older valid value
or reporting a missing value instead of an authentication error. It does not
provide rollback, deletion, or availability protection against an attacker.
Deleting a value is logical; historical ciphertext can remain on flash.
Cancelling an in-progress operation or losing power can leave an update
completed or incomplete. There is no automatic erase on error.

## Validation

From the workspace root:

```text
cargo test -p sequential-storage-secure --target x86_64-pc-windows-msvc
cargo test -p esp32-efuse-keys --target x86_64-pc-windows-msvc
cargo test -p m5weatherrelay --lib --target x86_64-pc-windows-msvc
cargo check -p m5weatherrelay --bin m5weatherrelay --target riscv32imac-unknown-none-elf
```

Tests use in-memory NOR and test-only keys and nonces; they never access eFuses.
The integrated firmware's entropy, flash, reset and power-loss behavior has not
been validated on ESP32-C6 hardware. A separate HMAC diagnostic was previously
tested on a dedicated C6 device.

Reference: [sequential-storage](https://docs.rs/sequential-storage/8.0.2/sequential_storage/).
