//! The C ABI: a table of functions a console's SDK installs at start-up, and the `ra_sdk_*`
//! functions C programs call, which go through it. `include/ra_sdk.h` declares both, and the
//! crate's tests hold the header to [`EXPORTS`] and [`SLOTS`] by name and order.
//!
//! The table goes both ways. [`Vtable::of`] makes one from any [`Console`], so an SDK written in
//! Rust gets its C face for nothing; [`Installed`] is a [`Console`] over whatever table is
//! installed, so Rust code runs on an SDK written in C. A slot left null is a capability the
//! console does not have: the call returns [`Error::Unsupported`].
//!
//! Every function returns a status: zero or more for success, the negative of an [`Error`]
//! otherwise. Results come back through `out` pointers, which must not be null. All the `unsafe`
//! of the crate is here, where pointers from C are read and written.
//!
//! # Safety
//!
//! One contract covers every `unsafe` function and slot of this module: each pointer argument
//! is null or points to what the header says it does, a buffer with its length is that many
//! elements long, a `const char *` ends in a zero byte, and all of it stays valid until the
//! call returns.

#![allow(clippy::missing_safety_doc)]

use core::ffi::{CStr, c_char, c_void};
use core::sync::atomic::{AtomicPtr, Ordering};

use crate::console::Console;
use crate::types::{
    Device, Dir, DirEntry, Error, Event, File, FrameInfo, Info, LogLevel, MemoryRegion, Mutex, PadInfo, PadState, PixelFormat, Region,
    Result, SoundFormat, Thread, ThreadEntry, Whence, status,
};

/// The version of the table's layout; [`Vtable::version`] must be this.
pub const VERSION: u32 = 1;

/// What [`Vtable::frame_draw`] calls with the frame's pixels.
pub type DrawFn = unsafe extern "C" fn(pixels: *mut u8, len: usize, user: *mut c_void);

const INVALID: i32 = Error::InvalidArgument.code();

