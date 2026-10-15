//! The pipelines quads are drawn with: one layout for all of them, each
//! made the first time a shader is drawn into a format, with or without
//! blending.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{cell::RefCell, collections::HashMap, ffi::CStr, mem::offset_of, sync::Arc};

use ash::vk;

use crate::{Called, Device, Shader, VulkanError};

const QUAD_SPIRV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/quad.vert.spv"));
const TEXTURE_SPIRV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/texture.frag.spv"));
const SOLID_SPIRV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shaders/solid.frag.spv"));

const MAIN: &CStr = c"main";

/// The push constants every pipeline takes: the vertex shader's matrices,
/// the fragment shaders' alpha and debug tint, and the solid color. The
/// shaders declare the same offsets.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct Standard {
    /// From the target's pixels to clip space, affine: three columns.
    pub matrix: [[f32; 2]; 3],
    /// From the target's pixels to the texture's coordinates.
    pub tex_matrix: [[f32; 2]; 3],
    pub alpha: f32,
    /// 1 to tint what is drawn, as the debug flags ask.
    pub tint: f32,
    pub padding: [f32; 2],
    /// Premultiplied, for solid quads.
    pub color: [f32; 4],
}

const _: () = {
    assert!(offset_of!(Standard, tex_matrix) == 24);
    assert!(offset_of!(Standard, alpha) == 48);
    assert!(offset_of!(Standard, tint) == 52);
    assert!(offset_of!(Standard, color) == 64);
    assert!(size_of::<Standard>() == 80);
};

