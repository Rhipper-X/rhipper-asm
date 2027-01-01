//! The [`Console`] of the build machine, so that a program and the trait's tests run there.
//!
//! [`Host`] is built up front and then only read through the trait: its memory is a `Vec`, a
//! device is a directory, the frame is a buffer a test can look at after a present, sound is
//! collected, and a controller plays back a script of states. Any capability can be taken away
//! with [`Host::without`], which is how a program is tried against a console that lacks it.
//!
//! With [`Host::manual_clock`] time moves only when the program sleeps, waits or asks for a
//! vertical blank, and then by exactly that much, so a run is the same every time.

use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::string::String;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex as Lock, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle, ThreadId};
use std::time::{Duration, Instant};
use std::vec::Vec;

use crate::console::Console;
use crate::types::{
    Device, DeviceKind, Dir, DirEntry, Error, Event, FOREVER, File, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion, Mutex, PadInfo,
    PadState, PixelFormat, Region, Result, SoundFormat, Thread, ThreadEntry, Whence, caps, device, event, open, padded,
};

/// The most pixels the host's frame has on a side.
const FRAME_MAX: u32 = 4096;

/// The smallest stack the host gives a thread.
const STACK_MIN: usize = 64 * 1024;

fn lock<T>(lock: &Lock<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

fn io_error(error: &io::Error) -> Error {
    match error.kind() {
        io::ErrorKind::NotFound => Error::NotFound,
        io::ErrorKind::AlreadyExists => Error::Exists,
        io::ErrorKind::PermissionDenied => Error::ReadOnly,
        io::ErrorKind::InvalidInput => Error::InvalidArgument,
        io::ErrorKind::StorageFull => Error::NoSpace,
        io::ErrorKind::OutOfMemory => Error::NoMemory,
        _ => Error::Io,
    }
}

/// Things by handle: a handle is a slot's index plus one, so zero is never one.
struct Slots<T>(Vec<Option<T>>);

impl<T> Slots<T> {
    fn add(&mut self, value: T) -> u32 {
        if let Some(index) = self.0.iter().position(Option::is_none) {
            self.0[index] = Some(value);
            index as u32 + 1
        } else {
            self.0.push(Some(value));
            self.0.len() as u32
        }
    }

    fn get(&mut self, handle: u32) -> Result<&mut T> {
        let slot = self.0.get_mut((handle as usize).wrapping_sub(1));
        slot.and_then(Option::as_mut).ok_or(Error::BadHandle)
    }

    fn take(&mut self, handle: u32) -> Result<T> {
        let slot = self.0.get_mut((handle as usize).wrapping_sub(1));
        slot.and_then(Option::take).ok_or(Error::BadHandle)
    }
}

enum Clock {
    Real(Instant),
    Manual(AtomicU64),
}

struct HostDevice {
    name: String,
    kind: DeviceKind,
    root: PathBuf,
    read_only: bool,
}

struct Listed {
    name: String,
    size: u64,
    directory: bool,
}

struct Files {
    files: Slots<fs::File>,
    dirs: Slots<VecDeque<Listed>>,
}

struct HostEvent {
    manual: bool,
    set: bool,
}

struct Sync {
    /// Each mutex: whether it is locked.
    mutexes: Slots<bool>,
    events: Slots<HostEvent>,
}

struct Frame {
    info: FrameInfo,
    back: Vec<u8>,
    front: Vec<u8>,
    palette: Vec<u32>,
    presents: u64,
}

struct Sound {
    format: Option<SoundFormat>,
    capacity: u32,
    queue: Vec<i16>,
    played: Vec<i16>,
}

#[derive(Default)]
struct Pad {
    info: Option<PadInfo>,
    script: VecDeque<PadState>,
    last: PadState,
}

/// The build machine as a console.
pub struct Host {
    name: String,
    caps: u32,
    ram: Lock<Vec<u8>>,
    clock: Clock,
    vblanks: AtomicU64,
    threads: Lock<Vec<(ThreadId, Option<JoinHandle<()>>)>>,
    sync: Lock<Sync>,
    changed: Condvar,
    devices: Vec<HostDevice>,
    files: Lock<Files>,
    frame: Lock<Frame>,
    sound: Lock<Sound>,
    pads: Lock<Vec<Pad>>,
    log: Lock<Vec<(LogLevel, String)>>,
}

impl Default for Host {
    fn default() -> Host {
        Host::new()
    }
}

impl Host {
    /// A host with every capability: 16 MB of memory, the real clock, a 320 by 240 frame of
    /// [`PixelFormat::RGB565`] at 60 frames a second, four empty controller ports, and no device.
    pub fn new() -> Host {
        let endian = if cfg!(target_endian = "big") { caps::BIG_ENDIAN } else { 0 };
        let mut host = Host {
            name: String::from("host"),
            caps: caps::MEMORY
                | caps::CLOCK
                | caps::SLEEP
                | caps::THREADS
                | caps::PREEMPTIVE
                | caps::FILES
                | caps::FRAME
                | caps::VBLANK
                | caps::PALETTE
                | caps::SOUND
                | caps::INPUT
                | caps::LOG
                | caps::KERNEL
                | endian,
            ram: Lock::new(Vec::new()),
            clock: Clock::Real(Instant::now()),
            vblanks: AtomicU64::new(0),
            threads: Lock::new(Vec::new()),
            sync: Lock::new(Sync { mutexes: Slots(Vec::new()), events: Slots(Vec::new()) }),
            changed: Condvar::new(),
            devices: Vec::new(),
            files: Lock::new(Files { files: Slots(Vec::new()), dirs: Slots(Vec::new()) }),
            frame: Lock::new(Frame {
                info: FrameInfo { refresh_mhz: 60_000, ..FrameInfo::default() },
                back: Vec::new(),
                front: Vec::new(),
                palette: Vec::new(),
                presents: 0,
            }),
            sound: Lock::new(Sound { format: None, capacity: 4096, queue: Vec::new(), played: Vec::new() }),
            pads: Lock::new((0..4).map(|_| Pad::default()).collect()),
            log: Lock::new(Vec::new()),
        };
        host = host.ram(16 << 20).frame(320, 240, PixelFormat::RGB565);
        host
    }

    /// The host under another name.
    #[must_use]
    pub fn named(mut self, name: &str) -> Host {
        self.name = String::from(name);
        self
    }

    /// The host with this much memory.
    #[must_use]
    pub fn ram(self, bytes: usize) -> Host {
        *lock(&self.ram) = std::vec![0; bytes];
        self
    }

    /// The host without these [`caps`] bits.
    #[must_use]
    pub fn without(mut self, caps: u32) -> Host {
        self.caps &= !caps;
        self
    }

    /// The host with a clock that starts at zero and moves only when the program sleeps, waits
    /// with a timeout, or waits for a vertical blank.
    #[must_use]
    pub fn manual_clock(mut self) -> Host {
        self.clock = Clock::Manual(AtomicU64::new(0));
        self
    }

    /// The host with the directory `root` as a device. A name longer than a [`Device`] record
    /// holds is cut to fit.
    #[must_use]
    pub fn device(mut self, name: &str, kind: DeviceKind, root: &Path, read_only: bool) -> Host {
        let record: [u8; 8] = padded(name);
        let name = Device { name: record, ..Device::default() }.name().into();
        self.devices.push(HostDevice { name, kind, root: root.to_path_buf(), read_only });
        self
    }

    /// The host with this frame to start with; a size or format the host cannot have is left
    /// as it was.
    #[must_use]
    pub fn frame(self, width: u32, height: u32, format: PixelFormat) -> Host {
        let _ = set_mode(&mut lock(&self.frame), width, height, format);
        self
    }

    /// The host with a sound stream that holds this many samples.
    #[must_use]
    pub fn sound_capacity(self, samples: u32) -> Host {
        lock(&self.sound).capacity = samples;
        self
    }

    /// The host with this many controller ports, all empty.
    #[must_use]
    pub fn pad_ports(self, ports: u32) -> Host {
        *lock(&self.pads) = (0..ports).map(|_| Pad::default()).collect();
        self
    }

    /// Plugs a controller into `port`; nothing happens for a port the host lacks.
    pub fn plug(&self, port: u32, info: PadInfo) {
        if let Some(pad) = lock(&self.pads).get_mut(port as usize) {
            *pad = Pad { info: Some(info), ..Pad::default() };
        }
    }

    /// Takes the controller out of `port`.
    pub fn unplug(&self, port: u32) {
        if let Some(pad) = lock(&self.pads).get_mut(port as usize) {
            *pad = Pad::default();
        }
    }

    /// Adds states to the script of the controller in `port`: each read takes the next, and
    /// the last one stays when the script runs out.
    pub fn script(&self, port: u32, states: &[PadState]) {
        if let Some(pad) = lock(&self.pads).get_mut(port as usize) {
            pad.script.extend(states);
        }
    }

    /// Moves a manual clock on; nothing happens to the real one.
    pub fn advance(&self, us: u64) {
        if let Clock::Manual(now) = &self.clock {
            now.fetch_add(us, Ordering::SeqCst);
        }
    }

    /// The pixels last presented; empty before the first present.
    pub fn presented(&self) -> Vec<u8> {
        lock(&self.frame).front.clone()
    }

    /// How many frames were presented.
    pub fn presents(&self) -> u64 {
        lock(&self.frame).presents
    }

    /// The palette as last set.
    pub fn palette(&self) -> Vec<u32> {
        lock(&self.frame).palette.clone()
    }

    /// Plays up to `samples` of the queued sound, which makes room in the stream.
    pub fn play(&self, samples: usize) {
        let mut sound = lock(&self.sound);
        let count = samples.min(sound.queue.len());
        let played: Vec<i16> = sound.queue.drain(..count).collect();
        sound.played.extend(played);
    }

    /// Every sample played so far.
    pub fn played(&self) -> Vec<i16> {
        lock(&self.sound).played.clone()
    }

    /// The lines logged so far.
    pub fn logged(&self) -> Vec<(LogLevel, String)> {
        lock(&self.log).clone()
    }

    fn need(&self, caps: u32) -> Result<()> {
        if self.caps & caps == caps { Ok(()) } else { Err(Error::Unsupported) }
    }

    fn now(&self) -> u64 {
        match &self.clock {
            Clock::Real(start) => u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
            Clock::Manual(now) => now.load(Ordering::SeqCst),
        }
    }

    /// The device and the host path of a console path.
    fn resolve(&self, path: &str) -> Result<(&HostDevice, PathBuf)> {
        let (name, rest) = path.split_once(":/").ok_or(Error::InvalidArgument)?;
        let device = self.devices.iter().find(|d| d.name == name).ok_or(Error::NotFound)?;
        let mut full = device.root.clone();
        for part in rest.split('/').filter(|part| !part.is_empty()) {
            if part == "." || part == ".." || part.contains(['\\', ':']) {
                return Err(Error::InvalidArgument);
            }
            full.push(part);
        }
        Ok((device, full))
    }
}

fn set_mode(frame: &mut Frame, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
    let bytes = format.bytes().ok_or(Error::Unsupported)?;
    if !(1..=FRAME_MAX).contains(&width) || !(1..=FRAME_MAX).contains(&height) {
        return Err(Error::Unsupported);
    }
    frame.info = FrameInfo { width, height, stride: width * bytes, format, ..frame.info };
    frame.back = std::vec![0; frame.info.bytes()];
    Ok(frame.info)
}

impl Console for Host {
    fn info(&self) -> Info {
        Info {
            caps: self.caps,
            cpus: thread::available_parallelism().map_or(1, |n| n.get() as u32),
            pad_ports: lock(&self.pads).len() as u32,
            ram_bytes: lock(&self.ram).len() as u64,
            ..Info::named(&self.name)
        }
    }

    fn memory_region(&self, index: u32) -> Result<MemoryRegion> {
        self.need(caps::MEMORY)?;
        if index != 0 {
            return Err(Error::NotFound);
        }
        Ok(MemoryRegion { region: self.heap()?, kind: MemoryKind::MAIN, reserved: 0 })
    }

    fn heap(&self) -> Result<Region> {
        self.need(caps::MEMORY)?;
        let mut ram = lock(&self.ram);
        Ok(Region { base: ram.as_mut_ptr() as usize, len: ram.len() })
    }

    fn clock_us(&self) -> Result<u64> {
        self.need(caps::CLOCK)?;
        Ok(self.now())
    }

    fn sleep_us(&self, us: u64) -> Result<()> {
        self.need(caps::SLEEP)?;
        match &self.clock {
            Clock::Real(_) => thread::sleep(Duration::from_micros(us)),
            Clock::Manual(now) => {
                now.fetch_add(us, Ordering::SeqCst);
            }
        }
        Ok(())
    }

    fn frame_count(&self) -> Result<u64> {
        self.need(caps::VBLANK)?;
        Ok(self.vblanks.load(Ordering::SeqCst))
    }

    fn thread_spawn(&self, entry: ThreadEntry, arg: usize, stack: usize) -> Result<Thread> {
        self.need(caps::THREADS)?;
        let mut builder = thread::Builder::new();
        if stack != 0 {
            builder = builder.stack_size(stack.max(STACK_MIN));
        }
        let mut threads = lock(&self.threads);
        let handle = builder.spawn(move || entry(arg)).map_err(|_| Error::NoMemory)?;
        threads.push((handle.thread().id(), Some(handle)));
        Ok(Thread(threads.len() as u32))
    }

    fn thread_current(&self) -> Result<Thread> {
        self.need(caps::THREADS)?;
        let me = thread::current().id();
        let index = lock(&self.threads).iter().position(|(id, _)| *id == me);
        Ok(index.map_or(Thread::MAIN, |index| Thread(index as u32 + 1)))
    }

    fn thread_yield(&self) -> Result<()> {
        self.need(caps::THREADS)?;
        thread::yield_now();
        Ok(())
    }

    fn thread_join(&self, thread: Thread) -> Result<()> {
        self.need(caps::THREADS)?;
        let handle = {
            let mut threads = lock(&self.threads);
            let index = (thread.0 as usize).wrapping_sub(1);
            let (id, handle) = threads.get_mut(index).ok_or(Error::BadHandle)?;
            if *id == thread::current().id() {
                return Err(Error::InvalidArgument);
            }
            handle.take().ok_or(Error::BadHandle)?
        };
        handle.join().map_err(|_| Error::Io)
    }

    fn mutex_create(&self) -> Result<Mutex> {
        self.need(caps::THREADS)?;
        Ok(Mutex(lock(&self.sync).mutexes.add(false)))
    }

    fn mutex_lock(&self, mutex: Mutex) -> Result<()> {
        self.need(caps::THREADS)?;
        let mut sync = lock(&self.sync);
        loop {
            let locked = sync.mutexes.get(mutex.0)?;
            if !*locked {
                *locked = true;
                return Ok(());
            }
            sync = self.changed.wait(sync).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn mutex_unlock(&self, mutex: Mutex) -> Result<()> {
        self.need(caps::THREADS)?;
        let mut sync = lock(&self.sync);
        let locked = sync.mutexes.get(mutex.0)?;
        if !*locked {
            return Err(Error::InvalidArgument);
        }
        *locked = false;
        self.changed.notify_all();
        Ok(())
    }

    fn mutex_destroy(&self, mutex: Mutex) -> Result<()> {
        self.need(caps::THREADS)?;
        let mut sync = lock(&self.sync);
        if *sync.mutexes.get(mutex.0)? {
            return Err(Error::Busy);
        }
        sync.mutexes.take(mutex.0).map(drop)
    }

    fn event_create(&self, flags: u32) -> Result<Event> {
        self.need(caps::THREADS)?;
        if flags & !event::ALL != 0 {
            return Err(Error::InvalidArgument);
        }
        let new = HostEvent { manual: flags & event::MANUAL != 0, set: flags & event::SET != 0 };
        Ok(Event(lock(&self.sync).events.add(new)))
    }

    fn event_set(&self, event: Event) -> Result<()> {
        self.need(caps::THREADS)?;
        lock(&self.sync).events.get(event.0)?.set = true;
        self.changed.notify_all();
        Ok(())
    }

    fn event_reset(&self, event: Event) -> Result<()> {
        self.need(caps::THREADS)?;
        lock(&self.sync).events.get(event.0)?.set = false;
        Ok(())
    }

    fn event_wait(&self, event: Event, timeout_us: u64) -> Result<()> {
        self.need(caps::THREADS)?;
        let deadline = match &self.clock {
            Clock::Real(_) if timeout_us != FOREVER => Instant::now().checked_add(Duration::from_micros(timeout_us)),
            _ => None,
        };
        let mut sync = lock(&self.sync);
        loop {
            let waited = sync.events.get(event.0)?;
            if waited.set {
                waited.set = waited.manual;
                return Ok(());
            }
            if timeout_us == 0 {
                return Err(Error::TimedOut);
            }
            if let (Clock::Manual(now), true) = (&self.clock, timeout_us != FOREVER) {
                // Nothing moves a manual clock but the waiter, so the wait is over at once.
                now.fetch_add(timeout_us, Ordering::SeqCst);
                return Err(Error::TimedOut);
            }
            sync = match deadline {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Err(Error::TimedOut);
                    }
                    let waited = self.changed.wait_timeout(sync, left);
                    waited.unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(sync).unwrap_or_else(PoisonError::into_inner),
            };
        }
    }

    fn event_destroy(&self, event: Event) -> Result<()> {
        self.need(caps::THREADS)?;
        lock(&self.sync).events.take(event.0)?;
        // A thread waiting on it wakes and finds the handle gone.
        self.changed.notify_all();
        Ok(())
    }

    fn device(&self, index: u32) -> Result<Device> {
        self.need(caps::FILES)?;
        let found = self.devices.get(index as usize).ok_or(Error::NotFound)?;
        let read_only = if found.read_only { device::READ_ONLY } else { 0 };
        Ok(Device { name: padded(&found.name), kind: found.kind, flags: device::PRESENT | read_only, total_bytes: 0, free_bytes: 0 })
    }

    fn file_open(&self, path: &str, mode: u32) -> Result<File> {
        self.need(caps::FILES)?;
        if mode & !open::ALL != 0 || mode & (open::READ | open::WRITE) == 0 {
            return Err(Error::InvalidArgument);
        }
        let (device, full) = self.resolve(path)?;
        if device.read_only && mode & !open::READ != 0 {
            return Err(Error::ReadOnly);
        }
        let append = mode & open::APPEND != 0;
        let file = fs::OpenOptions::new()
            .read(mode & open::READ != 0)
            .write(mode & open::WRITE != 0 && !append)
            .append(append)
            .create(mode & open::CREATE != 0)
            .truncate(mode & open::TRUNCATE != 0)
            .open(full)
            .map_err(|e| io_error(&e))?;
        Ok(File(lock(&self.files).files.add(file)))
    }

    fn file_read(&self, file: File, buf: &mut [u8]) -> Result<usize> {
        self.need(caps::FILES)?;
        lock(&self.files).files.get(file.0)?.read(buf).map_err(|e| io_error(&e))
    }

    fn file_write(&self, file: File, buf: &[u8]) -> Result<usize> {
        self.need(caps::FILES)?;
        lock(&self.files).files.get(file.0)?.write(buf).map_err(|e| io_error(&e))
    }

    fn file_seek(&self, file: File, offset: i64, whence: Whence) -> Result<u64> {
        self.need(caps::FILES)?;
        let to = match whence {
            Whence::Start => SeekFrom::Start(u64::try_from(offset).map_err(|_| Error::InvalidArgument)?),
            Whence::Current => SeekFrom::Current(offset),
            Whence::End => SeekFrom::End(offset),
        };
        lock(&self.files).files.get(file.0)?.seek(to).map_err(|e| io_error(&e))
    }

    fn file_size(&self, file: File) -> Result<u64> {
        self.need(caps::FILES)?;
        let mut files = lock(&self.files);
        files.files.get(file.0)?.metadata().map(|m| m.len()).map_err(|e| io_error(&e))
    }

    fn file_close(&self, file: File) -> Result<()> {
        self.need(caps::FILES)?;
        lock(&self.files).files.take(file.0).map(drop)
    }

    fn file_remove(&self, path: &str) -> Result<()> {
        self.need(caps::FILES)?;
        let (device, full) = self.resolve(path)?;
        if device.read_only {
            return Err(Error::ReadOnly);
        }
        fs::remove_file(full).map_err(|e| io_error(&e))
    }

    fn dir_open(&self, path: &str) -> Result<Dir> {
        self.need(caps::FILES)?;
        let (_, full) = self.resolve(path)?;
        let mut listed = Vec::new();
        for entry in fs::read_dir(full).map_err(|e| io_error(&e))? {
            let entry = entry.map_err(|e| io_error(&e))?;
            let meta = entry.metadata().map_err(|e| io_error(&e))?;
            listed.push(Listed {
                name: entry.file_name().to_string_lossy().into_owned(),
                size: if meta.is_dir() { 0 } else { meta.len() },
                directory: meta.is_dir(),
            });
        }
        // The host's own order changes from one machine to the next; a test wants one order.
        listed.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Dir(lock(&self.files).dirs.add(listed.into())))
    }

    fn dir_read(&self, dir: Dir) -> Result<Option<DirEntry>> {
        self.need(caps::FILES)?;
        match lock(&self.files).dirs.get(dir.0)?.pop_front() {
            Some(next) => DirEntry::new(&next.name, next.size, next.directory).map(Some),
            None => Ok(None),
        }
    }

    fn dir_close(&self, dir: Dir) -> Result<()> {
        self.need(caps::FILES)?;
        lock(&self.files).dirs.take(dir.0).map(drop)
    }

    fn frame_info(&self) -> Result<FrameInfo> {
        self.need(caps::FRAME)?;
        Ok(lock(&self.frame).info)
    }

    fn frame_set_mode(&self, width: u32, height: u32, format: PixelFormat) -> Result<FrameInfo> {
        self.need(caps::FRAME)?;
        if format == PixelFormat::INDEXED8 {
            self.need(caps::PALETTE)?;
        }
        set_mode(&mut lock(&self.frame), width, height, format)
    }

    fn frame_set_palette(&self, colors: &[u32]) -> Result<()> {
        self.need(caps::FRAME | caps::PALETTE)?;
        let mut frame = lock(&self.frame);
        if frame.info.format != PixelFormat::INDEXED8 || colors.len() > 256 {
            return Err(Error::InvalidArgument);
        }
        if frame.palette.len() < colors.len() {
            frame.palette.resize(colors.len(), 0);
        }
        frame.palette[..colors.len()].copy_from_slice(colors);
        Ok(())
    }

    fn frame_draw(&self, draw: &mut dyn FnMut(&mut [u8])) -> Result<()> {
        self.need(caps::FRAME)?;
        draw(&mut lock(&self.frame).back);
        Ok(())
    }

    fn frame_present(&self) -> Result<()> {
        self.need(caps::FRAME)?;
        let mut frame = lock(&self.frame);
        let frame = &mut *frame;
        frame.front.clone_from(&frame.back);
        frame.presents += 1;
        Ok(())
    }

    fn frame_wait_vblank(&self) -> Result<()> {
        self.need(caps::VBLANK)?;
        // The host has no screen: the next blank is now, and a manual clock moves one frame on.
        if let Clock::Manual(now) = &self.clock {
            let refresh = u64::from(lock(&self.frame).info.refresh_mhz).max(1);
            now.fetch_add(1_000_000_000 / refresh, Ordering::SeqCst);
        }
        self.vblanks.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn sound_open(&self, rate: u32, channels: u32) -> Result<SoundFormat> {
        self.need(caps::SOUND)?;
        if rate == 0 || !(1..=2).contains(&channels) {
            return Err(Error::InvalidArgument);
        }
        let mut sound = lock(&self.sound);
        if sound.format.is_some() {
            return Err(Error::Busy);
        }
        let format = SoundFormat { rate, channels, capacity: sound.capacity, reserved: 0 };
        sound.format = Some(format);
        Ok(format)
    }

    fn sound_push(&self, samples: &[i16]) -> Result<usize> {
        self.need(caps::SOUND)?;
        let mut sound = lock(&self.sound);
        let format = sound.format.ok_or(Error::BadHandle)?;
        let room = (format.capacity as usize).saturating_sub(sound.queue.len());
        // Only whole moments go in: one sample for each channel.
        let channels = format.channels as usize;
        let count = samples.len().min(room) / channels * channels;
        sound.queue.extend_from_slice(&samples[..count]);
        Ok(count)
    }

    fn sound_queued(&self) -> Result<usize> {
        self.need(caps::SOUND)?;
        let sound = lock(&self.sound);
        sound.format.ok_or(Error::BadHandle)?;
        Ok(sound.queue.len())
    }

    fn sound_close(&self) -> Result<()> {
        self.need(caps::SOUND)?;
        let mut sound = lock(&self.sound);
        sound.format.take().ok_or(Error::BadHandle)?;
        sound.queue.clear();
        Ok(())
    }

    fn pad_info(&self, port: u32) -> Result<PadInfo> {
        self.need(caps::INPUT)?;
        let pads = lock(&self.pads);
        pads.get(port as usize).ok_or(Error::NotFound)?.info.ok_or(Error::NotConnected)
    }

    fn pad_read(&self, port: u32) -> Result<PadState> {
        self.need(caps::INPUT)?;
        let mut pads = lock(&self.pads);
        let pad = pads.get_mut(port as usize).ok_or(Error::NotFound)?;
        pad.info.ok_or(Error::NotConnected)?;
        if let Some(next) = pad.script.pop_front() {
            pad.last = next;
        }
        Ok(pad.last)
    }

    fn log(&self, level: LogLevel, text: &str) -> Result<()> {
        self.need(caps::LOG)?;
        lock(&self.log).push((level, String::from(text)));
        Ok(())
    }
}
