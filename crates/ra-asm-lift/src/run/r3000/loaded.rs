//! The code a program loads into RAM as it runs, when `RA_LOADED_CODE` names a directory: a
//! game loads other code at the same addresses for each part of it, which no program the port
//! was made with has, and the processor runs. A call to an address no lifted function is, in RAM
//! written since the run began, records the program there: its range, its bytes as they are
//! when it first runs, and the entries and continuations met in it, one record a program: its
//! variables, which lie among its code and change as it runs, make no other of it.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use ra_asm_ir::interp::native::Code;

/// The address of the RAM's first byte, which the records name their addresses from.
const RAM: u32 = 0x8000_0000;
/// The most bytes a load left as they were that still join the writes on each side of them
/// into one range: the zeroes and the tables of a program loaded over RAM that held the same.
const JOIN: usize = 0x400;
/// The most words of a record looked at to tell whether the RAM holds its program, spread over it.
const SAMPLES: usize = 64;
/// The most words of code looked at from an address met on, which end with a return.
const CODE: usize = 16;
/// `jr ra`, whose delay slot is a function's last word.
const RETURN: [u8; 4] = 0x03e0_0008u32.to_le_bytes();

/// The program in RAM at an address the run called, as it was when it first ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub start: u32,
    pub bytes: Vec<u8>,
    /// The addresses calls came to.
    pub entries: BTreeSet<u32>,
    /// The addresses the processor went on at after it left a context for another, and the
    /// loops it went round there.
    pub continuations: BTreeSet<u32>,
}

impl Record {
    /// The record's name in its directory: its address and its content's hash.
    pub fn name(&self) -> String {
        format!("{:08x}-{:016x}", self.start, fnv(&self.bytes))
    }

    /// Whether `ram` holds the record's program and the record the code at `at`: the same words
    /// from there to the return, and over the record three in four of the words looked at, the
    /// zeroes of both apart. A program's variables change as it runs; another's code differs.
    fn holds(&self, ram: &[u8], at: u32) -> bool {
        let Some(near) = at.checked_sub(self.start).map(|near| near as usize & !3).filter(|&near| near + 4 <= self.bytes.len()) else {
            return false;
        };
        let from = (self.start - RAM) as usize;
        let Some(now) = ram.get(from..from + self.bytes.len()) else { return false };
        let (was, is) = (self.bytes[near..].chunks_exact(4), now[near..].chunks_exact(4));
        let mut returned = false;
        for (was, is) in was.zip(is).take(CODE) {
            if was != is {
                return false;
            }
            if returned {
                break;
            }
            returned = was == RETURN;
        }
        let step = (self.bytes.len() / 4).div_ceil(SAMPLES).max(1);
        let (mut looked, mut same) = (0, 0);
        for (was, is) in self.bytes.chunks_exact(4).zip(now.chunks_exact(4)).step_by(step) {
            if was != [0; 4] || is != [0; 4] {
                looked += 1;
                same += usize::from(was == is);
            }
        }
        4 * same >= 3 * looked
    }

    /// The record's entries as a file holds them: a line each, `resume` after a continuation.
    fn lines(&self) -> String {
        let entries = self.entries.iter().map(|at| format!("{at:08x}\n"));
        entries.chain(self.continuations.iter().map(|at| format!("{at:08x} resume\n"))).collect()
    }
}

/// The 64-bit FNV-1a hash of `bytes`: a name that stays the same from one run, and one build,
/// to the next.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3))
}

/// The bytes around `offset` that `now` holds otherwise than `first`, the RAM as the run
/// began: the writes that brought the code there, joined over the words they left as they
/// were, a word at a time. `None` where the word at `offset` is the one the run began with.
pub fn written(first: &[u8], now: &[u8], offset: usize) -> Option<Range<usize>> {
    let len = first.len().min(now.len()) & !3;
    let offset = offset & !3;
    let changed = |word: usize| first[word..word + 4] != now[word..word + 4];
    if offset + 4 > len || !changed(offset) {
        return None;
    }
    let (mut start, mut end) = (offset, offset + 4);
    let mut word = start;
    while word >= 4 && start - (word - 4) <= JOIN {
        word -= 4;
        if changed(word) {
            start = word;
        }
    }
    let mut word = end;
    while word + 4 <= len && word - end < JOIN {
        if changed(word) {
            end = word + 4;
        }
        word += 4;
    }
    Some(start..end)
}

/// The records of a run, and of the runs before it whose directory it read.
pub struct Recorder {
    /// The RAM as the run began.
    first: Vec<u8>,
    pub records: Vec<Record>,
    /// The record each address met is in, by the address and whether it was a continuation.
    met: HashMap<(u32, bool), usize>,
}

