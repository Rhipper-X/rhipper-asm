//! Triangles drawn by the graphics processor: pictures it keeps, that are drawn to and read as
//! textures; shaders for a vertex and for a pixel, with the textures and numbers a pixel's reads;
//! and a command buffer that draws with them, and copies pictures from and to the host's buffers.
//!
//! A picture stays in the one layout that allows all of this, so nothing here keeps track of
//! what a picture was last used for.

use std::sync::Arc;

use ash::vk;

use super::{Buffer, Device, failed};

const GENERAL: vk::ImageLayout = vk::ImageLayout::GENERAL;

fn whole() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1)
}

fn layer() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1)
}

/// A picture in the graphics processor's memory.
pub(crate) struct Image {
    device: Arc<Device>,
    raw: vk::Image,
    pub(crate) view: vk::ImageView,
    memory: vk::DeviceMemory,
    pub(crate) size: [u32; 2],
}

impl Image {
    /// A picture of a form and size, which may be drawn to or only read.
    pub(crate) fn new(device: &Arc<Device>, format: vk::Format, size: [u32; 2], drawn_to: bool) -> Result<Self, String> {
        use vk::ImageUsageFlags as Usage;
        let mut usage = Usage::SAMPLED | Usage::TRANSFER_SRC | Usage::TRANSFER_DST;
        if drawn_to {
            usage |= Usage::COLOR_ATTACHMENT;
        }
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D { width: size[0], height: size[1], depth: 1 })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let raw = &device.raw;
        // SAFETY: each thing is made by the device and bound once; dropping `made` takes back
        // what there is when a later one fails.
        unsafe {
            let image = raw.create_image(&info, None).map_err(failed("no picture"))?;
            let mut made = Self { device: device.clone(), raw: image, view: vk::ImageView::null(), memory: vk::DeviceMemory::null(), size };
            let needs = raw.get_image_memory_requirements(image);
            let kind = [vk::MemoryPropertyFlags::DEVICE_LOCAL, vk::MemoryPropertyFlags::empty()]
                .into_iter()
                .find_map(|kind| device.memory_type(needs.memory_type_bits, kind))
                .ok_or("no memory of the kind a picture needs")?;
            made.memory = raw
                .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind), None)
                .map_err(failed("no memory for a picture"))?;
            raw.bind_image_memory(image, made.memory, 0).map_err(failed("a picture does not take its memory"))?;
            let view = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(whole());
            made.view = raw.create_image_view(&view, None).map_err(failed("a picture is not to be read"))?;
            Ok(made)
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: a renderer waits for the graphics processor before it lets go of its pictures.
        unsafe {
            let raw = &self.device.raw;
            raw.destroy_image_view(self.view, None);
            raw.destroy_image(self.raw, None);
            raw.free_memory(self.memory, None);
        }
    }
}

/// How pictures of one form are drawn to: what is there stays, and what is drawn is kept.
pub(crate) struct Target {
    device: Arc<Device>,
    raw: vk::RenderPass,
}

impl Target {
    pub(crate) fn new(device: &Arc<Device>, format: vk::Format) -> Result<Self, String> {
        let attachments = [vk::AttachmentDescription::default()
            .format(format)
            .samples(vk::SampleCountFlags::TYPE_1)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
            .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
            .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
            .initial_layout(GENERAL)
            .final_layout(GENERAL)];
        let colours = [vk::AttachmentReference::default().attachment(0).layout(GENERAL)];
        let subpasses =
            [vk::SubpassDescription::default().pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS).color_attachments(&colours)];
        let info = vk::RenderPassCreateInfo::default().attachments(&attachments).subpasses(&subpasses);
        // SAFETY: the description is whole.
        let raw = unsafe { device.raw.create_render_pass(&info, None) }.map_err(failed("no way to draw to a picture"))?;
        Ok(Self { device: device.clone(), raw })
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_render_pass(self.raw, None) };
    }
}

/// A picture as what is drawn to.
pub(crate) struct Frame {
    device: Arc<Device>,
    raw: vk::Framebuffer,
    size: [u32; 2],
}

