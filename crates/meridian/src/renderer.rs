//! The renderer outputs are drawn with: GLES, or Vulkan, as Smithay's
//! renderer traits have both, chosen when the GPU is opened. The
//! compositor's shaders are programs on either, each given its parameters
//! as one struct.

pub mod vulkan;

use std::marker::PhantomData;

use meridian_vulkan::{Params, Shader};
use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf, format::FormatSet},
        renderer::{
            Bind, Color32F, ContextId, DebugFlags, ExportMem, Frame, ImportDma, ImportDmaWl,
            ImportMem, ImportMemWl, Offscreen, Renderer, RendererSuper, Texture, TextureFilter,
            TextureMapping,
            gles::{
                GlesError, GlesFrame, GlesMapping, GlesPixelProgram, GlesRenderer, GlesTarget,
                GlesTexProgram, GlesTexture, Uniform, UniformName,
            },
            sync::SyncPoint,
        },
    },
    reexports::wayland_server::protocol::wl_buffer::WlBuffer,
    utils::{Buffer as BufferCoord, Physical, Rectangle, Size, Transform},
    wayland::compositor::SurfaceData,
};

use self::vulkan::{
    VulkanFrame, VulkanMapping, VulkanRenderError, VulkanRenderer, VulkanTarget, VulkanTexture,
};

/// The compositor's shaders, put together and compiled by build.rs.
pub mod programs {
    include!(concat!(env!("OUT_DIR"), "/shaders/programs.rs"));
}

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error(transparent)]
    Gles(#[from] GlesError),
    #[error(transparent)]
    Vulkan(#[from] VulkanRenderError),
    #[error("a texture, target or program of the other renderer")]
    Mismatch,
    #[error("what is drawn into has no size")]
    NoSize,
}

impl From<smithay::backend::renderer::damage::Error<RenderError>> for RenderError {
    fn from(error: smithay::backend::renderer::damage::Error<RenderError>) -> Self {
        match error {
            smithay::backend::renderer::damage::Error::Rendering(error) => error,
            smithay::backend::renderer::damage::Error::OutputNoMode(_) => Self::NoSize,
        }
    }
}

#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one renderer for the whole session, never moved about"
)]
pub enum GpuRenderer {
    Gles(GlesRenderer),
    Vulkan(VulkanRenderer),
}

#[derive(Debug, Clone)]
pub enum GpuTexture {
    Gles(GlesTexture),
    Vulkan(VulkanTexture),
}

