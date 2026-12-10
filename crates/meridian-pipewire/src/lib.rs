//! Shared PipeWire card model, pod, call audio, AEC, device enumeration, and
//! camera capture helpers.

pub mod call_audio;
pub mod camera;
pub mod devices;

use std::io::Cursor;

use pipewire::{
    keys,
    properties::{PropertiesBox, properties},
    spa::{
        param::{
            ParamInfo, ParamInfoFlags, ParamType,
            audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        },
        pod::{
            Object, Pod, Property, PropertyFlags, Value, deserialize::PodDeserializer,
            serialize::PodSerializer,
        },
        sys as spa,
    },
};

pub use call_audio::{
    AudioCapture, AudioCaptureConfig, CALL_QUANTUM_FRAMES, CALL_SAMPLE_RATE, CallAudio,
    CallAudioConfig,
};
pub use camera::{
    CameraColorMatrix, CameraConfig, CameraFrame, CameraFrameData, CameraFrameRelease,
    CameraPixelFormat, CameraPixels, CameraPlane, CameraStream, video_enum_format_pod,
};
pub use devices::{AudioDevice, AudioDeviceKind, CameraDevice, list_audio_devices, list_cameras};

#[derive(Debug, thiserror::Error)]
pub enum PipeWireError {
    #[error("PipeWire error: {0}")]
    PipeWire(#[from] pipewire::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid PipeWire stream configuration: {0}")]
    InvalidConfig(&'static str),
    #[error("PipeWire worker thread ended before becoming ready")]
    ThreadEnded,
    #[error("PipeWire registry enumeration timed out")]
    Timeout,
}

/// A profile a PipeWire audio card can be put in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub index: i32,
    pub name: String,
    pub description: String,
    pub priority: i32,
    /// Whether it can be chosen; profiles whose ports are all unplugged cannot.
    pub available: bool,
}

impl Profile {
    /// Parses a profile from an `EnumProfile` pod object.
    #[must_use]
    pub fn from_param(object: &Object) -> Option<Self> {
        let mut index = None;
        let mut name = None;
        let mut description = None;
        let mut priority = 0;
        let mut available = true;
        for property in &object.properties {
            match (property.key, &property.value) {
                (spa::SPA_PARAM_PROFILE_index, Value::Int(value)) => index = Some(*value),
                (spa::SPA_PARAM_PROFILE_name, Value::String(value)) => name = Some(value.clone()),
                (spa::SPA_PARAM_PROFILE_description, Value::String(value)) => {
                    description = Some(value.clone());
                }
                (spa::SPA_PARAM_PROFILE_priority, Value::Int(value)) => priority = *value,
                (spa::SPA_PARAM_PROFILE_available, Value::Id(value)) => {
                    available = value.0 != spa::SPA_PARAM_AVAILABILITY_no;
                }
                _ => {}
            }
        }
        let name = name?;
        Some(Self {
            index: index?,
            description: description.unwrap_or_else(|| name.clone()),
            name,
            priority,
            available,
        })
    }

    /// Reads the active profile index from a `Profile` pod object.
    #[must_use]
    pub fn current(object: &Object) -> Option<i32> {
        object
            .properties
            .iter()
            .find_map(|property| match (property.key, &property.value) {
                (spa::SPA_PARAM_PROFILE_index, Value::Int(value)) => Some(*value),
                _ => None,
            })
    }
}

/// Builds a SPA pod property with no flags.
#[must_use]
pub fn property(key: u32, value: Value) -> Property {
    Property {
        key,
        flags: PropertyFlags::empty(),
        value,
    }
}

/// Serializes `value` into a SPA pod byte buffer.
#[must_use]
pub fn serialized(value: &Value) -> Option<Vec<u8>> {
    PodSerializer::serialize(Cursor::new(Vec::new()), value)
        .map(|(bytes, _)| bytes.into_inner())
        .ok()
}

/// Serializes `object` into a SPA pod and passes it to `use_pod`.
pub fn with_pod(object: Object, use_pod: impl FnOnce(&Pod)) {
    let Some(bytes) = serialized(&Value::Object(object)) else {
        return;
    };
    if let Some(pod) = Pod::from_bytes(&bytes) {
        use_pod(pod);
    }
}

/// Deserializes `pod` as a SPA pod [`Object`].
#[must_use]
pub fn object_of(pod: Option<&Pod>) -> Option<Object> {
    match PodDeserializer::deserialize_any_from(pod?.as_bytes()) {
        Ok((_, Value::Object(object))) => Some(object),
        _ => None,
    }
}

/// Whether `kind` is listed in `params` and marked readable.
#[must_use]
pub fn readable(params: &[ParamInfo], kind: ParamType) -> bool {
    params
        .iter()
        .any(|param| param.id() == kind && param.flags().contains(ParamInfoFlags::READ))
}

/// Serializes an `EnumFormat` pod for interleaved 32-bit float audio at `rate`
/// Hz with the given SPA channel positions.
#[must_use]
pub fn f32_format(rate: u32, channels: &[u32]) -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(rate);
    info.set_channels(channels.len().min(MAX_CHANNELS) as u32);
    let mut position = [0; MAX_CHANNELS];
    for (slot, &channel) in position.iter_mut().zip(channels) {
        *slot = channel;
    }
    info.set_position(position);
    let object = Value::Object(Object {
        type_: spa::SPA_TYPE_OBJECT_Format,
        id: spa::SPA_PARAM_EnumFormat,
        properties: info.into(),
    });
    serialized(&object).unwrap_or_default()
}

