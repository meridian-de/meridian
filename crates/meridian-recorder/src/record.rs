//! A recording from start to end: a frame always asked of the compositor,
//! which copies one at each refresh the source changed in, sixty a second
//! of them kept by when they were shown, converted and encoded the fastest
//! way the GPU offers, and written as they come.

use std::{
    fs::{File, OpenOptions},
    io::{self, BufWriter, Read},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use ash::vk;
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_output::Transform, wl_shm};

use meridian_media::{
    Encoded, Quality,
    convert::Converter,
    cpu::{self, CpuError, Openh264},
    gpu::{Commands, Gpu, GpuError, Imported, Planes, Readable, Timeline},
    nal::Codec,
    place::{self, Area, Depth, Matrix, Place, Range},
    video::{self, VideoEncoder},
};

use crate::{
    capture::{Capture, CaptureError, CaptureEvent, Constraints, Source},
    mp4::{Audio, Mp4, Video},
    sound::{self, Sound, SoundError},
};

/// A picture decoded on its own comes at least this often, to seek to.
const KEY_INTERVAL: Duration = Duration::from_secs(2);
/// After a frame the compositor could not copy, it is asked again after
/// this long.
const RETRY: Duration = Duration::from_millis(10);
/// How much of a frame's interval a frame may come early by and be kept,
/// so that shown a little before its time, it is not left for the next.
const EARLY: u32 = 8;
/// How long sound waits to be written while the screen stays still.
const SOUND_WAIT: Duration = Duration::from_millis(250);
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error(transparent)]
    Capture(#[from] CaptureError),
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error(transparent)]
    Cpu(#[from] CpuError),
    #[error(transparent)]
    Sound(#[from] SoundError),
    #[error("cannot write {path}: {error}")]
    Write { path: PathBuf, error: io::Error },
    #[error("the GPU buffers cannot be read on the CPU")]
    Unreadable,
}

pub struct Options {
    pub source: Source,
    pub area: Option<Area>,
    pub quality: Quality,
    /// Most frames a second kept.
    pub rate: u32,
    /// Encode on the CPU even where the GPU could.
    pub cpu: bool,
    /// Take in what the default output plays.
    pub system_sound: bool,
    /// Take in what the default input hears.
    pub microphone: bool,
    pub path: PathBuf,
}

struct Buffer {
    proxy: WlBuffer,
    size: (u32, u32),
    memory: Memory,
}

enum Memory {
    Gpu(Imported),
    Shared(File),
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.proxy.destroy();
    }
}

#[expect(
    clippy::large_enum_variant,
    reason = "one is made per recording, and moves no further"
)]
enum Encoding {
    Gpu {
        gpu: Rc<Gpu>,
        converter: Converter,
        commands: Commands,
        converted: Timeline,
        frames: u64,
        encoder: VideoEncoder,
    },
    ReadBack {
        gpu: Rc<Gpu>,
        converter: Converter,
        commands: Commands,
        readable: Readable,
        encoder: Openh264,
    },
    Cpu {
        encoder: Openh264,
        nv12: Vec<u8>,
    },
}

struct Recording {
    options: Options,
    capture: Capture,
    gpu: Option<Rc<Gpu>>,
    buffers: Vec<Buffer>,
    picture: Option<(u32, u32)>,
    encoding: Option<Encoding>,
    mp4: Mp4<BufWriter<File>>,
    sound: Option<Sound>,
    started: Instant,
    started_at: Duration,
    last_key: Option<Duration>,
}

/// Records until standard input closes or a line comes on it, or the
/// source goes away.
///
/// # Errors
/// When the compositor cannot be recorded, or the file written.
pub fn record(options: Options) -> Result<(), RecordError> {
    let started = Instant::now();
    let started_at = monotonic();
    let (capture, constraints) = Capture::open(&options.source)?;
    let gpu = constraints.device.and_then(|device| {
        Gpu::open(device)
            .inspect_err(|error| tracing::warn!("converting on the CPU: {error}"))
            .ok()
    });
    let sound = (options.system_sound || options.microphone)
        .then(|| Sound::start(options.system_sound, options.microphone))
        .transpose()?;
    // What is on the screen is the user's alone.
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&options.path)
        .map_err(|error| RecordError::Write {
            path: options.path.clone(),
            error,
        })?;
    let audio = sound.as_ref().map(|sound| Audio {
        channels: 2,
        pre_skip: sound.pre_skip,
    });
    let mut recording = Recording {
        mp4: Mp4::new(BufWriter::new(file), audio),
        sound,
        options,
        capture,
        gpu,
        buffers: Vec::new(),
        picture: None,
        encoding: None,
        started,
        started_at,
        last_key: None,
    };
    recording.buffers = recording.buffers_for(&constraints)?;
    recording.run()
}

