//! The Vulkan renderer as Smithay's renderer traits have it, so that damage
//! tracking, Smithay's elements and the DRM compositor draw with it as they
//! do with GLES. Frames place quads as the GLES renderer does, so that the
//! matrices the compositor's shaders are given line up the same.

#![expect(unsafe_code, reason = "shared memory is read through a raw pointer")]

use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    marker::PhantomData,
    os::fd::OwnedFd,
    sync::Arc,
    time::Duration,
};

use glam::{Affine2, Mat3, Vec2};
use meridian_vulkan::{self as vulkan, Region, Shader, Standard, VulkanError};
use smithay::{
    backend::{
        allocator::{
            Buffer as _, Format, Fourcc, Modifier,
            dmabuf::{Dmabuf, WeakDmabuf},
            format::FormatSet,
        },
        renderer::{
            Bind, Color32F, ContextId, DebugFlags, ExportMem, Frame, ImportDma, ImportDmaWl,
            ImportMem, ImportMemWl, Offscreen, Renderer, RendererSuper, Texture, TextureFilter,
            TextureMapping,
            sync::{Fence, Interrupted, SyncPoint},
        },
    },
    reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm},
    utils::{Buffer as BufferCoord, Physical, Rectangle, Size, Transform},
    wayland::{
        compositor::SurfaceData,
        shm::{BufferAccessError, shm_format_to_fourcc, with_buffer_contents},
    },
};

#[derive(Debug, thiserror::Error)]
pub enum VulkanRenderError {
    #[error(transparent)]
    Vulkan(#[from] VulkanError),
    #[error("the format {0:?} is not one the GPU draws")]
    Format(Fourcc),
    #[error("the shared memory format {0:?} is not one the GPU draws")]
    ShmFormat(wl_shm::Format),
    #[error("the shared memory buffer cannot be read: {0}")]
    Shm(#[from] BufferAccessError),
    #[error("a texture whose dmabuf cannot be read back")]
    Unreadable,
}

/// A texture of the Vulkan renderer.
#[derive(Debug, Clone)]
pub struct VulkanTexture(pub vulkan::Texture);

impl Texture for VulkanTexture {
    fn width(&self) -> u32 {
        self.0.size().0
    }

    fn height(&self) -> u32 {
        self.0.size().1
    }

    fn format(&self) -> Option<Fourcc> {
        Fourcc::try_from(self.0.format().fourcc).ok()
    }
}

/// What a frame is drawn into: a texture, or a dmabuf taken in to draw
/// into.
#[derive(Debug)]
pub struct VulkanTarget<'buffer> {
    texture: VulkanTexture,
    _buffer: PhantomData<&'buffer mut ()>,
}

impl Texture for VulkanTarget<'_> {
    fn width(&self) -> u32 {
        self.texture.width()
    }

    fn height(&self) -> u32 {
        self.texture.height()
    }

    fn format(&self) -> Option<Fourcc> {
        self.texture.format()
    }
}

/// A frame's end: when the run that draws it ends, and its sync file where
/// one was taken out.
#[derive(Debug)]
pub struct RunEnd(vulkan::Ended);

impl Fence for RunEnd {
    fn is_signaled(&self) -> bool {
        self.0.reached().unwrap_or(true)
    }

    fn wait(&self) -> Result<(), Interrupted> {
        self.0.wait(None).map_err(|_| Interrupted)
    }

    fn is_exportable(&self) -> bool {
        self.0.sync_file().is_some()
    }

    fn export(&self) -> Option<OwnedFd> {
        self.0.sync_file()?.try_clone_to_owned().ok()
    }
}

fn to_wait(core: &vulkan::Renderer, sync: &SyncPoint) -> Option<OwnedFd> {
    if sync.get::<RunEnd>().is_some_and(|end| end.0.of(core)) {
        return None;
    }
    let sync_file = sync.export();
    if sync_file.is_none() {
        let _ = sync.wait();
    }
    sync_file
}

/// A picture read back, its bytes once the copy ends.
#[derive(Debug)]
pub struct VulkanMapping {
    readback: Readback,
    format: Fourcc,
    bytes: OnceCell<Vec<u8>>,
}

/// `Readback` holds the GPU's buffer, which has no `Debug` of its own.
pub struct Readback(vulkan::Readback);