/// Builds capture stream properties for Meridian audio capture nodes, setting
/// `STREAM_CAPTURE_SINK` when capturing from the default output monitor.
#[must_use]
pub fn capture_properties(
    node_name: &str,
    media_name: &str,
    latency: &str,
    capture_sink: bool,
) -> PropertiesBox {
    let mut properties = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_NAME => media_name,
        *keys::APP_NAME => "Meridian",
        *keys::NODE_NAME => node_name,
        *keys::NODE_LATENCY => latency,
    };
    if capture_sink {
        properties.insert(*keys::STREAM_CAPTURE_SINK, "true");
    }
    properties
}

/// Decodes little-endian `f32` PCM samples from a PipeWire buffer chunk,
/// clamping `offset` and `size` to `bytes`.
pub fn f32_samples(bytes: &[u8], offset: u32, size: u32) -> impl Iterator<Item = f32> + '_ {
    let start = (offset as usize).min(bytes.len());
    let end = start.saturating_add(size as usize).min(bytes.len());
    bytes[start..end]
        .as_chunks::<{ size_of::<f32>() }>()
        .0
        .iter()
        .map(|&sample| f32::from_le_bytes(sample))
}

#[cfg(test)]
mod tests {
    use pipewire::spa::utils::Id;

    use super::*;

    #[test]
    fn profile_parses_from_pod_and_reads_current_index() {
        let enum_profile = Object {
            type_: spa::SPA_TYPE_OBJECT_ParamProfile,
            id: spa::SPA_PARAM_EnumProfile,
            properties: vec![
                property(spa::SPA_PARAM_PROFILE_index, Value::Int(3)),
                property(
                    spa::SPA_PARAM_PROFILE_name,
                    Value::String("output:analog-stereo".to_owned()),
                ),
                property(
                    spa::SPA_PARAM_PROFILE_description,
                    Value::String("Analog Stereo Output".to_owned()),
                ),
                property(spa::SPA_PARAM_PROFILE_priority, Value::Int(6500)),
                property(
                    spa::SPA_PARAM_PROFILE_available,
                    Value::Id(Id(spa::SPA_PARAM_AVAILABILITY_yes)),
                ),
            ],
        };
        let bytes = serialized(&Value::Object(enum_profile)).expect("serialized");
        let parsed = object_of(Pod::from_bytes(&bytes)).expect("object");
        let profile = Profile::from_param(&parsed).expect("profile");
        assert_eq!(
            profile,
            Profile {
                index: 3,
                name: "output:analog-stereo".to_owned(),
                description: "Analog Stereo Output".to_owned(),
                priority: 6500,
                available: true,
            }
        );
        assert_eq!(Profile::current(&parsed), Some(3));
    }

    #[test]
    fn f32_format_serializes_valid_enum_format_pod() {
        let bytes = f32_format(
            48_000,
            &[spa::SPA_AUDIO_CHANNEL_FL, spa::SPA_AUDIO_CHANNEL_FR],
        );
        let object = object_of(Pod::from_bytes(&bytes)).expect("valid pod");
        assert_eq!(object.type_, spa::SPA_TYPE_OBJECT_Format);
        assert_eq!(object.id, spa::SPA_PARAM_EnumFormat);
    }

    #[test]
    fn capture_properties_sets_sink_flag_only_when_requested() {
        let output = capture_properties("node", "media", "960/48000", true);
        assert_eq!(output.get(*keys::STREAM_CAPTURE_SINK), Some("true"));
        assert_eq!(output.get(*keys::NODE_NAME), Some("node"));

        let input = capture_properties("node", "media", "960/48000", false);
        assert_eq!(input.get(*keys::STREAM_CAPTURE_SINK), None);
    }

    #[test]
    fn f32_samples_respects_offset_and_clamps_bounds() {
        let mut bytes = Vec::new();
        for sample in [0.1f32, 0.2, 0.75, -0.5] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        let mid: Vec<f32> = f32_samples(&bytes, 8, 8).collect();
        assert_eq!(mid, [0.75, -0.5]);
        assert!(f32_samples(&bytes, 64, 8).next().is_none());
        assert!(f32_samples(&bytes, u32::MAX, 16).next().is_none());
        let tail: Vec<f32> = f32_samples(&bytes, 12, 64).collect();
        assert_eq!(tail, [-0.5]);
    }
}
