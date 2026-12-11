//! A frame drawn into a texture: quads gathered as they come, then
//! recorded in one go when it is finished, every barrier ahead of the
//! drawing.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{any::Any, os::fd::OwnedFd};

use ash::vk;

use crate::{
    Ended, Params, Pass, Shader, VulkanError,
    image::Ycbcr,
    pipeline::{Fragment, PARAMS, SECOND, Standard, TEXTURE},
    renderer::{Fenced, Region, Renderer, Texture, Use, after, before, push_standard},
};

/// From a rectangle of the target's pixels to the texture's coordinates,
/// and to clip space: affine, three columns of two.
pub type Affine = [[f32; 2]; 3];

struct Draw {
    fragment: Fragment,
    texture: Option<usize>,
    sampler: vk::Sampler,
    second: Option<usize>,
    standard: Standard,
    first: u32,
    count: u32,
    params: Option<(usize, usize)>,
    blend: bool,
}

pub struct Frame<'r> {
    renderer: &'r mut Renderer,
    target: Texture,
    size: (u32, u32),
    area: Option<(Region, bool)>,
    draws: Vec<Draw>,
    /// What goes into the arena: rectangles, then uniform blocks, each
    /// aligned as Vulkan has them read.
    data: Vec<u8>,
    sampled: Vec<Texture>,
    pictured: Vec<(Texture, Texture)>,
    waits: Vec<OwnedFd>,
    /// Kept alive until the run drawing the frame ends.
    kept: Vec<Box<dyn Any>>,
    fenced: Vec<Box<dyn Fenced>>,
}

impl Renderer {
    /// Starts drawing into `target`, `size` of it.
    ///
    /// # Errors
    /// When the target cannot be drawn into.
    pub fn frame(&mut self, target: &Texture, size: (u32, u32)) -> Result<Frame<'_>, VulkanError> {
        self.device().ensure_alive("drawing a frame")?;
        if !target.on(self.device()) {
            return Err(VulkanError::Misuse("a target of another GPU"));
        }
        if target.drawn_view() == vk::ImageView::null() {
            return Err(VulkanError::Misuse("a texture that cannot be drawn into"));
        }
        let (width, height) = target.size();
        if size.0 > width || size.1 > height || size.0 == 0 || size.1 == 0 {
            return Err(VulkanError::Misuse("a frame larger than its target"));
        }
        Ok(Frame {
            renderer: self,
            target: target.clone(),
            size,
            area: None,
            draws: Vec::new(),
            data: Vec::new(),
            sampled: Vec::new(),
            pictured: Vec::new(),
            waits: Vec::new(),
            kept: Vec::new(),
            fenced: Vec::new(),
        })
    }
}

