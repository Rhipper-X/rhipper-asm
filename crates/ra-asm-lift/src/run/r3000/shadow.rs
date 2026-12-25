//! What one of two machines that run side by side tells of itself: every call of a function the
//! list names and every return from one, as the processor comes to them, and with each what the
//! program has stored since the last, to RAM or a device. `ras shadow` starts the two, the program
//! and the same program with functions rebuilt, and finds where they part.
//!
//! `RA_SHADOW` is `<port>|<functions>|<places>|<same>|<event>|<file>`: where to tell it, the list of the
//! functions, where the rebuilt ones are now, empty for the program as it was, and the functions
//! (by commas) whose result is made the same in both, as they read a clock; the last two,
//! which may be left out, have the RAM written to a file at that call or return of the program.
//! `RA_SHADOW_FROM` is the executable of a program the BIOS loads from a disc: it is put over the one
//! the BIOS loaded as that starts, and nothing before is told. The BIOS's shell is left at once, for
//! the disc to start without its logo. `RA_SHADOW_RAM` names functions (by commas) the program's main
//! loop calls once a round: at each call of one all the RAM that changed is told, with who stored it, instead of
//! the calls. Such a run has no lifted code: the processor runs all of it, so that an entry is seen however it is come to.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write;

use ra_asm_ir::interp::Vm;

/// A store: where, by the physical address with the size's logarithm in the two bits above it,
/// what, and the instruction that made it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Store {
    pub at: u32,
    pub value: u32,
    pub pc: u32,
}

/// How many stores are told one by one between two events; the rest only by their number.
pub const STORES: usize = 48;
/// Where the ROM's shell runs in RAM, and where the ROM keeps it.
const SHELL: u32 = 0x3_0000;
const SHELL_IN_ROM: u32 = 0xbfc1_8000;
/// The writer of stores no function of the list made.
pub const NOBODY: u16 = u16::MAX;

/// A call or a return as it is told: fifty-six bytes, each number little-endian, and twelve for
/// each of its stores.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Event {
    /// Whether it is a return.
    pub returns: bool,
    /// Whether an interrupt's handler made it.
    pub interrupt: bool,
    /// [`PASS`] or [`STANDS`] for what is no call or return.
    pub mark: u8,
    /// The function, by its line in the list.
    pub function: u16,
    /// How many calls it is in.
    pub depth: u32,
    /// Where the call came from.
    pub from: u32,
    pub sp: u32,
    /// The arguments, or the result first.
    pub values: [u32; 8],
    /// The function that ran up to here, how many stores it made since the event before this one,
    /// and the first of them. Those to its own stack do not count.
    pub writer: u16,
    pub wrote: u32,
    pub stores: Vec<Store>,
}

/// The RAM's changed words up to a pass of the main loop, as stores: `values` has the pass, and
/// whether these are the last of its words.
pub const PASS: u8 = 1;
/// Where a program stands that took a fault or makes no more passes: `values` has the exception's
/// code, or [`NO_PASS`], the instruction, and the functions it is in, the innermost first.
pub const STANDS: u8 = 2;
pub const NO_PASS: u32 = 99;
/// A store to a word that is watched (`RA_SHADOW_WATCH`, by commas): `values` has where, what, the
/// instruction, and the functions it is in.
pub const STORED: u8 = 3;
/// The writer of a word that was stored by the stack pointer.
pub const ON_STACK: u32 = 1;
/// How many instructions without a pass are too many.
const LONG: u64 = 40_000_000;

impl Event {
    pub const SIZE: usize = 56;