macro_rules! vtable {
    ($( $(#[$doc:meta])* $name:ident ( $($arg:ident : $ty:ty),* ); )*) => {
        /// The table a console installs. Every slot takes [`Vtable::ctx`] first.
        #[repr(C)]
        pub struct Vtable {
            /// The table's size in bytes.
            pub size: u32,
            /// [`VERSION`].
            pub version: u32,
            /// The console's own pointer, handed to every slot.
            pub ctx: *mut c_void,
            $(
                $(#[$doc])*
                pub $name: Option<unsafe extern "C" fn(ctx: *mut c_void $(, $arg: $ty)*) -> i32>,
            )*
        }

        /// The slots of [`Vtable`] after its three header fields, in order.
        pub const SLOTS: &[&str] = &[$(stringify!($name)),*];

        impl Vtable {
            /// A table with every slot null: a console with no capability.
            pub const fn empty(ctx: *mut c_void) -> Vtable {
                Vtable {
                    size: size_of::<Vtable>() as u32,
                    version: VERSION,
                    ctx,
                    $($name: None,)*
                }
            }
        }
    };
}

vtable! {
    /// [`Console::info`].
    info(out: *mut Info);
    /// [`Console::memory_region`].
    memory_region(index: u32, out: *mut MemoryRegion);
    /// [`Console::heap`].
    heap(out: *mut Region);
    /// [`Console::clock_us`].
    clock_us(out: *mut u64);
    /// [`Console::sleep_us`].
    sleep_us(us: u64);
    /// [`Console::frame_count`].
    frame_count(out: *mut u64);
    /// [`Console::thread_spawn`].
    thread_spawn(entry: Option<ThreadEntry>, arg: usize, stack: usize, out: *mut u32);
    /// [`Console::thread_current`].
    thread_current(out: *mut u32);
    /// [`Console::thread_yield`].
    thread_yield();
    /// [`Console::thread_join`].
    thread_join(thread: u32);
    /// [`Console::mutex_create`].
    mutex_create(out: *mut u32);
    /// [`Console::mutex_lock`].
    mutex_lock(mutex: u32);
    /// [`Console::mutex_unlock`].
    mutex_unlock(mutex: u32);
    /// [`Console::mutex_destroy`].
    mutex_destroy(mutex: u32);
    /// [`Console::event_create`].
    event_create(flags: u32, out: *mut u32);
    /// [`Console::event_set`].
    event_set(event: u32);
    /// [`Console::event_reset`].
    event_reset(event: u32);
    /// [`Console::event_wait`].
    event_wait(event: u32, timeout_us: u64);
    /// [`Console::event_destroy`].
    event_destroy(event: u32);
    /// [`Console::device`].
    device(index: u32, out: *mut Device);
    /// [`Console::file_open`]; the path is `len` bytes and has no zero byte after it.
    file_open(path: *const u8, len: usize, mode: u32, out: *mut u32);
    /// [`Console::file_read`].
    file_read(file: u32, buf: *mut u8, len: usize, out: *mut usize);
    /// [`Console::file_write`].
    file_write(file: u32, buf: *const u8, len: usize, out: *mut usize);
    /// [`Console::file_seek`].
    file_seek(file: u32, offset: i64, whence: u32, out: *mut u64);
    /// [`Console::file_size`].
    file_size(file: u32, out: *mut u64);
    /// [`Console::file_close`].
    file_close(file: u32);
    /// [`Console::file_remove`].
    file_remove(path: *const u8, len: usize);
    /// [`Console::dir_open`].
    dir_open(path: *const u8, len: usize, out: *mut u32);
    /// [`Console::dir_read`]: one with an entry written, zero after the last.
    dir_read(dir: u32, out: *mut DirEntry);
    /// [`Console::dir_close`].
    dir_close(dir: u32);
    /// [`Console::frame_info`].
    frame_info(out: *mut FrameInfo);
    /// [`Console::frame_set_mode`].
    frame_set_mode(width: u32, height: u32, format: u32, out: *mut FrameInfo);
    /// [`Console::frame_set_palette`].
    frame_set_palette(colors: *const u32, count: usize);
    /// [`Console::frame_draw`].
    frame_draw(draw: Option<DrawFn>, user: *mut c_void);
    /// [`Console::frame_present`].
    frame_present();
    /// [`Console::frame_wait_vblank`].
    frame_wait_vblank();
    /// [`Console::sound_open`].
    sound_open(rate: u32, channels: u32, out: *mut SoundFormat);
    /// [`Console::sound_push`].
    sound_push(samples: *const i16, count: usize, out: *mut usize);
    /// [`Console::sound_queued`].
    sound_queued(out: *mut usize);
    /// [`Console::sound_close`].
    sound_close();
    /// [`Console::pad_info`].
    pad_info(port: u32, out: *mut PadInfo);
    /// [`Console::pad_read`].
    pad_read(port: u32, out: *mut PadState);
    /// [`Console::log`]; the text is `len` bytes.
    log(level: u32, text: *const u8, len: usize);
}

// SAFETY: a table is only read once built, and its slots take calls from any thread by the
// header's contract; what `ctx` points to is the console's to guard.
unsafe impl Sync for Vtable {}

impl Vtable {
    /// The table of a console written in Rust, every slot filled. A capability the console
    /// lacks still answers [`Error::Unsupported`], from the trait's own bodies.
    pub const fn of<T: Console>(console: &'static T) -> Vtable {
        Vtable {
            size: size_of::<Vtable>() as u32,
            version: VERSION,
            ctx: core::ptr::from_ref(console).cast_mut().cast(),
            info: Some(thunk::info::<T>),
            memory_region: Some(thunk::memory_region::<T>),
            heap: Some(thunk::heap::<T>),
            clock_us: Some(thunk::clock_us::<T>),
            sleep_us: Some(thunk::sleep_us::<T>),
            frame_count: Some(thunk::frame_count::<T>),
            thread_spawn: Some(thunk::thread_spawn::<T>),
            thread_current: Some(thunk::thread_current::<T>),
            thread_yield: Some(thunk::thread_yield::<T>),
            thread_join: Some(thunk::thread_join::<T>),
            mutex_create: Some(thunk::mutex_create::<T>),
            mutex_lock: Some(thunk::mutex_lock::<T>),
            mutex_unlock: Some(thunk::mutex_unlock::<T>),
            mutex_destroy: Some(thunk::mutex_destroy::<T>),
            event_create: Some(thunk::event_create::<T>),
            event_set: Some(thunk::event_set::<T>),
            event_reset: Some(thunk::event_reset::<T>),
            event_wait: Some(thunk::event_wait::<T>),
            event_destroy: Some(thunk::event_destroy::<T>),
            device: Some(thunk::device::<T>),
            file_open: Some(thunk::file_open::<T>),
            file_read: Some(thunk::file_read::<T>),
            file_write: Some(thunk::file_write::<T>),
            file_seek: Some(thunk::file_seek::<T>),
            file_size: Some(thunk::file_size::<T>),
            file_close: Some(thunk::file_close::<T>),
            file_remove: Some(thunk::file_remove::<T>),
            dir_open: Some(thunk::dir_open::<T>),
            dir_read: Some(thunk::dir_read::<T>),
            dir_close: Some(thunk::dir_close::<T>),
            frame_info: Some(thunk::frame_info::<T>),
            frame_set_mode: Some(thunk::frame_set_mode::<T>),
            frame_set_palette: Some(thunk::frame_set_palette::<T>),
            frame_draw: Some(thunk::frame_draw::<T>),
            frame_present: Some(thunk::frame_present::<T>),
            frame_wait_vblank: Some(thunk::frame_wait_vblank::<T>),
            sound_open: Some(thunk::sound_open::<T>),
            sound_push: Some(thunk::sound_push::<T>),
            sound_queued: Some(thunk::sound_queued::<T>),
            sound_close: Some(thunk::sound_close::<T>),
            pad_info: Some(thunk::pad_info::<T>),
            pad_read: Some(thunk::pad_read::<T>),
            log: Some(thunk::log::<T>),
        }
    }
}

static INSTALLED: AtomicPtr<Vtable> = AtomicPtr::new(core::ptr::null_mut());

/// The table that is installed.
fn installed() -> Option<&'static Vtable> {
    // SAFETY: the pointer is null or the one `ra_sdk_install` took, which lives for the program.
    unsafe { INSTALLED.load(Ordering::Acquire).as_ref() }
}

/// Installs a console's table. It is [`Error::InvalidArgument`] when the table is of another
/// version or size.
pub fn install(vtable: &'static Vtable) -> Result<()> {
    if vtable.version != VERSION || vtable.size as usize != size_of::<Vtable>() {
        return Err(Error::InvalidArgument);
    }
    INSTALLED.store(core::ptr::from_ref(vtable).cast_mut(), Ordering::Release);
    Ok(())
}

/// Takes the installed table away; every call is [`Error::NotInstalled`] after it.
pub fn uninstall() {
    INSTALLED.store(core::ptr::null_mut(), Ordering::Release);
}

/// A byte slice from C: null is the empty slice when `len` is zero.
///
/// # Safety
/// The module's contract.
unsafe fn slice<'a, V>(ptr: *const V, len: usize) -> Result<&'a [V]> {
    if ptr.is_null() {
        return if len == 0 { Ok(&[]) } else { Err(Error::InvalidArgument) };
    }
    // SAFETY: not null, and `len` elements long by the module's contract.
    Ok(unsafe { core::slice::from_raw_parts(ptr, len) })
}

/// A buffer from C to fill.
///
/// # Safety
/// The module's contract.
unsafe fn slice_mut<'a, V>(ptr: *mut V, len: usize) -> Result<&'a mut [V]> {
    if ptr.is_null() {
        return if len == 0 { Ok(&mut []) } else { Err(Error::InvalidArgument) };
    }
    // SAFETY: not null, `len` elements long and the caller's alone by the module's contract.
    Ok(unsafe { core::slice::from_raw_parts_mut(ptr, len) })
}

/// Text from C by pointer and length.
///
/// # Safety
/// The module's contract.
unsafe fn text<'a>(ptr: *const u8, len: usize) -> Result<&'a str> {
    // SAFETY: the same pointer and length under the same contract.
    let bytes = unsafe { slice(ptr, len) }?;
    core::str::from_utf8(bytes).map_err(|_| Error::InvalidArgument)
}

/// A C string as a pointer and its length without the zero byte.
///
/// # Safety
/// The module's contract.
unsafe fn c_text(text: *const c_char) -> Option<(*const u8, usize)> {
    if text.is_null() {
        return None;
    }
    // SAFETY: not null, and it ends in a zero byte by the module's contract.
    let bytes = unsafe { CStr::from_ptr(text) }.to_bytes();
    Some((bytes.as_ptr(), bytes.len()))
}

fn done(result: Result<()>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error) => error.code(),
    }
}

