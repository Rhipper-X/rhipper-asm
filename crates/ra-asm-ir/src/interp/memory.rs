//! The memory of a run: a flat address space over regions of the host's own memory.
//!
//! Every address a lifted program computes is a host address, so the host's DLLs can be called
//! with the program's pointers as they are. The regions (the image at its base, the stacks, the
//! heap, the globals) are the host's allocations, registered here; an access outside them asks the
//! probe, which the host answers from its own knowledge of the process (a page a DLL handed the
//! program), and faults when nothing is there, naming the address.
//!
//! A region may instead hold its bytes itself ([`Region::owned`]), at addresses that are another
//! process's: a replay of a recorded function runs over those, and calls no DLL.

use std::collections::{BTreeMap, BTreeSet};

use super::Stop;

/// How the fault of an access to no region ends: the program's access violation, which the host
/// tells from the interpreter's own faults by it.
pub const UNMAPPED: &str = ", which is not mapped";

/// A range of the address space the program may touch.
#[derive(Debug, Clone)]
pub struct Region {
    pub start: u64,
    pub len: u64,
    pub name: String,
    /// The bytes of a region the memory holds itself; none for a range of the host's own memory.
    bytes: Option<Vec<u8>>,
}

impl Region {
    pub fn new(start: u64, len: u64, name: &str) -> Self {
        Self { start, len, name: name.to_owned(), bytes: None }
    }

    /// A region whose bytes the memory holds itself, zeroed: a range of a program's addresses
    /// that are not this process's to map, as a replay of a recorded function gives them back.
    pub fn owned(start: u64, len: u64, name: &str) -> Self {
        Self { start, len, name: name.to_owned(), bytes: Some(vec![0; len as usize]) }
    }

    fn holds(&self, address: u64, len: u64) -> bool {
        address >= self.start && address.saturating_add(len) <= self.start.saturating_add(self.len)
    }
}

/// What the host answers for an address outside every region: the committed range it lies in.
pub type Probe = Box<dyn FnMut(u64) -> Option<Region>>;

/// A range of a machine's device registers, which hold no memory: a read asks the device for the
/// register's value and a write hands it the bytes, as the console's hardware takes them.
pub trait Device {
    fn read(&mut self, address: u64, buf: &mut [u8]);
    fn write(&mut self, address: u64, bytes: &[u8]);

    /// Right before a read: how far the program is, for a device whose registers read the time
    /// (a timer), which brings its machine's clock up to the read's instruction.
    fn reach(&mut self, _now: Now) {}

    /// A read of the word a merging load keeps part of ([`Memory::read_part`]): the whole word's
    /// bytes, for a device that times its reads by their width to time as the part.
    fn read_part(&mut self, address: u64, buf: &mut [u8]) {
        self.read(address, buf);
    }
}

/// How far a program is, as the memory has it at a read: its instructions run so far, the
/// instruction reading with them, its loads of the ranges the memory counts and the cycles of
/// them the instructions after them hid ([`Memory::hidden`]), and the cycles it waited for its
/// write queue ([`Memory::waited`]); and the instructions after the load being made that run
/// while it does, as many of its cycles as a device may hide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    pub instructions: u64,
    pub loads: u64,
    pub timed_loads: [u64; 4],
    pub hidden: u64,
    pub waited: u64,
    pub window: u64,
}

/// The entries of a processor's write queue.
const QUEUE: usize = 4;

/// The hash of an address of the program's code: one multiply, as the program itself has the keys
/// and a load or a call looks one up.
#[derive(Default)]
pub struct Spread(u64);

impl std::hash::Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(u64::from(b));
        }
    }

    fn write_u64(&mut self, n: u64) {
        let x = (self.0 ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = x ^ (x >> 29);
    }
}

/// A device and the addresses it answers.
struct Mapped {
    start: u64,
    len: u64,
    device: Box<dyn Device>,
}

impl Mapped {
    fn holds(&self, address: u64, len: u64) -> bool {
        address >= self.start && address.saturating_add(len) <= self.start.saturating_add(self.len)
    }
}

/// What the program did to the memory while it was armed, as runs of adjacent bytes in address
/// order: `reads` holds the bytes it read before writing them itself, as they were at their first
/// read, and `writes` the bytes it wrote, as it left them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Access {
    pub reads: Vec<(u64, Vec<u8>)>,
    pub writes: Vec<(u64, Vec<u8>)>,
}

/// The log of an armed memory, by byte: an access may overlap any earlier one.
#[derive(Default)]
struct Log {
    reads: BTreeMap<u64, u8>,
    writes: BTreeMap<u64, u8>,
}

