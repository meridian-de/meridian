//! What the default output plays and the default input hears, taken from
//! PipeWire on a thread of its own, mixed into 48 kHz stereo and encoded as
//! Opus a packet of 20 ms at a time.

use std::{
    cell::RefCell,
    collections::VecDeque,
    io::Cursor,
    rc::Rc,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
};

use pipewire::{
    context::ContextRc,
    core::CoreRc,
    keys,
    main_loop::MainLoopRc,
    properties::properties,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{Object, Pod, Value, serialize::PodSerializer},
        sys as spa_sys,
        utils::Direction,
    },
    stream::{StreamFlags, StreamListener, StreamRc},
};

use crate::record::monotonic;

const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
/// 20 ms, which Opus encodes best.
pub const PACKET_SAMPLES: usize = 960;
const MOST_AHEAD: usize = RATE as usize / 10;
const BITRATE: i32 = 160_000;

#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    #[error("cannot reach PipeWire: {0}")]
    PipeWire(String),
    #[error("cannot encode Opus: {0}")]
    Opus(String),
}

/// An encoded packet, and when its first sample was heard on the
/// monotonic clock.
pub struct Packet {
    pub at: Duration,
    pub data: Vec<u8>,
}

pub struct Sound {
    packets: mpsc::Receiver<Packet>,
    stop: pipewire::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
    /// Samples the decoder drops at the start, as Opus looks ahead.
    pub pre_skip: u16,
}

impl Sound {
    /// Starts taking what the output plays when `output`, and what the
    /// input hears when `input`.
    ///
    /// # Errors
    /// When PipeWire or Opus cannot be started.
    pub fn start(output: bool, input: bool) -> Result<Self, SoundError> {
        let (packets, heard) = mpsc::channel();
        let (started, starting) = mpsc::channel();
        let (stop, stopping) = pipewire::channel::channel();
        let thread = thread::Builder::new()
            .name("sound".to_owned())
            .spawn(move || {
                if let Err(error) = run(output, input, &packets, &started, stopping) {
                    let _ = started.send(Err(error));
                }
            })
            .map_err(|error| SoundError::PipeWire(error.to_string()))?;
        let pre_skip = starting
            .recv()
            .map_err(|_| SoundError::PipeWire("the sound thread ended".to_owned()))??;
        Ok(Self {
            packets: heard,
            stop,
            thread: Some(thread),
            pre_skip,
        })
    }

    /// The packets encoded since this was asked last.
    pub fn take(&self) -> impl Iterator<Item = Packet> + '_ {
        self.packets.try_iter()
    }

    /// Stops, and returns what was left to encode.
    pub fn stop(mut self) -> Vec<Packet> {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.packets.try_iter().collect()
    }
}

struct Mixer {
    queues: Vec<VecDeque<f32>>,
    encoder: opus::Encoder,
    packets: mpsc::Sender<Packet>,
    next_at: Option<Duration>,
}

impl Mixer {
    fn heard(&mut self, source: usize, samples: impl Iterator<Item = f32>) {
        if self.next_at.is_none() {
            self.next_at = Some(monotonic());
        }
        self.queues[source].extend(samples);
        let packet = PACKET_SAMPLES * CHANNELS;
        loop {
            let longest = self.queues.iter().map(VecDeque::len).max().unwrap_or(0);
            if longest < packet {
                return;
            }
            if self.queues.iter().any(|queue| queue.len() < packet)
                && longest < MOST_AHEAD * CHANNELS
            {
                return;
            }
            let mut mixed = vec![0.0f32; packet];
            for queue in &mut self.queues {
                let taken = queue.len().min(packet);
                for (sum, sample) in mixed.iter_mut().zip(queue.drain(..taken)) {
                    *sum += sample;
                }
            }
            self.encode(&mixed);
        }
    }

    fn finish(&mut self) {
        let packet = PACKET_SAMPLES * CHANNELS;
        if self.queues.iter().all(VecDeque::is_empty) {
            return;
        }
        let mut mixed = vec![0.0f32; packet];
        for queue in &mut self.queues {
            for (sum, sample) in mixed.iter_mut().zip(queue.drain(..)) {
                *sum += sample;
            }
        }
        self.encode(&mixed);
    }

