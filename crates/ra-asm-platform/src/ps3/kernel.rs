//! A process of the `PlayStation 3` and the kernel under it: the program and the modules it
//! loads, linked to each other; its threads, of which one runs at a time; and the time they run in.
//! What a thread asks of the kernel is in [`super::calls`].
//!
//! Every thread's instructions count as time, so a run is the same each time it is made.

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use ra_asm_format::ps3::module::{LOAD, Module};

use super::compiled::{Compiler, Ran};
use super::memory::{Memory, PAGE};
use super::objects::Object;
use super::ppu::{Ppu, Stop};

/// The kernel's errors, as a thread gets them: a negative 32-bit number.
pub mod errors {
    pub const EAGAIN: u32 = 0x8001_0001;
    pub const EINVAL: u32 = 0x8001_0002;
    pub const ENOSYS: u32 = 0x8001_0003;
    pub const ENOMEM: u32 = 0x8001_0004;
    pub const ESRCH: u32 = 0x8001_0005;
    pub const ENOENT: u32 = 0x8001_0006;
    pub const EDEADLK: u32 = 0x8001_0008;
    pub const EPERM: u32 = 0x8001_0009;
    pub const EBUSY: u32 = 0x8001_000a;
    pub const ETIMEDOUT: u32 = 0x8001_000b;
    pub const EABORT: u32 = 0x8001_000c;
    pub const EFAULT: u32 = 0x8001_000d;
    pub const EALIGN: u32 = 0x8001_0010;
    pub const EKRESOURCE: u32 = 0x8001_0011;
    pub const EISDIR: u32 = 0x8001_0012;
    pub const ECANCELED: u32 = 0x8001_0013;
    pub const EEXIST: u32 = 0x8001_0014;
    pub const EISCONN: u32 = 0x8001_0015;
    pub const ENOTCONN: u32 = 0x8001_0016;
    pub const EROFS: u32 = 0x8001_0026;
    pub const EACCES: u32 = 0x8001_0029;
    pub const EBADF: u32 = 0x8001_002a;
    pub const EIO: u32 = 0x8001_002b;
    pub const EMFILE: u32 = 0x8001_002c;
    pub const ENODEV: u32 = 0x8001_002d;
    pub const ENOTDIR: u32 = 0x8001_002e;
    pub const ENOTEMPTY: u32 = 0x8001_0036;
    pub const ENOTSUP: u32 = 0x8001_0037;
    pub const ENOTMOUNTED: u32 = 0x8001_003a;
    /// A module that is not loaded.
    pub const UNKNOWN_MODULE: u32 = 0x8001_112e;
}

/// An error as a thread's register holds it.
pub fn failed(code: u32) -> u64 {
    i64::from(code as i32) as u64
}

/// The time an instruction takes, in nanoseconds, and the most a thread runs before the next is
/// looked for.
pub(super) const EACH: u64 = 2;
const SLICE: u64 = 50_000;
/// The time base's ticks in a second.
pub const TIME_BASE: u64 = 79_800_000;
/// The seconds from 1970 to the first of 2007, when a console's clock starts that is told no
/// other time: the same for every run, so that one run is the next.
pub const CLOCK_STARTS: u64 = 1_167_609_600;

/// Where a process keeps what: the program and its modules, what it asks for, its threads'
/// stacks, and the kernel's own few instructions.
const MODULES: (u32, u32) = (0x0001_0000, 0x2000_0000);
pub(super) const USER: (u32, u32) = (0x2000_0000, 0x4000_0000);
pub(super) const MAPPED: (u32, u32) = (0x4000_0000, 0xc000_0000);
const STACKS: (u32, u32) = (0xd000_0000, 0xe000_0000);
const OWN: u32 = 0xf000_0000;
/// The kernel's instructions a thread returns to when its function does: the call that ends it.
const ENDS: u32 = OWN;
/// Where the kernel's library goes on to when it has set itself up: the kernel's own code, which
/// asks to be let into the program. Its descriptor is 16 bytes on, and 48 bytes on is what the
/// program is entered with: the eight registers of its arguments, then its own entry.
pub(super) const ENTERS: u32 = OWN + 0x10;
/// The call that code makes. No call of the console has the number.
pub(super) const ENTER: u64 = 1022;
/// One descriptor and one trap for each function no module exports yet.
const ABSENT: u32 = OWN + 0x1_0000;
const ABSENT_EACH: u32 = 16;

/// The first process's id.
pub(super) const FIRST: u32 = 1;
/// The first thread's id, and the step from one thread's to the next's.
const THREADS: u32 = 0x0100_0000;
const THREAD_STEP: u32 = 0x100;
/// The first module's id.
const MODULE_IDS: u32 = 0x2300_0000;

/// A part of the address space handed out in blocks.
pub(super) struct Area {
    start: u32,
    end: u32,
    /// Each block's address and size.
    blocks: BTreeMap<u32, u32>,
}

impl Area {
    pub(super) fn new((start, end): (u32, u32)) -> Self {
        Self { start, end, blocks: BTreeMap::new() }
    }

    /// The first free place of `size` bytes at a multiple of `align`.
    pub(super) fn take(&mut self, size: u32, align: u32) -> Option<u32> {
        let size = u64::from(size.max(1));
        let round = |at: u64| at.div_ceil(u64::from(align)) * u64::from(align);
        let mut at = round(u64::from(self.start));
        for (&block, &length) in &self.blocks {
            if at + size <= u64::from(block) {
                break;
            }
            at = at.max(round(u64::from(block) + u64::from(length)));
        }
        (at + size <= u64::from(self.end)).then(|| {
            self.blocks.insert(at as u32, size as u32);
            at as u32
        })
    }

