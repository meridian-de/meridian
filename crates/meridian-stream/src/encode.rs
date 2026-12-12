//! Frames turned into a stream on the GPU, the bits read as soon as each is
//! encoded, with zero extra frame of readback latency.

use std::{
    fs::File,
    io::{self, BufWriter, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use ash::vk;
use meridian_media::{
    Quality,
    convert::Converter,
    cpu::{self, CpuError, Openh264},
    gpu::{Commands, Gpu, GpuError, Imported, Planes, Readable, SyncFile, Timeline},
    h265, nal,
    place::{self, Depth, Matrix, Place, Range},
    video::{self, Rate, VideoEncoder},
};
use wayland_client::protocol::wl_output::Transform;

use crate::{
    EncodeArgs,
    frames::{self, Frame, FrameSource, FramesError},
    net::{recovery::Plan, wire},
};

/// What every stream is coded in. It does not change what colors can be sent,
/// only how they are coded, and every display engine that shows YUV by itself
/// reads this: msm's reads nothing else.
const MATRIX: Matrix = Matrix::Bt601;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Frames(#[from] FramesError),
    #[error(transparent)]
    Encode(#[from] EncodeError),
    #[error("cannot write {0}: {1}")]
    Write(PathBuf, io::Error),
}

/// Any rate does, for finding out what the GPU can do at all.
const MIN_START_FOR_CHECK: u64 = 2_000_000;

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("this machine encodes no codec the other machine decodes")]
    NoCodec,
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error(transparent)]
    Cpu(#[from] CpuError),
    #[error("the compositor told no such image as {0}")]
    NoImage(usize),
}

fn undoing(turn: Transform) -> Transform {
    match turn {
        Transform::_90 => Transform::_270,
        Transform::_270 => Transform::_90,
        other => other,
    }
}

/// What encoding a frame came to.
pub struct Took {
    /// The picture in Annex B, after the parameter sets where it needs them.
    pub stream: Vec<u8>,
    pub key: bool,
    /// Its order since the last picture on its own.
    pub order: u32,
    /// The quantizer it starts from, where its header could be read.
    pub quantizer: Option<i32>,
    /// When the compositor's GPU was done with the frame, as the kernel says.
    pub fenced: Option<Instant>,
    /// When it was converted and copied, and its image free again.
    pub converted: Instant,
    /// When its bits were read.
    pub encoded: Instant,
}

struct Prepared {
    recording: vk::CommandBuffer,
    kept: Option<OwnedFd>,
    waits: Vec<vk::SemaphoreSubmitInfo<'static>>,
}

#[expect(
    clippy::large_enum_variant,
    reason = "one encoder lives per active stream"
)]
enum Backend {
    Gpu {
        converted: Timeline,
        frames: u64,
        encoder: VideoEncoder,
        sets: Option<(h265::Pps, h265::Sps)>,
    },
    Cpu {
        readable: Readable,
        encoder: Openh264,
        order: u32,
    },
}

pub struct Encoder {
    gpu: Rc<Gpu>,
    images: Vec<Imported>,
    place: Place,
    converter: Converter,
    commands: Commands,
    fence: SyncFile,
    backend: Backend,
}

/// What an encoder is asked to do with its images.
#[derive(Debug, Clone, Copy)]
pub struct Asked {
    /// Bitmask of codecs the peer decodes (`wire::CODEC_*`).
    pub codecs: u32,
    /// Most pictures a second.
    pub pictures: u32,
    /// How the panel it is for is turned.
    pub turn: Transform,
    pub rate: Rate,
    /// Pictures kept to predict from.
    pub kept: usize,
    /// Limited, as some display engines show nothing else on a plane.
    pub range: Range,
    /// Coded at the encoder's best quality level, else at its quickest.
    /// Better pictures in the same bits for more time each: on RADV's VCN 2,
    /// scrolled text in under half the bits for about a tenth more time a
    /// picture, 0.3 ms at 1440x900 and 1.2 ms at 2880x1800.
    pub sharper: bool,
}

/// The highest level there is, which the encoder holds to the highest the GPU
/// has.
const BEST_LEVEL: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct FrameGeometry {
    from_panel: Transform,
    size: (u32, u32),
    picture: (u32, u32),
    range: Range,
}

