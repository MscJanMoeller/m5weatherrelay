use core::time::Duration;

use rf_sensor::model::MeasurementKind;
use rf_sensor::{
    DecodeError, Decoded, Decoder, DispatchError, FskSettings, InvalidPacket, InvalidReason,
    ProfileSelectionError, RegistrationError, Registry, RfProfileDefinition, SensorModelDefinition,
    SensorModelKey,
};

#[derive(Debug, PartialEq, Eq)]
enum SensorData {
    VendorA(u8),
    VendorB(u8),
    Other(u8),
}

impl From<u8> for SensorData {
    fn from(value: u8) -> Self {
        Self::Other(value)
    }
}

const INVALID_A: InvalidReason = InvalidReason::Other {
    description: "vendor A",
};
const INVALID_B: InvalidReason = InvalidReason::Other {
    description: "vendor B",
};
const INVALID_OTHER: InvalidReason = InvalidReason::Other {
    description: "other",
};

const fn fsk() -> FskSettings<'static> {
    FskSettings {
        frequency_hz: 868_350_000,
        bit_rate: 17_200,
        frequency_deviation_hz: 35_000,
        rx_bandwidth_hz: 117_300,
        preamble_bits: 48,
        sync_word: &[0x2d, 0xd4],
        packet_length: 2,
        crc: None,
        whitening: None,
    }
}

static PROFILES: [RfProfileDefinition; 2] = [
    RfProfileDefinition {
        id: "shared",
        fsk: fsk(),
    },
    RfProfileDefinition {
        id: "other",
        fsk: FskSettings {
            sync_word: &[0xab, 0xcd],
            ..fsk()
        },
    },
];

struct VendorA;

impl Decoder for VendorA {
    type SensorData = SensorData;
    const VENDOR: &'static str = "Vendor A";
    const MODEL_ID: &'static str = "shared-model";
    const PROFILES: &'static [&'static str] = &["shared"];
    const CAPABILITIES: &'static [MeasurementKind] = &[];
    const STALE_AFTER: Option<Duration> = None;

    fn decode(bytes: &[u8]) -> Result<SensorData, DecodeError> {
        match bytes {
            [0xa0 | 0xdd, value] => Ok(SensorData::VendorA(*value)),
            [0xee | 0xef, _] => Err(DecodeError::Invalid(INVALID_A)),
            _ => Err(DecodeError::Unsupported),
        }
    }
}

struct VendorB;

impl Decoder for VendorB {
    type SensorData = SensorData;
    const VENDOR: &'static str = "Vendor B";
    const MODEL_ID: &'static str = "shared-model";
    const PROFILES: &'static [&'static str] = &["shared"];
    const CAPABILITIES: &'static [MeasurementKind] = &[];
    const STALE_AFTER: Option<Duration> = None;

    fn decode(bytes: &[u8]) -> Result<SensorData, DecodeError> {
        match bytes {
            [0xb0 | 0xdd | 0xef, value] => Ok(SensorData::VendorB(*value)),
            [0xee, _] => Err(DecodeError::Invalid(INVALID_B)),
            _ => Err(DecodeError::Unsupported),
        }
    }
}

fn decode_other(bytes: &[u8]) -> Result<SensorData, DecodeError> {
    match bytes {
        [0xc0 | 0xdd, value] => Ok(SensorData::Other(*value)),
        _ => Err(DecodeError::Unsupported),
    }
}

fn decode_invalid(bytes: &[u8]) -> Result<SensorData, DecodeError> {
    match bytes {
        [0xdd, _] => Err(DecodeError::Invalid(INVALID_OTHER)),
        _ => Err(DecodeError::Unsupported),
    }
}

static MODELS: [SensorModelDefinition<SensorData>; 5] = [
    SensorModelDefinition::of::<VendorA>(),
    SensorModelDefinition::of::<VendorB>(),
    SensorModelDefinition {
        vendor: "Vendor C",
        model_id: "other-model",
        profiles: &["other"],
        capabilities: &[],
        stale_after: None,
        decode: decode_other,
    },
    SensorModelDefinition {
        vendor: "Vendor D",
        model_id: "overlap",
        profiles: &["shared"],
        capabilities: &[],
        stale_after: None,
        decode: decode_other,
    },
    SensorModelDefinition {
        vendor: "Vendor E",
        model_id: "invalid",
        profiles: &["shared"],
        capabilities: &[],
        stale_after: None,
        decode: decode_invalid,
    },
];
type TestRegistry = Registry<SensorData>;

static PROFILE_LISTS: [&[RfProfileDefinition]; 1] = [&PROFILES];

fn registry() -> TestRegistry {
    TestRegistry::new(&PROFILE_LISTS, &MODELS).unwrap()
}