    pub fn bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[0] = u8::from(self.returns);
        out[1] = u8::from(self.interrupt) | self.mark << 1;
        out[2..4].copy_from_slice(&self.function.to_le_bytes());
        for (n, word) in [self.depth, self.from, self.sp].into_iter().chain(self.values).enumerate() {
            out[4 + 4 * n..8 + 4 * n].copy_from_slice(&word.to_le_bytes());
        }
        out[48..52].copy_from_slice(&self.wrote.to_le_bytes());
        out[52..54].copy_from_slice(&self.writer.to_le_bytes());
        out[54..56].copy_from_slice(&(self.stores.len() as u16).to_le_bytes());
        out
    }

    /// How many bytes of stores follow the event's own.
    pub fn follow(bytes: &[u8; Self::SIZE]) -> usize {
        12 * usize::from(u16::from_le_bytes([bytes[54], bytes[55]]))
    }

    /// Takes in the stores that followed.
    pub fn take(&mut self, bytes: &[u8]) {
        let (stores, _) = bytes.as_chunks::<12>();
        let word = |b: &[u8; 12], n: usize| u32::from_le_bytes([b[n], b[n + 1], b[n + 2], b[n + 3]]);
        self.stores = stores.iter().map(|b| Store { at: word(b, 0), value: word(b, 4), pc: word(b, 8) }).collect();
    }

    pub fn of(bytes: &[u8; Self::SIZE]) -> Self {
        let word = |n: usize| u32::from_le_bytes([bytes[4 + 4 * n], bytes[5 + 4 * n], bytes[6 + 4 * n], bytes[7 + 4 * n]]);
        Self {
            returns: bytes[0] != 0,
            interrupt: bytes[1] & 1 != 0,
            mark: bytes[1] >> 1,
            function: u16::from_le_bytes([bytes[2], bytes[3]]),
            depth: word(0),
            from: word(1),
            sp: word(2),
            values: std::array::from_fn(|n| word(3 + n)),
            wrote: word(11),
            writer: u16::from_le_bytes([bytes[52], bytes[53]]),
            stores: vec![],
        }
    }
}

/// A function of the list.
#[derive(Debug, Clone)]
pub struct Listed {
    pub address: u32,
    pub name: String,
    /// How many arguments it takes, where that is known.
    pub params: Option<usize>,
    /// Whether it gives a result, where that is known.
    pub returns: bool,
    /// Whether it is a function at all, and not the end of another's.
    pub whole: bool,
    /// Whether it is the program's own in both.
    pub kept: bool,
}

/// What a function that reads a clock gives in both.
const SAME: u32 = 0x321;

/// The functions of a list: `<address> <size> <name> <params or ?> <returns> [why it is kept]`.
pub fn list(text: &str) -> Vec<Listed> {
    let line = |line: &str| {
        let mut words = line.split_whitespace();
        let address = u32::from_str_radix(words.next()?.trim_start_matches("0x"), 16).ok()?;
        let name = words.nth(1)?.to_owned();
        let params = words.next()?.parse().ok();
        let returns = words.next()? == "1" && params.is_some();
        let why = words.collect::<Vec<_>>().join(" ");
        Some(Listed { address, name, params, returns, whole: !why.contains("stack"), kept: !why.is_empty() })
    };
    text.lines().filter_map(line).collect()
}

/// What a thread of the program was in the middle of: its calls, how many stores it made since the
/// last event, and the first of them.
#[derive(Default)]
struct Thread {
    open: Vec<Open>,
    wrote: u32,
    stores: Vec<Store>,
}

struct Open {
    function: u16,
    link: u32,
    sp: u32,
}

struct Teller {
    to: std::io::BufWriter<std::net::TcpStream>,
    listed: Vec<Listed>,
    entries: HashMap<u32, u16>,
    now: Thread,
    /// The exceptions being handled: what each came into, whether an interrupt's handler ran
    /// before it, and the kernel's block of the thread it was taken in.
    exceptions: Vec<(Thread, bool, u32)>,
    /// The threads that wait, by their block.
    threads: HashMap<u32, Thread>,
    /// Whether a program lies where the ROM's shell was.
    replaced: bool,
    /// The loaded program the list is of, until the processor comes to its entry.
    from: Option<Program>,
    /// What such a program has at each function as it starts: other code may be there later.
    first: HashMap<u32, [u32; 4]>,
    /// Those whose result is made the same, and for how many more calls.
    same: Vec<(u16, u64)>,
    interrupt: bool,
    /// The program's calls and returns so far, and the one to write the RAM at.
    count: u64,
    keep: Option<(u64, String)>,
    ram: Option<Ram>,
}

/// The RAM as it was told last, by words, and the instruction that stored each word last.
struct Ram {
    /// The functions of the main loop.
    at: Vec<u16>,
    passes: u32,
    told: Vec<u32>,
    writers: Vec<u32>,
    /// The instructions since the last pass.
    since: u64,
    /// The words whose every store is told.
    watched: Vec<u32>,
    /// The functions to call as a pass ends (`RA_SHADOW_CALL`, `<pass>:<function>:<argument>` by
    /// commas): what the program does only late in a run can be had at once.
    calls: Vec<(u32, u32, u32)>,
}