    /// Takes the block at `at`, if nothing of it is taken.
    pub(super) fn take_at(&mut self, at: u32, size: u32) -> bool {
        let end = u64::from(at) + u64::from(size);
        let free =
            self.blocks.iter().all(|(&block, &length)| end <= u64::from(block) || u64::from(block) + u64::from(length) <= u64::from(at));
        if free && at >= self.start && end <= u64::from(self.end) {
            self.blocks.insert(at, size);
        }
        free
    }

    /// Gives the block at `at` back, and says its size.
    pub(super) fn give(&mut self, at: u32) -> Option<u32> {
        self.blocks.remove(&at)
    }

    /// The block that holds `at`.
    pub(super) fn holding(&self, at: u32) -> Option<(u32, u32)> {
        self.blocks
            .range(..=at)
            .next_back()
            .filter(|&(&block, &length)| u64::from(at) < u64::from(block) + u64::from(length))
            .map(|(&b, &l)| (b, l))
    }

    pub(super) fn taken(&self) -> u64 {
        self.blocks.values().map(|&length| u64::from(length)).sum()
    }
}

/// What a thread waits for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wait {
    /// Nothing but its deadline.
    Sleep,
    /// Something to read from the line to the outputs' chip: its call is made again then.
    Line,
    /// An event of the sockets for devices: its call is made again then.
    Usb,
    /// The end of a group of the other processors' threads: its call is made again then.
    Group(u32),
    /// The end of a thread.
    Join(u32),
    /// Its turn at an object: a mutex, a semaphore, a queue's event and the like.
    Object(u32),
    /// A condition variable; once signalled, its mutex.
    Condition { condition: u32, mutex: u32 },
    /// Bits of an event flag, with where the pattern goes.
    Flag { flag: u32, pattern: u64, mode: u32, result: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Created, not started.
    New,
    Ready,
    Waiting(Wait),
    Done,
}

pub struct Thread {
    pub id: u32,
    /// The process it is of.
    pub process: u32,
    /// What a call that ended while another process ran left to write in its memory: each an
    /// address and a doubleword.
    pub(super) writes: Vec<(u32, u64)>,
    pub name: String,
    pub ppu: Ppu,
    pub priority: i32,
    pub state: State,
    /// Its stack's address and size.
    pub stack: (u32, u32),
    pub joinable: bool,
    /// What its function gave.
    pub result: u64,
    /// When its wait ends whatever it waits for, in nanoseconds.
    pub deadline: Option<u64>,
    /// What a wait that moved on to another (a condition's to its mutex's) gives in the end.
    pub pending: Option<u64>,
    /// How many times its mutex was locked when it went to wait on a condition.
    pub depth: u32,
    /// When it last ran, by the count of turns.
    turn: u64,
}

/// A module, or the program, in memory.
pub struct Loaded {
    pub id: u32,
    pub name: String,
    pub path: String,
    /// Where its first segment is.
    pub base: u32,
    /// Each loaded segment's address, size in memory and size in the file.
    pub segments: Vec<(u32, u32, u32)>,
    /// The address each of those is linked at.
    pub links: Vec<u32>,
    /// The descriptors of its start and stop functions.
    pub start: Option<u32>,
    pub stop: Option<u32>,
    pub toc: u32,
    pub started: bool,
    /// The thread-local segment of a program: its address, its bytes and its size.
    pub tls: (u32, u32, u32),
}

/// An import waiting for its module: the place of a function's descriptor address, or the list
/// of places that refer to a variable.
#[derive(Clone, Copy)]
enum Import {
    Function(u32),
    Variable(u32),
}

/// Where the console's files are on the host.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// The unpacked firmware: the folder that holds `dev_flash`.
    pub firmware: PathBuf,
    /// What the console writes: its disk and its settings. Nothing is kept without it.
    pub files: Option<PathBuf>,
}

/// Why a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The time it was given has passed.
    Time,
    /// The process ended, with its code.
    Exit(u64),
    /// Something this kernel does not do, or that the program did wrong.
    Stopped(String),
}

/// What is a process's own: its memory, what is loaded in it, and where its blocks are. The one
/// that runs has these in the kernel itself; the others wait here.
struct Process {
    id: u32,
    parent: u32,
    memory: Memory,
    modules: Vec<Loaded>,
    functions: HashMap<(String, u32), u32>,
    variables: HashMap<(String, u32), u32>,
    waiting: HashMap<(String, u32), Vec<Import>>,
    absent: Vec<(String, u32)>,
    module_area: Area,
    user_area: Area,
    mapped_area: Area,
    stack_area: Area,
    authority: u64,
}

impl Process {
    fn new(id: u32, parent: u32) -> Self {
        let mut memory = Memory::new();
        memory.map(OWN, PAGE as u32);
        // li r11, 41; sc: the call that ends a thread, with what its function gave.
        memory.set_u32(ENDS, 0x3960_0029);
        memory.set_u32(ENDS + 4, 0x4400_0002);
        // li r11, 1022; sc, and the descriptor of that.
        memory.set_u32(ENTERS, 0x3960_0000 | ENTER as u32);
        memory.set_u32(ENTERS + 4, 0x4400_0002);
        memory.set_u32(ENTERS + 16, ENTERS);
        Self {
            id,
            parent,
            memory,
            modules: Vec::new(),
            functions: HashMap::new(),
            variables: HashMap::new(),
            waiting: HashMap::new(),
            absent: Vec::new(),
            module_area: Area::new(MODULES),
            user_area: Area::new(USER),
            mapped_area: Area::new(MAPPED),
            stack_area: Area::new(STACKS),
            authority: 0,
        }
    }
}

