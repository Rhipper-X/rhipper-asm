//! The console over a stand-in for the system: a small kernel of maps that answers the calls the
//! console makes, reads what their pointers point at, and keeps what it was asked.

extern crate std;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ffi::{CStr, c_char};
use std::string::{String, ToString};
use std::sync::Mutex as Lock;
use std::vec;
use std::vec::Vec;

use super::*;
use crate::call::Function;

/// What the stand-in keeps.
#[derive(Default)]
struct State {
    /// The name of every function called, in order.
    calls: Vec<&'static str>,
    next: u32,
    time: u64,
    blanks: u32,
    free: usize,
    blocks: HashMap<u32, Vec<u64>>,
    threads: HashMap<u32, usize>,
    semaphores: HashMap<u32, (u32, u32)>,
    flags: HashMap<u32, u32>,
    files: BTreeMap<String, Vec<u8>>,
    open: HashMap<u32, (String, usize, u32)>,
    dirs: HashMap<u32, VecDeque<(String, u64, bool)>>,
    out: [Vec<u8>; 3],
    vram: Vec<u32>,
    /// The frame buffers shown: address, width, format, sync.
    shown: Vec<[usize; 4]>,
    pad: (u32, u8, u8),
    channel: Option<(usize, usize)>,
    /// Whether the channel still plays, and the blocks it was handed.
    playing: bool,
    played: Vec<Vec<i16>>,
}

struct Fake(Lock<State>);

impl Fake {
    fn new() -> Self {
        Self(Lock::new(State { next: 0x100, free: 20 << 20, vram: vec![0; (2 << 20) / 4], ..State::default() }))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }
}

/// The text at an address.
fn text(at: usize) -> String {
    // SAFETY: the console hands the system text that ends in a zero byte.
    unsafe { CStr::from_ptr(at as *const c_char) }.to_str().unwrap().to_string()
}

fn failed(code: u32) -> i64 {
    i64::from(code)
}