fn model(vendor: &'static str, model_id: &'static str) -> SensorModelKey {
    SensorModelKey { vendor, model_id }
}

#[test]
fn selected_profile_dispatches_all_compatible_vendors_and_devices() {
    let registry = registry();
    let active = registry.select_profile("shared").unwrap();
    assert_eq!(registry.profiles().count(), 2);
    assert_eq!(registry.models().count(), 5);
    assert_eq!(active.models().count(), 4);
    assert_eq!(active.id(), "shared");
    for (packet, expected) in [
        (
            [0xa0, 1],
            Decoded {
                model: model("Vendor A", "shared-model"),
                capabilities: &[],
                stale_after: None,
                data: SensorData::VendorA(1),
            },
        ),
        (
            [0xa0, 2],
            Decoded {
                model: model("Vendor A", "shared-model"),
                capabilities: &[],
                stale_after: None,
                data: SensorData::VendorA(2),
            },
        ),
        (
            [0xb0, 3],
            Decoded {
                model: model("Vendor B", "shared-model"),
                capabilities: &[],
                stale_after: None,
                data: SensorData::VendorB(3),
            },
        ),
    ] {
        assert_eq!(
            active.decode(&packet, |_| panic!("unexpected diagnostic")),
            Ok(expected)
        );
    }
}

#[test]
fn does_not_dispatch_models_for_another_profile_even_at_the_same_frequency() {
    let registry = registry();
    let shared = registry.select_profile("shared").unwrap();
    let other = registry.select_profile("other").unwrap();
    assert_eq!(shared.fsk().frequency_hz, other.fsk().frequency_hz);
    assert_ne!(shared.fsk().sync_word, other.fsk().sync_word);
    assert_eq!(other.models().count(), 1);
    assert_eq!(
        shared.decode(&[0xc0, 5], |_| panic!("unexpected diagnostic")),
        Ok(Decoded {
            model: model("Vendor D", "overlap"),
            capabilities: &[],
            stale_after: None,
            data: SensorData::Other(5),
        })
    );
    assert_eq!(
        other.decode(&[0xa0, 5], |_| panic!("unexpected diagnostic")),
        Err(DispatchError::Unsupported)
    );
    assert_eq!(
        other.decode(&[0xc0, 5], |_| panic!("unexpected diagnostic")),
        Ok(Decoded {
            model: model("Vendor C", "other-model"),
            capabilities: &[],
            stale_after: None,
            data: SensorData::Other(5)
        })
    );
}

#[test]
fn distinguishes_unsupported_framing_and_all_invalid_candidates() {
    let registry = registry();
    let active = registry.select_profile("shared").unwrap();
    assert_eq!(
        active.decode(&[0xa0], |_| panic!("unexpected diagnostic")),
        Err(DispatchError::UnexpectedLength {
            expected: 2,
            actual: 1
        })
    );
    assert_eq!(
        active.decode(&[0x01, 0], |_| panic!("unexpected diagnostic")),
        Err(DispatchError::Unsupported)
    );
    let mut invalid = Vec::new();
    assert_eq!(
        active.decode(&[0xee, 0], |item| invalid.push(item)),
        Err(DispatchError::Invalid { count: 2 })
    );
    assert_eq!(
        invalid,
        [
            InvalidPacket {
                model: model("Vendor A", "shared-model"),
                error: DecodeError::Invalid(INVALID_A)
            },
            InvalidPacket {
                model: model("Vendor B", "shared-model"),
                error: DecodeError::Invalid(INVALID_B)
            },
        ]
    );
}

#[test]
fn reports_invalid_candidates_even_when_another_model_succeeds() {
    let registry = registry();
    let active = registry.select_profile("shared").unwrap();
    let mut invalid = Vec::new();
    assert_eq!(
        active.decode(&[0xef, 9], |item| invalid.push(item)),
        Ok(Decoded {
            model: model("Vendor B", "shared-model"),
            capabilities: &[],
            stale_after: None,
            data: SensorData::VendorB(9)
        })
    );
    assert_eq!(
        invalid,
        [InvalidPacket {
            model: model("Vendor A", "shared-model"),
            error: DecodeError::Invalid(INVALID_A),
        }]
    );
}

