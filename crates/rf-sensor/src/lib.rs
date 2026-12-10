//! Chip-neutral RF profiles and allocation-free sensor registry.
#![no_std]

pub mod model;
mod profile;
mod sensor_registry;
use core::time::Duration;
pub use profile::{CrcConfig, CrcLength, FskSettings, WhiteningConfig};

/// A decoder's packet recognition and validation result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The packet is not recognized as belonging to this model.
    Unsupported,
    /// The packet was recognized but failed model-specific validation.
    Invalid(InvalidReason),
    /// The recognized packet has an unexpected length for this model.
    UnexpectedLength { expected: usize, actual: usize },
}

/// Details of a recognized but invalid packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidReason {
    EmptyPayload,
    /// Multiple packet lengths are accepted by the decoder.
    InvalidLength {
        expected: &'static [usize],
        actual: usize,
    },
    InvalidField {
        field: &'static str,
        expected: u64,
        actual: u64,
    },
    Integrity {
        scope: &'static str,
        /// Name of the failed check, such as "crc" or "checksum".
        algorithm: &'static str,
        expected: u64,
        actual: u64,
    },
    NonzeroPadding {
        offset: usize,
        value: u8,
    },
    /// A named protocol-specific validation failure without structured fields.
    Other {
        description: &'static str,
    },
}

/// A sensor model's packet decoder and the metadata that registers it.
///
/// Vendor crates implement this once per model and build the registry definition
/// with [`SensorModelDefinition::of`]; the registry dispatches only through that
/// definition.
/// `decode` receives one byte-aligned payload after the radio has removed its
/// sync word. Implementations must return `Unsupported` for unrelated packets
/// and sensor data only after the packet's required integrity checks pass.
pub trait Decoder {
    type SensorData;

    /// Vendor name. Together with `MODEL_ID`, this is the registry key.
    const VENDOR: &'static str;
    /// Model identifier within this vendor, distinct from an individual device ID.
    const MODEL_ID: &'static str;
    /// IDs of explicitly compatible RF profiles.
    const PROFILES: &'static [&'static str];
    /// Unique measurements this model supports, independently of any packet.
    const CAPABILITIES: &'static [model::MeasurementKind];
    /// How long a device of this model may stay silent before its values are considered
    /// stale: a few of its transmit intervals. `None` if the model's interval is not known.
    const STALE_AFTER: Option<Duration>;

    fn decode(payload: &[u8]) -> Result<Self::SensorData, DecodeError>;
}

/// A named receive configuration that can be registered independently of models.
pub struct RfProfileDefinition {
    /// Globally unique, case-sensitive profile identifier.
    pub id: &'static str,
    pub fsk: FskSettings<'static>,
}

/// A sensor model's vendor, compatible profiles, and typed decoder.
pub struct SensorModelDefinition<S> {
    /// Vendor name. Together with `model_id`, this is the registry key.
    pub vendor: &'static str,
    /// Model identifier within this vendor, distinct from an individual device ID.
    pub model_id: &'static str,
    /// IDs of explicitly compatible RF profiles.
    pub profiles: &'static [&'static str],
    /// Unique measurements this model supports, independently of any packet.
    pub capabilities: &'static [model::MeasurementKind],
    /// As [`Decoder::STALE_AFTER`].
    pub stale_after: Option<Duration>,
    /// Has the contract of [`Decoder::decode`].
    pub decode: fn(&[u8]) -> Result<S, DecodeError>,
}

fn decode_into<D: Decoder, S: From<D::SensorData>>(payload: &[u8]) -> Result<S, DecodeError> {
    D::decode(payload).map(S::from)
}

impl<S> SensorModelDefinition<S> {
    /// The registry definition for a vendor's [`Decoder`].
    ///
    /// The registry's data type `S` is either the decoder's own `SensorData`
    /// or a type that implements `From<D::SensorData>`. Applications with
    /// several models declare such a type with
    /// [`sensor_models!`](crate::sensor_models).
    pub const fn of<D: Decoder>() -> Self
    where
        S: From<D::SensorData>,
    {
        Self::with_decode::<D>(decode_into::<D, S>)
    }