#[derive(Debug)]
pub enum GpuTarget<'buffer> {
    Gles(GlesTarget<'buffer>),
    Vulkan(VulkanTarget<'buffer>),
}

#[derive(Debug)]
pub enum GpuFrame<'frame, 'buffer> {
    Gles(GlesFrame<'frame, 'buffer>),
    Vulkan(VulkanFrame<'frame>),
}

#[derive(Debug)]
pub enum GpuMapping {
    Gles(GlesMapping),
    Vulkan(VulkanMapping),
}

impl GpuRenderer {
    /// The formats and modifiers of dmabufs it draws into.
    pub fn dmabuf_render_formats(&self) -> FormatSet {
        match self {
            Self::Gles(renderer) => renderer.egl_context().dmabuf_render_formats().clone(),
            Self::Vulkan(renderer) => renderer.render_formats().clone(),
        }
    }

    /// Which renderer it is, and on what GPU where it knows.
    pub fn describe(&self) -> String {
        match self {
            Self::Gles(_) => "GLES".to_owned(),
            Self::Vulkan(renderer) => format!("Vulkan\n{}", renderer.name()),
        }
    }

    /// Has the GPU run what was drawn and not handed on yet: a renderer
    /// that gathers its frames and submits them together waits for this
    /// once the compositor's frame is drawn.
    pub fn flush(&mut self) {
        if let Self::Vulkan(renderer) = self {
            renderer.flush();
        }
    }

    /// How long the GPU took over what it finished drawing since this was
    /// last asked, where it says.
    pub fn take_gpu_time(&mut self) -> Option<std::time::Duration> {
        match self {
            Self::Gles(_) => None,
            Self::Vulkan(renderer) => renderer.take_gpu_time(),
        }
    }

    /// How many errors Vulkan's validation layers found in how it drew,
    /// when they check it.
    pub fn validation_errors(&self) -> usize {
        match self {
            Self::Gles(_) => 0,
            Self::Vulkan(renderer) => renderer.validation_errors(),
        }
    }
}

impl Texture for GpuTexture {
    fn width(&self) -> u32 {
        match self {
            Self::Gles(texture) => texture.width(),
            Self::Vulkan(texture) => texture.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            Self::Gles(texture) => texture.height(),
            Self::Vulkan(texture) => texture.height(),
        }
    }

    fn format(&self) -> Option<Fourcc> {
        match self {
            Self::Gles(texture) => texture.format(),
            Self::Vulkan(texture) => texture.format(),
        }
    }
}

impl Texture for GpuTarget<'_> {
    fn width(&self) -> u32 {
        match self {
            Self::Gles(target) => target.width(),
            Self::Vulkan(target) => target.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            Self::Gles(target) => target.height(),
            Self::Vulkan(target) => target.height(),
        }
    }

    fn format(&self) -> Option<Fourcc> {
        match self {
            Self::Gles(target) => target.format(),
            Self::Vulkan(target) => target.format(),
        }
    }
}

impl Texture for GpuMapping {
    fn width(&self) -> u32 {
        match self {
            Self::Gles(mapping) => mapping.width(),
            Self::Vulkan(mapping) => mapping.width(),
        }
    }

    fn height(&self) -> u32 {
        match self {
            Self::Gles(mapping) => mapping.height(),
            Self::Vulkan(mapping) => mapping.height(),
        }
    }

    fn format(&self) -> Option<Fourcc> {
        match self {
            Self::Gles(mapping) => Texture::format(mapping),
            Self::Vulkan(mapping) => Texture::format(mapping),
        }
    }
}

impl TextureMapping for GpuMapping {
    fn flipped(&self) -> bool {
        match self {
            Self::Gles(mapping) => mapping.flipped(),
            Self::Vulkan(mapping) => mapping.flipped(),
        }
    }
}

impl RendererSuper for GpuRenderer {
    type Error = RenderError;
    type TextureId = GpuTexture;
    type Framebuffer<'buffer> = GpuTarget<'buffer>;
    type Frame<'frame, 'buffer>
        = GpuFrame<'frame, 'buffer>
    where
        'buffer: 'frame,
        Self: 'frame;
}

impl Renderer for GpuRenderer {
    fn context_id(&self) -> ContextId<GpuTexture> {
        match self {
            Self::Gles(renderer) => renderer.context_id().map(),
            Self::Vulkan(renderer) => renderer.context_id().map(),
        }
    }

    fn downscale_filter(&mut self, filter: TextureFilter) -> Result<(), RenderError> {
        match self {
            Self::Gles(renderer) => Ok(renderer.downscale_filter(filter)?),
            Self::Vulkan(renderer) => Ok(renderer.downscale_filter(filter)?),
        }
    }

    fn upscale_filter(&mut self, filter: TextureFilter) -> Result<(), RenderError> {
        match self {
            Self::Gles(renderer) => Ok(renderer.upscale_filter(filter)?),
            Self::Vulkan(renderer) => Ok(renderer.upscale_filter(filter)?),
        }
    }

    fn set_debug_flags(&mut self, flags: DebugFlags) {
        match self {
            Self::Gles(renderer) => renderer.set_debug_flags(flags),
            Self::Vulkan(renderer) => renderer.set_debug_flags(flags),
        }
    }

    fn debug_flags(&self) -> DebugFlags {
        match self {
            Self::Gles(renderer) => renderer.debug_flags(),
            Self::Vulkan(renderer) => renderer.debug_flags(),
        }
    }

    fn render<'frame, 'buffer>(
        &'frame mut self,
        framebuffer: &'frame mut GpuTarget<'buffer>,
        output_size: Size<i32, Physical>,
        dst_transform: Transform,
    ) -> Result<GpuFrame<'frame, 'buffer>, RenderError>
    where
        'buffer: 'frame,
    {
        match (self, framebuffer) {
            (Self::Gles(renderer), GpuTarget::Gles(target)) => Ok(GpuFrame::Gles(
                renderer.render(target, output_size, dst_transform)?,
            )),
            (Self::Vulkan(renderer), GpuTarget::Vulkan(target)) => Ok(GpuFrame::Vulkan(
                renderer.render(target, output_size, dst_transform)?,
            )),
            _ => Err(RenderError::Mismatch),
        }
    }

    fn wait(&mut self, sync: &SyncPoint) -> Result<(), RenderError> {
        match self {
            Self::Gles(renderer) => Ok(renderer.wait(sync)?),
            Self::Vulkan(renderer) => Ok(renderer.wait(sync)?),
        }
    }

    fn cleanup_texture_cache(&mut self) -> Result<(), RenderError> {
        match self {
            Self::Gles(renderer) => Ok(renderer.cleanup_texture_cache()?),
            Self::Vulkan(renderer) => Ok(renderer.cleanup_texture_cache()?),
        }
    }
}

impl Frame for GpuFrame<'_, '_> {
    type Error = RenderError;
    type TextureId = GpuTexture;

    fn context_id(&self) -> ContextId<GpuTexture> {
        match self {
            Self::Gles(frame) => frame.context_id().map(),
            Self::Vulkan(frame) => frame.context_id().map(),
        }
    }

    fn clear(
        &mut self,
        color: Color32F,
        at: &[Rectangle<i32, Physical>],
    ) -> Result<(), RenderError> {
        match self {
            Self::Gles(frame) => Ok(frame.clear(color, at)?),
            Self::Vulkan(frame) => Ok(frame.clear(color, at)?),
        }
    }

    fn draw_solid(
        &mut self,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        color: Color32F,
    ) -> Result<(), RenderError> {
        match self {
            Self::Gles(frame) => Ok(Frame::draw_solid(frame, dst, damage, color)?),
            Self::Vulkan(frame) => Ok(frame.draw_solid(dst, damage, color)?),
        }
    }

    fn render_texture_from_to(
        &mut self,
        texture: &GpuTexture,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        src_transform: Transform,
        alpha: f32,
    ) -> Result<(), RenderError> {
        match (self, texture) {
            (Self::Gles(frame), GpuTexture::Gles(texture)) => Ok(Frame::render_texture_from_to(
                frame,
                texture,
                src,
                dst,
                damage,
                opaque_regions,
                src_transform,
                alpha,
            )?),
            (Self::Vulkan(frame), GpuTexture::Vulkan(texture)) => Ok(frame
                .render_texture_from_to(
                    texture,
                    src,
                    dst,
                    damage,
                    opaque_regions,
                    src_transform,
                    alpha,
                )?),
            _ => Err(RenderError::Mismatch),
        }
    }

    fn transformation(&self) -> Transform {
        match self {
            Self::Gles(frame) => frame.transformation(),
            Self::Vulkan(frame) => frame.transformation(),
        }
    }

    fn output_size(&self) -> Size<i32, Physical> {
        match self {
            Self::Gles(frame) => frame.output_size(),
            Self::Vulkan(frame) => frame.output_size(),
        }
    }

    fn wait(&mut self, sync: &SyncPoint) -> Result<(), RenderError> {
        match self {
            Self::Gles(frame) => Ok(frame.wait(sync)?),
            Self::Vulkan(frame) => Ok(frame.wait(sync)?),
        }
    }

    fn finish(self) -> Result<SyncPoint, RenderError> {
        match self {
            Self::Gles(frame) => Ok(frame.finish()?),
            Self::Vulkan(frame) => Ok(frame.finish()?),
        }
    }
}

impl Bind<GpuTexture> for GpuRenderer {
    fn bind<'a>(&mut self, target: &'a mut GpuTexture) -> Result<GpuTarget<'a>, RenderError> {
        match (self, target) {
            (Self::Gles(renderer), GpuTexture::Gles(texture)) => {
                Ok(GpuTarget::Gles(renderer.bind(texture)?))
            }
            (Self::Vulkan(renderer), GpuTexture::Vulkan(texture)) => {
                Ok(GpuTarget::Vulkan(renderer.bind(texture)?))
            }
            _ => Err(RenderError::Mismatch),
        }
    }
}

