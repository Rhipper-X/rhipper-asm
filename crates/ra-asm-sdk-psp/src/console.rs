//! The PSP as a [`Console`]: each call of the trait carried out by calls of the system, through
//! a [`System`].
//!
//! How each capability is had:
//!
//! - Memory: the heap is one block of the user partition, the largest there is less
//!   [`HEAP_RESERVE`], taken at the first call.
//! - Time: the system's microsecond clock and its count of vertical blanks.
//! - Threads: the system's, all at one priority. The system does not switch between threads of
//!   one priority on a timer, so [`caps::PREEMPTIVE`] is clear. A mutex is a semaphore of one,
//!   an event an event flag.
//! - Files: the system's, by the same `device:/path` names. The devices listed are the memory
//!   stick and the disc.
//! - The frame: 480 by 272. The display's own pixel orders are none of the SDK's, so the program
//!   draws into a buffer in main memory and [`Console::frame_present`] converts it into the
//!   video memory, into the one of two buffers that is not on screen.
//! - Sound: one of the system's channels, 44100 samples a second, handed over in blocks of
//!   [`SOUND_BLOCK`] moments. Samples wait in a block until it is full.
//! - Input: the one controller, with its stick.
//! - The log: the program's standard output, and its standard error for errors and warnings.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use ra_asm_sdk::{
    Console, Device, DeviceKind, Dir, DirEntry, Error, Event, FOREVER, File, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, Mutex,
    PadInfo, PadState, PixelFormat, Region, Result, SoundFormat, Thread, ThreadEntry, Whence, axis, button, caps, device, event, open,
};

use crate::call::{System, wide};
use crate::error::{self, checked};
use crate::libs::{audio, ctrl, display, ge, io, loadexec, sysmem, threadman, utils};
use crate::map;

/// The memory the heap leaves free: for the frame's buffer, the threads' stacks and what the
/// system itself takes for a program.
pub const HEAP_RESERVE: usize = 2 << 20;
/// The moments of sound the system is handed at a time.
pub const SOUND_BLOCK: usize = 1024;
/// The stack a thread gets when it asks for the usual.
pub const STACK_USUAL: usize = 64 << 10;
/// The longest path, with the zero byte the system wants after it.
pub const PATH_MAX: usize = 256;

/// The bit of an [`Event`]'s handle that says it stays set; the system's ids never have it.
const MANUAL: u32 = 1 << 31;
/// The bytes of the two frame buffers in the video memory, each at the display's widest pixel.
const SCREEN_BYTES: usize = (display::BUFFER_WIDTH * display::HEIGHT * 4) as usize;
const WIDTH: usize = display::WIDTH as usize;
const HEIGHT: usize = display::HEIGHT as usize;

/// A 16-bit pixel of one of the SDK's formats as the display's own of that width, and which of
/// the display's formats that is; `None` for a format that is not 16 bits wide.
pub const fn native16(format: PixelFormat, pixel: u16) -> Option<(u16, u32)> {
    match format.0 {
        // Red on top becomes red at the bottom.
        0 => Some((pixel >> 11 | pixel & 0x07e0 | pixel << 11, display::FORMAT_565)),
        // Red, green, blue, alpha from the top.
        1 => Some(((pixel & 1) << 15 | (pixel >> 1 & 0x1f) << 10 | (pixel >> 6 & 0x1f) << 5 | pixel >> 11, display::FORMAT_5551)),
        // Alpha, red, green, blue from the top.
        2 => Some((pixel & 0x83e0 | pixel >> 10 & 0x1f | (pixel & 0x1f) << 10, display::FORMAT_5551)),
        _ => None,
    }
}

/// A 32-bit pixel of one of the SDK's formats as the display's own; `None` for a format that
/// is not 32 bits wide.
pub const fn native32(format: PixelFormat, pixel: u32) -> Option<u32> {
    match format.0 {
        // Red, green, blue, alpha from the top: the display has them the other way round.
        3 => Some(pixel.swap_bytes()),
        // Alpha, red, green, blue from the top: red and blue change places.
        4 => Some(pixel & 0xff00_ff00 | pixel >> 16 & 0xff | (pixel & 0xff) << 16),
        _ => None,
    }
}