impl Recorder {
    pub fn new(first: Vec<u8>) -> Self {
        Self { first, records: Vec::new(), met: HashMap::new() }
    }

    /// A recorder that has the records `dir` holds already; none where it does not exist.
    pub fn read(first: Vec<u8>, dir: &Path) -> std::io::Result<Self> {
        let mut recorder = Self::new(first);
        if !dir.is_dir() {
            return Ok(recorder);
        }
        let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.extension().is_some_and(|extension| extension == "bin"))
            .collect();
        paths.sort();
        for path in paths {
            let Some(start) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.split_once('-'))
                .and_then(|(start, _)| u32::from_str_radix(start, 16).ok())
            else {
                continue;
            };
            let mut record = Record { start, bytes: std::fs::read(&path)?, entries: BTreeSet::new(), continuations: BTreeSet::new() };
            for line in std::fs::read_to_string(path.with_extension("txt")).unwrap_or_default().lines() {
                let mut words = line.split_whitespace();
                let Some(at) = words.next().and_then(|at| u32::from_str_radix(at, 16).ok()) else { continue };
                match words.next() {
                    None => _ = record.entries.insert(at),
                    Some("resume") => _ = record.continuations.insert(at),
                    // Of another build of the run, which meant something else.
                    Some(_) => {}
                }
            }
            recorder.records.push(record);
        }
        Ok(recorder)
    }

    /// A call came to `at` (a `kseg0` address), or the processor went on there when
    /// `continuation`, and `ram` is the RAM now: the address goes to the record of the program
    /// there, a new one when no record holds the program. Nothing is recorded
    /// where the RAM holds what it held as the run began. Gives the record's number when the
    /// address is new to it.
    pub fn meet(&mut self, ram: &[u8], at: u32, continuation: bool) -> Option<usize> {
        let offset = at.checked_sub(RAM).map(|offset| offset as usize).filter(|&offset| offset + 4 <= ram.len())?;
        if let Some(&index) = self.met.get(&(at, continuation))
            && self.records[index].holds(ram, at)
        {
            return None;
        }
        let word = offset & !3;
        if self.first.get(word..word + 4) == ram.get(word..word + 4) {
            return None;
        }
        let index = if let Some(index) = self.records.iter().position(|record| record.holds(ram, at)) {
            index
        } else {
            let range = written(&self.first, ram, offset)?;
            let start = RAM + range.start as u32;
            self.records.push(Record { start, bytes: ram[range].to_vec(), entries: BTreeSet::new(), continuations: BTreeSet::new() });
            self.records.len() - 1
        };
        let record = &mut self.records[index];
        let added = if continuation { record.continuations.insert(at) } else { record.entries.insert(at) };
        self.met.insert((at, continuation), index);
        added.then_some(index)
    }

    /// Writes the records to `dir`, each as its bytes (`.bin`) and its entries (`.txt`), and
    /// gives how many of them it had no record of yet.
    pub fn write(&self, dir: &Path) -> std::io::Result<usize> {
        std::fs::create_dir_all(dir)?;
        let mut added = 0;
        for record in &self.records {
            let path = dir.join(record.name());
            let bytes = path.with_extension("bin");
            if !bytes.exists() {
                std::fs::write(&bytes, &record.bytes)?;
                added += 1;
            }
            std::fs::write(path.with_extension("txt"), record.lines())?;
        }
        Ok(added)
    }
}

static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

/// A program compiled while the run ran, from a record of it.
pub struct Program {
    /// The program as the lift has it, its tag the run's to give.
    pub resident: crate::Resident,
    /// Its functions, by their addresses.
    pub functions: Vec<(u64, Code)>,
    /// Its loads' windows ([`crate::Lifted::windows`]).
    pub windows: Vec<(u64, u8)>,
    /// What there is to do on the run's thread as the run takes the program.
    pub taken: Box<dyn FnOnce() + Send>,
}

/// What compiles a record while the run goes on, and gives the program to [`deliver`].
type Compiler = Box<dyn Fn(Record) + Send + Sync>;

static COMPILER: OnceLock<Compiler> = OnceLock::new();
static COMPILED: Mutex<Vec<Program>> = Mutex::new(Vec::new());
/// A program waits in `COMPILED`: what the run looks at each time it looks a function up.
static WAITING: AtomicBool = AtomicBool::new(false);

/// Has `compiler` compile the programs the run finds loaded and has no function of.
pub fn compile_with(compiler: Compiler) {
    let _ = COMPILER.set(compiler);
}

/// Gives the run a program it goes on with in place of the processor.
pub fn deliver(program: Program) {
    if let Ok(mut compiled) = COMPILED.lock() {
        compiled.push(program);
        WAITING.store(true, Ordering::Release);
    }
}