impl Frame<'_> {
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    pub fn renderer(&mut self) -> &mut Renderer {
        self.renderer
    }

    fn instances(&mut self, rects: &[[f32; 4]]) -> (u32, u32) {
        let start = self.data.len().next_multiple_of(16);
        self.data.resize(start, 0);
        for rect in rects {
            for value in rect {
                self.data.extend_from_slice(&value.to_ne_bytes());
            }
        }
        ((start / 16) as u32, rects.len() as u32)
    }

    fn block(
        &mut self,
        shader: &Shader,
        size: usize,
        write: impl FnOnce(&mut [u8]),
    ) -> Result<Option<(usize, usize)>, VulkanError> {
        if shader.params != size {
            return Err(VulkanError::Misuse("parameters of another shader"));
        }
        if size == 0 {
            return Ok(None);
        }
        Ok(Some(self.uniform(size, write)))
    }

    /// Appends `size` bytes `write` fills to the arena, aligned as a
    /// uniform block: where they are, and how many.
    fn uniform(&mut self, size: usize, write: impl FnOnce(&mut [u8])) -> (usize, usize) {
        let start = self
            .data
            .len()
            .next_multiple_of(self.renderer.uniform_align);
        self.data.resize(start + size, 0);
        write(&mut self.data[start..start + size]);
        (start, size)
    }

    fn sample(&mut self, texture: &Texture) -> Result<usize, VulkanError> {
        if !texture.on(self.renderer.device()) {
            return Err(VulkanError::Misuse("a texture of another GPU"));
        }
        if texture.sampled_view() == vk::ImageView::null() {
            return Err(VulkanError::Misuse("a texture that cannot be sampled"));
        }
        if texture.same(&self.target) {
            return Err(VulkanError::Misuse("a texture drawn into itself"));
        }
        if let Some(at) = self
            .sampled
            .iter()
            .position(|sampled| sampled.same(texture))
        {
            return Ok(at);
        }
        self.sampled.push(texture.clone());
        Ok(self.sampled.len() - 1)
    }

    /// Fills `rects` with `color`, premultiplied, over what is there or in
    /// its place.
    pub fn solid(&mut self, matrix: Affine, rects: &[[f32; 4]], color: [f32; 4], blend: bool) {
        if rects.is_empty() {
            return;
        }
        let (first, count) = self.instances(rects);
        self.draws.push(Draw {
            fragment: Fragment::Solid,
            texture: None,
            sampler: vk::Sampler::null(),
            second: None,
            standard: Standard {
                matrix,
                color,
                ..Standard::default()
            },
            first,
            count,
            params: None,
            blend,
        });
    }

    /// Draws `texture` over `rects`, as `standard` places it.
    ///
    /// # Errors
    /// When the texture is the target.
    pub fn texture(
        &mut self,
        texture: &Texture,
        standard: Standard,
        rects: &[[f32; 4]],
        blend: bool,
    ) -> Result<(), VulkanError> {
        if rects.is_empty() {
            return Ok(());
        }
        if let Some((luma, chroma, block)) = texture.split() {
            return self.planes(luma, chroma, *block, standard, rects, blend);
        }
        let texture = self.sample(texture)?;
        let (first, count) = self.instances(rects);
        self.draws.push(Draw {
            fragment: Fragment::Texture,
            texture: Some(texture),
            sampler: self.renderer.sampler(),
            second: None,
            standard,
            first,
            count,
            params: None,
            blend,
        });
        Ok(())
    }

    fn planes(
        &mut self,
        luma: &Texture,
        chroma: &Texture,
        block: [f32; 8],
        standard: Standard,
        rects: &[[f32; 4]],
        blend: bool,
    ) -> Result<(), VulkanError> {
        let (luma, chroma) = (self.sample(luma)?, self.sample(chroma)?);
        let params = self.uniform(size_of_val(&block), |into| {
            for (into, value) in into.as_chunks_mut::<4>().0.iter_mut().zip(block) {
                into.copy_from_slice(&value.to_ne_bytes());
            }
        });
        let (first, count) = self.instances(rects);
        self.draws.push(Draw {
            fragment: Fragment::Split,
            texture: Some(luma),
            sampler: self.renderer.sampler(),
            second: Some(chroma),
            standard,
            first,
            count,
            params: Some(params),
            blend,
        });
        Ok(())
    }

    fn sampled_by_effects(&mut self, texture: &Texture) -> Result<Texture, VulkanError> {
        let Some((luma, chroma, block)) = texture.split() else {
            return Ok(texture.clone());
        };
        if let Some((_, picture)) = self.pictured.iter().find(|(split, _)| split.same(texture)) {
            return Ok(picture.clone());
        }
        let size = texture.size();
        let (width, height) = (size.0 as f32, size.1 as f32);
        let picture =
            self.renderer
                .create_texture(u32::from_le_bytes(*b"XB30"), size, "YUV drawn as RGB")?;
        let mut frame = self.renderer.frame(&picture, size)?;
        let whole = Standard {
            matrix: [[2.0 / width, 0.0], [0.0, 2.0 / height], [-1.0, -1.0]],
            tex_matrix: [[1.0 / width, 0.0], [0.0, 1.0 / height], [0.0, 0.0]],
            alpha: 1.0,
            ..Standard::default()
        };
        frame.planes(
            luma,
            chroma,
            *block,
            whole,
            &[[0.0, 0.0, width, height]],
            false,
        )?;
        frame.finish()?;
        self.pictured.push((texture.clone(), picture.clone()));
        Ok(picture)
    }

    /// Draws with `shader`, from `texture` when it samples one, over
    /// `rects`.
    ///
    /// # Errors
    /// When the parameters are another shader's, a texture is missing or
    /// given where none is sampled, or it is the target.
    pub fn effect<P: Params>(
        &mut self,
        shader: &Shader,
        params: &P,
        texture: Option<&Texture>,
        standard: Standard,
        rects: &[[f32; 4]],
        blend: bool,
    ) -> Result<(), VulkanError> {
        self.effect_with(
            shader,
            P::SIZE,
            |block| params.write(block),
            texture,
            standard,
            rects,
            blend,
        )
    }

    /// The same, the uniform block written already, as `Params::write`
    /// writes it.
    ///
    /// # Errors
    /// As `effect`.
    pub fn effect_block(
        &mut self,
        shader: &Shader,
        block: &[u8],
        texture: Option<&Texture>,
        standard: Standard,
        rects: &[[f32; 4]],
        blend: bool,
    ) -> Result<(), VulkanError> {
        self.effect_with(
            shader,
            block.len(),
            |into| into.copy_from_slice(block),
            texture,
            standard,
            rects,
            blend,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "what a quad is drawn with")]
    fn effect_with(
        &mut self,
        shader: &Shader,
        size: usize,
        write: impl FnOnce(&mut [u8]),
        texture: Option<&Texture>,
        standard: Standard,
        rects: &[[f32; 4]],
        blend: bool,
    ) -> Result<(), VulkanError> {
        if rects.is_empty() {
            return Ok(());
        }
        if shader.sampled != texture.is_some() {
            return Err(VulkanError::Misuse(
                "a texture for a shader that samples none, or none for one that does",
            ));
        }
        let texture = texture
            .map(|texture| self.sampled_by_effects(texture))
            .transpose()?;
        let texture = texture.map(|texture| self.sample(&texture)).transpose()?;
        let params = self.block(shader, size, write)?;
        let (first, count) = self.instances(rects);
        self.draws.push(Draw {
            fragment: Fragment::Effect(shader.name),
            texture,
            sampler: self.renderer.sampler(),
            second: None,
            standard,
            first,
            count,
            params,
            blend,
        });
        Ok(())
    }

    /// Draws only within `area` of the target, every pixel of which the
    /// draws cover when `covered`: a tiling GPU then neither reads what was
    /// there nor writes back what lies outside it.
    pub fn within(&mut self, area: Region, covered: bool) {
        let area = area.within(self.size);
        // Vulkan takes no empty area to render.
        self.area = (area.width > 0 && area.height > 0).then_some((area, covered));
    }

    /// Waits for `sync_file` before drawing.
    pub fn wait(&mut self, sync_file: OwnedFd) {
        self.waits.push(sync_file);
    }

    /// Keeps `value` alive until the GPU is done with the frame: what a
    /// texture drawn in it must outlive, as the buffer it shows.
    pub fn keep(&mut self, value: impl Any) {
        self.kept.push(Box::new(value));
    }

    /// Gives `value` the sync file of the run drawing the frame once it is
    /// submitted, and lets go of it then; keeps it until the run ends where
    /// the run has none.
    pub fn hand_back(&mut self, value: impl Fenced + 'static) {
        self.fenced.push(Box::new(value));
    }

    /// Records and submits what was drawn: how the run drawing it ends.
    ///
    /// # Errors
    /// When the GPU fails to record or run it.
    pub fn finish(self) -> Result<Ended, VulkanError> {
        self.finish_inner(true)
    }

    /// Records what was drawn into the open run without submitting it even
    /// when it reads a shared dmabuf, so a caller drawing an offscreen
    /// pass can batch it with the frame that submits next.
    ///
    /// # Errors
    /// When the GPU fails to record it.
    pub fn record(self) -> Result<(), VulkanError> {
        self.finish_inner(false).map(drop)
    }

    fn finish_inner(self, submit_shared: bool) -> Result<Ended, VulkanError> {
        let Self {
            renderer,
            target,
            size,
            area,
            draws,
            data,
            sampled,
            pictured: _,
            waits,
            kept,
            fenced,
        } = self;
        let format = target.format().vk;
        let pipelines: Vec<(vk::Pipeline, Option<Ycbcr>)> = draws
            .iter()
            .map(|draw| {
                let ycbcr = draw.texture.and_then(|at| sampled[at].ycbcr());
                let pipeline = renderer
                    .pipelines
                    .get(draw.fragment, format, draw.blend, ycbcr)?;
                Ok((pipeline, ycbcr))
            })
            .collect::<Result<_, VulkanError>>()?;

        let wait_semaphores = renderer.import_waits(waits)?;
        let mut recording = renderer.begin()?;
        let buffer = recording.buffer;
        let arena = if data.is_empty() {
            (vk::Buffer::null(), 0)
        } else {
            match renderer.arena(&mut recording, &data) {
                Ok(arena) => arena,
                Err(error) => {
                    renderer.restore_open(recording);
                    return Err(error);
                }
            }
        };
        recording.extend_waits(wait_semaphores);

        let mut barriers: Vec<_> = sampled
            .iter()
            .map(|texture| before(&mut recording, texture, Use::Sampled))
            .collect();
        let target_barrier = before(&mut recording, &target, Use::Target);
        let target_undefined = target_barrier.old_layout == vk::ImageLayout::UNDEFINED;
        barriers.push(target_barrier);
        renderer.barriers(buffer, &barriers);
        for texture in &sampled {
            recording.touch(texture, Use::Sampled);
        }
        recording.touch(&target, Use::Target);

        let pass = pass_area(target.size(), size, area, target_undefined);
        record(
            renderer,
            buffer,
            (&target, size, pass),
            &draws,
            &pipelines,
            &sampled,
            arena,
        );

        let releases: Vec<_> = sampled
            .iter()
            .filter_map(|texture| after(texture, Use::Sampled))
            .chain(after(&target, Use::Target))
            .collect();
        renderer.barriers(buffer, &releases);
        let what = match draws.first() {
            Some(first) if draws.iter().all(|draw| draw.fragment == first.fragment) => {
                first.fragment.name()
            }
            Some(_) => "scene",
            None => "clear",
        };
        renderer.mark_pass(
            &recording,
            Pass {
                size: target.size(),
                what,
            },
        );
        recording.keep(sampled);
        recording.keep(target);
        recording.keep(kept);
        recording.hand_back(fenced);
        renderer.end_frame(recording, submit_shared)
    }
}

