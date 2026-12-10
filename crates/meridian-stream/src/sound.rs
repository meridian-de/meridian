//! All the PC's sound, played on the client: a sink of the stream's own made the
//! default while the stream lasts, for what plays to move to it and its speakers
//! to go quiet, encoded a short packet at a time. Its volume is the client's,
//! told both ways and applied there alone.

#![expect(
    unsafe_code,
    reason = "a stream's properties are set through libpipewire"
)]

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    fs,
    io::Cursor,
    net::{SocketAddr, UdpSocket},
    os::fd::OwnedFd,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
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
        param::ParamType,
        param::audio::{AudioFormat, AudioInfoRaw, MAX_CHANNELS},
        pod::{
            Object, Pod, Property, PropertyFlags, Value, ValueArray, deserialize::PodDeserializer,
            serialize::PodSerializer,
        },
        sys as spa_sys,
        utils::Direction,
    },
    stream::{Stream, StreamFlags, StreamListener, StreamRc},
    types::ObjectType,
};

use crate::{
    net::{
        Carries,
        playout::{CHANNELS, Playout, RATE},
        secure::Channel,
        wire::{AUDIO, Level, Reader},
    },
    serve::send_sealed,
};

/// 5 ms, the shortest Opus has that sounds as it should at this rate.
const PACKET: usize = 240;
const GRAPH_CYCLE: usize = 256;
/// Samples kept for an encoder running late; sound older than a quarter of a
/// second is of no use to anyone listening.
const MAX_HELD: usize = RATE * CHANNELS / 4;
const BITRATE: i32 = 160_000;
const SINK: &str = "meridian-stream";
const CONFIGURED_SINK: &str = "default.configured.audio.sink";
const MAX_ENCODED: usize = 600;
/// A frame of samples, in bytes.
const STRIDE: i32 = 8;
/// Packets made up for when none came, before what comes after is simply next.
const MAX_MADE_UP: u32 = 4;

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
    /// Set while the client does not show the stream, and hears nothing of it.
    pub away: Arc<AtomicBool>,
}

/// Stops taking the PC's sound and puts its default back, when dropped.
pub struct Sink {
    told: pipewire::channel::Sender<ToSink>,
    thread: Option<thread::JoinHandle<()>>,
}

enum ToSink {
    Level(Level),
    Stop,
}

impl Drop for Sink {
    fn drop(&mut self) {
        let _ = self.told.send(ToSink::Stop);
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
    /// Its volume as set at the PC goes to `levels`, waking `wake`.
    pub fn start(
        listener: Listener,
        levels: Sender<Level>,
        wake: OwnedFd,
    ) -> Result<Self, SoundError> {
        let (told, telling) = pipewire::channel::channel();
        let thread = thread::Builder::new()
            .name("sound".to_owned())
            .spawn(move || {
                let level = Rc::new(SinkLevel {
                    levels,
                    wake,
                    known: Cell::new(None),
                });
                if let Err(error) = run_sink(&listener, telling, level) {
                    tracing::warn!("the PC's sound stays on the PC: {error}");
                }
            })?;
        Ok(Self {
            told,
            thread: Some(thread),
        })
    }

    /// The client's volume was set there.
    pub fn set_level(&self, level: Level) {
        let _ = self.told.send(ToSink::Level(level));
    }
}

/// The sink's volume, which is the client's: reported here for the PC's controls
/// to show and set, and applied by the client alone, so it is not applied twice.
struct SinkLevel {
    levels: Sender<Level>,
    wake: OwnedFd,
    known: Cell<Option<Level>>,
}

impl SinkLevel {
    fn props_changed(&self, stream: &Stream, param: &Pod) {
        // A client that never tells its volume does not follow the PC's either,
        // which the sink then applies as any other.
        let (Some(reported), Some(known)) = (reported(param), self.known.get()) else {
            return;
        };
        set_props(stream, &reported.props);
        let level = Level {
            volume: reported.volume.unwrap_or(known.volume),
            muted: reported.muted.unwrap_or(known.muted),
        };
        if !same_level(known, level) {
            self.known.set(Some(level));
            if self.levels.send(level).is_ok() {
                let _ = rustix::io::write(&self.wake, &1_u64.to_ne_bytes());
            }
        }
    }