    /// Like [`of`](Self::of), with an explicit conversion.
    ///
    /// `decode` must return the data of `D::decode`, converted to `S`.
    pub const fn with_decode<D: Decoder>(decode: fn(&[u8]) -> Result<S, DecodeError>) -> Self {
        Self {
            vendor: D::VENDOR,
            model_id: D::MODEL_ID,
            profiles: D::PROFILES,
            capabilities: D::CAPABILITIES,
            stale_after: D::STALE_AFTER,
            decode,
        }
    }
}

/// A validated, allocation-free view of static profile definitions and the
/// model decoders compatible with them.
///
/// The application passes the vendors' profile lists and its model list to
/// [`Registry::new`], which checks them once. Multi-model applications unify
/// the models' results in an enum that implements `From` for each model's
/// data, which [`sensor_models!`](crate::sensor_models) declares
/// (see [`SensorModelDefinition::of`]). All decoders use the shared
/// [`DecodeError`] type.
pub struct Registry<S: 'static> {
    profiles: &'static [&'static [RfProfileDefinition]],
    models: &'static [SensorModelDefinition<S>],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileSelectionError {
    ProfileNotFound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationError {
    DuplicateProfile {
        id: &'static str,
    },
    DuplicateModel {
        vendor: &'static str,
        model_id: &'static str,
    },
    UnknownProfileReference {
        model: SensorModelKey,
        profile_id: &'static str,
    },
    DuplicateProfileReference {
        model: SensorModelKey,
        profile_id: &'static str,
    },
    DuplicateMeasurementCapability {
        model: SensorModelKey,
        measurement: model::MeasurementKind,
    },
}

/// Registry identity of a sensor model, not an individual device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SensorModelKey {
    pub vendor: &'static str,
    pub model_id: &'static str,
}

/// Sensor data and the model whose decoder validated it.
#[derive(Debug, PartialEq, Eq)]
pub struct Decoded<S> {
    pub model: SensorModelKey,
    /// The model's declared measurements, as in [`SensorModelDefinition::capabilities`].
    pub capabilities: &'static [model::MeasurementKind],
    /// The model's staleness timeout, as in [`SensorModelDefinition::stale_after`].
    pub stale_after: Option<Duration>,
    pub data: S,
}

/// A recognized but invalid packet from one candidate decoder.
#[derive(Debug, PartialEq, Eq)]
pub struct InvalidPacket {
    pub model: SensorModelKey,
    pub error: DecodeError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchError {
    UnexpectedLength {
        expected: usize,
        actual: usize,
    },
    Unsupported,
    Invalid {
        count: usize,
    },
    Ambiguous {
        first: SensorModelKey,
        second: SensorModelKey,
        count: usize,
    },
}

impl<S> Registry<S> {
    /// Check the profiles and models once and borrow them for dispatch.
    ///
    /// `profiles` holds each vendor's profile list. Profile IDs must be unique
    /// across all of them, model keys must be unique, and every profile a
    /// model references must exist.
    pub fn new(
        profiles: &'static [&'static [RfProfileDefinition]],
        models: &'static [SensorModelDefinition<S>],
    ) -> Result<Self, RegistrationError> {
        let registry = Self { profiles, models };
        for (index, profile) in registry.profiles().enumerate() {
            if registry
                .profiles()
                .take(index)
                .any(|other| other.id() == profile.id())
            {
                return Err(RegistrationError::DuplicateProfile { id: profile.id() });
            }
        }
        for (index, model) in models.iter().enumerate() {
            let key = SensorModelKey {
                vendor: model.vendor,
                model_id: model.model_id,
            };
            if models[..index]
                .iter()
                .any(|other| other.vendor == model.vendor && other.model_id == model.model_id)
            {
                return Err(RegistrationError::DuplicateModel {
                    vendor: model.vendor,
                    model_id: model.model_id,
                });
            }
            for (index, &measurement) in model.capabilities.iter().enumerate() {
                if model.capabilities[..index].contains(&measurement) {
                    return Err(RegistrationError::DuplicateMeasurementCapability {
                        model: key,
                        measurement,
                    });
                }
            }
            for (index, &profile_id) in model.profiles.iter().enumerate() {
                if model.profiles[..index].contains(&profile_id) {
                    return Err(RegistrationError::DuplicateProfileReference {
                        model: key,
                        profile_id,
                    });
                }
                if registry.select_profile(profile_id).is_err() {
                    return Err(RegistrationError::UnknownProfileReference {
                        model: key,
                        profile_id,
                    });
                }
            }
        }
        Ok(registry)
    }

