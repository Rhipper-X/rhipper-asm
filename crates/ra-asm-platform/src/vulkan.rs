//! The little of Vulkan the consoles' renderers need: a device, buffers, compute shaders over
//! storage buffers, and command buffers that are given one after the other; and, in [`raster`],
//! what it takes to have it draw triangles. Nothing is linked to: a host without a Vulkan loader
//! is told so when a renderer is asked for.

#[cfg(windows)]
pub(crate) mod present;
pub(crate) mod raster;

use std::ffi::CStr;
use std::sync::Arc;

use ash::vk;

#[cfg_attr(not(windows), allow(dead_code, reason = "a window is shown to on Windows alone so far"))]
pub(crate) struct Device {
    /// Kept for as long as what it loaded is used.
    entry: ash::Entry,
    instance: ash::Instance,
    physical: vk::PhysicalDevice,
    pub(crate) raw: ash::Device,
    pub(crate) queue: vk::Queue,
    family: u32,
    /// Whether the queue draws as well as computes.
    draws: bool,
    /// Whether it was opened with what showing in a window takes.
    shows: bool,
    memory: vk::PhysicalDeviceMemoryProperties,
    pub(crate) name: String,
}

/// What an instance and a device are opened with to show in a window of the host's.
#[cfg(windows)]
const TO_SHOW: ([&CStr; 2], &CStr) = ([ash::khr::surface::NAME, ash::khr::win32_surface::NAME], ash::khr::swapchain::NAME);

/// What a call that failed was for.
fn failed(what: &str) -> impl Fn(vk::Result) -> String + '_ {
    move |why| format!("{what}: {why}")
}

impl Device {
    /// Opens the graphics processor that suits best: a card of its own before one in the processor.
    pub(crate) fn open() -> Result<Arc<Self>, String> {
        Self::open_for(false)
    }

    /// As [`Self::open`], with what showing in a window takes where the host has it: a
    /// [`present::Screen`] says when it has not.
    pub(crate) fn open_to_show() -> Result<Arc<Self>, String> {
        Self::open_for(true)
    }