/// Pushes what `draw` samples and reads, under the layout it is drawn with.
///
/// # Safety
/// `buffer` is recording, and the arena holds the draw's uniforms at `base`.
unsafe fn push_sets(
    renderer: &Renderer,
    buffer: vk::CommandBuffer,
    draw: &Draw,
    sampled: &[Texture],
    (arena, base): (vk::Buffer, u64),
    ycbcr: Option<Ycbcr>,
) {
    let images = draw.texture.map(|at| {
        [vk::DescriptorImageInfo::default()
            .sampler(draw.sampler)
            .image_view(sampled[at].sampled_view())
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)]
    });
    let seconds = draw.second.map(|at| {
        [vk::DescriptorImageInfo::default()
            .sampler(renderer.linear_sampler())
            .image_view(sampled[at].sampled_view())
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)]
    });
    let buffers = draw.params.map(|(offset, range)| {
        [vk::DescriptorBufferInfo::default()
            .buffer(arena)
            .offset(base + offset as u64)
            .range(range as u64)]
    });
    let mut writes = [vk::WriteDescriptorSet::default(); 3];
    let mut count = 0;
    if let Some(images) = &images {
        writes[count] = vk::WriteDescriptorSet::default()
            .dst_binding(TEXTURE)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(images);
        count += 1;
    }
    if let Some(buffers) = &buffers {
        writes[count] = vk::WriteDescriptorSet::default()
            .dst_binding(PARAMS)
            .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
            .buffer_info(buffers);
        count += 1;
    }
    if let Some(seconds) = &seconds {
        writes[count] = vk::WriteDescriptorSet::default()
            .dst_binding(SECOND)
            .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
            .image_info(seconds);
        count += 1;
    }
    if count > 0 {
        // SAFETY: as the caller promises; the writes live through the call.
        unsafe {
            renderer.push.cmd_push_descriptor_set(
                buffer,
                vk::PipelineBindPoint::GRAPHICS,
                renderer.pipelines.layout_of(ycbcr),
                0,
                &writes[..count],
            );
        }
    }
}

