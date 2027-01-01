//! The [`Console`] trait: everything a program or a Windows runtime asks of the machine it is on.
//!
//! A console implements [`Console::info`] and the calls of the capabilities it has. Every other
//! call keeps its body here, which returns [`Error::Unsupported`]; nothing in the trait panics
//! and nothing assumes a capability is there. A caller reads [`Info::caps`] to plan, and still
//! gets an error value if it calls what is absent.
//!
//! Every call takes `&self`: a console is one shared thing, reached from every thread and from
//! the C ABI, so what it changes it guards itself. On a machine of one processor and no kernel
//! that guard can be as little as turning interrupts off.

use crate::types::{
    Device, Dir, DirEntry, Error, Event, File, FrameInfo, Info, LogLevel, MemoryRegion, Mutex, PadInfo, PadState, PixelFormat, Region,
    Result, SoundFormat, Thread, ThreadEntry, Whence,
};

/// One console, as programs see it.
pub trait Console: Sync {
    /// What the console is and which capabilities it has.
    fn info(&self) -> Info;

    // Memory.

    /// Region `index` of the memory map, or [`Error::NotFound`] past the last.
    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        let _ = index;
        Err(Error::Unsupported)
    }

    /// The memory the program may give to its allocator: all that the SDK and the program's
    /// image do not use. It is the same region on every call; the caller owns it.
    fn heap(&self) -> Result<Region> {
        Err(Error::Unsupported)
    }

    // Time.

    /// Microseconds since the console started. It never goes back.
    fn clock_us(&self) -> Result<u64> {
        Err(Error::Unsupported)
    }

    /// Gives up the processor for at least this long.
    fn sleep_us(&self, us: u64) -> Result<()> {
        let _ = us;
        Err(Error::Unsupported)
    }

    /// The vertical blanks since the console started: the frame's tick.
    fn frame_count(&self) -> Result<u64> {
        Err(Error::Unsupported)
    }

    // Threads. Where `caps::PREEMPTIVE` is clear these are coroutines: one runs until it yields,
    // waits or ends.

    /// Starts a thread at `entry(arg)` on a stack of `stack` bytes; zero asks for the console's
    /// usual size.
    fn thread_spawn(&self, entry: ThreadEntry, arg: usize, stack: usize) -> Result<Thread> {
        let _ = (entry, arg, stack);
        Err(Error::Unsupported)
    }

    /// The thread that is calling.
    fn thread_current(&self) -> Result<Thread> {
        Err(Error::Unsupported)
    }

    /// Lets another thread run.
    fn thread_yield(&self) -> Result<()> {
        Err(Error::Unsupported)
    }

    /// Waits for the thread to end and frees it. A thread is joined once.
    fn thread_join(&self, thread: Thread) -> Result<()> {
        let _ = thread;
        Err(Error::Unsupported)
    }

    /// Makes a mutex, unlocked.
    fn mutex_create(&self) -> Result<Mutex> {
        Err(Error::Unsupported)
    }

    /// Waits for the mutex and takes it.
    fn mutex_lock(&self, mutex: Mutex) -> Result<()> {
        let _ = mutex;
        Err(Error::Unsupported)
    }

    /// Gives the mutex back; [`Error::InvalidArgument`] when it is not locked.
    fn mutex_unlock(&self, mutex: Mutex) -> Result<()> {
        let _ = mutex;
        Err(Error::Unsupported)
    }

    /// Frees the mutex; [`Error::Busy`] while it is locked.
    fn mutex_destroy(&self, mutex: Mutex) -> Result<()> {
        let _ = mutex;
        Err(Error::Unsupported)
    }

    /// Makes an event from the `event` bits.
    fn event_create(&self, flags: u32) -> Result<Event> {
        let _ = flags;
        Err(Error::Unsupported)
    }

    /// Sets the event: a manual one lets every waiter go, the other kind lets one go.
    fn event_set(&self, event: Event) -> Result<()> {
        let _ = event;
        Err(Error::Unsupported)
    }

    /// Clears the event.
    fn event_reset(&self, event: Event) -> Result<()> {
        let _ = event;
        Err(Error::Unsupported)
    }

    /// Waits until the event is set, for at most `timeout_us`; [`Error::TimedOut`] when it is
    /// not. [`crate::FOREVER`] never gives up, and zero only looks.
    fn event_wait(&self, event: Event, timeout_us: u64) -> Result<()> {
        let _ = (event, timeout_us);
        Err(Error::Unsupported)
    }

    /// Frees the event.
    fn event_destroy(&self, event: Event) -> Result<()> {
        let _ = event;
        Err(Error::Unsupported)
    }

    // Files. A path is `device:/directory/name`, with `/` between its parts.

    /// Device `index`, or [`Error::NotFound`] past the last.
    fn device(&self, index: u32) -> Result<Device> {
        let _ = index;
        Err(Error::Unsupported)
    }

    /// Opens the file with the `open` bits of `mode`.
    fn file_open(&self, path: &str, mode: u32) -> Result<File> {
        let _ = (path, mode);
        Err(Error::Unsupported)
    }

    /// Reads into `buf` from the file's position; the bytes read, zero at the end.
    fn file_read(&self, file: File, buf: &mut [u8]) -> Result<usize> {
        let _ = (file, buf);
        Err(Error::Unsupported)
    }

    /// Writes `buf` at the file's position; the bytes written.
    fn file_write(&self, file: File, buf: &[u8]) -> Result<usize> {
        let _ = (file, buf);
        Err(Error::Unsupported)
    }

    /// Moves the file's position; the new position from the start.
    fn file_seek(&self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        let _ = (file, offset, whence);
        Err(Error::Unsupported)
    }

    /// The file's size in bytes.
    fn file_size(&self, file: File) -> Result<u64> {
        let _ = file;
        Err(Error::Unsupported)
    }

    /// Closes the file.
    fn file_close(&self, file: File) -> Result<()> {
        let _ = file;
        Err(Error::Unsupported)
    }

    /// Deletes the file.
    fn file_remove(&self, path: &str) -> Result<()> {
        let _ = path;
        Err(Error::Unsupported)
    }

    /// Opens the directory to list it.
    fn dir_open(&self, path: &str) -> Result<Dir> {
        let _ = path;
        Err(Error::Unsupported)
    }

    /// The directory's next entry, or `None` after the last. A name that does not fit an entry
    /// is [`Error::TooLong`], and the call after it goes on with the next name.
    fn dir_read(&self, dir: Dir) -> Result<Option<DirEntry>> {
        let _ = dir;
        Err(Error::Unsupported)
    }

    /// Closes the directory.
    fn dir_close(&self, dir: Dir) -> Result<()> {
        let _ = dir;
        Err(Error::Unsupported)
    }

    // The frame.

    /// The frame as it is now.
    fn frame_info(&self) -> Result<FrameInfo> {
        Err(Error::Unsupported)
    }

    /// Asks for a frame of this size and format. The console gives exactly that or returns
    /// [`Error::Unsupported`]; it never picks something near.
    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        let _ = (width, height, format);
        Err(Error::Unsupported)
    }

    /// Sets the palette of an indexed frame from entry zero up: each color is `0x00RRGGBB`.
    fn frame_set_palette(&self, colors: &[u32]) -> Result<()> {
        let _ = colors;
        Err(Error::Unsupported)
    }

    /// Calls `draw` once with the pixels of the frame that is not on screen: `stride * height`
    /// bytes. The pixels are the caller's only inside `draw`, and `draw` must not call the
    /// console's frame functions.
    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let _ = draw;
        Err(Error::Unsupported)
    }

    /// Puts the drawn frame on screen. What the next [`Console::frame_draw`] finds in the
    /// pixels is not defined.
    fn frame_present(&self) -> Result<()> {
        Err(Error::Unsupported)
    }

    /// Waits for the next vertical blank.
    fn frame_wait_vblank(&self) -> Result<()> {
        Err(Error::Unsupported)
    }

    // Sound.

    /// Opens the one sound stream. The console answers with the rate and channels it will
    /// play, which may not be the ones asked for; the program converts.
    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        let _ = (rate, channels);
        Err(Error::Unsupported)
    }

    /// Queues samples to play; the samples taken, fewer than given when the stream is full.
    /// It never waits.
    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        let _ = samples;
        Err(Error::Unsupported)
    }

    /// The samples queued and not yet played.
    fn sound_queued(&self) -> Result<usize> {
        Err(Error::Unsupported)
    }

    /// Closes the stream and drops what is queued.
    fn sound_close(&self) -> Result<()> {
        Err(Error::Unsupported)
    }

    // Input.

    /// What the controller in `port` has: [`Error::NotFound`] for a port the console lacks,
    /// [`Error::NotConnected`] for an empty one.
    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        let _ = port;
        Err(Error::Unsupported)
    }

    /// The controller in `port` now, with the errors of [`Console::pad_info`].
    fn pad_read(&self, port: u32) -> Result<PadState> {
        let _ = port;
        Err(Error::Unsupported)
    }

    // The log.

    /// Writes one line to the log.
    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        let _ = (level, text);
        Err(Error::Unsupported)
    }
}