impl Bind<Dmabuf> for GpuRenderer {
    fn bind<'a>(&mut self, target: &'a mut Dmabuf) -> Result<GpuTarget<'a>, RenderError> {
        match self {
            Self::Gles(renderer) => Ok(GpuTarget::Gles(renderer.bind(target)?)),
            Self::Vulkan(renderer) => Ok(GpuTarget::Vulkan(renderer.bind(target)?)),
        }
    }

    fn supported_formats(&self) -> Option<FormatSet> {
        match self {
            Self::Gles(renderer) => Bind::<Dmabuf>::supported_formats(renderer),
            Self::Vulkan(renderer) => Bind::<Dmabuf>::supported_formats(renderer),
        }
    }
}

impl Offscreen<GpuTexture> for GpuRenderer {
    fn create_buffer(
        &mut self,
        format: Fourcc,
        size: Size<i32, BufferCoord>,
    ) -> Result<GpuTexture, RenderError> {
        match self {
            Self::Gles(renderer) => Ok(GpuTexture::Gles(renderer.create_buffer(format, size)?)),
            Self::Vulkan(renderer) => Ok(GpuTexture::Vulkan(renderer.create_buffer(format, size)?)),
        }
    }
}

impl ImportMem for GpuRenderer {
    fn import_memory(
        &mut self,
        data: &[u8],
        format: Fourcc,
        size: Size<i32, BufferCoord>,
        flipped: bool,
    ) -> Result<GpuTexture, RenderError> {
        match self {
            Self::Gles(renderer) => Ok(GpuTexture::Gles(
                renderer.import_memory(data, format, size, flipped)?,
            )),
            Self::Vulkan(renderer) => Ok(GpuTexture::Vulkan(
                renderer.import_memory(data, format, size, flipped)?,
            )),
        }
    }