pub struct Kernel {
    /// The process whose memory and modules these are: the one of the thread that runs.
    pub process: u32,
    /// The process that started it.
    pub(super) parent: u32,
    /// The other processes.
    parked: Vec<Process>,
    /// How many processes were started.
    processes: u32,
    /// The processes that ended, each with its code.
    pub ended: HashMap<u32, u64>,
    /// The authority each program runs with, by its path without the first stroke: what its
    /// sealed file says, and its plain one does not.
    pub authorities: HashMap<String, u64>,
    pub memory: Memory,
    pub threads: Vec<Thread>,
    /// The thread that runs, or ran last.
    pub current: usize,
    /// The time since the start, in nanoseconds.
    pub time: u64,
    turns: u64,
    /// The instructions the running thread may still run before another of its priority does.
    pub(super) left: u64,
    pub modules: Vec<Loaded>,
    /// The functions and the variables modules export, by library and number.
    functions: HashMap<(String, u32), u32>,
    variables: HashMap<(String, u32), u32>,
    waiting: HashMap<(String, u32), Vec<Import>>,
    /// The functions no module exports yet that something imports, in the order of their traps.
    absent: Vec<(String, u32)>,
    module_area: Area,
    pub(super) user_area: Area,
    pub(super) mapped_area: Area,
    stack_area: Area,
    pub(super) objects: HashMap<u32, Object>,
    /// The line to the chip of the picture and sound outputs.
    pub(super) av: super::av::Line,
    /// The graphics chip.
    pub rsx: super::rsx::Rsx,
    pub pads: super::pad::Pads,
    /// The other processors' threads.
    pub spus: super::spus::Spus,
    /// The sound output.
    pub sound: super::sound::Sound,
    /// The events of the sockets for devices that nobody has received yet.
    pub(super) usb: std::collections::VecDeque<[u64; 3]>,
    /// The storage devices a process has open, and the queue told of what was done later.
    pub(super) net: super::net::Net,
    pub(super) storage: Vec<u32>,
    pub(super) storage_queue: Option<u32>,
    /// The events of devices that were sent and not read yet: each its listener and its device.
    pub(super) announced: HashMap<u32, (u32, u32)>,
    /// The objects processes share, by their kind and key.
    pub(super) keys: HashMap<(u32, u64), u32>,
    pub(super) serial: u32,
    pub(super) places: Places,
    pub(super) files: super::files::Files,
    /// What the process mounted: each the device's name in a path, what it is of, and its file
    /// system.
    pub mounts: Vec<[String; 3]>,
    /// The authority the process's program runs with, which its sealed file says.
    pub authority: u64,
    /// The region the console is sold in, as its product code says it: 0x83 for Japan, 0x84 for
    /// North America, 0x85 for Europe.
    pub region: u8,
    /// The state of the numbers nobody can guess.
    pub(super) random: u64,
    /// What the process wrote to its terminal.
    pub tty: Vec<u8>,
    /// Says each call a thread makes, on the standard error.
    pub trace: bool,
    /// The seconds from 1970 to when the console was switched on: what its clocks count from.
    pub clock: u64,
    /// A page taken away once a time has come, so that the run stops at whatever uses it next
    /// and says where that is.
    pub pull: Option<(u32, u64)>,
    /// A thread whose calls and returns are said from a time to another, in nanoseconds.
    pub follow: Option<(u32, u64, u64)>,
    /// With `follow`: say only when the code at this address is reached, and from where. A
    /// thread's id of zero follows every thread.
    pub follow_only: Option<u32>,
    /// Each kind of call made, and how many times.
    pub counts: BTreeMap<u64, u64>,
    pub(super) exit: Option<u64>,
    /// Who compiles the processes' code for the host. Without one the interpreter runs it all.
    pub compiler: Option<Box<dyn Compiler>>,
    /// What became of the instructions the threads ran.
    pub ran: Ran,
    /// The places in code that something was written to after it was loaded: an import bound
    /// late. What was compiled of code there is of other bytes.
    touched: Vec<u32>,
    /// Whether the run says each turn.
    says_turns: bool,
}

impl Kernel {
    pub fn new(places: Places) -> Self {
        let first = Process::new(FIRST, 0);
        // The hard disk is in the console, formatted, and so are the two parts of the flash
        // memory that the system software keeps its settings in: they are there to be opened.
        for part in ["dev_hdd0", "dev_hdd1", "dev_flash2", "dev_flash3"] {
            if let Some(files) = &places.files {
                let _ = std::fs::create_dir_all(files.join(part));
            }
        }
        Self {
            process: first.id,
            parent: first.parent,
            parked: Vec::new(),
            processes: 1,
            ended: HashMap::new(),
            authorities: HashMap::new(),
            memory: first.memory,
            threads: Vec::new(),
            current: 0,
            time: 0,
            turns: 0,
            left: 0,
            modules: first.modules,
            functions: first.functions,
            variables: first.variables,
            waiting: first.waiting,
            absent: first.absent,
            module_area: first.module_area,
            user_area: first.user_area,
            mapped_area: first.mapped_area,
            stack_area: first.stack_area,
            objects: HashMap::new(),
            keys: HashMap::new(),
            av: super::av::Line::default(),
            rsx: super::rsx::Rsx::default(),
            pads: super::pad::Pads::default(),
            spus: super::spus::Spus::default(),
            sound: super::sound::Sound::default(),
            usb: std::collections::VecDeque::new(),
            net: super::net::Net::default(),
            follow: None,
            pull: None,
            follow_only: None,
            storage: Vec::new(),
            storage_queue: None,
            announced: HashMap::new(),
            serial: 0,
            files: super::files::Files::default(),
            places,
            mounts: Vec::new(),
            authority: 0,
            region: 0x84,
            random: 0x9e37_79b9_7f4a_7c15,
            tty: Vec::new(),
            trace: false,
            clock: CLOCK_STARTS,
            counts: BTreeMap::new(),
            exit: None,
            compiler: None,
            ran: Ran::default(),
            touched: Vec::new(),
            says_turns: std::env::var_os("RAS_PS3_TURNS").is_some(),
        }
    }

