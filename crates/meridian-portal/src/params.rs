//! The parameters a stream is negotiated with, as PipeWire pods.

use std::fmt::Write as _;

use pipewire::spa::{
    pod::{
        ChoiceValue, Object, Pod, PodPropFlags, Property, PropertyFlags, Value,
        deserialize::PodDeserializer, serialize::PodSerializer,
    },
    sys,
    utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle},
};

/// Room for the largest cursor image a buffer's metadata carries.
pub const CURSOR_SIZE: u32 = 256;
pub const CURSOR_META_SIZE: usize = size_of::<sys::spa_meta_cursor>()
    + size_of::<sys::spa_meta_bitmap>()
    + (CURSOR_SIZE * CURSOR_SIZE * 4) as usize;
/// Frames with more changed rectangles than this are described by one box
/// around all of them.
pub const DAMAGE_REGIONS: usize = 16;

pub const DEVICE_ID_NEGOTIATION: &str = "pipewire.device-id-negotiation";
const DEVICE_IDS: &str = "pipewire.device-ids";

fn serialize(value: &Value) -> Vec<u8> {
    PodSerializer::serialize(std::io::Cursor::new(Vec::new()), value)
        .map(|(written, _)| written.into_inner())
        .expect("a pod is written to memory")
}

fn property(key: u32, value: Value) -> Property {
    Property::new(key, value)
}

fn required(key: u32, value: Value) -> Property {
    Property {
        key,
        flags: PropertyFlags::MANDATORY,
        value,
    }
}

fn int_range(default: i32, min: i32, max: i32) -> Value {
    Value::Choice(ChoiceValue::Int(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range { default, min, max },
    )))
}

fn int_flags(flags: i32) -> Value {
    Value::Choice(ChoiceValue::Int(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Flags {
            default: flags,
            flags: Vec::new(),
        },
    )))
}

fn object(type_: u32, id: u32, properties: Vec<Property>) -> Vec<u8> {
    serialize(&Value::Object(Object {
        type_,
        id,
        properties,
    }))
}

/// A raw video format. Without modifiers it is for shared memory; with one
/// it is settled, and with more the app picks those it can take and one of
/// them is settled on after. Only an app that negotiates devices is told
/// which GPU the buffers are on.
pub fn format(
    video_format: u32,
    (width, height): (u32, u32),
    modifiers: &[u64],
    device: Option<u64>,
) -> Vec<u8> {
    let mut properties = vec![
        property(
            sys::SPA_FORMAT_mediaType,
            Value::Id(Id(sys::SPA_MEDIA_TYPE_video)),
        ),
        property(
            sys::SPA_FORMAT_mediaSubtype,
            Value::Id(Id(sys::SPA_MEDIA_SUBTYPE_raw)),
        ),
        property(sys::SPA_FORMAT_VIDEO_format, Value::Id(Id(video_format))),
        property(
            sys::SPA_FORMAT_VIDEO_size,
            Value::Rectangle(Rectangle { width, height }),
        ),
        // Frames come when the source changes, not on a clock.
        property(
            sys::SPA_FORMAT_VIDEO_framerate,
            Value::Fraction(Fraction { num: 0, denom: 1 }),
        ),
        property(
            sys::SPA_FORMAT_VIDEO_maxFramerate,
            Value::Choice(ChoiceValue::Fraction(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Range {
                    default: Fraction { num: 60, denom: 1 },
                    min: Fraction { num: 1, denom: 1 },
                    max: Fraction { num: 360, denom: 1 },
                },
            ))),
        ),
    ];
    if let (Some(device), false) = (device, modifiers.is_empty()) {
        properties.push(required(
            sys::SPA_FORMAT_VIDEO_deviceId,
            Value::Bytes(device.to_ne_bytes().to_vec()),
        ));
    }
    match modifiers {
        [] => {}
        [modifier] => properties.push(required(
            sys::SPA_FORMAT_VIDEO_modifier,
            Value::Long(modifier.cast_signed()),
        )),
        [first, ..] => properties.push(Property {
            key: sys::SPA_FORMAT_VIDEO_modifier,
            flags: PropertyFlags::MANDATORY | PropertyFlags::DONT_FIXATE,
            value: Value::Choice(ChoiceValue::Long(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Enum {
                    default: first.cast_signed(),
                    alternatives: modifiers
                        .iter()
                        .map(|modifier| modifier.cast_signed())
                        .collect(),
                },
            ))),
        }),
    }
    object(
        sys::SPA_TYPE_OBJECT_Format,
        sys::SPA_PARAM_EnumFormat,
        properties,
    )
}

