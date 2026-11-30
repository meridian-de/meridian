//! Wire protocol and capability validation shared between `meridian-stream`
//! and `meridian-uinput-helper`.

use std::{
    collections::HashSet,
    io::{self, Read, Write},
    path::PathBuf,
};

use evdev::{AbsoluteAxisCode, KeyCode};
use serde::{Deserialize, Serialize};

pub const SOCKET_PATH: &str = "/run/meridian/uinput.sock";
/// Caps the initial JSON gamepad description on a helper connection.
pub const MAX_HANDSHAKE_BYTES: usize = 16_384;
/// Caps the button list on a virtual gamepad.
pub const MAX_KEYS: usize = 128;
/// Caps the axis list on a virtual gamepad.
pub const MAX_AXES: usize = 64;
/// Kernel `UINPUT_MAX_NAME_SIZE` minus NUL terminator.
pub const MAX_PAD_NAME: usize = 79;
pub const EVENT_BYTES: usize = 8;
pub const RUMBLE_BYTES: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxisConfig {
    pub code: u16,
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadConfig {
    pub name: String,
    pub ids: (u16, u16, u16, u16),
    pub keys: Vec<u16>,
    pub axes: Vec<AxisConfig>,
    pub rumble: bool,
}

#[derive(Debug, Clone)]
pub struct ValidatedPad {
    pub name: String,
    pub ids: (u16, u16, u16, u16),
    pub keys: Vec<u16>,
    pub key_set: HashSet<u16>,
    pub axes: Vec<AxisConfig>,
    pub axis_set: HashSet<u16>,
    pub rumble: bool,
}

pub fn socket_path() -> PathBuf {
    std::env::var_os("MERIDIAN_UINPUT_SOCKET")
        .filter(|value| !value.is_empty())
        .map_or_else(|| PathBuf::from(SOCKET_PATH), PathBuf::from)
}

/// Only gamepad and joystick buttons are allowed; keyboard keys, mouse
/// buttons, power keys and touch tool codes are always refused.
pub fn is_a_pads_button(code: u16) -> bool {
    matches!(
        code,
        0x100..=0x109 | 0x120..=0x13f | 0x220..=0x223 | 0x2c0..=0x2e7
    )
}

/// Only standard gamepad and joystick axes (`ABS_X`..=`ABS_HAT3Y`) are
/// allowed; multitouch `ABS_MT_*` axes are refused.
pub fn is_a_pads_axis(code: u16) -> bool {
    matches!(code, 0x00..=0x17)
}

/// Whether the described device is a gamepad or joystick (excluding
/// keyboards, pointers, and touchscreens).
pub fn is_a_pad(keys: &[u16], axes: &[u16]) -> bool {
    let has_key = |code: KeyCode| keys.contains(&code.0);
    let moves =
        axes.contains(&AbsoluteAxisCode::ABS_X.0) || axes.contains(&AbsoluteAxisCode::ABS_RX.0);
    let touched = has_key(KeyCode::BTN_TOUCH) || has_key(KeyCode::BTN_TOOL_FINGER);
    let gamepad = has_key(KeyCode::BTN_SOUTH) || has_key(KeyCode::BTN_TRIGGER);
    moves && gamepad && !touched
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PadValidationError {
    #[error("too many gamepad buttons")]
    TooManyKeys,
    #[error("too many gamepad axes")]
    TooManyAxes,
    #[error("{0} is no gamepad")]
    NotGamepad(String),
    #[error("{0} has no gamepad capabilities")]
    NoCapabilities(String),
}

/// Validates and filters `config` down to strictly gamepad/joystick
/// capabilities.
///
/// # Errors
/// Returns [`PadValidationError`] when bounds are exceeded or the device is not
/// a gamepad.
pub fn validate_pad(config: &PadConfig) -> Result<ValidatedPad, PadValidationError> {
    if config.keys.len() > MAX_KEYS {
        return Err(PadValidationError::TooManyKeys);
    }
    if config.axes.len() > MAX_AXES {
        return Err(PadValidationError::TooManyAxes);
    }
    let raw_axes: Vec<u16> = config.axes.iter().map(|axis| axis.code).collect();
    if !is_a_pad(&config.keys, &raw_axes) {
        return Err(PadValidationError::NotGamepad(config.name.clone()));
    }
    let mut keys = Vec::new();
    let mut key_set = HashSet::new();
    for &code in &config.keys {
        if is_a_pads_button(code) && key_set.insert(code) {
            keys.push(code);
        }
    }
    let mut axes = Vec::new();
    let mut axis_set = HashSet::new();
    for axis in &config.axes {
        if is_a_pads_axis(axis.code) && axis_set.insert(axis.code) {
            axes.push(axis.clone());
        }
    }
    let filtered_axes: Vec<u16> = axes.iter().map(|axis| axis.code).collect();
    if !is_a_pad(&keys, &filtered_axes) {
        return Err(PadValidationError::NoCapabilities(config.name.clone()));
    }
    let name: String = config
        .name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_PAD_NAME)
        .collect();
    let name = if name.is_empty() {
        "Gamepad".to_owned()
    } else {
        name
    };
    Ok(ValidatedPad {
        name,
        ids: config.ids,
        keys,
        key_set,
        axes,
        axis_set,
        rumble: config.rumble,
    })
}

/// Writes the length-prefixed JSON handshake for a virtual gamepad.
///
/// # Errors
/// Returns an error if the payload exceeds [`MAX_HANDSHAKE_BYTES`] or writing
/// fails.
pub fn write_handshake(writer: &mut impl Write, config: &PadConfig) -> io::Result<()> {
    let payload = serde_json::to_vec(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if payload.len() > MAX_HANDSHAKE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "gamepad description too large",
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "length overflow"))?;
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()
}