impl System for Fake {
    #[allow(clippy::too_many_lines)]
    fn call(&self, function: &Function, a: &[usize]) -> i64 {
        let mut guard = self.state();
        let s = &mut *guard;
        s.calls.push(function.name);
        s.next += 1;
        let id = s.next;
        match function.name {
            "sceKernelGetThreadId" => 0x42,
            "sceKernelMaxFreeMemSize" => s.free as i64,
            "sceKernelAllocPartitionMemory" => {
                assert_eq!((a[0], a[2]), (2, 0));
                if a[3] > s.free {
                    return failed(error::BLOCK_ALLOC_FAILED);
                }
                assert!(text(a[1]).starts_with("ra_"));
                s.free -= a[3];
                s.blocks.insert(id, vec![0; a[3].div_ceil(8)]);
                i64::from(id)
            }
            "sceKernelGetBlockHeadAddr" => s.blocks[&(a[0] as u32)].as_ptr() as i64,
            "sceKernelGetSystemTimeWide" => s.time as i64,
            "sceKernelDelayThread" => {
                s.time += a[0] as u64;
                0
            }
            "sceDisplayGetVcount" => i64::from(s.blanks),
            "sceDisplayWaitVblankStart" => {
                s.blanks += 1;
                0
            }
            "sceKernelCreateThread" => {
                assert_eq!((text(a[0]).as_str(), a[2], a[4], a[5]), ("ra_thread", 32, 0x8000_0000, 0));
                s.threads.insert(id, a[1]);
                i64::from(id)
            }
            "sceKernelStartThread" => {
                let Some(entry) = s.threads.get(&(a[0] as u32)).copied() else { return failed(error::UNKNOWN_THREAD) };
                assert_eq!(a[1], 2 * size_of::<usize>());
                // The system copies the block, and the thread runs on its own stack; here it
                // runs at once, with the system free to be called from it.
                // SAFETY: the block is the two words the console handed over.
                let copy = unsafe { [(a[2] as *const usize).read(), (a[2] as *const usize).add(1).read()] };
                drop(guard);
                // SAFETY: the entry is the console's `thread_start`, which takes just this.
                let entry = unsafe { core::mem::transmute::<usize, unsafe extern "C" fn(usize, *const usize) -> i32>(entry) };
                // SAFETY: as above.
                assert_eq!(unsafe { entry(a[1], copy.as_ptr()) }, 0);
                0
            }
            "sceKernelWaitThreadEnd" | "sceKernelDeleteThread" => {
                if s.threads.contains_key(&(a[0] as u32)) {
                    if function.name == "sceKernelDeleteThread" {
                        s.threads.remove(&(a[0] as u32));
                    }
                    0
                } else {
                    failed(error::UNKNOWN_THREAD)
                }
            }
            "sceKernelCreateSema" => {
                s.semaphores.insert(id, (a[2] as u32, a[3] as u32));
                i64::from(id)
            }
            "sceKernelWaitSema" | "sceKernelPollSema" | "sceKernelSignalSema" | "sceKernelDeleteSema" => {
                let Some((count, most)) = s.semaphores.get_mut(&(a[0] as u32)) else { return failed(error::UNKNOWN_SEMAPHORE) };
                match function.name {
                    "sceKernelSignalSema" if *count + a[1] as u32 > *most => return failed(error::SEMAPHORE_OVERFLOW),
                    "sceKernelSignalSema" => *count += a[1] as u32,
                    "sceKernelDeleteSema" => drop(s.semaphores.remove(&(a[0] as u32))),
                    // A wait that would never end, in a test of one thread.
                    "sceKernelWaitSema" if *count < a[1] as u32 => return failed(error::WAIT_TIMEOUT),
                    _ if *count < a[1] as u32 => return failed(error::SEMAPHORE_ZERO),
                    _ => *count -= a[1] as u32,
                }
                0
            }
            "sceKernelCreateEventFlag" => {
                assert_eq!(a[1], 0x200);
                s.flags.insert(id, a[2] as u32);
                i64::from(id)
            }
            "sceKernelSetEventFlag"
            | "sceKernelClearEventFlag"
            | "sceKernelDeleteEventFlag"
            | "sceKernelWaitEventFlag"
            | "sceKernelPollEventFlag" => {
                let Some(bits) = s.flags.get_mut(&(a[0] as u32)) else { return failed(error::UNKNOWN_EVENT_FLAG) };
                match function.name {
                    "sceKernelSetEventFlag" => *bits |= a[1] as u32,
                    "sceKernelClearEventFlag" => *bits &= a[1] as u32,
                    "sceKernelDeleteEventFlag" => drop(s.flags.remove(&(a[0] as u32))),
                    _ if *bits & a[1] as u32 == a[1] as u32 => {
                        if a[2] & 0x20 != 0 {
                            *bits = 0;
                        }
                    }
                    "sceKernelPollEventFlag" => return failed(error::EVENT_FLAG_CONDITION),
                    _ => {
                        assert_ne!(a[4], 0, "a wait with no end, in a test of one thread");
                        // SAFETY: the timeout is the address of the console's microseconds.
                        s.time += u64::from(unsafe { (a[4] as *const u32).read() });
                        return failed(error::WAIT_TIMEOUT);
                    }
                }
                0
            }
            "sceIoOpen" => {
                let path = text(a[0]);
                assert_eq!(a[2], 0o777);
                if a[1] & io::O_CREAT as usize != 0 {
                    s.files.entry(path.clone()).or_default();
                }
                let Some(file) = s.files.get_mut(&path) else { return failed(error::NO_ENTRY) };
                if a[1] & io::O_TRUNC as usize != 0 {
                    file.clear();
                }
                s.open.insert(id, (path, 0, a[1] as u32));
                i64::from(id)
            }
            "sceIoWrite" if a[0] < 3 => {
                // SAFETY: the console hands the system a buffer of this many bytes.
                s.out[a[0]].extend_from_slice(unsafe { core::slice::from_raw_parts(a[1] as *const u8, a[2]) });
                a[2] as i64
            }
            "sceIoRead" | "sceIoWrite" | "sceIoLseek" | "sceIoClose" => {
                let Some((path, at, flags)) = s.open.get_mut(&(a[0] as u32)) else {
                    return i64::from(error::BAD_DESCRIPTOR as i32);
                };
                let file = s.files.get_mut(path).unwrap();
                match function.name {
                    "sceIoRead" => {
                        let count = a[2].min(file.len() - *at);
                        // SAFETY: the console hands the system a buffer of at least `a[2]` bytes.
                        unsafe { core::slice::from_raw_parts_mut(a[1] as *mut u8, count) }.copy_from_slice(&file[*at..*at + count]);
                        *at += count;
                        count as i64
                    }
                    "sceIoWrite" => {
                        if *flags & io::O_APPEND != 0 {
                            *at = file.len();
                        }
                        // SAFETY: as above.
                        let bytes = unsafe { core::slice::from_raw_parts(a[1] as *const u8, a[2]) };
                        file.resize(file.len().max(*at + bytes.len()), 0);
                        file[*at..*at + bytes.len()].copy_from_slice(bytes);
                        *at += bytes.len();
                        bytes.len() as i64
                    }
                    "sceIoLseek" => {
                        assert_eq!(a[1], 0, "the register a 64-bit argument skips");
                        let offset = (a[2] as u64 | (a[3] as u64) << 32) as i64;
                        let from = [0, *at as i64, file.len() as i64][a[4]];
                        if from + offset < 0 {
                            return i64::from(error::INVALID as i32);
                        }
                        *at = (from + offset) as usize;
                        *at as i64
                    }
                    _ => {
                        s.open.remove(&(a[0] as u32));
                        0
                    }
                }
            }
            "sceIoRemove" => s.files.remove(&text(a[0])).map_or(failed(error::NO_ENTRY), |_| 0),
            "sceIoDopen" => {
                let path = text(a[0]);
                if !s.files.keys().any(|name| name.starts_with(&path)) {
                    return failed(error::NO_DEVICE);
                }
                let mut entries = VecDeque::from([(".".to_string(), 0, true), ("..".to_string(), 0, true)]);
                for (name, bytes) in &s.files {
                    match name.strip_prefix(&path).map(|rest| rest.split_once('/')) {
                        Some(None) => entries.push_back((name[path.len()..].to_string(), bytes.len() as u64, false)),
                        Some(Some((directory, _))) if entries.iter().all(|entry| entry.0 != directory) => {
                            entries.push_back((directory.to_string(), 0x1234, true));
                        }
                        _ => {}
                    }
                }
                s.dirs.insert(id, entries);
                i64::from(id)
            }
            "sceIoDread" => {
                let Some(entries) = s.dirs.get_mut(&(a[0] as u32)) else { return failed(error::BAD_DESCRIPTOR) };
                let Some((name, size, directory)) = entries.pop_front() else { return 0 };
                // SAFETY: the console hands the system a whole entry to fill.
                let entry = unsafe { core::slice::from_raw_parts_mut(a[1] as *mut u8, io::DIRENT_SIZE) };
                entry[..4].copy_from_slice(&(if directory { 0x11ffu32 } else { 0x21ff }).to_le_bytes());
                entry[8..16].copy_from_slice(&size.to_le_bytes());
                entry[88..88 + name.len()].copy_from_slice(name.as_bytes());
                entry[88 + name.len()] = 0;
                1
            }
            "sceIoDclose" => s.dirs.remove(&(a[0] as u32)).map_or(failed(error::BAD_DESCRIPTOR), |_| 0),
            "sceGeEdramGetAddr" => s.vram.as_ptr() as i64,
            "sceDisplaySetMode" => {
                assert_eq!(a, [0, 480, 272]);
                0
            }
            "sceKernelDcacheWritebackRange" | "sceCtrlSetSamplingCycle" | "sceCtrlSetSamplingMode" | "sceKernelExitGame" => 0,
            "sceDisplaySetFrameBuf" => {
                s.shown.push([a[0], a[1], a[2], a[3]]);
                0
            }
            "sceCtrlPeekBufferPositive" => {
                assert_eq!(a[1], 1);
                // SAFETY: the console hands the system one sample to fill.
                let data = unsafe { core::slice::from_raw_parts_mut(a[0] as *mut u8, ctrl::DATA_SIZE) };
                data[4..8].copy_from_slice(&s.pad.0.to_le_bytes());
                (data[8], data[9]) = (s.pad.1, s.pad.2);
                1
            }
            "sceAudioChReserve" => {
                assert_eq!(a[0], 0xffff_ffff);
                if s.channel.is_some() {
                    return failed(audio::NO_CHANNELS);
                }
                s.channel = Some((a[1], if a[2] == 0 { 2 } else { 1 }));
                7
            }
            "sceAudioOutput" | "sceAudioGetChannelRestLen" | "sceAudioChRelease" => {
                let Some((moments, sides)) = s.channel.filter(|_| a[0] == 7) else { return failed(audio::INVALID_CHANNEL) };
                match function.name {
                    "sceAudioOutput" if s.playing => failed(audio::CHANNEL_BUSY),
                    "sceAudioOutput" => {
                        assert_eq!(a[1], 0x8000);
                        // SAFETY: the console hands the system a whole block.
                        s.played.push(unsafe { core::slice::from_raw_parts(a[2] as *const i16, moments * sides) }.to_vec());
                        s.playing = true;
                        moments as i64
                    }
                    "sceAudioGetChannelRestLen" => (if s.playing { moments } else { 0 }) as i64,
                    _ => {
                        s.channel = None;
                        0
                    }
                }
            }
            _ => failed(error::LIBRARY_NOT_FOUND),
        }
    }
}