    fn open_for(shown: bool) -> Result<Arc<Self>, String> {
        // SAFETY: the loader is the system's own library.
        let entry = unsafe { ash::Entry::load() }.map_err(|why| format!("no Vulkan here: {why}"))?;
        let app = vk::ApplicationInfo::default().application_name(c"rhipper-asm").api_version(vk::API_VERSION_1_1);
        #[cfg(windows)]
        let (of_instance, of_device) = TO_SHOW;
        #[cfg(not(windows))]
        let (of_instance, of_device): ([&CStr; 0], &CStr) = ([], c"");
        let has = |all: &[vk::ExtensionProperties], name: &CStr| all.iter().any(|one| one.extension_name_as_c_str() == Ok(name));
        // SAFETY: the loader is there.
        let offered = unsafe { entry.enumerate_instance_extension_properties(None) }.unwrap_or_default();
        let mut shows = shown && !of_instance.is_empty() && of_instance.iter().all(|name| has(&offered, name));
        let names: Vec<_> = of_instance.iter().filter(|_| shows).map(|name| name.as_ptr()).collect();
        // SAFETY: the description is whole, and names no layer and only extensions the loader has.
        let instance = unsafe {
            entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app).enabled_extension_names(&names), None)
        }
        .map_err(failed("Vulkan does not start"))?;
        match Self::pick(&instance) {
            Ok((physical, family, draws, name)) => {
                let priorities = [1.0];
                let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&priorities)];
                // SAFETY: the physical device is the instance's own.
                let offered = unsafe { instance.enumerate_device_extension_properties(physical) }.unwrap_or_default();
                shows = shows && draws && has(&offered, of_device);
                let names: Vec<_> = shows.then(|| of_device.as_ptr()).into_iter().collect();
                let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_extension_names(&names);
                // SAFETY: the family is the physical device's own.
                match unsafe { instance.create_device(physical, &info, None) } {
                    Ok(raw) => {
                        // SAFETY: as above; the device has the one queue asked for.
                        let (queue, memory) =
                            unsafe { (raw.get_device_queue(family, 0), instance.get_physical_device_memory_properties(physical)) };
                        Ok(Arc::new(Self { entry, instance, physical, raw, queue, family, draws, shows, memory, name }))
                    }
                    Err(why) => {
                        // SAFETY: nothing was made of it.
                        unsafe { instance.destroy_instance(None) };
                        Err(format!("{name} does not open: {why}"))
                    }
                }
            }
            Err(why) => {
                // SAFETY: as above.
                unsafe { instance.destroy_instance(None) };
                Err(why)
            }
        }
    }

    fn pick(instance: &ash::Instance) -> Result<(vk::PhysicalDevice, u32, bool, String), String> {
        // SAFETY: the instance is there, and each device is one it named.
        unsafe {
            let all = instance.enumerate_physical_devices().map_err(failed("no graphics processors"))?;
            all.into_iter()
                .filter_map(|physical| {
                    let about = instance.get_physical_device_properties(physical);
                    if about.api_version < vk::API_VERSION_1_1 {
                        return None;
                    }
                    let families = instance.get_physical_device_queue_family_properties(physical);
                    // A queue that draws as well is taken before one that only computes.
                    let both = vk::QueueFlags::COMPUTE | vk::QueueFlags::GRAPHICS;
                    let drawing = families.iter().position(|family| family.queue_flags.contains(both));
                    let family =
                        drawing.or_else(|| families.iter().position(|family| family.queue_flags.contains(vk::QueueFlags::COMPUTE)))?;
                    let rank = match about.device_type {
                        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
                        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
                        _ => 2,
                    };
                    let name = about.device_name_as_c_str().unwrap_or(c"?").to_string_lossy().into_owned();
                    Some((rank, (physical, family as u32, drawing.is_some(), name)))
                })
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, picked)| picked)
                .ok_or_else(|| "no graphics processor has Vulkan 1.1".into())
        }
    }

    fn memory_type(&self, bits: u32, wanted: vk::MemoryPropertyFlags) -> Option<u32> {
        let types = &self.memory.memory_types[..self.memory.memory_type_count as usize];
        types.iter().enumerate().position(|(n, kind)| bits >> n & 1 != 0 && kind.property_flags.contains(wanted)).map(|n| n as u32)
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: whatever was made of the device held it, so all of that is gone.
        unsafe {
            self.raw.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

/// Who a buffer is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Use {
    /// The shaders alone.
    Shaders,
    /// What the host writes and a copy reads.
    Upload,
    /// What a copy writes and the host reads.
    Download,
}

pub(crate) struct Buffer {
    device: Arc<Device>,
    pub(crate) raw: vk::Buffer,
    memory: vk::DeviceMemory,
    pub(crate) size: usize,
    /// Where the host has it, or null.
    mapped: *mut u8,
}

// SAFETY: the pointer is to memory of the buffer's own, which any thread may reach.
unsafe impl Send for Buffer {}
// SAFETY: nothing is written through a shared buffer.
unsafe impl Sync for Buffer {}

impl Buffer {
    pub(crate) fn new(device: &Arc<Device>, size: usize, for_whom: Use) -> Result<Self, String> {
        use vk::BufferUsageFlags as Usage;
        use vk::MemoryPropertyFlags as Kind;
        let usage = Usage::STORAGE_BUFFER
            | Usage::TRANSFER_SRC
            | Usage::TRANSFER_DST
            | Usage::UNIFORM_BUFFER
            | Usage::VERTEX_BUFFER
            | Usage::INDEX_BUFFER;
        let shared = Kind::HOST_VISIBLE | Kind::HOST_COHERENT;
        let kinds = match for_whom {
            Use::Shaders => [Kind::DEVICE_LOCAL, Kind::empty()],
            Use::Upload => [shared, shared],
            Use::Download => [shared | Kind::HOST_CACHED, shared],
        };
        let raw = &device.raw;
        // SAFETY: each thing is made by the device, bound once, and taken back when a later one fails.
        unsafe {
            let buffer =
                raw.create_buffer(&vk::BufferCreateInfo::default().size(size as u64).usage(usage), None).map_err(failed("no buffer"))?;
            let needs = raw.get_buffer_memory_requirements(buffer);
            let give_back = |why: String| {
                raw.destroy_buffer(buffer, None);
                why
            };
            let kind = kinds.into_iter().find_map(|kind| device.memory_type(needs.memory_type_bits, kind));
            let kind = kind.ok_or_else(|| give_back("no memory of the kind a buffer needs".into()))?;
            let memory = raw
                .allocate_memory(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind), None)
                .map_err(|why| give_back(format!("no memory for a buffer: {why}")))?;
            let mut made = Self { device: device.clone(), raw: buffer, memory, size, mapped: std::ptr::null_mut() };
            raw.bind_buffer_memory(buffer, memory, 0).map_err(failed("a buffer does not take its memory"))?;
            if for_whom != Use::Shaders {
                made.mapped = raw
                    .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
                    .map_err(failed("a buffer is not to be seen"))?
                    .cast();
            }
            Ok(made)
        }
    }

    /// Writes `bytes` at the byte `at`. The graphics processor is to be done with that part.
    pub(crate) fn write(&mut self, at: usize, bytes: &[u8]) {
        assert!(!self.mapped.is_null() && at + bytes.len() <= self.size, "{} bytes at {at} of {}", bytes.len(), self.size);
        // SAFETY: the part is in the buffer, which the host sees.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), self.mapped.add(at), bytes.len()) };
    }

    /// The `count` bytes at the byte `at`. The graphics processor is to be done with them.
    pub(crate) fn bytes(&self, at: usize, count: usize) -> &[u8] {
        assert!(!self.mapped.is_null() && at + count <= self.size, "{count} bytes at {at} of {}", self.size);
        // SAFETY: the part is in the buffer, which the host sees.
        unsafe { std::slice::from_raw_parts(self.mapped.add(at), count) }
    }

    /// The `count` words at the byte `at`. The graphics processor is to be done with them.
    pub(crate) fn words(&self, at: usize, count: usize) -> &[u32] {
        assert!(!self.mapped.is_null() && at.is_multiple_of(4) && at + 4 * count <= self.size, "{count} words at {at} of {}", self.size);
        // SAFETY: the part is in the buffer, which the host sees and maps at a page's start.
        unsafe { std::slice::from_raw_parts(self.mapped.add(at).cast(), count) }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: a renderer waits for the graphics processor before it lets go of its buffers.
        unsafe {
            self.device.raw.destroy_buffer(self.raw, None);
            self.device.raw.free_memory(self.memory, None);
        }
    }
}