impl std::fmt::Debug for Readback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Readback")
            .field("size", &self.0.size())
            .finish()
    }
}

impl Texture for VulkanMapping {
    fn width(&self) -> u32 {
        self.readback.0.size().0
    }

    fn height(&self) -> u32 {
        self.readback.0.size().1
    }

    fn format(&self) -> Option<Fourcc> {
        Some(self.format)
    }
}

impl TextureMapping for VulkanMapping {
    fn flipped(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
struct Override {
    shader: &'static Shader,
    block: Vec<u8>,
}

fn readable(format: Fourcc) -> Option<(bool, bool)> {
    match format {
        Fourcc::Abgr8888 => Some((false, true)),
        Fourcc::Xbgr8888 => Some((false, false)),
        Fourcc::Argb8888 => Some((true, true)),
        Fourcc::Xrgb8888 => Some((true, false)),
        _ => None,
    }
}

pub struct VulkanRenderer {
    core: vulkan::Renderer,
    context: ContextId<VulkanTexture>,
    debug: DebugFlags,
    imported: HashMap<WeakDmabuf, VulkanTexture>,
    targets: HashMap<WeakDmabuf, VulkanTexture>,
    formats: FormatSet,
    render_formats: FormatSet,
    name: String,
}

impl std::fmt::Debug for VulkanRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VulkanRenderer").finish_non_exhaustive()
    }
}

fn format_set(formats: Vec<(u32, u64)>) -> FormatSet {
    formats
        .into_iter()
        .filter_map(|(fourcc, modifier)| {
            Some(Format {
                code: Fourcc::try_from(fourcc).ok()?,
                modifier: Modifier::from(modifier),
            })
        })
        .collect()
}

impl VulkanRenderer {
    /// # Errors
    /// When the GPU cannot make the renderer.
    pub fn new(device: &Arc<vulkan::Device>) -> Result<Self, VulkanRenderError> {
        let core = vulkan::Renderer::new(device)?;
        let sampled = vulkan::vk::ImageUsageFlags::SAMPLED;
        let drawn = vulkan::vk::ImageUsageFlags::COLOR_ATTACHMENT;
        Ok(Self {
            formats: format_set(core.dmabuf_formats(sampled)),
            render_formats: format_set(core.dmabuf_formats(drawn)),
            name: device.name(),
            core,
            context: ContextId::new(),
            debug: DebugFlags::empty(),
            imported: HashMap::new(),
            targets: HashMap::new(),
        })
    }

    /// Makes `shader` known, to draw with.
    ///
    /// # Errors
    /// When the GPU refuses it.
    pub fn register(&self, shader: &Shader) -> Result<(), VulkanRenderError> {
        Ok(self.core.register(shader)?)
    }

    /// The formats and modifiers of dmabufs it draws into.
    pub fn render_formats(&self) -> &FormatSet {
        &self.render_formats
    }

    /// Submits the frames drawn into textures of the GPU's own and not
    /// submitted yet.
    pub fn flush(&mut self) {
        if let Err(error) = self.core.flush() {
            tracing::warn!("frames drawn were not run: {error}");
        }
    }

    /// How long the GPU took over what ended since this was last asked.
    pub fn take_gpu_time(&mut self) -> Option<Duration> {
        self.core.take_gpu_time()
    }

    /// The GPU's name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How many errors the validation layers found, when they check it.
    pub fn validation_errors(&self) -> usize {
        self.core.device().validation_errors()
    }

    fn take_in(
        &mut self,
        dmabuf: &Dmabuf,
        target: bool,
    ) -> Result<VulkanTexture, VulkanRenderError> {
        let planes: Vec<vulkan::Plane<'_>> = dmabuf
            .handles()
            .zip(dmabuf.offsets())
            .zip(dmabuf.strides())
            .map(|((fd, offset), stride)| vulkan::Plane { fd, offset, stride })
            .collect();
        let format = dmabuf.format();
        let size = dmabuf.size();
        let texture = self.core.import_dmabuf(
            &vulkan::Dmabuf {
                width: size.w as u32,
                height: size.h as u32,
                fourcc: format.code as u32,
                modifier: format.modifier.into(),
                planes: &planes,
            },
            dmabuf.y_inverted(),
            target,
        )?;
        Ok(VulkanTexture(texture))
    }