fn psp() -> Psp<Fake> {
    // SAFETY: the stand-in answers with memory it owns and keeps.
    unsafe { Psp::new(Fake::new()) }
}

fn calls(psp: &Psp<Fake>) -> Vec<&'static str> {
    core::mem::take(&mut psp.system().state().calls)
}

#[test]
fn the_console_says_what_it_has() {
    let psp = psp();
    let info = psp.info();
    assert_eq!((info.name(), info.cpus, info.pad_ports, info.ram_bytes), ("psp", 1, 1, 32 << 20));
    assert!(info.has(caps::MEMORY | caps::CLOCK | caps::SLEEP | caps::THREADS | caps::FILES | caps::KERNEL));
    assert!(info.has(caps::FRAME | caps::VBLANK | caps::PALETTE | caps::SOUND | caps::INPUT | caps::LOG));
    assert!(!info.has(caps::PREEMPTIVE) && !info.has(caps::BIG_ENDIAN));
    let regions: Vec<_> = (0..4).map(|n| psp.memory_region(n).map(|r| (r.region.base, r.region.len, r.kind))).collect();
    assert_eq!(regions[0], Ok((0x0880_0000, 24 << 20, MemoryKind::MAIN)));
    assert_eq!(regions[1], Ok((0x0400_0000, 2 << 20, MemoryKind::VIDEO)));
    assert_eq!(regions[2], Ok((0x0001_0000, 16 << 10, MemoryKind::MAIN)));
    assert_eq!(regions[3], Err(Error::NotFound));
    assert_eq!(psp.exit(), Ok(()));
}

