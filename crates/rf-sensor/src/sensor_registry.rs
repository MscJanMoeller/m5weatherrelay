/// Declares an application's RF profiles and sensor decoders.
///
/// The macro generates a `SensorData` enum that preserves each decoder's
/// concrete data type, the `MODELS` definitions, and a `registry()` function.
/// Invoke it in the module where those generated items should live.
///
/// ```ignore
/// rf_sensor::sensor_registry! {
///     profiles: [&PROFILES],
///     models: [Thermometer => Thermometer],
/// }
/// ```
#[macro_export]
macro_rules! sensor_registry {
    (
        $(#[$meta:meta])*
        profiles: [$($profile:expr),+ $(,)?],
        models: [$($variant:ident => $decoder:ty),+ $(,)?] $(,)?
    ) => {
        $(#[$meta])*
        #[doc = "Decoded data returned by this application's sensor registry."]
        pub enum SensorData {
            $($variant(<$decoder as $crate::Decoder>::SensorData)),+
        }

        #[doc = "Definitions for the sensor models registered by this application."]
        pub const MODELS: &'static [$crate::SensorModelDefinition<SensorData>] = &[$(
            $crate::SensorModelDefinition::with_decode::<$decoder>(|payload| {
                <$decoder as $crate::Decoder>::decode(payload).map(SensorData::$variant)
            })
        ),+];

        #[doc = "The typed registry for this application's decoded sensor data."]
        pub type SensorRegistry = $crate::Registry<SensorData>;

        #[doc = "Validates and returns this application's registered RF profiles and models."]
        pub fn registry() -> Result<SensorRegistry, $crate::RegistrationError> {
            const REGISTERED_PROFILES: &'static [&'static [$crate::RfProfileDefinition]] =
                &[$($profile),+];
            $crate::Registry::new(REGISTERED_PROFILES, MODELS)
        }

        impl $crate::model::Sample for SensorData {
            fn device(&self) -> $crate::model::DeviceId {
                match self {
                    $(Self::$variant(data) => $crate::model::Sample::device(data)),+
                }
            }

            fn for_each_measurement(&self, f: &mut impl FnMut($crate::model::Measurement)) {
                match self {
                    $(Self::$variant(data) => {
                        $crate::model::Sample::for_each_measurement(data, f)
                    }),+
                }
            }

            fn for_each_attribute<'a>(
                &'a self,
                f: &mut impl FnMut($crate::model::Attribute<'a>),
            ) {
                match self {
                    $(Self::$variant(data) => {
                        $crate::model::Sample::for_each_attribute(data, f)
                    }),+
                }
            }
        }
    };
}