pub fn monotonic() -> Duration {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    Duration::new(
        u64::try_from(now.tv_sec).unwrap_or(0),
        u32::try_from(now.tv_nsec).unwrap_or(0),
    )
}

fn told_to_stop() -> bool {
    let mut byte = [0; 64];
    !matches!(io::stdin().read(&mut byte), Err(error) if error.kind() == io::ErrorKind::Interrupted)
}

impl Recording {
    fn run(mut self) -> Result<(), RecordError> {
        let interval = Duration::from_secs(1) / self.options.rate;
        let mut next = 0;
        let mut copying = None;
        let mut not_before = Instant::now();
        // When the next frame kept is due, by when frames were shown.
        let mut due: Option<Duration> = None;
        loop {
            if copying.is_none() && not_before <= Instant::now() {
                copying = self.ask(&mut next);
            }
            let timeout = copying
                .is_none()
                .then(|| not_before.saturating_duration_since(Instant::now()));
            let timeout = match (timeout, &self.sound) {
                (Some(timeout), Some(_)) => Some(timeout.min(SOUND_WAIT)),
                (None, Some(_)) => Some(SOUND_WAIT),
                (timeout, None) => timeout,
            };
            let heard = self.capture.wait(timeout)?;
            self.write_sound(None)?;
            match heard {
                CaptureEvent::Ready(transform, shown) => {
                    let at = shown.map_or_else(
                        || self.started.elapsed(),
                        |shown| shown.saturating_sub(self.started_at),
                    );
                    let Some(index) = copying.take() else {
                        continue;
                    };
                    // The compositor copies the next frame at its next
                    // refresh while this one is encoded.
                    copying = self.ask(&mut next);
                    if due.is_some_and(|due| at + interval / EARLY < due) {
                        continue;
                    }
                    // Kept on the beat, unless the source was still for a
                    // beat or more.
                    due = Some(match due {
                        Some(due) if at < due + interval => due + interval,
                        _ => at + interval,
                    });
                    self.frame(index, transform, at)?;
                }
                CaptureEvent::Failed => {
                    copying = None;
                    not_before = Instant::now() + RETRY;
                }
                CaptureEvent::Constraints(constraints) => {
                    copying = None;
                    self.buffers.clear();
                    self.buffers = self.buffers_for(&constraints)?;
                    next = 0;
                }
                CaptureEvent::Stopped => break,
                CaptureEvent::Input => {
                    if told_to_stop() {
                        break;
                    }
                }
                CaptureEvent::Nothing => {}
            }
        }
        if let Some(Encoding::Gpu { encoder, .. }) = &mut self.encoding {
            let left = encoder.finish()?;
            self.write_video(left)?;
        }
        if let Some(sound) = self.sound.take() {
            let left = sound.stop();
            self.write_sound(Some(left))?;
        }
        let path = self.options.path.clone();
        self.mp4
            .finish(self.started.elapsed())
            .map(drop)
            .map_err(|error| RecordError::Write { path, error })
    }