/// A palette's color, `0x00RRGGBB`, as an opaque pixel of the display's.
pub const fn native_color(color: u32) -> u32 {
    0xff00_0000 | color & 0xff00 | color >> 16 & 0xff | (color & 0xff) << 16
}

/// The bytes of a pixel in the video memory for a frame of this format.
const fn native_bytes(format: PixelFormat) -> usize {
    if native16(format, 0).is_some() { 2 } else { 4 }
}

/// A path with the zero byte the system wants after it.
fn c_path(path: &str) -> Result<[u8; PATH_MAX]> {
    if path.len() >= PATH_MAX {
        return Err(Error::TooLong);
    }
    if path.bytes().any(|byte| byte == 0) {
        return Err(Error::InvalidArgument);
    }
    let mut out = [0; PATH_MAX];
    out[..path.len()].copy_from_slice(path.as_bytes());
    Ok(out)
}

/// The SDK's buttons for the controller's.
const BUTTONS: [(u32, u32); 12] = [
    (ctrl::UP, button::UP),
    (ctrl::DOWN, button::DOWN),
    (ctrl::LEFT, button::LEFT),
    (ctrl::RIGHT, button::RIGHT),
    (ctrl::CROSS, button::SOUTH),
    (ctrl::CIRCLE, button::EAST),
    (ctrl::SQUARE, button::WEST),
    (ctrl::TRIANGLE, button::NORTH),
    (ctrl::LEFT_TRIGGER, button::L1),
    (ctrl::RIGHT_TRIGGER, button::R1),
    (ctrl::START, button::START),
    (ctrl::SELECT, button::SELECT),
];

/// What a new thread starts at: the system hands it the address of a copy of the two words
/// [`Console::thread_spawn`] gave, the program's entry and its argument.
unsafe extern "C" fn thread_start(_size: usize, block: *const usize) -> i32 {
    // SAFETY: the block is the two words `thread_spawn` handed the system, and the first is a
    // `ThreadEntry` turned into a word there.
    let (entry, arg) = unsafe { (core::mem::transmute::<usize, ThreadEntry>(block.read()), block.add(1).read()) };
    entry(arg);
    0
}

/// A thing one caller has at a time; another gets [`Error::Busy`].
struct Taken(AtomicBool);

struct Hold<'a>(&'a AtomicBool);

impl Taken {
    const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    fn take(&self) -> Result<Hold<'_>> {
        if self.0.swap(true, Ordering::Acquire) { Err(Error::Busy) } else { Ok(Hold(&self.0)) }
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// A directory entry as the system fills it in.
#[repr(C, align(8))]
struct Dirent([u8; io::DIRENT_SIZE]);

/// The two blocks of sound: one the system may still be playing, one being filled.
type Blocks = [[i16; SOUND_BLOCK * 2]; 2];

/// The PSP, over a [`System`].
pub struct Psp<S: System> {
    system: S,
    /// The id of the thread that made this.
    main: u32,
    /// The heap: 0 not yet taken, 1 taken, 2 being taken; its address and its size.
    heap: (AtomicU32, AtomicUsize, AtomicUsize),
    /// One caller at a time sets the mode, draws or presents.
    frame: Taken,
    /// The frame's format plus one, zero while no mode is set.
    format: AtomicU32,
    /// The buffer the program draws into, and the video memory.
    drawn: AtomicUsize,
    vram: AtomicUsize,
    /// Which of the video memory's two buffers is not on screen.
    back: AtomicU32,
    /// The palette, as the display's pixels.
    palette: [AtomicU32; 256],
    /// One caller at a time pushes sound.
    sound: Taken,
    /// The sound channel plus one, zero while the stream is closed, and its samples a moment.
    channel: AtomicU32,
    sides: AtomicU32,
    /// The block being filled and the samples in it.
    filling: AtomicU32,
    filled: AtomicUsize,
    blocks: UnsafeCell<Blocks>,
    /// Whether the controller's sampling is set up.
    sampling: AtomicBool,
}

// SAFETY: the blocks are only touched by the holder of `sound`; everything else is atomic.
unsafe impl<S: System> Sync for Psp<S> {}

impl<S: System> Psp<S> {
    /// The console over `system`, made by the program's first thread.
    ///
    /// # Safety
    ///
    /// The addresses `system` answers with, of memory blocks and of the video memory, must be
    /// memory this program may read and write for as long as the console is used: the frame is
    /// drawn and shown through them.
    pub unsafe fn new(system: S) -> Self {
        let main = threadman::sceKernelGetThreadId.call(&system, &[]) as u32;
        Self {
            system,
            main,
            heap: (AtomicU32::new(0), AtomicUsize::new(0), AtomicUsize::new(0)),
            frame: Taken::new(),
            format: AtomicU32::new(0),
            drawn: AtomicUsize::new(0),
            vram: AtomicUsize::new(0),
            back: AtomicU32::new(0),
            palette: [const { AtomicU32::new(0xff00_0000) }; 256],
            sound: Taken::new(),
            channel: AtomicU32::new(0),
            sides: AtomicU32::new(0),
            filling: AtomicU32::new(0),
            filled: AtomicUsize::new(0),
            blocks: UnsafeCell::new([[0; SOUND_BLOCK * 2]; 2]),
            sampling: AtomicBool::new(false),
        }
    }