/// The bytes of a log joined into runs of adjacent addresses.
fn runs(bytes: &BTreeMap<u64, u8>) -> Vec<(u64, Vec<u8>)> {
    let mut out: Vec<(u64, Vec<u8>)> = Vec::new();
    for (&address, &byte) in bytes {
        match out.last_mut() {
            Some((start, run)) if start.checked_add(run.len() as u64) == Some(address) => run.push(byte),
            _ => out.push((address, vec![byte])),
        }
    }
    out
}

/// A range of addresses that is another range seen again: a console's RAM through another
/// segment of its address space, or repeated where its memory control mirrors it.
struct Alias {
    start: u64,
    len: u64,
    /// What of an offset into the range counts: all of it, or what a repeat leaves.
    mask: u64,
    target: u64,
}

/// A part of a region that no alias and no device lies in: an access there is the region's as it
/// is. Whether a ROM lies in it is told apart, as only a write asks.
#[derive(Clone, Copy, Default)]
struct Plain {
    start: u64,
    end: u64,
    region: usize,
    rom: bool,
}

/// The parts remembered: one for each segment of a console's address space, and as many for the
/// host's own addresses past it, where the machine state is.
const PLAINS: usize = 16;

fn segment(address: u64) -> usize {
    let (console, host) = ((address >> 29) as usize, (address >> 20) as usize);
    if address >> 32 == 0 { console } else { PLAINS / 2 + host % (PLAINS / 2) }
}

#[derive(Default)]
pub struct Memory {
    plains: [Plain; PLAINS],
    /// The ranges that are other ranges: an access to one is the access to the other.
    aliases: Vec<Alias>,
    regions: Vec<Region>,
    probe: Option<Probe>,
    /// The region of the last access: the next one is usually in it.
    last: usize,
    /// The log of the accesses, while armed.
    log: Option<Log>,
    /// The pages written since [`Memory::track`], by their first address; none while untracked.
    written: Option<BTreeSet<u64>>,
    /// The device registers, which an access reaches ahead of the regions.
    devices: Vec<Mapped>,
    /// A device register was written since [`Memory::take_device_write`] last asked.
    device_written: bool,
    /// The ranges [`Memory::protect`] named, each its start and its length.
    roms: Vec<(u64, u64)>,
    /// The writes so far to the range [`Memory::count_stores`] named, its start and its length.
    stores: u64,
    loads: u64,
    counted: (u64, u64),
    /// The reads so far from the range [`Memory::count_loads`] named, by their width (one, two,
    /// four and eight bytes), its start and its length.
    timed_loads: [u64; 4],
    timed: (u64, u64),
    /// A load's cycles the processor does not wait for: the instructions after a load run while
    /// it takes its time, one cycle each, as many as [`Memory::overlap_loads`] has for the lifted
    /// load at its address or the processor's run found itself. What a load of the counted range
    /// and one of the timed range by width add to their instructions ([`Memory::hide_loads`]) is
    /// the most they hide, and `hidden` the cycles hidden so far.
    windows: std::collections::HashMap<u64, u8, std::hash::BuildHasherDefault<Spread>>,
    /// The address of the lifted instruction the next read is the load of, as the interpreter
    /// tells it; the next read takes it.
    pub load_site: Option<u64>,
    /// The instructions after the next read's load that run while it does, as a processor's run
    /// that found them tells it; the next read takes it.
    pub load_window: u8,
    load_cycles: (u64, [u64; 4]),
    hidden: u64,
    /// The next access is the program's own load or store, which its write queue orders, as the
    /// interpreter and the processor's run tell it; the next access takes it.
    pub program: bool,
    /// The processor's write queue ([`Memory::queue_stores`]): the cycle each of the last stores
    /// to the counted range is on the bus until, on the program's time (its instructions and
    /// the cycles it waited for the queue), a ring whose oldest is at the index; the cycles a
    /// store holds the bus for, none for no queue; and the cycles the program waited so far.
    queue: ([u64; QUEUE], usize),
    store_cycles: u64,
    waited: u64,
    /// The program's instructions run so far, the one that loads with them, as the run that
    /// loads tells it: what a device's [`Device::reach`] is given.
    pub instructions: u64,
    /// The ranges [`Memory::watch`] named, each with what of it was written since it was asked.
    watched: Vec<Watch>,
    /// The byte order of the program's words: the module's, which [`Memory::read_word`] and
    /// [`Memory::write_word`] follow; the fixed-width accessors stay in the host's order, the
    /// order of the machine state.
    big_endian: bool,
}

/// The page the writes are tracked by.
const PAGE: u64 = 0x1000;