#[test]
fn the_heap_is_one_block_taken_once() {
    let psp = psp();
    let heap = psp.heap().unwrap();
    assert_eq!(heap.len, (20 << 20) - HEAP_RESERVE);
    assert_eq!(heap.base, psp.system().state().blocks.values().next().unwrap().as_ptr() as usize);
    assert!(calls(&psp).ends_with(&["sceKernelMaxFreeMemSize", "sceKernelAllocPartitionMemory", "sceKernelGetBlockHeadAddr"]));
    assert_eq!(psp.heap(), Ok(heap));
    assert!(calls(&psp).is_empty(), "the second time asks the system nothing");

    let small = self::psp();
    small.system().state().free = HEAP_RESERVE;
    assert_eq!(small.heap(), Err(Error::NoMemory));
    small.system().state().free = HEAP_RESERVE + 0x2fff;
    assert_eq!(small.heap().map(|heap| heap.len), Ok(0x2000), "a failure is not kept");
}

#[test]
fn time_is_the_systems() {
    let psp = psp();
    assert_eq!(psp.clock_us(), Ok(0));
    psp.sleep_us(1500).unwrap();
    // A sleep longer than the system's 32 bits of microseconds is several of its sleeps.
    psp.sleep_us(u64::from(u32::MAX) + 10).unwrap();
    assert_eq!(psp.clock_us(), Ok(1500 + u64::from(u32::MAX) + 10));
    assert_eq!(psp.frame_count(), Ok(0));
    psp.frame_wait_vblank().unwrap();
    assert_eq!(psp.frame_count(), Ok(1));
}

static RAN: AtomicUsize = AtomicUsize::new(0);