    /// The system the console calls.
    pub fn system(&self) -> &S {
        &self.system
    }

    /// Ends the program and goes back to the console's menu. On the console this does not
    /// return.
    pub fn exit(&self) -> Result<()> {
        checked(loadexec::sceKernelExitGame.call(&self.system, &[])).map(drop)
    }

    /// A block of the user partition: its address.
    fn block(&self, name: &core::ffi::CStr, size: usize) -> Result<usize> {
        let id = checked(
            sysmem::sceKernelAllocPartitionMemory
                .call(&self.system, &[sysmem::PARTITION_USER as usize, name.as_ptr() as usize, sysmem::BLOCK_LOW as usize, size, 0]),
        )?;
        match sysmem::sceKernelGetBlockHeadAddr.call(&self.system, &[id as usize]) as usize {
            0 => Err(Error::NoMemory),
            address => Ok(address),
        }
    }

    /// The frame's format, when a mode is set.
    fn mode(&self) -> Result<PixelFormat> {
        match self.format.load(Ordering::Relaxed) {
            0 => Err(Error::NotFound),
            format => Ok(PixelFormat(format - 1)),
        }
    }

    fn info_of(format: PixelFormat) -> FrameInfo {
        FrameInfo {
            width: display::WIDTH,
            height: display::HEIGHT,
            stride: display::WIDTH * format.bytes().unwrap_or(0),
            format,
            refresh_mhz: display::REFRESH_MHZ,
            reserved: 0,
        }
    }

    /// The open sound channel and its samples a moment.
    fn stream(&self) -> Result<(usize, usize)> {
        match self.channel.load(Ordering::Relaxed) {
            0 => Err(Error::BadHandle),
            channel => Ok((channel as usize - 1, self.sides.load(Ordering::Relaxed) as usize)),
        }
    }

    /// A 64-bit seek; the new position.
    fn seek(&self, file: File, offset: i64, whence: u32) -> Result<u64> {
        let [low, high] = wide(offset);
        let position = io::sceIoLseek.call(&self.system, &[file.0 as usize, 0, low, high, whence as usize]);
        if position < 0 { Err(error::from_system(position as u32)) } else { Ok(position as u64) }
    }