    fn mapping(
        &mut self,
        texture: &vulkan::Texture,
        region: Rectangle<i32, BufferCoord>,
        format: Fourcc,
    ) -> Result<VulkanMapping, VulkanRenderError> {
        if readable(format).is_none() {
            return Err(VulkanRenderError::Format(format));
        }
        if !texture.readable() {
            return Err(VulkanRenderError::Unreadable);
        }
        let region = Region {
            x: region.loc.x.max(0) as u32,
            y: region.loc.y.max(0) as u32,
            width: region.size.w.max(0) as u32,
            height: region.size.h.max(0) as u32,
        };
        Ok(VulkanMapping {
            readback: Readback(self.core.read(texture, region)?),
            format,
            bytes: OnceCell::new(),
        })
    }
}

impl RendererSuper for VulkanRenderer {
    type Error = VulkanRenderError;
    type TextureId = VulkanTexture;
    type Framebuffer<'buffer> = VulkanTarget<'buffer>;
    type Frame<'frame, 'buffer>
        = VulkanFrame<'frame>
    where
        'buffer: 'frame,
        Self: 'frame;
}

fn projection(size: Size<i32, Physical>, transform: Transform) -> Mat3 {
    let size = transform.transform_size(size);
    let (w, h) = (size.w as f32, size.h as f32);
    let ortho = Affine2::from_cols_array(&[2.0 / w, 0.0, 0.0, -2.0 / h, -1.0, 1.0]);
    let flip180 = Affine2::from_cols_array(&[1.0, 0.0, 0.0, -1.0, 0.0, 0.0]);
    Mat3::from(flip180 * transform.matrix() * ortho)
}

fn texture_matrix(
    src: Rectangle<f64, BufferCoord>,
    dst: Rectangle<i32, Physical>,
    texture: Size<i32, BufferCoord>,
    transform: Transform,
) -> Mat3 {
    let turned = transform.transform_size(src.size);
    let scale = turned.to_f64() / dst.size.to_f64();
    let translation = match transform {
        Transform::Normal | Transform::Flipped90 => Vec2::ZERO,
        Transform::_90 => Vec2::new(0.0, turned.w as f32),
        Transform::_180 => Vec2::new(turned.w as f32, turned.h as f32),
        Transform::_270 => Vec2::new(turned.h as f32, 0.0),
        Transform::Flipped => Vec2::new(turned.w as f32, 0.0),
        Transform::Flipped180 => Vec2::new(0.0, turned.h as f32),
        Transform::Flipped270 => Vec2::new(turned.h as f32, turned.w as f32),
    };
    let matrix = Affine2::from_scale(Vec2::new(
        (1.0 / f64::from(texture.w)) as f32,
        (1.0 / f64::from(texture.h)) as f32,
    )) * Affine2::from_translation(Vec2::new(src.loc.x as f32, src.loc.y as f32))
        * Affine2::from_translation(translation)
        * transform.matrix()
        * Affine2::from_scale(Vec2::new(scale.x as f32, scale.y as f32));
    Mat3::from(matrix)
}

fn affine(matrix: Mat3) -> vulkan::Affine {
    [
        [matrix.x_axis.x, matrix.x_axis.y],
        [matrix.y_axis.x, matrix.y_axis.y],
        [matrix.z_axis.x, matrix.z_axis.y],
    ]
}

fn instances(
    damage: &[Rectangle<i32, Physical>],
    size: Size<i32, Physical>,
    origin: (i32, i32),
) -> Vec<[f32; 4]> {
    damage
        .iter()
        .filter_map(|rect| {
            let loc = rect.loc.constrain(Rectangle::from_size(size));
            let clamped = rect.size.clamp((0, 0), (size.to_point() - loc).to_size());
            (clamped.w > 0 && clamped.h > 0).then(|| {
                [
                    (origin.0 + loc.x) as f32,
                    (origin.1 + loc.y) as f32,
                    clamped.w as f32,
                    clamped.h as f32,
                ]
            })
        })
        .collect()
}

impl Renderer for VulkanRenderer {
    fn context_id(&self) -> ContextId<VulkanTexture> {
        self.context.clone()
    }

    fn downscale_filter(&mut self, filter: TextureFilter) -> Result<(), Self::Error> {
        self.core.downscale = match filter {
            TextureFilter::Linear => vulkan::Filter::Linear,
            TextureFilter::Nearest => vulkan::Filter::Nearest,
        };
        Ok(())
    }