    fn set_by_client(&self, stream: &Stream, level: Level) {
        self.known.set(Some(level));
        let linear = level.volume.powi(3);
        set_props(
            stream,
            &props(vec![
                (
                    spa_sys::SPA_PROP_channelVolumes,
                    volumes(vec![linear; CHANNELS]),
                ),
                (spa_sys::SPA_PROP_mute, Value::Bool(level.muted)),
                (spa_sys::SPA_PROP_softVolumes, volumes(vec![1.0; CHANNELS])),
                (spa_sys::SPA_PROP_softMute, Value::Bool(false)),
            ]),
        );
    }
}

const SAME_VOLUME: f32 = 0.005;

fn same_level(one: Level, other: Level) -> bool {
    one.muted == other.muted && (one.volume - other.volume).abs() < SAME_VOLUME
}

fn volumes(linear: Vec<f32>) -> Value {
    Value::ValueArray(ValueArray::Float(linear))
}

fn props(properties: Vec<(u32, Value)>) -> Vec<u8> {
    let object = Value::Object(Object {
        type_: spa_sys::SPA_TYPE_OBJECT_Props,
        id: spa_sys::SPA_PARAM_Props,
        properties: properties
            .into_iter()
            .map(|(key, value)| Property {
                key,
                flags: PropertyFlags::empty(),
                value,
            })
            .collect(),
    });
    PodSerializer::serialize(Cursor::new(Vec::new()), &object)
        .map(|(bytes, _)| bytes.into_inner())
        .unwrap_or_default()
}

#[derive(Debug, PartialEq)]
struct Reported {
    props: Vec<u8>,
    volume: Option<f32>,
    muted: Option<bool>,
}

fn reported(param: &Pod) -> Option<Reported> {
    let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(param.as_bytes())
    else {
        return None;
    };
    if object.type_ != spa_sys::SPA_TYPE_OBJECT_Props {
        return None;
    }
    let mut linear: Option<Vec<f32>> = None;
    let mut muted = None;
    let mut kept = Vec::new();
    for property in object.properties {
        match (property.key, &property.value) {
            (spa_sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(channels))) => {
                linear = Some(channels.clone());
            }
            (spa_sys::SPA_PROP_mute, Value::Bool(mute)) => muted = Some(*mute),
            (spa_sys::SPA_PROP_softVolumes | spa_sys::SPA_PROP_softMute, _) => continue,
            _ => {}
        }
        kept.push((property.key, property.value));
    }
    let linear = linear.filter(|channels| !channels.is_empty());
    if linear.is_none() && muted.is_none() {
        return None;
    }
    let channels = linear.as_ref().map_or(CHANNELS, Vec::len);
    kept.push((spa_sys::SPA_PROP_softVolumes, volumes(vec![1.0; channels])));
    kept.push((spa_sys::SPA_PROP_softMute, Value::Bool(false)));
    let volume = linear.map(|channels| {
        let count = channels.len() as f32;
        (channels.iter().sum::<f32>() / count).max(0.0).cbrt()
    });
    Some(Reported {
        props: props(kept),
        volume,
        muted,
    })
}