extern "C" fn entry(arg: usize) {
    RAN.store(arg, Ordering::Relaxed);
}

#[test]
fn a_thread_starts_at_its_entry_with_its_argument() {
    let psp = psp();
    assert_eq!(psp.thread_current(), Ok(Thread::MAIN));
    let thread = psp.thread_spawn(entry, 0x1234_5678, 0).unwrap();
    assert_eq!(RAN.load(Ordering::Relaxed), 0x1234_5678);
    assert_ne!(thread, Thread::MAIN);
    assert_eq!(psp.thread_join(thread), Ok(()));
    assert_eq!(psp.thread_join(thread), Err(Error::BadHandle), "a thread is joined once");
    assert_eq!(psp.thread_join(Thread::MAIN), Err(Error::InvalidArgument));
    assert_eq!(psp.thread_yield(), Ok(()));
}

#[test]
fn a_mutex_is_a_semaphore_of_one() {
    let psp = psp();
    let mutex = psp.mutex_create().unwrap();
    assert_eq!(psp.mutex_unlock(mutex), Err(Error::InvalidArgument), "it is not locked");
    assert_eq!(psp.mutex_lock(mutex), Ok(()));
    assert_eq!(psp.mutex_destroy(mutex), Err(Error::Busy));
    assert_eq!(psp.mutex_unlock(mutex), Ok(()));
    assert_eq!(psp.mutex_destroy(mutex), Ok(()));
    assert_eq!(psp.mutex_lock(mutex), Err(Error::BadHandle));
}

#[test]
fn an_event_is_an_event_flag() {
    let psp = psp();
    assert_eq!(psp.event_create(4), Err(Error::InvalidArgument));
    // One wait takes an event that is not manual.
    let once = psp.event_create(event::SET).unwrap();
    assert_eq!(psp.event_wait(once, 0), Ok(()));
    assert_eq!(psp.event_wait(once, 0), Err(Error::TimedOut));
    let before = psp.clock_us().unwrap();
    assert_eq!(psp.event_wait(once, 250), Err(Error::TimedOut));
    assert_eq!(psp.clock_us().unwrap() - before, 250);
    psp.event_set(once).unwrap();
    assert_eq!(psp.event_wait(once, FOREVER), Ok(()));
    // A manual one stays set until it is reset.
    let manual = psp.event_create(event::MANUAL).unwrap();
    assert_eq!(psp.event_wait(manual, 0), Err(Error::TimedOut));
    psp.event_set(manual).unwrap();
    assert_eq!((psp.event_wait(manual, 0), psp.event_wait(manual, 10)), (Ok(()), Ok(())));
    psp.event_reset(manual).unwrap();
    assert_eq!(psp.event_wait(manual, 0), Err(Error::TimedOut));
    assert_eq!((psp.event_destroy(manual), psp.event_destroy(once)), (Ok(()), Ok(())));
    assert_eq!(psp.event_set(manual), Err(Error::BadHandle));
}

#[test]
fn files_are_the_systems() {
    let psp = psp();
    assert_eq!(psp.file_open("ms0:/none", open::READ), Err(Error::NotFound));
    assert_eq!(psp.file_open("ms0:/none", 0), Err(Error::InvalidArgument));
    assert_eq!(psp.file_open(&"a".repeat(PATH_MAX), open::READ), Err(Error::TooLong));
    assert_eq!(psp.file_open("ms0:/a\0b", open::READ), Err(Error::InvalidArgument));

    let file = psp.file_open("ms0:/save/one.bin", open::WRITE | open::CREATE | open::TRUNCATE).unwrap();
    assert_eq!(psp.file_write(file, b"hello, file"), Ok(11));
    assert_eq!(psp.file_seek(file, -4, Whence::End), Ok(7));
    assert_eq!(psp.file_seek(file, -1, Whence::Current), Ok(6));
    assert_eq!(psp.file_size(file), Ok(11));
    assert_eq!(psp.file_seek(file, 0, Whence::Current), Ok(6), "the size leaves the position");
    assert_eq!(psp.file_seek(file, -1, Whence::Start), Err(Error::InvalidArgument));
    assert_eq!(psp.file_close(file), Ok(()));
    assert_eq!(psp.file_close(file), Err(Error::BadHandle));

    let file = psp.file_open("ms0:/save/one.bin", open::READ).unwrap();
    let mut buffer = [0; 16];
    assert_eq!(psp.file_read(file, &mut buffer[..5]), Ok(5));
    assert_eq!(psp.file_read(file, &mut buffer[5..]), Ok(6));
    assert_eq!(psp.file_read(file, &mut buffer), Ok(0));
    assert_eq!(&buffer[..11], b"hello, file");
    psp.file_close(file).unwrap();

    let file = psp.file_open("ms0:/save/one.bin", open::WRITE | open::APPEND).unwrap();
    psp.file_write(file, b"!").unwrap();
    psp.file_close(file).unwrap();
    assert_eq!(psp.system().state().files["ms0:/save/one.bin"], b"hello, file!");
    assert_eq!(psp.file_remove("ms0:/save/one.bin"), Ok(()));
    assert_eq!(psp.file_remove("ms0:/save/one.bin"), Err(Error::NotFound));
}