/// The slots of a Rust console: each reads its arguments from C and calls the trait.
mod thunk {
    use super::{
        Console, Device, Dir, DirEntry, DrawFn, Event, File, FrameInfo, INVALID, Info, LogLevel, MemoryRegion, Mutex, PadInfo, PadState,
        PixelFormat, Region, SoundFormat, Thread, ThreadEntry, Whence, c_void, done, slice, slice_mut, text,
    };

    /// The console behind `ctx`.
    macro_rules! this {
        ($ctx:ident, $t:ty) => {
            // SAFETY: `Vtable::of` put a `&'static T` in `ctx`, and the table hands it back.
            unsafe { &*$ctx.cast::<$t>() }
        };
    }

    /// Writes a call's result through `out`, checked for null before the call is made.
    macro_rules! out {
        ($out:ident, $call:expr) => {{
            if $out.is_null() {
                return INVALID;
            }
            match $call {
                Ok(value) => {
                    // SAFETY: not null, and valid to write by the module's contract.
                    unsafe { $out.write(value) };
                    0
                }
                Err(error) => error.code(),
            }
        }};
    }

    /// An argument read from C, or the status of its error.
    macro_rules! arg {
        ($read:expr) => {
            // SAFETY: the pointer and length are the slot's own arguments, under its contract.
            match unsafe { $read } {
                Ok(value) => value,
                Err(error) => return error.code(),
            }
        };
    }

    pub(super) unsafe extern "C" fn info<T: Console>(ctx: *mut c_void, out: *mut Info) -> i32 {
        out!(out, Ok::<_, crate::Error>(this!(ctx, T).info()))
    }

    pub(super) unsafe extern "C" fn memory_region<T: Console>(ctx: *mut c_void, index: u32, out: *mut MemoryRegion) -> i32 {
        out!(out, this!(ctx, T).memory_region(index))
    }

    pub(super) unsafe extern "C" fn heap<T: Console>(ctx: *mut c_void, out: *mut Region) -> i32 {
        out!(out, this!(ctx, T).heap())
    }

    pub(super) unsafe extern "C" fn clock_us<T: Console>(ctx: *mut c_void, out: *mut u64) -> i32 {
        out!(out, this!(ctx, T).clock_us())
    }