thread_local! {
    static TELLER: RefCell<Option<Teller>> = RefCell::new(Teller::start());
}

/// Whether this run is one of the two.
pub(in crate::run) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RA_SHADOW").is_some())
}

impl Teller {
    fn start() -> Option<Self> {
        let told = std::env::var("RA_SHADOW").ok()?;
        let mut parts = told.split('|');
        let port: u16 = parts.next()?.parse().ok()?;
        let listed = list(&std::fs::read_to_string(parts.next()?).ok()?);
        let places = parts.next().filter(|p| !p.is_empty()).and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let places: HashMap<&str, u32> = places
            .lines()
            .filter_map(|l| l.split_once(' '))
            .filter_map(|(name, at)| Some((name, u32::from_str_radix(at.trim().trim_start_matches("0x"), 16).ok()?)))
            .collect();
        let same = parts.next().unwrap_or_default();
        let same = same
            .split(',')
            .map(|name| name.split_once(':').map_or((name, u64::MAX), |(name, count)| (name, count.parse().unwrap_or(u64::MAX))))
            .filter_map(|(name, count)| Some((listed.iter().position(|f| f.name == name)? as u16, count)))
            .collect();
        let keep = parts.next().and_then(|n| n.parse().ok()).zip(parts.next().map(str::to_owned));
        let mut entries = HashMap::new();
        for (n, f) in listed.iter().enumerate().filter(|(_, f)| f.whole) {
            let at = places.get(f.name.as_str()).copied().unwrap_or(f.address);
            entries.insert(at & 0x1fff_ffff, n as u16);
        }
        let ram = std::env::var("RA_SHADOW_RAM").ok();
        let ram = ram
            .map(|names| (0..listed.len() as u16).filter(|&n| names.split(',').any(|name| listed[usize::from(n)].name == name)).collect());
        let watched = std::env::var("RA_SHADOW_WATCH").unwrap_or_default();
        let watched: Vec<u32> = watched
            .split(',')
            .filter_map(|at| u32::from_str_radix(at.trim_start_matches("0x"), 16).ok())
            .map(|at| at & 0x1f_fffc)
            .collect();
        let calls = std::env::var("RA_SHADOW_CALL").unwrap_or_default();
        let calls: Vec<(u32, u32, u32)> = calls
            .split(',')
            .filter_map(|call| {
                let mut parts = call.split(':');
                let (pass, name, argument) = (parts.next()?.parse().ok()?, parts.next()?, parts.next()?.parse().ok()?);
                let own = listed.iter().find(|f| f.name == name)?.address;
                Some((pass, places.get(name).copied().unwrap_or(own), argument))
            })
            .collect();
        let ram = ram.map(|at| Ram { calls, watched, at, passes: 0, told: vec![0; 0x8_0000], writers: vec![0; 0x8_0000], since: 0 });
        if ram.is_some() {
            ra_asm_platform::host::ROUND.store(0, std::sync::atomic::Ordering::Relaxed);
        }
        let to = std::io::BufWriter::with_capacity(1 << 16, std::net::TcpStream::connect(("127.0.0.1", port)).ok()?);
        Some(Self {
            to,
            listed,
            entries,
            now: Thread::default(),
            exceptions: vec![],
            threads: HashMap::new(),
            replaced: false,
            from: std::env::var_os("RA_SHADOW_FROM").and_then(|path| Program::of(&std::fs::read(path).ok()?)),
            first: HashMap::new(),
            same,
            interrupt: false,
            count: 0,
            keep,
            ram,
        })
    }