    fn update_memory(
        &mut self,
        texture: &GpuTexture,
        data: &[u8],
        region: Rectangle<i32, BufferCoord>,
    ) -> Result<(), RenderError> {
        match (self, texture) {
            (Self::Gles(renderer), GpuTexture::Gles(texture)) => {
                Ok(renderer.update_memory(texture, data, region)?)
            }
            (Self::Vulkan(renderer), GpuTexture::Vulkan(texture)) => {
                Ok(renderer.update_memory(texture, data, region)?)
            }
            _ => Err(RenderError::Mismatch),
        }
    }

    fn mem_formats(&self) -> Box<dyn Iterator<Item = Fourcc>> {
        match self {
            Self::Gles(renderer) => renderer.mem_formats(),
            Self::Vulkan(renderer) => renderer.mem_formats(),
        }
    }
}

impl ImportMemWl for GpuRenderer {
    fn import_shm_buffer(
        &mut self,
        buffer: &WlBuffer,
        surface: Option<&SurfaceData>,
        damage: &[Rectangle<i32, BufferCoord>],
    ) -> Result<GpuTexture, RenderError> {
        match self {
            Self::Gles(renderer) => Ok(GpuTexture::Gles(
                renderer.import_shm_buffer(buffer, surface, damage)?,
            )),
            Self::Vulkan(renderer) => Ok(GpuTexture::Vulkan(
                renderer.import_shm_buffer(buffer, surface, damage)?,
            )),
        }
    }
}

impl ImportDma for GpuRenderer {
    fn dmabuf_formats(&self) -> FormatSet {
        match self {
            Self::Gles(renderer) => renderer.dmabuf_formats(),
            Self::Vulkan(renderer) => renderer.dmabuf_formats(),
        }
    }

    fn import_dmabuf(
        &mut self,
        dmabuf: &Dmabuf,
        damage: Option<&[Rectangle<i32, BufferCoord>]>,
    ) -> Result<GpuTexture, RenderError> {
        match self {
            Self::Gles(renderer) => Ok(GpuTexture::Gles(renderer.import_dmabuf(dmabuf, damage)?)),
            Self::Vulkan(renderer) => {
                Ok(GpuTexture::Vulkan(renderer.import_dmabuf(dmabuf, damage)?))
            }
        }
    }
}