    /// One call that takes a path and nothing else.
    fn with_path(&self, function: &crate::call::Function, path: &str) -> Result<u32> {
        let path = c_path(path)?;
        checked(function.call(&self.system, &[path.as_ptr() as usize]))
    }
}

impl<S: System> Console for Psp<S> {
    fn info(&self) -> Info {
        Info {
            caps: caps::MEMORY
                | caps::CLOCK
                | caps::SLEEP
                | caps::THREADS
                | caps::FILES
                | caps::FRAME
                | caps::VBLANK
                | caps::PALETTE
                | caps::SOUND
                | caps::INPUT
                | caps::LOG
                | caps::KERNEL,
            pad_ports: 1,
            ram_bytes: u64::from(map::RAM_SIZE),
            ..Info::named("psp")
        }
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        let (base, len, kind) = match index {
            0 => (map::USER_RAM, map::USER_RAM_SIZE, MemoryKind::MAIN),
            1 => (map::VRAM, map::VRAM_SIZE, MemoryKind::VIDEO),
            2 => (map::SCRATCHPAD, map::SCRATCHPAD_SIZE, MemoryKind::MAIN),
            _ => return Err(Error::NotFound),
        };
        Ok(MemoryRegion { region: Region { base: base as usize, len: len as usize }, kind, reserved: 0 })
    }

    fn heap(&self) -> Result<Region> {
        let (state, base, len) = &self.heap;
        match state.compare_exchange(0, 2, Ordering::Acquire, Ordering::Acquire) {
            Ok(_) => {}
            Err(1) => return Ok(Region { base: base.load(Ordering::Relaxed), len: len.load(Ordering::Relaxed) }),
            Err(_) => return Err(Error::Busy),
        }
        let taken = (|| {
            let free = checked(sysmem::sceKernelMaxFreeMemSize.call(&self.system, &[]))? as usize;
            let size = free.checked_sub(HEAP_RESERVE).ok_or(Error::NoMemory)? & !0xfff;
            if size == 0 {
                return Err(Error::NoMemory);
            }
            Ok(Region { base: self.block(c"ra_heap", size)?, len: size })
        })();
        if let Ok(region) = taken {
            base.store(region.base, Ordering::Relaxed);
            len.store(region.len, Ordering::Relaxed);
        }
        state.store(u32::from(taken.is_ok()), Ordering::Release);
        taken
    }

    fn clock_us(&self) -> Result<u64> {
        Ok(threadman::sceKernelGetSystemTimeWide.call(&self.system, &[]) as u64)
    }

    fn sleep_us(&self, us: u64) -> Result<()> {
        let mut left = us;
        loop {
            let now = left.min(u64::from(u32::MAX));
            checked(threadman::sceKernelDelayThread.call(&self.system, &[now as usize]))?;
            left -= now;
            if left == 0 {
                return Ok(());
            }
        }
    }

    fn frame_count(&self) -> Result<u64> {
        Ok(u64::from(display::sceDisplayGetVcount.call(&self.system, &[]) as u32))
    }

    fn thread_spawn(&self, entry: ThreadEntry, arg: usize, stack: usize) -> Result<Thread> {
        let stack = if stack == 0 { STACK_USUAL } else { stack };
        let start = thread_start as unsafe extern "C" fn(usize, *const usize) -> i32;
        let id = checked(threadman::sceKernelCreateThread.call(
            &self.system,
            &[
                c"ra_thread".as_ptr() as usize,
                start as usize,
                threadman::PRIORITY_USUAL as usize,
                stack,
                threadman::THREAD_USER as usize,
                0,
            ],
        ))?;
        // The system copies the block to the new thread's stack before this returns.
        let block = [entry as usize, arg];
        let started = threadman::sceKernelStartThread.call(&self.system, &[id as usize, size_of_val(&block), block.as_ptr() as usize]);
        if let Err(error) = checked(started) {
            threadman::sceKernelDeleteThread.call(&self.system, &[id as usize]);
            return Err(error);
        }
        Ok(Thread(id))
    }

    fn thread_current(&self) -> Result<Thread> {
        let id = checked(threadman::sceKernelGetThreadId.call(&self.system, &[]))?;
        Ok(if id == self.main { Thread::MAIN } else { Thread(id) })
    }

    fn thread_yield(&self) -> Result<()> {
        checked(threadman::sceKernelDelayThread.call(&self.system, &[0])).map(drop)
    }

    fn thread_join(&self, thread: Thread) -> Result<()> {
        if thread == Thread::MAIN || thread.0 == self.main {
            return Err(Error::InvalidArgument);
        }
        checked(threadman::sceKernelWaitThreadEnd.call(&self.system, &[thread.0 as usize, 0]))?;
        checked(threadman::sceKernelDeleteThread.call(&self.system, &[thread.0 as usize])).map(drop)
    }