impl Encoder {
    /// An encoder of `images` on the GPU numbered `device`, falling back from
    /// Vulkan Video H.265 to Vulkan Video H.264 to openh264 on the CPU within
    /// `asked.codecs`.
    ///
    /// # Errors
    /// When the GPU does not take the images, or no accepted codec encodes at
    /// their size.
    pub fn new(device: u64, images: &[Planes], asked: Asked) -> Result<Self, EncodeError> {
        let first = images.first().ok_or(EncodeError::NoImage(0))?;
        let size = (first.width, first.height);
        // A picture coded in the panel's rows takes each upright pixel from
        // where the panel's transform moves it.
        let from_panel = undoing(asked.turn);
        let turned = place::upright_size(from_panel, size);
        // Even, as NV12 is.
        let picture = (turned.0 & !1, turned.1 & !1);
        let gpu = meridian_realtime::capabilities::with_sys_nice(|| Gpu::open_high(device))?;
        let imported = images
            .iter()
            .map(|image| Imported::new(&gpu, image))
            .collect::<Result<_, _>>()?;
        let settings = video::Settings {
            quality: Quality::Standard,
            pictures: asked.pictures,
            matrix: MATRIX,
            range: asked.range,
            depth: Depth::Eight,
            rate: asked.rate,
            kept: asked.kept,
            quality_level: if asked.sharper { BEST_LEVEL } else { 0 },
        };
        let geometry = FrameGeometry {
            from_panel,
            size,
            picture,
            range: asked.range,
        };
        let mut gpu_error = None;
        for (bit, codec) in [
            (wire::CODEC_H265, nal::Codec::H265),
            (wire::CODEC_H264, nal::Codec::H264),
        ] {
            if asked.codecs & bit == 0 {
                continue;
            }
            match VideoEncoder::new_codec(&gpu, codec, picture, settings) {
                Ok(encoder) => return Self::with_gpu(gpu, imported, geometry, encoder),
                Err(error) => {
                    tracing::info!("not encoding {codec:?} on the GPU: {error}");
                    gpu_error = Some(error);
                }
            }
        }
        if asked.codecs & wire::CODEC_H264 != 0 {
            return Self::with_cpu(gpu, imported, geometry, asked);
        }
        Err(gpu_error.map_or(EncodeError::NoCodec, EncodeError::Gpu))
    }

    fn with_gpu(
        gpu: Rc<Gpu>,
        images: Vec<Imported>,
        geometry: FrameGeometry,
        encoder: VideoEncoder,
    ) -> Result<Self, EncodeError> {
        tracing::info!(
            "encoding {:?} on the GPU at {:?}, quality level {} of {}",
            encoder.codec,
            geometry.picture,
            encoder.quality_level(),
            encoder.quality_levels(),
        );
        let mut sets = nal::ParameterSets::default();
        sets.hear(nal::Codec::H265, &encoder.parameter_sets());
        let sets = sets
            .pps
            .as_deref()
            .zip(sets.sps.as_deref())
            .filter(|_| encoder.codec == nal::Codec::H265)
            .and_then(|(pps, sps)| Some((h265::parse_pps(pps).ok()?, h265::parse_sps(sps).ok()?)));
        let mut converter = Converter::new(&gpu, encoder.coded, encoder.depth)?;
        if let Some(map) = encoder.delta_map() {
            converter.work_out_deltas(map)?;
        }
        let depth = encoder.depth;
        Ok(Self {
            place: place::place(geometry.from_panel, geometry.size, None, geometry.picture)
                .by(MATRIX)
                .in_range(geometry.range, depth),
            converter,
            commands: Commands::new(&gpu, gpu.family)?,
            fence: SyncFile::new(&gpu)?,
            images,
            backend: Backend::Gpu {
                converted: Timeline::new(&gpu)?,
                frames: 0,
                encoder,
                sets,
            },
            gpu,
        })
    }

