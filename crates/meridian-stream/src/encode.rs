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
use meridian_video::{
    Quality,
    convert::Converter,
    gpu::{Commands, Gpu, GpuError, Imported, Planes, SyncFile, Timeline},
    h265, nal,
    place::{self, Depth, Matrix, Place, Range},
    video::{self, Rate, VideoEncoder},
};
use wayland_client::protocol::wl_output::Transform;

use crate::{
    EncodeArgs,
    frames::{self, Frame, FrameSource, FramesError},
    net::recovery::Plan,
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
const LEAST_START_FOR_CHECK: u64 = 2_000_000;

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("this GPU encodes only what the other machine does not decode")]
    NoH265,
    #[error(transparent)]
    Gpu(#[from] GpuError),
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

pub struct Encoder {
    gpu: Rc<Gpu>,
    images: Vec<Imported>,
    place: Place,
    converter: Converter,
    commands: Commands,
    converted: Timeline,
    fence: SyncFile,
    frames: u64,
    encoder: VideoEncoder,
    sets: Option<(h265::Pps, h265::Sps)>,
}

/// What an encoder is asked to do with its images.
#[derive(Debug, Clone, Copy)]
pub struct Asked {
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

impl Encoder {
    /// An encoder of `images` on the GPU numbered `device`.
    ///
    /// # Errors
    /// When the GPU does not take the images, or encodes nothing at their
    /// size.
    pub fn new(device: u64, images: &[Planes], asked: Asked) -> Result<Self, EncodeError> {
        let first = images.first().ok_or(EncodeError::NoImage(0))?;
        let size = (first.width, first.height);
        // A picture coded in the panel's rows takes each upright pixel from
        // where the panel's transform moves it.
        let from_panel = undoing(asked.turn);
        let turned = place::upright_size(from_panel, size);
        // Even, as NV12 is.
        let picture = (turned.0 & !1, turned.1 & !1);
        let gpu = Gpu::open(device)?;
        let imported = images
            .iter()
            .map(|image| Imported::new(&gpu, image))
            .collect::<Result<_, _>>()?;
        let encoder = VideoEncoder::new(
            &gpu,
            picture,
            video::Settings {
                quality: Quality::Standard,
                pictures: asked.pictures,
                matrix: MATRIX,
                range: asked.range,
                depth: Depth::Eight,
                rate: asked.rate,
                kept: asked.kept,
                quality_level: if asked.sharper { BEST_LEVEL } else { 0 },
            },
        )?;
        tracing::info!(
            "encoding {:?} on the GPU at {picture:?}, quality level {} of {}",
            encoder.codec,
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
        Ok(Self {
            place: place::place(from_panel, size, None, picture)
                .by(MATRIX)
                .in_range(asked.range, encoder.depth),
            converter,
            commands: Commands::new(&gpu, gpu.family)?,
            converted: Timeline::new(&gpu)?,
            fence: SyncFile::new(&gpu)?,
            frames: 0,
            images: imported,
            encoder,
            sets,
            gpu,
        })
    }

    /// Whether the GPU numbered `device` encodes what the other machine decodes,
    /// as large as a display of `size` turned by `turn`.
    ///
    /// # Errors
    /// When it does not, saying why.
    pub fn check(
        device: u64,
        size: (u32, u32),
        turn: Transform,
        pictures: u32,
    ) -> Result<(), EncodeError> {
        let turned = place::upright_size(undoing(turn), size);
        let gpu = Gpu::open(device)?;
        let encoder = VideoEncoder::new(
            &gpu,
            (turned.0 & !1, turned.1 & !1),
            video::Settings {
                quality: Quality::Standard,
                pictures,
                matrix: MATRIX,
                range: Range::Limited,
                depth: Depth::Eight,
                rate: Rate::Bits(LEAST_START_FOR_CHECK),
                kept: 1,
                quality_level: 0,
            },
        )?;
        if encoder.codec == nal::Codec::H265 {
            Ok(())
        } else {
            Err(EncodeError::NoH265)
        }
    }

    /// The largest picture the GPU numbered `device` encodes, where it
    /// encodes any.
    pub fn largest(device: u64) -> Option<(u32, u32)> {
        video::largest(&*Gpu::open(device).ok()?)
    }

    /// How large the pictures are.
    pub fn picture(&self) -> (u32, u32) {
        (self.place.size[0], self.place.size[1])
    }

    /// The codec it came to.
    pub fn codec(&self) -> nal::Codec {
        self.encoder.codec
    }

    /// Whether its sharper and faster pictures differ.
    pub fn has_qualities(&self) -> bool {
        self.encoder.quality_levels() > 1
    }

    pub fn set_rate(&mut self, bits: u64) {
        self.encoder.set_rate(bits);
    }

    /// The finest quantizer rate control may choose.
    pub fn finest_quantizer(&self) -> i32 {
        self.encoder.finest_qp()
    }

    fn quantizer_of(&self, stream: &[u8]) -> Option<i32> {
        let (pps, sps) = self.sets.as_ref()?;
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
    /// When the GPU fails.
    pub fn encode(
        &mut self,
        index: usize,
        fence: Option<OwnedFd>,
        at: Duration,
        plan: Option<&Plan>,
        converted: impl FnOnce(),
    ) -> Result<Took, EncodeError> {
        let imported = self.images.get(index).ok_or(EncodeError::NoImage(index))?;
        let recording = self.commands.begin().map_err(EncodeError::Gpu)?;
        self.converter
            .record(recording, (imported.image(), imported.view()), &self.place)?;
        self.converter.copy_to_image(
            recording,
            self.encoder.source(),
            vk::ImageLayout::VIDEO_ENCODE_SRC_KHR,
            vk::PipelineStageFlags2::NONE,
            vk::AccessFlags2::NONE,
        );
        if let Some(deltas) = self.converter.deltas() {
            self.encoder.record_deltas(recording, deltas.buffer);
        }
        let kept = fence
            .as_ref()
            .and_then(|fence| fence.as_fd().try_clone_to_owned().ok());
        let waited = fence.map(|fence| self.fence.take(fence)).transpose()?;
        let waits: Vec<_> = waited.into_iter().collect();
        self.frames += 1;
        self.commands.run(
            self.gpu.queue,
            &waits,
            &[self
                .converted
                .at(self.frames, vk::PipelineStageFlags2::ALL_COMMANDS)],
        )?;
        let ready = self
            .converted
            .at(self.frames, vk::PipelineStageFlags2::VIDEO_ENCODE_KHR);
        let order = match plan {
            Some(plan) => self.encoder.encode_from(ready, plan.from, &plan.keep, at)?,
            None => self.encoder.encode_from_last(ready, at)?,
        };
        let key = order == 0;
        self.commands.wait()?;
        let converted_at = Instant::now();
        converted();
        let fenced = kept.and_then(|fence| meridian_vulkan::signalled_at(fence.as_fd()));
        let mut stream = if key {
            self.encoder.parameter_sets()
        } else {
            Vec::new()
        };
        for (_, encoded) in self.encoder.finish()? {
            nal::annex_b_into(&encoded.sample, &mut stream);
        }
        Ok(Took {
            quantizer: self.quantizer_of(&stream),
            stream,
            key,
            order,
            fenced,
            converted: converted_at,
            encoded: Instant::now(),
        })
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
