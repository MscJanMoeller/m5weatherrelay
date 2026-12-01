const LENGTHS: [usize; 8] = [0, 1, 55, 56, 63, 64, 65, 128];

#[cfg(target_arch = "riscv32")]
// The main firmware includes this helper but requires explicitly configured references.
#[allow(dead_code)]
pub(crate) const TEST_FINGERPRINTS: &str = concat!(
    "659b584d124a33539464f8df74a52ef72efc1e98d869ccc61ee6c61c9a5e1dd7",
    "f4e90a780dd5f96f423a13cdf1834500d25e1d038890bba36c4d34b3ed296ec8",
    "f3fc8542ac904e80320045a60fdc421679650ca28c7eccab2911729cbae2f013",
    "aa7c25f4722ae4c94c3cf08e48990d3e6ba3fd333772b5c2a56d2a3d756e33c2",
    "64007ca0b9dc948a8486640a0ea18d8647a2df410604f63c3514153a50e01f6d",
    "a3efc033e5c298e7cfb8c82bd0004559ac3f5db18609739bde74b098f6a48b30",
    "040c70d089053faab08570669f1781a60f39e12b41bf29f6b7cb597da7a0c5ec",
    "bead2eb3f0db662b43dce5e8e059dedec20b9d4e2022d017939cb15ee1599790",
);

fn reference_fingerprints<'a>(
    custom: Option<&'a str>,
    fallback: Option<&'a str>,
) -> Result<&'a str, &'static str> {
    let expected = custom
        .or(fallback)
        .ok_or("reference fingerprints not configured")?;
    if expected.len() != LENGTHS.len() * 64
        || !expected
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err("invalid reference fingerprints");
    }
    Ok(expected)
}

fn fingerprint_matches(fingerprint: &[u8], expected: &[u8]) -> bool {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    expected.len() == fingerprint.len() * 2
        && fingerprint
            .iter()
            .zip(expected.as_chunks::<2>().0)
            .all(|(&byte, pair)| {
                pair[0] == HEX[usize::from(byte >> 4)] && pair[1] == HEX[usize::from(byte & 0x0f)]
            })
}

#[cfg(target_arch = "riscv32")]
pub(crate) fn run(hmac: esp_hal::peripherals::HMAC<'_>, fallback: Option<&str>) {
    use esp32_efuse_keys::{HmacKey, KeyId};
    use sha2::{Digest, Sha256};
    use zeroize::Zeroizing;

    let expected = match reference_fingerprints(option_env!("EFUSE_HMAC_TEST_HASHES"), fallback) {
        Ok(expected) => expected,
        Err(error) => {
            esp_println::println!("eFuse: HMAC test: FAIL ({})", error);
            return;
        }
    };

    let key_id = match KeyId::try_from(5) {
        Ok(key_id) => key_id,
        Err(error) => {
            esp_println::println!("eFuse: HMAC test: FAIL (invalid slot: {:?})", error);
            return;
        }
    };
    let mut key = match HmacKey::new(hmac, key_id) {
        Ok(key) => key,
        Err(error) => {
            esp_println::println!("eFuse: HMAC test: FAIL (cannot open slot 5: {:?})", error);
            return;
        }
    };

    let message = [b'T'; 128];
    for (length, reference) in LENGTHS
        .into_iter()
        .zip(expected.as_bytes().as_chunks::<64>().0)
    {
        let mut output = Zeroizing::new([0; 32]);
        match key.derive_key(&message[..length], &mut output) {
            Ok(()) => {
                let fingerprint = Sha256::digest(*output);
                let result = if fingerprint_matches(&fingerprint, reference) {
                    "PASS"
                } else {
                    "FAIL"
                };
                esp_println::println!("eFuse: HMAC slot 5 length {}: {}", length, result);
            }
            Err(error) => {
                esp_println::println!("eFuse: HMAC slot 5 length {}: FAIL ({:?})", length, error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_use_custom_values_before_the_example_fallback() {
        let fallback_bytes = [b'0'; LENGTHS.len() * 64];
        let custom_bytes = [b'1'; LENGTHS.len() * 64];
        let fallback = core::str::from_utf8(&fallback_bytes).unwrap();
        let custom = core::str::from_utf8(&custom_bytes).unwrap();

        assert_eq!(reference_fingerprints(None, Some(fallback)), Ok(fallback));
        assert_eq!(
            reference_fingerprints(Some(custom), Some(fallback)),
            Ok(custom)
        );
        assert_eq!(
            reference_fingerprints(None, None),
            Err("reference fingerprints not configured")
        );
        for invalid in ["", "0", "A"] {
            assert_eq!(
                reference_fingerprints(Some(invalid), Some(fallback)),
                Err("invalid reference fingerprints")
            );
        }
        let uppercase_bytes = [b'A'; LENGTHS.len() * 64];
        let uppercase = core::str::from_utf8(&uppercase_bytes).unwrap();
        assert_eq!(
            reference_fingerprints(Some(uppercase), None),
            Err("invalid reference fingerprints")
        );
    }

    #[test]
    fn fingerprint_comparison_rejects_mismatches_and_invalid_lengths() {
        assert!(fingerprint_matches(&[0x01, 0xab, 0xff], b"01abff"));
        assert!(!fingerprint_matches(&[0x01, 0xab, 0xff], b"01abfe"));
        assert!(!fingerprint_matches(&[0x01, 0xab, 0xff], b"01abf"));
        assert!(!fingerprint_matches(&[0x01, 0xab, 0xff], b"01abff00"));
    }
}
