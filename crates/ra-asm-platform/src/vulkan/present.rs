//! A window shown to by the graphics processor: the window's own pictures, one of which is taken,
//! written by a painter's commands and put on the screen. A picture the graphics processor keeps
//! goes from there to the window, and the host never has its pixels.

use std::sync::Arc;

use ash::{khr, vk};

use super::{Device, failed};

/// How many pictures may be on their way to the window at once: a painter's commands are waited
/// for before the next but one are written, so no more than two are.
const TURNS: usize = 4;

/// A window's pictures.
pub(crate) struct Screen {
    device: Arc<Device>,
    surfaces: khr::surface::Instance,
    chains: khr::swapchain::Device,
    surface: vk::SurfaceKHR,
    chain: vk::SwapchainKHR,
    form: vk::SurfaceFormatKHR,
    mode: vk::PresentModeKHR,
    images: Vec<vk::Image>,
    size: [u32; 2],
    /// For each turn, what says one of the window's pictures may be written, and what says it
    /// was.
    free: [vk::Semaphore; TURNS],
    written: [vk::Semaphore; TURNS],
    turn: usize,
}

/// One of a window's pictures, taken to be written once: which it is, the picture, its size, and
/// what the commands that write it wait for and say when they are done.
pub(crate) struct Taken {
    index: u32,
    pub(crate) image: vk::Image,
    pub(crate) size: [u32; 2],
    pub(crate) free: vk::Semaphore,
    pub(crate) written: vk::Semaphore,
}