struct PassArea {
    load: vk::AttachmentLoadOp,
    render_area: vk::Rect2D,
    scissor: vk::Rect2D,
}

fn pass_area(
    target_size: (u32, u32),
    size: (u32, u32),
    within: Option<(Region, bool)>,
    target_undefined: bool,
) -> PassArea {
    let (width, height) = size;
    let (target_width, target_height) = target_size;
    let scissor = within.map_or_else(
        || vk::Rect2D::default().extent(vk::Extent2D { width, height }),
        |(within, _)| {
            vk::Rect2D::default()
                .offset(vk::Offset2D {
                    x: within.x.cast_signed(),
                    y: within.y.cast_signed(),
                })
                .extent(vk::Extent2D {
                    width: within.width,
                    height: within.height,
                })
        },
    );
    let full_covered = within.is_some_and(|(area, covered)| {
        covered
            && area.x == 0
            && area.y == 0
            && area.width == target_width
            && area.height == target_height
    });
    // Loading an UNDEFINED target reads uninitialized memory or compression
    // metadata; clear the full image once on first partial use while keeping
    // the caller's scissor bounds.
    let (load, render_area) = if target_undefined && !full_covered {
        (
            vk::AttachmentLoadOp::CLEAR,
            vk::Rect2D::default().extent(vk::Extent2D {
                width: target_width,
                height: target_height,
            }),
        )
    } else if within.is_some_and(|(_, covered)| covered) {
        (vk::AttachmentLoadOp::DONT_CARE, scissor)
    } else {
        (vk::AttachmentLoadOp::LOAD, scissor)
    };
    PassArea {
        load,
        render_area,
        scissor,
    }
}