#[test]
fn registry_entry_converts_decoder_data_and_reports_model_capabilities() {
    struct Converted;

    impl Decoder for Converted {
        type SensorData = u8;
        const VENDOR: &'static str = "Vendor G";
        const MODEL_ID: &'static str = "converted";
        const PROFILES: &'static [&'static str] = &["converted"];
        const CAPABILITIES: &'static [MeasurementKind] = &[MeasurementKind::Temperature];
        const STALE_AFTER: Option<Duration> = Some(Duration::from_secs(30));

        fn decode(bytes: &[u8]) -> Result<u8, DecodeError> {
            match bytes {
                [0xc0, value] => Ok(*value),
                _ => Err(DecodeError::Unsupported),
            }
        }
    }

    static CONVERTED_PROFILES: [RfProfileDefinition; 1] = [RfProfileDefinition {
        id: "converted",
        fsk: fsk(),
    }];
    static CONVERTED_LISTS: [&[RfProfileDefinition]; 1] = [&CONVERTED_PROFILES];
    static CONVERTED_MODELS: [SensorModelDefinition<SensorData>; 1] =
        [SensorModelDefinition::of::<Converted>()];

    let registry = Registry::<SensorData>::new(&CONVERTED_LISTS, &CONVERTED_MODELS).unwrap();
    let profile = registry.select_profile("converted").unwrap();
    assert_eq!(
        profile.decode(&[0xc0, 7], |_| panic!("unexpected diagnostic")),
        Ok(Decoded {
            model: model("Vendor G", "converted"),
            capabilities: &[MeasurementKind::Temperature],
            stale_after: Some(Duration::from_secs(30)),
            data: SensorData::Other(7),
        })
    );
}

#[test]
fn reports_decoder_length_error_with_model_identity() {
    fn wrong_length(_bytes: &[u8]) -> Result<SensorData, DecodeError> {
        Err(DecodeError::UnexpectedLength {
            expected: 3,
            actual: 2,
        })
    }
    static LENGTH_CHECK: [SensorModelDefinition<SensorData>; 1] = [SensorModelDefinition {
        vendor: "Vendor A",
        model_id: "length-check",
        profiles: &["shared"],
        capabilities: &[],
        stale_after: None,
        decode: wrong_length,
    }];
    let registry = TestRegistry::new(&PROFILE_LISTS, &LENGTH_CHECK).unwrap();
    let mut invalid = Vec::new();
    assert_eq!(
        registry
            .select_profile("shared")
            .unwrap()
            .decode(&[0xa0, 0], |item| invalid.push(item)),
        Err(DispatchError::Invalid { count: 1 })
    );
    assert_eq!(
        invalid,
        [InvalidPacket {
            model: model("Vendor A", "length-check"),
            error: DecodeError::UnexpectedLength {
                expected: 3,
                actual: 2,
            },
        }]
    );
}

#[test]
fn reports_ambiguous_matches_without_returning_data_and_still_reports_errors() {
    let registry = registry();
    let active = registry.select_profile("shared").unwrap();
    let mut invalid = Vec::new();
    assert_eq!(
        active.decode(&[0xdd, 9], |item| invalid.push(item)),
        Err(DispatchError::Ambiguous {
            first: model("Vendor A", "shared-model"),
            second: model("Vendor B", "shared-model"),
            count: 3,
        })
    );
    assert_eq!(
        invalid,
        [InvalidPacket {
            model: model("Vendor E", "invalid"),
            error: DecodeError::Invalid(INVALID_OTHER),
        }]
    );
}

#[test]
fn reports_unknown_or_case_mismatched_profile() {
    let registry = registry();
    assert!(matches!(
        registry.select_profile("missing"),
        Err(ProfileSelectionError::ProfileNotFound)
    ));
    assert!(matches!(
        registry.select_profile("Shared"),
        Err(ProfileSelectionError::ProfileNotFound)
    ));
}

#[test]
fn rejects_duplicate_profile_ids_and_duplicate_vendor_model_keys() {
    static DUPLICATE_PROFILES: [RfProfileDefinition; 2] = [
        RfProfileDefinition {
            id: "same",
            fsk: fsk(),
        },
        RfProfileDefinition {
            id: "same",
            fsk: fsk(),
        },
    ];
    static DUPLICATE_MODELS: [SensorModelDefinition<SensorData>; 2] = [
        SensorModelDefinition {
            vendor: "Vendor A",
            model_id: "same",
            profiles: &["shared"],
            capabilities: &[],
            stale_after: None,
            decode: VendorA::decode,
        },
        SensorModelDefinition {
            vendor: "Vendor A",
            model_id: "same",
            profiles: &["other"],
            capabilities: &[],
            stale_after: None,
            decode: VendorB::decode,
        },
    ];
    static DUPLICATE_LISTS: [&[RfProfileDefinition]; 1] = [&DUPLICATE_PROFILES];
    static LISTS_WITH_SAME_PROFILES: [&[RfProfileDefinition]; 2] = [&PROFILES, &PROFILES];
    assert!(matches!(
        TestRegistry::new(&DUPLICATE_LISTS, &[]),
        Err(RegistrationError::DuplicateProfile { id: "same" })
    ));
    assert!(matches!(
        TestRegistry::new(&LISTS_WITH_SAME_PROFILES, &[]),
        Err(RegistrationError::DuplicateProfile { id: "shared" })
    ));
    assert!(matches!(
        TestRegistry::new(&PROFILE_LISTS, &DUPLICATE_MODELS),
        Err(RegistrationError::DuplicateModel {
            vendor: "Vendor A",
            model_id: "same"
        })
    ));
}