    pub(super) unsafe extern "C" fn sleep_us<T: Console>(ctx: *mut c_void, us: u64) -> i32 {
        done(this!(ctx, T).sleep_us(us))
    }

    pub(super) unsafe extern "C" fn frame_count<T: Console>(ctx: *mut c_void, out: *mut u64) -> i32 {
        out!(out, this!(ctx, T).frame_count())
    }

    pub(super) unsafe extern "C" fn thread_spawn<T: Console>(
        ctx: *mut c_void,
        entry: Option<ThreadEntry>,
        arg: usize,
        stack: usize,
        out: *mut u32,
    ) -> i32 {
        let Some(entry) = entry else { return INVALID };
        out!(out, this!(ctx, T).thread_spawn(entry, arg, stack).map(|t| t.0))
    }

    pub(super) unsafe extern "C" fn thread_current<T: Console>(ctx: *mut c_void, out: *mut u32) -> i32 {
        out!(out, this!(ctx, T).thread_current().map(|t| t.0))
    }

    pub(super) unsafe extern "C" fn thread_yield<T: Console>(ctx: *mut c_void) -> i32 {
        done(this!(ctx, T).thread_yield())
    }

    pub(super) unsafe extern "C" fn thread_join<T: Console>(ctx: *mut c_void, thread: u32) -> i32 {
        done(this!(ctx, T).thread_join(Thread(thread)))
    }

    pub(super) unsafe extern "C" fn mutex_create<T: Console>(ctx: *mut c_void, out: *mut u32) -> i32 {
        out!(out, this!(ctx, T).mutex_create().map(|m| m.0))
    }

    pub(super) unsafe extern "C" fn mutex_lock<T: Console>(ctx: *mut c_void, mutex: u32) -> i32 {
        done(this!(ctx, T).mutex_lock(Mutex(mutex)))
    }

    pub(super) unsafe extern "C" fn mutex_unlock<T: Console>(ctx: *mut c_void, mutex: u32) -> i32 {
        done(this!(ctx, T).mutex_unlock(Mutex(mutex)))
    }

    pub(super) unsafe extern "C" fn mutex_destroy<T: Console>(ctx: *mut c_void, mutex: u32) -> i32 {
        done(this!(ctx, T).mutex_destroy(Mutex(mutex)))
    }

    pub(super) unsafe extern "C" fn event_create<T: Console>(ctx: *mut c_void, flags: u32, out: *mut u32) -> i32 {
        out!(out, this!(ctx, T).event_create(flags).map(|e| e.0))
    }

    pub(super) unsafe extern "C" fn event_set<T: Console>(ctx: *mut c_void, event: u32) -> i32 {
        done(this!(ctx, T).event_set(Event(event)))
    }

    pub(super) unsafe extern "C" fn event_reset<T: Console>(ctx: *mut c_void, event: u32) -> i32 {
        done(this!(ctx, T).event_reset(Event(event)))
    }

    pub(super) unsafe extern "C" fn event_wait<T: Console>(ctx: *mut c_void, event: u32, timeout_us: u64) -> i32 {
        done(this!(ctx, T).event_wait(Event(event), timeout_us))
    }

    pub(super) unsafe extern "C" fn event_destroy<T: Console>(ctx: *mut c_void, event: u32) -> i32 {
        done(this!(ctx, T).event_destroy(Event(event)))
    }

    pub(super) unsafe extern "C" fn device<T: Console>(ctx: *mut c_void, index: u32, out: *mut Device) -> i32 {
        out!(out, this!(ctx, T).device(index))
    }

    pub(super) unsafe extern "C" fn file_open<T: Console>(ctx: *mut c_void, path: *const u8, len: usize, mode: u32, out: *mut u32) -> i32 {
        let path = arg!(text(path, len));
        out!(out, this!(ctx, T).file_open(path, mode).map(|f| f.0))
    }

    pub(super) unsafe extern "C" fn file_read<T: Console>(ctx: *mut c_void, file: u32, buf: *mut u8, len: usize, out: *mut usize) -> i32 {
        let buf = arg!(slice_mut(buf, len));
        out!(out, this!(ctx, T).file_read(File(file), buf))
    }

    pub(super) unsafe extern "C" fn file_write<T: Console>(
        ctx: *mut c_void,
        file: u32,
        buf: *const u8,
        len: usize,
        out: *mut usize,
    ) -> i32 {
        let buf = arg!(slice(buf, len));
        out!(out, this!(ctx, T).file_write(File(file), buf))
    }

    pub(super) unsafe extern "C" fn file_seek<T: Console>(ctx: *mut c_void, file: u32, offset: i64, whence: u32, out: *mut u64) -> i32 {
        let Some(whence) = Whence::from_u32(whence) else { return INVALID };
        out!(out, this!(ctx, T).file_seek(File(file), offset, whence))
    }

    pub(super) unsafe extern "C" fn file_size<T: Console>(ctx: *mut c_void, file: u32, out: *mut u64) -> i32 {
        out!(out, this!(ctx, T).file_size(File(file)))
    }