fn record(
    renderer: &Renderer,
    buffer: vk::CommandBuffer,
    (target, size, pass): (&Texture, (u32, u32), PassArea),
    draws: &[Draw],
    pipelines: &[(vk::Pipeline, Option<Ycbcr>)],
    sampled: &[Texture],
    (arena, base): (vk::Buffer, usize),
) {
    let raw = &renderer.device().device;
    let (width, height) = size;
    let attachments = [vk::RenderingAttachmentInfo::default()
        .image_view(target.drawn_view())
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(pass.load)
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue { float32: [0.0; 4] },
        })];
    let rendering = vk::RenderingInfo::default()
        .render_area(pass.render_area)
        .layer_count(1)
        .color_attachments(&attachments);
    let format = target.format().vk;
    let mut bound = vk::Pipeline::null();
    // SAFETY: the buffer is recording; the target is in the attachment
    // layout and every sampled texture in the sampled one, by the
    // barriers above; each draw's instances and uniforms are in the
    // arena, which the run keeps.
    unsafe {
        raw.cmd_begin_rendering(buffer, &rendering);
        raw.cmd_set_viewport(
            buffer,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: width as f32,
                height: height as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            }],
        );
        raw.cmd_set_scissor(buffer, 0, &[pass.scissor]);
        if arena != vk::Buffer::null() {
            raw.cmd_bind_vertex_buffers(buffer, 0, &[arena], &[base as u64]);
        }
        for (draw, &(pipeline, ycbcr)) in draws.iter().zip(pipelines) {
            if pipeline != bound {
                raw.cmd_bind_pipeline(buffer, vk::PipelineBindPoint::GRAPHICS, pipeline);
                bound = pipeline;
            }
            push_sets(renderer, buffer, draw, sampled, (arena, base as u64), ycbcr);
            push_standard(
                renderer,
                buffer,
                renderer.pipelines.layout_of(ycbcr),
                &draw.standard,
                format,
            );
            raw.cmd_draw(buffer, 4, draw.count, 0, draw.first);
        }
        raw.cmd_end_rendering(buffer);
    }
}
