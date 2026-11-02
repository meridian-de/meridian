//! Frames turned from the compositor's BGRX into NV12 by a compute shader:
//! luma and chroma each in an image of their own, from which they are
//! copied into whatever encodes them.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{collections::HashMap, io::Cursor, rc::Rc};

use ash::vk;

use crate::{
    gpu::{Called, Gpu, GpuError, Image, color_range},
    place::Place,
};

const SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/convert.comp.spv"));
const GROUP_PIXELS: u32 = 16;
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
    pub luma: Image,
    pub chroma: Image,
}

impl Converter {
    /// # Errors
    /// When the GPU cannot make the pipeline or the images.
    #[expect(
        clippy::too_many_lines,
        reason = "the pipeline's parts, each made before what needs it"
    )]
    pub fn new(gpu: &Rc<Gpu>, coded: (u32, u32)) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let usage = vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::TRANSFER_SRC;
        let luma = Image::new(gpu, vk::Format::R8_UNORM, coded, usage, "the luma image")?;
        let chroma = Image::new(
            gpu,
            vk::Format::R8G8_UNORM,
            (coded.0 / 2, coded.1 / 2),
            usage,
            "the chroma image",
        )?;
        let code = ash::util::read_spv(&mut Cursor::new(SHADER)).map_err(|_| {
            GpuError::Call("reading the shader", vk::Result::ERROR_INVALID_SHADER_NV)
        })?;
        let bindings = [
            (0, vk::DescriptorType::SAMPLED_IMAGE),
            (1, vk::DescriptorType::SAMPLER),
            (2, vk::DescriptorType::STORAGE_IMAGE),
            (3, vk::DescriptorType::STORAGE_IMAGE),
        ]
        .map(|(binding, kind)| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding)
                .descriptor_type(kind)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(u32::try_from(std::mem::size_of::<Place>()).unwrap_or(64))];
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
            let set_layout = device
                .create_descriptor_set_layout(
                    &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                    None,
                )
                .called("making the shader's layout")?;
            let pipeline_layout = device
                .create_pipeline_layout(
                    &vk::PipelineLayoutCreateInfo::default()
                        .set_layouts(std::slice::from_ref(&set_layout))
                        .push_constant_ranges(&push),
                    None,
                )
                .called("making the shader's layout")?;
            let module = device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)
                .called("making the shader")?;
            let stage = vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::COMPUTE)
                .module(module)
                .name(c"main");
            let pipeline = device
                .create_compute_pipelines(
                    vk::PipelineCache::null(),
                    &[vk::ComputePipelineCreateInfo::default()
                        .stage(stage)
                        .layout(pipeline_layout)],
                    None,
                )
                .map_err(|(_, error)| error)
                .called("making the shader")?[0];
            device.destroy_shader_module(module, None);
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
                luma,
                chroma,
            })
        }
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
    /// chroma are then ready to be copied from.
    ///
    /// # Errors
    /// When the GPU cannot make the descriptors.
    pub fn record(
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
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().image_memory_barriers(&after),
            );
        }
        Ok(())
    }

    /// Records copying luma and chroma one after the other into `buffer`,
    /// each in rows as wide as the coded picture.
    pub fn copy_to_buffer(&self, commands: vk::CommandBuffer, buffer: vk::Buffer) {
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
                &[region(u64::from(width * height), (width / 2, height / 2))],
            );
            device.cmd_pipeline_barrier2(
                commands,
                &vk::DependencyInfo::default().memory_barriers(std::slice::from_ref(&to_host)),
            );
        }
    }

    /// Records copying luma and chroma into the planes of `image`, an NV12
    /// image in no layout yet, leaving it in `layout` for `stage`.
    pub fn copy_to_image(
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
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.pipeline_layout, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
            device.destroy_sampler(self.sampler, None);
        }
    }
}