/// The next program delivered, once the run is where it can take one.
pub(super) fn compiled() -> Option<Program> {
    if !WAITING.load(Ordering::Acquire) {
        return None;
    }
    let mut compiled = COMPILED.lock().ok()?;
    let program = compiled.pop();
    WAITING.store(!compiled.is_empty(), Ordering::Release);
    drop(compiled);
    let mut program = program?;
    std::mem::replace(&mut program.taken, Box::new(|| {}))();
    Some(program)
}

/// How long a record is left to grow before it is compiled: a program's functions are met one
/// after the other as it starts. Doubled for each time the same record was, though each time
/// compiles only what it grew by.
const SETTLE: Duration = Duration::from_millis(250);
/// The most times that is doubled.
const DOUBLED: u32 = 3;

/// The records that have an address no compiled function is for yet.
#[derive(Default)]
struct Pending {
    /// By the record's number, when it grew first and how often it was compiled before.
    records: Vec<(usize, Instant)>,
    times: HashMap<usize, u32>,
}

impl Pending {
    fn grew(&mut self, record: usize) {
        if !self.records.iter().any(|&(number, _)| number == record) {
            self.records.push((record, Instant::now()));
        }
    }

    /// The records left to grow long enough, which are compiled now.
    fn due(&mut self) -> Vec<usize> {
        if self.records.is_empty() {
            return Vec::new();
        }
        let now = Instant::now();
        let times = &mut self.times;
        let mut due = Vec::new();
        self.records.retain(|&(record, since)| {
            let times = times.entry(record).or_insert(0);
            let ready = now.duration_since(since) >= SETTLE * (1 << (*times).min(DOUBLED));
            if ready {
                *times += 1;
                due.push(record);
            }
            !ready
        });
        due
    }
}

static PENDING: Mutex<Option<Pending>> = Mutex::new(None);

/// Whether `lifted` has a function for every address of `record`: the port was made with it.
fn covered(record: &Record, lifted: &crate::Lifted) -> bool {
    lifted.resident.iter().any(|part| {
        part.start == u64::from(record.start)
            && part.bytes.starts_with(&record.bytes)
            && record.entries.iter().chain(&record.continuations).all(|&at| part.functions.contains_key(&u64::from(at)))
    })
}

/// The records of earlier runs that `lifted` does not cover are compiled as the run starts.
pub(super) fn resume(lifted: &crate::Lifted) {
    let Some(compiler) = COMPILER.get() else { return };
    if let Ok(recorder) = RECORDER.lock()
        && let Some(recorder) = recorder.as_ref()
    {
        for record in recorder.records.iter().filter(|record| !covered(record, lifted)) {
            compiler(record.clone());
        }
    }
}

/// The directory the run records into, from `RA_LOADED_CODE`.
fn dir() -> Option<&'static PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| std::env::var_os("RA_LOADED_CODE").map(PathBuf::from)).as_ref()
}

/// The console's RAM, as the run mapped it.
fn ram<'a>() -> &'a [u8] {
    // SAFETY: the run mapped and committed the console's RAM at `PSX_RAM` for as long as it
    // has the processor, and only the run's thread writes it, which reads it here.
    unsafe { std::slice::from_raw_parts(super::super::PSX_RAM as usize as *const u8, super::super::PSX_RAM_SIZE as usize) }
}

/// The run begins: the RAM as it is now is the one no load has written, and the records of
/// the directory's earlier runs are kept.
pub(super) fn begin() {
    let Some(dir) = dir() else { return };
    let first = ram().to_vec();
    let recorder = Recorder::read(first.clone(), dir).unwrap_or_else(|_| Recorder::new(first));
    if let Ok(mut kept) = RECORDER.lock() {
        *kept = Some(recorder);
    }
}

/// A call came to `target`, which no lifted function is, or the processor went on there
/// when `continuation`.
pub(super) fn meet(target: u32, continuation: bool) {
    let physical = target & 0x1fff_ffff;
    if dir().is_none() || !matches!(target >> 29, 0 | 4 | 5) || physical >= 0x80_0000 {
        return;
    }
    if let Ok(mut recorder) = RECORDER.lock()
        && let Some(recorder) = recorder.as_mut()
    {
        let grew = recorder.meet(ram(), RAM | (physical & 0x1f_ffff), continuation);
        let Some(compiler) = COMPILER.get() else { return };
        if let Ok(mut pending) = PENDING.lock() {
            let pending = pending.get_or_insert_with(Pending::default);
            if let Some(record) = grew {
                pending.grew(record);
            }
            for record in pending.due() {
                compiler(recorder.records[record].clone());
            }
        }
    }
}