/// Reads a bounded length-prefixed JSON gamepad handshake.
///
/// # Errors
/// Returns an error if the frame is empty, exceeds [`MAX_HANDSHAKE_BYTES`], or
/// cannot be decoded.
pub fn read_handshake(reader: &mut impl Read) -> io::Result<PadConfig> {
    let mut len_bytes = [0u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len == 0 || len > MAX_HANDSHAKE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "handshake size out of bounds",
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Writes the helper's handshake reply (`0` for ok, `1` + message on error).
///
/// # Errors
/// Returns an error if writing fails.
pub fn write_reply(writer: &mut impl Write, result: Result<(), &str>) -> io::Result<()> {
    match result {
        Ok(()) => writer.write_all(&[0u8])?,
        Err(message) => {
            let bytes = message.as_bytes();
            let capped = &bytes[..bytes.len().min(512)];
            let len = u16::try_from(capped.len()).unwrap_or(512);
            writer.write_all(&[1u8])?;
            writer.write_all(&len.to_be_bytes())?;
            writer.write_all(capped)?;
        }
    }
    writer.flush()
}

/// Reads the helper's handshake reply.
///
/// # Errors
/// Returns an error on I/O failure or when the helper refuses the handshake.
pub fn read_reply(reader: &mut impl Read) -> io::Result<()> {
    let mut status = [0u8; 1];
    reader.read_exact(&mut status)?;
    if status[0] == 0 {
        return Ok(());
    }
    let mut len_bytes = [0u8; 2];
    reader.read_exact(&mut len_bytes)?;
    let len = u16::from_be_bytes(len_bytes) as usize;
    let mut message = vec![0u8; len.min(512)];
    reader.read_exact(&mut message)?;
    let text = String::from_utf8_lossy(&message).into_owned();
    Err(io::Error::new(io::ErrorKind::PermissionDenied, text))
}

pub fn encode_event(kind: u16, code: u16, value: i32) -> [u8; EVENT_BYTES] {
    let mut out = [0u8; EVENT_BYTES];
    out[0..2].copy_from_slice(&kind.to_le_bytes());
    out[2..4].copy_from_slice(&code.to_le_bytes());
    out[4..8].copy_from_slice(&value.to_le_bytes());
    out
}

pub fn decode_event(bytes: [u8; EVENT_BYTES]) -> (u16, u16, i32) {
    let kind = u16::from_le_bytes([bytes[0], bytes[1]]);
    let code = u16::from_le_bytes([bytes[2], bytes[3]]);
    let value = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    (kind, code, value)
}

pub fn encode_rumble(strong: u16, weak: u16) -> [u8; RUMBLE_BYTES] {
    let mut out = [0u8; RUMBLE_BYTES];
    out[0..2].copy_from_slice(&strong.to_le_bytes());
    out[2..4].copy_from_slice(&weak.to_le_bytes());
    out
}

pub fn decode_rumble(bytes: [u8; RUMBLE_BYTES]) -> (u16, u16) {
    let strong = u16::from_le_bytes([bytes[0], bytes[1]]);
    let weak = u16::from_le_bytes([bytes[2], bytes[3]]);
    (strong, weak)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basic_pad() -> PadConfig {
        PadConfig {
            name: "Test Pad".to_owned(),
            ids: (3, 0x045e, 0x028e, 0x0110),
            keys: vec![KeyCode::BTN_SOUTH.0, KeyCode::KEY_A.0, KeyCode::BTN_LEFT.0],
            axes: vec![
                AxisConfig {
                    code: AbsoluteAxisCode::ABS_X.0,
                    value: 0,
                    minimum: -32768,
                    maximum: 32767,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                },
                AxisConfig {
                    code: AbsoluteAxisCode::ABS_MT_POSITION_X.0,
                    value: 0,
                    minimum: 0,
                    maximum: 1000,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                },
            ],
            rumble: true,
        }
    }

    #[test]
    fn validate_pad_strips_non_gamepad_keys_and_axes() {
        let valid = validate_pad(&basic_pad()).expect("gamepad accepted");
        assert_eq!(valid.keys, vec![KeyCode::BTN_SOUTH.0]);
        assert!(!valid.key_set.contains(&KeyCode::KEY_A.0));
        assert!(!valid.key_set.contains(&KeyCode::BTN_LEFT.0));
        assert_eq!(valid.axes.len(), 1);
        assert_eq!(valid.axes[0].code, AbsoluteAxisCode::ABS_X.0);
    }

    #[test]
    fn validate_pad_rejects_keyboard_and_touchscreen() {
        let keyboard = PadConfig {
            name: "Keyboard".to_owned(),
            ids: (3, 1, 1, 1),
            keys: vec![KeyCode::KEY_A.0, KeyCode::KEY_ENTER.0],
            axes: Vec::new(),
            rumble: false,
        };
        assert!(validate_pad(&keyboard).is_err());

        let mut touch = basic_pad();
        touch.keys.push(KeyCode::BTN_TOUCH.0);
        assert!(validate_pad(&touch).is_err());
    }
}
