//! How loud the default output plays and the default input hears, for
//! Settings' level meters: two streams taking what each carries, mixed into
//! one channel, adding up how loud it was since they were asked last.
//! They are monitors, so the input's does not count as an app recording,
//! and the output's is passive, so it keeps no output awake.

use std::{cell::Cell, io::Cursor, rc::Rc};

use pipewire::{
    core::CoreRc,
    keys,
    properties::properties,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{Object, Pod, Value, serialize::PodSerializer},
        sys as spa_sys,
        utils::Direction,
    },
    stream::{StreamFlags, StreamListener, StreamRc},
};

/// The name the meters' nodes go by.
pub const NODE_NAME: &str = "meridian-level";
const RATE: u32 = 48_000;
const FLOOR_DB: f64 = -60.0;

type Heard = Rc<Cell<(f64, u32)>>;

struct Meter {
    heard: Heard,
    _stream: StreamRc,
    _listener: StreamListener<Heard>,
}

pub struct Meters {
    output: Meter,
    input: Meter,
}

impl Meters {
    pub fn new(core: &CoreRc) -> Result<Self, pipewire::Error> {
        Ok(Self {
            output: meter(core, true)?,
            input: meter(core, false)?,
        })
    }

    /// How loud the output and the input were since this was asked last,
    /// from 0 for silence to 1 for full scale, even in decibels as ears
    /// hear it.
    pub fn take(&self) -> (f64, f64) {
        let level = |meter: &Meter| level(meter.heard.replace((0.0, 0)));
        (level(&self.output), level(&self.input))
    }
}

fn level((squares, samples): (f64, u32)) -> f64 {
    if samples == 0 {
        return 0.0;
    }
    let decibels = 10.0 * (squares / f64::from(samples)).log10();
    (1.0 - decibels / FLOOR_DB).clamp(0.0, 1.0)
}

fn meter(core: &CoreRc, output: bool) -> Result<Meter, pipewire::Error> {
    let mut properties = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_NAME => "Level",
        *keys::APP_NAME => "Meridian",
        *keys::NODE_NAME => NODE_NAME,
        *keys::STREAM_MONITOR => "true",
        *keys::NODE_LATENCY => "1024/48000",
    };
    if output {
        properties.insert(*keys::STREAM_CAPTURE_SINK, "true");
        properties.insert(*keys::NODE_PASSIVE, "true");
    }
    let stream = StreamRc::new(core.clone(), NODE_NAME, properties)?;
    let heard: Heard = Rc::new(Cell::new((0.0, 0)));
    let listener = stream
        .add_local_listener_with_user_data(Rc::clone(&heard))
        .process(|stream, heard| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let data = &mut buffer.datas_mut()[0];
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else {
                return;
            };
            let added = bytes[..size.min(bytes.len())]
                .chunks_exact(size_of::<f32>())
                .map(|sample| f64::from(f32::from_le_bytes(sample.try_into().unwrap_or_default())))
                .fold(heard.get(), |(squares, samples), sample| {
                    (squares + sample * sample, samples.saturating_add(1))
                });
            heard.set(added);
        })
        .register()?;
    let format = format();
    let format = Pod::from_bytes(&format).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS,
        &mut [format],
    )?;
    Ok(Meter {
        heard,
        _stream: stream,
        _listener: listener,
    })
}

fn format() -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(1);
    let mut position = [0; MAX_CHANNELS];
    position[0] = spa_sys::SPA_AUDIO_CHANNEL_MONO;
    info.set_position(position);
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Format,
        id: spa_sys::SPA_PARAM_EnumFormat,
        properties: info.into(),
    });
    PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .map(|(bytes, _)| bytes.into_inner())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::level;

    #[test]
    fn levels_go_by_decibels() {
        assert!(level((0.0, 0)).abs() < 1e-9);
        assert!(level((0.0, 480)).abs() < 1e-9);
        assert!((level((480.0, 480)) - 1.0).abs() < 1e-9);
        // 30 dB down, half way.
        assert!((level((0.001 * 480.0, 480)) - 0.5).abs() < 1e-9);
        assert!(level((1e-9 * 480.0, 480)).abs() < 1e-9);
    }
}
