//! Frames turned from the compositor's BGRX into NV12 or P010 by a compute
//! shader: luma and chroma each in an image of their own, from which they are
//! copied into whatever encodes them. Where the encoder takes a change of
//! quantizer for each block, a second shader works it out from the luma.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{collections::HashMap, io::Cursor, rc::Rc};

use ash::vk;

use crate::{
    gpu::{Called, Gpu, GpuError, Image, Readable, color_range},
    place::{Depth, Place},
    video::DeltaMap,
};

const SHADER: &[u8] = include_bytes!("../shaders/convert.comp.spv");
const TEN_BIT_SHADER: &[u8] = include_bytes!("../shaders/convert_ten.comp.spv");
const DELTAS_SHADER: &[u8] = include_bytes!("../shaders/deltas.comp.spv");
const TEN_BIT_DELTAS_SHADER: &[u8] = include_bytes!("../shaders/deltas_ten.comp.spv");
const GROUP_PIXELS: u32 = 16;
/// Bytes of what the delta pass is told: ten words.
const DELTAS_TOLD: u32 = 40;
/// Frame buffers there are descriptor sets for.
const SOURCES: u32 = 8;

pub struct Converter {
    gpu: Rc<Gpu>,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: HashMap<vk::ImageView, vk::DescriptorSet>,
    /// The picture's size, rounded up to what the encoder takes.
    pub coded: (u32, u32),
    pub depth: Depth,
    pub luma: Image,
    pub chroma: Image,
    deltas: Option<Deltas>,
}

struct Deltas {
    gpu: Rc<Gpu>,
    map: DeltaMap,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
    buffer: Readable,
}

impl Deltas {
    fn told(&self, place: &Place) -> Vec<u8> {
        let map = &self.map;
        [place.size[0], place.size[1], map.block.0, map.block.1]
            .into_iter()
            .chain([map.range.0, map.range.1].map(i32::cast_unsigned))
            .chain([place.levels[0], place.levels[1]].map(f32::to_bits))
            .chain([map.bytes, place.store.to_bits()])
            .flat_map(u32::to_ne_bytes)
            .collect()
    }

    fn record_clearing(&self, commands: vk::CommandBuffer) {
        let copied = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
            .dst_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER);
        let cleared = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_TRANSFER)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(
                vk::AccessFlags2::SHADER_STORAGE_READ | vk::AccessFlags2::SHADER_STORAGE_WRITE,
            );
        let device = &self.gpu.device;
        // SAFETY: the command buffer is recording, and the buffer lives
        // until the run is waited for.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&copied)),
            );
            device.cmd_fill_buffer(commands, self.buffer.buffer, 0, vk::WHOLE_SIZE, 0);
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&cleared)),
            );
        }
    }

    fn record_pass(&self, commands: vk::CommandBuffer, place: &Place) {
        let converted = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_READ);
        let worked_out = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::HOST_READ);
        let device = &self.gpu.device;
        // SAFETY: the command buffer is recording, and everything bound
        // lives until the run is waited for.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&converted)),
            );
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout,
                0,
                &[self.set],
                &[],
            );
            device.cmd_push_constants(
                commands,
                self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &self.told(place),
            );
            device.cmd_dispatch(commands, self.map.blocks.0, self.map.blocks.1, 1);
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&worked_out)),
            );
        }
    }
}

pub(crate) fn compute_pipeline(
    gpu: &Gpu,
    spv: &[u8],
    bindings: &[vk::DescriptorType],
    push: u32,
) -> Result<(vk::DescriptorSetLayout, vk::PipelineLayout, vk::Pipeline), GpuError> {
    let device = &gpu.device;
    let code = ash::util::read_spv(&mut Cursor::new(spv))
        .map_err(|_| GpuError::Call("reading the shader", vk::Result::ERROR_INVALID_SHADER_NV))?;
    let bindings: Vec<_> = (0..)
        .zip(bindings)
        .map(|(binding, &kind)| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding)
                .descriptor_type(kind)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        })
        .collect();
    let push = [vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::COMPUTE)
        .size(push)];
    // SAFETY: every info lives through its call, and handles created before
    // any error are destroyed immediately so the device does not leak them.
    unsafe {
        let set_layout = device
            .create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
            .called("making the shader's layout")?;
        let pipeline_layout = match device
            .create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(std::slice::from_ref(&set_layout))
                    .push_constant_ranges(&push),
                None,
            )
            .called("making the shader's layout")
        {
            Ok(layout) => layout,
            Err(error) => {
                device.destroy_descriptor_set_layout(set_layout, None);
                return Err(error);
            }
        };
        let module = match device
            .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)
            .called("making the shader")
        {
            Ok(module) => module,
            Err(error) => {
                device.destroy_pipeline_layout(pipeline_layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
                return Err(error);
            }
        };
        let stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::COMPUTE)
            .module(module)
            .name(c"main");
        let pipelines = device
            .create_compute_pipelines(
                vk::PipelineCache::null(),
                &[vk::ComputePipelineCreateInfo::default()
                    .stage(stage)
                    .layout(pipeline_layout)],
                None,
            )
            .map_err(|(_, error)| error)
            .called("making the shader");
        device.destroy_shader_module(module, None);
        let pipeline = match pipelines {
            Ok(pipelines) => pipelines[0],
            Err(error) => {
                device.destroy_pipeline_layout(pipeline_layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
                return Err(error);
            }
        };
        Ok((set_layout, pipeline_layout, pipeline))
    }
}