/// A console that has nothing: every call but [`Console::info`] is [`Error::Unsupported`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Bare;

impl Console for Bare {
    fn info(&self) -> Info {
        Info::named("bare")
    }
}

/// The bytes of a line [`Log`] holds before it writes the line out in pieces.
const LINE_MAX: usize = 120;

/// The log of a console as a `core::fmt::Write`, for `write!` without an allocator. Text is
/// gathered into lines: a line goes to the console at each `\n`, when it is [`LINE_MAX`] bytes
/// long, and when the `Log` is dropped.
pub struct Log<'a> {
    console: &'a dyn Console,
    level: LogLevel,
    line: [u8; LINE_MAX],
    len: usize,
}

impl<'a> Log<'a> {
    /// The console's log at this level.
    pub fn new(console: &'a dyn Console, level: LogLevel) -> Log<'a> {
        Log { console, level, line: [0; LINE_MAX], len: 0 }
    }

    /// Writes the gathered line out, if there is one.
    pub fn flush(&mut self) -> Result<()> {
        let len = core::mem::take(&mut self.len);
        if len == 0 {
            return Ok(());
        }
        // Only whole characters go into the line, so it is always text.
        self.console.log(self.level, core::str::from_utf8(&self.line[..len]).unwrap_or(""))
    }
}

impl core::fmt::Write for Log<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for ch in text.chars() {
            if ch == '\n' || self.len + ch.len_utf8() > LINE_MAX {
                self.flush().map_err(|_| core::fmt::Error)?;
            }
            if ch != '\n' {
                self.len += ch.encode_utf8(&mut self.line[self.len..]).len();
            }
        }
        Ok(())
    }
}

impl Drop for Log<'_> {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}