    pub(super) unsafe extern "C" fn file_close<T: Console>(ctx: *mut c_void, file: u32) -> i32 {
        done(this!(ctx, T).file_close(File(file)))
    }

    pub(super) unsafe extern "C" fn file_remove<T: Console>(ctx: *mut c_void, path: *const u8, len: usize) -> i32 {
        let path = arg!(text(path, len));
        done(this!(ctx, T).file_remove(path))
    }

    pub(super) unsafe extern "C" fn dir_open<T: Console>(ctx: *mut c_void, path: *const u8, len: usize, out: *mut u32) -> i32 {
        let path = arg!(text(path, len));
        out!(out, this!(ctx, T).dir_open(path).map(|d| d.0))
    }

    pub(super) unsafe extern "C" fn dir_read<T: Console>(ctx: *mut c_void, dir: u32, out: *mut DirEntry) -> i32 {
        if out.is_null() {
            return INVALID;
        }
        match this!(ctx, T).dir_read(Dir(dir)) {
            Ok(Some(entry)) => {
                // SAFETY: not null, and valid to write by the module's contract.
                unsafe { out.write(entry) };
                1
            }
            Ok(None) => 0,
            Err(error) => error.code(),
        }
    }

    pub(super) unsafe extern "C" fn dir_close<T: Console>(ctx: *mut c_void, dir: u32) -> i32 {
        done(this!(ctx, T).dir_close(Dir(dir)))
    }

    pub(super) unsafe extern "C" fn frame_info<T: Console>(ctx: *mut c_void, out: *mut FrameInfo) -> i32 {
        out!(out, this!(ctx, T).frame_info())
    }

    pub(super) unsafe extern "C" fn frame_set_mode<T: Console>(
        ctx: *mut c_void,
        width: u32,
        height: u32,
        format: u32,
        out: *mut FrameInfo,
    ) -> i32 {
        out!(out, this!(ctx, T).frame_set_mode(width, height, PixelFormat(format)))
    }

    pub(super) unsafe extern "C" fn frame_set_palette<T: Console>(ctx: *mut c_void, colors: *const u32, count: usize) -> i32 {
        let colors = arg!(slice(colors, count));
        done(this!(ctx, T).frame_set_palette(colors))
    }

    pub(super) unsafe extern "C" fn frame_draw<T: Console>(ctx: *mut c_void, draw: Option<DrawFn>, user: *mut c_void) -> i32 {
        let Some(draw) = draw else { return INVALID };
        done(this!(ctx, T).frame_draw(&mut |pixels| {
            // SAFETY: the pixels are a live buffer of that length, which is all `draw` is promised.
            unsafe { draw(pixels.as_mut_ptr(), pixels.len(), user) }
        }))
    }

    pub(super) unsafe extern "C" fn frame_present<T: Console>(ctx: *mut c_void) -> i32 {
        done(this!(ctx, T).frame_present())
    }

    pub(super) unsafe extern "C" fn frame_wait_vblank<T: Console>(ctx: *mut c_void) -> i32 {
        done(this!(ctx, T).frame_wait_vblank())
    }

    pub(super) unsafe extern "C" fn sound_open<T: Console>(ctx: *mut c_void, rate: u32, channels: u32, out: *mut SoundFormat) -> i32 {
        out!(out, this!(ctx, T).sound_open(rate, channels))
    }

    pub(super) unsafe extern "C" fn sound_push<T: Console>(ctx: *mut c_void, samples: *const i16, count: usize, out: *mut usize) -> i32 {
        let samples = arg!(slice(samples, count));
        out!(out, this!(ctx, T).sound_push(samples))
    }

    pub(super) unsafe extern "C" fn sound_queued<T: Console>(ctx: *mut c_void, out: *mut usize) -> i32 {
        out!(out, this!(ctx, T).sound_queued())
    }

    pub(super) unsafe extern "C" fn sound_close<T: Console>(ctx: *mut c_void) -> i32 {
        done(this!(ctx, T).sound_close())
    }

    pub(super) unsafe extern "C" fn pad_info<T: Console>(ctx: *mut c_void, port: u32, out: *mut PadInfo) -> i32 {
        out!(out, this!(ctx, T).pad_info(port))
    }

    pub(super) unsafe extern "C" fn pad_read<T: Console>(ctx: *mut c_void, port: u32, out: *mut PadState) -> i32 {
        out!(out, this!(ctx, T).pad_read(port))
    }

    pub(super) unsafe extern "C" fn log<T: Console>(ctx: *mut c_void, level: u32, line: *const u8, len: usize) -> i32 {
        let line = arg!(text(line, len));
        done(this!(ctx, T).log(LogLevel::from_u32(level), line))
    }
}

/// Calls a slot of the installed table from an exported function, or returns the status of
/// there being no table or no slot.
macro_rules! dispatch {
    ($slot:ident ( $($arg:expr),* )) => {{
        let Some(vtable) = installed() else { return Error::NotInstalled.code() };
        let Some(slot) = vtable.$slot else { return Error::Unsupported.code() };
        // SAFETY: the arguments are the caller's, who keeps the module's contract; the slot asks
        // no more than that.
        unsafe { slot(vtable.ctx $(, $arg)*) }
    }};
}

