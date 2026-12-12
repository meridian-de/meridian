//! Drawing on the GPU: textures, the runs of commands that fill them, draw
//! into them and read them back, and the fences each run hands out.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    any::Any,
    fmt,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::Arc,
    time::{Duration, Instant},
};

use ash::{khr, vk};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::{
    Access, Called, Commands, Device, Dmabuf, Encoding, Exported, FOURCCS, Format, Host, Image,
    Imported, Mapped, Pass, Pixels, Row, Semaphore, Shader, Timeline, Views, VulkanError,
    color_range, export_sync_file,
    format::planes_of,
    format_of,
    heap::Heap,
    held::{Counted, Held, Holding},
    image::{Released, Spares, Ycbcr, features_for, makes},
    import_sync_file, importable, modifiers,
    pipeline::{Pipelines, Standard},
};

/// What a texture made from an image in memory is for.
const MEMORY_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

/// The DRM modifier of rows one after another, which each plane of such a
/// buffer is in as well.
const LINEAR: u64 = 0;

fn splits(dmabuf: &Dmabuf<'_>) -> bool {
    dmabuf.modifier == LINEAR && dmabuf.planes.len() == 2 && planes_of(dmabuf.fourcc).is_some()
}

/// How a texture is sampled where it is drawn smaller or larger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    Linear,
    Nearest,
}

/// A rectangle of a texture's pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Region {
    pub(crate) fn within(self, (width, height): (u32, u32)) -> Self {
        let x = self.x.min(width);
        let y = self.y.min(height);
        Self {
            x,
            y,
            width: self.width.min(width - x),
            height: self.height.min(height - y),
        }
    }

    fn offset(self) -> vk::Offset3D {
        vk::Offset3D {
            x: self.x.cast_signed(),
            y: self.y.cast_signed(),
            z: 0,
        }
    }

    fn extent(self) -> vk::Extent3D {
        vk::Extent3D {
            width: self.width,
            height: self.height,
            depth: 1,
        }
    }
}

enum Storage {
    Own(Image),
    Shared {
        image: Imported,
    },
    Split {
        format: Format,
        luma: Texture,
        chroma: Texture,
        block: [f32; 8],
    },
    External {
        device: Arc<Device>,
        image: vk::Image,
        views: Views,
        format: Format,
        size: (u32, u32),
        layout: vk::ImageLayout,
        _owner: Arc<dyn Any + Send + Sync>,
    },
}

struct TextureInner {
    storage: Storage,
    y_inverted: bool,
    counted: Counted,
}

/// An image the GPU draws from or into: its own, or a dmabuf shared with a
/// client or the display.
#[derive(Clone)]
pub struct Texture(Arc<TextureInner>);

// Textures are kept with the surfaces they show, which may be handed
// between threads.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Texture>();
};

impl fmt::Debug for Texture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Texture")
            .field("size", &self.size())
            .field("format", &self.format().fourcc)
            .field("shared", &self.is_shared())
            .finish_non_exhaustive()
    }
}

impl Texture {
    pub fn size(&self) -> (u32, u32) {
        match &self.0.storage {
            Storage::Own(image) => image.size,
            Storage::Shared { image, .. } => image.size,
            Storage::Split { luma, .. } => luma.size(),
            Storage::External { size, .. } => *size,
        }
    }

    pub fn format(&self) -> Format {
        match &self.0.storage {
            Storage::Own(image) => image.format,
            Storage::Shared { image, .. } => image.format,
            Storage::Split { format, .. } | Storage::External { format, .. } => *format,
        }
    }

    pub fn y_inverted(&self) -> bool {
        self.0.y_inverted
    }

    pub fn is_shared(&self) -> bool {
        !matches!(self.0.storage, Storage::Own(_))
    }

    pub fn bytes(&self) -> u64 {
        self.0.counted.bytes()
    }

    /// Whether this texture belongs to `device`.
    pub fn on(&self, device: &Arc<Device>) -> bool {
        match &self.0.storage {
            Storage::Own(image) => Arc::ptr_eq(image.device(), device),
            Storage::Shared { image } => Arc::ptr_eq(image.device(), device),
            Storage::Split { luma, chroma, .. } => luma.on(device) && chroma.on(device),
            Storage::External { device: own, .. } => Arc::ptr_eq(own, device),
        }
    }

    /// Whether it can be read back: a dmabuf whose modifier does not let
    /// it be copied from cannot.
    pub fn readable(&self) -> bool {
        match &self.0.storage {
            Storage::Own(_) => true,
            Storage::Shared { image, .. } => {
                image.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            }
            Storage::Split { .. } | Storage::External { .. } => false,
        }
    }

    /// Whether it can be drawn from: a dmabuf drawn into whose modifier
    /// does not let it be sampled cannot.
    pub fn drawable_from(&self) -> bool {
        match &self.0.storage {
            Storage::Own(_) | Storage::Split { .. } | Storage::External { .. } => true,
            Storage::Shared { image, .. } => image.usage.contains(vk::ImageUsageFlags::SAMPLED),
        }
    }

    pub(crate) fn split(&self) -> Option<(&Self, &Self, &[f32; 8])> {
        match &self.0.storage {
            Storage::Split {
                luma,
                chroma,
                block,
                ..
            } => Some((luma, chroma, block)),
            _ => None,
        }
    }

    /// Whether both are the same image.
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn image(&self) -> vk::Image {
        match &self.0.storage {
            Storage::Own(image) => image.image,
            Storage::Shared { image, .. } => image.image,
            Storage::Split { luma, .. } => luma.image(),
            Storage::External { image, .. } => *image,
        }
    }

    fn views(&self) -> Views {
        match &self.0.storage {
            Storage::Own(image) => image.views,
            Storage::Shared { image, .. } => image.views,
            Storage::Split { luma, .. } => luma.views(),
            Storage::External { views, .. } => *views,
        }
    }

    pub(crate) fn ycbcr(&self) -> Option<Ycbcr> {
        match &self.0.storage {
            Storage::Own(_) | Storage::Split { .. } | Storage::External { .. } => None,
            Storage::Shared { image } => image.ycbcr,
        }
    }

    pub(crate) fn sampled_view(&self) -> vk::ImageView {
        self.views().sampled
    }

    pub(crate) fn drawn_view(&self) -> vk::ImageView {
        self.views().drawn
    }

    fn files(&self) -> &[OwnedFd] {
        match &self.0.storage {
            Storage::Own(_) | Storage::Split { .. } | Storage::External { .. } => &[],
            Storage::Shared { image } => &image.files,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    Sampled,
    Target,
    CopySource,
    CopyTarget,
}

impl Use {
    fn layout(self) -> (vk::ImageLayout, vk::PipelineStageFlags2, vk::AccessFlags2) {
        match self {
            Self::Sampled => (
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ),
            Self::Target => (
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            ),
            Self::CopySource => (
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::PipelineStageFlags2::ALL_TRANSFER,
                vk::AccessFlags2::TRANSFER_READ,
            ),
            Self::CopyTarget => (
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags2::ALL_TRANSFER,
                vk::AccessFlags2::TRANSFER_WRITE,
            ),
        }
    }

    fn writes(self) -> bool {
        matches!(self, Self::Target | Self::CopyTarget)
    }
}

pub(crate) fn before(
    recording: &mut Recording,
    texture: &Texture,
    wanted: Use,
) -> vk::ImageMemoryBarrier2<'static> {
    let (layout, stage, access) = wanted.layout();
    match &texture.0.storage {
        Storage::Own(image) => {
            let old = image.layout.replace(layout);
            recording.save_layout(texture, old);
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                .dst_stage_mask(stage)
                .dst_access_mask(access)
                .old_layout(old)
                .new_layout(layout)
                .image(image.image)
                .subresource_range(color_range())
        }
        Storage::Shared { image, .. } => image.acquiring(layout, stage, access),
        Storage::Split { luma, .. } => before(recording, luma, wanted),
        Storage::External {
            image,
            layout: ext_layout,
            ..
        } => vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(stage)
            .dst_access_mask(access)
            .old_layout(*ext_layout)
            .new_layout(layout)
            .image(*image)
            .subresource_range(color_range()),
    }
}

pub(crate) fn after(texture: &Texture, used: Use) -> Option<vk::ImageMemoryBarrier2<'static>> {
    let (layout, stage, access) = used.layout();
    match &texture.0.storage {
        Storage::Own(_) => None,
        Storage::Shared { image, .. } => Some(image.releasing(layout, stage, access)),
        Storage::Split { luma, .. } => after(luma, used),
        Storage::External {
            image,
            layout: ext_layout,
            ..
        } => (layout != *ext_layout).then(|| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(stage)
                .src_access_mask(access)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::NONE)
                .old_layout(layout)
                .new_layout(*ext_layout)
                .image(*image)
                .subresource_range(color_range())
        }),
    }
}

struct Upload {
    staging: Mapped,
    texture: Texture,
    regions: Vec<vk::BufferImageCopy>,
}

/// Pixels read into memory the GPU copies from, on whichever thread read
/// them, for a texture of their size and format to take.
pub struct Staged {
    device: Arc<Device>,
    staging: Option<Mapped>,
    copies: Vec<vk::BufferImageCopy>,
    fourcc: u32,
    size: (u32, u32),
    whole: bool,
}

