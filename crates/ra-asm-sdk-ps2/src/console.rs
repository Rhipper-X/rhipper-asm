//! The console as the SDK's [`Console`]: [`Ps2`], over a [`Bus`] and a [`Kernel`].
//!
//! What it has:
//!
//! - Memory: main memory (as large as the kernel says), the scratchpad and the boot ROM as
//!   regions; the heap is the region its [`Config`] names.
//! - Time: one of the Emotion Engine's timers counts the lines of the picture, and every
//!   question about the time adds the lines since the last one. The timer is sixteen bits wide,
//!   so a program that asks nothing of the clock, the frame or an event for more than four
//!   seconds loses the time past that. The vertical blanks are counted by a handler the kernel
//!   calls.
//! - Threads: the kernel's, all at one priority. The kernel switches between them only where
//!   one waits, yields or ends, so `caps::PREEMPTIVE` is clear. A mutex is a kernel semaphore.
//!   An event is a word the waiters look at between yields: a wait takes the processor's time
//!   only while every other thread also waits.
//! - A frame: two buffers in the Graphics Synthesizer's memory and one in main memory, which is
//!   what a program draws into. Presenting converts it to the chip's own order of colours,
//!   sends it through the GIF as image data by DMA, and shows it. Widths of 640, 512, 320 and
//!   256 pixels; 448 or 224 lines on an NTSC console, 512 or 256 on a PAL one; the three 16-bit
//!   formats and the two 32-bit ones. There is no indexed frame.
//! - The log: the Emotion Engine's serial port, one line a call.
//!
//! What it does not have, and answers with [`Error::Unsupported`]: files, sound and
//! controllers. All three are the I/O processor's, reached by remote calls over the SIF to
//! modules that must be loaded there; this crate describes the link ([`crate::sif`]) and has no
//! client for it.
//!
//! The place of the picture on the screen ([`DISPLAY_NTSC`], [`DISPLAY_PAL`]) and the serial
//! port's status are unchecked, as is which timer the kernel leaves a program: the
//! configuration picks it.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::sync::atomic::Ordering::SeqCst;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize};

use ra_asm_sdk::{
    Console, Error, Event, FOREVER, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, Mutex, PixelFormat, Region, Result, Thread,
    ThreadEntry, caps, event,
};

use crate::bus::{Bus, wait_clear, write_quadwords};
use crate::gs::{privileged, psm, reg};
use crate::kernel::{self, Kernel};
use crate::{dma, gif, gs, intc, map, timer};

/// The threads a console has beside the one it started on.
pub const THREADS: usize = 8;
/// The mutexes a console has.
pub const MUTEXES: usize = 32;
/// The events a console has.
pub const EVENTS: usize = 32;
/// The kernel priority every thread of the console runs at, the first one too.
pub const PRIORITY: i32 = 64;
/// The widths a frame can have.
pub const WIDTHS: [u32; 4] = [640, 512, 320, 256];
/// Where the picture starts on an NTSC screen, across and down, in `DISPLAY`'s units. Unchecked.
pub const DISPLAY_NTSC: (u32, u32) = (632, 50);
/// Where the picture starts on a PAL screen. Unchecked.
pub const DISPLAY_PAL: (u32, u32) = (652, 72);

/// The quadwords in front of a band of image data: the tag of four registers, the four, and the
/// image's tag.
const HEAD: u32 = 6;
/// A line of the picture in microseconds, as a fraction: the timer's cycles to a line over the
/// bus clock.
const LINE_US: (u64, u64) = (585_625, 9_216);
/// How long a wait for the vertical blank lasts before it gives up, in microseconds.
const BLANK_PATIENCE: u64 = 1_000_000;

const FREE: u32 = 0;
const USED: u32 = 1;
const JOINING: u32 = 2;

/// The bits of an event's word.
const EVENT_USED: u32 = 1;
const EVENT_MANUAL: u32 = 2;
const EVENT_SET: u32 = 4;

