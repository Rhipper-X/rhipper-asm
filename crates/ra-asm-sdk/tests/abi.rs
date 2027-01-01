//! The host console through the C ABI: the exported functions called as C would call them, and
//! the trait again over the installed table. One table is installed for the whole program, so
//! the tests here take turns.

#![cfg(feature = "std")]

mod common;

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

use common::Temp;
use ra_asm_sdk::abi::{
    self, Installed, Vtable, ra_sdk_clock_us, ra_sdk_device, ra_sdk_dir_close, ra_sdk_dir_open, ra_sdk_dir_read, ra_sdk_event_create,
    ra_sdk_event_destroy, ra_sdk_event_reset, ra_sdk_event_set, ra_sdk_event_wait, ra_sdk_file_close, ra_sdk_file_open, ra_sdk_file_read,
    ra_sdk_file_remove, ra_sdk_file_seek, ra_sdk_file_size, ra_sdk_file_write, ra_sdk_frame_count, ra_sdk_frame_draw, ra_sdk_frame_info,
    ra_sdk_frame_present, ra_sdk_frame_set_mode, ra_sdk_frame_set_palette, ra_sdk_frame_wait_vblank, ra_sdk_heap, ra_sdk_info,
    ra_sdk_install, ra_sdk_log, ra_sdk_memory_region, ra_sdk_mutex_create, ra_sdk_mutex_destroy, ra_sdk_mutex_lock, ra_sdk_mutex_unlock,
    ra_sdk_pad_info, ra_sdk_pad_read, ra_sdk_sleep_us, ra_sdk_sound_close, ra_sdk_sound_open, ra_sdk_sound_push, ra_sdk_sound_queued,
    ra_sdk_thread_current, ra_sdk_thread_join, ra_sdk_thread_spawn, ra_sdk_thread_yield,
};
use ra_asm_sdk::host::Host;
use ra_asm_sdk::{
    Console, Device, DeviceKind, DirEntry, Error, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, PadInfo, PadState, PixelFormat,
    Region, SoundFormat, button, caps, event, open,
};

const OK: i32 = 0;
const UNSUPPORTED: i32 = Error::Unsupported.code();
const NOT_INSTALLED: i32 = Error::NotInstalled.code();
const INVALID: i32 = Error::InvalidArgument.code();

/// The turn of one test at the installed table.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Installs a host for the rest of the program, as a console's start-up code would.
fn install(host: Host) -> &'static Host {
    let host: &'static Host = Box::leak(Box::new(host));
    abi::install(Box::leak(Box::new(Vtable::of(host)))).unwrap();
    host
}

extern "C" fn entry(arg: usize) {
    common::worker(&Installed, arg);
}

#[test]
fn the_trait_over_the_installed_table() {
    let _turn = turn();
    let temp = Temp::new("abi-trait");
    let host = install(common::host(&temp));
    common::exercise(&Installed, host);
    common::threads(&Installed, entry);
}

#[test]
fn nothing_installed() {
    let _turn = turn();
    abi::uninstall();
    let mut word = 0;
    let mut info = Info::named("");
    // SAFETY: every pointer is to a live local or a literal that ends in a zero byte.
    unsafe {
        assert_eq!(ra_sdk_info(&raw mut info), NOT_INSTALLED);
        assert_eq!(ra_sdk_clock_us(&raw mut word), NOT_INSTALLED);
        assert_eq!(ra_sdk_thread_yield(), NOT_INSTALLED);
        assert_eq!(ra_sdk_file_remove(c"disc:/hello.txt".as_ptr()), NOT_INSTALLED);
        assert_eq!(ra_sdk_frame_present(), NOT_INSTALLED);
        assert_eq!(ra_sdk_sound_close(), NOT_INSTALLED);
        assert_eq!(ra_sdk_log(2, c"hello".as_ptr()), NOT_INSTALLED);
    }
    assert_eq!(Installed.info().caps, 0);
    assert_eq!(Installed.clock_us(), Err(Error::NotInstalled));
    assert_eq!(Installed.pad_read(0), Err(Error::NotInstalled));
    assert_eq!(Installed.frame_draw(&mut |_| ()), Err(Error::NotInstalled));
}