/// The exported functions that hand their arguments to the slot of the same name unchanged,
/// and the list of every exported name.
macro_rules! forward {
    (
        also [$($extra:ident),* $(,)?];
        $( $(#[$doc:meta])* $name:ident => $slot:ident ( $($arg:ident : $ty:ty),* ); )*
    ) => {
        $(
            $(#[$doc])*
            #[unsafe(no_mangle)]
            pub unsafe extern "C" fn $name($($arg: $ty),*) -> i32 {
                dispatch!($slot($($arg),*))
            }
        )*

        /// Every function the crate exports to C, which is every function the header declares.
        pub const EXPORTS: &[&str] = &[$(stringify!($extra),)* $(stringify!($name)),*];

        const _: () = {
            $(let _ = $extra;)*
        };
    };
}

forward! {
    also [ra_sdk_install, ra_sdk_file_open, ra_sdk_file_remove, ra_sdk_dir_open, ra_sdk_log];

    /// What the console is.
    ra_sdk_info => info(out: *mut Info);
    /// Region `index` of the memory map.
    ra_sdk_memory_region => memory_region(index: u32, out: *mut MemoryRegion);
    /// The memory to give to an allocator.
    ra_sdk_heap => heap(out: *mut Region);
    /// Microseconds since the console started.
    ra_sdk_clock_us => clock_us(out: *mut u64);
    /// Gives up the processor for at least this long.
    ra_sdk_sleep_us => sleep_us(us: u64);
    /// The vertical blanks since the console started.
    ra_sdk_frame_count => frame_count(out: *mut u64);
    /// Starts a thread at `entry(arg)`.
    ra_sdk_thread_spawn => thread_spawn(entry: Option<ThreadEntry>, arg: usize, stack: usize, out: *mut u32);
    /// The thread that is calling.
    ra_sdk_thread_current => thread_current(out: *mut u32);
    /// Lets another thread run.
    ra_sdk_thread_yield => thread_yield();
    /// Waits for the thread to end.
    ra_sdk_thread_join => thread_join(thread: u32);
    /// Makes a mutex.
    ra_sdk_mutex_create => mutex_create(out: *mut u32);
    /// Takes the mutex.
    ra_sdk_mutex_lock => mutex_lock(mutex: u32);
    /// Gives the mutex back.
    ra_sdk_mutex_unlock => mutex_unlock(mutex: u32);
    /// Frees the mutex.
    ra_sdk_mutex_destroy => mutex_destroy(mutex: u32);
    /// Makes an event.
    ra_sdk_event_create => event_create(flags: u32, out: *mut u32);
    /// Sets the event.
    ra_sdk_event_set => event_set(event: u32);
    /// Clears the event.
    ra_sdk_event_reset => event_reset(event: u32);
    /// Waits for the event.
    ra_sdk_event_wait => event_wait(event: u32, timeout_us: u64);
    /// Frees the event.
    ra_sdk_event_destroy => event_destroy(event: u32);
    /// Device `index`.
    ra_sdk_device => device(index: u32, out: *mut Device);
    /// Reads from the file; the bytes read go to `out`.
    ra_sdk_file_read => file_read(file: u32, buf: *mut u8, len: usize, out: *mut usize);
    /// Writes to the file; the bytes written go to `out`.
    ra_sdk_file_write => file_write(file: u32, buf: *const u8, len: usize, out: *mut usize);
    /// Moves the file's position; the new position goes to `out`.
    ra_sdk_file_seek => file_seek(file: u32, offset: i64, whence: u32, out: *mut u64);
    /// The file's size.
    ra_sdk_file_size => file_size(file: u32, out: *mut u64);
    /// Closes the file.
    ra_sdk_file_close => file_close(file: u32);
    /// The directory's next entry: one with an entry written, zero after the last.
    ra_sdk_dir_read => dir_read(dir: u32, out: *mut DirEntry);
    /// Closes the directory.
    ra_sdk_dir_close => dir_close(dir: u32);
    /// The frame as it is now.
    ra_sdk_frame_info => frame_info(out: *mut FrameInfo);
    /// Asks for a frame of this size and format.
    ra_sdk_frame_set_mode => frame_set_mode(width: u32, height: u32, format: u32, out: *mut FrameInfo);
    /// Sets the palette of an indexed frame.
    ra_sdk_frame_set_palette => frame_set_palette(colors: *const u32, count: usize);
    /// Calls `draw` once with the pixels of the frame that is not on screen.
    ra_sdk_frame_draw => frame_draw(draw: Option<DrawFn>, user: *mut c_void);
    /// Puts the drawn frame on screen.
    ra_sdk_frame_present => frame_present();
    /// Waits for the next vertical blank.
    ra_sdk_frame_wait_vblank => frame_wait_vblank();
    /// Opens the sound stream.
    ra_sdk_sound_open => sound_open(rate: u32, channels: u32, out: *mut SoundFormat);
    /// Queues samples; the samples taken go to `out`.
    ra_sdk_sound_push => sound_push(samples: *const i16, count: usize, out: *mut usize);
    /// The samples queued and not yet played.
    ra_sdk_sound_queued => sound_queued(out: *mut usize);
    /// Closes the sound stream.
    ra_sdk_sound_close => sound_close();
    /// What the controller in `port` has.
    ra_sdk_pad_info => pad_info(port: u32, out: *mut PadInfo);
    /// The controller in `port` now.
    ra_sdk_pad_read => pad_read(port: u32, out: *mut PadState);
}

/// Installs a console's table, which must stay valid for the rest of the program; null takes
/// the installed one away.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_sdk_install(vtable: *const Vtable) -> i32 {
    // SAFETY: null or a table that lives for the program, by this function's contract.
    if let Some(vtable) = unsafe { vtable.as_ref() } {
        done(install(vtable))
    } else {
        uninstall();
        0
    }
}

/// Opens the file at a path that ends in a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_sdk_file_open(path: *const c_char, mode: u32, out: *mut u32) -> i32 {
    // SAFETY: the caller's pointer under the module's contract.
    let Some((path, len)) = (unsafe { c_text(path) }) else { return INVALID };
    dispatch!(file_open(path, len, mode, out))
}

/// Deletes the file at a path that ends in a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_sdk_file_remove(path: *const c_char) -> i32 {
    // SAFETY: the caller's pointer under the module's contract.
    let Some((path, len)) = (unsafe { c_text(path) }) else { return INVALID };
    dispatch!(file_remove(path, len))
}