/// The most spans a watch keeps apart: past them it keeps the one span that holds them all,
/// which says less of where the writes were but never that a written byte was not.
const WATCH_SPANS: usize = 32;

/// A range [`Memory::watch`] named, and the spans of it written since it was asked, each its
/// start and its end.
struct Watch {
    start: u64,
    end: u64,
    written: Vec<(u64, u64)>,
}

impl Watch {
    /// The bytes from `from` to `to`, which lie in the range, were written.
    fn wrote(&mut self, from: u64, to: u64) {
        if self.written.iter().any(|&(start, end)| start <= from && to <= end) {
            return;
        }
        if let Some(last) = self.written.last_mut()
            && from <= last.1
            && last.0 <= to
        {
            *last = (last.0.min(from), last.1.max(to));
        } else if self.written.len() < WATCH_SPANS {
            self.written.push((from, to));
        } else {
            let all = self.written.iter().fold((from, to), |all, &(start, end)| (all.0.min(start), all.1.max(end)));
            self.written.clear();
            self.written.push(all);
        }
    }
}

impl Memory {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the program's words are big-endian.
    pub fn big_endian(&self) -> bool {
        self.big_endian
    }

    /// Sets the byte order of the program's words, as the module's data layout gives it.
    pub fn set_big_endian(&mut self, big: bool) {
        self.big_endian = big;
    }

    pub fn set_probe(&mut self, probe: Probe) {
        self.probe = Some(probe);
    }

    pub fn add_region(&mut self, region: Region) {
        self.regions.push(region);
    }

    /// Maps `device` at the `len` bytes from `start`: an access there is the device's, never
    /// the memory's, and is not logged.
    pub fn add_device(&mut self, start: u64, len: u64, device: Box<dyn Device>) {
        self.plains = Default::default();
        self.devices.push(Mapped { start, len, device });
    }

    /// Makes the `len` bytes from `start` a ROM, as the address it stands for: a write there is
    /// dropped, as the chip ignores it, and the bytes stay what they were.
    pub fn protect(&mut self, start: u64, len: u64) {
        self.plains = Default::default();
        self.roms.push((start, len));
    }

    /// Makes the `len` bytes from `start` the bytes from `target` seen again: the byte at an
    /// offset is the one at `target` plus the offset's bits in `mask`, so a range longer than
    /// what it repeats repeats it. An access there is the access at the place it stands for.
    pub fn add_alias(&mut self, start: u64, len: u64, mask: u64, target: u64) {
        self.plains = Default::default();
        self.aliases.push(Alias { start, len, mask, target });
    }

    /// The address `address` stands for.
    fn place(&self, address: u64) -> u64 {
        for alias in &self.aliases {
            let offset = address.wrapping_sub(alias.start);
            if offset < alias.len {
                return alias.target + (offset & alias.mask);
            }
        }
        address
    }

    /// The remembered part of a region the `len` bytes at `address` lie in.
    fn plain(&self, address: u64, len: u64) -> Option<Plain> {
        let plain = self.plains[segment(address)];
        (address >= plain.start && address < plain.end && len <= plain.end - address).then_some(plain)
    }

    /// Remembers how far around `address`, which is in the region of the number and in no alias and
    /// no device, that stays so.
    fn remember(&mut self, address: u64, region: usize) {
        let held = &self.regions[region];
        let mut plain = Plain { start: held.start, end: held.start.saturating_add(held.len), region, rom: false };
        let others = self.aliases.iter().map(|a| (a.start, a.len)).chain(self.devices.iter().map(|d| (d.start, d.len)));
        for (start, len) in others {
            let end = start.saturating_add(len);
            if end <= address {
                plain.start = plain.start.max(end);
            } else {
                // One that holds the address leaves nothing.
                plain.end = plain.end.min(start);
            }
        }
        plain.rom = self.roms.iter().any(|&(start, len)| start < plain.end && start.saturating_add(len) > plain.start);
        self.plains[segment(address)] = plain;
    }

    /// Whether a device register was written since the last ask: a host whose devices take their
    /// writes after the instruction that made them asks between two instructions.
    pub fn take_device_write(&mut self) -> bool {
        std::mem::take(&mut self.device_written)
    }

    /// Watches the `len` bytes at `start` for writes, and gives the watch's number: code a
    /// program copied there, which is the lifted function of its address while it stays as it
    /// was copied.
    pub fn watch(&mut self, start: u64, len: u64) -> usize {
        let end = start.saturating_add(len);
        self.watched.push(Watch { start, end, written: vec![(start, end)] });
        self.watched.len() - 1
    }