/// A compute shader over so many storage buffers, bound from 0 on.
pub(crate) struct Kernel {
    device: Arc<Device>,
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
    set: vk::DescriptorSetLayout,
    buffers: u32,
}

impl Kernel {
    pub(crate) fn new(device: &Arc<Device>, code: &[u8], buffers: u32) -> Result<Self, String> {
        let words: Vec<u32> = code.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
        let bindings: Vec<_> = (0..buffers)
            .map(|n| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(n)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::COMPUTE)
            })
            .collect();
        let raw = &device.raw;
        // SAFETY: each description is whole, and `made` gives back what there is when one fails.
        unsafe {
            let set = raw
                .create_descriptor_set_layout(&vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings), None)
                .map_err(failed("no layout of buffers"))?;
            let mut made =
                Self { device: device.clone(), pipeline: vk::Pipeline::null(), layout: vk::PipelineLayout::null(), set, buffers };
            let sets = [set];
            made.layout = raw
                .create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default().set_layouts(&sets), None)
                .map_err(failed("no layout of a shader"))?;
            let module =
                raw.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None).map_err(failed("no shader"))?;
            let stage = vk::PipelineShaderStageCreateInfo::default().stage(vk::ShaderStageFlags::COMPUTE).module(module).name(MAIN);
            let info =
                vk::ComputePipelineCreateInfo::default().stage(stage).layout(made.layout).flags(vk::PipelineCreateFlags::DISPATCH_BASE);
            let pipelines = raw.create_compute_pipelines(vk::PipelineCache::null(), &[info], None);
            raw.destroy_shader_module(module, None);
            made.pipeline = pipelines.map_err(|(_, why)| format!("a shader is not taken: {why}"))?[0];
            Ok(made)
        }
    }
}