impl Staged {
    /// Whether these pixels were staged for `device`.
    pub fn on(&self, device: &Arc<Device>) -> bool {
        Arc::ptr_eq(&self.device, device)
    }

    /// Whether the pixels are all of the image.
    pub fn whole(&self) -> bool {
        self.whole
    }

    /// Whether `texture` can take them.
    pub fn fits(&self, texture: &Texture) -> bool {
        !texture.is_shared()
            && (texture.format().fourcc, texture.size()) == (self.fourcc, self.size)
    }
}

impl std::fmt::Debug for Staged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Staged")
            .field("fourcc", &self.fourcc)
            .field("size", &self.size)
            .field("whole", &self.whole)
            .finish_non_exhaustive()
    }
}

/// Reads pixels into memory the GPU copies from, on any thread.
#[derive(Clone)]
pub struct Stager {
    device: Arc<Device>,
    staging: Arc<Spares<Mapped>>,
}

impl Stager {
    /// Reads `regions` of the image `pixels`, `size` large in `fourcc` with
    /// rows `stride` bytes apart.
    ///
    /// # Errors
    /// When Meridian does not draw `fourcc`, the pixels cannot be read, or
    /// there is no memory to stage them in.
    pub fn stage(
        &self,
        pixels: &mut impl Pixels,
        fourcc: u32,
        size: (u32, u32),
        stride: usize,
        regions: &[Region],
    ) -> Result<Staged, VulkanError> {
        self.device.ensure_alive("staging pixels")?;
        let pixel = format_of(fourcc)
            .ok_or(VulkanError::Format(fourcc))?
            .bytes_per_pixel();
        let regions: Vec<Region> = regions
            .iter()
            .map(|region| region.within(size))
            .filter(|region| region.width > 0 && region.height > 0)
            .collect();
        let whole = regions.iter().any(|region| {
            (region.x, region.y, region.width, region.height) == (0, 0, size.0, size.1)
        });
        let mut staged = Staged {
            device: Arc::clone(&self.device),
            staging: None,
            copies: Vec::with_capacity(regions.len()),
            fourcc,
            size,
            whole,
        };
        let total: usize = regions
            .iter()
            .map(|region| {
                (region.width as usize * region.height as usize * pixel).next_multiple_of(8)
            })
            .sum();
        if total == 0 {
            return Ok(staged);
        }
        let usage = vk::BufferUsageFlags::TRANSFER_SRC;
        let mut staging = match self
            .staging
            .take(|kept| kept.fits(total, usage, Host::Writes))
        {
            Some(kept) => kept,
            None => Mapped::new(&self.device, room_for(total), usage, Host::Writes)?,
        };
        staging.spares = Some(Arc::clone(&self.staging));
        let mut rows = Vec::new();
        let mut offset = 0;
        let mut rest = staging.bytes_mut();
        for region in &regions {
            let row = region.width as usize * pixel;
            let length = row * region.height as usize;
            let (into, after) = std::mem::take(&mut rest).split_at_mut(length.next_multiple_of(8));
            rest = after;
            rows.extend(
                into[..length]
                    .chunks_exact_mut(row)
                    .enumerate()
                    .map(|(line, bytes)| Row {
                        offset: (region.y as usize + line) * stride + region.x as usize * pixel,
                        bytes,
                    }),
            );
            staged.copies.push(
                vk::BufferImageCopy::default()
                    .buffer_offset(offset as u64)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(vk::ImageAspectFlags::COLOR)
                            .layer_count(1),
                    )
                    .image_offset(region.offset())
                    .image_extent(region.extent()),
            );
            offset += length.next_multiple_of(8);
        }
        pixels.read(&mut rows)?;
        staging.flush(0..offset);
        staged.staging = Some(staging);
        Ok(staged)
    }
}

/// The bytes staging for `bytes` is made with: rounded up to an eighth of
/// the power of two below, so that pixels a little larger at each commit,
/// as a window's are while it is resized, take the staging kept of the
/// commits before.
fn room_for(bytes: usize) -> usize {
    bytes.next_multiple_of((bytes.next_power_of_two() / 16).max(8))
}

struct Run {
    commands: Commands,
    done: Option<Semaphore>,
    arena: Option<Mapped>,
}

impl Run {
    fn ensure_done(&mut self, device: &Arc<Device>) -> Result<&Semaphore, VulkanError> {
        if self.done.is_none() {
            self.done = Some(Semaphore::exportable(device)?);
        }
        Ok(self.done.as_ref().expect("semaphore initialized above"))
    }

    fn export_done(&mut self, device: &Arc<Device>) -> Result<Option<OwnedFd>, VulkanError> {
        let exported = self
            .done
            .as_ref()
            .expect("exportable semaphore created before submit")
            .export_sync_file();
        self.finish_export(device, exported)
    }

    fn finish_export(
        &mut self,
        device: &Arc<Device>,
        exported: Result<Option<OwnedFd>, VulkanError>,
    ) -> Result<Option<OwnedFd>, VulkanError> {
        if exported.is_err() {
            if let Some(signaled) = self.done.take() {
                self.commands.keep(signaled);
            }
            self.done = Semaphore::exportable(device).ok();
        }
        exported
    }
}

fn is_implicit_sync_unsupported(error: &std::io::Error) -> bool {
    matches!(
        rustix::io::Errno::from_io_error(error),
        Some(rustix::io::Errno::NOTTY | rustix::io::Errno::OPNOTSUPP)
    )
}

pub(crate) struct Recording {
    run: usize,
    pub buffer: vk::CommandBuffer,
    waits: Vec<Semaphore>,
    shared: Vec<(Texture, Access)>,
    kept: Vec<Box<dyn Any>>,
    fenced: Vec<Box<dyn Fenced>>,
    saved_layouts: Vec<(Texture, vk::ImageLayout)>,
    arena_used: usize,
}

/// What a frame uses only until the GPU's work on it is fenced: given the
/// run's sync file once it is submitted with one, and let go of then.
pub trait Fenced {
    /// Whether it took the sync file; one that did not is kept until the
    /// run ends.
    fn fenced(&self, sync_file: BorrowedFd<'_>) -> bool;
}

impl Recording {
    pub(crate) fn extend_waits(&mut self, waits: Vec<Semaphore>) {
        self.waits.extend(waits);
    }

    fn save_layout(&mut self, texture: &Texture, old: vk::ImageLayout) {
        if !self
            .saved_layouts
            .iter()
            .any(|(saved, _)| saved.same(texture))
        {
            self.saved_layouts.push((texture.clone(), old));
        }
    }

    /// Notes a dmabuf the run uses, to wait for its fences first and hand
    /// it the run's after.
    pub fn touch(&mut self, texture: &Texture, used: Use) {
        if !texture.is_shared() {
            return;
        }
        let access = if used.writes() {
            Access::Write
        } else {
            Access::Read
        };
        match self
            .shared
            .iter_mut()
            .find(|(touched, _)| touched.same(texture))
        {
            Some((_, kept)) if access == Access::Write => *kept = Access::Write,
            Some(_) => {}
            None => self.shared.push((texture.clone(), access)),
        }
    }

    pub fn keep(&mut self, value: impl Any) {
        self.kept.push(Box::new(value));
    }

    pub fn hand_back(&mut self, values: Vec<Box<dyn Fenced>>) {
        self.fenced.extend(values);
    }
}

/// How a run ends: the value the renderer's timeline reaches then, and a
/// sync file that signals then where one was taken out.
pub struct Ended {
    timeline: Arc<Timeline>,
    value: u64,
    sync_file: Option<OwnedFd>,
}

impl fmt::Debug for Ended {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ended")
            .field("value", &self.value)
            .field("sync_file", &self.sync_file)
            .finish_non_exhaustive()
    }
}

impl Ended {
    pub fn ticket(&self) -> u64 {
        self.value
    }

    pub fn sync_file(&self) -> Option<BorrowedFd<'_>> {
        self.sync_file.as_ref().map(AsFd::as_fd)
    }

    /// Whether it ended, without waiting.
    ///
    /// # Errors
    /// When the GPU is lost.
    pub fn reached(&self) -> Result<bool, VulkanError> {
        if !self.timeline.submitted(self.value) {
            return Ok(false);
        }
        self.timeline.reached(self.value)
    }

    /// Waits for it to end, `timeout` at most, none for as long as it
    /// takes.
    ///
    /// # Errors
    /// When the GPU fails, or does not end it in time.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<(), VulkanError> {
        if !self.timeline.submitted(self.value) {
            return Err(VulkanError::Misuse(
                "waiting for frames not submitted, never flushed",
            ));
        }
        let nanos = timeout.map_or(u64::MAX, |timeout| {
            u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX)
        });
        self.timeline.wait(self.value, nanos)
    }

    /// Whether it is a run of `renderer`, which runs after it on the same
    /// queue in order.
    pub fn of(&self, renderer: &Renderer) -> bool {
        Arc::ptr_eq(&self.timeline, &renderer.timeline)
    }
}