    /// Has watch `number` watch the `len` bytes at `start` from now on, as a new one would.
    pub fn watch_again(&mut self, number: usize, start: u64, len: u64) {
        if let Some(watch) = self.watched.get_mut(number) {
            let end = start.saturating_add(len);
            *watch = Watch { start, end, written: vec![(start, end)] };
        }
    }

    /// The spans of the range of watch `number` written since the last ask, each its start and
    /// its end, none when nothing was: so a reader of the range rereads only what changed. A new
    /// watch gives its whole range once.
    pub fn take_writes(&mut self, number: usize) -> Vec<(u64, u64)> {
        self.watched.get_mut(number).map(|watch| std::mem::take(&mut watch.written)).unwrap_or_default()
    }

    /// Counts the writes to the `len` bytes at `start` from now on: a console's RAM, apart from
    /// the machine state and the stack the run keeps elsewhere.
    pub fn count_stores(&mut self, start: u64, len: u64) {
        self.counted = (start, len);
    }

    /// Counts the reads of the `len` bytes at `start` from now on, by their width: a console's
    /// memory whose loads take the time their width does (a ROM on a narrow bus), apart from the
    /// range [`Memory::count_stores`] named.
    pub fn count_loads(&mut self, start: u64, len: u64) {
        self.timed = (start, len);
    }

    /// How many reads of one, two, four and eight bytes the range [`Memory::count_loads`] named
    /// has answered so far.
    pub fn timed_loads(&self) -> [u64; 4] {
        self.timed_loads
    }

    /// The lifted loads the instructions after them run beside: each load's address, with how
    /// many of the instructions after it do.
    pub fn overlap_loads(&mut self, windows: impl IntoIterator<Item = (u64, u8)>) {
        self.windows = windows.into_iter().filter(|&(_, window)| window != 0).collect();
    }

    /// The windows of a program compiled while the run ran, beside those there.
    pub fn overlap_more(&mut self, windows: impl IntoIterator<Item = (u64, u8)>) {
        for (at, window) in windows {
            if window != 0 {
                self.windows.entry(at).or_insert(window);
            }
        }
    }

    /// What a load of the range [`Memory::count_stores`] named and one of the range
    /// [`Memory::count_loads`] named, by width, add to their instructions: the most of each the
    /// instructions after the load can hide.
    pub fn hide_loads(&mut self, counted: u64, timed: [u64; 4]) {
        self.load_cycles = (counted, timed);
    }

    /// The cycles of the counted and the timed loads so far that the instructions after them ran
    /// during.
    pub fn hidden(&self) -> u64 {
        self.hidden
    }

    /// Gives the program's stores to the range [`Memory::count_stores`] named a write queue of
    /// four, each holding the bus for `cycles` from the cycle after its store: a store goes on
    /// at once while the queue has room, and a load of the counted or the timed range or of a
    /// device waits until the queue is written.
    pub fn queue_stores(&mut self, cycles: u64) {
        self.store_cycles = cycles;
    }

    /// The cycles the program waited for its write queue so far.
    pub fn waited(&self) -> u64 {
        self.waited
    }

    /// A store of the program's to the counted range joins the write queue, after waiting for
    /// the oldest entry's room when all are taken.
    fn enqueue(&mut self) {
        if self.store_cycles == 0 {
            return;
        }
        let (ring, oldest) = &mut self.queue;
        let mut now = self.instructions + self.waited;
        if ring[*oldest] > now {
            self.waited += ring[*oldest] - now;
            now = ring[*oldest];
        }
        let newest = ring[(*oldest + QUEUE - 1) % QUEUE];
        ring[*oldest] = newest.max(now + 1) + self.store_cycles;
        *oldest = (*oldest + 1) % QUEUE;
    }

    /// A load of the program's waits until its write queue is written.
    fn drain(&mut self) {
        let (ring, oldest) = &self.queue;
        let newest = ring[(*oldest + QUEUE - 1) % QUEUE];
        self.waited += newest.saturating_sub(self.instructions + self.waited);
    }

    /// The instructions after the load being read that run while it does: the lift's for the
    /// lifted instruction at `site`, else what the processor's run found.
    fn overlap(&self, site: Option<u64>, found: u8) -> u64 {
        let window = match site {
            Some(site) if !self.windows.is_empty() => self.windows.get(&site).copied().unwrap_or(0),
            _ => found,
        };
        u64::from(window)
    }

    /// Counts `loads` and `stores` a compiled program made in the counted range itself, with no
    /// call of the memory.
    pub fn count(&mut self, loads: u64, stores: u64) {
        self.loads += loads;
        self.stores += stores;
    }