#[test]
fn a_directory_lists_its_names_and_not_itself() {
    let psp = psp();
    for (name, size) in [("ms0:/game/a.txt", 3), ("ms0:/game/data/b.bin", 9), ("ms0:/game/z", 0)] {
        psp.system().state().files.insert(name.to_string(), vec![0; size]);
    }
    psp.system().state().files.insert(std::format!("ms0:/game/{}", "n".repeat(200)), Vec::new());
    let dir = psp.dir_open("ms0:/game/").unwrap();
    let mut listed = Vec::new();
    loop {
        match psp.dir_read(dir) {
            Ok(Some(entry)) => listed.push((entry.name().to_string(), entry.size, entry.is_directory())),
            Ok(None) => break,
            Err(error) => listed.push((std::format!("{error:?}"), 0, false)),
        }
    }
    let expected = [("a.txt", 3, false), ("data", 0, true), ("TooLong", 0, false), ("z", 0, false)];
    assert_eq!(listed, expected.map(|(name, size, directory)| (name.to_string(), size, directory)));
    assert_eq!(psp.dir_close(dir), Ok(()));
    assert_eq!(psp.dir_read(dir), Err(Error::BadHandle));

    // The stick is in because its first directory opens; no disc is.
    let stick = psp.device(0).unwrap();
    assert_eq!((stick.name(), stick.kind, stick.flags), ("ms0", DeviceKind::CARD, device::PRESENT | device::REMOVABLE));
    let disc = psp.device(1).unwrap();
    assert_eq!((disc.name(), disc.kind, disc.flags), ("disc0", DeviceKind::DISC, device::READ_ONLY | device::REMOVABLE));
    assert_eq!(psp.device(2), Err(Error::NotFound));
}

/// The pixel at a place of the frame buffer last shown, as words of the video memory.
fn shown(psp: &Psp<Fake>, x: usize, y: usize) -> (u32, [usize; 4]) {
    let state = psp.system().state();
    let last = *state.shown.last().unwrap();
    let word = (last[0] - state.vram.as_ptr() as usize) / 4 + y * 512 + x;
    (state.vram[word], [(last[0] - state.vram.as_ptr() as usize), last[1], last[2], last[3]])
}