    fn upscale_filter(&mut self, filter: TextureFilter) -> Result<(), Self::Error> {
        self.core.upscale = match filter {
            TextureFilter::Linear => vulkan::Filter::Linear,
            TextureFilter::Nearest => vulkan::Filter::Nearest,
        };
        Ok(())
    }

    fn set_debug_flags(&mut self, flags: DebugFlags) {
        self.debug = flags;
    }

    fn debug_flags(&self) -> DebugFlags {
        self.debug
    }

    fn render<'frame, 'buffer>(
        &'frame mut self,
        framebuffer: &'frame mut VulkanTarget<'buffer>,
        output_size: Size<i32, Physical>,
        dst_transform: Transform,
    ) -> Result<VulkanFrame<'frame>, Self::Error>
    where
        'buffer: 'frame,
    {
        let tint = if self.debug.contains(DebugFlags::TINT) {
            1.0
        } else {
            0.0
        };
        let context = self.context.clone();
        let frame = self.core.frame(
            &framebuffer.texture.0,
            (output_size.w.max(0) as u32, output_size.h.max(0) as u32),
        )?;
        Ok(VulkanFrame {
            frame: Some(frame),
            context,
            projection: projection(output_size, dst_transform),
            transform: dst_transform,
            size: dst_transform.transform_size(output_size),
            tint,
            program: None,
        })
    }

    fn wait(&mut self, sync: &SyncPoint) -> Result<(), Self::Error> {
        if let Some(sync_file) = to_wait(&self.core, sync) {
            self.core.wait(sync_file);
        }
        Ok(())
    }

    fn cleanup_texture_cache(&mut self) -> Result<(), Self::Error> {
        self.imported.retain(|dmabuf, _| !dmabuf.is_gone());
        self.targets.retain(|dmabuf, _| !dmabuf.is_gone());
        self.core.cleanup();
        Ok(())
    }
}

pub struct VulkanFrame<'frame> {
    frame: Option<vulkan::Frame<'frame>>,
    context: ContextId<VulkanTexture>,
    projection: Mat3,
    transform: Transform,
    size: Size<i32, Physical>,
    tint: f32,
    program: Option<Override>,
}

impl std::fmt::Debug for VulkanFrame<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VulkanFrame")
            .field("size", &self.size)
            .field("transform", &self.transform)
            .finish_non_exhaustive()
    }
}