impl Standard {
    pub fn bytes(&self) -> [u8; size_of::<Self>()] {
        let mut bytes = [0; size_of::<Self>()];
        let scalars = [self.alpha, self.tint];
        let floats = self
            .matrix
            .iter()
            .chain(&self.tex_matrix)
            .flatten()
            .chain(&scalars)
            .chain(&self.padding)
            .chain(&self.color);
        for (at, value) in floats.enumerate() {
            bytes[at * 4..at * 4 + 4].copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }
}

/// What a quad's pixels come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fragment {
    /// A texture, as it is.
    Texture,
    /// One color.
    Solid,
    /// A shader of the compositor's.
    Effect(&'static str),
}

pub struct Pipelines {
    device: Arc<Device>,
    pub set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    cache: vk::PipelineCache,
    vertex: vk::ShaderModule,
    modules: RefCell<HashMap<Fragment, vk::ShaderModule>>,
    pipelines: RefCell<HashMap<(Fragment, vk::Format, bool), vk::Pipeline>>,
}

fn module(
    device: &Device,
    spirv: &[u8],
    what: &'static str,
) -> Result<vk::ShaderModule, VulkanError> {
    let words = ash::util::read_spv(&mut std::io::Cursor::new(spirv))
        .map_err(|_| VulkanError::Call(what, vk::Result::ERROR_INVALID_SHADER_NV))?;
    let info = vk::ShaderModuleCreateInfo::default().code(&words);
    // SAFETY: the info is valid for the call; the SPIR-V was validated
    // when it was built.
    unsafe { device.device.create_shader_module(&info, None) }.called(what)
}

impl Pipelines {
    /// # Errors
    /// When the GPU cannot make the layout or the shaders.
    pub fn new(device: &Arc<Device>) -> Result<Self, VulkanError> {
        let raw = &device.device;
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(TEXTURE)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            vk::DescriptorSetLayoutBinding::default()
                .binding(PARAMS)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let info = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
            .bindings(&bindings);
        let mut pipelines = Self {
            device: Arc::clone(device),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            cache: vk::PipelineCache::null(),
            vertex: vk::ShaderModule::null(),
            modules: RefCell::default(),
            pipelines: RefCell::default(),
        };
        // From here a failure drops `pipelines`, which destroys what was
        // made so far; null handles are ignored.
        // SAFETY: the info is valid for the call.
        pipelines.set_layout = unsafe { raw.create_descriptor_set_layout(&info, None) }
            .called("making the descriptor layout")?;
        let ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .size(size_of::<Standard>() as u32)];
        let layouts = [pipelines.set_layout];
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&ranges);
        // SAFETY: the info is valid for the call.
        pipelines.layout = unsafe { raw.create_pipeline_layout(&info, None) }
            .called("making the pipeline layout")?;
        // SAFETY: the info is valid for the call.
        pipelines.cache =
            unsafe { raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }
                .called("making the pipeline cache")?;
        pipelines.vertex = module(device, QUAD_SPIRV, "making the vertex shader")?;
        Ok(pipelines)
    }

    /// Makes `shader` known, for drawing with `Fragment::Effect` by its
    /// name.
    ///
    /// # Errors
    /// When the GPU refuses its SPIR-V.
    pub fn register(&self, shader: &Shader) -> Result<(), VulkanError> {
        let key = Fragment::Effect(shader.name);
        if self.modules.borrow().contains_key(&key) {
            return Ok(());
        }
        let made = module(&self.device, shader.spirv, "making a shader")?;
        self.modules.borrow_mut().insert(key, made);
        Ok(())
    }

    fn fragment(&self, fragment: Fragment) -> Result<vk::ShaderModule, VulkanError> {
        if let Some(&module) = self.modules.borrow().get(&fragment) {
            return Ok(module);
        }
        let spirv = match fragment {
            Fragment::Texture => TEXTURE_SPIRV,
            Fragment::Solid => SOLID_SPIRV,
            Fragment::Effect(name) => return Err(VulkanError::UnknownShader(name)),
        };
        let made = module(&self.device, spirv, "making a shader")?;
        self.modules.borrow_mut().insert(fragment, made);
        Ok(made)
    }

    /// The pipeline drawing `fragment` into images of `format`, blending
    /// over what is there or not.
    ///
    /// # Errors
    /// When the shader is not registered, or the GPU cannot make the
    /// pipeline.
    pub fn get(
        &self,
        fragment: Fragment,
        format: vk::Format,
        blend: bool,
    ) -> Result<vk::Pipeline, VulkanError> {
        let key = (fragment, format, blend);
        if let Some(&pipeline) = self.pipelines.borrow().get(&key) {
            return Ok(pipeline);
        }
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vertex)
                .name(MAIN),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(self.fragment(fragment)?)
                .name(MAIN),
        ];
        let bindings = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(16)
            .input_rate(vk::VertexInputRate::INSTANCE)];
        let attributes = [vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32B32A32_SFLOAT)];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_STRIP);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        // Premultiplied, as the shaders give their colors.
        let attachments = [vk::PipelineColorBlendAttachmentState::default()
            .blend_enable(blend)
            .src_color_blend_factor(vk::BlendFactor::ONE)
            .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .color_blend_op(vk::BlendOp::ADD)
            .src_alpha_blend_factor(vk::BlendFactor::ONE)
            .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
            .alpha_blend_op(vk::BlendOp::ADD)
            .color_write_mask(vk::ColorComponentFlags::RGBA)];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
        let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let formats = [format];
        let mut rendering =
            vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&vertex_input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&rasterization)
            .multisample_state(&multisample)
            .color_blend_state(&color_blend)
            .dynamic_state(&dynamic)
            .layout(self.layout)
            .push_next(&mut rendering);
        // SAFETY: every struct the info points to lives through the call.
        let pipeline = unsafe {
            self.device
                .device
                .create_graphics_pipelines(self.cache, &[info], None)
        }
        .map_err(|(_, error)| VulkanError::Call("making a pipeline", error))?[0];
        self.pipelines.borrow_mut().insert(key, pipeline);
        Ok(pipeline)
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        let raw = &self.device.device;
        // SAFETY: whoever drops them waited for the GPU to be done with
        // them; null handles are ignored.
        unsafe {
            for (_, pipeline) in self.pipelines.get_mut().drain() {
                raw.destroy_pipeline(pipeline, None);
            }
            for (_, module) in self.modules.get_mut().drain() {
                raw.destroy_shader_module(module, None);
            }
            raw.destroy_shader_module(self.vertex, None);
            raw.destroy_pipeline_cache(self.cache, None);
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

// The descriptor bindings the shaders are built with: TEXTURE and PARAMS.
include!(concat!(env!("OUT_DIR"), "/shaders/bindings.rs"));