/// Opens the directory at a path that ends in a zero byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_sdk_dir_open(path: *const c_char, out: *mut u32) -> i32 {
    // SAFETY: the caller's pointer under the module's contract.
    let Some((path, len)) = (unsafe { c_text(path) }) else { return INVALID };
    dispatch!(dir_open(path, len, out))
}

/// Writes one line, which ends in a zero byte, to the log.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ra_sdk_log(level: u32, text: *const c_char) -> i32 {
    // SAFETY: the caller's pointer under the module's contract.
    let Some((text, len)) = (unsafe { c_text(text) }) else { return INVALID };
    dispatch!(log(level, text, len))
}

/// The console behind the C ABI, as a [`Console`]: each call goes through the installed table,
/// and is [`Error::NotInstalled`] while there is none.
#[derive(Clone, Copy, Debug, Default)]
pub struct Installed;

/// Calls a slot of the installed table from [`Installed`]; the status when it is not an error.
macro_rules! slot {
    ($slot:ident ( $($arg:expr),* )) => {{
        let vtable = installed().ok_or(Error::NotInstalled)?;
        let slot = vtable.$slot.ok_or(Error::Unsupported)?;
        // SAFETY: every pointer handed over is to a live local or a live slice with its own
        // length, which is the module's contract.
        status(unsafe { slot(vtable.ctx $(, $arg)*) })?
    }};
}

/// What [`Installed::frame_draw`] hands the table: it calls the closure behind `user`.
unsafe extern "C" fn draw_closure(pixels: *mut u8, len: usize, user: *mut c_void) {
    // SAFETY: `user` is the `&mut &mut dyn FnMut` that `Installed::frame_draw` passed, alive for
    // the whole slot call.
    let draw = unsafe { &mut *user.cast::<&mut dyn FnMut(&mut [u8])>() };
    // SAFETY: the slot promises `len` live bytes that are ours alone until we return.
    if let Ok(pixels) = unsafe { slice_mut(pixels, len) } {
        draw(pixels);
    }
}

impl Console for Installed {
    fn info(&self) -> Info {
        let mut out = Info::named("none");
        let read = |out: &mut Info| -> Result<()> {
            slot!(info(out));
            Ok(())
        };
        match read(&mut out) {
            Ok(()) => out,
            Err(_) => Info::named("none"),
        }
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        let mut out = MemoryRegion::default();
        slot!(memory_region(index, &raw mut out));
        Ok(out)
    }

    fn heap(&self) -> Result<Region> {
        let mut out = Region::default();
        slot!(heap(&raw mut out));
        Ok(out)
    }

    fn clock_us(&self) -> Result<u64> {
        let mut out = 0;
        slot!(clock_us(&raw mut out));
        Ok(out)
    }

    fn sleep_us(&self, us: u64) -> Result<()> {
        slot!(sleep_us(us));
        Ok(())
    }

    fn frame_count(&self) -> Result<u64> {
        let mut out = 0;
        slot!(frame_count(&raw mut out));
        Ok(out)
    }

    fn thread_spawn(&self, entry: ThreadEntry, arg: usize, stack: usize) -> Result<Thread> {
        let mut out = 0;
        slot!(thread_spawn(Some(entry), arg, stack, &raw mut out));
        Ok(Thread(out))
    }

    fn thread_current(&self) -> Result<Thread> {
        let mut out = 0;
        slot!(thread_current(&raw mut out));
        Ok(Thread(out))
    }

    fn thread_yield(&self) -> Result<()> {
        slot!(thread_yield());
        Ok(())
    }

    fn thread_join(&self, thread: Thread) -> Result<()> {
        slot!(thread_join(thread.0));
        Ok(())
    }