impl ImportDmaWl for GpuRenderer {}

impl ExportMem for GpuRenderer {
    type TextureMapping = GpuMapping;

    fn copy_framebuffer(
        &mut self,
        target: &GpuTarget<'_>,
        region: Rectangle<i32, BufferCoord>,
        format: Fourcc,
    ) -> Result<GpuMapping, RenderError> {
        match (self, target) {
            (Self::Gles(renderer), GpuTarget::Gles(target)) => Ok(GpuMapping::Gles(
                renderer.copy_framebuffer(target, region, format)?,
            )),
            (Self::Vulkan(renderer), GpuTarget::Vulkan(target)) => Ok(GpuMapping::Vulkan(
                renderer.copy_framebuffer(target, region, format)?,
            )),
            _ => Err(RenderError::Mismatch),
        }
    }

    fn copy_texture(
        &mut self,
        texture: &GpuTexture,
        region: Rectangle<i32, BufferCoord>,
        format: Fourcc,
    ) -> Result<GpuMapping, RenderError> {
        match (self, texture) {
            (Self::Gles(renderer), GpuTexture::Gles(texture)) => Ok(GpuMapping::Gles(
                renderer.copy_texture(texture, region, format)?,
            )),
            (Self::Vulkan(renderer), GpuTexture::Vulkan(texture)) => Ok(GpuMapping::Vulkan(
                renderer.copy_texture(texture, region, format)?,
            )),
            _ => Err(RenderError::Mismatch),
        }
    }

    fn can_read_texture(&mut self, texture: &GpuTexture) -> Result<bool, RenderError> {
        match (self, texture) {
            (Self::Gles(renderer), GpuTexture::Gles(texture)) => {
                Ok(renderer.can_read_texture(texture)?)
            }
            (Self::Vulkan(renderer), GpuTexture::Vulkan(texture)) => {
                Ok(renderer.can_read_texture(texture)?)
            }
            _ => Err(RenderError::Mismatch),
        }
    }

    fn map_texture<'a>(&mut self, mapping: &'a GpuMapping) -> Result<&'a [u8], RenderError> {
        match (self, mapping) {
            (Self::Gles(renderer), GpuMapping::Gles(mapping)) => Ok(renderer.map_texture(mapping)?),
            (Self::Vulkan(renderer), GpuMapping::Vulkan(mapping)) => {
                Ok(renderer.map_texture(mapping)?)
            }
            _ => Err(RenderError::Mismatch),
        }
    }
}

/// A program's parameters as GLES uniforms, by name.
pub trait Uniforms {
    fn names() -> Vec<UniformName<'static>>;
    fn uniforms(&self) -> Vec<Uniform<'static>>;
}

#[derive(Debug, Clone)]
enum GlesProgram {
    None,
    Texture(GlesTexProgram),
    Pixel(GlesPixelProgram),
}

/// One of the compositor's shaders, ready to draw with on the renderer it
/// was made for, taking parameters `P`.
#[derive(Debug, Clone)]
pub struct Program<P> {
    gles: GlesProgram,
    shader: &'static Shader,
    params: PhantomData<fn(&P)>,
}

macro_rules! program {
    ($renderer:expr, $name:ident) => {
        $crate::renderer::Program::<$crate::renderer::programs::$name::Params>::new(
            $renderer,
            $crate::renderer::programs::$name::GLES,
            &$crate::renderer::programs::$name::SHADER,
        )
    };
}
pub(crate) use program;

impl<P: Params + Uniforms> Program<P> {
    /// Compiles `gles` on a GLES renderer, or makes `shader` known to a
    /// Vulkan one.
    ///
    /// # Errors
    /// When the driver refuses the shader.
    pub fn new(
        renderer: &mut GpuRenderer,
        gles: &str,
        shader: &'static Shader,
    ) -> Result<Self, RenderError> {
        let gles = match renderer {
            GpuRenderer::Gles(renderer) if shader.sampled => {
                GlesProgram::Texture(renderer.compile_custom_texture_shader(gles, &P::names())?)
            }
            GpuRenderer::Gles(renderer) => {
                GlesProgram::Pixel(renderer.compile_custom_pixel_shader(gles, &P::names())?)
            }
            GpuRenderer::Vulkan(renderer) => {
                renderer.register(shader)?;
                GlesProgram::None
            }
        };
        Ok(Self {
            gles,
            shader,
            params: PhantomData,
        })
    }