    /// The file on the host that a path of the console names, and whether it may be written.
    pub(super) fn host(&self, path: &str) -> Option<(PathBuf, bool)> {
        let mut parts = Vec::new();
        for part in Path::new(path).components() {
            match part {
                Component::Normal(name) => parts.push(name.to_str()?),
                Component::ParentDir => {
                    parts.pop()?;
                }
                _ => {}
            }
        }
        let (device, rest) = parts.split_first()?;
        let within = |root: &Path| rest.iter().fold(root.join(device), |path, part| path.join(part));
        match *device {
            "dev_flash" => Some((within(&self.places.firmware), false)),
            device
                if matches!(device, "dev_flash2" | "dev_flash3" | "dev_hdd0" | "dev_hdd1")
                    || self.mounts.iter().any(|m| m[0] == device) =>
            {
                // What the console has not written yet is as the firmware's package has it.
                let packaged = within(&self.places.firmware);
                match self.places.files.as_deref().map(within) {
                    Some(kept) if kept.exists() || !packaged.exists() => Some((kept, true)),
                    _ => Some((packaged, false)),
                }
            }
            _ => None,
        }
    }

    /// The path under the console's own files for a path that is to be written, with the file
    /// the firmware's package has there copied first.
    pub(super) fn host_to_write(&self, path: &str) -> Option<PathBuf> {
        let (found, writable) = self.host(path)?;
        if writable {
            return Some(found);
        }
        let device = Path::new(path).components().find_map(|part| match part {
            Component::Normal(name) => name.to_str(),
            _ => None,
        })?;
        if device == "dev_flash" {
            return None;
        }
        let kept = self.places.files.as_deref()?.join(found.strip_prefix(&self.places.firmware).ok()?);
        std::fs::create_dir_all(kept.parent()?).ok()?;
        if found.is_file() {
            std::fs::copy(&found, &kept).ok()?;
        }
        Some(kept)
    }