    fn mutex_create(&self) -> Result<Mutex> {
        let mut out = 0;
        slot!(mutex_create(&raw mut out));
        Ok(Mutex(out))
    }

    fn mutex_lock(&self, mutex: Mutex) -> Result<()> {
        slot!(mutex_lock(mutex.0));
        Ok(())
    }

    fn mutex_unlock(&self, mutex: Mutex) -> Result<()> {
        slot!(mutex_unlock(mutex.0));
        Ok(())
    }

    fn mutex_destroy(&self, mutex: Mutex) -> Result<()> {
        slot!(mutex_destroy(mutex.0));
        Ok(())
    }

    fn event_create(&self, flags: u32) -> Result<Event> {
        let mut out = 0;
        slot!(event_create(flags, &raw mut out));
        Ok(Event(out))
    }

    fn event_set(&self, event: Event) -> Result<()> {
        slot!(event_set(event.0));
        Ok(())
    }

    fn event_reset(&self, event: Event) -> Result<()> {
        slot!(event_reset(event.0));
        Ok(())
    }

    fn event_wait(&self, event: Event, timeout_us: u64) -> Result<()> {
        slot!(event_wait(event.0, timeout_us));
        Ok(())
    }

    fn event_destroy(&self, event: Event) -> Result<()> {
        slot!(event_destroy(event.0));
        Ok(())
    }

    fn device(&self, index: u32) -> Result<Device> {
        let mut out = Device::default();
        slot!(device(index, &raw mut out));
        Ok(out)
    }

    fn file_open(&self, path: &str, mode: u32) -> Result<File> {
        let mut out = 0;
        slot!(file_open(path.as_ptr(), path.len(), mode, &raw mut out));
        Ok(File(out))
    }

    fn file_read(&self, file: File, buf: &mut [u8]) -> Result<usize> {
        let mut out = 0;
        slot!(file_read(file.0, buf.as_mut_ptr(), buf.len(), &raw mut out));
        Ok(out.min(buf.len()))
    }

    fn file_write(&self, file: File, buf: &[u8]) -> Result<usize> {
        let mut out = 0;
        slot!(file_write(file.0, buf.as_ptr(), buf.len(), &raw mut out));
        Ok(out.min(buf.len()))
    }

    fn file_seek(&self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        let mut out = 0;
        slot!(file_seek(file.0, offset, whence as u32, &raw mut out));
        Ok(out)
    }

    fn file_size(&self, file: File) -> Result<u64> {
        let mut out = 0;
        slot!(file_size(file.0, &raw mut out));
        Ok(out)
    }

    fn file_close(&self, file: File) -> Result<()> {
        slot!(file_close(file.0));
        Ok(())
    }

    fn file_remove(&self, path: &str) -> Result<()> {
        slot!(file_remove(path.as_ptr(), path.len()));
        Ok(())
    }

    fn dir_open(&self, path: &str) -> Result<Dir> {
        let mut out = 0;
        slot!(dir_open(path.as_ptr(), path.len(), &raw mut out));
        Ok(Dir(out))
    }

    fn dir_read(&self, dir: Dir) -> Result<Option<DirEntry>> {
        let mut out = DirEntry::default();
        let more = slot!(dir_read(dir.0, &raw mut out));
        Ok((more != 0).then_some(out))
    }

    fn dir_close(&self, dir: Dir) -> Result<()> {
        slot!(dir_close(dir.0));
        Ok(())
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        let mut out = FrameInfo::default();
        slot!(frame_info(&raw mut out));
        Ok(out)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        let mut out = FrameInfo::default();
        slot!(frame_set_mode(width, height, format.0, &raw mut out));
        Ok(out)
    }

    fn frame_set_palette(&self, colors: &[u32]) -> Result<()> {
        slot!(frame_set_palette(colors.as_ptr(), colors.len()));
        Ok(())
    }

    fn frame_draw(&self, mut draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        let user: *mut &mut dyn FnMut(&mut [u8]) = &raw mut draw;
        slot!(frame_draw(Some(draw_closure), user.cast()));
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        slot!(frame_present());
        Ok(())
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        slot!(frame_wait_vblank());
        Ok(())
    }

    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        let mut out = SoundFormat::default();
        slot!(sound_open(rate, channels, &raw mut out));
        Ok(out)
    }

    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        let mut out = 0;
        slot!(sound_push(samples.as_ptr(), samples.len(), &raw mut out));
        Ok(out.min(samples.len()))
    }

    fn sound_queued(&self) -> Result<usize> {
        let mut out = 0;
        slot!(sound_queued(&raw mut out));
        Ok(out)
    }

    fn sound_close(&self) -> Result<()> {
        slot!(sound_close());
        Ok(())
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        let mut out = PadInfo::default();
        slot!(pad_info(port, &raw mut out));
        Ok(out)
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        let mut out = PadState::default();
        slot!(pad_read(port, &raw mut out));
        Ok(out)
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        slot!(log(level as u32, text.as_ptr(), text.len()));
        Ok(())
    }
}