    fn mutex_create(&self) -> Result<Mutex> {
        checked(threadman::sceKernelCreateSema.call(&self.system, &[c"ra_mutex".as_ptr() as usize, 0, 1, 1, 0])).map(Mutex)
    }

    fn mutex_lock(&self, mutex: Mutex) -> Result<()> {
        checked(threadman::sceKernelWaitSema.call(&self.system, &[mutex.0 as usize, 1, 0])).map(drop)
    }

    fn mutex_unlock(&self, mutex: Mutex) -> Result<()> {
        checked(threadman::sceKernelSignalSema.call(&self.system, &[mutex.0 as usize, 1])).map(drop)
    }

    fn mutex_destroy(&self, mutex: Mutex) -> Result<()> {
        // An unlocked mutex has its one count to take; a locked one has none.
        checked(threadman::sceKernelPollSema.call(&self.system, &[mutex.0 as usize, 1]))?;
        checked(threadman::sceKernelDeleteSema.call(&self.system, &[mutex.0 as usize])).map(drop)
    }

    fn event_create(&self, flags: u32) -> Result<Event> {
        if flags & !event::ALL != 0 {
            return Err(Error::InvalidArgument);
        }
        let bits = usize::from(flags & event::SET != 0);
        let id = checked(
            threadman::sceKernelCreateEventFlag
                .call(&self.system, &[c"ra_event".as_ptr() as usize, threadman::EVENT_MANY_WAITERS as usize, bits, 0]),
        )?;
        Ok(Event(if flags & event::MANUAL != 0 { id | MANUAL } else { id }))
    }

    fn event_set(&self, event: Event) -> Result<()> {
        checked(threadman::sceKernelSetEventFlag.call(&self.system, &[(event.0 & !MANUAL) as usize, 1])).map(drop)
    }

    fn event_reset(&self, event: Event) -> Result<()> {
        checked(threadman::sceKernelClearEventFlag.call(&self.system, &[(event.0 & !MANUAL) as usize, !1u32 as usize])).map(drop)
    }

    fn event_wait(&self, event: Event, timeout_us: u64) -> Result<()> {
        let id = (event.0 & !MANUAL) as usize;
        // One wait takes an event that is not manual: the flag is cleared as the wait ends.
        let mode = (threadman::WAIT_AND | if event.0 & MANUAL == 0 { threadman::WAIT_CLEAR } else { 0 }) as usize;
        let result = if timeout_us == 0 {
            threadman::sceKernelPollEventFlag.call(&self.system, &[id, 1, mode, 0])
        } else if timeout_us == FOREVER {
            threadman::sceKernelWaitEventFlag.call(&self.system, &[id, 1, mode, 0, 0])
        } else {
            // The system counts a wait in 32 bits of microseconds; a longer one is cut to that.
            let micros = timeout_us.min(u64::from(u32::MAX)) as u32;
            threadman::sceKernelWaitEventFlag.call(&self.system, &[id, 1, mode, 0, &raw const micros as usize])
        };
        checked(result).map(drop)
    }

    fn event_destroy(&self, event: Event) -> Result<()> {
        checked(threadman::sceKernelDeleteEventFlag.call(&self.system, &[(event.0 & !MANUAL) as usize])).map(drop)
    }

    fn device(&self, index: u32) -> Result<Device> {
        let (name, path, kind, flags) = match index {
            0 => ("ms0", "ms0:/", DeviceKind::CARD, device::REMOVABLE),
            1 => ("disc0", "disc0:/", DeviceKind::DISC, device::REMOVABLE | device::READ_ONLY),
            _ => return Err(Error::NotFound),
        };
        // The medium is in when its first directory opens.
        let present = match self.dir_open(path) {
            Ok(dir) => {
                self.dir_close(dir)?;
                device::PRESENT
            }
            Err(_) => 0,
        };
        Ok(Device { name: ra_asm_sdk::types::padded(name), kind, flags: flags | present, total_bytes: 0, free_bytes: 0 })
    }