    fn with_cpu(
        gpu: Rc<Gpu>,
        images: Vec<Imported>,
        geometry: FrameGeometry,
        asked: Asked,
    ) -> Result<Self, EncodeError> {
        let bits = match asked.rate {
            Rate::Bits(bits) => bits,
            Rate::Constant => MIN_START_FOR_CHECK,
        };
        let encoder = Openh264::new_bitrate(geometry.picture, bits, asked.pictures)?;
        let coded = (
            geometry.picture.0.next_multiple_of(16),
            geometry.picture.1.next_multiple_of(16),
        );
        let converter = Converter::new(&gpu, coded, Depth::Eight)?;
        let readable = Readable::new(
            &gpu,
            (coded.0 * coded.1 * 3 / 2) as usize,
            vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        tracing::info!(
            "encoding H.264 on the CPU through openh264 at {:?}",
            geometry.picture
        );
        Ok(Self {
            place: place::place(geometry.from_panel, geometry.size, None, geometry.picture)
                .by(MATRIX)
                .in_range(geometry.range, Depth::Eight),
            converter,
            commands: Commands::new(&gpu, gpu.family)?,
            fence: SyncFile::new(&gpu)?,
            images,
            backend: Backend::Cpu {
                readable,
                encoder,
                order: 0,
            },
            gpu,
        })
    }

    /// Whether this machine encodes one of `codecs` as large as a display of
    /// `size` turned by `turn`.
    ///
    /// # Errors
    /// When it does not, saying why.
    pub fn check(
        device: u64,
        size: (u32, u32),
        turn: Transform,
        pictures: u32,
        codecs: u32,
    ) -> Result<(), EncodeError> {
        let turned = place::upright_size(undoing(turn), size);
        let picture = (turned.0 & !1, turned.1 & !1);
        let gpu = Gpu::open(device)?;
        let settings = video::Settings {
            quality: Quality::Standard,
            pictures,
            matrix: MATRIX,
            range: Range::Limited,
            depth: Depth::Eight,
            rate: Rate::Bits(MIN_START_FOR_CHECK),
            kept: 1,
            quality_level: 0,
        };
        let mut last_error = None;
        for (bit, codec) in [
            (wire::CODEC_H265, nal::Codec::H265),
            (wire::CODEC_H264, nal::Codec::H264),
        ] {
            if codecs & bit == 0 {
                continue;
            }
            match VideoEncoder::new_codec(&gpu, codec, picture, settings) {
                Ok(_) => return Ok(()),
                Err(error) => last_error = Some(error),
            }
        }
        if codecs & wire::CODEC_H264 != 0 && cpu::available() {
            let (mw, mh) = cpu::LARGEST;
            if (picture.0 <= mw && picture.1 <= mh) || (picture.1 <= mw && picture.0 <= mh) {
                return Ok(());
            }
            return Err(EncodeError::Gpu(GpuError::TooLarge(picture)));
        }
        Err(last_error.map_or(EncodeError::NoCodec, EncodeError::Gpu))
    }

    /// The largest picture this machine encodes for `codecs`, where it encodes
    /// any.
    pub fn largest(device: u64, codecs: u32) -> Option<(u32, u32)> {
        if let Ok(gpu) = Gpu::open(device)
            && let Some(encoding) = &gpu.encoding
            && ((codecs & wire::CODEC_H265 != 0 && encoding.h265)
                || (codecs & wire::CODEC_H264 != 0 && encoding.h264))
            && let Some(size) = video::largest(&gpu)
        {
            return Some(size);
        }
        (codecs & wire::CODEC_H264 != 0 && cpu::available()).then_some(cpu::LARGEST)
    }

    /// How large the pictures are.
    pub fn picture(&self) -> (u32, u32) {
        (self.place.size[0], self.place.size[1])
    }

    /// The codec it came to.
    pub fn codec(&self) -> nal::Codec {
        match &self.backend {
            Backend::Gpu { encoder, .. } => encoder.codec,
            Backend::Cpu { .. } => nal::Codec::H264,
        }
    }

    /// Whether its sharper and faster pictures differ.
    pub fn has_qualities(&self) -> bool {
        match &self.backend {
            Backend::Gpu { encoder, .. } => encoder.quality_levels() > 1,
            Backend::Cpu { .. } => false,
        }
    }

    pub fn set_rate(&mut self, bits: u64) {
        match &mut self.backend {
            Backend::Gpu { encoder, .. } => encoder.set_rate(bits),
            Backend::Cpu { encoder, .. } => encoder.set_rate(bits),
        }
    }

    /// The finest quantizer rate control may choose.
    pub fn finest_quantizer(&self) -> i32 {
        match &self.backend {
            Backend::Gpu { encoder, .. } => encoder.finest_qp(),
            Backend::Cpu { .. } => 12,
        }
    }

    fn quantizer_of(sets: Option<&(h265::Pps, h265::Sps)>, stream: &[u8]) -> Option<i32> {
        let (pps, sps) = sets?;
        let slice =
            nal::units(stream).find(|unit| h265::nal_type(unit).is_some_and(h265::is_slice))?;
        h265::slice_quantizer(slice, pps, sps)
    }

    /// Encodes the frame in image `index` once `fence` signals, shown at
    /// `at`, and waits for its bits; predicted as `plan` says, or else from
    /// the picture before. `converted` is called as soon as the image is free
    /// again.
    ///
    /// # Errors
    /// When the GPU or CPU encoder fails.
    pub fn encode(
        &mut self,
        index: usize,
        fence: Option<OwnedFd>,
        at: Duration,
        plan: Option<&Plan>,
        converted: impl FnOnce(),
    ) -> Result<Took, EncodeError> {
        let Prepared {
            recording,
            kept,
            waits,
        } = self.begin_convert(index, fence)?;
        match &mut self.backend {
            Backend::Gpu {
                converted: timeline,
                frames,
                encoder,
                sets,
            } => {
                #[expect(unsafe_code, reason = "submits Vulkan copy and encode commands")]
                // SAFETY: `recording` is active on `self.gpu`'s family, all handles
                // belong to `self.gpu`, and prior encode flights finished via `encoder.finish()`.
                let order = unsafe {
                    self.converter.copy_to_image(
                        recording,
                        encoder.source(),
                        vk::ImageLayout::VIDEO_ENCODE_SRC_KHR,
                        vk::PipelineStageFlags2::NONE,
                        vk::AccessFlags2::NONE,
                    );
                    if let Some(deltas) = self.converter.deltas() {
                        encoder.record_deltas(recording, deltas.buffer);
                    }
                    *frames += 1;
                    self.commands.run(
                        self.gpu.queue,
                        &waits,
                        &[timeline.at(*frames, vk::PipelineStageFlags2::ALL_COMMANDS)],
                    )?;
                    let ready = timeline.at(*frames, vk::PipelineStageFlags2::VIDEO_ENCODE_KHR);
                    match plan {
                        Some(plan) => encoder.encode_from(ready, plan.from, &plan.keep, at)?,
                        None => encoder.encode_from_last(ready, at)?,
                    }
                };
                let key = order == 0;
                let (converted_at, fenced) =
                    Self::wait_converted(&mut self.commands, kept, converted)?;
                let mut stream = if key {
                    encoder.parameter_sets()
                } else {
                    Vec::new()
                };
                for (_, encoded) in encoder.finish()? {
                    nal::annex_b_into(&encoded.sample, &mut stream);
                }
                Ok(Took {
                    quantizer: Self::quantizer_of(sets.as_ref(), &stream),
                    stream,
                    key,
                    order,
                    fenced,
                    converted: converted_at,
                    encoded: Instant::now(),
                })
            }
            Backend::Cpu {
                readable,
                encoder,
                order,
            } => {
                #[expect(unsafe_code, reason = "submits Vulkan copy and reads mapped buffer")]
                // SAFETY: `recording` is active on `self.gpu`'s family and `readable`
                // belongs to `self.gpu`; `self.commands.wait()` finishes before readback.
                unsafe {
                    self.converter.copy_to_buffer(recording, readable.buffer);
                    self.commands.run(self.gpu.queue, &waits, &[])?;
                }
                let (converted_at, fenced) =
                    Self::wait_converted(&mut self.commands, kept, converted)?;
                let coded = self.converter.coded;
                let force_key = plan.is_some_and(|plan| plan.from.is_none());
                #[expect(unsafe_code, reason = "reads GPU buffer after commands.wait()")]
                // SAFETY: `self.commands.wait()` completed above with no GPU write in flight.
                let raw = unsafe { readable.bytes() };
                let (stream, key, current_order) =
                    Self::encode_cpu_frame(encoder, order, raw, coded, at, force_key)?;
                Ok(Took {
                    quantizer: None,
                    stream,
                    key,
                    order: current_order,
                    fenced,
                    converted: converted_at,
                    encoded: Instant::now(),
                })
            }
        }
    }

    fn begin_convert(
        &mut self,
        index: usize,
        fence: Option<OwnedFd>,
    ) -> Result<Prepared, EncodeError> {
        let imported = self.images.get(index).ok_or(EncodeError::NoImage(index))?;
        #[expect(
            unsafe_code,
            reason = "records Vulkan conversion, sync, and encode commands"
        )]
        // SAFETY: previous run completed via `self.commands.wait()`, `imported`
        // and `self.converter` belong to `self.gpu`, and `fence` is a valid sync_file.
        unsafe {
            let recording = self.commands.begin().map_err(EncodeError::Gpu)?;
            self.converter
                .record(recording, (imported.image(), imported.view()), &self.place)?;
            let kept = fence
                .as_ref()
                .and_then(|fence| fence.as_fd().try_clone_to_owned().ok());
            let waited = fence.map(|fence| self.fence.take(fence)).transpose()?;
            let waits: Vec<_> = waited.into_iter().collect();
            Ok(Prepared {
                recording,
                kept,
                waits,
            })
        }
    }

    fn wait_converted(
        commands: &mut Commands,
        kept: Option<OwnedFd>,
        converted: impl FnOnce(),
    ) -> Result<(Instant, Option<Instant>), EncodeError> {
        commands.wait()?;
        let converted_at = Instant::now();
        converted();
        let fenced = kept.and_then(|fence| meridian_vulkan::signalled_at(fence.as_fd()));
        Ok((converted_at, fenced))
    }

    fn encode_cpu_frame(
        encoder: &mut Openh264,
        order: &mut u32,
        raw: &[u8],
        coded: (u32, u32),
        at: Duration,
        force_key: bool,
    ) -> Result<(Vec<u8>, bool, u32), EncodeError> {
        let (stream, key) =
            encoder.encode_annex_b(raw, coded.0 as usize, coded.1 as usize, at, force_key)?;
        let current_order = if key {
            *order = 0;
            0
        } else {
            *order = order.wrapping_add(1);
            *order
        };
        Ok((stream, key, current_order))
    }
}

