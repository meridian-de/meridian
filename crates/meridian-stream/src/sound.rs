//! All the PC's sound, played on the client: a sink of the stream's own made the
//! default while the stream lasts, for what plays to move to it and its speakers
//! to go quiet, encoded a short packet at a time.

use std::{
    cell::RefCell,
    collections::VecDeque,
    fs,
    io::Cursor,
    net::{SocketAddr, UdpSocket},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
};

use pipewire::{
    context::ContextRc,
    core::CoreRc,
    keys,
    main_loop::MainLoopRc,
    metadata::{Metadata, MetadataListener},
    properties::properties,
    registry::RegistryRc,
    spa::{
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{Object, Pod, Value, serialize::PodSerializer},
        sys as spa_sys,
        utils::Direction,
    },
    stream::{StreamFlags, StreamListener, StreamRc},
    types::ObjectType,
};

use crate::{
    net::{
        playout::{CHANNELS, Playout, RATE},
        secure::Channel,
        wire::{AUDIO, Reader},
    },
    serve::send_sealed,
};

/// 5 ms, the shortest Opus has that sounds as it should at this rate.
const PACKET: usize = 240;
const GRAPH_CYCLE: usize = 256;
/// Samples kept for an encoder running late; sound older than a quarter of a
/// second is of no use to anyone listening.
const MOST_HELD: usize = RATE * CHANNELS / 4;
const BITRATE: i32 = 160_000;
const SINK: &str = "meridian-stream";
const CONFIGURED_SINK: &str = "default.configured.audio.sink";
const MOST_ENCODED: usize = 600;
/// A frame of samples, in bytes.
const STRIDE: i32 = 8;
/// Packets made up for when none came, before what comes after is simply next.
const MOST_MADE_UP: u32 = 4;

#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    #[error("cannot reach PipeWire: {0}")]
    PipeWire(#[from] pipewire::Error),
    #[error("cannot use Opus: {0}")]
    Opus(#[from] opus::Error),
    #[error("{0}")]
    Thread(#[from] std::io::Error),
}

fn format() -> Vec<u8> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::F32LE);
    info.set_rate(RATE as u32);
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

fn kept_default() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("meridian-stream-default-sink"))
}

/// A packet of sound on its way, with the one before for a loss to be made up
/// from: losses on a home network mostly come one at a time.
pub fn datagram(number: u32, last: &[u8], packet: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 4 + 2 + last.len() + packet.len());
    out.push(AUDIO);
    out.extend_from_slice(&number.to_le_bytes());
    out.extend_from_slice(&(last.len() as u16).to_le_bytes());
    out.extend_from_slice(last);
    out.extend_from_slice(packet);
    out
}

fn read_datagram(plain: &[u8]) -> Option<(u32, &[u8], &[u8])> {
    let mut reader = Reader(plain);
    if reader.u8()? != AUDIO {
        return None;
    }
    let number = reader.u32()?;
    let last = usize::from(reader.u16()?);
    if reader.0.len() < last {
        return None;
    }
    let (before, packet) = reader.0.split_at(last);
    Some((number, before, packet))
}

/// Who the sound goes to.
#[derive(Clone)]
pub struct Listener {
    pub socket: Arc<UdpSocket>,
    pub address: SocketAddr,
    pub channel: Arc<Channel>,
}