    fn file_open(&self, path: &str, mode: u32) -> Result<File> {
        if mode & !open::ALL != 0 || mode & (open::READ | open::WRITE) == 0 {
            return Err(Error::InvalidArgument);
        }
        let mut flags = 0;
        for (bit, flag) in [
            (open::READ, io::O_RDONLY),
            (open::WRITE, io::O_WRONLY),
            (open::CREATE, io::O_CREAT),
            (open::TRUNCATE, io::O_TRUNC),
            (open::APPEND, io::O_APPEND),
        ] {
            if mode & bit != 0 {
                flags |= flag;
            }
        }
        let path = c_path(path)?;
        checked(io::sceIoOpen.call(&self.system, &[path.as_ptr() as usize, flags as usize, 0o777])).map(File)
    }

    fn file_read(&self, file: File, buf: &mut [u8]) -> Result<usize> {
        let size = buf.len().min(i32::MAX as usize);
        checked(io::sceIoRead.call(&self.system, &[file.0 as usize, buf.as_mut_ptr() as usize, size])).map(|read| read as usize)
    }

    fn file_write(&self, file: File, buf: &[u8]) -> Result<usize> {
        let size = buf.len().min(i32::MAX as usize);
        checked(io::sceIoWrite.call(&self.system, &[file.0 as usize, buf.as_ptr() as usize, size])).map(|written| written as usize)
    }

    fn file_seek(&self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        // The SDK's three rules have the system's numbers.
        self.seek(file, offset, whence as u32)
    }

    fn file_size(&self, file: File) -> Result<u64> {
        let at = self.seek(file, 0, io::SEEK_CUR)?;
        let size = self.seek(file, 0, io::SEEK_END);
        self.seek(file, at as i64, io::SEEK_SET)?;
        size
    }

    fn file_close(&self, file: File) -> Result<()> {
        checked(io::sceIoClose.call(&self.system, &[file.0 as usize])).map(drop)
    }

    fn file_remove(&self, path: &str) -> Result<()> {
        self.with_path(&io::sceIoRemove, path).map(drop)
    }

    fn dir_open(&self, path: &str) -> Result<Dir> {
        self.with_path(&io::sceIoDopen, path).map(Dir)
    }

    fn dir_read(&self, dir: Dir) -> Result<Option<DirEntry>> {
        loop {
            let mut entry = Dirent([0; io::DIRENT_SIZE]);
            if checked(io::sceIoDread.call(&self.system, &[dir.0 as usize, entry.0.as_mut_ptr() as usize]))? == 0 {
                return Ok(None);
            }
            let bytes = &entry.0;
            let name = &bytes[io::DIRENT_NAME..io::DIRENT_NAME + io::DIRENT_NAME_SIZE];
            let name = &name[..name.iter().position(|&byte| byte == 0).unwrap_or(name.len())];
            // The directory itself and the one above it are not entries of the SDK's.
            if matches!(name, b"." | b"..") {
                continue;
            }
            let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
            let directory = word(io::STAT_MODE) & io::MODE_DIRECTORY != 0;
            let size = if directory { 0 } else { u64::from(word(io::STAT_LENGTH)) | u64::from(word(io::STAT_LENGTH + 4)) << 32 };
            let name = core::str::from_utf8(name).map_err(|_| Error::InvalidArgument)?;
            return DirEntry::new(name, size, directory).map(Some);
        }
    }

    fn dir_close(&self, dir: Dir) -> Result<()> {
        checked(io::sceIoDclose.call(&self.system, &[dir.0 as usize])).map(drop)
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        self.mode().map(Self::info_of)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        let known = format == PixelFormat::INDEXED8 || native16(format, 0).is_some() || native32(format, 0).is_some();
        if (width, height) != (display::WIDTH, display::HEIGHT) || !known {
            return Err(Error::Unsupported);
        }
        let _hold = self.frame.take()?;
        if self.drawn.load(Ordering::Relaxed) == 0 {
            // One buffer, big enough for the widest pixel, serves every format.
            let drawn = self.block(c"ra_frame", WIDTH * HEIGHT * 4)?;
            let vram = ge::sceGeEdramGetAddr.call(&self.system, &[]) as usize;
            if vram == 0 {
                return Err(Error::Io);
            }
            self.vram.store(vram, Ordering::Relaxed);
            self.drawn.store(drawn, Ordering::Relaxed);
        }
        checked(display::sceDisplaySetMode.call(&self.system, &[0, WIDTH, HEIGHT]))?;
        self.format.store(format.0 + 1, Ordering::Relaxed);
        Ok(Self::info_of(format))
    }