    fn encode(&mut self, mixed: &[f32]) {
        let mut data = vec![0u8; 4000];
        match self.encoder.encode_float(mixed, &mut data) {
            Ok(length) => {
                data.truncate(length);
                let at = self.next_at.unwrap_or_else(monotonic);
                self.next_at = Some(at + Duration::from_millis(20));
                let _ = self.packets.send(Packet { at, data });
            }
            Err(error) => tracing::warn!("cannot encode sound: {error}"),
        }
    }
}

fn run(
    output: bool,
    input: bool,
    packets: &mpsc::Sender<Packet>,
    started: &mpsc::Sender<Result<u16, SoundError>>,
    stopping: pipewire::channel::Receiver<()>,
) -> Result<(), SoundError> {
    let failed = |error: pipewire::Error| SoundError::PipeWire(error.to_string());
    pipewire::init();
    let main_loop = MainLoopRc::new(None).map_err(failed)?;
    let context = ContextRc::new(&main_loop, None).map_err(failed)?;
    let core = context.connect_rc(None).map_err(failed)?;
    let mut encoder = opus::Encoder::new(RATE, opus::Channels::Stereo, opus::Application::Audio)
        .map_err(|error| SoundError::Opus(error.to_string()))?;
    encoder
        .set_bitrate(opus::Bitrate::Bits(BITRATE))
        .map_err(|error| SoundError::Opus(error.to_string()))?;
    let pre_skip = encoder
        .get_lookahead()
        .map_err(|error| SoundError::Opus(error.to_string()))?;
    let sources: Vec<bool> = [output.then_some(true), input.then_some(false)]
        .into_iter()
        .flatten()
        .collect();
    let mixer = Rc::new(RefCell::new(Mixer {
        queues: vec![VecDeque::new(); sources.len()],
        encoder,
        packets: packets.clone(),
        next_at: None,
    }));
    let streams = sources
        .iter()
        .enumerate()
        .map(|(index, &output)| stream(&core, output, index, &mixer))
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)?;
    let _ = started.send(Ok(u16::try_from(pre_skip).unwrap_or(0)));
    let quitting = main_loop.clone();
    let _stopping = stopping.attach(main_loop.loop_(), move |()| quitting.quit());
    main_loop.run();
    drop(streams);
    mixer.borrow_mut().finish();
    Ok(())
}

fn stream(
    core: &CoreRc,
    output: bool,
    index: usize,
    mixer: &Rc<RefCell<Mixer>>,
) -> Result<(StreamRc, StreamListener<()>), pipewire::Error> {
    let mut properties = properties! {
        *keys::MEDIA_TYPE => "Audio",
        *keys::MEDIA_CATEGORY => "Capture",
        *keys::MEDIA_ROLE => "Screen",
        *keys::MEDIA_NAME => if output { "Screen recording sound" } else { "Screen recording microphone" },
        *keys::APP_NAME => "Meridian",
        *keys::NODE_NAME => "meridian-recorder",
        *keys::NODE_LATENCY => "960/48000",
    };
    if output {
        properties.insert(*keys::STREAM_CAPTURE_SINK, "true");
    }
    let stream = StreamRc::new(core.clone(), "meridian-recorder", properties)?;
    let mixer = Rc::clone(mixer);
    let listener = stream
        .add_local_listener()
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let data = &mut buffer.datas_mut()[0];
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else {
                return;
            };
            let samples = bytes[..size.min(bytes.len())]
                .chunks_exact(size_of::<f32>())
                .map(|sample| f32::from_le_bytes(sample.try_into().unwrap_or_default()));
            mixer.borrow_mut().heard(index, samples);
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
    Ok((stream, listener))
}

fn format() -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE);
    info.set_channels(CHANNELS as u32);
    let mut position = [0; MAX_CHANNELS];
    position[0] = spa_sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa_sys::SPA_AUDIO_CHANNEL_FR;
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
