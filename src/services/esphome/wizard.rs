//! The device configuration wizard that Home Assistant shows when the device is added.
//!
//! Home Assistant reads it as JSON with the `version` and the `pages` of ESPHome's wizard format.
//! The pages show the settings and the diagnostics of the relay itself. They name the entities
//! by key and platform; the keys are those of `entities`, which has a test that they match.
//! The entities of the sensors come and go, so the pages do not show them.

/// The wizard as JSON. The session sends it compressed and only if it fits `MAX_WIZARD_LEN`.
pub(super) const WIZARD: &str = concat!(
    r#"{"version":1,"pages":["#,
    r#"{"title":"M5 Weather Relay","description":""#,
    "This device passes on the radio transmissions of Ecowitt weather sensors. Each sensor ",
    "it hears gets an entity per measurement and one for when it was last heard. A value ",
    "that is missing or too old is unavailable. To set up Wi-Fi again, hold the button for ",
    r#"3 seconds."},"#,
    r#"{"title":"Settings","description":""#,
    "The home sensor is the one the display shows first. A new name applies once the ",
    r#"connection restarts.","entities":["#,
    r#"{"key":644066853,"platform":"select","description":"Home sensor"},"#,
    r#"{"key":593733996,"platform":"text","description":"Device name"},"#,
    r#"{"key":610511615,"platform":"text","description":"Hostname"}]},"#,
    r#"{"title":"Status","description":"How the relay is doing.","entities":["#,
    r#"{"key":560178758,"platform":"sensor"},"#,
    r#"{"key":576956377,"platform":"sensor"},"#,
    r#"{"key":526623520,"platform":"text_sensor"},"#,
    r#"{"key":543401139,"platform":"sensor"},"#,
    r#"{"key":761510186,"platform":"sensor"},"#,
    r#"{"key":778287805,"platform":"text_sensor"}]}"#,
    "]}",
);

#[cfg(test)]
mod tests {
    use super::*;
    use esphome_api_embedded::MAX_WIZARD_LEN;

    #[test]
    fn it_fits_what_the_session_offers() {
        assert!(WIZARD.len() <= MAX_WIZARD_LEN, "{} bytes", WIZARD.len());
    }

    #[test]
    fn it_is_plain_text_without_escapes() {
        assert!(
            WIZARD
                .bytes()
                .all(|byte| (0x20..0x7f).contains(&byte) && byte != b'\\')
        );
    }

    #[test]
    fn its_quotes_and_brackets_are_balanced() {
        let mut open = Vec::new();
        let mut in_string = false;
        for byte in WIZARD.bytes() {
            match byte {
                b'"' => in_string = !in_string,
                b'{' | b'[' if !in_string => open.push(byte),
                b'}' if !in_string => assert_eq!(open.pop(), Some(b'{')),
                b']' if !in_string => assert_eq!(open.pop(), Some(b'[')),
                _ => {}
            }
        }
        assert!(!in_string && open.is_empty());
        assert!(WIZARD.starts_with('{') && WIZARD.ends_with('}'));
    }
}