    /// How many writes the counted range has taken so far: a host that asks twice knows whether
    /// the program stored anything there between.
    pub fn stores(&self) -> u64 {
        self.stores
    }

    /// How many reads the counted range has answered so far.
    pub fn loads(&self) -> u64 {
        self.loads
    }

    fn device(&mut self, address: u64, len: u64) -> Option<&mut Mapped> {
        self.devices.iter_mut().find(|d| d.holds(address, len))
    }

    pub fn remove_region(&mut self, start: u64) {
        self.regions.retain(|r| r.start != start);
        self.last = 0;
        self.plains = Default::default();
    }

    pub fn regions(&self) -> &[Region] {
        &self.regions
    }

    /// The region holding `address`, by name.
    pub fn region_of(&mut self, address: u64) -> Option<&Region> {
        self.locate(address, 1).ok().map(|i| &self.regions[i])
    }

    /// Starts a log of the accesses: the bytes read before they were written, and the bytes
    /// written, a device register's among them as the device answered or took them. There is one
    /// log: arming again starts it over.
    pub fn arm(&mut self) {
        self.log = Some(Log::default());
    }

    /// Ends the log and returns it; empty when the memory was not armed.
    pub fn disarm(&mut self) -> Access {
        self.log.take().map_or_else(Access::default, |log| Access { reads: runs(&log.reads), writes: runs(&log.writes) })
    }

    /// Starts keeping the pages written from here on: the code a program writes for itself (an
    /// unpacker's) is what the lift never read.
    pub fn track(&mut self) {
        self.written = Some(BTreeSet::new());
    }

    /// Whether the page of `address` was written since [`Memory::track`]; never while untracked.
    pub fn was_written(&self, address: u64) -> bool {
        self.written.as_ref().is_some_and(|pages| pages.contains(&(address & !(PAGE - 1))))
    }

    fn locate(&mut self, address: u64, len: u64) -> Result<usize, Stop> {
        if let Some(r) = self.regions.get(self.last)
            && r.holds(address, len)
        {
            return Ok(self.last);
        }
        if let Some(i) = self.regions.iter().position(|r| r.holds(address, len)) {
            self.last = i;
            return Ok(i);
        }
        if address != 0
            && let Some(probe) = &mut self.probe
            && let Some(region) = probe(address)
            && region.holds(address, len)
        {
            self.regions.push(region);
            self.last = self.regions.len() - 1;
            return Ok(self.last);
        }
        Err(Stop::Fault(format!("an access to {len} bytes at {address:#x}{UNMAPPED}")))
    }

    /// Reads `buf.len()` bytes at `address`.
    pub fn read(&mut self, address: u64, buf: &mut [u8]) -> Result<(), Stop> {
        self.read_as(address, buf, false)
    }

    /// Reads the aligned word at `address` that a merging load (`lwl`, `lwr`) keeps part of: the
    /// same bytes as [`Memory::read`], timed as the half of them the bus fetches for a word two
    /// bytes from its alignment, the part each of the pair keeps.
    pub fn read_part(&mut self, address: u64, buf: &mut [u8]) -> Result<(), Stop> {
        self.read_as(address, buf, true)
    }

