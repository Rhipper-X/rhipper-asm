//! What both test programs run: one walk through each capability of a console, written against
//! the trait alone, so that the host is tried directly and again through the C table.

#![allow(dead_code, unreachable_pub)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use ra_asm_sdk::host::Host;
use ra_asm_sdk::{
    Console, DeviceKind, Dir, Error, Event, FOREVER, File, Log, LogLevel, MemoryKind, Mutex, PadInfo, PadState, PixelFormat, Thread,
    ThreadEntry, Whence, axis, button, caps, device, event, open, util,
};

/// The memory of the host the walks run on.
pub const RAM: usize = 1 << 20;

/// A directory of the test's own, removed when the test ends.
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new(name: &str) -> Temp {
        let path = std::env::temp_dir().join(format!("ra-asm-sdk-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Temp(path)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The host every walk expects: a manual clock, a megabyte, a read-only disc with one file on
/// it, a card with two directories, and a sound stream of eight samples.
pub fn host(temp: &Temp) -> Host {
    let disc = temp.0.join("disc");
    let card = temp.0.join("card");
    std::fs::create_dir_all(&disc).unwrap();
    std::fs::create_dir_all(card.join("save")).unwrap();
    std::fs::create_dir_all(card.join("long")).unwrap();
    std::fs::write(disc.join("hello.txt"), "hello, world").unwrap();
    std::fs::write(card.join("long").join("a".repeat(130)), "x").unwrap();
    std::fs::write(card.join("long").join("b"), "yz").unwrap();
    Host::new().named("test").manual_clock().ram(RAM).sound_capacity(8).device("disc", DeviceKind::DISC, &disc, true).device(
        "card",
        DeviceKind::CARD,
        &card,
        false,
    )
}

/// Every walk but the threads, which need an entry function that can reach the console.
pub fn exercise(c: &dyn Console, host: &Host) {
    memory(c);
    time(c, host);
    files(c);
    frame(c, host);
    sound(c, host);
    input(c, host);
    log(c, host);
}

pub fn memory(c: &dyn Console) {
    let info = c.info();
    assert_eq!(info.name(), "test");
    assert!(info.has(caps::MEMORY | caps::FILES | caps::KERNEL));
    assert_eq!(info.has(caps::BIG_ENDIAN), cfg!(target_endian = "big"));
    assert_eq!(info.ram_bytes, RAM as u64);

    let main = c.memory_region(0).unwrap();
    assert_eq!(main.kind, MemoryKind::MAIN);
    assert_eq!(main.region.len, RAM);
    assert_ne!(main.region.base, 0);
    assert_eq!(c.memory_region(1), Err(Error::NotFound));
    assert_eq!(c.heap().unwrap(), main.region);
    assert_eq!(c.heap().unwrap(), main.region);
}

pub fn time(c: &dyn Console, host: &Host) {
    let start = c.clock_us().unwrap();
    c.sleep_us(1500).unwrap();
    assert_eq!(c.clock_us().unwrap(), start + 1500);
    host.advance(10);
    assert_eq!(c.clock_us().unwrap(), start + 1510);

    let frames = c.frame_count().unwrap();
    c.frame_wait_vblank().unwrap();
    assert_eq!(c.frame_count().unwrap(), frames + 1);
    // One frame at 60 a second.
    assert_eq!(c.clock_us().unwrap(), start + 1510 + 16_666);
}

pub fn files(c: &dyn Console) {
    let disc = c.device(0).unwrap();
    assert_eq!(disc.name(), "disc");
    assert_eq!(disc.kind, DeviceKind::DISC);
    assert_eq!(disc.flags, device::PRESENT | device::READ_ONLY);
    let card = c.device(1).unwrap();
    assert_eq!((card.name(), card.kind, card.flags), ("card", DeviceKind::CARD, device::PRESENT));
    assert_eq!(c.device(2), Err(Error::NotFound));

    // Reading and seeking.
    let file = c.file_open("disc:/hello.txt", open::READ).unwrap();
    let mut buf = [0; 5];
    assert_eq!(c.file_read(file, &mut buf), Ok(5));
    assert_eq!(&buf, b"hello");
    assert_eq!(c.file_size(file), Ok(12));
    assert_eq!(c.file_seek(file, 7, Whence::Start), Ok(7));
    assert_eq!(c.file_read(file, &mut buf), Ok(5));
    assert_eq!(&buf, b"world");
    assert_eq!(c.file_read(file, &mut buf), Ok(0));
    assert_eq!(c.file_seek(file, -5, Whence::End), Ok(7));
    assert_eq!(c.file_seek(file, -7, Whence::Current), Ok(0));
    assert_eq!(c.file_seek(file, -1, Whence::Start), Err(Error::InvalidArgument));
    assert_eq!(c.file_close(file), Ok(()));
    assert_eq!(c.file_close(file), Err(Error::BadHandle));
    assert_eq!(c.file_read(file, &mut buf), Err(Error::BadHandle));
    assert_eq!(c.file_size(File(0)), Err(Error::BadHandle));

    // What a path and a mode can get wrong.
    assert_eq!(c.file_open("disc:/hello.txt", open::WRITE), Err(Error::ReadOnly));
    assert_eq!(c.file_remove("disc:/hello.txt"), Err(Error::ReadOnly));
    assert_eq!(c.file_open("disc:/missing", open::READ), Err(Error::NotFound));
    assert_eq!(c.file_open("card:/save/a.bin", open::READ), Err(Error::NotFound));
    assert_eq!(c.file_open("hello.txt", open::READ), Err(Error::InvalidArgument));
    assert_eq!(c.file_open("tape:/hello.txt", open::READ), Err(Error::NotFound));
    assert_eq!(c.file_open("card:/../disc/hello.txt", open::READ), Err(Error::InvalidArgument));
    assert_eq!(c.file_open("disc:/hello.txt", 0), Err(Error::InvalidArgument));
    assert_eq!(c.file_open("disc:/hello.txt", open::READ | 1 << 20), Err(Error::InvalidArgument));

    // Writing: create, append, truncate.
    let file = c.file_open("card:/save/a.bin", open::WRITE | open::CREATE).unwrap();
    assert_eq!(c.file_write(file, b"abcdef"), Ok(6));
    c.file_close(file).unwrap();
    let file = c.file_open("card:/save/a.bin", open::WRITE | open::APPEND).unwrap();
    assert_eq!(c.file_write(file, b"gh"), Ok(2));
    c.file_close(file).unwrap();
    assert_eq!(util::read_file(c, "card:/save/a.bin").unwrap(), b"abcdefgh");

    // Listing.
    let dir = c.dir_open("card:/").unwrap();
    let first = c.dir_read(dir).unwrap().unwrap();
    assert_eq!((first.name(), first.is_directory(), first.size), ("long", true, 0));
    let second = c.dir_read(dir).unwrap().unwrap();
    assert_eq!((second.name(), second.is_directory()), ("save", true));
    assert_eq!(c.dir_read(dir), Ok(None));
    assert_eq!(c.dir_close(dir), Ok(()));
    assert_eq!(c.dir_read(dir), Err(Error::BadHandle));
    assert_eq!(c.dir_close(Dir(77)), Err(Error::BadHandle));
    assert_eq!(c.dir_open("card:/nowhere").err(), Some(Error::NotFound));

    let saves = util::list_dir(c, "card:/save").unwrap();
    assert_eq!(saves.len(), 1);
    assert_eq!((saves[0].name(), saves[0].is_directory(), saves[0].size), ("a.bin", false, 8));

    // A name too long for an entry is an error of its own, and the listing goes on after it.
    let dir = c.dir_open("card:/long").unwrap();
    assert_eq!(c.dir_read(dir), Err(Error::TooLong));
    assert_eq!(c.dir_read(dir).unwrap().unwrap().name(), "b");
    assert_eq!(c.dir_read(dir), Ok(None));
    c.dir_close(dir).unwrap();
    let names: Vec<_> = util::list_dir(c, "card:/long").unwrap();
    assert_eq!(names.len(), 1);

    util::write_file(c, "card:/save/a.bin", b"new").unwrap();
    assert_eq!(util::read_file(c, "card:/save/a.bin").unwrap(), b"new");
    assert_eq!(c.file_remove("card:/save/a.bin"), Ok(()));
    assert_eq!(c.file_remove("card:/save/a.bin"), Err(Error::NotFound));
}

pub fn frame(c: &dyn Console, host: &Host) {
    let info = c.frame_info().unwrap();
    assert_eq!((info.width, info.height, info.stride), (320, 240, 640));
    assert_eq!((info.format, info.refresh_mhz), (PixelFormat::RGB565, 60_000));

    let mut seen = 0;
    c.frame_draw(&mut |pixels| {
        seen = pixels.len();
        pixels[0] = 0x12;
        pixels[1] = 0x34;
    })
    .unwrap();
    assert_eq!(seen, info.bytes());
    let before = host.presents();
    assert_ne!(host.presented().get(..2), Some(&[0x12, 0x34][..]));
    c.frame_present().unwrap();
    assert_eq!(host.presents(), before + 1);
    assert_eq!(host.presented()[..2], [0x12, 0x34]);

    let info = c.frame_set_mode(64, 32, PixelFormat::ARGB8888).unwrap();
    assert_eq!((info.width, info.height, info.stride), (64, 32, 256));
    assert_eq!(c.frame_info(), Ok(info));
    c.frame_draw(&mut |pixels| seen = pixels.len()).unwrap();
    assert_eq!(seen, 64 * 32 * 4);

    // A mode the console cannot have is refused, and the frame stays as it was.
    assert_eq!(c.frame_set_mode(0, 32, PixelFormat::RGB565), Err(Error::Unsupported));
    assert_eq!(c.frame_set_mode(64, 32, PixelFormat(99)), Err(Error::Unsupported));
    assert_eq!(c.frame_info(), Ok(info));

    assert_eq!(c.frame_set_palette(&[0]), Err(Error::InvalidArgument));
    c.frame_set_mode(8, 8, PixelFormat::INDEXED8).unwrap();
    c.frame_set_palette(&[0x00ff_0000, 0x0000_ff00]).unwrap();
    assert_eq!(host.palette(), [0x00ff_0000, 0x0000_ff00]);
    assert_eq!(c.frame_set_palette(&[0; 257]), Err(Error::InvalidArgument));

    c.frame_set_mode(320, 240, PixelFormat::RGB565).unwrap();
}

pub fn sound(c: &dyn Console, host: &Host) {
    assert_eq!(c.sound_push(&[1, 2]), Err(Error::BadHandle));
    assert_eq!(c.sound_queued(), Err(Error::BadHandle));
    assert_eq!(c.sound_open(0, 2).err(), Some(Error::InvalidArgument));
    assert_eq!(c.sound_open(22_050, 3).err(), Some(Error::InvalidArgument));

    let format = c.sound_open(22_050, 2).unwrap();
    assert_eq!((format.rate, format.channels, format.capacity), (22_050, 2, 8));
    assert_eq!(c.sound_open(22_050, 2).err(), Some(Error::Busy));

    let heard = host.played().len();
    // Half a moment is not taken, and a full stream takes nothing.
    assert_eq!(c.sound_push(&[1, 2, 3, 4, 5]), Ok(4));
    assert_eq!(c.sound_queued(), Ok(4));
    assert_eq!(c.sound_push(&[5, 6, 7, 8, 9, 10]), Ok(4));
    assert_eq!(c.sound_queued(), Ok(8));
    assert_eq!(c.sound_push(&[9, 10]), Ok(0));
    host.play(6);
    assert_eq!(c.sound_queued(), Ok(2));
    assert_eq!(host.played()[heard..], [1, 2, 3, 4, 5, 6]);

    assert_eq!(c.sound_close(), Ok(()));
    assert_eq!(c.sound_close(), Err(Error::BadHandle));
}

pub fn input(c: &dyn Console, host: &Host) {
    assert_eq!(c.info().pad_ports, 4);
    assert_eq!(c.pad_read(0), Err(Error::NotConnected));
    assert_eq!(c.pad_info(0), Err(Error::NotConnected));
    assert_eq!(c.pad_read(4), Err(Error::NotFound));
    assert_eq!(c.pad_info(4), Err(Error::NotFound));

    let pad = PadInfo { buttons: button::SOUTH | button::START | button::UP, axes: axis::LEFT_STICK };
    host.plug(1, pad);
    assert_eq!(c.pad_info(1), Ok(pad));
    assert_eq!(c.pad_read(1), Ok(PadState::default()));

    let first = PadState { buttons: button::SOUTH | button::UP, lx: -32768, ..PadState::default() };
    let second = PadState { buttons: button::START, ly: 32767, lt: 255, ..PadState::default() };
    host.script(1, &[first, second]);
    let state = c.pad_read(1).unwrap();
    assert_eq!(state, first);
    assert!(state.held(button::SOUTH | button::UP) && !state.held(button::START));
    assert_eq!(c.pad_read(1), Ok(second));
    // The script is over: the last state stays.
    assert_eq!(c.pad_read(1), Ok(second));

    host.unplug(1);
    assert_eq!(c.pad_read(1), Err(Error::NotConnected));
}

pub fn log(c: &dyn Console, host: &Host) {
    let before = host.logged().len();
    c.log(LogLevel::Info, "hello").unwrap();
    {
        let mut out = Log::new(c, LogLevel::Warn);
        write!(out, "n = {}\nsecond", 7).unwrap();
    }
    write!(Log::new(c, LogLevel::Debug), "{}", "é".repeat(100)).unwrap();
    let lines = host.logged();
    let lines: Vec<_> = lines[before..].iter().map(|(level, text)| (*level, text.as_str())).collect();
    let long = "é".repeat(60);
    assert_eq!(
        lines,
        [
            (LogLevel::Info, "hello"),
            (LogLevel::Warn, "n = 7"),
            (LogLevel::Warn, "second"),
            (LogLevel::Debug, long.as_str()),
            (LogLevel::Debug, &long[..80]),
        ]
    );
}

/// What the worker threads add up.
pub static SUM: AtomicU32 = AtomicU32::new(0);
/// How many workers found themselves to be the main thread, which none is.
pub static WRONG: AtomicU32 = AtomicU32::new(0);

/// What a worker thread does with the word it is started with: the handles of a mutex and an
/// event in its low bytes, and a number to add above them.
pub fn worker(c: &dyn Console, arg: usize) {
    let (mutex, go) = (Mutex(arg as u32 & 0xff), Event(arg as u32 >> 8 & 0xff));
    c.event_wait(go, FOREVER).unwrap();
    c.mutex_lock(mutex).unwrap();
    SUM.fetch_add(arg as u32 >> 16, Ordering::SeqCst);
    c.mutex_unlock(mutex).unwrap();
    if c.thread_current() == Ok(Thread::MAIN) {
        WRONG.fetch_add(1, Ordering::SeqCst);
    }
}

/// The walk through threads, a mutex and an event; `entry` must call [`worker`] on `c`.
pub fn threads(c: &dyn Console, entry: ThreadEntry) {
    assert!(c.info().has(caps::THREADS));
    assert_eq!(c.thread_current(), Ok(Thread::MAIN));
    assert_eq!(c.thread_yield(), Ok(()));

    let mutex = c.mutex_create().unwrap();
    let go = c.event_create(event::MANUAL).unwrap();
    assert!(mutex.0 < 256 && go.0 < 256);
    let arg = |add: usize| mutex.0 as usize | (go.0 as usize) << 8 | add << 16;

    // The workers wait for the event, then for the mutex, which the main thread holds.
    c.mutex_lock(mutex).unwrap();
    assert_eq!(c.mutex_destroy(mutex), Err(Error::Busy));
    let one = c.thread_spawn(entry, arg(1), 0).unwrap();
    let two = c.thread_spawn(entry, arg(2), 256 * 1024).unwrap();
    assert_ne!(one, two);
    assert_eq!(SUM.load(Ordering::SeqCst), 0);
    c.event_set(go).unwrap();
    c.mutex_unlock(mutex).unwrap();
    assert_eq!(c.thread_join(one), Ok(()));
    assert_eq!(c.thread_join(two), Ok(()));
    assert_eq!(SUM.load(Ordering::SeqCst), 3);
    assert_eq!(WRONG.load(Ordering::SeqCst), 0);
    assert_eq!(c.thread_join(one), Err(Error::BadHandle));
    assert_eq!(c.thread_join(Thread(99)), Err(Error::BadHandle));
    assert_eq!(c.thread_join(Thread::MAIN), Err(Error::BadHandle));

    assert_eq!(c.mutex_unlock(mutex), Err(Error::InvalidArgument));
    assert_eq!(c.mutex_destroy(mutex), Ok(()));
    assert_eq!(c.mutex_lock(mutex), Err(Error::BadHandle));

    // A manual event stays set for every wait until it is reset.
    assert_eq!(c.event_wait(go, 0), Ok(()));
    assert_eq!(c.event_wait(go, 0), Ok(()));
    c.event_reset(go).unwrap();
    assert_eq!(c.event_wait(go, 0), Err(Error::TimedOut));
    c.event_destroy(go).unwrap();
    assert_eq!(c.event_set(go), Err(Error::BadHandle));

    // The other kind is taken by one wait; a wait that times out costs its whole timeout.
    assert_eq!(c.event_create(1 << 9).err(), Some(Error::InvalidArgument));
    let once = c.event_create(event::SET).unwrap();
    assert_eq!(c.event_wait(once, FOREVER), Ok(()));
    let before = c.clock_us().unwrap();
    assert_eq!(c.event_wait(once, 250), Err(Error::TimedOut));
    assert_eq!(c.clock_us().unwrap(), before + 250);
    c.event_set(once).unwrap();
    assert_eq!(c.event_wait(once, 250), Ok(()));
    assert_eq!(c.event_destroy(once), Ok(()));
    assert_eq!(c.event_wait(once, 0), Err(Error::BadHandle));
}

/// Every call of a console that has nothing is [`Error::Unsupported`].
pub fn absent(c: &dyn Console) {
    extern "C" fn never(_: usize) {}
    let no = Error::Unsupported;
    assert_eq!(c.info().caps, 0);

    assert_eq!(c.memory_region(0), Err(no));
    assert_eq!(c.heap(), Err(no));

    assert_eq!(c.clock_us(), Err(no));
    assert_eq!(c.sleep_us(1), Err(no));
    assert_eq!(c.frame_count(), Err(no));

    assert_eq!(c.thread_spawn(never, 0, 0), Err(no));
    assert_eq!(c.thread_current(), Err(no));
    assert_eq!(c.thread_yield(), Err(no));
    assert_eq!(c.thread_join(Thread(1)), Err(no));
    assert_eq!(c.mutex_create(), Err(no));
    assert_eq!(c.mutex_lock(Mutex(1)), Err(no));
    assert_eq!(c.mutex_unlock(Mutex(1)), Err(no));
    assert_eq!(c.mutex_destroy(Mutex(1)), Err(no));
    assert_eq!(c.event_create(0), Err(no));
    assert_eq!(c.event_set(Event(1)), Err(no));
    assert_eq!(c.event_reset(Event(1)), Err(no));
    assert_eq!(c.event_wait(Event(1), 0), Err(no));
    assert_eq!(c.event_destroy(Event(1)), Err(no));

    assert_eq!(c.device(0), Err(no));
    assert_eq!(c.file_open("disc:/hello.txt", open::READ), Err(no));
    assert_eq!(c.file_read(File(1), &mut [0; 4]), Err(no));
    assert_eq!(c.file_write(File(1), &[0; 4]), Err(no));
    assert_eq!(c.file_seek(File(1), 0, Whence::Start), Err(no));
    assert_eq!(c.file_size(File(1)), Err(no));
    assert_eq!(c.file_close(File(1)), Err(no));
    assert_eq!(c.file_remove("disc:/hello.txt"), Err(no));
    assert_eq!(c.dir_open("disc:/"), Err(no));
    assert_eq!(c.dir_read(Dir(1)), Err(no));
    assert_eq!(c.dir_close(Dir(1)), Err(no));
    assert_eq!(util::read_file(c, "disc:/hello.txt"), Err(no));
    assert_eq!(util::write_file(c, "disc:/hello.txt", b"x"), Err(no));
    assert_eq!(util::list_dir(c, "disc:/").err(), Some(no));

    assert_eq!(c.frame_info(), Err(no));
    assert_eq!(c.frame_set_mode(320, 240, PixelFormat::RGB565), Err(no));
    assert_eq!(c.frame_set_palette(&[0]), Err(no));
    let mut drawn = false;
    assert_eq!(c.frame_draw(&mut |_| drawn = true), Err(no));
    assert!(!drawn);
    assert_eq!(c.frame_present(), Err(no));
    assert_eq!(c.frame_wait_vblank(), Err(no));

    assert_eq!(c.sound_open(44_100, 2), Err(no));
    assert_eq!(c.sound_push(&[0; 2]), Err(no));
    assert_eq!(c.sound_queued(), Err(no));
    assert_eq!(c.sound_close(), Err(no));

    assert_eq!(c.pad_info(0), Err(no));
    assert_eq!(c.pad_read(0), Err(no));

    assert_eq!(c.log(LogLevel::Info, "hello"), Err(no));
    assert!(writeln!(Log::new(c, LogLevel::Info), "hello").is_err());
}