impl<'frame> VulkanFrame<'frame> {
    fn core(&mut self) -> &mut vulkan::Frame<'frame> {
        self.frame
            .as_mut()
            .unwrap_or_else(|| unreachable!("a frame is only taken when finished"))
    }

    fn standard(&self, matrix: Mat3, tex_matrix: Mat3, alpha: f32) -> Standard {
        Standard {
            matrix: affine(matrix),
            tex_matrix: affine(tex_matrix),
            alpha,
            tint: self.tint,
            ..Standard::default()
        }
    }

    /// Draws textures with `shader` and `block` until the override is
    /// cleared, rather than as they are.
    pub fn override_texture_program(&mut self, shader: &'static Shader, block: Vec<u8>) {
        self.program = Some(Override { shader, block });
    }

    pub fn clear_texture_program(&mut self) {
        self.program = None;
    }

    /// Draws `texture` as the GLES renderer's `render_texture_from_to` does,
    /// with `program` and its uniform block when given, else with the
    /// override, else as it is.
    ///
    /// # Errors
    /// When the GPU fails to take the draw.
    #[expect(clippy::too_many_arguments, reason = "the GLES renderer's arguments")]
    pub fn render_texture_with(
        &mut self,
        texture: &VulkanTexture,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        transform: Transform,
        alpha: f32,
        program: Option<(&'static Shader, &[u8])>,
    ) -> Result<(), VulkanRenderError> {
        let size = texture.size();
        if src.size.is_empty() || size.is_empty() {
            return Ok(());
        }
        let matrix =
            self.projection * Mat3::from_translation(Vec2::new(dst.loc.x as f32, dst.loc.y as f32));
        let mut tex_matrix = texture_matrix(src, dst, size, transform);
        if texture.0.y_inverted() {
            tex_matrix =
                Mat3::from_cols_array(&[1.0, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 1.0]) * tex_matrix;
        }
        let standard = self.standard(matrix, tex_matrix, alpha);
        let overridden = self.program.clone();
        let program: Option<(&'static Shader, &[u8])> = program.or(overridden
            .as_ref()
            .map(|program| (program.shader, program.block.as_slice())));
        // As the GLES renderer splits it: blending only where the texture
        // may let what is under it show.
        let whole = (alpha - 1.0).abs() < f32::EPSILON;
        let implicit_opaque = !texture.0.format().alpha && whole;
        let (opaque, translucent) = if implicit_opaque && program.is_none() {
            (damage.to_vec(), Vec::new())
        } else if !whole || opaque_regions.is_empty() {
            (Vec::new(), damage.to_vec())
        } else {
            let translucent = Rectangle::subtract_rects_many(
                damage.iter().copied(),
                opaque_regions.iter().copied(),
            );
            let opaque =
                Rectangle::subtract_rects_many(damage.iter().copied(), translucent.iter().copied());
            (opaque, translucent)
        };
        for (rects, blend) in [(translucent, true), (opaque, false)] {
            let rects = instances(&rects, dst.size, (0, 0));
            if rects.is_empty() {
                continue;
            }
            match program {
                Some((shader, block)) => self.core().effect_block(
                    shader,
                    block,
                    Some(&texture.0),
                    standard,
                    &rects,
                    blend,
                )?,
                None => self.core().texture(&texture.0, standard, &rects, blend)?,
            }
        }
        Ok(())
    }

    /// Draws `shader` over `dst` as the GLES renderer's
    /// `render_pixel_shader_to` does, its coordinates across `src` of a
    /// space `size` large.
    ///
    /// # Errors
    /// When the GPU fails to take the draw.
    #[expect(clippy::too_many_arguments, reason = "the GLES renderer's arguments")]
    pub fn render_pixel_shader_to(
        &mut self,
        shader: &'static Shader,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        size: Size<i32, BufferCoord>,
        damage: Option<&[Rectangle<i32, Physical>]>,
        alpha: f32,
        block: &[u8],
    ) -> Result<(), VulkanRenderError> {
        let whole = [Rectangle::from_size(dst.size)];
        let rects = instances(damage.unwrap_or(&whole), dst.size, (0, 0));
        let matrix =
            self.projection * Mat3::from_translation(Vec2::new(dst.loc.x as f32, dst.loc.y as f32));
        let tex_matrix = texture_matrix(src, dst, size, Transform::Normal);
        let standard = self.standard(matrix, tex_matrix, alpha);
        self.core()
            .effect_block(shader, block, None, standard, &rects, true)?;
        Ok(())
    }
}

impl Frame for VulkanFrame<'_> {
    type Error = VulkanRenderError;
    type TextureId = VulkanTexture;

    fn context_id(&self) -> ContextId<VulkanTexture> {
        self.context.clone()
    }

    fn clear(
        &mut self,
        color: Color32F,
        at: &[Rectangle<i32, Physical>],
    ) -> Result<(), Self::Error> {
        let rects = instances(at, self.size, (0, 0));
        let matrix = affine(self.projection);
        self.core().solid(matrix, &rects, color.components(), false);
        Ok(())
    }

    fn draw_solid(
        &mut self,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        color: Color32F,
    ) -> Result<(), Self::Error> {
        let rects = instances(damage, dst.size, (dst.loc.x, dst.loc.y));
        let matrix = affine(self.projection);
        let blend = !color.is_opaque();
        self.core().solid(matrix, &rects, color.components(), blend);
        Ok(())
    }

    fn render_texture_from_to(
        &mut self,
        texture: &VulkanTexture,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        src_transform: Transform,
        alpha: f32,
    ) -> Result<(), Self::Error> {
        self.render_texture_with(
            texture,
            src,
            dst,
            damage,
            opaque_regions,
            src_transform,
            alpha,
            None,
        )
    }

    fn transformation(&self) -> Transform {
        self.transform
    }

    fn output_size(&self) -> Size<i32, Physical> {
        self.size
    }

    fn wait(&mut self, sync: &SyncPoint) -> Result<(), Self::Error> {
        let frame = self.core();
        if let Some(sync_file) = to_wait(frame.renderer(), sync) {
            frame.wait(sync_file);
        }
        Ok(())
    }

    fn finish(mut self) -> Result<SyncPoint, Self::Error> {
        let frame = self
            .frame
            .take()
            .unwrap_or_else(|| unreachable!("a frame is finished once"));
        Ok(SyncPoint::from(RunEnd(frame.finish()?)))
    }
}

