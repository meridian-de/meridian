//! Frames turned into a stream on the GPU, the bits read as soon as each is
//! encoded, with zero extra frame of readback latency.

use std::{
    os::fd::{AsFd, OwnedFd},
    rc::Rc,
    time::{Duration, Instant},
};

use ash::vk;
use meridian_video::{
    Quality,
    convert::Converter,
    gpu::{Commands, Gpu, GpuError, Imported, Planes, SyncFile, Timeline},
    nal,
    place::{self, Place},
    video::VideoEncoder,
};
use wayland_client::protocol::wl_output::Transform;

#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error("the compositor told no such image as {0}")]
    NoImage(usize),
}

/// What encoding a frame came to.
pub struct Took {
    /// The picture in Annex B, after the parameter sets where it needs them.
    pub stream: Vec<u8>,
    pub key: bool,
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
    started: bool,
}

impl Encoder {
    /// An encoder of `images`, drawn at most `rate` times a second, on the
    /// GPU numbered `device`.
    ///
    /// # Errors
    /// When the GPU does not take the images, or encodes nothing at their
    /// size.
    pub fn new(device: u64, images: &[Planes], rate: u32) -> Result<Self, EncodeError> {
        let first = images.first().ok_or(EncodeError::NoImage(0))?;
        let size = (first.width, first.height);
        // Even, as NV12 is.
        let picture = (size.0 & !1, size.1 & !1);
        let gpu = Gpu::open(device)?;
        let imported = images
            .iter()
            .map(|image| Imported::new(&gpu, image))
            .collect::<Result<_, _>>()?;
        let encoder = VideoEncoder::new(&gpu, picture, Quality::Standard, rate)?;
        tracing::info!("encoding {:?} on the GPU at {picture:?}", encoder.codec);
        Ok(Self {
            place: place::place(Transform::Normal, size, None, picture),
            converter: Converter::new(&gpu, encoder.coded)?,
            commands: Commands::new(&gpu, gpu.family)?,
            converted: Timeline::new(&gpu)?,
            fence: SyncFile::new(&gpu)?,
            frames: 0,
            images: imported,
            encoder,
            started: false,
            gpu,
        })
    }

    /// Encodes the frame in image `index` once `fence` signals, shown at
    /// `at`, and waits for its bits. `converted` is called as soon as the
    /// image is free again.
    ///
    /// # Errors
    /// When the GPU fails.
    pub fn encode(
        &mut self,
        index: usize,
        fence: Option<OwnedFd>,
        at: Duration,
        converted: impl FnOnce(),
    ) -> Result<Took, EncodeError> {
        let imported = self.images.get(index).ok_or(EncodeError::NoImage(index))?;
        let key = !self.started;
        self.started = true;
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
        self.encoder.encode(
            self.converted
                .at(self.frames, vk::PipelineStageFlags2::VIDEO_ENCODE_KHR),
            key,
            at,
        )?;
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
            stream,
            key,
            fenced,
            converted: converted_at,
            encoded: Instant::now(),
        })
    }
}