/// Stops taking the PC's sound and puts its default back, when dropped.
pub struct Sink {
    stop: pipewire::channel::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Sink {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Sink {
    /// Makes the sink and starts sending what it is given.
    ///
    /// # Errors
    /// When the thread cannot be started.
    pub fn start(listener: Listener) -> Result<Self, SoundError> {
        let (stop, stopping) = pipewire::channel::channel();
        let thread = thread::Builder::new()
            .name("sound".to_owned())
            .spawn(move || {
                if let Err(error) = run_sink(&listener, stopping) {
                    tracing::warn!("the PC's sound stays on the PC: {error}");
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

/// What the graph's thread leaves for the encoder, so that the graph never waits
/// on the encoder or on a socket full of pictures.
struct Heard {
    samples: Mutex<VecDeque<f32>>,
    over: AtomicBool,
}

struct Encoding {
    listener: Listener,
    encoder: opus::Encoder,
    waiting: Vec<f32>,
    number: u32,
    last: Vec<u8>,
    scratch: Vec<u8>,
}

impl Encoding {
    fn run(mut self, heard: &Heard) {
        while !heard.over.load(Ordering::Relaxed) {
            thread::park();
            self.waiting.extend(
                heard
                    .samples
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .drain(..),
            );
            self.send_whole_packets();
        }
    }

    fn send_whole_packets(&mut self) {
        let whole = PACKET * CHANNELS;
        let mut used = 0;
        while self.waiting.len() - used >= whole {
            let mut packet = vec![0; MOST_ENCODED];
            match self
                .encoder
                .encode_float(&self.waiting[used..used + whole], &mut packet)
            {
                Ok(length) => {
                    packet.truncate(length);
                    let plain = datagram(self.number, &self.last, &packet);
                    if let Err(error) = send_sealed(
                        &self.listener.socket,
                        self.listener.address,
                        &self.listener.channel,
                        &plain,
                        &mut self.scratch,
                    ) {
                        tracing::debug!("cannot send sound: {error}");
                    }
                    self.number = self.number.wrapping_add(1);
                    self.last = packet;
                }
                Err(error) => tracing::warn!("cannot encode sound: {error}"),
            }
            used += whole;
        }
        self.waiting.drain(..used);
    }
}

#[derive(Default)]
struct Defaults {
    metadata: Option<(Metadata, MetadataListener)>,
    was: Option<String>,
    ours: bool,
}

impl Defaults {
    fn heard(&mut self, value: Option<&str>) {
        let Some(value) = value else {
            return;
        };
        if value.contains(SINK) {
            self.ours = true;
        } else {
            self.was = Some(value.to_owned());
        }
    }

    fn take(&mut self) {
        if !self.ours {
            if let (Some(path), Some(was)) = (kept_default(), &self.was)
                && let Err(error) = fs::write(&path, was)
            {
                tracing::warn!(
                    "cannot keep the default sink in {}: {error}",
                    path.display()
                );
            }
        } else if self.was.is_none() {
            self.was = kept_default().and_then(|path| fs::read_to_string(path).ok());
        }
        if let Some((metadata, _)) = &self.metadata {
            let value = format!("{{\"name\":\"{SINK}\"}}");
            metadata.set_property(0, CONFIGURED_SINK, Some("Spa:String:JSON"), Some(&value));
        }
    }

    fn give_back(&self) {
        if let Some((metadata, _)) = &self.metadata {
            match &self.was {
                Some(was) => {
                    metadata.set_property(0, CONFIGURED_SINK, Some("Spa:String:JSON"), Some(was));
                }
                None => metadata.set_property(0, CONFIGURED_SINK, None, None),
            }
        }
        if let Some(path) = kept_default() {
            let _ = fs::remove_file(path);
        }
    }
}

fn run_sink(
    listener: &Listener,
    stopping: pipewire::channel::Receiver<()>,
) -> Result<(), SoundError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let defaults = Rc::new(RefCell::new(Defaults::default()));
    let _registry_listener = {
        let bound = registry.clone();
        let defaults = Rc::clone(&defaults);
        registry
            .add_listener_local()
            .global(move |global| {
                let named_default = global
                    .props
                    .as_ref()
                    .and_then(|props| props.get("metadata.name"))
                    == Some("default");
                if global.type_ == ObjectType::Metadata && named_default {
                    adopt_metadata(&bound, global, &defaults);
                }
            })
            .register()
    };
    round_trip(&main_loop, &core)?;
    // A second time, for what the metadata told when it was bound.
    round_trip(&main_loop, &core)?;

    let mut encoder = opus::Encoder::new(
        RATE as u32,
        opus::Channels::Stereo,
        opus::Application::LowDelay,
    )?;
    encoder.set_bitrate(opus::Bitrate::Bits(BITRATE))?;
    let heard = Arc::new(Heard {
        samples: Mutex::new(VecDeque::with_capacity(MOST_HELD)),
        over: AtomicBool::new(false),
    });
    let encoding = Encoding {
        listener: listener.clone(),
        encoder,
        waiting: Vec::new(),
        number: 0,
        last: Vec::new(),
        scratch: Vec::new(),
    };
    let encoder = {
        let heard = Arc::clone(&heard);
        thread::Builder::new()
            .name("sound encoder".to_owned())
            .spawn(move || encoding.run(&heard))?
    };
    let (stream, _listener) = sink_stream(&core, Arc::clone(&heard), encoder.thread().clone())?;
    round_trip(&main_loop, &core)?;
    defaults.borrow_mut().take();

    let quitting = main_loop.clone();
    let _stopping = stopping.attach(main_loop.loop_(), move |()| quitting.quit());
    main_loop.run();

    defaults.borrow().give_back();
    drop(stream);
    heard.over.store(true, Ordering::Relaxed);
    encoder.thread().unpark();
    let _ = encoder.join();
    round_trip(&main_loop, &core)?;
    Ok(())
}

fn adopt_metadata(
    registry: &RegistryRc,
    global: &pipewire::registry::GlobalObject<&pipewire::spa::utils::dict::DictRef>,
    defaults: &Rc<RefCell<Defaults>>,
) {
    let Ok(metadata) = registry.bind::<Metadata, _>(global) else {
        return;
    };
    let told = Rc::clone(defaults);
    let listener = metadata
        .add_listener_local()
        .property(move |_subject, key, _kind, value| {
            if key == Some(CONFIGURED_SINK) {
                told.borrow_mut().heard(value);
            }
            0
        })
        .register();
    defaults.borrow_mut().metadata = Some((metadata, listener));
}

fn round_trip(main_loop: &MainLoopRc, core: &CoreRc) -> Result<(), pipewire::Error> {
    let done = Rc::new(std::cell::Cell::new(false));
    let pending = core.sync(0)?;
    let _listener = {
        let (told, quitting) = (Rc::clone(&done), main_loop.clone());
        core.add_listener_local()
            .done(move |_, seq| {
                if seq == pending {
                    told.set(true);
                    quitting.quit();
                }
            })
            .error(move |_, _, _, message| tracing::warn!("PipeWire says: {message}"))
            .register()
    };
    while !done.get() {
        main_loop.run();
    }
    Ok(())
}

fn sink_stream(
    core: &CoreRc,
    heard: Arc<Heard>,
    encoder: Thread,
) -> Result<(StreamRc, StreamListener<()>), pipewire::Error> {
    let latency = format!("{GRAPH_CYCLE}/{RATE}");
    let stream = StreamRc::new(
        core.clone(),
        SINK,
        properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Capture",
            *keys::MEDIA_CLASS => "Audio/Sink",
            *keys::NODE_NAME => SINK,
            *keys::NODE_DESCRIPTION => "The device showing this PC",
            *keys::APP_NAME => "Meridian",
            *keys::NODE_LATENCY => latency.as_str(),
            "node.want-driver" => "true",
        },
    )?;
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
            let mut held = heard.samples.lock().unwrap_or_else(PoisonError::into_inner);
            for sample in samples {
                if held.len() == MOST_HELD {
                    held.pop_front();
                }
                held.push_back(sample);
            }
            drop(held);
            encoder.unpark();
        })
        .register()?;
    let format = format();
    let format = Pod::from_bytes(&format).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Input,
        None,
        StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [format],
    )?;
    Ok((stream, listener))
}

/// What the client does with the PC's sound as it arrives.
pub struct Speakers {
    decoder: opus::Decoder,
    playout: Arc<Mutex<Playout>>,
    next: Option<u32>,
    stop: pipewire::channel::Sender<()>,
}

impl Drop for Speakers {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Speakers {
    /// Starts playing what it is given.
    ///
    /// # Errors
    /// When Opus or the thread cannot be started.
    pub fn start() -> Result<Self, SoundError> {
        let decoder = opus::Decoder::new(RATE as u32, opus::Channels::Stereo)?;
        let playout = Arc::new(Mutex::new(Playout::default()));
        let (stop, stopping) = pipewire::channel::channel();
        let played = Arc::clone(&playout);
        thread::Builder::new()
            .name("speakers".to_owned())
            .spawn(move || {
                if let Err(error) = run_speakers(played, stopping) {
                    tracing::warn!("the PC's sound does not play here: {error}");
                }
            })?;
        Ok(Self {
            decoder,
            playout,
            next: None,
            stop,
        })
    }

    fn play(&mut self, packet: &[u8]) {
        let mut samples = [0.0; PACKET * CHANNELS];
        match self.decoder.decode_float(packet, &mut samples, false) {
            Ok(frames) => self
                .playout
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(&samples[..frames * CHANNELS]),
            Err(error) => tracing::debug!("cannot decode sound: {error}"),
        }
    }

    /// Takes in a datagram of sound.
    pub fn heard(&mut self, plain: &[u8]) {
        let Some((number, before, packet)) = read_datagram(plain) else {
            return;
        };
        let next = self.next.unwrap_or(number);
        if number < next {
            return;
        }
        let missed = number - next;
        if missed > 0 {
            tracing::debug!(
                missed,
                recoverable = !before.is_empty(),
                "sound was lost on the way"
            );
        }
        if missed == 1 && !before.is_empty() {
            self.play(before);
        } else {
            for _ in 0..missed.min(MOST_MADE_UP) {
                // Told of nothing, it makes up what would most likely have been.
                self.play(&[]);
            }
        }
        self.play(packet);
        self.next = Some(number + 1);
    }
}

fn run_speakers(
    playout: Arc<Mutex<Playout>>,
    stopping: pipewire::channel::Receiver<()>,
) -> Result<(), SoundError> {
    pipewire::init();
    let main_loop = MainLoopRc::new(None)?;
    let context = ContextRc::new(&main_loop, None)?;
    let core = context.connect_rc(None)?;
    let latency = format!("{GRAPH_CYCLE}/{RATE}");
    let stream = StreamRc::new(
        core.clone(),
        "meridian-stream",
        properties! {
            *keys::MEDIA_TYPE => "Audio",
            *keys::MEDIA_CATEGORY => "Playback",
            *keys::MEDIA_ROLE => "Game",
            *keys::MEDIA_NAME => "The PC's sound",
            *keys::APP_NAME => "Meridian",
            *keys::NODE_NAME => "meridian-stream",
            *keys::NODE_LATENCY => latency.as_str(),
        },
    )?;
    // This runs on the graph's real-time thread, where a late answer is a gap
    // heard as a click: reuses a single preallocated buffer.
    let mut samples = vec![0.0f32; PACKET * 8 * CHANNELS];
    let _listener = stream
        .add_local_listener()
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let stride = STRIDE.cast_unsigned() as usize;
            let frames_wanted = match buffer.requested() {
                0 => PACKET,
                requested => usize::try_from(requested).unwrap_or(PACKET),
            };
            let data = &mut buffer.datas_mut()[0];
            let Some(bytes) = data.data() else {
                return;
            };
            // As much as this round of the graph wants: more would sit in the
            // stream ahead of it, and run out what is kept for the network.
            let frames = (bytes.len() / stride).min(frames_wanted).min(PACKET * 8);
            let samples = &mut samples[..frames * CHANNELS];
            playout
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pull(samples);
            for (bytes, sample) in bytes.chunks_exact_mut(size_of::<f32>()).zip(samples.iter()) {
                bytes.copy_from_slice(&sample.to_le_bytes());
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = STRIDE;
            *chunk.size_mut() = (frames * stride) as u32;
        })
        .register()?;
    let format = format();
    let format = Pod::from_bytes(&format).ok_or(pipewire::Error::CreationFailed)?;
    stream.connect(
        Direction::Output,
        None,
        StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [format],
    )?;
    let quitting = main_loop.clone();
    let _stopping = stopping.attach(main_loop.loop_(), move |()| quitting.quit());
    main_loop.run();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_comes_back_as_it_went_with_the_one_before() {
        let plain = datagram(7, &[1, 2], &[3, 4, 5]);
        assert_eq!(
            read_datagram(&plain),
            Some((7, &[1, 2][..], &[3, 4, 5][..]))
        );
        assert_eq!(read_datagram(&plain[..6]), None);
        let cut = datagram(7, &[1, 2, 3], &[]);
        assert_eq!(read_datagram(&cut[..cut.len() - 1]), None);
    }
}