const MAIN: &CStr = c"main";

impl Drop for Kernel {
    fn drop(&mut self) {
        // SAFETY: as for a buffer; a null handle is passed over.
        unsafe {
            self.device.raw.destroy_pipeline(self.pipeline, None);
            self.device.raw.destroy_pipeline_layout(self.layout, None);
            self.device.raw.destroy_descriptor_set_layout(self.set, None);
        }
    }
}

/// A part of a buffer: its first byte and how many.
pub(crate) type Part<'a> = (&'a Buffer, usize, usize);

/// A command buffer, and whether the graphics processor is done with it.
pub(crate) struct Commands {
    device: Arc<Device>,
    pool: vk::CommandPool,
    raw: vk::CommandBuffer,
    fence: vk::Fence,
    sets: vk::DescriptorPool,
    given: bool,
}

impl Commands {
    pub(crate) fn new(device: &Arc<Device>) -> Result<Self, String> {
        let raw = &device.raw;
        // SAFETY: each description is whole, and `made` gives back what there is when one fails.
        unsafe {
            let pool = raw
                .create_command_pool(&vk::CommandPoolCreateInfo::default().queue_family_index(device.family), None)
                .map_err(failed("no commands"))?;
            let mut made = Self {
                device: device.clone(),
                pool,
                raw: vk::CommandBuffer::null(),
                fence: vk::Fence::null(),
                sets: vk::DescriptorPool::null(),
                given: false,
            };
            made.raw = raw
                .allocate_command_buffers(&vk::CommandBufferAllocateInfo::default().command_pool(pool).command_buffer_count(1))
                .map_err(failed("no command buffer"))?[0];
            made.fence = raw.create_fence(&vk::FenceCreateInfo::default(), None).map_err(failed("no fence"))?;
            let sizes = [vk::DescriptorPoolSize::default().ty(vk::DescriptorType::STORAGE_BUFFER).descriptor_count(64)];
            made.sets = raw
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(8).pool_sizes(&sizes), None)
                .map_err(failed("no sets of buffers"))?;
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

    /// Whether the graphics processor is done with what was given last.
    pub(crate) fn is_done(&self) -> bool {
        // SAFETY: the fence is that of the submission.
        !self.given || unsafe { self.device.raw.get_fence_status(self.fence) } != Ok(false)
    }

    /// Starts over, once the graphics processor is done with the last ones.
    pub(crate) fn begin(&mut self) -> Result<(), String> {
        self.wait()?;
        // SAFETY: nothing of the pools is in use any more.
        unsafe {
            let raw = &self.device.raw;
            raw.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty()).map_err(failed("commands stay"))?;
            raw.reset_descriptor_pool(self.sets, vk::DescriptorPoolResetFlags::empty()).map_err(failed("sets stay"))?;
            let once = vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            raw.begin_command_buffer(self.raw, &once).map_err(failed("no commands are taken"))
        }
    }

    /// The set that binds `parts` to a kernel's buffers.
    pub(crate) fn bind(&mut self, kernel: &Kernel, parts: &[Part]) -> Result<vk::DescriptorSet, String> {
        assert_eq!(parts.len(), kernel.buffers as usize, "a kernel has all of its buffers");
        let layouts = [kernel.set];
        let infos: Vec<_> = parts
            .iter()
            .map(|(buffer, at, size)| [vk::DescriptorBufferInfo::default().buffer(buffer.raw).offset(*at as u64).range(*size as u64)])
            .collect();
        // SAFETY: the pool has room for a submission's sets, and the parts are in their buffers.
        unsafe {
            let raw = &self.device.raw;
            let set = raw
                .allocate_descriptor_sets(&vk::DescriptorSetAllocateInfo::default().descriptor_pool(self.sets).set_layouts(&layouts))
                .map_err(failed("no set of buffers"))?[0];
            let writes: Vec<_> = infos
                .iter()
                .enumerate()
                .map(|(n, info)| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(n as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(info)
                })
                .collect();
            raw.update_descriptor_sets(&writes, &[]);
            Ok(set)
        }
    }