/// Writes the run's records to their directory: the directory and how many records are new.
pub fn finish() -> std::io::Result<Option<(PathBuf, usize)>> {
    let Some(dir) = dir() else { return Ok(None) };
    let Ok(recorder) = RECORDER.lock() else { return Ok(None) };
    let Some(recorder) = recorder.as_ref() else { return Ok(None) };
    Ok(Some((dir.clone(), recorder.write(dir)?)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{Recorder, written};

    /// The RAM of a made program that loads two pieces of code at `0x8000_0100` in turn, the
    /// second over the first, and calls into each: with the calls and the continuation it meets,
    /// in order.
    fn loads() -> (Vec<u8>, Vec<(Vec<u8>, Vec<(u32, bool)>)>) {
        let first = vec![0; 0x1000];
        let piece = |base: u32| {
            let mut ram = first.clone();
            for n in 0..16u32 {
                ram[0x100 + 4 * n as usize..][..4].copy_from_slice(&(base + n).to_le_bytes());
            }
            ram
        };
        let calls = vec![
            // The first piece: its entry, a function after it, and the entry again.
            (piece(0x2408_0000), vec![(0x8000_0100, false), (0x8000_0120, false), (0x8000_0100, false)]),
            // The second: its entry, and where a context it switched away from goes on.
            (piece(0x2409_0000), vec![(0x8000_0100, false), (0x8000_0108, true)]),
        ];
        (first, calls)
    }

    /// A program whose variables lie after its code, and change between its calls, is one record;
    /// a patch of the code called makes another.
    #[test]
    fn a_program_that_writes_its_variables_is_one_record() {
        let first = vec![0; 0x1000];
        let mut ram = first.clone();
        for n in 0..64u32 {
            ram[0x100 + 4 * n as usize..][..4].copy_from_slice(&(0x2408_0000 + n).to_le_bytes());
        }
        // The function called returns in its second word; the variable lies right after it.
        ram[0x104..0x108].copy_from_slice(&0x03e0_0008u32.to_le_bytes());
        let mut recorder = Recorder::new(first);
        for count in 1..100u32 {
            ram[0x10c..0x110].copy_from_slice(&count.to_le_bytes());
            ram[0x1fc..0x200].copy_from_slice(&count.to_le_bytes());
            recorder.meet(&ram, 0x8000_0100, false);
            recorder.meet(&ram, 0x8000_0140, false);
        }
        assert_eq!(recorder.records.len(), 1);
        assert_eq!(recorder.records[0].entries, BTreeSet::from([0x8000_0100, 0x8000_0140]));
        ram[0x100..0x104].copy_from_slice(&0x2409_0000u32.to_le_bytes());
        recorder.meet(&ram, 0x8000_0100, false);
        assert_eq!(recorder.records.len(), 2);
    }

    /// A run that meets code the program loaded records it a program a record, with its range,
    /// its bytes and its entries; RAM as the run began records nothing, and a second run over the
    /// first's records adds none.
    #[test]
    fn loaded_code_is_recorded_once_for_each_program() {
        let dir = std::env::temp_dir().join(format!("ra-loaded-code-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (first, calls) = loads();
        assert_eq!(written(&first, &calls[0].0, 0x110), Some(0x100..0x140));
        assert_eq!(written(&first, &calls[0].0, 0x200), None);

        let run = |mut recorder: Recorder| {
            recorder.meet(&first, 0x8000_0400, false);
            for (ram, met) in &calls {
                for &(at, continuation) in met {
                    recorder.meet(ram, at, continuation);
                }
            }
            recorder
        };
        let recorder = run(Recorder::new(first.clone()));
        assert_eq!(recorder.records.len(), 2);
        for (record, (ram, _)) in recorder.records.iter().zip(&calls) {
            assert_eq!(record.start, 0x8000_0100);
            assert_eq!(record.bytes, ram[0x100..0x140]);
        }
        assert_eq!(recorder.records[0].entries, BTreeSet::from([0x8000_0100, 0x8000_0120]));
        assert!(recorder.records[0].continuations.is_empty());
        assert_eq!(recorder.records[1].entries, BTreeSet::from([0x8000_0100]));
        assert_eq!(recorder.records[1].continuations, BTreeSet::from([0x8000_0108]));
        assert_eq!(recorder.write(&dir).unwrap(), 2);

        let again = run(Recorder::read(first.clone(), &dir).unwrap());
        let by_bytes = |recorder: &Recorder| {
            let mut records = recorder.records.clone();
            records.sort_by(|a, b| a.bytes.cmp(&b.bytes));
            records
        };
        assert_eq!(by_bytes(&again), by_bytes(&recorder));
        assert_eq!(again.write(&dir).unwrap(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
