//! The pipelines quads are drawn with: one layout for all of them, one
//! for each shader drawn into a format, with or without blending. The
//! first time a format is drawn into, a thread makes every shader's for it
//! ahead, for the frames after to find them made.

#![expect(unsafe_code, reason = "Vulkan is called through raw function pointers")]

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::CStr,
    mem::offset_of,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Sender},
    },
    thread::JoinHandle,
    time::Instant,
};

use ash::vk;
use tracing::{debug, warn};

use crate::{Called, Device, Matrix, Shader, VulkanError, image::Ycbcr};

const QUAD_SPIRV: &[u8] = include_bytes!("../shaders/quad.vert.spv");
const TEXTURE_SPIRV: &[u8] = include_bytes!("../shaders/texture.frag.spv");
const SOLID_SPIRV: &[u8] = include_bytes!("../shaders/solid.frag.spv");
const SPLIT_SPIRV: &[u8] = include_bytes!("../shaders/split.frag.spv");

const MAIN: &CStr = c"main";

/// The push constants every pipeline takes: the vertex shader's matrices,
/// the fragment shaders' alpha, debug tint, corner shape and dither step,
/// and the solid color. The shaders declare the same offsets.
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
    /// 1 to round corners as circular arcs, 0 as continuous curves.
    pub simple_corners: f32,
    /// One step of the target's colors, as far as noise moves a color
    /// to dither it.
    pub dither_step: f32,
    /// Premultiplied, for solid quads.
    pub color: [f32; 4],
}

const _: () = {
    assert!(offset_of!(Standard, tex_matrix) == 24);
    assert!(offset_of!(Standard, alpha) == 48);
    assert!(offset_of!(Standard, tint) == 52);
    assert!(offset_of!(Standard, simple_corners) == 56);
    assert!(offset_of!(Standard, dither_step) == 60);
    assert!(offset_of!(Standard, color) == 64);
    assert!(size_of::<Standard>() == 80);
};

impl Standard {
    pub fn bytes(&self) -> [u8; size_of::<Self>()] {
        let mut bytes = [0; size_of::<Self>()];
        let scalars = [self.alpha, self.tint, self.simple_corners, self.dither_step];
        let floats = self
            .matrix
            .iter()
            .chain(&self.tex_matrix)
            .flatten()
            .chain(&scalars)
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
    /// A YUV buffer from its luma and chroma, each a texture of its own.
    Split,
    /// A shader of the compositor's.
    Effect(&'static str),
}

impl Fragment {
    pub fn name(self) -> &'static str {
        match self {
            Self::Texture => "texture",
            Self::Solid => "solid",
            Self::Split => "split",
            Self::Effect(name) => name,
        }
    }
}

type Key = (Fragment, vk::Format, bool, Option<Ycbcr>);

#[derive(Clone)]
struct Maker {
    device: Arc<Device>,
    cache: vk::PipelineCache,
    vertex: vk::ShaderModule,
}

impl Maker {
    fn make(
        &self,
        fragment: vk::ShaderModule,
        format: vk::Format,
        blend: bool,
        layout: vk::PipelineLayout,
    ) -> Result<vk::Pipeline, VulkanError> {
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(self.vertex)
                .name(MAIN),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(fragment)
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
            .layout(layout)
            .push_next(&mut rendering);
        self.device.ensure_alive("making a pipeline")?;
        // SAFETY: every struct the info points to lives through the call.
        unsafe {
            self.device
                .device
                .create_graphics_pipelines(self.cache, &[info], None)
        }
        .map(|made| made[0])
        .map_err(|(_, error)| {
            if error == vk::Result::ERROR_DEVICE_LOST {
                self.device.mark_lost();
            }
            VulkanError::Call("making a pipeline", error)
        })
    }
}

#[derive(Default)]
struct Made(Mutex<HashMap<Key, vk::Pipeline>>);

impl Made {
    fn get(&self, key: &Key) -> Option<vk::Pipeline> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .copied()
    }

    fn keep(&self, device: &Device, key: Key, pipeline: vk::Pipeline) -> vk::Pipeline {
        let mut made = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&kept) = made.get(&key) {
            // SAFETY: made just now, nothing has drawn with it.
            unsafe { device.device.destroy_pipeline(pipeline, None) };
            return kept;
        }
        made.insert(key, pipeline);
        pipeline
    }
}