fn set_props(stream: &Stream, props: &[u8]) {
    let Some(pod) = Pod::from_bytes(props) else {
        return;
    };
    // SAFETY: both pointers are valid for the call, which copies the pod.
    unsafe {
        pipewire::sys::pw_stream_set_param(
            stream.as_raw_ptr(),
            ParamType::Props.as_raw(),
            pod.as_raw_ptr(),
        );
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
        while !heard.over.load(Ordering::Acquire) {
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
            if self.listener.away.load(Ordering::Relaxed) {
                used += whole;
                continue;
            }
            let mut packet = vec![0; MAX_ENCODED];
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
                        Carries::Urgent,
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
    telling: pipewire::channel::Receiver<ToSink>,
    level: Rc<SinkLevel>,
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
        samples: Mutex::new(VecDeque::with_capacity(MAX_HELD)),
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
    let (encoder, (stream, stream_listener)) =
        start_sink_pipeline(encoding, Arc::clone(&heard), |heard, encoder_thread| {
            let attached = sink_stream(&core, heard, encoder_thread, Rc::clone(&level))?;
            round_trip(&main_loop, &core)?;
            Ok(attached)
        })?;
    defaults.borrow_mut().take();

    let (quitting, stream_told) = (main_loop.clone(), stream.clone());
    let _telling = telling.attach(main_loop.loop_(), move |told| match told {
        ToSink::Level(told) => level.set_by_client(&stream_told, told),
        ToSink::Stop => quitting.quit(),
    });
    main_loop.run();

    defaults.borrow().give_back();
    drop(stream_listener);
    drop(stream);
    drop(encoder);
    round_trip(&main_loop, &core)?;
    Ok(())
}

struct EncoderWorker {
    heard: Arc<Heard>,
    thread: Option<thread::JoinHandle<()>>,
}

impl EncoderWorker {
    fn spawn(encoding: Encoding, heard: Arc<Heard>) -> Result<Self, std::io::Error> {
        let worker_heard = Arc::clone(&heard);
        let thread = thread::Builder::new()
            .name("sound encoder".to_owned())
            .spawn(move || encoding.run(&worker_heard))?;
        Ok(Self {
            heard,
            thread: Some(thread),
        })
    }

    fn thread(&self) -> Thread {
        self.thread
            .as_ref()
            .expect("encoder thread stays present until drop")
            .thread()
            .clone()
    }
}

impl Drop for EncoderWorker {
    fn drop(&mut self) {
        self.heard.over.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

fn start_sink_pipeline<T>(
    encoding: Encoding,
    heard: Arc<Heard>,
    attach: impl FnOnce(Arc<Heard>, Thread) -> Result<T, SoundError>,
) -> Result<(EncoderWorker, T), SoundError> {
    let encoder = EncoderWorker::spawn(encoding, Arc::clone(&heard))?;
    let attached = attach(heard, encoder.thread())?;
    Ok((encoder, attached))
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

fn pcm_chunk(bytes: &[u8], offset: u32, size: u32) -> &[u8] {
    let start = (offset as usize).min(bytes.len());
    &bytes[start..start.saturating_add(size as usize).min(bytes.len())]
}

fn sink_stream(
    core: &CoreRc,
    heard: Arc<Heard>,
    encoder: Thread,
    level: Rc<SinkLevel>,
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
        .param_changed(move |stream, (), id, param| {
            if id == ParamType::Props.as_raw()
                && let Some(param) = param
            {
                level.props_changed(stream, param);
            }
        })
        .process(move |stream, ()| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let offset = data.chunk().offset();
            let size = data.chunk().size();
            let Some(bytes) = data.data() else {
                return;
            };
            let samples = pcm_chunk(bytes, offset, size)
                .as_chunks::<{ size_of::<f32>() }>()
                .0
                .iter()
                .map(|&sample| f32::from_le_bytes(sample));
            if let Ok(mut held) = heard.samples.try_lock() {
                for sample in samples {
                    if held.len() == MAX_HELD {
                        held.pop_front();
                    }
                    held.push_back(sample);
                }
                drop(held);
                encoder.unpark();
            }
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
    told: pipewire::channel::Sender<ToSpeakers>,
    resting: Arc<AtomicBool>,
}

enum ToSpeakers {
    Wake,
    Stop,
}

impl Drop for Speakers {
    fn drop(&mut self) {
        let _ = self.told.send(ToSpeakers::Stop);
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
        let resting = Arc::new(AtomicBool::new(false));
        let (told, telling) = pipewire::channel::channel();
        let (played, rests) = (Arc::clone(&playout), Arc::clone(&resting));
        thread::Builder::new()
            .name("speakers".to_owned())
            .spawn(move || {
                if let Err(error) = run_speakers(played, rests, telling) {
                    tracing::warn!("the PC's sound does not play here: {error}");
                }
            })?;
        Ok(Self {
            decoder,
            playout,
            next: None,
            told,
            resting,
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
            for _ in 0..missed.min(MAX_MADE_UP) {
                // Told of nothing, it makes up what would most likely have been.
                self.play(&[]);
            }
        }
        self.play(packet);
        self.next = Some(number + 1);
        if self.resting.swap(false, Ordering::AcqRel) {
            let _ = self.told.send(ToSpeakers::Wake);
        }
    }
}

fn run_speakers(
    playout: Arc<Mutex<Playout>>,
    resting: Arc<AtomicBool>,
    telling: pipewire::channel::Receiver<ToSpeakers>,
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
    let pulled = Arc::clone(&playout);
    let mut draining = false;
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
            let Some(data) = buffer.datas_mut().first_mut() else {
                return;
            };
            let Some(bytes) = data.data() else {
                return;
            };
            // As much as this round of the graph wants: more would sit in the
            // stream ahead of it, and run out what is kept for the network.
            let frames = (bytes.len() / stride).min(frames_wanted).min(PACKET * 8);
            let samples = &mut samples[..frames * CHANNELS];
            let rests = if let Ok(mut playout) = pulled.try_lock() {
                playout.pull(samples);
                playout.rests()
            } else {
                samples.fill(0.0);
                false
            };
            // Fed silence, the stream keeps the graph waking every cycle for
            // nothing; drained, it goes inactive until sound comes again.
            if rests && !draining {
                let _ = stream.flush(true);
            }
            draining = rests;
            for (bytes, sample) in bytes
                .as_chunks_mut::<{ size_of::<f32>() }>()
                .0
                .iter_mut()
                .zip(samples.iter())
            {
                bytes.copy_from_slice(&sample.to_le_bytes());
            }
            let chunk = data.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = STRIDE;
            *chunk.size_mut() = (frames * stride) as u32;
        })
        .drained(move |stream, ()| {
            resting.store(true, Ordering::Release);
            let rests = playout
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .rests();
            if !rests {
                // Sound arrived while draining; stay active instead of
                // dropping buffered audio or pausing.
                resting.store(false, Ordering::Release);
            } else if let Err(error) = stream.set_active(false) {
                tracing::debug!("the speakers cannot rest: {error}");
            }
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
    let woken = stream.clone();
    let _telling = telling.attach(main_loop.loop_(), move |told| match told {
        ToSpeakers::Wake => {
            if let Err(error) = woken.set_active(true) {
                tracing::debug!("the speakers cannot wake: {error}");
            }
        }
        ToSpeakers::Stop => quitting.quit(),
    });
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

    fn reported_by(properties: Vec<(u32, Value)>) -> Option<Reported> {
        let bytes = props(properties);
        reported(Pod::from_bytes(&bytes).expect("a pod"))
    }

    fn set(reported: &Reported) -> Vec<(u32, Value)> {
        let Ok((_, Value::Object(object))) = PodDeserializer::deserialize_any_from(&reported.props)
        else {
            panic!("the properties are an object");
        };
        object
            .properties
            .into_iter()
            .map(|property| (property.key, property.value))
            .collect()
    }

    #[test]
    fn the_pcs_volume_is_reported_and_none_of_it_applied() {
        let reported = reported_by(vec![
            (
                spa_sys::SPA_PROP_channelVolumes,
                volumes(vec![0.125, 0.125]),
            ),
            (spa_sys::SPA_PROP_mute, Value::Bool(true)),
            (spa_sys::SPA_PROP_softVolumes, volumes(vec![0.125, 0.125])),
            (spa_sys::SPA_PROP_softMute, Value::Bool(true)),
        ])
        .expect("a volume");
        assert_eq!(reported.volume, Some(0.5));
        assert_eq!(reported.muted, Some(true));
        assert_eq!(
            set(&reported),
            vec![
                (
                    spa_sys::SPA_PROP_channelVolumes,
                    volumes(vec![0.125, 0.125])
                ),
                (spa_sys::SPA_PROP_mute, Value::Bool(true)),
                (spa_sys::SPA_PROP_softVolumes, volumes(vec![1.0, 1.0])),
                (spa_sys::SPA_PROP_softMute, Value::Bool(false)),
            ]
        );
    }

    #[test]
    fn muting_alone_says_nothing_of_the_volume() {
        let reported =
            reported_by(vec![(spa_sys::SPA_PROP_mute, Value::Bool(true))]).expect("a mute");
        assert_eq!(reported.volume, None);
        assert_eq!(reported.muted, Some(true));
    }

    #[test]
    fn properties_other_than_the_volume_report_none() {
        assert_eq!(
            reported_by(vec![(spa_sys::SPA_PROP_volume, Value::Float(0.5))]),
            None
        );
    }

    fn test_encoding() -> Encoding {
        use crate::net::secure::{SESSION, handshake, new_key};

        let key_a = new_key().expect("initiator key");
        let key_b = new_key().expect("responder key");
        let mut init = handshake(SESSION, &key_a, None, true).expect("initiator handshake");
        let mut resp = handshake(SESSION, &key_b, None, false).expect("responder handshake");
        let (mut msg, mut buf) = (vec![0u8; 1024], vec![0u8; 1024]);
        let n = init.write_message(&[], &mut msg).expect("msg 1");
        resp.read_message(&msg[..n], &mut buf).expect("read 1");
        let n = resp.write_message(&[], &mut msg).expect("msg 2");
        init.read_message(&msg[..n], &mut buf).expect("read 2");
        let n = init.write_message(&[], &mut msg).expect("msg 3");
        resp.read_message(&msg[..n], &mut buf).expect("read 3");
        let channel = Arc::new(Channel::new(init).expect("channel"));
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").expect("udp socket"));
        let address = socket.local_addr().expect("local addr");
        let encoder = opus::Encoder::new(
            RATE as u32,
            opus::Channels::Stereo,
            opus::Application::LowDelay,
        )
        .expect("opus encoder");
        Encoding {
            listener: Listener {
                socket,
                address,
                channel,
                away: Arc::new(AtomicBool::new(true)),
            },
            encoder,
            waiting: Vec::new(),
            number: 0,
            last: Vec::new(),
            scratch: Vec::new(),
        }
    }

    #[test]
    fn encoder_thread_stops_when_sink_startup_fails() {
        let heard = Arc::new(Heard {
            samples: Mutex::new(VecDeque::with_capacity(MAX_HELD)),
            over: AtomicBool::new(false),
        });
        let mut captured = None;
        let outcome = start_sink_pipeline(test_encoding(), Arc::clone(&heard), |_heard, thread| {
            captured = Some(thread);
            Err::<(), _>(SoundError::PipeWire(pipewire::Error::CreationFailed))
        });
        assert!(outcome.is_err());
        let leaked = Arc::strong_count(&heard) > 1;
        if leaked {
            heard.over.store(true, Ordering::Release);
            if let Some(thread) = captured {
                thread.unpark();
            }
        }
        assert!(
            !leaked,
            "sound encoder thread remained alive after sink startup failed"
        );

        let (worker, ()) = start_sink_pipeline(
            test_encoding(),
            Arc::clone(&heard),
            |_heard, _thread| Ok(()),
        )
        .expect("pipeline starts");
        drop(worker);
        assert_eq!(Arc::strong_count(&heard), 1);
    }

    #[test]
    fn pcm_chunk_slices_from_offset_and_clamps_to_buffer() {
        let bytes: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        assert_eq!(pcm_chunk(&bytes, 8, 4), &[8, 9, 10, 11]);
        assert_eq!(pcm_chunk(&bytes, 12, 64), &[12, 13, 14, 15]);
        assert_eq!(pcm_chunk(&bytes, 64, 8), [] as [u8; 0]);
        assert_eq!(pcm_chunk(&bytes, u32::MAX, 16), [] as [u8; 0]);
    }
}