#[test]
fn rejects_unknown_or_repeated_model_profile_references() {
    static UNKNOWN: [SensorModelDefinition<SensorData>; 1] = [SensorModelDefinition {
        vendor: "Vendor A",
        model_id: "model",
        profiles: &["missing"],
        capabilities: &[],
        stale_after: None,
        decode: VendorA::decode,
    }];
    static REPEATED: [SensorModelDefinition<SensorData>; 1] = [SensorModelDefinition {
        vendor: "Vendor A",
        model_id: "model",
        profiles: &["shared", "shared"],
        capabilities: &[],
        stale_after: None,
        decode: VendorA::decode,
    }];
    assert!(matches!(
        TestRegistry::new(&PROFILE_LISTS, &UNKNOWN),
        Err(RegistrationError::UnknownProfileReference {
            model: SensorModelKey {
                vendor: "Vendor A",
                model_id: "model"
            },
            profile_id: "missing"
        })
    ));
    assert!(matches!(
        TestRegistry::new(&PROFILE_LISTS, &REPEATED),
        Err(RegistrationError::DuplicateProfileReference {
            model: SensorModelKey {
                vendor: "Vendor A",
                model_id: "model"
            },
            profile_id: "shared"
        })
    ));
}

#[test]
fn rejects_duplicate_measurement_capabilities() {
    const TEMPERATURE: MeasurementKind = MeasurementKind::Temperature;
    static DUPLICATE: [SensorModelDefinition<SensorData>; 1] = [SensorModelDefinition {
        vendor: "Vendor A",
        model_id: "duplicate-capability",
        profiles: &["shared"],
        capabilities: &[TEMPERATURE, TEMPERATURE],
        stale_after: None,
        decode: VendorA::decode,
    }];
    assert_eq!(
        TestRegistry::new(&PROFILE_LISTS, &DUPLICATE).err(),
        Some(RegistrationError::DuplicateMeasurementCapability {
            model: model("Vendor A", "duplicate-capability"),
            measurement: TEMPERATURE,
        })
    );
}

#[test]
fn dispatches_a_model_for_each_profile_it_lists() {
    static LISTED: [SensorModelDefinition<SensorData>; 2] = [
        SensorModelDefinition {
            vendor: "Vendor C",
            model_id: "other-model",
            profiles: &["other"],
            capabilities: &[],
            stale_after: None,
            decode: decode_other,
        },
        SensorModelDefinition {
            vendor: "Vendor F",
            model_id: "both",
            profiles: &["shared", "other"],
            capabilities: &[],
            stale_after: None,
            decode: VendorB::decode,
        },
    ];
    let registry = TestRegistry::new(&PROFILE_LISTS, &LISTED).unwrap();
    for (profile_id, expected) in [
        ("shared", &["Vendor F"][..]),
        ("other", &["Vendor C", "Vendor F"]),
    ] {
        let profile = registry.select_profile(profile_id).unwrap();
        let vendors: Vec<_> = profile.models().map(|model| model.vendor).collect();
        assert_eq!(vendors, expected);
        assert_eq!(
            profile.decode(&[0xb0, 7], |_| panic!("unexpected diagnostic")),
            Ok(Decoded {
                model: model("Vendor F", "both"),
                capabilities: &[],
                stale_after: None,
                data: SensorData::VendorB(7),
            })
        );
    }
}

#[test]
fn combines_the_profile_lists_of_several_vendors() {
    static VENDOR_PROFILES: [RfProfileDefinition; 1] = [RfProfileDefinition {
        id: "vendor-profile",
        fsk: fsk(),
    }];
    static VENDOR_MODELS: [SensorModelDefinition<SensorData>; 1] = [SensorModelDefinition {
        vendor: "Vendor H",
        model_id: "model",
        profiles: &["vendor-profile"],
        capabilities: &[],
        stale_after: None,
        decode: VendorA::decode,
    }];
    static BOTH_VENDORS: [&[RfProfileDefinition]; 2] = [&PROFILES, &VENDOR_PROFILES];
    let registry = TestRegistry::new(&BOTH_VENDORS, &VENDOR_MODELS).unwrap();
    assert_eq!(registry.profiles().count(), 3);
    assert_eq!(
        registry
            .select_profile("vendor-profile")
            .unwrap()
            .models()
            .count(),
        1
    );
    assert_eq!(
        registry.select_profile("shared").unwrap().models().count(),
        0
    );
}