    /// Loads the program or the module at a path of the console, and links it with what is
    /// loaded. Gives its place among the modules.
    pub fn load(&mut self, path: &str) -> Result<usize, String> {
        let (host, _) = self.host(path).ok_or_else(|| format!("{path} is on no device"))?;
        let bytes = std::fs::read(&host).map_err(|error| format!("{}: {error}", host.display()))?;
        if bytes.starts_with(b"SCE\0") {
            return Err(format!("{path} is sealed: `ras unpack` writes it plain, with its owner's keys"));
        }
        let module = Module::read(&bytes).map_err(|error| format!("{path}: {error:#}"))?;
        if module.segments.iter().any(|segment| segment.address + segment.size > u64::from(u32::MAX)) {
            return Err(format!("{path} is linked past the process's addresses"));
        }
        let mut to: Vec<u64> = Vec::new();
        for segment in &module.segments {
            let size = segment.size.max(segment.file_size as u64) as u32;
            let at = if segment.kind != LOAD || size == 0 {
                // Nothing of it is loaded: it is where it would be, were the first one's link kept.
                to.first().copied().unwrap_or(0) + segment.address
            } else if module.relocatable {
                // Each segment of a module has its own place: they may be linked over each other.
                u64::from(self.module_area.take(size, PAGE as u32).ok_or_else(|| format!("no room for {path}"))?)
            } else {
                let (first, last) = (segment.address as u32 & !(PAGE as u32 - 1), (segment.address as u32 + size - 1) | (PAGE as u32 - 1));
                // Two segments of a program may share a page.
                self.module_area.take_at(first, last - first + 1);
                segment.address
            };
            to.push(at);
        }
        let (parts, module) = module.placed(&bytes, &to).map_err(|error| format!("{path}: {error:#}"))?;
        let base = to.first().copied().unwrap_or(0) as u32;
        // `RAS_PS3_LOADS` has a run say what it loads and where: the addresses of a module's
        // functions are those of its file from there on.
        if std::env::var_os("RAS_PS3_LOADS").is_some() {
            eprintln!("loads: {path} at {base:#x}");
        }
        let loaded: Vec<(u32, u32, u32)> = module
            .segments
            .iter()
            .zip(&to)
            .filter(|(segment, _)| segment.kind == LOAD)
            .map(|(segment, at)| (*at as u32, segment.size as u32, segment.file_size as u32))
            .collect();
        for (address, part) in parts.parts() {
            self.memory.map(*address as u32, part.len() as u32);
            self.memory.write(*address as u32, part);
        }
        let tls = module
            .segments
            .iter()
            .find(|segment| segment.kind == 7)
            .map_or((0, 0, 0), |s| (s.address as u32, s.file_size as u32, s.size as u32));
        let mut entry = Loaded {
            id: MODULE_IDS + self.modules.len() as u32 * 0x100,
            name: module.name.clone().unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path).to_owned()),
            path: path.to_owned(),
            base,
            links: module.segments.iter().filter(|segment| segment.kind == LOAD).map(|segment| segment.address as u32).collect(),
            segments: loaded,
            start: None,
            stop: None,
            toc: module.toc,
            started: !module.relocatable,
            tls,
        };
        // What it exports, and whoever waited for it.
        for library in &module.exports {
            let Some(name) = &library.name else {
                for (number, descriptor) in &library.functions {
                    match number {
                        0xbc9a_0086 => entry.start = Some(*descriptor),
                        0xab77_9874 => entry.stop = Some(*descriptor),
                        _ => {}
                    }
                }
                continue;
            };
            for (number, descriptor) in &library.functions {
                let (key, descriptor) = ((name.clone(), *number), *descriptor);
                self.functions.insert(key.clone(), descriptor);
                for import in self.waiting.remove(&key).unwrap_or_default() {
                    self.bind(import, descriptor);
                }
            }
            for (number, address) in &library.variables {
                let (key, address) = ((name.clone(), *number), *address);
                self.variables.insert(key.clone(), address);
                for import in self.waiting.remove(&key).unwrap_or_default() {
                    self.bind(import, address);
                }
            }
        }
        // What it imports: bound now, or when the module that has it comes.
        for library in &module.imports {
            let name = library.name.clone().unwrap_or_default();
            for (number, place) in &library.functions {
                let (key, import) = ((name.clone(), *number), Import::Function(*place));
                match self.functions.get(&key) {
                    Some(&descriptor) => self.bind(import, descriptor),
                    None => {
                        let trap = ABSENT + self.absent.len() as u32 * ABSENT_EACH;
                        self.memory.map(trap, ABSENT_EACH);
                        self.memory.set_u32(trap, trap + 8);
                        // tw 31, r0, r0
                        self.memory.set_u32(trap + 8, 0x7fe0_0008);
                        self.absent.push(key.clone());
                        self.bind(import, trap);
                        self.waiting.entry(key).or_default().push(import);
                    }
                }
            }
            for (number, list) in &library.variables {
                let (key, import) = ((name.clone(), *number), Import::Variable(*list));
                match self.variables.get(&key) {
                    Some(&address) => self.bind(import, address),
                    None => self.waiting.entry(key).or_default().push(import),
                }
            }
        }
        // Its code is the compiler's to know of, and so, again, is code loaded before it that
        // one of its exports was written into.
        let code: Vec<(u32, u32)> = module
            .segments
            .iter()
            .zip(&to)
            .filter(|(segment, _)| segment.kind == LOAD && segment.flags & 1 != 0)
            .map(|(segment, at)| (*at as u32, segment.file_size as u32))
            .collect();
        let mut again: Vec<(u32, u32)> = Vec::new();
        for place in std::mem::take(&mut self.touched) {
            if let Some(region) = self.memory.region(place).filter(|region| !again.contains(&(region.start, region.size))) {
                again.push((region.start, region.size));
            }
        }
        for (start, size) in again.into_iter().chain(code) {
            self.code_found(start, size);
        }
        self.modules.push(entry);
        Ok(self.modules.len() - 1)
    }

    /// Tells the compiler of code loaded in the process at hand, and takes what it has of it.
    fn code_found(&mut self, start: u32, size: u32) {
        let Some(compiler) = &mut self.compiler else { return };
        let mut bytes = vec![0; size as usize];
        if !self.memory.read(start, &mut bytes) {
            return;
        }
        let (key, functions) = compiler.found(start, &bytes);
        self.memory.found(start, size, key);
        for function in &functions {
            self.memory.take_function(function);
        }
    }

    /// Takes the functions the compiler has made since it was last asked, wherever the code
    /// they are of is loaded.
    fn compiled(&mut self) {
        let Some(compiler) = &mut self.compiler else { return };
        for (key, function) in compiler.made() {
            let memories = std::iter::once(&mut self.memory).chain(self.parked.iter_mut().map(|process| &mut process.memory));
            for memory in memories.filter(|memory| memory.regions.iter().any(|region| region.key == key)) {
                memory.take_function(&function);
            }
        }
    }

    /// Writes an export's address where an import wants it.
    fn bind(&mut self, import: Import, address: u32) {
        match import {
            Import::Function(place) => {
                self.memory.set_u32(place, address);
                self.touched.push(place);
            }
            Import::Variable(mut list) => {
                // Each reference is a kind, a place and a number to add; a kind of zero ends them.
                while let (Some(kind), Some(place), Some(added)) =
                    (self.memory.u32(list), self.memory.u32(list + 4), self.memory.u32(list + 8))
                {
                    let value = address.wrapping_add(added);
                    self.touched.push(place);
                    match kind {
                        1 => self.memory.set_u32(place, value),
                        4 => self.memory.store(place, (value as u16).to_be_bytes()),
                        6 => self.memory.store(place, ((value.wrapping_add(0x8000) >> 16) as u16).to_be_bytes()),
                        _ => break,
                    };
                    list += 12;
                }
            }
        }
    }

    /// Makes the process of a thread the one whose memory and modules the kernel has at hand.
    pub fn switch(&mut self, to: u32) {
        if to == self.process {
            return;
        }
        let Some(n) = self.parked.iter().position(|process| process.id == to) else { return };
        self.shared(false);
        let other = &mut self.parked[n];
        std::mem::swap(&mut self.process, &mut other.id);
        std::mem::swap(&mut self.parent, &mut other.parent);
        std::mem::swap(&mut self.memory, &mut other.memory);
        std::mem::swap(&mut self.modules, &mut other.modules);
        std::mem::swap(&mut self.functions, &mut other.functions);
        std::mem::swap(&mut self.variables, &mut other.variables);
        std::mem::swap(&mut self.waiting, &mut other.waiting);
        std::mem::swap(&mut self.absent, &mut other.absent);
        std::mem::swap(&mut self.module_area, &mut other.module_area);
        std::mem::swap(&mut self.user_area, &mut other.user_area);
        std::mem::swap(&mut self.mapped_area, &mut other.mapped_area);
        std::mem::swap(&mut self.stack_area, &mut other.stack_area);
        std::mem::swap(&mut self.authority, &mut other.authority);
        self.shared(true);
    }

    /// Makes a process with nothing loaded, a child of the one at hand. Gives its id.
    pub(super) fn new_process(&mut self) -> u32 {
        self.processes += 1;
        self.parked.push(Process::new(self.processes, self.process));
        self.processes
    }

    /// Starts a program as a process of its own, a child of the one that runs. Gives its id.
    pub(super) fn process(&mut self, path: &str, arguments: &[String], environment: &[String], priority: i32) -> Result<u32, String> {
        let from = self.process;
        let id = self.new_process();
        self.switch(id);
        let started = self.launch(path, arguments, environment, priority);
        self.switch(from);
        if started.is_err() {
            self.parked.retain(|process| process.id != id);
        }
        started.map(|()| id)
    }

    /// Ends a process: its threads are done, and the run is over if it is the first.
    pub(super) fn end(&mut self, process: u32, code: u64) {
        self.ended.insert(process, code);
        for thread in self.threads.iter_mut().filter(|thread| thread.process == process) {
            thread.state = State::Done;
            thread.deadline = None;
        }
        if process == FIRST {
            self.exit = Some(code);
        }
    }

    /// Starts the program at a path of the console: loads it and the kernel's own library, and
    /// makes the first thread, which starts in that library and goes on to the program.
    pub fn start(&mut self, path: &str) -> Result<(), String> {
        self.launch(path, &[], &[], 1001)
    }

    /// Starts a program in the process at hand, which has nothing loaded, with its arguments
    /// after its own path and its environment.
    fn launch(&mut self, path: &str, arguments: &[String], environment: &[String], priority: i32) -> Result<(), String> {
        self.authority = self.authorities.get(path.trim_start_matches('/')).copied().unwrap_or(0);
        let program = self.load(path)?;
        let library = self.load("/dev_flash/sys/external/liblv2.sprx")?;
        let start = self.modules[library].start.ok_or("the kernel's library has no start")?;
        let host = self.host(path).map(|(host, _)| host).unwrap_or_default();
        let entry = Module::read(&std::fs::read(host).map_err(|error| error.to_string())?).map_err(|error| error.to_string())?.entry;
        // The arguments, the program's own path first, and the environment: two lists of
        // addresses, each ended by a zero, and the texts after them.
        let block = self.user_area.take(PAGE as u32, PAGE as u32).ok_or("no room for the arguments")?;
        self.memory.map(block, PAGE as u32);
        let count = 1 + arguments.len();
        let (argv, envp) = (block, block + (count as u32 + 1) * 8);
        let mut text = envp + (environment.len() as u32 + 1) * 8;
        let texts = std::iter::once(path).chain(arguments.iter().map(String::as_str)).chain(environment.iter().map(String::as_str));
        for (n, each) in texts.enumerate() {
            // The zero between the two lists is the slot after the arguments.
            let slot = block + (n + usize::from(n >= count)) as u32 * 8;
            if text + each.len() as u32 + 1 > block + PAGE as u32 {
                return Err(format!("{path}: more arguments than a page holds"));
            }
            self.memory.write(text, each.as_bytes());
            self.memory.set_u64(slot, u64::from(text));
            text += each.len() as u32 + 1;
        }
        let thread = self.spawn(start, "main", priority, 0x10_0000, true)?;
        let tls = self.modules[program].tls;
        let id = self.threads[thread].id;
        let given = [
            count as u64,
            u64::from(argv),
            u64::from(envp),
            environment.len() as u64,
            u64::from(id),
            u64::from(tls.0),
            u64::from(tls.1),
            u64::from(tls.2),
        ];
        // The library is entered with what the program will be, and goes on to the kernel's
        // own code, which enters the program with all of it again: the library keeps only
        // some of those registers through what it does first.
        for (n, value) in given.iter().enumerate() {
            self.memory.set_u64(ENTERS + 48 + 8 * n as u32, *value);
        }
        self.memory.set_u64(ENTERS + 48 + 64, entry);
        let ppu = &mut self.threads[thread].ppu;
        ppu.r[3..11].copy_from_slice(&given);
        ppu.r[11] = u64::from(ENTERS + 16);
        // The size of the pages the program's heap is made of.
        ppu.r[12] = 0x10_0000;
        self.threads[thread].state = State::Ready;
        Ok(())
    }

    /// Makes a thread that will run the function a descriptor names. It is not started.
    pub(super) fn spawn(&mut self, descriptor: u32, name: &str, priority: i32, stack: u32, joinable: bool) -> Result<usize, String> {
        let stack = stack.max(0x4000).div_ceil(0x1000) * 0x1000;
        let (code, toc) = (self.memory.u32(descriptor), self.memory.u32(descriptor + 4));
        let (Some(code), Some(toc)) = (code, toc) else {
            return Err(format!("a thread's function at {descriptor:#x}, where nothing is"));
        };
        let at = self.stack_area.take(stack, PAGE as u32).ok_or("no room for a stack")?;
        self.memory.map(at, stack);
        let mut ppu = Ppu::new();
        ppu.pc = code;
        ppu.r[2] = u64::from(toc);
        ppu.r[1] = u64::from(at + stack - 0x70);
        ppu.lr = u64::from(ENDS);
        self.threads.push(Thread {
            id: THREADS + self.threads.len() as u32 * THREAD_STEP,
            process: self.process,
            writes: Vec::new(),
            name: name.to_owned(),
            ppu,
            priority,
            state: State::New,
            stack: (at, stack),
            joinable,
            result: 0,
            deadline: None,
            pending: None,
            depth: 0,
            turn: 0,
        });
        Ok(self.threads.len() - 1)
    }

    /// The thread of an id.
    pub(super) fn thread(&self, id: u32) -> Option<usize> {
        let n = (id.checked_sub(THREADS)? / THREAD_STEP) as usize;
        (id % THREAD_STEP == 0 && n < self.threads.len()).then_some(n)
    }

    /// The id of the thread that runs.
    pub(super) fn me(&self) -> u32 {
        self.threads[self.current].id
    }

    /// An argument of the call the running thread makes.
    pub(super) fn arg(&self, n: usize) -> u64 {
        self.threads[self.current].ppu.r[3 + n]
    }

    /// Sets what a thread's call gives.
    pub(super) fn give(&mut self, thread: usize, value: u64) {
        self.threads[thread].ppu.r[3] = value;
    }

    /// Puts the running thread to wait, until `timeout` microseconds have passed if it is not zero.
    pub(super) fn wait(&mut self, wait: Wait, timeout: u64) {
        let thread = &mut self.threads[self.current];
        thread.state = State::Waiting(wait);
        thread.deadline = (timeout != 0).then(|| self.time.saturating_add(timeout.saturating_mul(1000)));
    }

    /// Ends a thread's wait with what its call gives.
    pub(super) fn wake(&mut self, id: u32, value: u64) {
        if let Some(thread) = self.thread(id).filter(|&thread| self.threads[thread].state != State::Done) {
            let thread = &mut self.threads[thread];
            thread.ppu.r[3] = thread.pending.take().unwrap_or(value);
            thread.state = State::Ready;
            thread.deadline = None;
        }
    }

    /// Frees what a thread that is done held, and wakes who waited for it.
    pub(super) fn finish(&mut self, thread: usize, result: u64) {
        let id = self.threads[thread].id;
        self.threads[thread].state = State::Done;
        self.threads[thread].result = result;
        let (stack, size) = self.threads[thread].stack;
        if self.stack_area.give(stack).is_some() {
            self.memory.unmap(stack, size);
        }
        // Who waited for it gets what it gave, where the second argument of its call says.
        let joiners: Vec<(u32, u64)> = self
            .threads
            .iter()
            .filter(|other| other.state == State::Waiting(Wait::Join(id)))
            .map(|other| (other.id, other.ppu.r[4]))
            .collect();
        for (joiner, at) in joiners {
            self.threads[thread].joinable = false;
            if let Some(joiner) = self.thread(joiner) {
                self.threads[joiner].writes.push((at as u32, result));
            }
            self.wake(joiner, 0);
        }
    }

    /// The ready thread that runs next: the one of the highest priority, which is the lowest
    /// number; of several, the one that ran longest ago.
    fn next(&self) -> Option<usize> {
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, thread)| thread.state == State::Ready)
            .min_by_key(|(_, thread)| (thread.priority, thread.turn))
            .map(|(n, _)| n)
    }

    /// Ends the waits whose time has come.
    fn expire(&mut self) {
        for n in 0..self.threads.len() {
            if self.threads[n].deadline.is_some_and(|deadline| deadline <= self.time) {
                let State::Waiting(wait) = self.threads[n].state.clone() else { continue };
                self.threads[n].deadline = None;
                self.timed_out(n, &wait);
            }
        }
        self.timers();
    }

    /// The soonest time something happens by itself.
    fn soonest(&self) -> Option<u64> {
        self.threads.iter().filter_map(|thread| thread.deadline).chain(self.next_timer()).chain(self.rsx.next).chain(self.sound.next).min()
    }

    /// Runs the process until the time is `until`, or it ends or stops.
    pub fn run(&mut self, until: u64) -> Outcome {
        loop {
            if let Some(code) = self.exit {
                return Outcome::Exit(code);
            }
            self.expire();
            self.rsx_turn();
            self.sound_turn();
            self.compiled();
            if self.time >= until {
                return Outcome::Time;
            }
            let soonest = self.soonest().unwrap_or(u64::MAX).min(until);
            let Some(thread) = self.next() else {
                if self.threads.iter().all(|thread| thread.state == State::Done) {
                    return Outcome::Exit(0);
                }
                // With no thread of the main processor to run, the others' have the time.
                let turn = ((soonest.saturating_sub(self.time)) / EACH + 1).min(SLICE);
                match self.spu_turn(turn) {
                    Ok(true) => self.time += turn * EACH,
                    Ok(false) => self.time = soonest.max(self.time + 1),
                    Err(problem) => return Outcome::Stopped(problem),
                }
                continue;
            };
            self.switch(self.threads[thread].process);
            for (at, value) in std::mem::take(&mut self.threads[thread].writes) {
                self.memory.set_u64(at, value);
            }
            // The thread that runs goes on, unless its turn is over or one before it is ready.
            let running = &self.threads[self.current];
            let thread = if self.left > 0 && running.state == State::Ready && running.priority <= self.threads[thread].priority {
                self.switch(running.process);
                self.current
            } else {
                self.left = SLICE;
                self.turns += 1;
                self.threads[thread].turn = self.turns;
                self.threads[thread].ppu.forget();
                thread
            };
            self.current = thread;
            if let Some((at, when)) = self.pull {
                if self.time >= when && self.threads[thread].process == self.threads[0].process && self.memory.mapped(at) {
                    self.memory.take(at);
                    self.pull = None;
                }
            }
            let budget = ((soonest - self.time) / EACH + 1).min(self.left);
            let running = &mut self.threads[thread];
            running.ppu.time = (u128::from(self.time) * u128::from(TIME_BASE) / 1_000_000_000) as u64;
            let before = running.ppu.steps;
            let followed = self.follow.is_some_and(|(id, from, to)| (id == 0 || id == running.id) && (from..to).contains(&self.time));
            // Compiled functions run it where there are any; following a thread reads each of
            // its instructions, which only the interpreter shows.
            let began = std::time::Instant::now();
            let stop = if followed {
                self.run_followed(thread, budget)
            } else if self.compiler.is_some() {
                self.memory.run(&mut running.ppu, budget, &mut self.ran)
            } else {
                running.ppu.run(&mut self.memory, budget)
            };
            self.ran.spent += began.elapsed();
            self.ran.turns += 1;
            if !self.ran.places.is_empty() {
                self.code_met();
            }
            let steps = self.threads[thread].ppu.steps - before;
            // `RAS_PS3_TURNS` has a run say every turn a thread is given: the thread, the
            // instructions it ran, where it is after them and why it stopped. Two runs that
            // part do so at the first line that differs.
            if self.says_turns {
                let running = &self.threads[thread];
                eprintln!("turn: {:x} {steps} of {budget} at {:x} {stop:?}", running.id, running.ppu.pc);
            }
            self.time += steps * EACH;
            self.ran.all += steps;
            self.left = self.left.saturating_sub(steps);
            let problem = match stop {
                Stop::Budget => None,
                Stop::Call => {
                    let number = self.threads[thread].ppu.r[11];
                    *self.counts.entry(number).or_default() += 1;
                    self.call(number).err()
                }
                Stop::Trap => {
                    let pc = self.threads[thread].ppu.pc;
                    let absent = pc
                        .checked_sub(ABSENT + 8)
                        .filter(|offset| offset % ABSENT_EACH == 0)
                        .and_then(|offset| self.absent.get((offset / ABSENT_EACH) as usize));
                    Some(match absent {
                        Some((library, number)) => format!("called {number:#010x} of {library}, which no module loaded exports"),
                        None => "a trap".to_owned(),
                    })
                }
                Stop::Fault(address) => Some(format!("used {address:#x}, where nothing is mapped")),
                Stop::Unknown(word) => Some(format!("met {word:08x}, which is no instruction this has")),
            };
            if let Some(problem) = problem {
                return Outcome::Stopped(format!("{problem}\n{}{}", self.describe(thread), self.unbound()));
            }
            // The other processors run beside the main one, for as long as it did.
            if let Err(problem) = self.spu_turn(steps) {
                return Outcome::Stopped(problem);
            }
        }
    }

    /// Tells the compiler of the places the thread that ran came to with no function to enter.
    fn code_met(&mut self) {
        let mut places = std::mem::take(&mut self.ran.places);
        if let Some(compiler) = &mut self.compiler {
            while let Some(&place) = places.first() {
                let Some(region) = self.memory.region(place) else {
                    places.remove(0);
                    continue;
                };
                let within = |at: &u32| *at >= region.start && *at - region.start < region.size;
                let of: Vec<u32> = places.iter().copied().filter(within).collect();
                compiler.met(region.key, &of);
                places.retain(|at| !within(at));
            }
        }
        places.clear();
        self.ran.places = places;
    }

    /// Runs a thread as `Ppu::run` does, and says each call its code makes and each return, on
    /// the standard error: to read what a stretch of a program does.
    fn run_followed(&mut self, thread: usize, budget: u64) -> Stop {
        for _ in 0..budget {
            let (pc, lr) = (self.threads[thread].ppu.pc, self.threads[thread].ppu.lr);
            let stop = self.threads[thread].ppu.run(&mut self.memory, 1);
            let ppu = &self.threads[thread].ppu;
            if let Some(only) = self.follow_only {
                if ppu.pc == only && ppu.pc != pc.wrapping_add(4) {
                    let from = self.callers(ppu, 6).join(" < ");
                    eprintln!(
                        "    [{}] {:#x} is at {} with {:x?}, from {} < {from}",
                        self.time / 1000,
                        self.threads[thread].id,
                        self.place(only),
                        &ppu.r[3..7],
                        self.place(ppu.lr as u32)
                    );
                }
            } else if ppu.lr as u32 == pc.wrapping_add(4) && lr != ppu.lr && ppu.pc != pc.wrapping_add(4) {
                eprintln!("    {} calls {} with {:x?}", self.place(pc), self.place(ppu.pc), &ppu.r[3..7]);
            } else if ppu.pc == lr as u32 && ppu.pc != pc.wrapping_add(4) {
                eprintln!("    {} returns {:#x}", self.place(pc), ppu.r[3]);
            }
            if !matches!(stop, Stop::Budget) {
                return stop;
            }
        }
        Stop::Budget
    }

    /// The variables something loaded imports that no module exports, as a line to end a report
    /// with: a program that reads one reads nothing.
    fn unbound(&self) -> String {
        let mut names: Vec<String> = self
            .waiting
            .iter()
            .filter(|(_, imports)| imports.iter().any(|import| matches!(import, Import::Variable(_))))
            .map(|((library, number), _)| format!("{library} {number:#010x}"))
            .collect();
        names.sort();
        if names.is_empty() { String::new() } else { format!("\nvariables imported that nothing exports: {}", names.join(", ")) }
    }

    /// The time as the processors' time base counts it.
    pub(super) fn ticks(&self) -> u64 {
        (u128::from(self.time) * u128::from(TIME_BASE) / 1_000_000_000) as u64
    }

    /// The module that holds an address, with the address within it.
    pub fn place(&self, address: u32) -> String {
        // By the address it is linked at, which is what a listing of its file shows.
        self.modules
            .iter()
            .find_map(|module| {
                let n = module.segments.iter().position(|&(at, size, _)| address >= at && address - at < size)?;
                Some(format!("{address:#x} ({}+{:#x})", module.name, address - module.segments[n].0 + module.links[n]))
            })
            .unwrap_or_else(|| format!("{address:#x}"))
    }

    /// A thread, for a message: where it is and what its registers hold.
    pub fn describe(&self, thread: usize) -> String {
        let thread = &self.threads[thread];
        let ppu = &thread.ppu;
        let mut text =
            format!("thread {:#x} {:?} at {}, called from {}", thread.id, thread.name, self.place(ppu.pc), self.place(ppu.lr as u32));
        for row in 0..8 {
            text.push_str("\n ");
            for n in row * 4..row * 4 + 4 {
                text.push_str(&format!(" r{n:<2} {:016x}", ppu.r[n]));
            }
        }
        text.push_str(&format!("\n  callers: {}", self.callers(ppu, 12).join(" < ")));
        text
    }

    /// Who called the code a thread is in, nearest first, by the chain of the stack's frames.
    pub fn callers(&self, ppu: &Ppu, most: usize) -> Vec<String> {
        let mut frame = ppu.r[1] as u32;
        let mut callers = Vec::new();
        for _ in 0..most {
            let Some(next) = self.memory.u64(frame).map(|next| next as u32) else { break };
            if next == 0 {
                break;
            }
            if let Some(caller) = self.memory.u64(next.wrapping_add(16)) {
                callers.push(self.place(caller as u32));
            }
            frame = next;
        }
        callers
    }
}