#[test]
fn installing() {
    let _turn = turn();
    let wrong_version: &'static mut Vtable = Box::leak(Box::new(Vtable::empty(null_mut())));
    wrong_version.version += 1;
    let wrong_size: &'static mut Vtable = Box::leak(Box::new(Vtable::empty(null_mut())));
    wrong_size.size -= 8;
    let empty: &'static Vtable = Box::leak(Box::new(Vtable::empty(null_mut())));
    assert_eq!(empty.size as usize, size_of::<Vtable>());
    let mut word = 0;
    // SAFETY: each table lives for the program, and `word` is a live local.
    unsafe {
        assert_eq!(ra_sdk_install(wrong_version), INVALID);
        assert_eq!(ra_sdk_install(wrong_size), INVALID);
        assert_eq!(ra_sdk_install(empty), OK);
        assert_eq!(ra_sdk_clock_us(&raw mut word), UNSUPPORTED);
        assert_eq!(ra_sdk_install(null()), OK);
        assert_eq!(ra_sdk_clock_us(&raw mut word), NOT_INSTALLED);
    }
}

#[test]
fn a_table_of_null_slots_answers_unsupported() {
    let _turn = turn();
    abi::install(Box::leak(Box::new(Vtable::empty(null_mut())))).unwrap();
    common::absent(&Installed);
    absent_by_the_exports();
}

#[test]
fn a_console_without_capabilities_answers_unsupported() {
    let _turn = turn();
    install(Host::new().without(u32::MAX));
    common::absent(&Installed);
    let mut info = Info::named("");
    // SAFETY: `info` is a live local.
    assert_eq!(unsafe { ra_sdk_info(&raw mut info) }, OK);
    assert_eq!((info.name(), info.caps), ("host", 0));
    absent_by_the_exports();
}

unsafe extern "C" fn never_draw(_: *mut u8, _: usize, _: *mut c_void) {
    panic!("a console without a frame has nothing to draw into");
}

extern "C" fn never_run(_: usize) {}