/// A picture read back from a texture, there once the run that copies it
/// ends.
pub struct Readback {
    /// Kept between readbacks, so it may hold more than this one's bytes.
    mapped: Arc<Mapped>,
    bytes: usize,
    ended: Ended,
    width: u32,
    height: u32,
    swapped: bool,
    /// Copied from a texture whose fourth channel is padding.
    opaque: bool,
    halves: bool,
    converted: bool,
}

impl fmt::Debug for Readback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Readback")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Readback {
    /// Whether the GPU is done copying, without waiting.
    ///
    /// # Errors
    /// When the GPU is lost.
    pub fn ready(&self) -> Result<bool, VulkanError> {
        self.ended.reached()
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The sync file that signals once the picture is there; none when it
    /// was there as the copy was submitted.
    pub fn sync_file(&self) -> Option<BorrowedFd<'_>> {
        self.ended.sync_file()
    }

    /// The picture as red, green, blue and alpha bytes, rows top first,
    /// waiting for the GPU to copy it.
    ///
    /// # Errors
    /// When waiting for the GPU fails.
    pub fn rgba(&self) -> Result<Vec<u8>, VulkanError> {
        if self.halves {
            return Err(VulkanError::Misuse("half floats read back as bytes"));
        }
        self.ended.wait(None)?;
        let mut pixels = self.mapped.bytes()[..self.bytes].to_vec();
        for pixel in pixels.as_chunks_mut::<4>().0 {
            if self.swapped {
                pixel.swap(0, 2);
            }
            if self.opaque {
                pixel[3] = u8::MAX;
            }
        }
        Ok(pixels)
    }

    /// The picture's bytes as its texture holds them, rows top first,
    /// waiting for the GPU to copy it: blue first from a texture that
    /// keeps blue first, as shared memory's ARGB8888 does.
    ///
    /// # Errors
    /// When waiting for the GPU fails, or it was read as half floats or
    /// converted from another format.
    pub fn stored(&self) -> Result<&[u8], VulkanError> {
        if self.halves || self.converted {
            return Err(VulkanError::Misuse(
                "bytes read back as stored from another format",
            ));
        }
        self.ended.wait(None)?;
        Ok(&self.mapped.bytes()[..self.bytes])
    }

    /// The picture as red, green, blue and alpha, rows top first, as the
    /// half floats it was read from held them, waiting for the GPU to copy
    /// it.
    ///
    /// # Errors
    /// When waiting for the GPU fails, or it was read as bytes.
    pub fn halves(&self) -> Result<Vec<[f32; 4]>, VulkanError> {
        if !self.halves {
            return Err(VulkanError::Misuse("bytes read back as half floats"));
        }
        self.ended.wait(None)?;
        Ok(self.mapped.bytes()[..self.bytes]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|texel| {
                let channel = |at: usize| half(u16::from_le_bytes([texel[at], texel[at + 1]]));
                [channel(0), channel(2), channel(4), channel(6)]
            })
            .collect())
    }
}

fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1f);
    let fraction = f32::from(bits & 0x3ff);
    sign * match exponent {
        0 => fraction * 2_f32.powi(-24),
        0x1f if fraction == 0.0 => f32::INFINITY,
        0x1f => f32::NAN,
        _ => (1.0 + fraction / 1024.0) * 2_f32.powi(exponent - 15),
    }
}

/// Waits for a sync file to signal, `timeout` at most.
///
/// # Errors
/// When polling it fails.
pub fn wait_for(sync_file: BorrowedFd<'_>, timeout: Option<Duration>) -> Result<bool, VulkanError> {
    let timeout = timeout.map(|timeout| Timespec {
        tv_sec: timeout.as_secs().cast_signed(),
        tv_nsec: i64::from(timeout.subsec_nanos()),
    });
    let mut fds = [PollFd::new(&sync_file, PollFlags::IN)];
    loop {
        match poll(&mut fds, timeout.as_ref()) {
            Ok(ready) => return Ok(ready > 0),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => {
                return Err(VulkanError::System(
                    "waiting for a sync file",
                    std::io::Error::from(error),
                ));
            }
        }
    }
}

const MAX_RUNS: usize = 16;

/// What the copies of textures uploaded at the start of a run are marked
/// as, while passes are timed.
pub const UPLOADS: &str = "uploads";

/// A format and modifier a dmabuf may have, and how many planes it has
/// in them: one for each of the format's, and those the modifier adds, as
/// for compression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmabufFormat {
    pub fourcc: u32,
    pub modifier: u64,
    pub planes: u32,
}

pub struct Renderer {
    // Pending recordings, submitted runs, and deferred dmabuf releases drop
    // before pipelines and device-owned allocators.
    open: Option<Recording>,
    runs: Vec<Run>,
    uploads: Vec<Upload>,
    waits: Vec<OwnedFd>,
    released: Arc<Released>,
    staging: Arc<Spares<Mapped>>,
    heap: Arc<Heap>,
    shared_image_memory_bits: Option<u32>,
    held: Arc<Held>,
    timeline: Arc<Timeline>,
    pub(crate) pipelines: Pipelines,
    samplers: [vk::Sampler; 4],
    pub(crate) push: khr::push_descriptor::Device,
    pub(crate) uniform_align: usize,
    pub downscale: Filter,
    pub upscale: Filter,
    /// Whether rounded corners are drawn as circular arcs, not continuous
    /// curves, in every draw recorded while it is set.
    pub simple_corners: bool,
    implicit_sync: bool,
    finished: Vec<(u64, crate::Took)>,
    timing_passes: bool,
    passes: Vec<(Pass, Duration)>,
    device: Arc<Device>,
}

impl Renderer {
    /// # Errors
    /// When the GPU cannot make the pipelines' layout or the samplers.
    pub fn new(device: &Arc<Device>) -> Result<Self, VulkanError> {
        // SAFETY: the device comes from this instance.
        let limits = unsafe {
            device
                .instance
                .get_physical_device_properties(device.physical)
        }
        .limits;
        let mut renderer = Self {
            device: Arc::clone(device),
            pipelines: Pipelines::new(device)?,
            samplers: [vk::Sampler::null(); 4],
            push: khr::push_descriptor::Device::new(&device.instance, &device.device),
            runs: Vec::new(),
            uploads: Vec::new(),
            waits: Vec::new(),
            uniform_align: limits.min_uniform_buffer_offset_alignment.max(16) as usize,
            downscale: Filter::Linear,
            upscale: Filter::Linear,
            simple_corners: false,
            implicit_sync: true,
            finished: Vec::new(),
            timing_passes: false,
            passes: Vec::new(),
            heap: Arc::new(Heap::new(device)),
            shared_image_memory_bits: None,
            held: Arc::default(),
            staging: Arc::default(),
            released: Arc::default(),
            timeline: Timeline::new(device)?,
            open: None,
        };
        let filter = |filter: Filter| match filter {
            Filter::Linear => vk::Filter::LINEAR,
            Filter::Nearest => vk::Filter::NEAREST,
        };
        for (at, (down, up)) in [
            (Filter::Linear, Filter::Linear),
            (Filter::Linear, Filter::Nearest),
            (Filter::Nearest, Filter::Linear),
            (Filter::Nearest, Filter::Nearest),
        ]
        .into_iter()
        .enumerate()
        {
            let info = vk::SamplerCreateInfo::default()
                .min_filter(filter(down))
                .mag_filter(filter(up))
                .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
                .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                .max_lod(0.25);
            // SAFETY: the info is valid for the call.
            renderer.samplers[at] =
                unsafe { device.device.create_sampler(&info, None) }.called("making a sampler")?;
        }
        Ok(renderer)
    }

    pub fn device(&self) -> &Arc<Device> {
        &self.device
    }

    /// Whether the renderer's logical device has been lost.
    pub fn device_lost(&self) -> bool {
        self.device.is_lost()
    }

    pub(crate) fn sampler(&self) -> vk::Sampler {
        let at = match (self.downscale, self.upscale) {
            (Filter::Linear, Filter::Linear) => 0,
            (Filter::Linear, Filter::Nearest) => 1,
            (Filter::Nearest, Filter::Linear) => 2,
            (Filter::Nearest, Filter::Nearest) => 3,
        };
        self.samplers[at]
    }

    pub(crate) fn linear_sampler(&self) -> vk::Sampler {
        self.samplers[0]
    }

    /// Makes `shader` known, to draw with.
    ///
    /// # Errors
    /// When the GPU refuses it.
    pub fn register(&self, shader: &Shader) -> Result<(), VulkanError> {
        self.pipelines.register(shader)
    }