impl Screen {
    /// The pictures of a window of this process, by its handle. The device is to have been
    /// opened to show ([`Device::open_to_show`]).
    pub(crate) fn new(device: &Arc<Device>, window: isize) -> Result<Self, String> {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleW(name: *const u16) -> isize;
        }
        if !device.shows {
            return Err(format!("{} shows nothing in a window", device.name));
        }
        let surfaces = khr::surface::Instance::new(&device.entry, &device.instance);
        let windows = khr::win32_surface::Instance::new(&device.entry, &device.instance);
        let chains = khr::swapchain::Device::new(&device.instance, &device.raw);
        // SAFETY: the window is this process's and is open; each thing made is given back by
        // `Drop`, and by hand where a later one fails before there is a value to drop.
        unsafe {
            let info = vk::Win32SurfaceCreateInfoKHR::default().hinstance(GetModuleHandleW(std::ptr::null())).hwnd(window);
            let surface = windows.create_win32_surface(&info, None).map_err(failed("a window is not to be shown to"))?;
            let give_back = |why: String| {
                surfaces.destroy_surface(surface, None);
                why
            };
            let shown = surfaces.get_physical_device_surface_support(device.physical, device.family, surface).unwrap_or(false);
            if !shown {
                return Err(give_back(format!("{} does not show to this window", device.name)));
            }
            let forms = surfaces.get_physical_device_surface_formats(device.physical, surface).unwrap_or_default();
            // The bytes of a console's picture are what the screen is to have, so the form is
            // one that changes none of them on the way.
            let form = forms
                .iter()
                .find(|form| form.format == vk::Format::B8G8R8A8_UNORM)
                .or_else(|| forms.iter().find(|form| form.format == vk::Format::R8G8B8A8_UNORM))
                .copied();
            let Some(form) = form else { return Err(give_back("a window of no form a console's picture is shown in".into())) };
            let modes = surfaces.get_physical_device_surface_present_modes(device.physical, surface).unwrap_or_default();
            // A run keeps its own time, by the sound it plays: a picture is shown when it is
            // there, and the run does not wait for the screen's as well.
            let mode = [vk::PresentModeKHR::IMMEDIATE, vk::PresentModeKHR::MAILBOX]
                .into_iter()
                .find(|mode| modes.contains(mode))
                .unwrap_or(vk::PresentModeKHR::FIFO);
            let mut made = Self {
                device: device.clone(),
                surfaces,
                chains,
                surface,
                chain: vk::SwapchainKHR::null(),
                form,
                mode,
                images: Vec::new(),
                size: [0, 0],
                free: [vk::Semaphore::null(); TURNS],
                written: [vk::Semaphore::null(); TURNS],
                turn: 0,
            };
            for n in 0..TURNS {
                made.free[n] = device.raw.create_semaphore(&vk::SemaphoreCreateInfo::default(), None).map_err(failed("no semaphore"))?;
                made.written[n] = device.raw.create_semaphore(&vk::SemaphoreCreateInfo::default(), None).map_err(failed("no semaphore"))?;
            }
            Ok(made)
        }
    }

    /// Makes the window's pictures anew, of the size the window has now. Gives whether there
    /// are any: a window with no area has none.
    fn fit(&mut self) -> Result<bool, String> {
        // SAFETY: the surface is this value's own; the graphics processor is waited for before
        // the pictures it may still write are let go of.
        unsafe {
            let about = self
                .surfaces
                .get_physical_device_surface_capabilities(self.device.physical, self.surface)
                .map_err(failed("a window does not say what it takes"))?;
            let size = [about.current_extent.width, about.current_extent.height];
            if size[0] == 0 || size[1] == 0 || size[0] == u32::MAX {
                return Ok(false);
            }
            if size == self.size && self.chain != vk::SwapchainKHR::null() {
                return Ok(true);
            }
            if !about.supported_usage_flags.contains(vk::ImageUsageFlags::TRANSFER_DST) {
                return Err("a window whose pictures are not to be copied to".into());
            }
            let most = if about.max_image_count == 0 { u32::MAX } else { about.max_image_count };
            let info = vk::SwapchainCreateInfoKHR::default()
                .surface(self.surface)
                .min_image_count((about.min_image_count + 1).min(most))
                .image_format(self.form.format)
                .image_color_space(self.form.color_space)
                .image_extent(about.current_extent)
                .image_array_layers(1)
                .image_usage(vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::COLOR_ATTACHMENT)
                .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
                .pre_transform(about.current_transform)
                .composite_alpha(vk::CompositeAlphaFlagsKHR::OPAQUE)
                .present_mode(self.mode)
                .clipped(true)
                .old_swapchain(self.chain);
            let _ = self.device.raw.device_wait_idle();
            let chain = self.chains.create_swapchain(&info, None).map_err(failed("a window has no pictures"))?;
            self.chains.destroy_swapchain(self.chain, None);
            self.chain = chain;
            self.size = [0, 0];
            self.images = self.chains.get_swapchain_images(chain).map_err(failed("a window's pictures are not given"))?;
            self.size = size;
            Ok(true)
        }
    }

    /// Takes the window's next picture to write, if the window has any now.
    pub(crate) fn take(&mut self) -> Result<Option<Taken>, String> {
        // A window that changed its size since says so when a picture is asked for: its
        // pictures are made anew once, and a second such answer leaves this frame unshown.
        for _ in 0..2 {
            if !self.fit()? {
                return Ok(None);
            }
            let free = self.free[self.turn];
            // SAFETY: the pictures are the window's, and the semaphore is of a turn whose
            // commands the graphics processor is done with.
            match unsafe { self.chains.acquire_next_image(self.chain, u64::MAX, free, vk::Fence::null()) } {
                Ok((index, _)) => {
                    let written = self.written[self.turn];
                    self.turn = (self.turn + 1) % TURNS;
                    return Ok(Some(Taken { index, image: self.images[index as usize], size: self.size, free, written }));
                }
                Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => self.size = [0, 0],
                Err(why) => return Err(format!("a window gives no picture: {why}")),
            }
        }
        Ok(None)
    }

    /// Puts a picture that was taken on the screen, once the commands given to write it are done.
    pub(crate) fn put(&mut self, taken: &Taken) -> Result<(), String> {
        let (waits, chains, indices) = ([taken.written], [self.chain], [taken.index]);
        let info = vk::PresentInfoKHR::default().wait_semaphores(&waits).swapchains(&chains).image_indices(&indices);
        // SAFETY: the picture is one taken of these, and the commands that say it is written
        // were given.
        match unsafe { self.chains.queue_present(self.device.queue, &info) } {
            Ok(false) => Ok(()),
            // The window is of another size by now: the next picture is of pictures made anew.
            Ok(true) | Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.size = [0, 0];
                Ok(())
            }
            Err(why) => Err(format!("a window takes no picture: {why}")),
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        // SAFETY: the graphics processor is waited for, so nothing of these is in use; a null
        // handle is passed over.
        unsafe {
            let _ = self.device.raw.device_wait_idle();
            for semaphore in self.free.into_iter().chain(self.written) {
                self.device.raw.destroy_semaphore(semaphore, None);
            }
            self.chains.destroy_swapchain(self.chain, None);
            self.surfaces.destroy_surface(self.surface, None);
        }
    }
}