impl Frame {
    pub(crate) fn new(target: &Target, image: &Image) -> Result<Self, String> {
        let views = [image.view];
        let info = vk::FramebufferCreateInfo::default()
            .render_pass(target.raw)
            .attachments(&views)
            .width(image.size[0])
            .height(image.size[1])
            .layers(1);
        // SAFETY: the view is of a picture that may be drawn to, of the target's form.
        let raw = unsafe { target.device.raw.create_framebuffer(&info, None) }.map_err(failed("a picture is not to be drawn to"))?;
        Ok(Self { device: target.device.clone(), raw, size: image.size })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_framebuffer(self.raw, None) };
    }
}

/// How a texture is read between and past its texels.
pub(crate) struct Sampler {
    device: Arc<Device>,
    pub(crate) raw: vk::Sampler,
}

impl Sampler {
    pub(crate) fn new(device: &Arc<Device>, wrap: [vk::SamplerAddressMode; 2], smooth: bool) -> Result<Self, String> {
        let filter = if smooth { vk::Filter::LINEAR } else { vk::Filter::NEAREST };
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(filter)
            .min_filter(filter)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(wrap[0])
            .address_mode_v(wrap[1])
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE);
        // SAFETY: the description is whole.
        let raw = unsafe { device.raw.create_sampler(&info, None) }.map_err(failed("no way to read a texture"))?;
        Ok(Self { device: device.clone(), raw })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_sampler(self.raw, None) };
    }
}

/// A shader of one kind: a vertex's, with `vs_main`, or a pixel's, with `fs_main`.
pub(crate) struct Module {
    device: Arc<Device>,
    raw: vk::ShaderModule,
}

impl Module {
    pub(crate) fn new(device: &Arc<Device>, words: &[u32]) -> Result<Self, String> {
        // SAFETY: the words are a shader's, which the device checks no further than it says.
        let raw = unsafe { device.raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(words), None) }
            .map_err(failed("no shader"))?;
        Ok(Self { device: device.clone(), raw })
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_shader_module(self.raw, None) };
    }
}

/// A vertex's shader and a pixel's together. The pixel's reads a buffer of numbers at binding 0,
/// and for the texture of number `n` the texture at `1 + 2n` and how it is read at `2 + 2n`. The
/// vertex's may read a buffer of numbers at binding 40. Where in its buffer each of the numbers
/// is, is said with each shape that is drawn, so what a shader reads is said once and kept.
pub(crate) struct Shader {
    device: Arc<Device>,
    vertex: Arc<Module>,
    pixel: Arc<Module>,
    set: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    /// The numbers of the textures it reads.
    pub(crate) textures: Vec<u32>,
    /// Whether the vertex's shader reads numbers.
    placed: bool,
}

/// Where the numbers a vertex's shader reads are bound.
const PLACE: u32 = 40;

impl Shader {
    pub(crate) fn new(vertex: &Arc<Module>, pixel: &Arc<Module>, textures: &[u32], placed: bool) -> Result<Self, String> {
        let device = &vertex.device;
        let binding = |n: u32, kind: vk::DescriptorType| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(n)
                .descriptor_type(kind)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)
        };
        let mut bindings = vec![binding(0, vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)];
        for &texture in textures {
            bindings.push(binding(1 + 2 * texture, vk::DescriptorType::SAMPLED_IMAGE));
            bindings.push(binding(2 + 2 * texture, vk::DescriptorType::SAMPLER));
        }
        if placed {
            bindings.push(binding(PLACE, vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC).stage_flags(vk::ShaderStageFlags::VERTEX));
        }
        let raw = &device.raw;
        // SAFETY: each description is whole; dropping `made` takes back what there is when a
        // later one fails.
        unsafe {
            let mut made = Self {
                device: device.clone(),
                vertex: vertex.clone(),
                pixel: pixel.clone(),
                set: vk::DescriptorSetLayout::null(),
                layout: vk::PipelineLayout::null(),
                textures: textures.to_vec(),
                placed,
            };
            made.set = raw
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(failed("no layout of what a shader reads"))?;
            let sets = [made.set];
            made.layout = raw
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets), None)
                .map_err(failed("no layout of a shader"))?;
            Ok(made)
        }
    }
}

impl Drop for Shader {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe {
            let raw = &self.device.raw;
            raw.destroy_pipeline_layout(self.layout, None);
            raw.destroy_descriptor_set_layout(self.set, None);
        }
    }
}
/// How what is drawn is mixed with what is there: what the new colour, the new alpha, the old
/// colour and the old alpha are multiplied by, and how colours and alphas are then put together.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Mix {
    pub(crate) factors: [vk::BlendFactor; 4],
    pub(crate) ways: [vk::BlendOp; 2],
}

