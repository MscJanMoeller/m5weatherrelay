# esp32-efuse-keys

This `no_std` crate inspects eFuse key blocks and derives keys with hardware
HMAC-SHA256. It does not program eFuses or provide a software-key fallback.
The crate currently supports ESP32-C6 through `esp-hal`; enable the `esp32c6`
feature. Its source is organized by responsibility: `key_blocks` defines
key-block types and selection, `efuse` inspects registers and key blocks, and
`hmac` derives keys. This organization does not imply support for other chips.

## Using the crate

```rust
use esp32_efuse_keys::{Error, HmacKey, KeyId};

/// `HMAC` is the `esp-hal` peripheral.
fn derive(hmac: esp_hal::peripherals::HMAC<'_>) -> Result<[u8; 32], Error> {
    let mut key = HmacKey::new(hmac, KeyId::try_from(5)?)?;
    let mut output = [0; 32];
    key.derive_key(b"my-app/storage/v1", &mut output)?;
    Ok(output)
}
```

- `key_ids()` enumerates the supported HMAC key IDs, and `inspect()` returns
  `KeyBlockInfo` with the key ID and `KeyBlockAvailability`, accessible through
  `availability()`. Availability assesses HMAC use or future provisioning.
- `recommend_key_block()` suggests a compatible key or a provisioning candidate
  for commissioning. It does not establish key provenance or authorize a burn.
- `HmacKey::new()` opens an explicitly selected compatible key block. Pass a
  reborrowed HMAC peripheral token to retain the original token on error.
- `HmacKey::derive_key()` derives a 32-byte key from an application-specific
  context. The output is unchanged on error; callers must protect and clear
  derived key material when no longer needed.

Use a distinct, stable context for each application purpose and pin the key ID
used by the application. Changing either changes the derived key and can make
existing data unreadable. `KeyId::try_from()` validates an HMAC key ID and
`as_u8()` converts it back for persistence. The ID is not an absolute eFuse
block number; interpret it together with the chip and provisioning record.
For example, ESP32-C6 key ID 0 selects `BLOCK_KEY0` (`BLOCK4`), and key ID 5
selects `BLOCK_KEY5` (`BLOCK9`).
Do not automatically select a replacement key if the pinned key block is
unavailable.

The availability, recommendation and error enums are non-exhaustive. Treat unknown
variants as unavailable, and do not inspect or use keys while eFuses are being
programmed.

On ESP32-C6, a `Compatible` key block has the HMAC-upstream purpose, read
protection, write-protected key and purpose fields, and no relevant reported
encoding errors. A `ProvisioningCandidate` appears empty and unlocked, but
does **not** prove the RS-coded block was never programmed. An uncertain block
prevents recommending a new candidate when no compatible key is found.
Selection prefers the highest-numbered compatible key ID, otherwise the
highest-numbered candidate.

**Security and reliability:** A protected root does not prevent unauthorized
firmware from invoking HMAC. Secure boot, debug and download restrictions, key
provenance, and the application threat model must be considered separately.
The HMAC implementation uses blocking waits without an enforced timeout, so a
stalled peripheral can hang the caller. An application-owned hardware watchdog
can reset the device, but this crate does not configure or feed one. Assess
these risks and hardware coverage before production use.

## Provision a key with `espefuse`