    fn read_as(&mut self, address: u64, buf: &mut [u8], part: bool) -> Result<(), Stop> {
        let (site, found) = (self.load_site.take(), std::mem::take(&mut self.load_window));
        let program = std::mem::take(&mut self.program);
        if buf.is_empty() {
            return Ok(());
        }
        let plain = self.plain(address, buf.len() as u64);
        let asked = address;
        let address = if plain.is_some() { address } else { self.place(address) };
        if plain.is_none()
            && let Some(at) = self.devices.iter().position(|d| d.holds(address, buf.len() as u64))
        {
            // A device's register is read past the cache as the RAM is, after the queue.
            if program {
                self.drain();
            }
            let window = self.overlap(site, found);
            let now = Now {
                instructions: self.instructions,
                loads: self.loads,
                timed_loads: self.timed_loads,
                hidden: self.hidden,
                waited: self.waited,
                window,
            };
            let mapped = &mut self.devices[at];
            mapped.device.reach(now);
            if part {
                mapped.device.read_part(address, buf);
            } else {
                mapped.device.read(address, buf);
            }
            // A device's register read counts with the reads of the counted range: both are
            // what a program that waits looks at.
            self.loads += 1;
            // The log has the register where the program named it, which a replay with no
            // mirrors reads it at.
            if let Some(log) = &mut self.log {
                for (at, &byte) in (asked..).zip(buf.iter()) {
                    if !log.writes.contains_key(&at) {
                        log.reads.entry(at).or_insert(byte);
                    }
                }
            }
            return Ok(());
        }
        if address.wrapping_sub(self.counted.0) < self.counted.1 {
            if program {
                self.drain();
            }
            self.loads += 1;
            self.hidden += self.overlap(site, found).min(self.load_cycles.0);
        } else if address.wrapping_sub(self.timed.0) < self.timed.1 {
            if program {
                self.drain();
            }
            let width = (buf.len().trailing_zeros() as usize).saturating_sub(usize::from(part)).min(3);
            self.timed_loads[width] += 1;
            self.hidden += self.overlap(site, found).min(self.load_cycles.1[width]);
        }
        let region = match plain {
            Some(plain) => plain.region,
            None => {
                let region = self.locate(address, buf.len() as u64)?;
                self.remember(address, region);
                region
            }
        };
        let region = &self.regions[region];
        match &region.bytes {
            Some(bytes) => {
                let at = (address - region.start) as usize;
                buf.copy_from_slice(&bytes[at..at + buf.len()]);
            }
            // The region is the host's own memory, mapped and committed: the check above is the
            // whole safety argument.
            None => unsafe { std::ptr::copy_nonoverlapping(address as usize as *const u8, buf.as_mut_ptr(), buf.len()) },
        }
        if let Some(log) = &mut self.log {
            // `locate` held the whole range, so the addresses do not wrap.
            for (at, &byte) in (address..).zip(buf.iter()) {
                if !log.writes.contains_key(&at) {
                    log.reads.entry(at).or_insert(byte);
                }
            }
        }
        Ok(())
    }