/// What the graphics processor made of shaders, as bytes it takes back in a later run in place
/// of making the same again.
pub(crate) struct Made {
    device: Arc<Device>,
    raw: vk::PipelineCache,
}

impl Made {
    /// Starts from the bytes of an earlier run, or from nothing: bytes that are another
    /// graphics processor's, or no such bytes at all, are left aside by the device.
    pub(crate) fn new(device: &Arc<Device>, bytes: &[u8]) -> Result<Self, String> {
        // SAFETY: the device reads no more than the bytes given, and tells by their start
        // whether they are its own.
        let raw = unsafe { device.raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default().initial_data(bytes), None) }
            .or_else(|_| unsafe { device.raw.create_pipeline_cache(&vk::PipelineCacheCreateInfo::default(), None) })
            .map_err(failed("nothing is kept of what is made of shaders"))?;
        Ok(Self { device: device.clone(), raw })
    }

    /// The bytes to start a later run from.
    pub(crate) fn bytes(&self) -> Result<Vec<u8>, String> {
        // SAFETY: nothing is being made with it meanwhile.
        unsafe { self.device.raw.get_pipeline_cache_data(self.raw) }.map_err(failed("what is made of shaders is not given"))
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_pipeline_cache(self.raw, None) };
    }
}

/// A shader with everything else that is settled before a triangle is drawn.
pub(crate) struct Pipeline {
    device: Arc<Device>,
    raw: vk::Pipeline,
}

impl Pipeline {
    /// `inputs` is how many numbers of four parts a vertex has, one after the other.
    pub(crate) fn new(
        shader: &Shader,
        target: &Target,
        made: &Made,
        inputs: u32,
        mix: Option<Mix>,
        write: [bool; 4],
    ) -> Result<Self, String> {
        let device = &shader.device;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::VERTEX).module(shader.vertex.raw).name(c"vs_main"),
            vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::FRAGMENT).module(shader.pixel.raw).name(c"fs_main"),
        ];
        let rows = [vk::VertexInputBindingDescription::default().binding(0).stride(16 * inputs).input_rate(vk::VertexInputRate::VERTEX)];
        let parts: Vec<_> = (0..inputs)
            .map(|n| {
                vk::VertexInputAttributeDescription::default().location(n).binding(0).format(vk::Format::R32G32B32A32_SFLOAT).offset(16 * n)
            })
            .collect();
        // A vertex with no numbers of its own has no rows to read.
        let rows = if inputs == 0 { &rows[..0] } else { &rows[..] };
        let input =
            vk::PipelineVertexInputStateCreateInfo::default().vertex_binding_descriptions(rows).vertex_attribute_descriptions(&parts);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let mut mask = vk::ColorComponentFlags::empty();
        for (n, part) in [vk::ColorComponentFlags::R, vk::ColorComponentFlags::G, vk::ColorComponentFlags::B, vk::ColorComponentFlags::A]
            .into_iter()
            .enumerate()
        {
            if write[n] {
                mask |= part;
            }
        }
        let mut blend = vk::PipelineColorBlendAttachmentState::default().color_write_mask(mask);
        if let Some(mix) = mix {
            blend = blend
                .blend_enable(true)
                .src_color_blend_factor(mix.factors[0])
                .src_alpha_blend_factor(mix.factors[1])
                .dst_color_blend_factor(mix.factors[2])
                .dst_alpha_blend_factor(mix.factors[3])
                .color_blend_op(mix.ways[0])
                .alpha_blend_op(mix.ways[1]);
        }
        let blends = [blend];
        let colours = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blends);
        let later = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR, vk::DynamicState::BLEND_CONSTANTS];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&later);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .color_blend_state(&colours)
            .dynamic_state(&dynamic)
            .layout(shader.layout)
            .render_pass(target.raw)
            .subpass(0);
        // SAFETY: every part of the description is whole and lives past the call.
        let taken = unsafe { device.raw.create_graphics_pipelines(made.raw, &[info], None) };
        let raw = taken.map_err(|(_, why)| format!("a shader is not taken: {why}"))?[0];
        Ok(Self { device: device.clone(), raw })
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_pipeline(self.raw, None) };
    }
}

/// How many times it can be said what a shader reads, and how many textures those can name
/// between them, before all that was said is to be let go of.
const SETS: u32 = 2048;
const READ: u32 = SETS * 4;
/// The most textures a shader reads.
const MOST: u32 = 16;