/// Every exported function but `ra_sdk_info` and `ra_sdk_install`, over a console that has
/// nothing.
fn absent_by_the_exports() {
    let mut word = 0u64;
    let mut size = 0usize;
    let mut handle = 0u32;
    let mut buf = [0u8; 4];
    let path = c"disc:/hello.txt".as_ptr();
    // SAFETY: every pointer is to a live local or a literal that ends in a zero byte, and every
    // length is the buffer's own.
    unsafe {
        assert_eq!(ra_sdk_memory_region(0, &mut MemoryRegion::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_heap(&mut Region::default()), UNSUPPORTED);

        assert_eq!(ra_sdk_clock_us(&raw mut word), UNSUPPORTED);
        assert_eq!(ra_sdk_sleep_us(1), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_count(&raw mut word), UNSUPPORTED);

        assert_eq!(ra_sdk_thread_spawn(Some(never_run), 0, 0, &raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_thread_current(&raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_thread_yield(), UNSUPPORTED);
        assert_eq!(ra_sdk_thread_join(1), UNSUPPORTED);
        assert_eq!(ra_sdk_mutex_create(&raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_mutex_lock(1), UNSUPPORTED);
        assert_eq!(ra_sdk_mutex_unlock(1), UNSUPPORTED);
        assert_eq!(ra_sdk_mutex_destroy(1), UNSUPPORTED);
        assert_eq!(ra_sdk_event_create(0, &raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_event_set(1), UNSUPPORTED);
        assert_eq!(ra_sdk_event_reset(1), UNSUPPORTED);
        assert_eq!(ra_sdk_event_wait(1, 0), UNSUPPORTED);
        assert_eq!(ra_sdk_event_destroy(1), UNSUPPORTED);

        assert_eq!(ra_sdk_device(0, &mut Device::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_file_open(path, open::READ, &raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_file_read(1, buf.as_mut_ptr(), buf.len(), &raw mut size), UNSUPPORTED);
        assert_eq!(ra_sdk_file_write(1, buf.as_ptr(), buf.len(), &raw mut size), UNSUPPORTED);
        assert_eq!(ra_sdk_file_seek(1, 0, 0, &raw mut word), UNSUPPORTED);
        assert_eq!(ra_sdk_file_size(1, &raw mut word), UNSUPPORTED);
        assert_eq!(ra_sdk_file_close(1), UNSUPPORTED);
        assert_eq!(ra_sdk_file_remove(path), UNSUPPORTED);
        assert_eq!(ra_sdk_dir_open(path, &raw mut handle), UNSUPPORTED);
        assert_eq!(ra_sdk_dir_read(1, &mut DirEntry::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_dir_close(1), UNSUPPORTED);

        assert_eq!(ra_sdk_frame_info(&mut FrameInfo::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_set_mode(320, 240, 0, &mut FrameInfo::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_set_palette([0u32; 2].as_ptr(), 2), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_draw(Some(never_draw), null_mut()), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_present(), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_wait_vblank(), UNSUPPORTED);

        assert_eq!(ra_sdk_sound_open(44_100, 2, &mut SoundFormat::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_sound_push([0i16; 2].as_ptr(), 2, &raw mut size), UNSUPPORTED);
        assert_eq!(ra_sdk_sound_queued(&raw mut size), UNSUPPORTED);
        assert_eq!(ra_sdk_sound_close(), UNSUPPORTED);

        assert_eq!(ra_sdk_pad_info(0, &mut PadInfo::default()), UNSUPPORTED);
        assert_eq!(ra_sdk_pad_read(0, &mut PadState::default()), UNSUPPORTED);

        assert_eq!(ra_sdk_log(2, c"hello".as_ptr()), UNSUPPORTED);
    }
}

/// What `draw_pixels` is handed through `user`.
struct Brush {
    value: u8,
    seen: usize,
}

unsafe extern "C" fn draw_pixels(pixels: *mut u8, len: usize, user: *mut c_void) {
    // SAFETY: `user` is the `Brush` the test passed, and the pixels are `len` live bytes.
    let (brush, pixels) = unsafe { (&mut *user.cast::<Brush>(), std::slice::from_raw_parts_mut(pixels, len)) };
    brush.seen = len;
    pixels.fill(brush.value);
}

static RAN: Mutex<Vec<usize>> = Mutex::new(Vec::new());

extern "C" fn record(arg: usize) {
    RAN.lock().unwrap().push(arg);
}

#[test]
fn the_console_and_its_memory_and_time_by_the_exports() {
    let _turn = turn();
    let temp = Temp::new("abi-core");
    install(common::host(&temp));
    let mut info = Info::named("");
    let mut region = MemoryRegion::default();
    let mut heap = Region::default();
    let (mut now, mut later, mut frames) = (9u64, 0u64, 9u64);
    // SAFETY: every pointer is to a live local; the null ones are there to be refused.
    unsafe {
        assert_eq!(ra_sdk_info(&raw mut info), OK);
        assert_eq!(ra_sdk_info(null_mut()), INVALID);

        assert_eq!(ra_sdk_memory_region(0, &raw mut region), OK);
        assert_eq!(ra_sdk_memory_region(1, &raw mut region), Error::NotFound.code());
        assert_eq!(ra_sdk_memory_region(0, null_mut()), INVALID);
        assert_eq!(ra_sdk_heap(&raw mut heap), OK);
        assert_eq!(ra_sdk_heap(null_mut()), INVALID);

        assert_eq!(ra_sdk_clock_us(&raw mut now), OK);
        assert_eq!(ra_sdk_sleep_us(40), OK);
        assert_eq!(ra_sdk_clock_us(&raw mut later), OK);
        assert_eq!(ra_sdk_clock_us(null_mut()), INVALID);
        assert_eq!(ra_sdk_frame_count(&raw mut frames), OK);
        assert_eq!(ra_sdk_frame_count(null_mut()), INVALID);
    }
    assert_eq!(info.name(), "test");
    assert!(info.has(caps::MEMORY | caps::CLOCK | caps::THREADS | caps::SOUND));
    assert_eq!((info.pad_ports, info.ram_bytes), (4, common::RAM as u64));
    assert_eq!((region.kind, region.region.len), (MemoryKind::MAIN, common::RAM));
    assert_eq!(heap, region.region);
    assert_eq!((now, later, frames), (0, 40, 0));
}

#[test]
fn threads_by_the_exports() {
    let _turn = turn();
    install(Host::new().manual_clock());
    let (mut thread, mut current, mut mutex, mut event) = (0u32, 9u32, 0u32, 0u32);
    // SAFETY: every pointer is to a live local; the null ones are there to be refused.
    unsafe {
        assert_eq!(ra_sdk_thread_current(&raw mut current), OK);
        assert_eq!(ra_sdk_thread_yield(), OK);
        assert_eq!(ra_sdk_thread_spawn(None, 0, 0, &raw mut thread), INVALID);
        assert_eq!(ra_sdk_thread_spawn(Some(record), 7, 0, null_mut()), INVALID);
        assert_eq!(ra_sdk_thread_spawn(Some(record), 7, 0, &raw mut thread), OK);
        assert_eq!(ra_sdk_thread_join(thread), OK);
        assert_eq!(ra_sdk_thread_join(thread), Error::BadHandle.code());

        assert_eq!(ra_sdk_mutex_create(&raw mut mutex), OK);
        assert_eq!(ra_sdk_mutex_lock(mutex), OK);
        assert_eq!(ra_sdk_mutex_destroy(mutex), Error::Busy.code());
        assert_eq!(ra_sdk_mutex_unlock(mutex), OK);
        assert_eq!(ra_sdk_mutex_unlock(mutex), INVALID);
        assert_eq!(ra_sdk_mutex_destroy(mutex), OK);
        assert_eq!(ra_sdk_mutex_lock(mutex), Error::BadHandle.code());

        assert_eq!(ra_sdk_event_create(event::MANUAL | event::SET, &raw mut event), OK);
        assert_eq!(ra_sdk_event_wait(event, 0), OK);
        assert_eq!(ra_sdk_event_reset(event), OK);
        assert_eq!(ra_sdk_event_wait(event, 30), Error::TimedOut.code());
        assert_eq!(ra_sdk_event_set(event), OK);
        assert_eq!(ra_sdk_event_wait(event, ra_asm_sdk::FOREVER), OK);
        assert_eq!(ra_sdk_event_destroy(event), OK);
        assert_eq!(ra_sdk_event_destroy(event), Error::BadHandle.code());
    }
    assert_eq!(current, 0);
    assert_ne!(thread, 0);
    assert_eq!(*RAN.lock().unwrap(), [7]);
}

#[test]
fn files_by_the_exports() {
    let _turn = turn();
    let temp = Temp::new("abi-files");
    install(common::host(&temp));
    let mut device = Device::default();
    let (mut file, mut dir) = (0u32, 0u32);
    let (mut count, mut at, mut size) = (0usize, 0u64, 0u64);
    let mut buf = [0u8; 16];
    let mut entry = DirEntry::default();
    let save = c"card:/save/b.bin".as_ptr();
    let not_text = c"card:/\xff".as_ptr();
    // SAFETY: every pointer is to a live local or a literal that ends in a zero byte, every
    // length is the buffer's own, and the null ones are there to be refused.
    unsafe {
        assert_eq!(ra_sdk_device(1, &raw mut device), OK);
        assert_eq!(ra_sdk_device(2, &raw mut device), Error::NotFound.code());

        assert_eq!(ra_sdk_file_open(null(), open::READ, &raw mut file), INVALID);
        assert_eq!(ra_sdk_file_open(save, open::READ, null_mut()), INVALID);
        assert_eq!(ra_sdk_file_open(not_text, open::READ, &raw mut file), INVALID);
        assert_eq!(ra_sdk_file_open(save, open::READ, &raw mut file), Error::NotFound.code());
        let mode = open::READ | open::WRITE | open::CREATE;
        assert_eq!(ra_sdk_file_open(save, mode, &raw mut file), OK);
        assert_eq!(ra_sdk_file_write(file, b"0123456789".as_ptr(), 10, &raw mut count), OK);
        assert_eq!(count, 10);
        assert_eq!(ra_sdk_file_write(file, null(), 10, &raw mut count), INVALID);
        assert_eq!(ra_sdk_file_write(file, null(), 0, &raw mut count), OK);
        assert_eq!(ra_sdk_file_size(file, &raw mut size), OK);
        assert_eq!(ra_sdk_file_seek(file, -4, 2, &raw mut at), OK);
        assert_eq!(ra_sdk_file_seek(file, 0, 3, &raw mut at), INVALID);
        assert_eq!(ra_sdk_file_read(file, buf.as_mut_ptr(), buf.len(), &raw mut count), OK);
        assert_eq!(ra_sdk_file_read(file, null_mut(), 4, &raw mut count), INVALID);
        assert_eq!(ra_sdk_file_read(file, buf.as_mut_ptr(), buf.len(), null_mut()), INVALID);
        assert_eq!(ra_sdk_file_close(file), OK);
        assert_eq!(ra_sdk_file_close(file), Error::BadHandle.code());

        assert_eq!(ra_sdk_dir_open(c"card:/save".as_ptr(), &raw mut dir), OK);
        assert_eq!(ra_sdk_dir_read(dir, null_mut()), INVALID);
        assert_eq!(ra_sdk_dir_read(dir, &raw mut entry), 1);
        assert_eq!(ra_sdk_dir_read(dir, &mut DirEntry::default()), 0);
        assert_eq!(ra_sdk_dir_close(dir), OK);
        assert_eq!(ra_sdk_dir_open(null(), &raw mut dir), INVALID);

        assert_eq!(ra_sdk_file_remove(save), OK);
        assert_eq!(ra_sdk_file_remove(save), Error::NotFound.code());
        assert_eq!(ra_sdk_file_remove(null()), INVALID);
        assert_eq!(ra_sdk_file_remove(c"disc:/hello.txt".as_ptr()), Error::ReadOnly.code());
    }
    assert_eq!((device.name(), device.kind), ("card", DeviceKind::CARD));
    assert_eq!((size, at, count), (10, 6, 4));
    assert_eq!(&buf[..4], b"6789");
    assert_eq!((entry.name(), entry.size, entry.is_directory()), ("b.bin", 10, false));
}

#[test]
fn the_frame_by_the_exports() {
    let _turn = turn();
    let temp = Temp::new("abi-frame");
    let host = install(common::host(&temp));
    let mut info = FrameInfo::default();
    let mut small = FrameInfo::default();
    let mut brush = Brush { value: 0x5a, seen: 0 };
    let user = (&raw mut brush).cast::<c_void>();
    let palette = [0x0011_2233u32, 0x0044_5566];
    let mut frames = 0;
    // SAFETY: every pointer is to a live local, `user` is the `Brush` that `draw_pixels` reads,
    // and the null ones are there to be refused.
    unsafe {
        assert_eq!(ra_sdk_frame_info(&raw mut info), OK);
        assert_eq!(ra_sdk_frame_info(null_mut()), INVALID);
        assert_eq!(ra_sdk_frame_set_mode(4, 2, PixelFormat::INDEXED8.0, &raw mut small), OK);
        assert_eq!(ra_sdk_frame_set_mode(4, 2, 77, &raw mut info), UNSUPPORTED);
        assert_eq!(ra_sdk_frame_set_palette(palette.as_ptr(), palette.len()), OK);
        assert_eq!(ra_sdk_frame_set_palette(null(), 2), INVALID);
        assert_eq!(ra_sdk_frame_draw(None, user), INVALID);
        assert_eq!(ra_sdk_frame_draw(Some(draw_pixels), user), OK);
        assert_eq!(ra_sdk_frame_present(), OK);
        assert_eq!(ra_sdk_frame_wait_vblank(), OK);
        assert_eq!(ra_sdk_frame_count(&raw mut frames), OK);
    }
    assert_eq!((info.width, info.height, info.format), (320, 240, PixelFormat::RGB565));
    assert_eq!((small.width, small.height, small.stride), (4, 2, 4));
    assert_eq!(brush.seen, 8);
    assert_eq!(host.presented(), [0x5a; 8]);
    assert_eq!(host.palette(), palette);
    assert_eq!(frames, 1);
}

#[test]
fn sound_input_and_the_log_by_the_exports() {
    let _turn = turn();
    let temp = Temp::new("abi-sound");
    let host = install(common::host(&temp));
    let pad = PadInfo { buttons: button::EAST | button::AUX_LEFT, axes: 0 };
    let held = PadState { buttons: button::EAST, rx: 100, ..PadState::default() };
    host.plug(2, pad);
    host.script(2, &[held]);

    let mut format = SoundFormat::default();
    let (mut taken, mut queued) = (0usize, 0usize);
    let samples = [10i16, -10, 20, -20];
    let mut info = PadInfo::default();
    let mut state = PadState::default();
    // SAFETY: every pointer is to a live local or a literal that ends in a zero byte, every
    // length is the buffer's own, and the null ones are there to be refused.
    unsafe {
        assert_eq!(ra_sdk_sound_push(samples.as_ptr(), 4, &raw mut taken), Error::BadHandle.code());
        assert_eq!(ra_sdk_sound_open(11_025, 1, null_mut()), INVALID);
        assert_eq!(ra_sdk_sound_open(11_025, 1, &raw mut format), OK);
        assert_eq!(ra_sdk_sound_open(11_025, 1, &mut SoundFormat::default()), Error::Busy.code());
        assert_eq!(ra_sdk_sound_push(null(), 4, &raw mut taken), INVALID);
        assert_eq!(ra_sdk_sound_push(samples.as_ptr(), 4, &raw mut taken), OK);
        assert_eq!(ra_sdk_sound_queued(&raw mut queued), OK);
        host.play(3);
        assert_eq!(ra_sdk_sound_close(), OK);
        assert_eq!(ra_sdk_sound_close(), Error::BadHandle.code());

        assert_eq!(ra_sdk_pad_info(2, &raw mut info), OK);
        assert_eq!(ra_sdk_pad_info(2, null_mut()), INVALID);
        assert_eq!(ra_sdk_pad_read(2, &raw mut state), OK);
        assert_eq!(ra_sdk_pad_read(0, &mut PadState::default()), Error::NotConnected.code());
        assert_eq!(ra_sdk_pad_read(9, &mut PadState::default()), Error::NotFound.code());

        assert_eq!(ra_sdk_log(0, c"it broke".as_ptr()), OK);
        assert_eq!(ra_sdk_log(99, c"detail".as_ptr()), OK);
        assert_eq!(ra_sdk_log(2, null()), INVALID);
        let not_text = c"\xff";
        assert_eq!(ra_sdk_log(2, not_text.as_ptr()), INVALID);
    }
    assert_eq!((format.rate, format.channels, format.capacity), (11_025, 1, 8));
    assert_eq!((taken, queued), (4, 4));
    assert_eq!(host.played(), [10, -10, 20]);
    assert_eq!((info, state), (pad, held));
    let logged = host.logged();
    assert_eq!(logged.len(), 2);
    assert_eq!(logged[0], (LogLevel::Error, String::from("it broke")));
    assert_eq!(logged[1], (LogLevel::Debug, String::from("detail")));
}