/// What this end of the stream can negotiate: devices, and when it knows
/// the GPU, which one, as the bytes of its number in hex.
pub fn capability(device: Option<u64>) -> Vec<u8> {
    let mut items = vec![(DEVICE_ID_NEGOTIATION.to_owned(), "1".to_owned())];
    if let Some(device) = device {
        let hex = device
            .to_ne_bytes()
            .iter()
            .fold(String::new(), |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            });
        items.push((
            DEVICE_IDS.to_owned(),
            format!(r#"{{"available-devices": ["{hex}"]}}"#),
        ));
    }
    let mut info = vec![Value::Int(i32::try_from(items.len()).unwrap_or(0))];
    for (key, value) in items {
        info.push(Value::String(key));
        info.push(Value::String(value));
    }
    object(
        sys::SPA_TYPE_OBJECT_ParamDict,
        sys::SPA_PARAM_Capability,
        vec![Property {
            key: sys::SPA_PARAM_DICT_info,
            flags: PropertyFlags::HINT_DICT,
            value: Value::Struct(info),
        }],
    )
}

/// Buffers in GPU memory of `blocks` planes. With `timelines`, room for the
/// two timelines after the planes, which only an app that takes their
/// metadata gets.
pub fn gpu_buffers(blocks: i32, timelines: bool) -> Vec<u8> {
    let mut properties = vec![
        property(sys::SPA_PARAM_BUFFERS_buffers, int_range(4, 2, 8)),
        property(
            sys::SPA_PARAM_BUFFERS_blocks,
            Value::Int(blocks + if timelines { 2 } else { 0 }),
        ),
        property(
            sys::SPA_PARAM_BUFFERS_dataType,
            int_flags(1 << sys::SPA_DATA_DmaBuf),
        ),
    ];
    if timelines {
        // Not mandatory: apps leave it out, and it would then filter the
        // layout away. PipeWire passes over a layout whose metadata was not
        // agreed on by itself.
        properties.push(property(
            sys::SPA_PARAM_BUFFERS_metaType,
            Value::Int(1 << sys::SPA_META_SyncTimeline),
        ));
    }
    object(
        sys::SPA_TYPE_OBJECT_ParamBuffers,
        sys::SPA_PARAM_Buffers,
        properties,
    )
}

/// Buffers in shared memory, of one plane.
pub fn shared_buffers(stride: i32, size: i32) -> Vec<u8> {
    object(
        sys::SPA_TYPE_OBJECT_ParamBuffers,
        sys::SPA_PARAM_Buffers,
        vec![
            property(sys::SPA_PARAM_BUFFERS_buffers, int_range(4, 2, 8)),
            property(sys::SPA_PARAM_BUFFERS_blocks, Value::Int(1)),
            property(sys::SPA_PARAM_BUFFERS_size, Value::Int(size)),
            property(sys::SPA_PARAM_BUFFERS_stride, Value::Int(stride)),
            property(
                sys::SPA_PARAM_BUFFERS_dataType,
                int_flags(1 << sys::SPA_DATA_MemFd),
            ),
        ],
    )
}

