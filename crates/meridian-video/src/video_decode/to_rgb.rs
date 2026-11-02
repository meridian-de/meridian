//! Decoded pictures turned from NV12 into XRGB by a compute shader, for a
//! compositor that does not take NV12.

use std::{io::Cursor, rc::Rc};

use ash::vk;

use crate::{
    gpu::{Called, Gpu, GpuError},
    h265::Signal,
};

const SHADER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/to_rgb.comp.spv"));
const GROUP_PIXELS: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    size: [u32; 2],
    stride: u32,
    chroma_at: u32,
    rgb_stride: u32,
    padding: [u32; 3],
    levels: [f32; 4],
    coefficients: [f32; 4],
}

fn equations(signal: Signal) -> ([f32; 4], [f32; 4]) {
    let levels = if signal.full_range {
        [0.0, 1.0, 1.0, 0.0]
    } else {
        [16.0, 255.0 / 219.0, 255.0 / 224.0, 0.0]
    };
    let (red, blue) = signal.weights();
    let green = 1.0 - red - blue;
    let coefficients = [
        2.0 * (1.0 - red),
        2.0 * blue * (1.0 - blue) / green,
        2.0 * red * (1.0 - red) / green,
        2.0 * (1.0 - blue),
    ];
    (levels, coefficients)
}

pub struct ToRgb {
    gpu: Rc<Gpu>,
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    pipeline: vk::Pipeline,
    pool: vk::DescriptorPool,
    sets: Vec<vk::DescriptorSet>,
    push: Push,
}

impl ToRgb {
    /// Turns what is in `nv12` into each of `outputs`, pictures `size` large
    /// whose samples stand for colors as `signal` says.
    ///
    /// # Errors
    /// When the GPU cannot make the pipeline.
    #[expect(
        clippy::too_many_lines,
        reason = "the pipeline's parts, each made before what needs it"
    )]
    pub fn new(
        gpu: &Rc<Gpu>,
        nv12: vk::Buffer,
        outputs: &[vk::Buffer],
        size: (u32, u32),
        (stride, chroma_at, rgb_stride): (u32, u32, u32),
        signal: Signal,
    ) -> Result<Self, GpuError> {
        let device = &gpu.device;
        let code = ash::util::read_spv(&mut Cursor::new(SHADER)).map_err(|_| {
            GpuError::Call("reading the shader", vk::Result::ERROR_INVALID_SHADER_NV)
        })?;
        let bindings = [0, 1].map(|binding| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let push_range = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(std::mem::size_of::<Push>() as u32)];
        let count = outputs.len() as u32;
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(2 * count)];
        // SAFETY: every info lives through its call; what was made before a
        // failure is let go of with the device.
        unsafe {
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
                        .push_constant_ranges(&push_range),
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
                        .max_sets(count)
                        .pool_sizes(&sizes),
                    None,
                )
                .called("making descriptors")?;
            let layouts = vec![set_layout; outputs.len()];
            let sets = device
                .allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(pool)
                        .set_layouts(&layouts),
                )
                .called("making descriptors")?;
            for (set, output) in sets.iter().zip(outputs) {
                let from = [vk::DescriptorBufferInfo::default()
                    .buffer(nv12)
                    .range(vk::WHOLE_SIZE)];
                let into = [vk::DescriptorBufferInfo::default()
                    .buffer(*output)
                    .range(vk::WHOLE_SIZE)];
                let writes = [
                    vk::WriteDescriptorSet::default()
                        .dst_set(*set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&from),
                    vk::WriteDescriptorSet::default()
                        .dst_set(*set)
                        .dst_binding(1)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&into),
                ];
                device.update_descriptor_sets(&writes, &[]);
            }
            Ok(Self {
                gpu: Rc::clone(gpu),
                set_layout,
                pipeline_layout,
                pipeline,
                pool,
                sets,
                push: {
                    let (levels, coefficients) = equations(signal);
                    Push {
                        size: [size.0, size.1],
                        stride,
                        chroma_at,
                        rgb_stride,
                        padding: [0; 3],
                        levels,
                        coefficients,
                    }
                },
            })
        }
    }

    /// Records turning the picture into output `index`.
    pub fn record(&self, commands: vk::CommandBuffer, index: usize) {
        let device = &self.gpu.device;
        let [width, height] = self.push.size;
        // SAFETY: the commands are recording, on a family that computes, and
        // the buffers outlive the run.
        unsafe {
            device.cmd_bind_pipeline(commands, vk::PipelineBindPoint::COMPUTE, self.pipeline);
            device.cmd_bind_descriptor_sets(
                commands,
                vk::PipelineBindPoint::COMPUTE,
                self.pipeline_layout,
                0,
                &[self.sets[index]],
                &[],
            );
            device.cmd_push_constants(
                commands,
                self.pipeline_layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                std::slice::from_raw_parts(
                    (&raw const self.push).cast::<u8>(),
                    std::mem::size_of::<Push>(),
                ),
            );
            device.cmd_dispatch(
                commands,
                width.div_ceil(GROUP_PIXELS),
                height.div_ceil(GROUP_PIXELS),
                1,
            );
        }
    }
}

impl Drop for ToRgb {
    fn drop(&mut self) {
        let device = &self.gpu.device;
        // SAFETY: the decoder waits for every run before dropping this.
        unsafe {
            device.destroy_pipeline(self.pipeline, None);
            device.destroy_pipeline_layout(self.pipeline_layout, None);
            device.destroy_descriptor_pool(self.pool, None);
            device.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}