    fn store(&mut self, at: u32, size: u32, value: u32, pc: u32, sp: u32) {
        if self.from.is_some() {
            return;
        }
        if let Some(ram) = &mut self.ram {
            if at & 0x1fff_ffff < 0x80_0000 {
                // On whichever stack it runs, an interrupt's too.
                let stack = (at & 0x1f_ffff).wrapping_sub(sp & 0x1f_ffff).wrapping_add(0x40) < 0x440;
                ram.writers[(at & 0x1f_ffff) as usize / 4] = if stack { ON_STACK } else { pc };
                if ram.watched.contains(&(at & 0x1f_fffc)) {
                    let mut values = [u32::from(NOBODY); 8];
                    (values[0], values[1], values[2]) = (at, value, pc);
                    for (value, open) in values[3..].iter_mut().zip(self.now.open.iter().rev()) {
                        *value = open.function.into();
                    }
                    self.send(&Event { mark: STORED, values, interrupt: self.interrupt, ..Event::default() });
                }
            }
            return;
        }
        // A loaded program's stores are its own business.
        if self.replaced && (SHELL..0x80_0000).contains(&(pc & 0x1fff_ffff)) {
            return;
        }
        let (place, stack) = (at & 0x1fff_ffff, sp & 0x1fff_ffff);
        // The kernel's own stack has its variables right above it.
        let reach = if stack < 0x1_0000 { 0x200 } else { 0x4000 };
        if place < 0x80_0000 && place.wrapping_sub(stack).wrapping_add(0x40) < reach {
            return;
        }
        self.now.wrote += 1;
        if self.now.stores.len() < STORES {
            self.now.stores.push(Store { at: place | size << 29, value, pc });
        }
    }

    fn send(&mut self, event: &Event) {
        let mut bytes = event.bytes().to_vec();
        for word in event.stores.iter().flat_map(|s| [s.at, s.value, s.pc]) {
            bytes.extend(word.to_le_bytes());
        }
        // The other end has heard enough.
        if self.to.write_all(&bytes).is_err() {
            std::process::exit(0);
        }
    }

    /// The main loop came round: tells every word of the RAM that is another than the last time.
    fn pass(&mut self, function: u16, sp: u32) {
        let Some(ram) = &mut self.ram else { return };
        ram.passes += 1;
        ram.since = 0;
        // SAFETY: the run mapped and committed the console's RAM there, all of it, and nothing
        // writes it while the processor is between two instructions.
        let now = unsafe { std::slice::from_raw_parts(crate::run::PSX_RAM as usize as *const u32, 0x8_0000) };
        let mut stores = Vec::new();
        for (n, (told, &now)) in ram.told.iter_mut().zip(now).enumerate() {
            if std::mem::replace(told, now) != now {
                stores.push(Store { at: 4 * n as u32, value: now, pc: ram.writers[n] });
            }
        }
        let pass = ram.passes;
        ra_asm_platform::host::ROUND.store(pass.into(), std::sync::atomic::Ordering::Relaxed);
        let mut parts = stores.chunks(60_000).peekable();
        loop {
            let part = parts.next().unwrap_or_default().to_vec();
            let last = parts.peek().is_none();
            self.send(&Event { mark: PASS, function, sp, values: [pass, last.into(), 0, 0, 0, 0, 0, 0], stores: part, ..Event::default() });
            if last {
                break;
            }
        }
        let _ = self.to.flush();
    }

    /// Tells where the program stands.
    fn stand(&mut self, code: u32, pc: u32) {
        let mut values = [u32::from(NOBODY); 8];
        (values[0], values[1]) = (code, pc);
        for (value, open) in values[2..].iter_mut().zip(self.now.open.iter().rev()) {
            *value = open.function.into();
        }
        self.send(&Event { mark: STANDS, values, ..Event::default() });
        let _ = self.to.flush();
    }

    fn tell(&mut self, mut event: Event, writer: Option<u16>) {
        if self.ram.is_some() {
            return;
        }
        event.writer = writer.unwrap_or(NOBODY);
        event.wrote = std::mem::take(&mut self.now.wrote);
        event.stores = std::mem::take(&mut self.now.stores);
        if !event.interrupt {
            if let Some((at, path)) = &self.keep
                && *at == self.count
            {
                // SAFETY: the run mapped and committed the console's RAM there, all of it.
                let ram = unsafe { std::slice::from_raw_parts(crate::run::PSX_RAM as usize as *const u8, 0x20_0000) };
                let _ = std::fs::write(path, ram);
            }
            self.count += 1;
        }
        self.send(&event);
    }