    fn encode(
        &mut self,
        index: usize,
        place: &Place,
        picture: (u32, u32),
        at: Duration,
        key: bool,
    ) -> Result<Vec<(Duration, Encoded)>, RecordError> {
        let buffer = &self.buffers[index];
        let buffer_size = buffer.size;
        Ok(match (&mut self.encoding, &buffer.memory) {
            (
                Some(Encoding::Gpu {
                    gpu,
                    converter,
                    commands,
                    converted,
                    frames,
                    encoder,
                }),
                Memory::Gpu(imported),
            ) => {
                let encoded = encoder.make_room()?;
                #[expect(unsafe_code, reason = "records Vulkan conversion and encode commands")]
                // SAFETY: `commands` was awaited on the previous frame, `imported`,
                // `converter`, `converted`, and `encoder` belong to `gpu`, and
                // `commands.wait()` completes before returning.
                unsafe {
                    let recording = commands.begin()?;
                    converter.record(recording, (imported.image(), imported.view()), place)?;
                    converter.copy_to_image(
                        recording,
                        encoder.source(),
                        vk::ImageLayout::VIDEO_ENCODE_SRC_KHR,
                        vk::PipelineStageFlags2::NONE,
                        vk::AccessFlags2::NONE,
                    );
                    *frames += 1;
                    commands.run(
                        gpu.queue,
                        &[],
                        &[converted.at(*frames, vk::PipelineStageFlags2::ALL_COMMANDS)],
                    )?;
                    encoder.encode(
                        converted.at(*frames, vk::PipelineStageFlags2::VIDEO_ENCODE_KHR),
                        key,
                        at,
                    )?;
                }
                // Copied out of the buffer, which the compositor may then
                // copy the frame after into.
                commands.wait()?;
                encoded.into_iter().collect()
            }
            (
                Some(Encoding::ReadBack {
                    gpu,
                    converter,
                    commands,
                    readable,
                    encoder,
                }),
                Memory::Gpu(imported),
            ) => {
                #[expect(
                    unsafe_code,
                    reason = "records Vulkan conversion and reads mapped output"
                )]
                // SAFETY: `commands` is idle, all handles belong to `gpu`, and
                // `readable.bytes()` is read only after `commands.wait()` completes.
                let encoded = unsafe {
                    let recording = commands.begin()?;
                    converter.record(recording, (imported.image(), imported.view()), place)?;
                    converter.copy_to_buffer(recording, readable.buffer);
                    commands.run(gpu.queue, &[], &[])?;
                    commands.wait()?;
                    let coded = converter.coded;
                    encoder.encode(
                        readable.bytes(),
                        coded.0 as usize,
                        coded.1 as usize,
                        at,
                        key,
                    )?
                };
                vec![(at, encoded)]
            }
            (Some(Encoding::Cpu { encoder, nv12 }), Memory::Shared(file)) => {
                let coded = (
                    picture.0.next_multiple_of(16),
                    picture.1.next_multiple_of(16),
                );
                let mut pixels = vec![0; (buffer_size.0 * buffer_size.1 * 4) as usize];
                std::os::unix::fs::FileExt::read_exact_at(file, &mut pixels, 0)
                    .map_err(|_| RecordError::Unreadable)?;
                cpu::convert(&pixels, buffer_size, place, coded, nv12);
                vec![(
                    at,
                    encoder.encode(nv12, coded.0 as usize, coded.1 as usize, at, key)?,
                )]
            }
            _ => return Err(RecordError::Unreadable),
        })
    }

    /// Writes the sound encoded since the last time, or `left` once it
    /// has stopped.
    fn write_sound(&mut self, left: Option<Vec<sound::Packet>>) -> Result<(), RecordError> {
        let packets: Vec<sound::Packet> = match (left, &self.sound) {
            (Some(left), _) => left,
            (None, Some(sound)) => sound.take().collect(),
            (None, None) => return Ok(()),
        };
        for packet in packets {
            let at = packet.at.saturating_sub(self.started_at);
            self.mp4
                .add_audio(at, packet.data, sound::PACKET_SAMPLES as u32)
                .map_err(|error| RecordError::Write {
                    path: self.options.path.clone(),
                    error,
                })?;
        }
        Ok(())
    }

    fn ask(&mut self, next: &mut usize) -> Option<usize> {
        let index = *next;
        let buffer = self.buffers.get(index)?;
        self.capture.capture(&buffer.proxy);
        *next = (index + 1) % self.buffers.len();
        Some(index)
    }

    fn buffers_for(&self, constraints: &Constraints) -> Result<Vec<Buffer>, RecordError> {
        if let Some(gpu) = &self.gpu
            && let Some(buffers) = self.gpu_buffers(gpu, constraints)
        {
            return Ok(buffers);
        }
        let format = [wl_shm::Format::Xrgb8888, wl_shm::Format::Argb8888]
            .into_iter()
            .find(|format| constraints.shm.contains(format))
            .ok_or(CaptureError::NoBuffer)?;
        (0..2)
            .map(|_| {
                let (width, height) = (constraints.width, constraints.height);
                let fd =
                    rustix::fs::memfd_create("meridian-recorder", rustix::fs::MemfdFlags::CLOEXEC)
                        .map_err(|_| CaptureError::NoBuffer)?;
                let file = File::from(fd);
                file.set_len(u64::from(width * height * 4))
                    .map_err(|_| CaptureError::NoBuffer)?;
                let proxy = self
                    .capture
                    .shared_buffer(&file, width, height, format)
                    .ok_or(CaptureError::NoBuffer)?;
                Ok(Buffer {
                    proxy,
                    size: (width, height),
                    memory: Memory::Shared(file),
                })
            })
            .collect()
    }

    fn gpu_buffers(&self, gpu: &Rc<Gpu>, constraints: &Constraints) -> Option<Vec<Buffer>> {
        let device = constraints.device?;
        let (fourcc, modifiers) = [XRGB8888, ARGB8888].into_iter().find_map(|fourcc| {
            let sampled = gpu.sampled_modifiers(fourcc);
            let modifiers: Vec<u64> = constraints
                .dmabuf
                .iter()
                .filter(|(offered, _)| *offered == fourcc)
                .flat_map(|(_, modifiers)| modifiers.iter().copied())
                .filter(|modifier| sampled.contains(modifier))
                .collect();
            (!modifiers.is_empty()).then_some((fourcc, modifiers))
        })?;
        let path = drm::node::dev_path(device, drm::node::NodeType::Render).ok()?;
        let card = File::options().read(true).write(true).open(path).ok()?;
        let allocator = gbm::Device::new(card).ok()?;
        (0..2)
            .map(|_| {
                let object = allocator
                    .create_buffer_object_with_modifiers2::<()>(
                        constraints.width,
                        constraints.height,
                        gbm::Format::try_from(fourcc).ok()?,
                        modifiers.iter().copied().map(gbm::Modifier::from),
                        gbm::BufferObjectFlags::RENDERING,
                    )
                    .inspect_err(|error| tracing::warn!("cannot allocate a frame buffer: {error}"))
                    .ok()?;
                let planes = (0..i32::try_from(object.plane_count()).ok()?)
                    .map(|plane| {
                        Some((
                            object.fd_for_plane(plane).ok()?,
                            object.offset(plane),
                            object.stride_for_plane(plane),
                        ))
                    })
                    .collect::<Option<Vec<_>>>()?;
                let planes = Planes {
                    fourcc,
                    modifier: u64::from(object.modifier()),
                    width: constraints.width,
                    height: constraints.height,
                    planes,
                };
                let imported = Imported::new(gpu, &planes)
                    .inspect_err(|error| tracing::warn!("{error}"))
                    .ok()?;
                let proxy = self.capture.gpu_buffer(&planes)?;
                Some(Buffer {
                    proxy,
                    size: (constraints.width, constraints.height),
                    memory: Memory::Gpu(imported),
                })
            })
            .collect()
    }

    fn picture_for(
        &self,
        transform: Transform,
        buffer: (u32, u32),
        largest: (u32, u32),
    ) -> (u32, u32) {
        let (width, height) = self.options.area.map_or_else(
            || place::upright_size(transform, buffer),
            |area| (area.width.round() as u32, area.height.round() as u32),
        );
        let (largest_width, largest_height) = if width >= height {
            largest
        } else {
            (largest.1, largest.0)
        };
        let scale = (f64::from(largest_width) / f64::from(width))
            .min(f64::from(largest_height) / f64::from(height))
            .min(1.0);
        let even = |length: u32| ((f64::from(length) * scale) as u32 / 2 * 2).max(2);
        (even(width), even(height))
    }

    fn encoding_for(
        &self,
        transform: Transform,
        buffer: (u32, u32),
    ) -> Result<(Encoding, (u32, u32)), RecordError> {
        let gpu = self.gpu.as_ref().filter(|_| {
            self.buffers
                .iter()
                .all(|buffer| matches!(buffer.memory, Memory::Gpu(_)))
        });
        if let Some(gpu) = gpu.filter(|_| !self.options.cpu)
            && let Some(largest) = video::largest(gpu)
        {
            let picture = self.picture_for(transform, buffer, largest);
            let settings = video::Settings {
                quality: self.options.quality,
                pictures: self.options.rate,
                matrix: Matrix::default(),
                range: Range::Limited,
                depth: Depth::Eight,
                rate: video::Rate::Constant,
                kept: 1,
                quality_level: 0,
            };
            match VideoEncoder::new(gpu, picture, settings) {
                Ok(encoder) => {
                    tracing::info!("encoding {:?} on the GPU", encoder.codec);
                    return Ok((
                        Encoding::Gpu {
                            gpu: Rc::clone(gpu),
                            converter: Converter::new(gpu, encoder.coded, encoder.depth)?,
                            commands: Commands::new(gpu, gpu.family)?,
                            converted: Timeline::new(gpu)?,
                            frames: 0,
                            encoder,
                        },
                        picture,
                    ));
                }
                Err(error) => tracing::warn!("encoding on the CPU: {error}"),
            }
        }
        let picture = self.picture_for(transform, buffer, cpu::LARGEST);
        let encoder = Openh264::new(picture, self.options.quality, self.options.rate)?;
        let coded = (
            picture.0.next_multiple_of(16),
            picture.1.next_multiple_of(16),
        );
        if let Some(gpu) = gpu {
            let converter = Converter::new(gpu, coded, Depth::Eight)?;
            let commands = Commands::new(gpu, gpu.family)?;
            let readable = Readable::new(
                gpu,
                (coded.0 * coded.1 * 3 / 2) as usize,
                vk::BufferUsageFlags::TRANSFER_DST,
            )?;
            return Ok((
                Encoding::ReadBack {
                    gpu: Rc::clone(gpu),
                    converter,
                    commands,
                    readable,
                    encoder,
                },
                picture,
            ));
        }
        Ok((
            Encoding::Cpu {
                encoder,
                nv12: vec![0; (coded.0 * coded.1 * 3 / 2) as usize],
            },
            picture,
        ))
    }

    fn frame(
        &mut self,
        index: usize,
        transform: Transform,
        at: Duration,
    ) -> Result<(), RecordError> {
        let Some(buffer) = self.buffers.get(index) else {
            return Ok(());
        };
        let buffer_size = buffer.size;
        let picture = if let Some(picture) = self.picture {
            picture
        } else {
            let (encoding, picture) = self.encoding_for(transform, buffer_size)?;
            self.encoding = Some(encoding);
            self.picture = Some(picture);
            picture
        };
        let place = place::place(transform, buffer_size, self.options.area, picture);
        let key = self
            .last_key
            .is_none_or(|last| at.saturating_sub(last) >= KEY_INTERVAL);
        if key {
            self.last_key = Some(at);
        }
        let encoded = self.encode(index, &place, picture, at, key)?;
        if !self.mp4.has_video()
            && let Some((codec, config)) = match &self.encoding {
                Some(Encoding::Gpu { encoder, .. }) => {
                    encoder.config().map(|config| (encoder.codec, config))
                }
                Some(Encoding::ReadBack { encoder, .. } | Encoding::Cpu { encoder, .. }) => {
                    encoder.config().map(|config| (Codec::H264, config))
                }
                None => None,
            }
        {
            self.mp4.describe_video(Video {
                codec,
                width: picture.0,
                height: picture.1,
                config,
            });
        }
        self.write_video(encoded)
    }

    fn write_video(&mut self, encoded: Vec<(Duration, Encoded)>) -> Result<(), RecordError> {
        for (at, encoded) in encoded {
            self.mp4
                .add_video(at, encoded.sample, encoded.key)
                .map_err(|error| RecordError::Write {
                    path: self.options.path.clone(),
                    error,
                })?;
        }
        Ok(())
    }
}