struct Ahead {
    orders: Option<Sender<Vec<(Key, vk::ShaderModule)>>>,
    thread: Option<JoinHandle<()>>,
}

impl Ahead {
    fn start(maker: Maker, layout: vk::PipelineLayout, made: Arc<Made>) -> Self {
        let (orders, taken) = mpsc::channel::<Vec<(Key, vk::ShaderModule)>>();
        let thread = std::thread::Builder::new()
            .name("pipelines".to_owned())
            .spawn(move || {
                if let Err(error) = rustix::process::setpriority_process(None, 10) {
                    warn!("the pipeline thread keeps its priority: {error}");
                }
                for (key, fragment) in taken.iter().flatten() {
                    if maker.device.is_lost() {
                        break;
                    }
                    if made.get(&key).is_some() {
                        continue;
                    }
                    let (_, format, blend, _) = key;
                    match maker.make(fragment, format, blend, layout) {
                        Ok(pipeline) => {
                            made.keep(&maker.device, key, pipeline);
                        }
                        Err(error) if error.is_device_lost() => break,
                        Err(error) => warn!("a pipeline cannot be made ahead: {error}"),
                    }
                }
            })
            .inspect_err(|error| warn!("no pipelines are made ahead: {error}"))
            .ok();
        Self {
            orders: thread.is_some().then_some(orders),
            thread,
        }
    }

    fn order(&self, pipelines: Vec<(Key, vk::ShaderModule)>) {
        if let Some(orders) = &self.orders
            && !pipelines.is_empty()
        {
            let _ = orders.send(pipelines);
        }
    }