    fn block(params: &P) -> Vec<u8> {
        let mut block = vec![0; P::SIZE];
        params.write(&mut block);
        block
    }
}

impl GpuFrame<'_, '_> {
    /// Draws textures through `program` with `params`, until the override
    /// is cleared, rather than as they are: what Smithay's elements draw
    /// too.
    ///
    /// # Errors
    /// When the program is the other renderer's or draws no texture.
    pub fn override_program<P: Params + Uniforms>(
        &mut self,
        program: &Program<P>,
        params: &P,
    ) -> Result<(), RenderError> {
        match (self, &program.gles) {
            (Self::Gles(frame), GlesProgram::Texture(gles)) => {
                frame.override_default_tex_program(gles.clone(), params.uniforms());
                Ok(())
            }
            (Self::Vulkan(frame), GlesProgram::None) if program.shader.sampled => {
                frame.override_texture_program(program.shader, Program::block(params));
                Ok(())
            }
            _ => Err(RenderError::Mismatch),
        }
    }

    pub fn clear_program_override(&mut self) {
        match self {
            Self::Gles(frame) => frame.clear_tex_program_override(),
            Self::Vulkan(frame) => frame.clear_texture_program(),
        }
    }

    /// Draws `texture` through `program`, as `render_texture_from_to`
    /// draws it as it is.
    ///
    /// # Errors
    /// When the texture or the program is the other renderer's, or the GPU
    /// fails.
    #[expect(
        clippy::too_many_arguments,
        reason = "where and how a texture is drawn"
    )]
    pub fn render_texture_with<P: Params + Uniforms>(
        &mut self,
        texture: &GpuTexture,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        transform: Transform,
        alpha: f32,
        program: &Program<P>,
        params: &P,
    ) -> Result<(), RenderError> {
        match (self, texture, &program.gles) {
            (Self::Gles(frame), GpuTexture::Gles(texture), GlesProgram::Texture(gles)) => Ok(frame
                .render_texture_from_to(
                    texture,
                    src,
                    dst,
                    damage,
                    opaque_regions,
                    transform,
                    alpha,
                    Some(gles),
                    &params.uniforms(),
                )?),
            (Self::Vulkan(frame), GpuTexture::Vulkan(texture), GlesProgram::None) => Ok(frame
                .render_texture_with(
                    texture,
                    src,
                    dst,
                    damage,
                    opaque_regions,
                    transform,
                    alpha,
                    Some((program.shader, &Program::block(params))),
                )?),
            _ => Err(RenderError::Mismatch),
        }
    }

    /// Draws a shape through `program` over `dst`, its coordinates across
    /// `src` of a space `size` large.
    ///
    /// # Errors
    /// When the program is the other renderer's or draws a texture, or the
    /// GPU fails.
    #[expect(clippy::too_many_arguments, reason = "where and how a shape is drawn")]
    pub fn render_shape<P: Params + Uniforms>(
        &mut self,
        program: &Program<P>,
        src: Rectangle<f64, BufferCoord>,
        dst: Rectangle<i32, Physical>,
        size: Size<i32, BufferCoord>,
        damage: Option<&[Rectangle<i32, Physical>]>,
        alpha: f32,
        params: &P,
    ) -> Result<(), RenderError> {
        match (self, &program.gles) {
            (Self::Gles(frame), GlesProgram::Pixel(gles)) => Ok(frame.render_pixel_shader_to(
                gles,
                src,
                dst,
                size,
                damage,
                alpha,
                &params.uniforms(),
            )?),
            (Self::Vulkan(frame), GlesProgram::None) if !program.shader.sampled => Ok(frame
                .render_pixel_shader_to(
                    program.shader,
                    src,
                    dst,
                    size,
                    damage,
                    alpha,
                    &Program::block(params),
                )?),
            _ => Err(RenderError::Mismatch),
        }
    }
}