/// What shaders read, each said once and kept for every shape drawn with the same shader and
/// the same textures.
pub(crate) struct Sets {
    device: Arc<Device>,
    pool: vk::DescriptorPool,
    /// How many were said since the last time all were let go of, and how many textures they name.
    said: u32,
    read: u32,
}

impl Sets {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, String> {
        let sizes = [
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC).descriptor_count(SETS * 2),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLED_IMAGE).descriptor_count(READ),
            vk::DescriptorPoolSize::default().ty(vk::DescriptorType::SAMPLER).descriptor_count(READ),
        ];
        // SAFETY: the description is whole.
        let pool =
            unsafe { device.raw.create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(SETS).pool_sizes(&sizes), None) }
                .map_err(failed("no sets of what shaders read"))?;
        Ok(Self { device: device.clone(), pool, said: 0, read: 0 })
    }

    /// Whether there is room to say once more what a shader reads, whatever the shader.
    pub(crate) fn has_room(&self) -> bool {
        self.said < SETS && self.read + MOST <= READ
    }

    /// Lets go of all that was said. The graphics processor is to be done with every shape
    /// drawn with any of it.
    pub(crate) fn forget(&mut self) -> Result<(), String> {
        (self.said, self.read) = (0, 0);
        // SAFETY: nothing of the pool is in use any more.
        unsafe { self.device.raw.reset_descriptor_pool(self.pool, vk::DescriptorPoolResetFlags::empty()) }.map_err(failed("sets stay"))
    }

    /// Says what a shader reads: the buffer its pixel's numbers are in and the one its vertex's
    /// are in, each with how many bytes the numbers are, and its textures in the order it names
    /// them, each with how it is read. There is to be room.
    pub(crate) fn say(
        &mut self,
        shader: &Shader,
        numbers: (&Buffer, usize),
        place: Option<(&Buffer, usize)>,
        textures: &[(vk::ImageView, vk::Sampler)],
    ) -> Result<vk::DescriptorSet, String> {
        assert_eq!(textures.len(), shader.textures.len(), "a shader has all of its textures");
        assert_eq!(place.is_some(), shader.placed, "a vertex's shader has its numbers");
        assert!(textures.len() <= MOST as usize, "a shader reads no more textures than there are");
        let layouts = [shader.set];
        let part = |(buffer, size): (&Buffer, usize)| [vk::DescriptorBufferInfo::default().buffer(buffer.raw).range(size as u64)];
        let (buffer, placing) = (part(numbers), place.map(part));
        let images: Vec<_> = textures
            .iter()
            .map(|(view, sampler)| {
                [
                    vk::DescriptorImageInfo::default().image_view(*view).image_layout(GENERAL),
                    vk::DescriptorImageInfo::default().sampler(*sampler),
                ]
            })
            .collect();
        self.said += 1;
        self.read += textures.len() as u32;
        // SAFETY: the pool has room while `has_room` says so, and everything named is alive.
        unsafe {
            let raw = &self.device.raw;
            let set = raw
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.pool).set_layouts(&layouts))
                .map_err(failed("no set of what a shader reads"))?[0];
            let mut writes = vec![
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)
                    .buffer_info(&buffer),
            ];
            if let Some(placing) = &placing {
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(PLACE)
                        .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)
                        .buffer_info(placing),
                );
            }
            for (n, both) in images.iter().enumerate() {
                let texture = shader.textures[n];
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(1 + 2 * texture)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&both[..1]),
                );
                writes.push(
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(2 + 2 * texture)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&both[1..]),
                );
            }
            raw.update_descriptor_sets(&writes, &[]);
            Ok(set)
        }
    }
}

impl Drop for Sets {
    fn drop(&mut self) {
        // SAFETY: as for a picture.
        unsafe { self.device.raw.destroy_descriptor_pool(self.pool, None) };
    }
}

/// What a painter has set that the next shape may leave as it is.
#[derive(Default)]
struct Set {
    pipeline: vk::Pipeline,
    part: Option<[u32; 4]>,
    constant: Option<[u32; 4]>,
    indices: vk::Buffer,
}

/// A command buffer that draws and copies pictures, and whether the graphics processor is done
/// with it.
pub(crate) struct Painter {
    device: Arc<Device>,
    pool: vk::CommandPool,
    raw: vk::CommandBuffer,
    fence: vk::Fence,
    set: Set,
    given: bool,
}