/// Metadata of `kind` going along with each buffer, `size` bytes of it.
pub fn meta(kind: u32, size: Value) -> Vec<u8> {
    object(
        sys::SPA_TYPE_OBJECT_ParamMeta,
        sys::SPA_PARAM_Meta,
        vec![
            property(sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            property(sys::SPA_PARAM_META_size, size),
        ],
    )
}

pub fn meta_size(size: usize) -> Value {
    Value::Int(i32::try_from(size).unwrap_or(i32::MAX))
}

pub fn meta_size_range(default: usize, min: usize, max: usize) -> Value {
    let int = |size: usize| i32::try_from(size).unwrap_or(i32::MAX);
    int_range(int(default), int(min), int(max))
}

fn parse(pod: &Pod) -> Option<Value> {
    PodDeserializer::deserialize_any_from(pod.as_bytes())
        .ok()
        .map(|(_, value)| value)
}

/// Whether an app's capabilities, as PipeWire passes them on, include
/// device negotiation. An app that has none is passed on as a peer with
/// nothing.
pub fn negotiates_devices(peers: &Pod) -> bool {
    let Some(Value::Object(peers)) = parse(peers) else {
        return false;
    };
    peers.properties.iter().any(|peer| {
        let Value::Object(dict) = &peer.value else {
            return false;
        };
        dict.properties
            .iter()
            .filter(|entry| entry.key == sys::SPA_PARAM_DICT_info)
            .any(|entry| match &entry.value {
                Value::Struct(info) => {
                    info.iter()
                        .skip(1)
                        .collect::<Vec<_>>()
                        .chunks(2)
                        .any(|pair| match pair {
                            [Value::String(key), Value::String(value)] => {
                                key == DEVICE_ID_NEGOTIATION
                                    && value.parse::<u32>().is_ok_and(|version| version >= 1)
                            }
                            _ => false,
                        })
                }
                _ => false,
            })
    })
}

/// What a format the app chose says of GPU buffers.
#[derive(Debug, PartialEq, Eq)]
pub enum Modifiers {
    /// Shared memory.
    None,
    /// Settled on this one.
    Fixed(u64),
    /// The ones the app can take, for one of them to be settled on.
    Choose(Vec<u64>),
}

/// Only the modifier is read: a whole format cannot always be, since the
/// deserializer knows no choice of bytes, which a device is settled as.
pub fn modifiers(format: &Pod) -> Modifiers {
    let Some(modifier) = format
        .as_object()
        .ok()
        .and_then(|format| format.find_prop(Id(sys::SPA_FORMAT_VIDEO_modifier)))
    else {
        return Modifiers::None;
    };
    let dont_fixate = modifier.flags().contains(PodPropFlags::DONT_FIXATE);
    let Some(value) = parse(modifier.value()) else {
        return Modifiers::None;
    };
    let as_modifier = |value: &i64| *value as u64;
    match &value {
        Value::Long(value) => Modifiers::Fixed(as_modifier(value)),
        Value::Choice(ChoiceValue::Long(Choice(_, choice))) if dont_fixate => match choice {
            ChoiceEnum::Enum { alternatives, .. } => {
                Modifiers::Choose(alternatives.iter().map(as_modifier).collect())
            }
            ChoiceEnum::None(value) => Modifiers::Choose(vec![as_modifier(value)]),
            _ => Modifiers::Choose(Vec::new()),
        },
        Value::Choice(ChoiceValue::Long(Choice(_, ChoiceEnum::None(value)))) => {
            Modifiers::Fixed(as_modifier(value))
        }
        Value::Choice(ChoiceValue::Long(Choice(_, ChoiceEnum::Enum { default, .. }))) => {
            Modifiers::Fixed(as_modifier(default))
        }
        _ => Modifiers::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pod(bytes: &[u8]) -> &Pod {
        Pod::from_bytes(bytes).expect("a pod")
    }

    #[test]
    fn a_format_says_how_its_modifiers_are_to_be_settled() {
        let size = (64, 48);
        let shared = format(sys::SPA_VIDEO_FORMAT_BGRx, size, &[], None);
        assert_eq!(modifiers(pod(&shared)), Modifiers::None);
        let settled = format(sys::SPA_VIDEO_FORMAT_BGRx, size, &[7], Some(1));
        assert_eq!(modifiers(pod(&settled)), Modifiers::Fixed(7));
        let open = format(sys::SPA_VIDEO_FORMAT_BGRx, size, &[7, 0], Some(1));
        assert_eq!(modifiers(pod(&open)), Modifiers::Choose(vec![7, 0]));
    }

    #[test]
    fn a_peer_that_negotiates_devices_is_known_by_its_capabilities() {
        let peers = |dict: Option<Vec<u8>>| {
            let value = dict
                .and_then(|bytes| parse(pod(&bytes)))
                .unwrap_or(Value::None);
            serialize(&Value::Object(Object {
                type_: sys::SPA_TYPE_OBJECT_PeerParam,
                id: sys::SPA_PARAM_PeerCapability,
                properties: vec![Property::new(3, value)],
            }))
        };
        assert!(negotiates_devices(pod(&peers(Some(capability(Some(42)))))));
        assert!(!negotiates_devices(pod(&peers(None))));
    }
}