    fn stop(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Conversion {
    conversion: vk::SamplerYcbcrConversion,
    sampler: vk::Sampler,
    set_layout: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
}

impl Conversion {
    /// # Safety
    /// The GPU is done with what was drawn through it, and every image
    /// viewed through it is gone.
    unsafe fn destroy(&self, device: &Device) {
        let raw = &device.device;
        // SAFETY: as the caller promises; null handles are ignored.
        unsafe {
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.set_layout, None);
            raw.destroy_sampler(self.sampler, None);
            raw.destroy_sampler_ycbcr_conversion(self.conversion, None);
        }
    }
}

fn push_constants() -> vk::PushConstantRange {
    vk::PushConstantRange::default()
        .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
        .size(size_of::<Standard>() as u32)
}

pub struct Pipelines {
    maker: Maker,
    pub set_layout: vk::DescriptorSetLayout,
    pub layout: vk::PipelineLayout,
    conversions: RefCell<HashMap<Ycbcr, Conversion>>,
    modules: RefCell<HashMap<Fragment, vk::ShaderModule>>,
    made: Arc<Made>,
    formats: RefCell<Vec<vk::Format>>,
    ahead: Ahead,
}

fn module(
    device: &Device,
    spirv: &[u8],
    what: &'static str,
) -> Result<vk::ShaderModule, VulkanError> {
    let words = ash::util::read_spv(&mut std::io::Cursor::new(spirv))
        .map_err(|_| VulkanError::Call(what, vk::Result::ERROR_INVALID_SHADER_NV))?;
    let info = vk::ShaderModuleCreateInfo::default().code(&words);
    device.ensure_alive(what)?;
    // SAFETY: the info is valid for the call; the SPIR-V was validated
    // when it was built.
    unsafe { device.device.create_shader_module(&info, None) }.called_on(device, what)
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
            vk::DescriptorSetLayoutBinding::default()
                .binding(SECOND)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let info = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
            .bindings(&bindings);
        let mut pipelines = Self {
            maker: Maker {
                device: Arc::clone(device),
                cache: vk::PipelineCache::null(),
                vertex: vk::ShaderModule::null(),
            },
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            conversions: RefCell::default(),
            modules: RefCell::default(),
            made: Arc::default(),
            formats: RefCell::default(),
            ahead: Ahead {
                orders: None,
                thread: None,
            },
        };
        // From here a failure drops `pipelines`, which destroys what was
        // made so far; null handles are ignored.
        // SAFETY: the info is valid for the call.
        pipelines.set_layout = unsafe { raw.create_descriptor_set_layout(&info, None) }
            .called("making the descriptor layout")?;
        let ranges = [push_constants()];
        let layouts = [pipelines.set_layout];
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&ranges);
        // SAFETY: the info is valid for the call.
        pipelines.layout = unsafe { raw.create_pipeline_layout(&info, None) }
            .called("making the pipeline layout")?;
        // SAFETY: the info is valid for the call.
        pipelines.maker.cache =
            unsafe { raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) }
                .called("making the pipeline cache")?;
        pipelines.maker.vertex = module(device, QUAD_SPIRV, "making the vertex shader")?;
        pipelines.ahead = Ahead::start(
            pipelines.maker.clone(),
            pipelines.layout,
            Arc::clone(&pipelines.made),
        );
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
        let made = module(&self.maker.device, shader.spirv, "making a shader")?;
        self.modules.borrow_mut().insert(key, made);
        let formats = self.formats.borrow();
        self.ahead.order(
            formats
                .iter()
                .flat_map(|&format| [false, true].map(|blend| ((key, format, blend, None), made)))
                .collect(),
        );
        Ok(())
    }

    fn fragment(&self, fragment: Fragment) -> Result<vk::ShaderModule, VulkanError> {
        if let Some(&module) = self.modules.borrow().get(&fragment) {
            return Ok(module);
        }
        let spirv = match fragment {
            Fragment::Texture => TEXTURE_SPIRV,
            Fragment::Solid => SOLID_SPIRV,
            Fragment::Split => SPLIT_SPIRV,
            Fragment::Effect(name) => return Err(VulkanError::UnknownShader(name)),
        };
        let made = module(&self.maker.device, spirv, "making a shader")?;
        self.modules.borrow_mut().insert(fragment, made);
        Ok(made)
    }

    /// The conversion YUV images read as `ycbcr` are viewed through, made
    /// the first time one is.
    ///
    /// # Errors
    /// When the GPU cannot make it.
    pub(crate) fn conversion(
        &self,
        ycbcr: Ycbcr,
    ) -> Result<vk::SamplerYcbcrConversion, VulkanError> {
        if let Some(made) = self.conversions.borrow().get(&ycbcr) {
            return Ok(made.conversion);
        }
        let made = self.make_conversion(ycbcr)?;
        let conversion = made.conversion;
        self.conversions.borrow_mut().insert(ycbcr, made);
        Ok(conversion)
    }

    fn make_conversion(&self, ycbcr: Ycbcr) -> Result<Conversion, VulkanError> {
        let raw = &self.maker.device.device;
        let filter = if ycbcr.linear {
            vk::Filter::LINEAR
        } else {
            vk::Filter::NEAREST
        };
        let offset = if ycbcr.midpoint {
            vk::ChromaLocation::MIDPOINT
        } else {
            vk::ChromaLocation::COSITED_EVEN
        };
        let info = vk::SamplerYcbcrConversionCreateInfo::default()
            .format(ycbcr.format)
            .ycbcr_model(match ycbcr.encoding.matrix {
                Matrix::Bt601 => vk::SamplerYcbcrModelConversion::YCBCR_601,
                Matrix::Bt709 => vk::SamplerYcbcrModelConversion::YCBCR_709,
                Matrix::Bt2020 => vk::SamplerYcbcrModelConversion::YCBCR_2020,
            })
            .ycbcr_range(if ycbcr.encoding.full_range {
                vk::SamplerYcbcrRange::ITU_FULL
            } else {
                vk::SamplerYcbcrRange::ITU_NARROW
            })
            .x_chroma_offset(offset)
            .y_chroma_offset(offset)
            .chroma_filter(filter);
        let mut made = Conversion {
            // SAFETY: the info is valid for the call.
            conversion: unsafe { raw.create_sampler_ycbcr_conversion(&info, None) }
                .called_on(&self.maker.device, "making a YUV conversion")?,
            sampler: vk::Sampler::null(),
            set_layout: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
        };
        let device = Arc::clone(&self.maker.device);
        let destroy = |made: &Conversion| {
            // SAFETY: made just now, nothing has used them; null handles are
            // ignored.
            unsafe { made.destroy(&device) };
        };
        let mut converted = vk::SamplerYcbcrConversionInfo::default().conversion(made.conversion);
        let info = vk::SamplerCreateInfo::default()
            .min_filter(filter)
            .mag_filter(filter)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .push_next(&mut converted);
        // SAFETY: the info and its chain live through the call.
        made.sampler = unsafe { raw.create_sampler(&info, None) }
            .called("making a YUV sampler")
            .inspect_err(|_| destroy(&made))?;
        let samplers = [made.sampler];
        let bindings = [
            vk::DescriptorSetLayoutBinding::default()
                .binding(TEXTURE)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
                .immutable_samplers(&samplers),
            vk::DescriptorSetLayoutBinding::default()
                .binding(PARAMS)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT),
        ];
        let info = vk::DescriptorSetLayoutCreateInfo::default()
            .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
            .bindings(&bindings);
        // SAFETY: the info is valid for the call.
        made.set_layout = unsafe { raw.create_descriptor_set_layout(&info, None) }
            .called("making a YUV descriptor layout")
            .inspect_err(|_| destroy(&made))?;
        let ranges = [push_constants()];
        let layouts = [made.set_layout];
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&layouts)
            .push_constant_ranges(&ranges);
        // SAFETY: the info is valid for the call.
        made.layout = unsafe { raw.create_pipeline_layout(&info, None) }
            .called("making a YUV pipeline layout")
            .inspect_err(|_| destroy(&made))?;
        Ok(made)
    }

    pub(crate) fn layout_of(&self, ycbcr: Option<Ycbcr>) -> vk::PipelineLayout {
        ycbcr
            .and_then(|ycbcr| {
                self.conversions
                    .borrow()
                    .get(&ycbcr)
                    .map(|made| made.layout)
            })
            .unwrap_or(self.layout)
    }

    /// The pipeline drawing `fragment` into images of `format`, from one
    /// read as `ycbcr` if it is YUV, blending over what is there or not.
    ///
    /// # Errors
    /// When the shader is not registered, or the GPU cannot make the
    /// pipeline.
    pub fn get(
        &self,
        fragment: Fragment,
        format: vk::Format,
        blend: bool,
        ycbcr: Option<Ycbcr>,
    ) -> Result<vk::Pipeline, VulkanError> {
        let key = (fragment, format, blend, ycbcr);
        if let Some(pipeline) = self.made.get(&key) {
            return Ok(pipeline);
        }
        self.make_ahead(format)?;
        let started = Instant::now();
        let pipeline = self.maker.make(
            self.fragment(fragment)?,
            format,
            blend,
            self.layout_of(ycbcr),
        )?;
        debug!(
            ?fragment,
            ?format,
            blend,
            ?ycbcr,
            took = ?started.elapsed(),
            "a pipeline made while drawing"
        );
        Ok(self.made.keep(&self.maker.device, key, pipeline))
    }

    fn make_ahead(&self, format: vk::Format) -> Result<(), VulkanError> {
        if self.formats.borrow().contains(&format) {
            return Ok(());
        }
        self.formats.borrow_mut().push(format);
        self.fragment(Fragment::Texture)?;
        self.fragment(Fragment::Solid)?;
        let modules = self.modules.borrow();
        self.ahead.order(
            modules
                .iter()
                .flat_map(|(&fragment, &module)| {
                    [false, true].map(|blend| ((fragment, format, blend, None), module))
                })
                .filter(|(key, _)| self.made.get(key).is_none())
                .collect(),
        );
        Ok(())
    }
}

impl Drop for Pipelines {
    fn drop(&mut self) {
        self.ahead.stop();
        let raw = &self.maker.device.device;
        // SAFETY: whoever drops them waited for the GPU to be done with
        // them, and the thread making them ahead has ended; null handles
        // are ignored.
        unsafe {
            for (_, pipeline) in self
                .made
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .drain()
            {
                raw.destroy_pipeline(pipeline, None);
            }
            for (_, module) in self.modules.get_mut().drain() {
                raw.destroy_shader_module(module, None);
            }
            raw.destroy_shader_module(self.maker.vertex, None);
            raw.destroy_pipeline_cache(self.maker.cache, None);
            for (_, conversion) in self.conversions.get_mut().drain() {
                conversion.destroy(&self.maker.device);
            }
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.set_layout, None);
        }
    }
}

// The descriptor bindings the shaders are built with: TEXTURE, PARAMS and
// SECOND.
include!("../shaders/bindings.rs");