impl Painter {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, String> {
        if !device.draws {
            return Err(format!("{} does not draw", device.name));
        }
        let raw = &device.raw;
        // SAFETY: each description is whole; dropping `made` takes back what there is when a
        // later one fails.
        unsafe {
            let pool = raw
                .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(device.family), None)
                .map_err(failed("no commands"))?;
            let mut made = Self {
                device: device.clone(),
                pool,
                raw: vk::CommandBuffer::null(),
                fence: vk::Fence::null(),
                set: Set::default(),
                given: false,
            };
            made.raw = raw
                .allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1))
                .map_err(failed("no command buffer"))?[0];
            made.fence = raw.create_fence(&vk::FenceCreateInfo::default(), None).map_err(failed("no fence"))?;
            Ok(made)
        }
    }

    /// Waits until the graphics processor is done with what was given last.
    pub(crate) fn wait(&mut self) -> Result<(), String> {
        if std::mem::take(&mut self.given) {
            // SAFETY: the fence is that of the submission.
            unsafe {
                self.device.raw.wait_for_fences(&[self.fence], true, u64::MAX).map_err(failed("the graphics processor is gone"))?;
                self.device.raw.reset_fences(&[self.fence]).map_err(failed("a fence stays"))?;
            }
        }
        Ok(())
    }

    /// Starts over, once the graphics processor is done with the last commands.
    pub(crate) fn begin(&mut self) -> Result<(), String> {
        self.wait()?;
        self.set = Set::default();
        // SAFETY: nothing of the pool is in use any more.
        unsafe {
            let raw = &self.device.raw;
            raw.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty()).map_err(failed("commands stay"))?;
            let once = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            raw.begin_command_buffer(self.raw, &once).map_err(failed("no commands are taken"))
        }
    }

    /// Makes a new picture one that may be drawn to, read and copied.
    pub(crate) fn ready(&mut self, image: &Image) {
        let barrier = [vk::ImageMemoryBarrier::default()
            .old_layout(vk::ImageLayout::UNDEFINED)
            .new_layout(GENERAL)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image.raw)
            .subresource_range(whole())
            .dst_access_mask(vk::AccessFlags::TRANSFER_WRITE | vk::AccessFlags::SHADER_READ)];
        // SAFETY: the command buffer is being written, outside of any drawing.
        unsafe {
            self.device.raw.cmd_pipeline_barrier(
                self.raw,
                vk::PipelineStageFlags::TOP_OF_PIPE,
                vk::PipelineStageFlags::TRANSFER | vk::PipelineStageFlags::FRAGMENT_SHADER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &barrier,
            );
        }
    }

    fn region(image: &Image, at: usize) -> [vk::BufferImageCopy; 1] {
        [vk::BufferImageCopy::default().buffer_offset(at as u64).image_subresource(layer()).image_extent(vk::Extent3D {
            width: image.size[0],
            height: image.size[1],
            depth: 1,
        })]
    }

    /// Copies a picture's pixels, row after row, from a buffer.
    pub(crate) fn upload(&mut self, from: &Buffer, at: usize, to: &Image) {
        // SAFETY: the command buffer is being written outside of any drawing, and the buffer has
        // the picture's pixels from `at` on.
        unsafe { self.device.raw.cmd_copy_buffer_to_image(self.raw, from.raw, to.raw, GENERAL, &Self::region(to, at)) };
    }

    /// Copies a picture's pixels, row after row, to a buffer.
    pub(crate) fn download(&mut self, from: &Image, to: &Buffer, at: usize) {
        // SAFETY: as for an upload.
        unsafe { self.device.raw.cmd_copy_image_to_buffer(self.raw, from.raw, GENERAL, to.raw, &Self::region(from, at)) };
    }

    /// What follows sees all that was drawn and copied before.
    pub(crate) fn barrier(&mut self) {
        use vk::{AccessFlags as Access, PipelineStageFlags as Stage};
        let stages = Stage::COLOR_ATTACHMENT_OUTPUT | Stage::FRAGMENT_SHADER | Stage::TRANSFER;
        let barrier =
            [vk::MemoryBarrier::default().src_access_mask(Access::COLOR_ATTACHMENT_WRITE | Access::TRANSFER_WRITE).dst_access_mask(
                Access::SHADER_READ
                    | Access::COLOR_ATTACHMENT_READ
                    | Access::COLOR_ATTACHMENT_WRITE
                    | Access::TRANSFER_READ
                    | Access::TRANSFER_WRITE,
            )];
        // SAFETY: the command buffer is being written, outside of any drawing.
        unsafe { self.device.raw.cmd_pipeline_barrier(self.raw, stages, stages, vk::DependencyFlags::empty(), &barrier, &[], &[]) };
    }

    /// Starts drawing to a picture.
    pub(crate) fn start(&mut self, target: &Target, frame: &Frame) {
        let area = vk::Rect2D { offset: vk::Offset2D::default(), extent: vk::Extent2D { width: frame.size[0], height: frame.size[1] } };
        let info = vk::RenderPassBeginInfo::default().render_pass(target.raw).framebuffer(frame.raw).render_area(area);
        let viewport =
            [vk::Viewport { x: 0.0, y: 0.0, width: frame.size[0] as f32, height: frame.size[1] as f32, min_depth: 0.0, max_depth: 1.0 }];
        // SAFETY: the command buffer is being written, and the picture is of the target's form.
        unsafe {
            self.device.raw.cmd_begin_render_pass(self.raw, &info, vk::SubpassContents::INLINE);
            self.device.raw.cmd_set_viewport(self.raw, 0, &viewport);
        }
    }

    /// Ends drawing to the picture.
    pub(crate) fn end(&mut self) {
        // SAFETY: drawing was started.
        unsafe { self.device.raw.cmd_end_render_pass(self.raw) };
    }

    /// Fills a part of the picture being drawn to: its left, top, right and bottom.
    pub(crate) fn clear(&mut self, part: [u32; 4], colour: [f32; 4]) {
        let what = [vk::ClearAttachment::default()
            .aspect_mask(vk::ImageAspectFlags::COLOR)
            .color_attachment(0)
            .clear_value(vk::ClearValue { color: vk::ClearColorValue { float32: colour } })];
        let rect = [vk::ClearRect::default().rect(Self::rect(part)).layer_count(1)];
        // SAFETY: drawing was started, and the part is in the picture.
        unsafe { self.device.raw.cmd_clear_attachments(self.raw, &what, &rect) };
    }

    fn rect(part: [u32; 4]) -> vk::Rect2D {
        vk::Rect2D {
            offset: vk::Offset2D { x: part[0] as i32, y: part[1] as i32 },
            extent: vk::Extent2D { width: part[2] - part[0], height: part[3] - part[1] },
        }
    }

    /// Draws triangles to the picture being drawn to, within a part of it. What the shader
    /// reads was said as `set`, and `numbers` are where in their buffers the pixel's numbers and
    /// then the vertex's start. The vertices are from a byte on in a buffer, and the numbers of
    /// the vertices, three a triangle, are so many of four bytes each from one of them on in
    /// a buffer. What is as the shape before had it is not set again.
    #[allow(clippy::too_many_arguments, reason = "one call a shape, with all that differs between shapes")]
    pub(crate) fn draw(
        &mut self,
        pipeline: &Pipeline,
        shader: &Shader,
        set: vk::DescriptorSet,
        numbers: &[u32],
        vertices: (&Buffer, usize),
        indices: (&Buffer, u32, u32),
        part: [u32; 4],
        constant: [f32; 4],
    ) {
        let is = Set { pipeline: pipeline.raw, part: Some(part), constant: Some(constant.map(f32::to_bits)), indices: indices.0.raw };
        // SAFETY: drawing was started with a picture of the form the pipeline was made for, and
        // the buffers have the vertices the indices name.
        unsafe {
            let raw = &self.device.raw;
            if is.pipeline != self.set.pipeline {
                raw.cmd_bind_pipeline(self.raw, vk::PipelineBindPoint::GRAPHICS, pipeline.raw);
            }
            if is.part != self.set.part {
                raw.cmd_set_scissor(self.raw, 0, &[Self::rect(part)]);
            }
            if is.constant != self.set.constant {
                raw.cmd_set_blend_constants(self.raw, &constant);
            }
            if is.indices != self.set.indices {
                raw.cmd_bind_index_buffer(self.raw, indices.0.raw, 0, vk::IndexType::UINT32);
            }
            raw.cmd_bind_descriptor_sets(self.raw, vk::PipelineBindPoint::GRAPHICS, shader.layout, 0, &[set], numbers);
            raw.cmd_bind_vertex_buffers(self.raw, 0, &[vertices.0.raw], &[vertices.1 as u64]);
            raw.cmd_draw_indexed(self.raw, indices.2, 1, indices.1, 0, 0);
        }
        self.set = is;
    }

    /// Writes one of a window's pictures: black, with the first `from` columns and rows of a
    /// picture over the part `to` of it, which is its left, top, right and bottom, each pixel
    /// the nearest of the picture's; or all black with no picture. The window's picture is then
    /// one to be put on the screen.
    #[cfg(windows)]
    pub(crate) fn show(&mut self, picture: Option<(&Image, [u32; 2], [i32; 4])>, window: vk::Image) {
        use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};
        let turn = |from: Layout, to: Layout, before: Access, after: Access| {
            [vk::ImageMemoryBarrier::default()
                .old_layout(from)
                .new_layout(to)
                .src_access_mask(before)
                .dst_access_mask(after)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(window)
                .subresource_range(whole())]
        };
        let corner = |x: i32, y: i32, z: i32| vk::Offset3D { x, y, z };
        // SAFETY: the command buffer is being written outside of any drawing; the window's
        // picture is one taken to be written, and the parts named are in the pictures.
        unsafe {
            let raw = &self.device.raw;
            let first = turn(Layout::UNDEFINED, Layout::TRANSFER_DST_OPTIMAL, Access::empty(), Access::TRANSFER_WRITE);
            raw.cmd_pipeline_barrier(self.raw, Stage::TRANSFER, Stage::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &first);
            let black = vk::ClearColorValue { float32: [0.0, 0.0, 0.0, 1.0] };
            raw.cmd_clear_color_image(self.raw, window, Layout::TRANSFER_DST_OPTIMAL, &black, &[whole()]);
            if let Some((image, from, to)) = picture {
                let region = [vk::ImageBlit::default()
                    .src_subresource(layer())
                    .src_offsets([corner(0, 0, 0), corner(from[0] as i32, from[1] as i32, 1)])
                    .dst_subresource(layer())
                    .dst_offsets([corner(to[0], to[1], 0), corner(to[2], to[3], 1)])];
                raw.cmd_blit_image(self.raw, image.raw, GENERAL, window, Layout::TRANSFER_DST_OPTIMAL, &region, vk::Filter::NEAREST);
            }
            let last = turn(Layout::TRANSFER_DST_OPTIMAL, Layout::PRESENT_SRC_KHR, Access::TRANSFER_WRITE, Access::empty());
            raw.cmd_pipeline_barrier(self.raw, Stage::TRANSFER, Stage::BOTTOM_OF_PIPE, vk::DependencyFlags::empty(), &[], &[], &last);
        }
    }

    /// Gives the commands to the graphics processor; the host may read what they copied once
    /// [`Self::wait`] returns.
    pub(crate) fn give(&mut self) -> Result<(), String> {
        self.give_between(&[], &[])
    }

    /// As [`Self::give`], with what the commands wait for before they copy and what they say
    /// when they are done: those of a window's picture they write.
    pub(crate) fn give_between(&mut self, after: &[vk::Semaphore], before: &[vk::Semaphore]) -> Result<(), String> {
        let seen =
            [vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ)];
        let buffers = [self.raw];
        // SAFETY: the command buffer is being written until here, outside of any drawing, and
        // the fence is not in use.
        unsafe {
            let raw = &self.device.raw;
            raw.cmd_pipeline_barrier(
                self.raw,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &seen,
                &[],
                &[],
            );
            raw.end_command_buffer(self.raw).map_err(failed("the commands do not end"))?;
            let stages = vec![vk::PipelineStageFlags::TRANSFER; after.len()];
            let submit = [vk::SubmitInfo::default()
                .command_buffers(&buffers)
                .wait_semaphores(after)
                .wait_dst_stage_mask(&stages)
                .signal_semaphores(before)];
            raw.queue_submit(self.device.queue, &submit, self.fence).map_err(failed("the commands are not taken"))?;
        }
        self.given = true;
        Ok(())
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        // SAFETY: the graphics processor is waited for, so nothing of these is in use.
        unsafe {
            let raw = &self.device.raw;
            if self.given {
                let _ = raw.wait_for_fences(&[self.fence], true, u64::MAX);
            }
            raw.destroy_fence(self.fence, None);
            raw.destroy_command_pool(self.pool, None);
        }
    }
}