    fn frame_set_palette(&self, colors: &[u32]) -> Result<()> {
        if self.mode()? != PixelFormat::INDEXED8 || colors.len() > self.palette.len() {
            return Err(Error::InvalidArgument);
        }
        for (entry, color) in self.palette.iter().zip(colors) {
            entry.store(native_color(*color), Ordering::Relaxed);
        }
        Ok(())
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let info = Self::info_of(self.mode()?);
        let _hold = self.frame.take()?;
        // SAFETY: the buffer is a block the system gave `frame_set_mode`, at least this big, and
        // the hold keeps every other use of it out.
        draw(unsafe { core::slice::from_raw_parts_mut(self.drawn.load(Ordering::Relaxed) as *mut u8, info.bytes()) });
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        let format = self.mode()?;
        let info = Self::info_of(format);
        let _hold = self.frame.take()?;
        let back = self.back.load(Ordering::Relaxed) as usize;
        let (bytes, top) = (native_bytes(format), self.vram.load(Ordering::Relaxed) + back * SCREEN_BYTES);
        let row = display::BUFFER_WIDTH as usize * bytes;
        // SAFETY: the drawn buffer is as in `frame_draw`; the other is one of the two frame
        // buffers at the start of the video memory, which `new`'s caller promised is memory.
        let (drawn, screen) = unsafe {
            (
                core::slice::from_raw_parts(self.drawn.load(Ordering::Relaxed) as *const u8, info.bytes()),
                core::slice::from_raw_parts_mut(top as *mut u8, row * HEIGHT),
            )
        };
        let mut shown = display::FORMAT_8888;
        for (from, to) in drawn.chunks_exact(info.stride as usize).zip(screen.chunks_exact_mut(row)) {
            if format == PixelFormat::INDEXED8 {
                for (index, to) in from.iter().zip(to.as_chunks_mut::<4>().0) {
                    *to = self.palette[usize::from(*index)].load(Ordering::Relaxed).to_le_bytes();
                }
            } else if bytes == 2 {
                for (from, to) in from.as_chunks::<2>().0.iter().zip(to.as_chunks_mut::<2>().0) {
                    let (pixel, native) = native16(format, u16::from_le_bytes(*from)).unwrap_or((0, shown));
                    *to = pixel.to_le_bytes();
                    shown = native;
                }
            } else {
                for (from, to) in from.as_chunks::<4>().0.iter().zip(to.as_chunks_mut::<4>().0) {
                    *to = native32(format, u32::from_le_bytes(*from)).unwrap_or(0).to_le_bytes();
                }
            }
        }
        // The display reads memory, not the processor's cache.
        checked(utils::sceKernelDcacheWritebackRange.call(&self.system, &[top, row * HEIGHT]))?;
        checked(
            display::sceDisplaySetFrameBuf
                .call(&self.system, &[top, display::BUFFER_WIDTH as usize, shown as usize, display::SYNC_NEXT_FRAME as usize]),
        )?;
        self.back.store(back as u32 ^ 1, Ordering::Relaxed);
        Ok(())
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        checked(display::sceDisplayWaitVblankStart.call(&self.system, &[])).map(drop)
    }

    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        let _ = rate;
        let format = match channels {
            1 => audio::FORMAT_MONO,
            2 => audio::FORMAT_STEREO,
            _ => return Err(Error::InvalidArgument),
        };
        let _hold = self.sound.take()?;
        if self.channel.load(Ordering::Relaxed) != 0 {
            return Err(Error::Busy);
        }
        let channel = checked(audio::sceAudioChReserve.call(&self.system, &[audio::NEXT_CHANNEL as usize, SOUND_BLOCK, format as usize]))?;
        self.sides.store(channels, Ordering::Relaxed);
        self.filled.store(0, Ordering::Relaxed);
        self.channel.store(channel + 1, Ordering::Relaxed);
        Ok(SoundFormat { rate: audio::RATE, channels, capacity: 2 * SOUND_BLOCK as u32 * channels, reserved: 0 })
    }

    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        let (channel, sides) = self.stream()?;
        let _hold = self.sound.take()?;
        let full = SOUND_BLOCK * sides;
        let mut taken = 0;
        loop {
            let (filling, filled) = (self.filling.load(Ordering::Relaxed) as usize, self.filled.load(Ordering::Relaxed));
            // SAFETY: the hold keeps every other use of the blocks out. The system may still be
            // playing the other block; this one it has played, or never had.
            let blocks = unsafe { &mut *self.blocks.get() };
            let block = &mut blocks[filling][..full];
            if filled == full {
                // The system takes the block when it has played the one before; until then the
                // stream is full.
                let result = audio::sceAudioOutput.call(&self.system, &[channel, audio::VOLUME_MAX as usize, block.as_ptr() as usize]);
                if result as u32 == audio::CHANNEL_BUSY {
                    return Ok(taken);
                }
                checked(result)?;
                self.filling.store(filling as u32 ^ 1, Ordering::Relaxed);
                self.filled.store(0, Ordering::Relaxed);
                continue;
            }
            if taken == samples.len() {
                return Ok(taken);
            }
            let count = (full - filled).min(samples.len() - taken);
            block[filled..filled + count].copy_from_slice(&samples[taken..taken + count]);
            self.filled.store(filled + count, Ordering::Relaxed);
            taken += count;
        }
    }

    fn sound_queued(&self) -> Result<usize> {
        let (channel, sides) = self.stream()?;
        let playing = checked(audio::sceAudioGetChannelRestLen.call(&self.system, &[channel]))? as usize;
        Ok(playing * sides + self.filled.load(Ordering::Relaxed))
    }

    fn sound_close(&self) -> Result<()> {
        let (channel, _) = self.stream()?;
        let _hold = self.sound.take()?;
        self.channel.store(0, Ordering::Relaxed);
        self.filled.store(0, Ordering::Relaxed);
        checked(audio::sceAudioChRelease.call(&self.system, &[channel])).map(drop)
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        if port != 0 {
            return Err(Error::NotFound);
        }
        Ok(PadInfo { buttons: BUTTONS.iter().fold(0, |all, (_, button)| all | button), axes: axis::LEFT_STICK })
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        if port != 0 {
            return Err(Error::NotFound);
        }
        if !self.sampling.swap(true, Ordering::Relaxed) {
            checked(ctrl::sceCtrlSetSamplingCycle.call(&self.system, &[0]))?;
            checked(ctrl::sceCtrlSetSamplingMode.call(&self.system, &[ctrl::MODE_ANALOG as usize]))?;
        }
        let mut data = [0u32; ctrl::DATA_SIZE / 4];
        checked(ctrl::sceCtrlPeekBufferPositive.call(&self.system, &[data.as_mut_ptr() as usize, 1]))?;
        let held = u32::from_le(data[ctrl::DATA_BUTTONS / 4]);
        let [x, y, ..] = u32::from_le(data[ctrl::DATA_STICK / 4]).to_le_bytes();
        let stick = |at: u8| (i16::from(at) - 128) * 256;
        Ok(PadState {
            buttons: BUTTONS.iter().filter(|(theirs, _)| held & theirs != 0).fold(0, |all, (_, button)| all | button),
            lx: stick(x),
            ly: stick(y),
            ..PadState::default()
        })
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        let to = if level <= LogLevel::Warn { io::STDERR } else { io::STDOUT };
        for part in [text, "\n"] {
            checked(io::sceIoWrite.call(&self.system, &[to as usize, part.as_ptr() as usize, part.len()]))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