/// A guard for what the console changes: a flag taken before and given back after.
struct Lock<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `with` lets one thread at a time reach the value.
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    const fn new(value: T) -> Self {
        Self { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    fn with<R>(&self, work: impl FnOnce(&mut T) -> R) -> R {
        while self.held.swap(true, SeqCst) {
            core::hint::spin_loop();
        }
        // SAFETY: the flag is held, so no one else has the value.
        let result = work(unsafe { &mut *self.value.get() });
        self.held.store(false, SeqCst);
        result
    }
}

/// One thread's record: what its entry needs, at an address that never moves.
struct Slot {
    state: AtomicU32,
    entry: AtomicUsize,
    argument: AtomicUsize,
    /// The kernel's id of the thread.
    id: AtomicI32,
    /// The semaphore the thread signals as it ends.
    done: AtomicI32,
}

/// What a console shares with the kernel: the count of vertical blanks, which an interrupt
/// handler adds to, and the threads' records, which each thread's entry reads. The kernel is
/// given their addresses, so they are in a `static` of the program's and not in the console.
/// One console uses one of these.
pub struct Shared {
    frames: AtomicU32,
    slots: [Slot; THREADS],
}

impl Shared {
    /// A record with no blank counted and no thread.
    pub const fn new() -> Self {
        Self { frames: AtomicU32::new(0), slots: [const { Slot::new() }; THREADS] }
    }
}

impl Slot {
    const fn new() -> Self {
        Self {
            state: AtomicU32::new(FREE),
            entry: AtomicUsize::new(0),
            argument: AtomicUsize::new(0),
            id: AtomicI32::new(-1),
            done: AtomicI32::new(-1),
        }
    }
}

impl Guard {
    const fn new() -> Self {
        Self { used: AtomicBool::new(false), locked: AtomicBool::new(false), semaphore: AtomicI32::new(-1) }
    }
}

impl Default for Shared {
    fn default() -> Self {
        Self::new()
    }
}

/// What a console is made with. The memory it names is the console's from then on.
pub struct Config {
    /// The record shared with the kernel.
    pub shared: &'static Shared,
    /// The frame a program draws into: room for the largest mode it will ask for, four bytes a
    /// pixel at most.
    pub pixels: &'static mut [u8],
    /// The physical address of the memory a band of the frame is put in on its way to the
    /// Graphics Synthesizer: in main memory, at a multiple of sixteen.
    pub staging: u32,
    /// The bytes of it: at least `(6 + width * bytes a pixel / 16) * 16` for a mode to be had,
    /// and no more than a megabyte is used.
    pub staging_len: u32,
    /// What [`Console::heap`] answers.
    pub heap: Region,
    /// The memory of the threads' stacks: an eighth of it each.
    pub stacks: Region,
    /// What a thread's `gp` register holds: the program's own.
    pub gp: usize,
    /// The console is a PAL one; clear, NTSC.
    pub pal: bool,
    /// The timer the clock counts with, 0 to 3.
    pub timer: u32,
    /// How many times a device's status is read before it is given up as stuck.
    pub patience: u32,
}

struct Io<B> {
    bus: B,
    /// The timer's count when it was last read, and the lines counted up to then.
    last: u16,
    lines: u64,
}

struct Frame {
    pixels: &'static mut [u8],
    info: FrameInfo,
    /// The chip's format of the frame, and the pages one of its two buffers takes; nothing
    /// before a mode is set.
    mode: Option<(u64, u32)>,
    /// The buffer that is not shown.
    back: u32,
}

struct Guard {
    used: AtomicBool,
    locked: AtomicBool,
    semaphore: AtomicI32,
}

/// The console.
pub struct Ps2<B, K> {
    shared: &'static Shared,
    io: Lock<Io<B>>,
    frame: Lock<Frame>,
    mutexes: [Guard; MUTEXES],
    events: [AtomicU32; EVENTS],
    staging: u32,
    staging_len: u32,
    heap: Region,
    stacks: Region,
    gp: usize,
    pal: bool,
    timer: u32,
    patience: u32,
    /// The kernel's id of the thread the console was made on.
    main: i32,
    ram: u32,
    kernel: PhantomData<fn() -> K>,
}

/// The handler of the vertical blank: one more.
extern "C" fn count_blank(_cause: i32, frames: usize) -> i32 {
    // SAFETY: the word is the address of the count in a `Shared`, which lives as long as the program.
    let frames = unsafe { &*(frames as *const AtomicU32) };
    frames.fetch_add(1, SeqCst);
    0
}

/// What every thread the console starts runs: the program's entry, then the signal a join waits
/// for.
extern "C" fn enter<K: Kernel>(slot: usize) {
    // SAFETY: the word is the address of a slot of a `Shared`, which lives as long as the program.
    let slot = unsafe { &*(slot as *const Slot) };
    // SAFETY: `thread_spawn` stored the word from a `ThreadEntry` before it started the thread.
    let entry = unsafe { core::mem::transmute::<usize, ThreadEntry>(slot.entry.load(SeqCst)) };
    entry(slot.argument.load(SeqCst));
    kernel::signal_sema::<K>(slot.done.load(SeqCst));
    kernel::exit_delete_thread::<K>();
}

/// Eight bytes of the frame in the chip's order of colours: two pixels of 32 bits, or four of
/// sixteen.
fn to_chip(format: PixelFormat, word: u64) -> u64 {
    /// One in each pixel of sixteen bits.
    const EACH: u64 = 0x0001_0001_0001_0001;
    let five = 0x1f * EACH;
    match format {
        // Red and blue change places.
        PixelFormat::ARGB8888 => word & 0xff00_ff00_ff00_ff00 | word >> 16 & 0x0000_00ff_0000_00ff | (word & 0x0000_00ff_0000_00ff) << 16,
        PixelFormat::RGBA8888 => u64::from((word as u32).swap_bytes()) | u64::from(((word >> 32) as u32).swap_bytes()) << 32,
        // The lowest bit of green goes; every pixel is opaque.
        PixelFormat::RGB565 => word >> 11 & five | (word >> 6 & five) << 5 | (word & five) << 10 | (0x8000 * EACH),
        PixelFormat::ARGB1555 => word >> 10 & five | word & (0x3e0 * EACH) | (word & five) << 10 | word & (0x8000 * EACH),
        _ => word >> 11 & five | (word >> 6 & five) << 5 | (word >> 1 & five) << 10 | (word & EACH) << 15,
    }
}

impl<B: Bus, K: Kernel> Ps2<B, K> {
    /// The console, over its bus. It asks the kernel for the size of memory and the calling
    /// thread, which becomes [`Thread::MAIN`] at [`PRIORITY`]; starts the clock's timer; turns
    /// the DMA controller on; and has the kernel count the vertical blanks. The display is left
    /// as it is until a mode is asked for.
    #[allow(clippy::needless_pass_by_value, reason = "the memory the configuration names becomes the console's")]
    pub fn new(mut bus: B, config: Config) -> Self {
        let ram = kernel::memory_size::<K>();
        let main = kernel::thread_id::<K>();
        kernel::change_thread_priority::<K>(main, PRIORITY);
        timer::start(&mut bus, config.timer, timer::mode::CLOCK_LINE);
        dma::enable(&mut bus);
        kernel::add_intc_handler::<K>(intc::line::VBLANK_START, count_blank, core::ptr::from_ref(&config.shared.frames) as usize);
        kernel::enable_intc::<K>(intc::line::VBLANK_START);
        Self {
            shared: config.shared,
            io: Lock::new(Io { bus, last: 0, lines: 0 }),
            frame: Lock::new(Frame { pixels: config.pixels, info: FrameInfo::default(), mode: None, back: 0 }),
            mutexes: [const { Guard::new() }; MUTEXES],
            events: [const { AtomicU32::new(0) }; EVENTS],
            staging: config.staging,
            staging_len: config.staging_len.min(1 << 20) & !15,
            heap: config.heap,
            stacks: config.stacks,
            gp: config.gp,
            pal: config.pal,
            timer: config.timer,
            patience: config.patience,
            main,
            ram,
            kernel: PhantomData,
        }
    }

    /// The microseconds since the console was made.
    fn now(&self) -> u64 {
        self.io.with(|io| {
            let count = timer::count(&mut io.bus, self.timer);
            io.lines += u64::from(count.wrapping_sub(io.last));
            io.last = count;
            io.lines * LINE_US.0 / LINE_US.1
        })
    }

    fn give_way() {
        kernel::rotate_thread_ready_queue::<K>(PRIORITY);
    }

    fn mutex(&self, mutex: Mutex) -> Result<&Guard> {
        self.mutexes.get((mutex.0 as usize).wrapping_sub(1)).filter(|guard| guard.used.load(SeqCst)).ok_or(Error::BadHandle)
    }

    fn event(&self, event: Event) -> Result<&AtomicU32> {
        self.events.get((event.0 as usize).wrapping_sub(1)).filter(|state| state.load(SeqCst) & EVENT_USED != 0).ok_or(Error::BadHandle)
    }

    /// Sends the frame to buffer `buffer` of the chip, in bands the staging memory holds.
    fn upload(&self, frame: &Frame, io: &mut Io<B>, buffer: u32) -> Result<()> {
        let Some((format, pages)) = frame.mode else { return Err(Error::InvalidArgument) };
        let info = frame.info;
        let row = info.stride / 16;
        let most = (self.staging_len / 16).min(0xffff).saturating_sub(HEAD).min(gif::LOOPS_MAX) / row;
        if most == 0 {
            return Err(Error::NoMemory);
        }
        let block = buffer * pages * (gs::PAGE / gs::BLOCK);
        let mut y = 0;
        while y < info.height {
            let rows = most.min(info.height - y);
            let head = [
                gif::ad_tag(4),
                gif::packed_ad(reg::BITBLTBUF, gs::bitbltbuf_to(block, info.width, format)),
                gif::packed_ad(reg::TRXPOS, gs::trxpos(0, 0, 0, y)),
                gif::packed_ad(reg::TRXREG, gs::trxreg(info.width, rows)),
                gif::packed_ad(reg::TRXDIR, gs::TRXDIR_TO_CHIP),
                gif::image_tag(rows * row),
            ];
            write_quadwords(&mut io.bus, self.staging, &head);
            let band = &frame.pixels[(y * info.stride) as usize..((y + rows) * info.stride) as usize];
            let mut at = self.staging + HEAD * 16;
            for bytes in band.as_chunks::<8>().0 {
                io.bus.write64(at, to_chip(info.format, u64::from_le_bytes(*bytes)));
                at += 8;
            }
            dma::send(&mut io.bus, dma::channel::GIF, self.staging, (HEAD + rows * row) as u16);
            dma::wait(&mut io.bus, dma::channel::GIF, self.patience).map_err(|_| Error::Io)?;
            y += rows;
        }
        Ok(())
    }

    /// Has the first read circuit show buffer `buffer`.
    fn show(frame: &Frame, io: &mut Io<B>, buffer: u32) {
        if let Some((format, pages)) = frame.mode {
            gs::write(&mut io.bus, privileged::DISPFB1, gs::dispfb(buffer * pages, frame.info.width, format, 0, 0));
        }
    }
}

impl<B: Bus + Send, K: Kernel> Console for Ps2<B, K> {
    fn info(&self) -> Info {
        let mut info = Info::named("ps2");
        info.caps = caps::MEMORY | caps::CLOCK | caps::SLEEP | caps::THREADS | caps::FRAME | caps::VBLANK | caps::LOG | caps::KERNEL;
        info.ram_bytes = u64::from(self.ram);
        info
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        let (base, len, kind) = match index {
            0 => (map::RAM, self.ram, MemoryKind::MAIN),
            1 => (map::SCRATCHPAD, map::SCRATCHPAD_SIZE, MemoryKind::MAIN),
            2 => (map::ROM, map::ROM_SIZE, MemoryKind::ROM),
            _ => return Err(Error::NotFound),
        };
        Ok(MemoryRegion { region: Region { base: base as usize, len: len as usize }, kind, reserved: 0 })
    }

    fn heap(&self) -> Result<Region> {
        if self.heap.len == 0 { Err(Error::NoMemory) } else { Ok(self.heap) }
    }

    fn clock_us(&self) -> Result<u64> {
        Ok(self.now())
    }

    fn sleep_us(&self, us: u64) -> Result<()> {
        let until = self.now().saturating_add(us);
        while self.now() < until {
            Self::give_way();
        }
        Ok(())
    }

    fn frame_count(&self) -> Result<u64> {
        Ok(u64::from(self.shared.frames.load(SeqCst)))
    }

    fn thread_spawn(&self, entry: ThreadEntry, arg: usize, stack: usize) -> Result<Thread> {
        let size = (self.stacks.len / THREADS) & !15;
        if size == 0 || stack > size {
            return Err(Error::NoMemory);
        }
        let slots = &self.shared.slots;
        let index = slots.iter().position(|slot| slot.state.compare_exchange(FREE, USED, SeqCst, SeqCst).is_ok()).ok_or(Error::NoMemory)?;
        let slot = &slots[index];
        let give_up = |done: i32, error: Error| {
            if done >= 0 {
                kernel::delete_sema::<K>(done);
            }
            slot.state.store(FREE, SeqCst);
            Err(error)
        };
        let done = kernel::create_sema::<K>(0, 1);
        if done < 0 {
            return give_up(done, Error::NoMemory);
        }
        slot.entry.store(entry as usize, SeqCst);
        slot.argument.store(arg, SeqCst);
        slot.done.store(done, SeqCst);
        let mut param = kernel::ThreadParam {
            entry: enter::<K> as extern "C" fn(usize) as usize,
            stack: self.stacks.base + index * size,
            stack_size: size as i32,
            gp: self.gp,
            priority: PRIORITY,
            ..kernel::ThreadParam::default()
        };
        let id = kernel::create_thread::<K>(&mut param);
        if id < 0 {
            return give_up(done, Error::NoMemory);
        }
        slot.id.store(id, SeqCst);
        if kernel::start_thread::<K>(id, core::ptr::from_ref(slot) as usize) < 0 {
            return give_up(done, Error::Io);
        }
        Ok(Thread(index as u32 + 1))
    }

    fn thread_current(&self) -> Result<Thread> {
        let id = kernel::thread_id::<K>();
        if id == self.main {
            return Ok(Thread::MAIN);
        }
        let ours = |slot: &Slot| slot.state.load(SeqCst) != FREE && slot.id.load(SeqCst) == id;
        self.shared.slots.iter().position(ours).map(|index| Thread(index as u32 + 1)).ok_or(Error::NotFound)
    }

    fn thread_yield(&self) -> Result<()> {
        Self::give_way();
        Ok(())
    }

    fn thread_join(&self, thread: Thread) -> Result<()> {
        if thread == Thread::MAIN {
            return Err(Error::InvalidArgument);
        }
        let slot = self.shared.slots.get(thread.0 as usize - 1).ok_or(Error::BadHandle)?;
        if slot.state.load(SeqCst) == USED && slot.id.load(SeqCst) == kernel::thread_id::<K>() {
            return Err(Error::InvalidArgument);
        }
        slot.state.compare_exchange(USED, JOINING, SeqCst, SeqCst).map_err(|_| Error::BadHandle)?;
        let done = slot.done.load(SeqCst);
        let waited = kernel::wait_sema::<K>(done);
        kernel::delete_sema::<K>(done);
        slot.state.store(FREE, SeqCst);
        if waited < 0 { Err(Error::Io) } else { Ok(()) }
    }

    fn mutex_create(&self) -> Result<Mutex> {
        let free = |guard: &Guard| guard.used.compare_exchange(false, true, SeqCst, SeqCst).is_ok();
        let index = self.mutexes.iter().position(free).ok_or(Error::NoMemory)?;
        let guard = &self.mutexes[index];
        let semaphore = kernel::create_sema::<K>(1, 1);
        if semaphore < 0 {
            guard.used.store(false, SeqCst);
            return Err(Error::NoMemory);
        }
        guard.semaphore.store(semaphore, SeqCst);
        guard.locked.store(false, SeqCst);
        Ok(Mutex(index as u32 + 1))
    }

    fn mutex_lock(&self, mutex: Mutex) -> Result<()> {
        let guard = self.mutex(mutex)?;
        if kernel::wait_sema::<K>(guard.semaphore.load(SeqCst)) < 0 {
            return Err(Error::BadHandle);
        }
        guard.locked.store(true, SeqCst);
        Ok(())
    }

    fn mutex_unlock(&self, mutex: Mutex) -> Result<()> {
        let guard = self.mutex(mutex)?;
        if !guard.locked.swap(false, SeqCst) {
            return Err(Error::InvalidArgument);
        }
        kernel::signal_sema::<K>(guard.semaphore.load(SeqCst));
        Ok(())
    }

    fn mutex_destroy(&self, mutex: Mutex) -> Result<()> {
        let guard = self.mutex(mutex)?;
        if guard.locked.load(SeqCst) {
            return Err(Error::Busy);
        }
        kernel::delete_sema::<K>(guard.semaphore.load(SeqCst));
        guard.used.store(false, SeqCst);
        Ok(())
    }

    fn event_create(&self, flags: u32) -> Result<Event> {
        if flags & !event::ALL != 0 {
            return Err(Error::InvalidArgument);
        }
        let manual = if flags & event::MANUAL != 0 { EVENT_MANUAL } else { 0 };
        let set = if flags & event::SET != 0 { EVENT_SET } else { 0 };
        let free = |state: &AtomicU32| state.compare_exchange(0, EVENT_USED | manual | set, SeqCst, SeqCst).is_ok();
        self.events.iter().position(free).map(|index| Event(index as u32 + 1)).ok_or(Error::NoMemory)
    }

    fn event_set(&self, event: Event) -> Result<()> {
        self.event(event)?.fetch_or(EVENT_SET, SeqCst);
        Ok(())
    }

    fn event_reset(&self, event: Event) -> Result<()> {
        self.event(event)?.fetch_and(!EVENT_SET, SeqCst);
        Ok(())
    }

    fn event_wait(&self, event: Event, timeout_us: u64) -> Result<()> {
        let state = self.event(event)?;
        let began = if timeout_us == 0 || timeout_us == FOREVER { 0 } else { self.now() };
        loop {
            let now = state.load(SeqCst);
            if now & EVENT_USED == 0 {
                return Err(Error::BadHandle);
            }
            if now & EVENT_SET != 0 {
                // One wait takes an event that is not manual.
                if now & EVENT_MANUAL != 0 || state.compare_exchange(now, now & !EVENT_SET, SeqCst, SeqCst).is_ok() {
                    return Ok(());
                }
                continue;
            }
            if timeout_us == 0 || timeout_us != FOREVER && self.now() - began >= timeout_us {
                return Err(Error::TimedOut);
            }
            Self::give_way();
        }
    }

    fn event_destroy(&self, event: Event) -> Result<()> {
        self.event(event)?.store(0, SeqCst);
        Ok(())
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        Ok(self.frame.with(|frame| frame.info))
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        let chip = match format {
            PixelFormat::RGB565 | PixelFormat::RGBA5551 | PixelFormat::ARGB1555 => psm::CT16,
            PixelFormat::RGBA8888 | PixelFormat::ARGB8888 => psm::CT32,
            _ => return Err(Error::Unsupported),
        };
        let (lines, system, refresh_mhz, at) =
            if self.pal { (512, kernel::video::PAL, 50_000, DISPLAY_PAL) } else { (448, kernel::video::NTSC, 59_940, DISPLAY_NTSC) };
        if !WIDTHS.contains(&width) || height != lines && height != lines / 2 {
            return Err(Error::Unsupported);
        }
        let stride = width * psm::bits(chip) / 8;
        let pages = width / 64 * height.div_ceil(psm::page_height(chip));
        let info = FrameInfo { width, height, stride, format, refresh_mhz, reserved: 0 };
        self.frame.with(|frame| {
            if info.bytes() > frame.pixels.len() || self.staging_len / 16 < HEAD + stride / 16 {
                return Err(Error::NoMemory);
            }
            self.io.with(|io| {
                gs::reset(&mut io.bus);
                kernel::gs_put_imr::<K>(gs::imr::ALL);
                // Half the lines are a frame both fields show; all of them, two fields.
                kernel::set_gs_crt::<K>(true, system, height != lines);
                gs::write(&mut io.bus, privileged::PMODE, gs::pmode(true, false, 0xff));
                gs::write(&mut io.bus, privileged::DISPLAY1, gs::display(at.0, at.1, 2560 / width, 1, 2560, lines));
                gs::write(&mut io.bus, privileged::BGCOLOR, gs::bgcolor(0, 0, 0));
                (frame.info, frame.mode) = (info, Some((chip, pages)));
                // Both buffers start black, and the first is shown.
                frame.pixels[..info.bytes()].fill(0);
                self.upload(frame, io, 0)?;
                self.upload(frame, io, 1)?;
                Self::show(frame, io, 0);
                frame.back = 1;
                Ok(info)
            })
        })
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        self.frame.with(|frame| {
            if frame.mode.is_none() {
                return Err(Error::InvalidArgument);
            }
            let bytes = frame.info.bytes();
            draw(&mut frame.pixels[..bytes]);
            Ok(())
        })
    }

    fn frame_present(&self) -> Result<()> {
        self.frame.with(|frame| {
            self.io.with(|io| {
                self.upload(frame, io, frame.back)?;
                Self::show(frame, io, frame.back);
                frame.back ^= 1;
                Ok(())
            })
        })
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        let (seen, began) = (self.shared.frames.load(SeqCst), self.now());
        while self.shared.frames.load(SeqCst) == seen {
            if self.now() - began > BLANK_PATIENCE {
                return Err(Error::TimedOut);
            }
            Self::give_way();
        }
        Ok(())
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        let mark: &[u8] = match level {
            LogLevel::Error => b"E ",
            LogLevel::Warn => b"W ",
            LogLevel::Info => b"I ",
            LogLevel::Debug => b"D ",
        };
        self.io.with(|io| {
            for byte in mark.iter().chain(text.as_bytes()).chain(b"\n") {
                wait_clear(&mut io.bus, map::SIO_ISR, map::SIO_ISR_TX_FULL, self.patience).map_err(|_| Error::Io)?;
                io.bus.write8(map::SIO_TXFIFO, *byte);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_go_to_the_chips_order() {
        // Alpha 0x80, red 0x11, green 0x22, blue 0x33, twice.
        let argb = 0x8011_2233_u64;
        assert_eq!(to_chip(PixelFormat::ARGB8888, argb | argb << 32), 0x8033_2211_8033_2211);
        let rgba = 0x1122_3380_u64;
        assert_eq!(to_chip(PixelFormat::RGBA8888, rgba | 0xff00_0001 << 32), 0x0100_00ff_8033_2211);
        // Red 1, green 2 (of six bits 4 or 5), blue 3 in each format of sixteen bits.
        let chip = 1 | 2 << 5 | 3 << 10;
        assert_eq!(to_chip(PixelFormat::RGB565, 1 << 11 | 5 << 5 | 3), 0x8000_8000_8000_8000 | chip);
        assert_eq!(to_chip(PixelFormat::ARGB1555, (1 << 15 | 1 << 10 | 2 << 5 | 3) << 48), (0x8000 | chip) << 48);
        assert_eq!(to_chip(PixelFormat::RGBA5551, (1 << 11 | 2 << 6 | 3 << 1 | 1) << 16 | 0xffff), (0x8000 | chip) << 16 | 0xffff);
    }

    #[test]
    fn a_line_of_the_picture_is_its_cycles_over_the_bus_clock() {
        let exact = u64::from(timer::LINE_CYCLES) * 1_000_000 * LINE_US.1;
        assert_eq!(exact, LINE_US.0 * u64::from(map::BUS_CLOCK));
    }

    #[test]
    fn a_lock_gives_the_value_to_one_at_a_time() {
        let lock = Lock::new(1);
        assert_eq!(lock.with(|value| core::mem::replace(value, 2)), 1);
        assert_eq!(lock.with(|value| *value), 2);
    }
}