    /// The formats and modifiers dmabufs are taken in with for `usage`.
    pub fn dmabuf_formats(&self, usage: vk::ImageUsageFlags) -> Vec<DmabufFormat> {
        let mut formats = Vec::new();
        for fourcc in crate::format::FOURCCS {
            let Some(format) = format_of(fourcc) else {
                continue;
            };
            let whole = if format.yuv && !self.device.ycbcr {
                Vec::new()
            } else {
                modifiers(&self.device, format.vk)
            };
            for modifier in whole {
                let features = modifier.drm_format_modifier_tiling_features;
                if features.contains(features_for(usage))
                    && (!format.yuv
                        || Ycbcr::of(format.vk, Encoding::default(), features).is_some())
                    && importable(
                        &self.device,
                        format.vk,
                        modifier.drm_format_modifier,
                        usage,
                        false,
                        (1, 1),
                    )
                {
                    formats.push(DmabufFormat {
                        fourcc,
                        modifier: modifier.drm_format_modifier,
                        planes: modifier.drm_format_modifier_plane_count,
                    });
                }
            }
            let planes = DmabufFormat {
                fourcc,
                modifier: LINEAR,
                planes: 2,
            };
            if usage == vk::ImageUsageFlags::SAMPLED
                && !formats.contains(&planes)
                && self.takes_planes(fourcc)
            {
                formats.push(planes);
            }
        }
        formats
    }

    fn takes_planes(&self, fourcc: u32) -> bool {
        let Some((luma, chroma, _)) = planes_of(fourcc) else {
            return false;
        };
        let needed = features_for(vk::ImageUsageFlags::SAMPLED)
            | vk::FormatFeatureFlags2::SAMPLED_IMAGE_FILTER_LINEAR;
        [luma, chroma].into_iter().all(|plane| {
            format_of(plane).is_some_and(|plane| {
                modifiers(&self.device, plane.vk).iter().any(|modifier| {
                    modifier.drm_format_modifier == LINEAR
                        && modifier
                            .drm_format_modifier_tiling_features
                            .contains(needed)
                }) && importable(
                    &self.device,
                    plane.vk,
                    LINEAR,
                    vk::ImageUsageFlags::SAMPLED,
                    false,
                    (1, 1),
                )
            })
        })
    }

    /// An image of the GPU's own, to draw into, draw from and read back.
    ///
    /// # Errors
    /// When Meridian does not draw `fourcc`, or the GPU cannot make it.
    pub fn create_texture(
        &mut self,
        fourcc: u32,
        size: (u32, u32),
        what: &'static str,
    ) -> Result<Texture, VulkanError> {
        tracing::debug!(what, width = size.0, height = size.1, "texture made");
        let usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let image = Image::new(&self.device, fourcc, size, usage, &self.heap)?;
        Ok(Texture(Arc::new(TextureInner {
            counted: self.held.count(what, image.bytes()),
            storage: Storage::Own(image),
            y_inverted: false,
        })))
    }

    /// Takes a dmabuf in, to draw from or, with `target`, into.
    ///
    /// # Errors
    /// When the GPU does not take it, or its planes cannot be kept.
    pub fn import_dmabuf(
        &mut self,
        dmabuf: &Dmabuf<'_>,
        y_inverted: bool,
        target: bool,
    ) -> Result<Texture, VulkanError> {
        self.device.ensure_alive("taking in a dmabuf")?;
        // Read back, and a target drawn from as well, if the modifier
        // allows; else only what it is for.
        let wanted = [
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageUsageFlags::SAMPLED,
            vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageUsageFlags::empty(),
        ];
        let usages = if target {
            wanted.map(|usage| usage | vk::ImageUsageFlags::COLOR_ATTACHMENT)
        } else {
            wanted.map(|usage| usage | vk::ImageUsageFlags::SAMPLED)
        };
        let conversions = |ycbcr| self.pipelines.conversion(ycbcr);
        // Copying out of YUV into anything else is no copy Vulkan does: it
        // is only ever drawn from.
        let usages = if format_of(dmabuf.fourcc).is_some_and(|format| format.yuv) {
            &[vk::ImageUsageFlags::SAMPLED][..]
        } else {
            &usages[..]
        };
        let mut made = Imported::converted(&self.device, dmabuf, usages[0], &conversions);
        for &usage in &usages[1..] {
            if made.is_ok() || made.as_ref().is_err_and(VulkanError::is_device_lost) {
                break;
            }
            made = Imported::converted(&self.device, dmabuf, usage, &conversions);
        }
        if made.as_ref().is_err_and(|error| !error.is_device_lost()) && !target && splits(dmabuf) {
            return self.import_split(dmabuf, y_inverted);
        }
        let mut image = made?;
        image.released = Some(Arc::clone(&self.released));
        let mut files: Vec<OwnedFd> = Vec::new();
        let mut seen = Vec::new();
        for plane in dmabuf.planes {
            let id = rustix::fs::fstat(plane.fd)
                .map(|stat| (stat.st_dev, stat.st_ino))
                .ok();
            if id.is_some() && seen.contains(&id) {
                continue;
            }
            seen.push(id);
            files.push(plane.fd.try_clone_to_owned().map_err(|_| {
                VulkanError::Call("keeping a dmabuf", vk::Result::ERROR_TOO_MANY_OBJECTS)
            })?);
        }
        image.files = files;
        let bytes = u64::from(image.size.0)
            * u64::from(image.size.1)
            * image.format.bytes_per_pixel() as u64;
        let what = if target {
            "drawn into, shared"
        } else {
            "shared by clients"
        };
        Ok(Texture(Arc::new(TextureInner {
            counted: self.held.count(what, bytes),
            storage: Storage::Shared { image },
            y_inverted,
        })))
    }