#[test]
fn a_frame_is_drawn_in_memory_and_shown_in_the_displays_order() {
    let psp = psp();
    assert_eq!(psp.frame_info(), Err(Error::NotFound));
    assert_eq!(psp.frame_draw(&mut |_| {}), Err(Error::NotFound));
    assert_eq!(psp.frame_set_mode(640, 480, PixelFormat::ARGB8888), Err(Error::Unsupported));
    assert_eq!(psp.frame_set_mode(480, 272, PixelFormat(9)), Err(Error::Unsupported));

    let info = psp.frame_set_mode(480, 272, PixelFormat::ARGB8888).unwrap();
    assert_eq!((info.width, info.height, info.stride, info.refresh_mhz), (480, 272, 1920, 59_940));
    assert_eq!(psp.frame_info(), Ok(info));
    assert_eq!(psp.frame_set_palette(&[0]), Err(Error::InvalidArgument), "the frame is not indexed");
    let mut seen = 0;
    psp.frame_draw(&mut |pixels| {
        seen = pixels.len();
        assert_eq!(psp.frame_present(), Err(Error::Busy), "the frame is the drawer's");
        pixels.fill(0);
        // Orange at the last pixel: alpha, red, green, blue from the word's top.
        pixels[seen - 4..].copy_from_slice(&0xffff_8000_u32.to_le_bytes());
    })
    .unwrap();
    assert_eq!(seen, 480 * 272 * 4);
    psp.frame_present().unwrap();
    assert_eq!(shown(&psp, 479, 271), (0xff00_80ff, [0, 512, 3, 1]));
    assert_eq!(shown(&psp, 0, 0).0, 0);
    // The next frame goes to the other buffer.
    psp.frame_present().unwrap();
    assert_eq!(shown(&psp, 479, 271), (0xff00_80ff, [512 * 272 * 4, 512, 3, 1]));
    psp.frame_present().unwrap();
    assert_eq!(shown(&psp, 0, 0).1[0], 0);

    // 16 bits: a row of the screen is 512 pixels of two bytes.
    psp.frame_set_mode(480, 272, PixelFormat::RGB565).unwrap();
    psp.frame_draw(&mut |pixels| {
        assert_eq!(pixels.len(), 480 * 272 * 2);
        pixels[960..962].copy_from_slice(&0xf800_u16.to_le_bytes());
    })
    .unwrap();
    psp.frame_present().unwrap();
    let (word, [_, width, format, _]) = shown(&psp, 256, 0);
    assert_eq!((word & 0xffff, width, format), (0x001f, 512, 0), "the second row starts 1024 bytes in, red at the bottom");

    // Indexed: the palette's colors, opaque.
    psp.frame_set_mode(480, 272, PixelFormat::INDEXED8).unwrap();
    psp.frame_set_palette(&[0x0011_2233, 0x00ff_8000]).unwrap();
    assert_eq!(psp.frame_set_palette(&[0; 257]), Err(Error::InvalidArgument));
    psp.frame_draw(&mut |pixels| {
        assert_eq!(pixels.len(), 480 * 272);
        pixels.fill(0);
        pixels[1] = 1;
    })
    .unwrap();
    psp.frame_present().unwrap();
    assert_eq!((shown(&psp, 0, 0).0, shown(&psp, 1, 0).0, shown(&psp, 1, 0).1[2]), (0xff33_2211, 0xff00_80ff, 3));
    assert_eq!(psp.system().state().blocks.len(), 1, "one buffer serves every format");
}

#[test]
fn a_pixel_changes_to_the_displays_order() {
    assert_eq!(native16(PixelFormat::RGB565, 0xf800), Some((0x001f, 0)));
    assert_eq!(native16(PixelFormat::RGB565, 0x07e0), Some((0x07e0, 0)));
    assert_eq!(native16(PixelFormat::RGBA5551, 0xf801), Some((0x801f, 1)));
    assert_eq!(native16(PixelFormat::RGBA5551, 0x07c0 | 0x003e), Some((0x7fe0, 1)));
    assert_eq!(native16(PixelFormat::ARGB1555, 0xfc00), Some((0x801f, 1)));
    assert_eq!(native16(PixelFormat::ARGB1555, 0x03ff), Some((0x7fe0, 1)));
    assert_eq!(native16(PixelFormat::ARGB8888, 0), None);
    assert_eq!(native32(PixelFormat::RGBA8888, 0x1122_33ff), Some(0xff33_2211));
    assert_eq!(native32(PixelFormat::ARGB8888, 0xff11_2233), Some(0xff33_2211));
    assert_eq!(native32(PixelFormat::INDEXED8, 0), None);
    assert_eq!(native_color(0x0011_2233), 0xff33_2211);
}