impl Drop for VulkanFrame<'_> {
    fn drop(&mut self) {
        if let Some(frame) = self.frame.take()
            && let Err(error) = frame.finish()
        {
            tracing::warn!("a frame dropped unfinished was not drawn: {error}");
        }
    }
}

impl Bind<VulkanTexture> for VulkanRenderer {
    fn bind<'a>(&mut self, target: &'a mut VulkanTexture) -> Result<VulkanTarget<'a>, Self::Error> {
        Ok(VulkanTarget {
            texture: target.clone(),
            _buffer: PhantomData,
        })
    }
}

impl Bind<Dmabuf> for VulkanRenderer {
    fn bind<'a>(&mut self, target: &'a mut Dmabuf) -> Result<VulkanTarget<'a>, Self::Error> {
        let weak = target.weak();
        let texture = if let Some(texture) = self.targets.get(&weak) {
            texture.clone()
        } else {
            let texture = self.take_in(target, true)?;
            self.targets.insert(weak, texture.clone());
            texture
        };
        Ok(VulkanTarget {
            texture,
            _buffer: PhantomData,
        })
    }

    fn supported_formats(&self) -> Option<FormatSet> {
        Some(self.render_formats.clone())
    }
}

impl Offscreen<VulkanTexture> for VulkanRenderer {
    fn create_buffer(
        &mut self,
        format: Fourcc,
        size: Size<i32, BufferCoord>,
    ) -> Result<VulkanTexture, Self::Error> {
        let texture = self
            .core
            .create_texture(format as u32, (size.w.max(1) as u32, size.h.max(1) as u32))
            .map_err(|error| match error {
                VulkanError::Format(_) => VulkanRenderError::Format(format),
                error => VulkanRenderError::Vulkan(error),
            })?;
        Ok(VulkanTexture(texture))
    }
}

impl ImportMem for VulkanRenderer {
    fn import_memory(
        &mut self,
        data: &[u8],
        format: Fourcc,
        size: Size<i32, BufferCoord>,
        flipped: bool,
    ) -> Result<VulkanTexture, Self::Error> {
        let fourcc = format as u32;
        let pixel = vulkan::format_of(fourcc)
            .ok_or(VulkanRenderError::Format(format))?
            .bytes_per_pixel();
        let (width, height) = (size.w.max(0) as u32, size.h.max(0) as u32);
        let texture = self.core.import_memory(
            data,
            fourcc,
            (width, height),
            width as usize * pixel,
            flipped,
        )?;
        Ok(VulkanTexture(texture))
    }

    fn update_memory(
        &mut self,
        texture: &VulkanTexture,
        data: &[u8],
        region: Rectangle<i32, BufferCoord>,
    ) -> Result<(), Self::Error> {
        let (width, _) = texture.0.size();
        let pixel = texture.0.format().bytes_per_pixel();
        self.core.upload(
            &texture.0,
            data,
            width as usize * pixel,
            &[Region {
                x: region.loc.x.max(0) as u32,
                y: region.loc.y.max(0) as u32,
                width: region.size.w.max(0) as u32,
                height: region.size.h.max(0) as u32,
            }],
        )?;
        Ok(())
    }

    fn mem_formats(&self) -> Box<dyn Iterator<Item = Fourcc>> {
        Box::new(
            vulkan::FOURCCS
                .into_iter()
                .filter_map(|fourcc| Fourcc::try_from(fourcc).ok()),
        )
    }
}

type ShmCache = RefCell<HashMap<ContextId<VulkanTexture>, VulkanTexture>>;