    /// Wraps an external `vk::Image` and `vk::ImageView` created on `self.device()`.
    /// `owner` keeps the underlying image and memory alive while the returned `Texture` lives.
    ///
    /// # Safety
    /// Whenever the returned `Texture` is used in GPU operations, `image` and `view` must be
    /// valid Vulkan handles created on `self.device()` matching `format` and `size`, `image`
    /// must be in `layout` when sampled, and `owner` must keep both handles and their backing
    /// memory alive until all GPU work referencing the `Texture` completes.
    #[expect(
        clippy::too_many_arguments,
        reason = "external Vulkan image import takes raw handles and metadata"
    )]
    pub unsafe fn import_external_image(
        &self,
        image: vk::Image,
        view: vk::ImageView,
        format: Format,
        size: (u32, u32),
        layout: vk::ImageLayout,
        y_inverted: bool,
        owner: Arc<dyn Any + Send + Sync>,
    ) -> Texture {
        let bytes = u64::from(size.0) * u64::from(size.1) * format.bytes_per_pixel() as u64;
        Texture(Arc::new(TextureInner {
            counted: self.held.count("external on shared device", bytes),
            storage: Storage::External {
                device: Arc::clone(&self.device),
                image,
                views: Views {
                    sampled: view,
                    drawn: vk::ImageView::null(),
                },
                format,
                size,
                layout,
                _owner: owner,
            },
            y_inverted,
        }))
    }

    /// A new texture `size` large to draw into, shared as a dmabuf of
    /// `fourcc` in whichever of `modifiers` the driver lays it out best:
    /// the texture, and how the dmabuf lies. Where it fits, it is bound
    /// into the memory of `reusing`, another texture made this way that
    /// nothing draws into or reads any more; the dmabuf is then the same.
    ///
    /// # Safety
    /// When `reusing` is `Some`, all GPU and external work accessing the reused
    /// texture must have completed, and no caller may draw into or read from
    /// `reusing` after this call while the returned texture or its exported
    /// dmabuf is in use.
    ///
    /// # Errors
    /// When `reusing` belongs to another device, the GPU shares no such image
    /// in any of `modifiers`, or it has no memory for it.
    pub unsafe fn export_dmabuf(
        &mut self,
        fourcc: u32,
        size: (u32, u32),
        modifiers: &[u64],
        reusing: Option<&Texture>,
    ) -> Result<(Texture, Exported), VulkanError> {
        if let Some(texture) = reusing
            && !texture.on(&self.device)
        {
            return Err(VulkanError::Misuse("the reused texture is on another GPU"));
        }
        let memory = reusing.and_then(|texture| match &texture.0.storage {
            Storage::Shared { image } => image.shared.as_ref(),
            _ => None,
        });
        let (mut image, exported) = Imported::exported(
            &self.device,
            fourcc,
            size,
            modifiers,
            vk::ImageUsageFlags::COLOR_ATTACHMENT,
            memory,
        )?;
        image.released = Some(Arc::clone(&self.released));
        let bytes = u64::from(size.0) * u64::from(size.1) * image.format.bytes_per_pixel() as u64;
        let texture = Texture(Arc::new(TextureInner {
            counted: self.held.count("drawn into, shared", bytes),
            storage: Storage::Shared { image },
            y_inverted: false,
        }));
        Ok((texture, exported))
    }

    fn import_split(
        &mut self,
        dmabuf: &Dmabuf<'_>,
        y_inverted: bool,
    ) -> Result<Texture, VulkanError> {
        let (Some(format), Some((luma, chroma, bits)), [luma_plane, chroma_plane]) = (
            format_of(dmabuf.fourcc),
            planes_of(dmabuf.fourcc),
            dmabuf.planes,
        ) else {
            return Err(VulkanError::Unimportable(dmabuf.fourcc, dmabuf.modifier));
        };
        let plane = |renderer: &mut Self, fourcc, plane, (width, height)| {
            let plane = Dmabuf {
                width,
                height,
                fourcc,
                modifier: dmabuf.modifier,
                planes: std::slice::from_ref(plane),
                encoding: Encoding::default(),
            };
            renderer.import_dmabuf(&plane, y_inverted, false)
        };
        let (width, height) = (dmabuf.width, dmabuf.height);
        let luma = plane(self, luma, luma_plane, (width, height))?;
        let chroma = plane(
            self,
            chroma,
            chroma_plane,
            (width.div_ceil(2), height.div_ceil(2)),
        )?;
        Ok(Texture(Arc::new(TextureInner {
            // Its planes count what they hold.
            counted: self.held.count("YUV taken in plane by plane", 0),
            storage: Storage::Split {
                format,
                luma,
                chroma,
                block: dmabuf.encoding.planes_block(bits),
            },
            y_inverted,
        })))
    }

    /// A texture holding `data`, rows `stride` bytes apart.
    ///
    /// # Errors
    /// When Meridian does not draw `fourcc`, `data` is too short, or the GPU
    /// cannot make the texture.
    pub fn import_memory(
        &mut self,
        mut data: &[u8],
        fourcc: u32,
        size: (u32, u32),
        stride: usize,
        y_inverted: bool,
    ) -> Result<Texture, VulkanError> {
        self.import_pixels(&mut data, fourcc, size, stride, y_inverted)
    }

    /// A texture holding the image `pixels`, rows `stride` bytes apart.
    ///
    /// # Errors
    /// When Meridian does not draw `fourcc`, the pixels cannot be read, or
    /// the GPU cannot make the texture.
    pub fn import_pixels(
        &mut self,
        pixels: &mut impl Pixels,
        fourcc: u32,
        size: (u32, u32),
        stride: usize,
        y_inverted: bool,
    ) -> Result<Texture, VulkanError> {
        let whole = Region {
            x: 0,
            y: 0,
            width: size.0,
            height: size.1,
        };
        let staged = self
            .stager()
            .stage(pixels, fourcc, size, stride, &[whole])?;
        self.import_staged(staged, y_inverted)
    }

    /// A texture holding `staged`, which is all of an image.
    ///
    /// # Errors
    /// When `staged` is part of an image or of another GPU, or the GPU
    /// cannot make the texture.
    pub fn import_staged(
        &mut self,
        staged: Staged,
        y_inverted: bool,
    ) -> Result<Texture, VulkanError> {
        if !staged.whole {
            return Err(VulkanError::Misuse("a texture made of part of an image"));
        }
        let image = Image::new(
            &self.device,
            staged.fourcc,
            staged.size,
            MEMORY_USAGE,
            &self.heap,
        )?;
        let texture = Texture(Arc::new(TextureInner {
            counted: self.held.count("uploaded", image.bytes()),
            storage: Storage::Own(image),
            y_inverted,
        }));
        self.upload_staged(&texture, staged)?;
        Ok(texture)
    }

    /// What reads pixels for textures of this GPU, on any thread.
    pub fn stager(&self) -> Stager {
        Stager {
            device: Arc::clone(&self.device),
            staging: Arc::clone(&self.staging),
        }
    }

    /// The formats textures are made from images in memory in.
    pub fn memory_formats(&self) -> Vec<u32> {
        FOURCCS
            .into_iter()
            .filter(|&fourcc| {
                format_of(fourcc).is_some_and(|format| {
                    !format.yuv && makes(&self.device, format.vk, MEMORY_USAGE)
                })
            })
            .collect()
    }

    /// Copies `regions` of `data`, an image as large as `texture` with rows
    /// `stride` bytes apart, into it, before the next run draws.
    ///
    /// # Errors
    /// When the texture is a dmabuf, `data` is too short, or there is no
    /// memory to stage it in.
    pub fn upload(
        &mut self,
        texture: &Texture,
        mut data: &[u8],
        stride: usize,
        regions: &[Region],
    ) -> Result<(), VulkanError> {
        self.upload_pixels(texture, &mut data, stride, regions)
    }

    /// Copies `regions` of the image `pixels`, as large as `texture` with
    /// rows `stride` bytes apart, into it, before the next run draws.
    ///
    /// # Errors
    /// When the texture is a dmabuf, the pixels cannot be read, or there is
    /// no memory to stage them in.
    pub fn upload_pixels(
        &mut self,
        texture: &Texture,
        pixels: &mut impl Pixels,
        stride: usize,
        regions: &[Region],
    ) -> Result<(), VulkanError> {
        if texture.is_shared() {
            return Err(VulkanError::Misuse("a dmabuf is written by its owner"));
        }
        let staged = self.stager().stage(
            pixels,
            texture.format().fourcc,
            texture.size(),
            stride,
            regions,
        )?;
        self.upload_staged(texture, staged)
    }

    /// Copies `staged` into `texture`, before the next run draws.
    ///
    /// # Errors
    /// When `texture` does not fit what was staged, or is of another GPU.
    pub fn upload_staged(&mut self, texture: &Texture, staged: Staged) -> Result<(), VulkanError> {
        self.device.ensure_alive("uploading pixels")?;
        if !Arc::ptr_eq(&staged.device, &self.device) {
            return Err(VulkanError::Misuse("pixels staged for another GPU"));
        }
        if !texture.on(&self.device) {
            return Err(VulkanError::Misuse("a texture of another GPU"));
        }
        if !staged.fits(texture) {
            return Err(VulkanError::Misuse("pixels staged for another texture"));
        }
        if let Some(staging) = staged.staging {
            self.uploads.push(Upload {
                staging,
                texture: texture.clone(),
                regions: staged.copies,
            });
        }
        Ok(())
    }

    /// Each run that ended since this was last asked, in submission order,
    /// with its timeline ticket and GPU time; none where the queue keeps no
    /// time.
    pub fn take_gpu_runs(&mut self) -> Option<Vec<(u64, crate::Took)>> {
        self.device.timestamp_period?;
        let _ = self.timeline.read();
        for at in 0..self.runs.len() {
            self.count_gpu_time(at);
        }
        let mut runs = std::mem::take(&mut self.finished);
        runs.sort_by_key(|(ticket, _)| *ticket);
        Some(runs)
    }

    /// How long the GPU took over the runs that ended since this was last
    /// asked; none where the queue keeps no time.
    pub fn take_gpu_time(&mut self) -> Option<Duration> {
        let runs = self.take_gpu_runs()?;
        let mut total = Duration::ZERO;
        for (_, took) in runs {
            total += took.run;
            if self.timing_passes {
                self.passes.extend(took.passes);
            }
        }
        Some(total)
    }

    /// Has each frame's time told apart from the rest of its run's, at the
    /// cost of the GPU finishing each before the next starts.
    pub fn time_passes(&mut self, on: bool) {
        self.timing_passes = on;
        self.passes.clear();
    }

    /// How long the frames of the runs that ended since this was last asked
    /// took, and the uploads before them, while they are timed.
    pub fn take_gpu_passes(&mut self) -> Vec<(Pass, Duration)> {
        std::mem::take(&mut self.passes)
    }

    pub(crate) fn mark_pass(&self, recording: &Recording, pass: Pass) {
        if self.timing_passes {
            self.runs[recording.run].commands.mark(pass);
        }
    }

    fn count_gpu_time(&mut self, at: usize) {
        let Some((ticket, took)) = self.runs[at].commands.gpu_time() else {
            return;
        };
        self.finished.push((ticket, took));
    }

    pub(crate) fn import_waits(
        &self,
        sync_files: Vec<OwnedFd>,
    ) -> Result<Vec<Semaphore>, VulkanError> {
        sync_files
            .into_iter()
            .map(|sync_file| Semaphore::from_sync_file(&self.device, sync_file))
            .collect()
    }

    pub(crate) fn restore_open(&mut self, recording: Recording) {
        self.open = Some(recording);
    }

    fn abandon(&mut self, mut recording: Recording) {
        for (texture, layout) in recording.saved_layouts.drain(..) {
            if let Storage::Own(image) = &texture.0.storage {
                image.layout.replace(layout);
            }
        }
        self.runs[recording.run].commands.reset();
    }

    pub(crate) fn begin(&mut self) -> Result<Recording, VulkanError> {
        self.device.ensure_alive("running commands")?;
        let sync_files = std::mem::take(&mut self.waits);
        let waits = self.import_waits(sync_files)?;
        if let Some(mut recording) = self.open.take() {
            recording.extend_waits(waits);
            self.record_uploads(&mut recording);
            return Ok(recording);
        }
        // An idle run, else the one that ran first if it ended since.
        let idle = self
            .runs
            .iter()
            .position(|run| run.commands.ticket().is_none());
        let oldest = self
            .runs
            .iter()
            .enumerate()
            .min_by_key(|(_, run)| run.commands.ticket())
            .map(|(at, _)| at);
        let free = match idle {
            Some(at) => Some(at),
            None => match oldest {
                Some(at) if self.runs[at].commands.done()? => Some(at),
                _ => None,
            },
        };
        let run = match free {
            Some(free) => free,
            None if self.runs.len() < MAX_RUNS => {
                self.runs.push(Run {
                    commands: Commands::new(&self.device, self.device.graphics, &self.timeline)?,
                    done: Some(Semaphore::exportable(&self.device)?),
                    arena: None,
                });
                self.runs.len() - 1
            }
            None => oldest.unwrap_or(0),
        };
        self.let_go_of_spares(Instant::now());
        // A run reused before its time was taken is counted all the same.
        self.runs[run].commands.wait(None)?;
        self.count_gpu_time(run);
        let buffer = self.runs[run].commands.begin()?;
        let mut recording = Recording {
            run,
            buffer,
            waits,
            shared: Vec::new(),
            kept: Vec::new(),
            fenced: Vec::new(),
            saved_layouts: Vec::new(),
            arena_used: 0,
        };
        self.record_uploads(&mut recording);
        Ok(recording)
    }

    fn record_uploads(&mut self, recording: &mut Recording) {
        let buffer = recording.buffer;
        let uploads = std::mem::take(&mut self.uploads);
        // One barrier before each copy: two uploads to one texture write
        // it one after the other.
        for upload in &uploads {
            let barrier = before(recording, &upload.texture, Use::CopyTarget);
            self.barriers(buffer, &[barrier]);
            // SAFETY: the buffer is recording; the texture is in the layout
            // copies write to, the staging buffer holds every region.
            unsafe {
                self.device.device.cmd_copy_buffer_to_image(
                    buffer,
                    upload.staging.buffer,
                    upload.texture.image(),
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &upload.regions,
                );
            }
        }
        if !uploads.is_empty() {
            self.mark_pass(
                recording,
                Pass {
                    size: (0, 0),
                    what: UPLOADS,
                },
            );
            recording.keep(uploads);
        }
    }

    pub(crate) fn barriers(
        &self,
        buffer: vk::CommandBuffer,
        barriers: &[vk::ImageMemoryBarrier2<'_>],
    ) {
        if barriers.is_empty() {
            return;
        }
        let dependency = vk::DependencyInfo::default().image_memory_barriers(barriers);
        // SAFETY: the buffer is recording.
        unsafe {
            self.device
                .device
                .cmd_pipeline_barrier2(buffer, &dependency);
        }
    }

    pub(crate) fn arena(
        &mut self,
        recording: &mut Recording,
        data: &[u8],
    ) -> Result<(vk::Buffer, usize), VulkanError> {
        let run = &mut self.runs[recording.run];
        let mut offset = recording
            .arena_used
            .next_multiple_of(self.uniform_align.max(16));
        if run
            .arena
            .as_ref()
            .is_none_or(|arena| arena.size < offset + data.len())
        {
            let larger = Mapped::new(
                &self.device,
                (offset + data.len()).next_power_of_two().max(4096),
                vk::BufferUsageFlags::VERTEX_BUFFER | vk::BufferUsageFlags::UNIFORM_BUFFER,
                Host::Writes,
            )?;
            if let Some(old) = run.arena.replace(larger)
                && offset > 0
            {
                recording.kept.push(Box::new(old));
            }
            offset = 0;
        }
        let arena = run.arena.as_mut().expect("made above");
        arena.bytes_mut()[offset..offset + data.len()].copy_from_slice(data);
        arena.flush(offset..offset + data.len());
        recording.arena_used = offset + data.len();
        Ok((arena.buffer, offset))
    }

    /// Ends a frame recorded into `recording`: submitted now when
    /// `submit_shared` is set and it touches a dmabuf, kept open for the next
    /// frames otherwise.
    pub(crate) fn end_frame(
        &mut self,
        recording: Recording,
        submit_shared: bool,
    ) -> Result<Ended, VulkanError> {
        if submit_shared && !recording.shared.is_empty() {
            return self.submit(recording, false);
        }
        self.open = Some(recording);
        Ok(Ended {
            timeline: Arc::clone(&self.timeline),
            value: self.timeline.upcoming(),
            sync_file: None,
        })
    }

    /// Hands the GPU a run with what is recorded and not yet submitted, if
    /// anything: a GPU that powers down as it rests stays up for a while.
    ///
    /// # Errors
    /// When the GPU fails to run it.
    pub fn keep_awake(&mut self) -> Result<(), VulkanError> {
        let recording = self.begin()?;
        self.submit(recording, false).map(drop)
    }

    /// Submits the frames recorded and not yet submitted, then frees the
    /// dmabufs let go of, in time for the next frame.
    ///
    /// # Errors
    /// When the GPU fails to run them.
    pub fn flush(&mut self) -> Result<(), VulkanError> {
        if self.device.is_lost() {
            if let Some(recording) = self.open.take() {
                self.abandon(recording);
            }
            return Err(VulkanError::Call(
                "running commands",
                vk::Result::ERROR_DEVICE_LOST,
            ));
        }
        let submitted = match self.open.take() {
            Some(recording) => self.submit(recording, false).map(drop),
            None => Ok(()),
        };
        self.released.free(&self.timeline);
        submitted
    }

    fn wait_on_shared(&mut self, recording: &mut Recording) -> Result<(), VulkanError> {
        if !self.implicit_sync {
            return Ok(());
        }
        for (texture, access) in &recording.shared {
            for file in texture.files() {
                let fence = match export_sync_file(file.as_fd(), *access) {
                    Ok(fence) => fence,
                    Err(error) if is_implicit_sync_unsupported(&error) => {
                        tracing::warn!(
                            "dmabufs are drawn without waiting for their fences: {error}"
                        );
                        self.implicit_sync = false;
                        return Ok(());
                    }
                    Err(error) => {
                        tracing::warn!(
                            "a dmabuf fence could not be exported; drawing without it: {error}"
                        );
                        continue;
                    }
                };
                recording
                    .waits
                    .push(Semaphore::from_sync_file(&self.device, fence)?);
            }
        }
        Ok(())
    }

    fn prepare_signal(
        &mut self,
        run: usize,
        export: bool,
    ) -> Result<Option<vk::SemaphoreSubmitInfo<'static>>, VulkanError> {
        if !export {
            return Ok(None);
        }
        let done = self.runs[run].ensure_done(&self.device)?;
        Ok(Some(done.wait_info(vk::PipelineStageFlags2::ALL_COMMANDS)))
    }

    fn import_shared_fences(&self, shared: &[(Texture, Access)], sync_file: BorrowedFd<'_>) {
        if !self.implicit_sync {
            return;
        }
        for (texture, access) in shared {
            for file in texture.files() {
                if let Err(error) = import_sync_file(file.as_fd(), sync_file, *access) {
                    tracing::warn!("a dmabuf was not handed the GPU's fence: {error}");
                }
            }
        }
    }

    pub(crate) fn submit(
        &mut self,
        mut recording: Recording,
        export: bool,
    ) -> Result<Ended, VulkanError> {
        if let Err(error) = self.wait_on_shared(&mut recording) {
            self.restore_open(recording);
            return Err(error);
        }
        let export = export || !recording.shared.is_empty() || !recording.fenced.is_empty();
        let signal = match self.prepare_signal(recording.run, export) {
            Ok(signal) => signal,
            Err(error) => {
                self.restore_open(recording);
                return Err(error);
            }
        };
        let waits: Vec<_> = recording
            .waits
            .iter()
            .map(|wait| wait.wait_info(vk::PipelineStageFlags2::ALL_COMMANDS))
            .collect();
        // Taking a sync file out costs a call to the kernel, and closing it
        // another: a run only the GPU waits for, on this queue, needs none.
        let submitted = self.runs[recording.run]
            .commands
            .submit(&waits, signal.as_slice());
        if let Err(error) = submitted {
            self.abandon(recording);
            return Err(error);
        }
        recording.saved_layouts.clear();
        let run = &mut self.runs[recording.run];
        run.commands.keep(std::mem::take(&mut recording.waits));
        run.commands.keep(std::mem::take(&mut recording.kept));
        let shared = std::mem::take(&mut recording.shared);
        let fenced = std::mem::take(&mut recording.fenced);
        let sync_file = if export {
            match run.export_done(&self.device) {
                Ok(sync_file) => sync_file,
                Err(error) => {
                    run.commands.keep(shared);
                    run.commands.keep(fenced);
                    return Err(error);
                }
            }
        } else {
            None
        };
        let ticket = run.commands.ticket().expect("submitted above");
        if let Some(sync_file) = &sync_file {
            self.import_shared_fences(&shared, sync_file.as_fd());
        }
        let commands = &self.runs[recording.run].commands;
        commands.keep(shared);
        // Fenced only where the dmabufs were handed the sync file too, for
        // waiters using implicit buffer fences instead of the sync file.
        let unfenced: Vec<Box<dyn Fenced>> = match &sync_file {
            Some(sync_file) if self.implicit_sync => fenced
                .into_iter()
                .filter(|value| !value.fenced(sync_file.as_fd()))
                .collect(),
            _ => fenced,
        };
        commands.keep(unfenced);
        Ok(Ended {
            timeline: Arc::clone(&self.timeline),
            value: ticket,
            sync_file,
        })
    }

    /// Copies `region` of `texture` back, as red, green, blue and alpha
    /// bytes: directly from an 8-bit texture, converted on the way from
    /// any other.
    ///
    /// # Errors
    /// When the GPU cannot copy it or there is no memory to copy it into.
    pub fn read(&mut self, texture: &Texture, region: Region) -> Result<Readback, VulkanError> {
        self.copy_back(texture, region, false)
    }

    /// Copies `region` of a texture of half floats back as it is, with
    /// none of the precision bytes would lose: for [`Readback::halves`].
    ///
    /// # Errors
    /// When the texture is not of half floats, the GPU cannot copy it or
    /// there is no memory to copy it into.
    pub fn read_halves(
        &mut self,
        texture: &Texture,
        region: Region,
    ) -> Result<Readback, VulkanError> {
        if texture.format().vk != vk::Format::R16G16B16A16_SFLOAT {
            return Err(VulkanError::Misuse("half floats read from another format"));
        }
        self.copy_back(texture, region, true)
    }

    fn copy_back(
        &mut self,
        texture: &Texture,
        region: Region,
        halves: bool,
    ) -> Result<Readback, VulkanError> {
        self.device.ensure_alive("reading an image")?;
        if !texture.on(&self.device) {
            return Err(VulkanError::Misuse("a texture of another GPU"));
        }
        let region = region.within(texture.size());
        if region.width == 0 || region.height == 0 {
            return Err(VulkanError::Misuse("nothing to read back"));
        }
        let format = texture.format();
        let eight_bit = [vk::Format::R8G8B8A8_UNORM, vk::Format::B8G8R8A8_UNORM];
        let direct = halves || eight_bit.contains(&format.vk);
        let texel = if halves { 8 } else { 4 };
        let bytes = region.width as usize * region.height as usize * texel;
        // Kept between readbacks: on msm making and freeing a buffer each
        // holds back what the GPU draws next.
        let usage = vk::BufferUsageFlags::TRANSFER_DST;
        let mut mapped = match self
            .staging
            .take(|kept| kept.fits(bytes, usage, Host::Reads))
        {
            Some(kept) => kept,
            None => Mapped::new(&self.device, room_for(bytes), usage, Host::Reads)?,
        };
        mapped.spares = Some(Arc::clone(&self.staging));
        let mapped = Arc::new(mapped);
        if !texture.readable() {
            return Err(VulkanError::Misuse(
                "a dmabuf whose modifier cannot be copied from",
            ));
        }
        let converted = (!direct)
            .then(|| {
                Image::new(
                    &self.device,
                    u32::from_le_bytes(*b"AB24"),
                    (region.width, region.height),
                    vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC,
                    &self.heap,
                )
            })
            .transpose()?;
        let mut recording = self.begin()?;
        let buffer = recording.buffer;
        recording.touch(texture, Use::CopySource);
        let barrier = before(&mut recording, texture, Use::CopySource);
        self.barriers(buffer, &[barrier]);
        let (source, offset) = match converted {
            None => (texture.image(), region.offset()),
            Some(converted) => self.blit_converted(&mut recording, texture, region, converted),
        };
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let raw = &self.device.device;
        let copy = vk::BufferImageCopy::default()
            .image_subresource(layers)
            .image_offset(offset)
            .image_extent(region.extent());
        let to_host = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ);
        // SAFETY: the buffer is recording; the source is in the layout
        // copies read and the buffer holds the region.
        unsafe {
            raw.cmd_copy_image_to_buffer(
                buffer,
                source,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                mapped.buffer,
                &[copy],
            );
            raw.cmd_pipeline_barrier2(
                buffer,
                &vk::DependencyInfo::default().memory_barriers(&[to_host]),
            );
        }
        if let Some(release) = after(texture, Use::CopySource) {
            self.barriers(buffer, &[release]);
        }
        recording.keep(Arc::clone(&mapped));
        recording.keep(texture.clone());
        let ended = self.submit(recording, true)?;
        Ok(Readback {
            mapped,
            bytes,
            ended,
            width: region.width,
            height: region.height,
            swapped: direct && format.vk == vk::Format::B8G8R8A8_UNORM,
            opaque: !format.alpha,
            halves,
            converted: !direct,
        })
    }

    fn blit_converted(
        &self,
        recording: &mut Recording,
        texture: &Texture,
        region: Region,
        converted: Image,
    ) -> (vk::Image, vk::Offset3D) {
        let buffer = recording.buffer;
        let layers = vk::ImageSubresourceLayers::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .layer_count(1);
        let into = |old, new, src_access, dst_access| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                .src_access_mask(src_access)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
                .dst_access_mask(dst_access)
                .old_layout(old)
                .new_layout(new)
                .image(converted.image)
                .subresource_range(color_range())
        };
        self.barriers(
            buffer,
            &[into(
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::AccessFlags2::NONE,
                vk::AccessFlags2::TRANSFER_WRITE,
            )],
        );
        let far = |region: Region| vk::Offset3D {
            x: (region.x + region.width).cast_signed(),
            y: (region.y + region.height).cast_signed(),
            z: 1,
        };
        let whole = Region {
            x: 0,
            y: 0,
            width: region.width,
            height: region.height,
        };
        let blit = vk::ImageBlit::default()
            .src_subresource(layers)
            .src_offsets([region.offset(), far(region)])
            .dst_subresource(layers)
            .dst_offsets([whole.offset(), far(whole)]);
        // SAFETY: the buffer is recording; both images are in the layouts
        // named.
        unsafe {
            self.device.device.cmd_blit_image(
                buffer,
                texture.image(),
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                converted.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[blit],
                vk::Filter::NEAREST,
            );
        }
        self.barriers(
            buffer,
            &[into(
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                vk::AccessFlags2::TRANSFER_WRITE,
                vk::AccessFlags2::TRANSFER_READ,
            )],
        );
        let image = converted.image;
        recording.keep(converted);
        (image, whole.offset())
    }

    /// Has the next run wait for `sync_file` before any of its commands.
    pub fn wait(&mut self, sync_file: OwnedFd) {
        self.waits.push(sync_file);
    }

    /// Whether runs touching a dmabuf wait for its fences first.
    pub fn waits_on_dmabufs(&self) -> bool {
        self.implicit_sync
    }

    /// Whether a run submitted is not known to have ended: what it keeps
    /// alive is let go of at the first cleanup after it does.
    pub fn running(&self) -> bool {
        !self.device.is_lost() && self.runs.iter().any(|run| run.commands.ticket().is_some())
    }

    /// When the first buffer or memory kept for reuse is let go of, for
    /// what is kept while nothing is drawn not to stay for good.
    pub fn spares_until(&self) -> Option<Instant> {
        self.staging
            .until()
            .into_iter()
            .chain(self.heap.until())
            .min()
    }

    /// What the textures alive hold, by what each is for, most first; and
    /// how many bytes are kept for reuse.
    pub fn gpu_memory(&self) -> (Vec<Holding>, u64) {
        (
            self.held.holdings(),
            self.heap.unused() + self.staging.bytes(),
        )
    }

    /// Destroys the buffers and frees the memory kept for reuse longer than
    /// they are kept for.
    pub fn let_go_of_spares(&self, now: Instant) {
        self.staging.let_go(now);
        self.heap.let_go(now);
    }

    /// Destroys the buffers kept for reuse and the memory no image is in,
    /// for memory that runs short.
    pub fn let_go_of_all_spares(&self) {
        self.heap.let_go_of_empty();
        self.staging.let_go_of_all();
    }

    /// Allocates at most one spare shared image memory block toward
    /// `target_bytes` (capped to a small fraction of device-local memory) so
    /// later small-image allocations avoid main-thread allocation stalls.
    /// Returns `true` when a block was allocated.
    ///
    /// # Errors
    /// When the device is lost or has no matching device-local memory.
    pub fn warm_shared_block(&mut self, target_bytes: u64) -> Result<bool, VulkanError> {
        let bits = self.shared_image_memory_bits()?;
        self.heap.warm_shared_block(bits, target_bytes)
    }

    fn shared_image_memory_bits(&mut self) -> Result<u32, VulkanError> {
        if let Some(bits) = self.shared_image_memory_bits {
            return Ok(bits);
        }
        self.device.ensure_alive("probing image memory")?;
        let usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(vk::Format::R8G8B8A8_UNORM)
            .extent(vk::Extent3D {
                width: 1,
                height: 1,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let raw = &self.device.device;
        // SAFETY: the info is valid for the call.
        let image = unsafe { raw.create_image(&info, None) }
            .called_on(&self.device, "probing image memory")?;
        // SAFETY: the image was just created on this device.
        let requirements = unsafe { raw.get_image_memory_requirements(image) };
        // SAFETY: the image was never bound or used and is destroyed immediately.
        unsafe { raw.destroy_image(image, None) };
        self.shared_image_memory_bits = Some(requirements.memory_type_bits);
        Ok(requirements.memory_type_bits)
    }

    /// Lets go of what ended runs used.
    pub fn cleanup(&mut self) {
        let _ = self.timeline.read();
        for run in &self.runs {
            run.commands.known_done();
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // SAFETY: waiting for the device to go idle needs nothing.
        let _ = unsafe { self.device.device.device_wait_idle() };
        // Release pending command buffers before destroying samplers so no
        // live command buffer references them.
        self.open = None;
        self.runs.clear();
        self.uploads.clear();
        // SAFETY: the GPU is idle and no command buffers remain.
        unsafe {
            for sampler in self.samplers {
                self.device.device.destroy_sampler(sampler, None);
            }
        }
    }
}

pub(crate) fn push_standard(
    renderer: &Renderer,
    buffer: vk::CommandBuffer,
    layout: vk::PipelineLayout,
    standard: &Standard,
    format: vk::Format,
) {
    let standard = Standard {
        simple_corners: if renderer.simple_corners { 1.0 } else { 0.0 },
        dither_step: crate::format::dither_step(format),
        ..*standard
    };
    // SAFETY: the buffer is recording with `layout`, whose range covers the
    // standard push constants for both stages.
    unsafe {
        renderer.device.device.cmd_push_constants(
            buffer,
            layout,
            vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
            0,
            &standard.bytes(),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        rc::Rc,
        sync::{Arc, Weak},
    };

    use super::{Device, Released, Renderer};
    use crate::Priority;

    const ABGR: u32 = u32::from_le_bytes(*b"AB24");

    struct DropProbe {
        device: Weak<Device>,
        released: Weak<Released>,
        seen: Rc<Cell<Option<(usize, usize)>>>,
    }

    impl Drop for DropProbe {
        fn drop(&mut self) {
            self.seen.set(Some((
                self.device.strong_count(),
                self.released.strong_count(),
            )));
        }
    }

    fn drop_counts(device: &Arc<Device>, submit: bool) -> (usize, usize, usize) {
        let seen = Rc::new(Cell::new(None));
        let mut renderer = Renderer::new(device).expect("a renderer");
        let released = Arc::clone(&renderer.released);
        let target = renderer
            .create_texture(ABGR, (8, 8), "drop-order")
            .expect("a target");
        let mut frame = renderer.frame(&target, (8, 8)).expect("a frame");
        frame.solid(
            [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
            &[[0.0, 0.0, 8.0, 8.0]],
            [1.0; 4],
            false,
        );
        frame.keep(DropProbe {
            device: Arc::downgrade(device),
            released: Arc::downgrade(&released),
            seen: Rc::clone(&seen),
        });
        if submit {
            frame.finish().expect("frame submitted");
            renderer.flush().expect("frame flushed");
        } else {
            frame.record().expect("frame recorded");
        }
        let before = Arc::strong_count(device);
        drop(renderer);
        let (device_count, released_count) = seen.get().expect("probe dropped");
        (before, device_count, released_count)
    }

    #[test]
    fn renderer_drops_open_and_runs_before_pipelines_and_released() {
        let device = Device::open(None, Priority::Normal, true).expect("a Vulkan device");
        for (label, submit) in [("runs", true), ("open", false)] {
            let (before, device_count, released_count) = drop_counts(&device, submit);
            assert!(
                released_count >= 2,
                "renderer.released dropped before renderer.{label} (strong_count={released_count})"
            );
            assert!(
                device_count >= before - 1,
                "pipelines/device dropped before renderer.{label} ({device_count} vs before {before})"
            );
        }
    }

    #[test]
    fn ycbcr_conversion_outlives_pipelines_while_held() {
        let device = Device::open(None, Priority::Normal, true).expect("a Vulkan device");
        if !device.ycbcr {
            return;
        }
        let renderer = Renderer::new(&device).expect("a renderer");
        let ycbcr = crate::image::Ycbcr {
            format: ash::vk::Format::G8_B8R8_2PLANE_420_UNORM,
            encoding: crate::Encoding::default(),
            linear: false,
            midpoint: false,
        };
        let conversion = renderer
            .pipelines
            .conversion(ycbcr)
            .expect("a YCbCr conversion");
        let weak = Arc::downgrade(&conversion);
        drop(renderer);
        assert!(
            weak.upgrade().is_some(),
            "conversion must stay alive while held outside Pipelines"
        );
        drop(conversion);
        assert!(
            weak.upgrade().is_none(),
            "conversion must drop once the last reference is released"
        );
        assert_eq!(device.validation_errors(), 0);
    }

    #[test]
    fn abandon_rolls_back_own_layouts_and_resets_command_buffer() {
        let device = Device::open(None, Priority::Normal, true).expect("a Vulkan device");
        let mut renderer = Renderer::new(&device).expect("a renderer");
        let target = renderer
            .create_texture(ABGR, (8, 8), "abandon-target")
            .expect("a target");

        let mut frame = renderer.frame(&target, (8, 8)).expect("a frame");
        frame.solid(
            [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
            &[[0.0, 0.0, 8.0, 8.0]],
            [1.0, 0.0, 0.0, 1.0],
            false,
        );
        frame.record().expect("frame recorded");

        let super::Storage::Own(image) = &target.0.storage else {
            panic!("expected owned image");
        };
        assert_eq!(
            image.layout.get(),
            ash::vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
        );

        let recording = renderer.open.take().expect("open recording");
        renderer.abandon(recording);
        assert_eq!(image.layout.get(), ash::vk::ImageLayout::UNDEFINED);

        let mut next = renderer.frame(&target, (8, 8)).expect("next frame");
        next.solid(
            [[1.0, 0.0], [0.0, 1.0], [0.0, 0.0]],
            &[[0.0, 0.0, 8.0, 8.0]],
            [0.0, 0.0, 1.0, 1.0],
            false,
        );
        next.finish().expect("next frame finished");
        renderer.flush().expect("flushed cleanly");
        assert_eq!(device.validation_errors(), 0);
    }

    fn shared_texture_with_fd(
        renderer: &mut Renderer,
        flags: rustix::fs::OFlags,
    ) -> super::Texture {
        // SAFETY: no texture is reused.
        let (mut shared, _exported) = unsafe {
            renderer
                .export_dmabuf(ABGR, (8, 8), &[super::LINEAR], None)
                .expect("exported dmabuf")
        };
        let fd = rustix::fs::open("/dev/null", flags, rustix::fs::Mode::empty()).expect("open fd");
        let super::Storage::Shared { image } =
            &mut Arc::get_mut(&mut shared.0).expect("unique texture").storage
        else {
            panic!("expected shared storage");
        };
        image.files = vec![fd];
        shared
    }

    #[test]
    fn transient_export_sync_file_error_keeps_implicit_sync_enabled() {
        let Some(device) = crate::commands::open_gpu_device() else {
            return;
        };
        let mut renderer = Renderer::new(&device).expect("a renderer");
        assert!(renderer.implicit_sync);

        let shared_bad = shared_texture_with_fd(
            &mut renderer,
            rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC,
        );
        let mut recording = renderer.begin().expect("begin");
        recording.shared.push((shared_bad, super::Access::Read));
        let ended = renderer.submit(recording, false).expect("submit");
        assert!(
            renderer.implicit_sync,
            "EBADF on a single fd must not permanently disable implicit_sync"
        );
        ended.wait(None).expect("wait");

        let shared_enotty = shared_texture_with_fd(
            &mut renderer,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::CLOEXEC,
        );
        let mut recording = renderer.begin().expect("begin");
        recording.shared.push((shared_enotty, super::Access::Read));
        let ended = renderer.submit(recording, false).expect("submit");
        assert!(!renderer.implicit_sync, "ENOTTY must disable implicit_sync");
        ended.wait(None).expect("wait");
        drop(renderer);
        assert_eq!(device.validation_errors(), 0);
    }

    #[test]
    fn failed_export_retires_signaled_done_semaphore() {
        let device = Device::open(None, Priority::Normal, true).expect("a Vulkan device");
        let mut renderer = Renderer::new(&device).expect("a renderer");
        let recording = renderer.begin().expect("begin");
        let slot = recording.run;
        let before = renderer.runs[slot]
            .done
            .as_ref()
            .expect("done semaphore")
            .semaphore;
        let signal = [renderer.runs[slot]
            .done
            .as_ref()
            .expect("done semaphore")
            .wait_info(ash::vk::PipelineStageFlags2::ALL_COMMANDS)];
        renderer.runs[slot]
            .commands
            .submit(&[], &signal)
            .expect("submit");
        let failed = renderer.runs[slot].finish_export(
            &device,
            Err(crate::VulkanError::Call(
                "handing out a sync file",
                ash::vk::Result::ERROR_TOO_MANY_OBJECTS,
            )),
        );
        assert!(failed.is_err());
        let after = renderer.runs[slot]
            .done
            .as_ref()
            .expect("replacement done semaphore")
            .semaphore;
        assert_ne!(
            after, before,
            "failed export must retire the signaled done semaphore"
        );
        renderer.runs[slot].commands.wait(None).expect("first wait");

        let reused = renderer.begin().expect("reused begin");
        assert_eq!(reused.run, slot);
        let ended = renderer.submit(reused, true).expect("reused submit");
        ended.wait(None).expect("reused wait");
        drop(renderer);
        assert_eq!(device.validation_errors(), 0);
    }

    #[test]
    fn implicit_sync_unsupported_error_classification() {
        use rustix::io::Errno;

        assert!(super::is_implicit_sync_unsupported(&Errno::NOTTY.into()));
        assert!(super::is_implicit_sync_unsupported(
            &Errno::OPNOTSUPP.into()
        ));
        assert!(!super::is_implicit_sync_unsupported(&Errno::MFILE.into()));
        assert!(!super::is_implicit_sync_unsupported(&Errno::NOMEM.into()));
        assert!(!super::is_implicit_sync_unsupported(&Errno::BADF.into()));
    }
}