Provisioning is performed externally with Espressif's
[`espefuse`](https://docs.espressif.com/projects/esptool/en/latest/esp32c6/espefuse/index.html),
not by this crate or the diagnostic firmware. The commands below target
ESP32-C6 and `espefuse` 5.7.0. Key ID 5 selects `BLOCK_KEY5`, also called `BLOCK9`;
it is preferred for a new HMAC key because the C6 flash-encryption erratum
limits flash encryption to key blocks 0-4.

**Burns are irreversible.** Confirm the intended device, port and block;
ensure stable power; and establish independently that the block has never
been programmed. An all-zero read is not sufficient proof. Stop on errors or
ambiguous states and investigate; do not force or automatically retry a burn.
These commands are not a complete, validated commissioning process.

For production, use a unique, cryptographically random 32-byte binary key per
device. Keep such key files outside version control and protect them, including
backups and temporary copies. The following Windows PowerShell examples assume
Python 3 and `espefuse` are installed. Set the paths and port for your
environment:

```powershell
$EspEfuse = 'C:\path\to\espefuse.exe'
$Port = 'COM4'
$KeyFile = 'C:\path\to\private\device-key.bin'
```

If a key has not yet been generated, create one in an existing private
directory with restricted access. This uses the operating system's
cryptographic random source and refuses to overwrite an existing file:

```powershell
$env:EFUSE_KEY_FILE = $KeyFile
@'
import os
with open(os.environ["EFUSE_KEY_FILE"], "xb") as key_file:
    key_file.write(os.urandom(32))
'@ | python -
if ($LASTEXITCODE -ne 0) { throw 'Key generation failed; inspect before proceeding' }
```

### Inspect before burning

Close any serial monitor using the port. These commands connect to and may
reset the device:

```powershell
& $EspEfuse --chip esp32c6 --port $Port check-error
& $EspEfuse --chip esp32c6 --port $Port summary BLOCK_KEY5 KEY_PURPOSE_5 RD_DIS
```

Require no encoding errors, a readable and writable zero-valued key block,
`KEY_PURPOSE_5` set to writable `USER`, and writable `RD_DIS`. Confirm the
block's history separately. Summary output can contain readable key material
and device identifiers; redact it before sharing.

### Burn and verify

Only after the checks and explicit authorization, run:

```powershell
& $EspEfuse --chip esp32c6 --port $Port BURN
```

Review the tool's confirmation prompt before typing `BURN`. In version 5.7.0,
this command requests read and write protection of an `HMAC_UP` key and write
protection of its purpose by default. Do not use `--no-read-protect`,
`--no-write-protect`, `--force-write-always`, `--debug`,
`--show-sensitive-info`, or `--show-token`.

After a successful burn, independently inspect the result:

```powershell
& $EspEfuse --chip esp32c6 --port $Port check-error
& $EspEfuse --chip esp32c6 --port $Port summary BLOCK_KEY5 KEY_PURPOSE_5
```

Expect no errors, `HMAC_UP` with a write-protected purpose (`R/-`), and a
read- and write-protected key block (`-/-`). If the command fails or the
result differs, stop and investigate rather than forcing or retrying a burn.

## Test on hardware

The standalone [`hmac-diagnostic`](examples/hmac-diagnostic.rs) firmware
tests ESP32-C6 key ID 5 ("slot 5") against embedded fingerprints for HMAC
messages of 0, 1, 55, 56, 63, 64, 65 and 128 bytes. It logs PASS or FAIL,
not the key, HMAC outputs or fingerprints. An unprovisioned candidate should
pass the open-rejection check and skip HMAC.

Use a dedicated test device; never use a test key to protect production data
or real Wi-Fi credentials. The default fingerprints match
[`c6-slot5-test.key`](examples/c6-slot5-test.key).

Install [rustup](https://rustup.rs) and `espflash`. The workspace's
[rust-toolchain.toml](../../rust-toolchain.toml) provides the Rust version and the
C6 target.

From the workspace root, build for a device provisioned with the test key:

```powershell
if (Test-Path Env:\EFUSE_HMAC_TEST_HASHES) { Remove-Item Env:\EFUSE_HMAC_TEST_HASHES }
cargo build -p esp32-efuse-keys --release --features esp32c6 --example hmac-diagnostic --target-dir target\efuse-hmac-test
if ($LASTEXITCODE -ne 0) { throw 'Diagnostic build failed' }
```

The workspace Cargo configuration supplies the target and linker flags. The
separate target directory prevents ordinary builds from replacing the image.
Confirm the port and approve the flash:

```powershell
$Port = 'COM4'
espflash flash --chip esp32c6 --port $Port --monitor target\efuse-hmac-test\riscv32imac-unknown-none-elf\release\examples\hmac-diagnostic
```

Flashing replaces the existing firmware and may overwrite flash data. If
startup output is missed, reset the device while monitoring. A matching,
compatible key should produce eight PASS lines; investigate any FAIL or
unexpected key-block availability.

### Provision a test device

To use the test key on a dedicated test device, set `$EspEfuse` and
`$Port` as above and select the binary key from the workspace root:

```powershell
$KeyFile = $null
$KeyFile = (Resolve-Path -LiteralPath 'crates\esp32-efuse-keys\examples\c6-slot5-test.key' -ErrorAction Stop).Path
```

Follow the [inspection, burn and verification steps](#provision-a-key-with-espefuse)
using `$KeyFile`. Burns are irreversible: confirm the device, port and unused
block, and never overwrite a programmed block. The diagnostic never burns
eFuses.

For a different key, `EFUSE_HMAC_TEST_HASHES` overrides the default reference at
build time. It contains eight concatenated lowercase hex SHA-256 fingerprints
of HMAC-SHA256 results for repeated `T` messages in the length order above. An
invalid override fails rather than falling back.

### Watchdog recovery example

The optional [`hmac-watchdog`](examples/hmac-watchdog.rs) firmware illustrates
an application-owned TIMG0 watchdog around the same HMAC comparisons. It uses
a five-second timeout for the complete diagnostic, not a per-operation error
return. If TIMG0 caused the previous reset, it reports failure and does not
retry. For the test key, build it from the workspace root:

```powershell
cargo build -p esp32-efuse-keys --release --features esp32c6 --example hmac-watchdog --target-dir target\efuse-hmac-test
if ($LASTEXITCODE -ne 0) { throw 'Watchdog diagnostic build failed' }
```

Confirm the port and approve the flash; the flash-data warning above applies:

```powershell
$Port = 'COM4'
espflash flash --chip esp32c6 --port $Port --monitor target\efuse-hmac-test\riscv32imac-unknown-none-elf\release\examples\hmac-watchdog
```

On an ESP32-C6 revision v0.2, all eight HMAC checks passed with the watchdog
enabled. This tests normal operation, not recovery: a hardware stall was not
injected.

Before relying on watchdog recovery, test reset behavior and reset-reason
reporting on the actual device and bootloader. A product must coordinate its
watchdog, choose a timeout based on measured worst-case workload, prevent
feeding during a stall, and avoid reset loops and unsafe retries. The crate
does not return a timeout error if the HAL hangs.

## Provisioning research

The [ESP32-C6 technical reference manual](https://www.espressif.com/sites/default/files/documentation/esp32-c6_technical_reference_manual_en.pdf)
(version 1.2, sections 6.3.1-6.3.4) documents the programming sequence,
timing, protection bits and error indicators. Key blocks use RS coding:
changing an already programmed block can damage its encoding. The manual also
describes retrying after errors. ESP-IDF's
[C6 implementation](https://github.com/espressif/esp-idf/blob/ad20ded62a2d67a26e501fdc1905f43ba7ad6c81/components/efuse/esp32c6/esp_efuse_utility.c)
retries the same staged data and parity up to three programming attempts
within one operation; this is not evidence that a new attempt after a reset
or an unknown partial burn is safe.

ESP-IDF programs the key block before the protection fields. A power loss
between these operations can leave key material readable; generating a key in
software also temporarily places it in RAM. A commissioning process must
account for these exposures and quarantine uncertain devices. An apparently
empty RS-coded block is not proof that it was never programmed.

References: [ESP32-C6 eFuses](https://docs.espressif.com/projects/esp-idf/en/stable/esp32c6/api-reference/system/efuse.html)
and [HMAC](https://docs.espressif.com/projects/esp-idf/en/stable/esp32c6/api-reference/peripherals/hmac.html).

## Test

```sh
cargo test -p esp32-efuse-keys --target <host-triple>
```

License: [MIT](../../LICENSE)