struct Written {
    stream: BufWriter<File>,
    stream_path: PathBuf,
    log: Option<(BufWriter<File>, PathBuf)>,
}

impl Written {
    fn open(path: &Path, log: Option<&Path>) -> Result<Self, RunError> {
        let create = |path: &Path| {
            File::options()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(path)
                .map(BufWriter::new)
                .map_err(|error| RunError::Write(path.to_owned(), error))
        };
        Ok(Self {
            stream: create(path)?,
            stream_path: path.to_owned(),
            log: log
                .map(|path| Ok::<_, RunError>((create(path)?, path.to_owned())))
                .transpose()?,
        })
    }

    fn frame(&mut self, frame: &Frame, dropped: u32, took: &Took) -> Result<(), RunError> {
        self.stream
            .write_all(&took.stream)
            .and_then(|()| self.stream.flush())
            .map_err(|error| RunError::Write(self.stream_path.clone(), error))?;
        if let Some((log, path)) = &mut self.log {
            let ms = |at: Instant| at.saturating_duration_since(frame.told).as_secs_f64() * 1000.0;
            let fenced = took
                .fenced
                .map_or_else(|| "-".to_owned(), |at| format!("{:.3}", ms(at)));
            writeln!(
                log,
                "frame serial={} shown={:.3} fenced={fenced} converted={:.3} encoded={:.3} bytes={} key={} dropped={dropped}",
                frame.serial,
                frame.shown_after_told.as_secs_f64() * 1000.0,
                ms(took.converted),
                ms(took.encoded),
                took.stream.len(),
                u8::from(took.key),
            )
            .and_then(|()| log.flush())
            .map_err(|error| RunError::Write(path.clone(), error))?;
        }
        Ok(())
    }
}