    fn at(&mut self, vm: &mut Vm<'_>, pc: u32, r: &mut [u32; 32]) {
        if let Some(from) = &self.from {
            if pc & 0x1fff_ffff == SHELL {
                // `jr ra`, and nothing in its slot.
                put(pc, &0x03e0_0008_u64.to_le_bytes());
            }
            if from.entry != pc {
                return;
            }
            put(from.at, &from.text);
            self.from = None;
            self.first = self.entries.keys().map(|&at| (at, words(vm, 0x8000_0000 | at))).collect();
        }
        if let Some(ram) = &mut self.ram {
            ram.since += 1;
            if ram.since.is_multiple_of(LONG) {
                self.stand(NO_PASS, pc);
            }
        }
        while let Some(top) = self.now.open.last()
            && top.link == pc
            && top.sp == r[29]
        {
            let function = top.function;
            self.now.open.pop();
            if let Some((_, left)) = self.same.iter_mut().find(|(f, left)| *f == function && *left > 0) {
                *left -= 1;
                r[2] = SAME;
            }
            let mut values = [0; 8];
            values[0] = r[2];
            let depth = self.now.open.len() as u32;
            self.tell(
                Event { returns: true, interrupt: self.interrupt, function, depth, from: pc, sp: r[29], values, ..Event::default() },
                Some(function),
            );
        }
        let Some(&function) = self.entries.get(&(pc & 0x1fff_ffff)) else { return };
        if !self.stands(vm, pc) {
            self.replaced = self.first.is_empty();
            return;
        }
        if self.ram.as_ref().is_some_and(|ram| ram.at.contains(&function)) {
            self.pass(function, r[29]);
            let ram = self.ram.as_ref().expect("a pass is told of the RAM");
            if let Some(&(_, to, argument)) = ram.calls.iter().find(|(pass, ..)| *pass == ram.passes) {
                r[31] = detour(to, argument, r[31]);
            }
        }
        // A loop to the function's own first instruction is no call of it.
        if self.now.open.last().is_some_and(|top| top.function == function && top.link == r[31] && top.sp == r[29]) {
            return;
        }
        // What was left without a return.
        while self.now.open.last().is_some_and(|top| top.sp < r[29]) {
            self.now.open.pop();
        }
        let params = self.listed[usize::from(function)].params.unwrap_or(0).min(8);
        let mut values = [0; 8];
        for (n, value) in values.iter_mut().enumerate().take(params) {
            *value = if n < 4 { r[4 + n] } else { super::fetch(vm, r[29].wrapping_add(4 * n as u32)).unwrap_or(0) };
        }
        let depth = self.now.open.len() as u32;
        let writer = self.now.open.last().map(|top| top.function);
        self.tell(
            Event { returns: false, interrupt: self.interrupt, function, depth, from: r[31], sp: r[29], values, ..Event::default() },
            writer,
        );
        self.now.open.push(Open { function, link: r[31], sp: r[29] });
    }

    /// Whether the function that was at `pc` still is: the shell's RAM is a loaded program's
    /// later, whose code has nothing to do with the list.
    fn stands(&self, vm: &mut Vm<'_>, pc: u32) -> bool {
        let place = pc & 0x1fff_ffff;
        if let Some(first) = self.first.get(&place) {
            return *first == words(vm, pc);
        }
        if !(SHELL..0x80_0000).contains(&place) {
            return true;
        }
        !self.replaced
            && (0..16).step_by(4).all(|n| super::fetch(vm, pc + n).ok() == super::fetch(vm, SHELL_IN_ROM + (place - SHELL) + n).ok())
    }
}

fn with(what: impl FnOnce(&mut Teller)) {
    TELLER.with(|teller| {
        if let Some(teller) = teller.borrow_mut().as_mut() {
            what(teller);
        }
    });
}

/// The processor comes to the instruction at `pc`, which is in no delay slot.
pub(super) fn at(vm: &mut Vm<'_>, pc: u32, r: &mut [u32; 32]) {
    with(|teller| teller.at(vm, pc, r));
}

/// The instruction at `pc` stores the low bytes of `value`, two to the `size`, at `at`.
pub(super) fn store(at: u32, size: u32, value: u32, pc: u32, sp: u32) {
    with(|teller| teller.store(at, size, value, pc, sp));
}

/// The exception `code` is taken at `address`: an interrupt comes whenever it does.
pub(super) fn exception(code: u32, address: u32) {
    let interrupt = code == super::INTERRUPT;
    with(|teller| {
        if !interrupt && code != super::SYSCALL && teller.ram.is_some() && teller.from.is_none() {
            teller.stand(code, address);
        }
        let thread = std::mem::take(&mut teller.now);
        teller.exceptions.push((thread, teller.interrupt, thread_block()));
        teller.interrupt |= interrupt;
    });
}