impl ImportMemWl for VulkanRenderer {
    fn import_shm_buffer(
        &mut self,
        buffer: &WlBuffer,
        surface: Option<&SurfaceData>,
        damage: &[Rectangle<i32, BufferCoord>],
    ) -> Result<VulkanTexture, Self::Error> {
        let cache = surface.map(|surface| surface.data_map.get_or_insert(ShmCache::default));
        let context = self.context.clone();
        with_buffer_contents(buffer, |pointer, length, data| {
            let fourcc = shm_format_to_fourcc(data.format)
                .ok_or(VulkanRenderError::ShmFormat(data.format))?;
            let format = vulkan::format_of(fourcc as u32)
                .ok_or(VulkanRenderError::ShmFormat(data.format))?;
            let (width, height) = (data.width.max(0) as u32, data.height.max(0) as u32);
            let stride = data.stride.max(0) as usize;
            let offset = data.offset.max(0) as usize;
            let needed = offset
                + (height as usize).saturating_sub(1) * stride
                + width as usize * format.bytes_per_pixel();
            if needed > length {
                return Err(VulkanRenderError::ShmFormat(data.format));
            }
            // SAFETY: the pool is mapped for `length` bytes through the
            // call, and its owner checked the buffer lies within it.
            let pixels = unsafe { std::slice::from_raw_parts(pointer, length) };
            let pixels = &pixels[offset..];
            let cached = cache
                .and_then(|cache| cache.borrow().get(&context).cloned())
                .filter(|texture| {
                    texture.0.size() == (width, height)
                        && texture.0.format().fourcc == format.fourcc
                });
            if let Some(texture) = cached {
                let regions: Vec<Region> = if damage.is_empty() {
                    vec![Region {
                        x: 0,
                        y: 0,
                        width,
                        height,
                    }]
                } else {
                    let buffer =
                        Rectangle::from_size((width.cast_signed(), height.cast_signed()).into());
                    damage
                        .iter()
                        .filter_map(|rect| rect.intersection(buffer))
                        .map(|rect| Region {
                            x: rect.loc.x as u32,
                            y: rect.loc.y as u32,
                            width: rect.size.w as u32,
                            height: rect.size.h as u32,
                        })
                        .collect()
                };
                self.core.upload(&texture.0, pixels, stride, &regions)?;
                Ok(texture)
            } else {
                let texture = VulkanTexture(self.core.import_memory(
                    pixels,
                    fourcc as u32,
                    (width, height),
                    stride,
                    false,
                )?);
                if let Some(cache) = cache {
                    cache.borrow_mut().insert(context.clone(), texture.clone());
                }
                Ok(texture)
            }
        })?
    }
}

impl ImportDma for VulkanRenderer {
    fn dmabuf_formats(&self) -> FormatSet {
        self.formats.clone()
    }

    fn import_dmabuf(
        &mut self,
        dmabuf: &Dmabuf,
        _damage: Option<&[Rectangle<i32, BufferCoord>]>,
    ) -> Result<VulkanTexture, Self::Error> {
        let weak = dmabuf.weak();
        if let Some(texture) = self.imported.get(&weak) {
            return Ok(texture.clone());
        }
        let texture = self.take_in(dmabuf, false)?;
        self.imported.insert(weak, texture.clone());
        Ok(texture)
    }
}

impl ImportDmaWl for VulkanRenderer {}

impl ExportMem for VulkanRenderer {
    type TextureMapping = VulkanMapping;

    fn copy_framebuffer(
        &mut self,
        target: &VulkanTarget<'_>,
        region: Rectangle<i32, BufferCoord>,
        format: Fourcc,
    ) -> Result<VulkanMapping, Self::Error> {
        let texture = target.texture.0.clone();
        self.mapping(&texture, region, format)
    }

    fn copy_texture(
        &mut self,
        texture: &VulkanTexture,
        region: Rectangle<i32, BufferCoord>,
        format: Fourcc,
    ) -> Result<VulkanMapping, Self::Error> {
        self.mapping(&texture.0, region, format)
    }

    fn can_read_texture(&mut self, texture: &VulkanTexture) -> Result<bool, Self::Error> {
        Ok(texture.0.readable())
    }

    fn map_texture<'a>(&mut self, mapping: &'a VulkanMapping) -> Result<&'a [u8], Self::Error> {
        if let Some(bytes) = mapping.bytes.get() {
            return Ok(bytes);
        }
        let mut bytes = mapping.readback.0.rgba()?;
        let (swapped, alpha) =
            readable(mapping.format).ok_or(VulkanRenderError::Format(mapping.format))?;
        for pixel in bytes.chunks_exact_mut(4) {
            if swapped {
                pixel.swap(0, 2);
            }
            if !alpha {
                pixel[3] = u8::MAX;
            }
        }
        Ok(mapping.bytes.get_or_init(|| bytes))
    }
}