impl Converter {
    /// A converter into samples `depth` deep.
    ///
    /// # Errors
    /// When the GPU cannot make the pipeline or the images.
    pub fn new(gpu: &Rc<Gpu>, coded: (u32, u32), depth: Depth) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC;
        let (luma_format, chroma_format, shader) = match depth {
            Depth::Eight => (vk::Format::R8_UNORM, vk::Format::R8G8_UNORM, SHADER),
            Depth::Ten => (
                vk::Format::R16_UNORM,
                vk::Format::R16G16_UNORM,
                TEN_BIT_SHADER,
            ),
        };
        let luma = Image::new(gpu, luma_format, coded, usage, "the luma image")?;
        let chroma = Image::new(
            gpu,
            chroma_format,
            (coded.0 / 2, coded.1 / 2),
            usage,
            "the chroma image",
        )?;
        let (set_layout, pipeline_layout, pipeline) = compute_pipeline(
            gpu,
            shader,
            &[
                vk::DescriptorType::SAMPLED_IMAGE,
                vk::DescriptorType::SAMPLER,
                vk::DescriptorType::STORAGE_IMAGE,
                vk::DescriptorType::STORAGE_IMAGE,
            ],
            u32::try_from(std::mem::size_of::<Place>()).unwrap_or(64),
        )?;
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(SOURCES),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(SOURCES),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::STORAGE_IMAGE)
                .descriptor_count(2 * SOURCES),
        ];
        // SAFETY: every info lives through its call; what was made before a
        // failure is let go of with the device.
        unsafe {
            let sampler = device
                .create_sampler(
                    &vk::SamplerCreateInfo::default()
                        .mag_filter(vk::Filter::LINEAR)
                        .min_filter(vk::Filter::LINEAR)
                        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                    None,
                )
                .called("making the sampler")?;
            let pool = device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(SOURCES)
                        .pool_sizes(&sizes),
                    None,
                )
                .called("making descriptors")?;
            Ok(Self {
                gpu: Rc::clone(gpu),
                sampler,
                set_layout,
                pipeline_layout,
                pipeline,
                pool,
                sets: HashMap::new(),
                coded,
                depth,
                luma,
                chroma,
                deltas: None,
            })
        }
    }

    /// Also works out, with each picture converted, a change of quantizer
    /// for each block of it, laid out as `map` says.
    ///
    /// # Errors
    /// When the GPU cannot make the pass.
    pub fn work_out_deltas(&mut self, map: DeltaMap) -> Result<(), GpuError> {
        let gpu = &self.gpu;
        let device = &gpu.device;
        let kinds = [
            vk::DescriptorType::STORAGE_IMAGE,
            vk::DescriptorType::STORAGE_BUFFER,
        ];
        let shader = match self.depth {
            Depth::Eight => DELTAS_SHADER,
            Depth::Ten => TEN_BIT_DELTAS_SHADER,
        };
        let (set_layout, pipeline_layout, pipeline) =
            compute_pipeline(gpu, shader, &kinds, DELTAS_TOLD)?;
        let size = (map.blocks.0 * map.blocks.1 * map.bytes).next_multiple_of(4);
        let buffer = Readable::new(
            gpu,
            size as usize,
            vk::BufferUsageFlags::STORAGE_BUFFER
                | vk::BufferUsageFlags::TRANSFER_SRC
                | vk::BufferUsageFlags::TRANSFER_DST,
        )?;
        let sizes = kinds.map(|kind| {
            vk::DescriptorPoolSize::default()
                .ty(kind)
                .descriptor_count(1)
        });
        // SAFETY: every info lives through its call; what was made before a
        // failure is let go of with the device.
        unsafe {
            let pool = device
                .create_descriptor_pool(
                    &vk::DescriptorPoolCreateInfo::default()
                        .max_sets(1)
                        .pool_sizes(&sizes),
                    None,
                )
                .called("making descriptors")?;
            let set = device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(pool)
                        .set_layouts(std::slice::from_ref(&set_layout)),
                )
                .called("making descriptors")?[0];
            let luma = [vk::DescriptorImageInfo::default()
                .image_view(self.luma.view)
                .image_layout(vk::ImageLayout::GENERAL)];
            let written = [vk::DescriptorBufferInfo::default()
                .buffer(buffer.buffer)
                .range(vk::WHOLE_SIZE)];
            let writes = [
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_IMAGE)
                    .image_info(&luma),
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .buffer_info(&written),
            ];
            device.update_descriptor_sets(&writes, &[]);
            self.deltas = Some(Deltas {
                gpu: Rc::clone(gpu),
                map,
                set_layout,
                pipeline_layout,
                pipeline,
                pool,
                set,
                buffer,
            });
        }
        Ok(())
    }

    /// The change of quantizer for each block of the last picture converted,
    /// laid out as asked of `work_out_deltas`; ready to be copied or read
    /// once the commands have run.
    pub fn deltas(&self) -> Option<&Readable> {
        self.deltas.as_ref().map(|deltas| &deltas.buffer)
    }

    fn set_for(&mut self, source: vk::ImageView) -> Result<vk::DescriptorSet, GpuError> {
        if let Some(&set) = self.sets.get(&source) {
            return Ok(set);
        }
        let device = &self.gpu.device;
        if self.sets.len() as u32 >= SOURCES {
            // Buffers made anew, as after a resize, replace the old ones.
            // SAFETY: no set is in use: each run is waited for.
            unsafe {
                device.reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty())
            }
            .called("making descriptors")?;
            self.sets.clear();
        }
        // SAFETY: the pool has room, as made sure above.
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(self.pool)
                    .set_layouts(std::slice::from_ref(&self.set_layout)),
            )
        }
        .called("making descriptors")?[0];
        let source_info = [vk::DescriptorImageInfo::default()
            .image_view(source)
            .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
        let sampler_info = [vk::DescriptorImageInfo::default().sampler(self.sampler)];
        let luma_info = [vk::DescriptorImageInfo::default()
            .image_view(self.luma.view)
            .image_layout(vk::ImageLayout::GENERAL)];
        let chroma_info = [vk::DescriptorImageInfo::default()
            .image_view(self.chroma.view)
            .image_layout(vk::ImageLayout::GENERAL)];
        let writes = [
            (0, vk::DescriptorType::SAMPLED_IMAGE, &source_info),
            (1, vk::DescriptorType::SAMPLER, &sampler_info),
            (2, vk::DescriptorType::STORAGE_IMAGE, &luma_info),
            (3, vk::DescriptorType::STORAGE_IMAGE, &chroma_info),
        ]
        .map(|(binding, kind, info)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(kind)
                .image_info(info)
        });
        // SAFETY: the infos live through the call.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        self.sets.insert(source, set);
        Ok(set)
    }

    /// Records converting `source`, a frame buffer the compositor owns
    /// until it is taken from it here and handed back after; luma and
    /// chroma are then ready to be copied from, as are the deltas.
    ///
    /// # Safety
    /// `commands` must be a recording command buffer on `gpu`'s graphics/compute
    /// queue family, `source` must be a valid `(vk::Image, vk::ImageView)` pair
    /// on `gpu.device` in `GENERAL` layout owned by `QUEUE_FAMILY_FOREIGN_EXT`,
    /// and `source` must stay alive until the submitted command buffer finishes.
    ///
    /// # Errors
    /// When the GPU cannot make the descriptors.
    pub unsafe fn record(
        &mut self,
        commands: vk::CommandBuffer,
        source: (vk::Image, vk::ImageView),
        place: &Place,
    ) -> Result<(), GpuError> {
        let set = self.set_for(source.1)?;
        let device = &self.gpu.device;
        let family = self.gpu.family;
        let taken = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::NONE)
            .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
            .old_layout(vk::ImageLayout::GENERAL)
            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .dst_queue_family_index(family)
            .image(source.0)
            .subresource_range(color_range());
        let writable = |image| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::GENERAL)
                .image(image)
                .subresource_range(color_range())
        };
        let before = [
            taken,
            writable(self.luma.image),
            writable(self.chroma.image),
        ];
        let handed_back = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
            .dst_stage_mask(vk::PipelineStageFlags2::NONE)
            .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .new_layout(vk::ImageLayout::GENERAL)
            .src_queue_family_index(family)
            .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
            .image(source.0)
            .subresource_range(color_range());
        let readable = |image| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
                .image(image)
                .subresource_range(color_range())
        };
        let after = [
            handed_back,
            readable(self.luma.image),
            readable(self.chroma.image),
        ];
        if let Some(deltas) = &self.deltas {
            deltas.record_clearing(commands);
        }
        // SAFETY: the command buffer is recording, and everything bound
        // lives until the run is waited for.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&before),
            );
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout,
                0,
                &[set],
                &[],
            );
            device.cmd_push_constants(
                commands,
                self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &place.bytes(),
            );
            device.cmd_dispatch(
                commands,
                self.coded.0.div_ceil(GROUP_PIXELS),
                self.coded.1.div_ceil(GROUP_PIXELS),
                1,
            );
        }
        if let Some(deltas) = &self.deltas {
            deltas.record_pass(commands, place);
        }
        // SAFETY: as above.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&after),
            );
        }
        Ok(())
    }

    /// Records copying luma and chroma one after the other into `buffer`,
    /// each in rows as wide as the coded picture.
    ///
    /// # Safety
    /// `commands` must be a recording command buffer on `gpu`'s queue family
    /// after [`Self::record`], and `buffer` must be a valid `vk::Buffer` on
    /// `gpu.device` with `TRANSFER_DST` usage large enough to hold both NV12
    /// planes and alive until the submission completes.
    pub unsafe fn copy_to_buffer(&self, commands: vk::CommandBuffer, buffer: vk::Buffer) {
        let (width, height) = self.coded;
        let region = |offset: u64, (width, height): (u32, u32)| {
            vk::BufferImageCopy::default()
                .buffer_offset(offset)
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
        };
        let to_host = vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ);
        let device = &self.gpu.device;
        // SAFETY: the command buffer is recording, the buffer holds both
        // planes, and the images are ready to be copied from.
        unsafe {
            device.cmd_copy_image_to_buffer(
                commands,
                self.luma.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer,
                &[region(0, (width, height))],
            );
            device.cmd_copy_image_to_buffer(
                commands,
                self.chroma.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer,
                &[region(
                    u64::from(width * height * self.depth.bytes()),
                    (width / 2, height / 2),
                )],
            );
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&to_host)),
            );
        }
    }

    /// Records copying luma and chroma into the planes of `image`, an NV12
    /// image in no layout yet, leaving it in `layout` for `stage`.
    ///
    /// # Safety
    /// `commands` must be a recording command buffer on `gpu`'s queue family
    /// after [`Self::record`], and `image` must be a valid 2-plane YCbCr
    /// `vk::Image` on `gpu.device` with `TRANSFER_DST` usage matching
    /// `self.coded` and alive until the submission completes.
    pub unsafe fn copy_to_image(
        &self,
        commands: vk::CommandBuffer,
        image: vk::Image,
        layout: vk::ImageLayout,
        stage: vk::PipelineStageFlags2,
        access: vk::AccessFlags2,
    ) {
        let planes = vk::ImageSubresourceRange::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .level_count(1)
            .layer_count(1);
        let writable = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::NONE)
            .dst_stage_mask(vk::PipelineStageFlags2::COPY)
            .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .image(image)
            .subresource_range(planes);
        let ready = vk::ImageMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(stage)
            .dst_access_mask(access)
            .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
            .new_layout(layout)
            .image(image)
            .subresource_range(planes);
        let region = |plane, (width, height): (u32, u32)| {
            vk::ImageCopy::default()
                .src_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .layer_count(1),
                )
                .dst_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(plane)
                        .layer_count(1),
                )
                .extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })
        };
        let (width, height) = self.coded;
        let device = &self.gpu.device;
        // SAFETY: the command buffer is recording, and both images are as
        // large as the coded picture.
        unsafe {
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default()
                    .image_memory_barriers(std::slice::from_ref(&writable)),
            );
            device.cmd_copy_image(
                commands,
                self.luma.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region(vk::ImageAspectFlags::PLANE_0, (width, height))],
            );
            device.cmd_copy_image(
                commands,
                self.chroma.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region(
                    vk::ImageAspectFlags::PLANE_1,
                    (width / 2, height / 2),
                )],
            );
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(std::slice::from_ref(&ready)),
            );
        }
    }
}

impl Drop for Converter {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the GPU is done: every run is waited for.
        unsafe {
            if let Some(deltas) = &self.deltas {
                device.destroy_descriptor_pool(deltas.pool, None);
                device.destroy_pipeline(deltas.pipeline, None);
                device.destroy_pipeline_layout(deltas.pipeline_layout, None);
                device.destroy_descriptor_set_layout(deltas.set_layout, None);
            }
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.pipeline_layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
            device.destroy_sampler(self.sampler, None);
        }
    }
}