    pub fn profiles(&self) -> impl Iterator<Item = RfProfile<S>> + use<S> {
        let models = self.models;
        self.profiles
            .iter()
            .flat_map(|group| group.iter())
            .map(move |definition| RfProfile { definition, models })
    }

    pub fn models(&self) -> impl Iterator<Item = &'static SensorModelDefinition<S>> {
        self.models.iter()
    }

    /// Select by exact, case-sensitive profile ID.
    pub fn select_profile(&self, profile_id: &str) -> Result<RfProfile<S>, ProfileSelectionError> {
        self.profiles()
            .find(|profile| profile.id() == profile_id)
            .ok_or(ProfileSelectionError::ProfileNotFound)
    }
}

/// A profile and the registered decoders that reference it.
/// Configure the receiver with its settings before decoding post-sync bytes.
pub struct RfProfile<S: 'static> {
    definition: &'static RfProfileDefinition,
    models: &'static [SensorModelDefinition<S>],
}

impl<S> RfProfile<S> {
    pub fn id(&self) -> &'static str {
        self.definition.id
    }

    pub fn fsk(&self) -> &FskSettings<'static> {
        &self.definition.fsk
    }

    /// The registered models that list this profile, in registration order.
    pub fn models(&self) -> impl Iterator<Item = &'static SensorModelDefinition<S>> + use<S> {
        let id = self.id();
        self.models
            .iter()
            .filter(move |model| model.profiles.contains(&id))
    }

    /// Reports every recognized invalid candidate through `on_invalid`, even if
    /// another decoder succeeds. Multiple successful candidates are ambiguous
    /// and no data is returned. The error lists the first two models and the
    /// total number of successful candidates.
    pub fn decode(
        &self,
        payload: &[u8],
        mut on_invalid: impl FnMut(InvalidPacket),
    ) -> Result<Decoded<S>, DispatchError> {
        let expected = usize::from(self.fsk().packet_length);
        if payload.len() != expected {
            return Err(DispatchError::UnexpectedLength {
                expected,
                actual: payload.len(),
            });
        }
        let mut first: Option<Decoded<S>> = None;
        let mut second = None;
        let mut matches = 0;
        let mut invalid = 0;
        for model in self.models() {
            let id = SensorModelKey {
                vendor: model.vendor,
                model_id: model.model_id,
            };
            match (model.decode)(payload) {
                Ok(data) => {
                    matches += 1;
                    if first.is_none() {
                        first = Some(Decoded {
                            model: id,
                            capabilities: model.capabilities,
                            stale_after: model.stale_after,
                            data,
                        });
                    } else if second.is_none() {
                        second = Some(id);
                    }
                }
                Err(DecodeError::Unsupported) => {}
                Err(error) => {
                    invalid += 1;
                    on_invalid(InvalidPacket { model: id, error });
                }
            }
        }
        match (first, second) {
            (Some(decoded), Some(second)) => Err(DispatchError::Ambiguous {
                first: decoded.model,
                second,
                count: matches,
            }),
            (Some(decoded), None) => Ok(decoded),
            (None, _) if invalid > 0 => Err(DispatchError::Invalid { count: invalid }),
            (None, _) => Err(DispatchError::Unsupported),
        }
    }
}