    /// Has `kernel` run `count` groups, numbered from `first`.
    pub(crate) fn run(&mut self, kernel: &Kernel, set: vk::DescriptorSet, first: u32, count: u32) {
        self.run_times(kernel, set, first, count, 1);
    }

    /// As [`Self::run`], each group `times` over, which its second number tells apart.
    pub(crate) fn run_times(&mut self, kernel: &Kernel, set: vk::DescriptorSet, first: u32, count: u32, times: u32) {
        // SAFETY: the command buffer is being written, and the kernel takes a first group.
        unsafe {
            let raw = &self.device.raw;
            raw.cmd_bind_pipeline(self.raw, vk::PipelineBindPoint::COMPUTE, kernel.pipeline);
            raw.cmd_bind_descriptor_sets(self.raw, vk::PipelineBindPoint::COMPUTE, kernel.layout, 0, &[set], &[]);
            raw.cmd_dispatch_base(self.raw, first, 0, 0, count, times, 1);
        }
    }

    /// Copies parts from one buffer to another: where from, where to, how many bytes.
    pub(crate) fn copy(&mut self, from: &Buffer, to: &Buffer, parts: &[(usize, usize, usize)]) {
        if parts.is_empty() {
            return;
        }
        let regions: Vec<_> = parts
            .iter()
            .map(|&(from, to, size)| vk::BufferCopy::default().src_offset(from as u64).dst_offset(to as u64).size(size as u64))
            .collect();
        // SAFETY: the command buffer is being written, and the parts are in the buffers.
        unsafe { self.device.raw.cmd_copy_buffer(self.raw, from.raw, to.raw, &regions) };
    }

    /// What follows sees all that was written before.
    pub(crate) fn barrier(&mut self) {
        use vk::{AccessFlags as Access, PipelineStageFlags as Stage};
        let stages = Stage::COMPUTE_SHADER | Stage::TRANSFER;
        let barrier = [vk::MemoryBarrier::default()
            .src_access_mask(Access::SHADER_WRITE | Access::TRANSFER_WRITE)
            .dst_access_mask(Access::SHADER_READ | Access::SHADER_WRITE | Access::TRANSFER_READ | Access::TRANSFER_WRITE)];
        // SAFETY: the command buffer is being written.
        unsafe { self.device.raw.cmd_pipeline_barrier(self.raw, stages, stages, vk::DependencyFlags::empty(), &barrier, &[], &[]) };
    }

    /// Gives the commands to the graphics processor; the host may read what they wrote once
    /// [`Self::wait`] returns.
    pub(crate) fn give(&mut self) -> Result<(), String> {
        let seen =
            [vk::MemoryBarrier::default().src_access_mask(vk::AccessFlags::TRANSFER_WRITE).dst_access_mask(vk::AccessFlags::HOST_READ)];
        let buffers = [self.raw];
        // SAFETY: the command buffer is being written until here, and the fence is not in use.
        unsafe {
            let raw = &self.device.raw;
            let (from, to) = (vk::PipelineStageFlags::TRANSFER, vk::PipelineStageFlags::HOST);
            raw.cmd_pipeline_barrier(self.raw, from, to, vk::DependencyFlags::empty(), &seen, &[], &[]);
            raw.end_command_buffer(self.raw).map_err(failed("the commands are not whole"))?;
            raw.queue_submit(self.device.queue, &[vk::SubmitInfo::default().command_buffers(&buffers)], self.fence)
                .map_err(failed("the commands are not taken"))?;
        }
        self.given = true;
        Ok(())
    }
}

impl Drop for Commands {
    fn drop(&mut self) {
        // Nothing is to be done about a device that is gone.
        let _ = self.wait();
        // SAFETY: the graphics processor is done with them.
        unsafe {
            self.device.raw.destroy_descriptor_pool(self.sets, None);
            self.device.raw.destroy_fence(self.fence, None);
            self.device.raw.destroy_command_pool(self.pool, None);
        }
    }
}