    /// Writes `bytes` at `address`.
    pub fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Stop> {
        let program = std::mem::take(&mut self.program);
        if bytes.is_empty() {
            return Ok(());
        }
        let plain = self.plain(address, bytes.len() as u64);
        let asked = address;
        let address = if plain.is_some() { address } else { self.place(address) };
        if plain.is_none()
            && let Some(mapped) = self.device(address, bytes.len() as u64)
        {
            mapped.device.write(address, bytes);
            self.device_written = true;
            if let Some(log) = &mut self.log {
                log.writes.extend((asked..).zip(bytes.iter().copied()));
            }
            return Ok(());
        }
        if plain.is_none_or(|plain| plain.rom) && self.roms.iter().any(|&(start, len)| address.wrapping_sub(start) < len) {
            return Ok(());
        }
        if address.wrapping_sub(self.counted.0) < self.counted.1 {
            self.stores += 1;
            if program {
                self.enqueue();
            }
        }
        let end = address.saturating_add(bytes.len() as u64);
        for watch in &mut self.watched {
            let (from, to) = (address.max(watch.start), end.min(watch.end));
            if from < to {
                watch.wrote(from, to);
            }
        }
        let region = match plain {
            Some(plain) => plain.region,
            None => {
                let region = self.locate(address, bytes.len() as u64)?;
                self.remember(address, region);
                region
            }
        };
        let region = &mut self.regions[region];
        match &mut region.bytes {
            Some(held) => {
                let at = (address - region.start) as usize;
                held[at..at + bytes.len()].copy_from_slice(bytes);
            }
            None => unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), address as usize as *mut u8, bytes.len()) },
        }
        if let Some(log) = &mut self.log {
            log.writes.extend((address..).zip(bytes.iter().copied()));
        }
        if let Some(pages) = &mut self.written {
            // `locate` held the whole range, so the last byte does not wrap.
            let last = address + (bytes.len() as u64 - 1);
            pages.extend((address / PAGE..=last / PAGE).map(|page| page * PAGE));
        }
        Ok(())
    }

    pub fn read_vec(&mut self, address: u64, len: u64) -> Result<Vec<u8>, Stop> {
        let mut buf = vec![0u8; len as usize];
        self.read(address, &mut buf)?;
        Ok(buf)
    }

    pub fn fill(&mut self, address: u64, len: u64, byte: u8) -> Result<(), Stop> {
        self.write(address, &vec![byte; len as usize])
    }

    pub fn read_u8(&mut self, address: u64) -> Result<u8, Stop> {
        let mut b = [0u8; 1];
        self.read(address, &mut b)?;
        Ok(b[0])
    }

    pub fn read_u16(&mut self, address: u64) -> Result<u16, Stop> {
        let mut b = [0u8; 2];
        self.read(address, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    /// The word at `address` as a processor fetches its instruction: no load of the program's,
    /// so neither range that counts loads counts it, the write queue does not order it, and the
    /// load the next read is keeps its window.
    pub fn fetch_u32(&mut self, address: u64) -> Result<u32, Stop> {
        let counts = (self.loads, self.timed_loads, self.hidden, self.load_site, self.load_window, self.program);
        self.program = false;
        let word = self.read_u32(address);
        (self.loads, self.timed_loads, self.hidden, self.load_site, self.load_window, self.program) = counts;
        word
    }

    pub fn read_u32(&mut self, address: u64) -> Result<u32, Stop> {
        let mut b = [0u8; 4];
        self.read(address, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    /// The word at `address` as a merging load reads it ([`Memory::read_part`]).
    pub fn read_part_u32(&mut self, address: u64) -> Result<u32, Stop> {
        let mut b = [0u8; 4];
        self.read_part(address, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    pub fn read_u64(&mut self, address: u64) -> Result<u64, Stop> {
        let mut b = [0u8; 8];
        self.read(address, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    /// A word of the program of `bytes` bytes (4 or 8) in its byte order, zero-extended.
    pub fn read_word(&mut self, address: u64, bytes: u64) -> Result<u64, Stop> {
        if bytes == 4 {
            let mut b = [0u8; 4];
            self.read(address, &mut b)?;
            Ok(u64::from(if self.big_endian { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) }))
        } else {
            let mut b = [0u8; 8];
            self.read(address, &mut b)?;
            Ok(if self.big_endian { u64::from_be_bytes(b) } else { u64::from_le_bytes(b) })
        }
    }

    pub fn write_u8(&mut self, address: u64, v: u8) -> Result<(), Stop> {
        self.write(address, &[v])
    }

    pub fn write_u16(&mut self, address: u64, v: u16) -> Result<(), Stop> {
        self.write(address, &v.to_le_bytes())
    }

    pub fn write_u32(&mut self, address: u64, v: u32) -> Result<(), Stop> {
        self.write(address, &v.to_le_bytes())
    }

    pub fn write_u64(&mut self, address: u64, v: u64) -> Result<(), Stop> {
        self.write(address, &v.to_le_bytes())
    }

    /// A word of the program of `bytes` bytes (4 or 8) in its byte order, truncated.
    pub fn write_word(&mut self, address: u64, bytes: u64, v: u64) -> Result<(), Stop> {
        match (bytes == 4, self.big_endian) {
            (true, true) => self.write(address, &(v as u32).to_be_bytes()),
            (true, false) => self.write(address, &(v as u32).to_le_bytes()),
            (false, true) => self.write(address, &v.to_be_bytes()),
            (false, false) => self.write(address, &v.to_le_bytes()),
        }
    }

    /// The bytes of a NUL-terminated string at `address`, without the NUL; at most `limit` bytes.
    pub fn read_cstr(&mut self, address: u64, limit: usize) -> Result<Vec<u8>, Stop> {
        let mut out = Vec::new();
        let mut at = address;
        while out.len() < limit {
            let b = self.read_u8(at)?;
            if b == 0 {
                break;
            }
            out.push(b);
            at += 1;
        }
        Ok(out)
    }

    /// A NUL-terminated UTF-16 string at `address`, as its code units.
    pub fn read_wstr(&mut self, address: u64, limit: usize) -> Result<Vec<u16>, Stop> {
        let mut out = Vec::new();
        let mut at = address;
        while out.len() < limit {
            let u = self.read_u16(at)?;
            if u == 0 {
                break;
            }
            out.push(u);
            at += 2;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod armed {
    use super::{Access, Memory, Region};

    /// A memory over one region of 16 bytes holding 0..16, with the region's address; the buffer
    /// is returned so it outlives the accesses.
    fn memory() -> (Memory, u64, Vec<u8>) {
        let mut bytes: Vec<u8> = (0..16).collect();
        let base = bytes.as_mut_ptr() as u64;
        let mut memory = Memory::new();
        memory.add_region(Region::new(base, 16, "test"));
        (memory, base, bytes)
    }

    #[test]
    fn a_read_is_logged_once() {
        let (mut memory, base, _bytes) = memory();
        memory.arm();
        assert_eq!(memory.read_u32(base + 4).unwrap(), 0x0706_0504);
        assert_eq!(memory.read_u32(base + 4).unwrap(), 0x0706_0504);
        let access = memory.disarm();
        assert_eq!(access.reads, [(base + 4, vec![4, 5, 6, 7])]);
        assert!(access.writes.is_empty());
    }

    #[test]
    fn a_read_after_a_write_is_not_logged() {
        let (mut memory, base, _bytes) = memory();
        memory.arm();
        memory.write_u16(base + 2, 0xbbaa).unwrap();
        assert_eq!(memory.read_u16(base + 2).unwrap(), 0xbbaa);
        // Only the two bytes the write did not cover are the function's input.
        assert_eq!(memory.read_u32(base).unwrap(), 0xbbaa_0100);
        let access = memory.disarm();
        assert_eq!(access.reads, [(base, vec![0, 1])]);
        assert_eq!(access.writes, [(base + 2, vec![0xaa, 0xbb])]);
    }

    #[test]
    fn a_first_read_keeps_its_bytes_over_a_later_write() {
        let (mut memory, base, _bytes) = memory();
        memory.arm();
        assert_eq!(memory.read_u8(base + 8).unwrap(), 8);
        memory.write_u8(base + 8, 0xff).unwrap();
        memory.write_u8(base + 8, 0xee).unwrap();
        assert_eq!(memory.read_u8(base + 8).unwrap(), 0xee);
        let access = memory.disarm();
        assert_eq!(access.reads, [(base + 8, vec![8])]);
        assert_eq!(access.writes, [(base + 8, vec![0xee])]);
    }

    #[test]
    fn overlapping_reads_are_merged() {
        let (mut memory, base, _bytes) = memory();
        memory.arm();
        memory.read_u32(base + 2).unwrap();
        memory.read_u32(base).unwrap();
        // Adjacent to the run above, and one apart from it.
        memory.read_u16(base + 6).unwrap();
        memory.read_u8(base + 12).unwrap();
        let access = memory.disarm();
        assert_eq!(access.reads, [(base, vec![0, 1, 2, 3, 4, 5, 6, 7]), (base + 12, vec![12])]);
    }

    #[test]
    fn an_owned_region_holds_its_bytes_at_any_address() {
        // An address no process maps: the bytes are the region's own.
        let base = 0xffff_8000_0000_1000;
        let mut memory = Memory::new();
        memory.add_region(Region::owned(base, 16, "owned"));
        assert_eq!(memory.read_u64(base + 8).unwrap(), 0);
        memory.arm();
        memory.write_u32(base + 4, 0xddcc_bbaa).unwrap();
        assert_eq!(memory.read_u16(base + 5).unwrap(), 0xccbb);
        assert!(memory.read_u8(base + 16).is_err());
        assert!(memory.write_u16(base + 15, 1).is_err());
        let access = memory.disarm();
        assert!(access.reads.is_empty());
        assert_eq!(access.writes, [(base + 4, vec![0xaa, 0xbb, 0xcc, 0xdd])]);
    }

    #[test]
    fn what_lies_in_a_region_is_found_past_a_plain_access() {
        /// A register that reads as sevens.
        struct Sevens;
        impl super::Device for Sevens {
            fn read(&mut self, _address: u64, buf: &mut [u8]) {
                buf.fill(7);
            }
            fn write(&mut self, _address: u64, _bytes: &[u8]) {}
        }
        let mut memory = Memory::new();
        memory.add_region(Region::owned(0x1000, 0x1000, "ram"));
        // Each is asked right after a plain access beside it, and what was plain before a device,
        // an alias or a ROM came is asked again.
        for _ in 0..2 {
            memory.write_u32(0x1100, 1).unwrap();
            memory.write_u32(0x1200, 2).unwrap();
        }
        memory.add_device(0x1200, 4, Box::new(Sevens));
        memory.add_alias(0x1300, 0x10, 0xf, 0x1100);
        memory.protect(0x1400, 0x10);
        for _ in 0..2 {
            assert_eq!(memory.read_u32(0x11fc).unwrap(), 0);
            assert_eq!(memory.read_u32(0x1200).unwrap(), 0x0707_0707);
            assert_eq!(memory.read_u32(0x1204).unwrap(), 0);
            memory.write_u32(0x1304, 9).unwrap();
            assert_eq!(memory.read_u32(0x1104).unwrap(), 9);
            memory.write_u32(0x13fc, 5).unwrap();
            memory.write_u32(0x1400, 5).unwrap();
            assert_eq!((memory.read_u32(0x13fc).unwrap(), memory.read_u32(0x1400).unwrap()), (5, 0));
            assert!(memory.read_u32(0x1ffe).is_err());
        }
    }

    #[test]
    fn the_log_is_empty_when_not_armed() {
        let (mut memory, base, _bytes) = memory();
        memory.read_u32(base).unwrap();
        memory.write_u32(base + 4, 1).unwrap();
        assert_eq!(memory.disarm(), Access::default());
        // A log ends with its disarm: what follows is not in the next one.
        memory.arm();
        memory.disarm();
        memory.read_u32(base).unwrap();
        assert_eq!(memory.disarm(), Access::default());
    }
}