/// Encodes the display `args` names until told to stop.
///
/// # Errors
/// When the display gives no frames, the GPU fails or the stream cannot be
/// written.
pub fn run(cli: &EncodeArgs) -> Result<(), RunError> {
    let mut source = FrameSource::open(&cli.output)?;
    let mut written = Written::open(&cli.path, cli.log.as_deref())?;
    let mut encoder: Option<Encoder> = None;
    let mut images_told = false;
    let stdin = io::stdin();
    loop {
        for event in source.take_events() {
            match event {
                frames::Event::Images => {
                    images_told = true;
                    encoder = Some(Encoder::new(
                        source.device()?,
                        source.images(),
                        Asked {
                            codecs: wire::CODEC_H265 | wire::CODEC_H264,
                            pictures: cli.rate,
                            turn: cli.turn,
                            rate: Rate::Constant,
                            kept: 1,
                            range: Range::Limited,
                            sharper: true,
                        },
                    )?);
                }
                frames::Event::Reset => encoder = None,
                frames::Event::PointerHeld(_) => {}
                frames::Event::Stopped if images_told => return Ok(()),
                frames::Event::Stopped => {
                    return Err(FramesError::Refused(cli.output.clone()).into());
                }
            }
        }
        let mut frames = source.take_frames();
        let newest = frames.pop();
        let dropped = u32::try_from(frames.len()).unwrap_or(u32::MAX);
        for older in frames {
            source.release(older.serial);
        }
        if let Some(mut frame) = newest {
            match &mut encoder {
                Some(encoder) => {
                    let serial = frame.serial;
                    let fence = frame.fence.take();
                    let took = encoder.encode(frame.image, fence, frame.shown, None, || {
                        source.release(serial);
                    })?;
                    written.frame(&frame, dropped, &took)?;
                }
                None => source.release(frame.serial),
            }
            continue;
        }
        // Either a line came, or it closed, which is all it is there for.
        if source.wait(stdin.as_fd(), None)? {
            return Ok(());
        }
    }
}