/// The handler of the last exception is through.
pub(super) fn over() {
    with(|teller| {
        if let Some((thread, interrupt, block)) = teller.exceptions.pop() {
            (teller.now, teller.interrupt) = (thread, interrupt);
            let next = thread_block();
            if next != block {
                let next = teller.threads.remove(&next).unwrap_or_default();
                teller.threads.insert(block, std::mem::replace(&mut teller.now, next));
            }
        }
    });
}

/// An executable: where it starts, where its bytes go, and these.
struct Program {
    entry: u32,
    at: u32,
    text: Vec<u8>,
}

impl Program {
    fn of(file: &[u8]) -> Option<Self> {
        let exe = ra_asm_format::psx::PsxExe::parse(file).ok()?;
        let (at, size) = exe.text;
        let text = file.get(0x800..0x800 + size as usize)?.to_vec();
        Some(Self { entry: exe.pc, at, text })
    }
}

/// Puts code into RAM the kernel leaves alone that calls `to` with `argument` and goes on at
/// `back` with the result there was before; gives where it is.
fn detour(to: u32, argument: u32, back: u32) -> u32 {
    const PLACE: u32 = 0x8000_c100;
    let code = [
        0x27bd_ffd8,                        // addiu sp, sp, -40
        0xafa2_0020,                        // sw v0, 32(sp)
        0x2405_0000,                        // li a1, 0
        0x3c04_0000 | argument >> 16,       // lui a0
        0x0c00_0000 | to >> 2 & 0x3ff_ffff, // jal
        0x3484_0000 | argument & 0xffff,    // ori a0, a0
        0x8fa2_0020,                        // lw v0, 32(sp)
        0x3c08_0000 | back >> 16,           // lui t0
        0x3508_0000 | back & 0xffff,        // ori t0, t0
        0x0100_0008,                        // jr t0
        0x27bd_0028,                        // addiu sp, sp, 40
    ];
    put(PLACE, &code.map(u32::to_le_bytes).concat());
    PLACE
}

/// Writes `bytes` into the console's RAM at `at`.
fn put(at: u32, bytes: &[u8]) {
    let at = (at & 0x1f_ffff) as usize;
    assert!(at + bytes.len() <= 0x20_0000, "the program is larger than the RAM");
    // SAFETY: the run mapped and committed the console's RAM there, the bytes end inside it, and
    // nothing holds a reference into it while the processor is between two instructions.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), (crate::run::PSX_RAM as usize + at) as *mut u8, bytes.len()) };
}

/// The first instructions at `at`.
fn words(vm: &mut Vm<'_>, at: u32) -> [u32; 4] {
    std::array::from_fn(|n| super::fetch(vm, at + 4 * n as u32).unwrap_or(0))
}

/// The kernel's block of the thread that runs: what the process block its table of tables names
/// points to.
fn thread_block() -> u32 {
    let word = |at: u32| {
        let at = crate::run::PSX_RAM + u64::from(at & 0x1f_fffc);
        // SAFETY: the run mapped and committed the console's RAM there, and the masked address is
        // a word inside it.
        unsafe { std::ptr::read_unaligned(at as usize as *const u32) }
    };
    word(word(0x108))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_read_as_it_was_told() {
        let stores = vec![Store { at: 0x5f80_1810, value: 7, pc: 0x8000_1000 }];
        let event = Event {
            returns: true,
            interrupt: true,
            mark: STANDS,
            function: 513,
            depth: 3,
            from: 0x8000_1234,
            sp: 0x801f_ff00,
            values: [1, 2, 3, 4, 5, 6, 7, 8],
            writer: 9,
            wrote: 70,
            stores,
        };
        let bytes = event.bytes();
        let mut read = Event::of(&bytes);
        assert_eq!(Event::follow(&bytes), 12);
        read.take(&[0x5f80_1810u32, 7, 0x8000_1000].map(u32::to_le_bytes).concat());
        assert_eq!(read, event);
    }

    #[test]
    fn a_list_says_what_is_known_of_each() {
        let listed = list(
            "0x80001d8c 112 OpenEvent 4 1\n0x80000c80 700 ExceptionHandler ? 1 coprocessor 0\n0x80005678 4 F_80005678 ? 1 it leaves another stack\n",
        );
        assert_eq!((listed[0].params, listed[0].returns, listed[0].whole), (Some(4), true, true));
        assert_eq!((listed[1].params, listed[1].returns, listed[1].whole), (None, false, true));
        assert!(!listed[2].whole);
    }
}