#[test]
fn sound_goes_to_a_channel_a_block_at_a_time() {
    let psp = psp();
    assert_eq!(psp.sound_push(&[0; 4]), Err(Error::BadHandle));
    assert_eq!(psp.sound_open(48_000, 3), Err(Error::InvalidArgument));
    let format = psp.sound_open(48_000, 2).unwrap();
    assert_eq!((format.rate, format.channels, format.capacity), (44_100, 2, 4096), "the channel plays at its own rate");
    assert_eq!(psp.sound_open(44_100, 2), Err(Error::Busy));

    // Less than a block waits in the console.
    let samples: Vec<i16> = (0..5000).collect();
    assert_eq!(psp.sound_push(&samples[..100]), Ok(100));
    assert_eq!((psp.sound_queued(), psp.system().state().played.len()), (Ok(100), 0));
    // A full block goes to the system; the next fills while that one plays, and then the
    // stream is full.
    assert_eq!(psp.sound_push(&samples[100..]), Ok(3996));
    assert_eq!(psp.system().state().played, [samples[..2048].to_vec()]);
    assert_eq!(psp.sound_queued(), Ok(4096));
    assert_eq!(psp.sound_push(&samples[4096..]), Ok(0));
    // When the first has played, the second is taken and there is room again.
    psp.system().state().playing = false;
    assert_eq!(psp.sound_push(&samples[4096..4100]), Ok(4));
    assert_eq!(psp.system().state().played[1], samples[2048..4096]);
    assert_eq!(psp.sound_queued(), Ok(2048 + 4));
    assert_eq!(psp.sound_close(), Ok(()));
    assert_eq!(psp.sound_queued(), Err(Error::BadHandle));

    // One side: a block is half the samples.
    let mono = psp.sound_open(44_100, 1).unwrap();
    assert_eq!(mono.capacity, 2048);
    psp.system().state().playing = false;
    assert_eq!(psp.sound_push(&samples[..1024]), Ok(1024));
    assert_eq!(psp.sound_push(&[]), Ok(0));
    assert_eq!(psp.system().state().played[2].len(), 1024);
}

#[test]
fn the_controller_is_port_zero() {
    let psp = psp();
    assert_eq!(psp.pad_info(1), Err(Error::NotFound));
    assert_eq!(psp.pad_read(1), Err(Error::NotFound));
    let info = psp.pad_info(0).unwrap();
    assert_eq!(info.axes, axis::LEFT_STICK);
    assert_eq!(info.buttons & (button::L2 | button::R3 | button::AUX_UP), 0);
    assert_eq!(psp.pad_read(0), Ok(PadState { lx: -32768, ly: -32768, ..PadState::default() }));
    psp.system().state().pad = (ctrl::CROSS | ctrl::LEFT_TRIGGER | ctrl::START | ctrl::UP | 0x0080_0000, 255, 128);
    let state = psp.pad_read(0).unwrap();
    assert_eq!(state.buttons, button::SOUTH | button::L1 | button::START | button::UP);
    assert_eq!((state.lx, state.ly), (32512, 0));
    let calls = calls(&psp);
    assert_eq!(calls.iter().filter(|name| name.starts_with("sceCtrlSetSampling")).count(), 2, "the sampling is set up once");
}

#[test]
fn the_log_is_the_programs_output() {
    let psp = psp();
    psp.log(LogLevel::Info, "hello from the psp").unwrap();
    psp.log(LogLevel::Error, "no").unwrap();
    {
        use core::fmt::Write;
        write!(ra_asm_sdk::Log::new(&psp, LogLevel::Debug), "{} lines", 2).unwrap();
    }
    let state = psp.system().state();
    assert_eq!((state.out[1].as_slice(), state.out[2].as_slice()), (&b"hello from the psp\n2 lines\n"[..], &b"no\n"[..]));
}

#[test]
fn what_the_system_lacks_is_an_error_and_not_a_panic() {
    struct Nothing;
    impl System for Nothing {
        fn call(&self, _function: &Function, _args: &[usize]) -> i64 {
            i64::from(error::LIBRARY_NOT_FOUND)
        }
    }
    // SAFETY: this system answers with no address at all.
    let psp = unsafe { Psp::new(Nothing) };
    assert_eq!(psp.heap(), Err(Error::NotFound));
    assert_eq!(psp.frame_set_mode(480, 272, PixelFormat::RGB565), Err(Error::NotFound));
    assert_eq!(psp.sound_open(44_100, 2), Err(Error::NotFound));
    assert_eq!(psp.pad_read(0), Err(Error::NotFound));
    assert_eq!(psp.thread_spawn(entry, 0, 0), Err(Error::NotFound));
    assert_eq!(psp.dir_open("ms0:/"), Err(Error::NotFound));
    assert_eq!(psp.device(0).map(|device| device.flags), Ok(device::REMOVABLE));
}
