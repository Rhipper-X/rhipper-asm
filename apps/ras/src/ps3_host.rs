//! The `PlayStation 3`'s code compiled for the host, as a port's is: lifted to IR, written for
//! clang, and made a DLL whose functions the console's threads run in place of the interpreter.
//!
//! The firmware is a program and the modules it loads while it runs, each at the address the
//! kernel picks, so what is compiled is named by the code itself: a stretch of code as it is in
//! memory, with its address, has a name made of its bytes ([`key`]), and a function made of it
//! is good wherever and whenever code of that name is loaded again. The kernel's choice of
//! addresses is the same from run to run, so the next run finds its functions made.
//!
//! The compile is behind the run and ahead of it:
//!
//! - Behind: the kernel says each place a thread comes to that no function can be entered at
//!   ([`Compiler::met`]); a thread here lifts the function there ([`counted::piece`]), compiles
//!   what has gathered with clang into one more DLL in the folder beside the firmware, loads it
//!   and hands its functions to the run, which the interpreter has carried meanwhile.
//! - Ahead: `ras port <firmware>` ([`ahead`]) compiles every function of the code earlier runs
//!   loaded (a run writes each stretch's bytes beside the DLLs), whether a thread has come to it
//!   or not.
//!
//! The run is the same instruction for instruction whichever ran it (see
//! [`ra_asm_platform::ps3::compiled`]), so nothing of the console's behaviour depends on when a
//! function arrives.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ffi::{c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result};
use ra_asm_ir::{Global, Linkage, Module, Type};
use ra_asm_lift::port::Build;
use ra_asm_platform::notice::News;
use ra_asm_platform::ps3::compiled::{Compiler, Function};
use ra_asm_platform::ps3::ppu;
use ra_asm_ppc::lift64::counted;

/// What tells the functions of this lift from another's: a change to what the lift writes, or
/// to the processor's record, makes the functions made before of no use.
const VERSION: u64 = 1;
/// The most instructions one function is made of.
const MOST: usize = 3000;
/// The most parts a module is compiled in behind a run, and ahead of one.
const BEHIND: usize = 8;
const AHEAD: usize = 16;
/// The most functions made at a time behind a run, and the most one DLL made ahead has.
const BATCH: usize = 1500;
/// The bytes each function sets one of when it is first entered.
const RAN: &str = "ra_ran";

/// Where the functions compiled of a firmware's code are kept: beside its folder.
pub(crate) fn folder(firmware: &Path) -> PathBuf {
    let mut name = firmware.file_name().unwrap_or_default().to_owned();
    name.push(".compiled");
    firmware.with_file_name(name)
}

/// The name of a stretch of code: of its address and its bytes, and of this lift.
fn key(start: u32, bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let first = VERSION.to_le_bytes().into_iter().chain(start.to_le_bytes());
    for byte in first.chain(bytes.iter().copied()) {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn layout() -> counted::Layout {
    let at = ppu::LAYOUT;
    counted::Layout {
        r: at.r as u64,
        f: at.f as u64,
        v: at.v as u64,
        pc: at.pc as u64,
        lr: at.lr as u64,
        ctr: at.ctr as u64,
        cr: at.cr as u64,
        so: at.so as u64,
        ov: at.ov as u64,
        ca: at.ca as u64,
        count: at.count as u64,
        fpscr: at.fpscr as u64,
        vscr: at.vscr as u64,
        vrsave: at.vrsave as u64,
        time: at.time as u64,
        reserved: at.reserved as u64,
        reserved_at: at.reserved_at as u64,
        reserved_value: at.reserved_value as u64,
        steps: at.steps as u64,
        limit: at.limit as u64,
        pages: at.pages as u64,
    }
}

/// A stretch of code: its instructions, and the addresses in it that something calls.
struct Code {
    start: u32,
    words: Vec<u32>,
    starts: BTreeSet<u32>,
}

impl Code {
    fn new(start: u32, bytes: &[u8]) -> Self {
        let words: Vec<u32> = bytes.chunks_exact(4).map(|word| u32::from_be_bytes([word[0], word[1], word[2], word[3]])).collect();
        let end = u64::from(start) + 4 * words.len() as u64;
        let mut starts = BTreeSet::new();
        for (n, &w) in words.iter().enumerate() {
            // A branch that links, to a place in the code.
            if w >> 26 == 18 && w & 1 != 0 {
                let offset = (i64::from((w & 0x03ff_fffc) as i32) << 38 >> 38) as u64;
                let at = u64::from(start) + 4 * n as u64;
                let target = if w & 2 != 0 { offset } else { at.wrapping_add(offset) } & 0xffff_ffff;
                if target >= u64::from(start) && target < end {
                    starts.insert(target as u32);
                }
            }
        }
        Self { start, words, starts }
    }

    fn word(&self, at: u64) -> Option<u32> {
        let offset = at.checked_sub(u64::from(self.start))?;
        (offset % 4 == 0).then(|| self.words.get((offset / 4) as usize).copied()).flatten()
    }

    /// Whether the instruction before an address is one a thread comes back after: a branch
    /// that links, or a call of the kernel.
    fn returns_to(&self, at: u32) -> bool {
        self.word(u64::from(at).wrapping_sub(4)).is_some_and(|w| match w >> 26 {
            16 | 18 => w & 1 != 0,
            17 => true,
            19 => matches!(w >> 1 & 0x3ff, 16 | 528) && w & 1 != 0,
            _ => false,
        })
    }
}

/// A function lifted, as its DLL will list it.
struct Listed {
    name: String,
    key: u64,
    heads: Vec<u32>,
    covers: Vec<(u32, u32)>,
}

/// The functions of a DLL, each with the name of its code, and the bytes they set as they run.
struct Loaded {
    functions: Vec<(u64, Function)>,
    ran: (usize, usize),
}

/// What a DLL of functions exports as `ra_ps3`.
#[repr(C)]
struct Table {
    version: u64,
    count: u64,
    codes: *const usize,
    keys: *const u64,
    /// For each function: the count of its heads and those, the count of its stretches and each
    /// one's start and size.
    shape: *const u32,
    ran: *mut u8,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const c_char) -> *const c_void;
}

fn load(dll: &Path) -> Result<Loaded> {
    let wide: Vec<u16> = dll.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: the DLL is one `build` made: its table is a `Table` whose lists are as long as it
    // says, and it is never unloaded.
    unsafe {
        let module = LoadLibraryW(wide.as_ptr());
        anyhow::ensure!(module != 0, "cannot load {}: {}", dll.display(), std::io::Error::last_os_error());
        let table = GetProcAddress(module, c"ra_ps3".as_ptr()).cast::<Table>();
        anyhow::ensure!(!table.is_null(), "{} has no functions of the console's code", dll.display());
        let table = &*table;
        anyhow::ensure!(table.version == VERSION, "{} is of another lift", dll.display());
        let mut shape = table.shape;
        let mut next = || {
            let value = *shape;
            shape = shape.add(1);
            value
        };
        let mut functions = Vec::with_capacity(table.count as usize);
        for n in 0..table.count as usize {
            let heads = (0..next()).map(|_| next()).collect();
            let covers = (0..next()).map(|_| (next(), next())).collect();
            functions.push((*table.keys.add(n), Function { code: *table.codes.add(n), heads, covers }));
        }
        Ok(Loaded { functions, ran: (table.ran as usize, table.count as usize) })
    }
}

/// Lifts the functions entered at `places` of a stretch of code that are not among those `have`
/// names, into `module`.
fn lift(
    code: &Code,
    name: u64,
    places: &[u32],
    have: &mut HashSet<u32>,
    module: &mut Module,
    listed: &mut Vec<Listed>,
    left: &mut BTreeMap<u32, usize>,
) {
    let layout = layout();
    for &place in places {
        // A place a thread came back to is in a function that starts before it: that one is
        // made, and the place itself only if it is not in it.
        let mut entries = Vec::new();
        if !code.starts.contains(&place) && code.returns_to(place) {
            entries.extend(code.starts.range(..place).next_back().copied());
        }
        entries.push(place);
        for entry in entries {
            if have.contains(&entry) || code.word(u64::from(entry)).is_none() {
                continue;
            }
            let symbol = format!("f_{name:016x}_{entry:x}");
            let piece = counted::piece(
                &layout,
                &symbol,
                u64::from(entry),
                &|at| code.word(at),
                &|at| u32::try_from(at).is_ok_and(|at| code.starts.contains(&at)),
                MOST,
                Some((RAN, listed.len() as u64)),
            );
            for word in &piece.left {
                *left.entry(*word).or_default() += 1;
            }
            have.extend(piece.heads.iter().map(|&head| head as u32));
            piece.declarations.into_iter().for_each(|declaration| module.declare(declaration));
            listed.push(Listed {
                name: symbol,
                key: name,
                heads: piece.heads.iter().map(|&head| head as u32).collect(),
                covers: piece.covers.iter().map(|&(start, size)| (start as u32, size as u32)).collect(),
            });
            module.functions.push(piece.function);
        }
    }
}

/// The C beside a module's parts: the table of its functions.
fn table(listed: &[Listed]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("#include <stdint.h>\ntypedef uint32_t (*ra_code)(void *);\n");
    for function in listed {
        let _ = writeln!(out, "uint32_t {}(void *);", function.name);
    }
    let _ = writeln!(out, "__declspec(dllexport) uint8_t {RAN}[{}];", listed.len().max(1));
    let _ = writeln!(out, "static const ra_code codes[] = {{");
    for function in listed {
        let _ = writeln!(out, "    {},", function.name);
    }
    let _ = writeln!(out, "}};\nstatic const uint64_t keys[] = {{");
    for function in listed {
        let _ = writeln!(out, "    {:#x}ull,", function.key);
    }
    let _ = writeln!(out, "}};\nstatic const uint32_t shape[] = {{");
    for function in listed {
        let heads: Vec<String> = function.heads.iter().map(|head| format!("{head:#x}")).collect();
        let covers: Vec<String> = function.covers.iter().map(|(start, size)| format!("{start:#x}, {size:#x}")).collect();
        let _ = writeln!(out, "    {}, {}, {}, {},", heads.len(), heads.join(", "), covers.len(), covers.join(", "));
    }
    let _ = writeln!(
        out,
        "}};\n__declspec(dllexport) const struct {{ uint64_t version, count; const ra_code *codes; const uint64_t *keys; const uint32_t *shape; uint8_t *ran; }} ra_ps3 = {{ {VERSION}, {}, codes, keys, shape, {RAN} }};",
        listed.len()
    );
    out
}

/// A module for the functions lifted of the console's code.
fn module() -> Module {
    Module::x86_64_windows("ps3")
}

/// Compiles a module of lifted functions into a DLL in `dir`, in at most `parts` parts, and
/// gives its path; `done` is told the count of functions as each part is compiled.
fn build(dir: &Path, mut module: Module, listed: &[Listed], parts: usize, behind: bool, done: &(dyn Fn(usize) + Sync)) -> Result<PathBuf> {
    module.globals.push(Global {
        name: RAN.to_owned(),
        ty: Type::array(listed.len().max(1) as u64, Type::I8),
        init: None,
        constant: false,
        linkage: Linkage::External,
        align: 1,
        address: None,
    });
    let hash = listed.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, function| {
        function.heads.iter().fold(hash ^ function.key, |hash, head| (hash ^ u64::from(*head)).wrapping_mul(0x0100_0000_01b3))
    });
    let dll = dir.join(format!("{hash:016x}.dll"));
    let work = dir.join(format!("{hash:016x}.work"));
    std::fs::create_dir_all(&work)?;
    let (mut sources, mut sizes) = (Vec::new(), Vec::new());
    for (n, part) in ra_asm_lift::port::split(module, parts).into_iter().enumerate() {
        let name = Build::part(n);
        std::fs::write(work.join(&name), part.to_ll())?;
        sources.push(name);
        sizes.push(part.functions.len());
    }
    std::fs::write(work.join("table.c"), table(listed))?;
    sources.push("table.c".to_owned());
    let compiled = |number: usize| done(sizes.get(number).copied().unwrap_or(0));
    let build = Build { dir: &work, sources, libraries: Vec::new(), output: "code.dll".to_owned(), dll: true, behind, compiled: &compiled };
    // Under its own name only once it is whole: the run may end in the middle.
    let kept = build.run().and_then(|()| std::fs::rename(work.join("code.dll"), &dll).context("cannot keep the functions' DLL"));
    // `RAS_PS3_KEEP_LIFT` leaves what was written for the compiler, to read it.
    if std::env::var_os("RAS_PS3_KEEP_LIFT").is_none() {
        let _ = std::fs::remove_dir_all(&work);
    }
    kept.map(|()| dll)
}

/// What the run's thread sends the compiler's.
enum Job {
    /// Code was loaded: its name, its address and its bytes.
    Code(u64, u32, Arc<Vec<u8>>),
    /// Places in the code of a name that a thread came to.
    Met(u64, Vec<u32>),
}

/// The bytes the functions of every DLL loaded set as they run: each list's address and length.
type Flags = Arc<Mutex<Vec<(usize, usize)>>>;

/// The run's side of the compile: what the kernel tells and asks.
pub(crate) struct Host {
    dir: PathBuf,
    /// The functions there are of the code of each name.
    known: HashMap<u64, Vec<Function>>,
    jobs: Sender<Job>,
    made: Receiver<(u64, Function)>,
}

/// What a run's end says of the compile.
pub(crate) struct Count {
    flags: Flags,
}

impl Count {
    /// How many functions the run had, and how many of them a thread entered.
    pub(crate) fn functions(&self) -> (usize, usize) {
        let flags = self.flags.lock().unwrap_or_else(PoisonError::into_inner);
        let mut ran = 0;
        for &(at, count) in flags.iter() {
            // SAFETY: the bytes are a loaded DLL's own, which stays loaded.
            ran += unsafe { std::slice::from_raw_parts(at as *const u8, count) }.iter().filter(|&&byte| byte != 0).count();
        }
        (flags.iter().map(|&(_, count)| count).sum(), ran)
    }
}

/// The DLLs of a folder, loaded: those of another lift are deleted.
fn loaded(dir: &Path, flags: &Flags) -> HashMap<u64, Vec<Function>> {
    let mut known: HashMap<u64, Vec<Function>> = HashMap::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    files.sort();
    for file in files {
        match file.extension().and_then(|extension| extension.to_str()) {
            Some("dll") => match load(&file) {
                Ok(library) => {
                    flags.lock().unwrap_or_else(PoisonError::into_inner).push(library.ran);
                    for (key, function) in library.functions {
                        known.entry(key).or_default().push(function);
                    }
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&file);
                }
            },
            // What a run that ended in the middle of a compile left.
            Some("work") => {
                let _ = std::fs::remove_dir_all(&file);
            }
            _ => {}
        }
    }
    known
}

/// Starts the compiler behind a run of the firmware in `firmware`; `tell` is told what becomes
/// of the code the run finds.
pub(crate) fn start(firmware: &Path, tell: impl Fn(News) + Send + Sync + 'static) -> Result<(Host, Count)> {
    let dir = folder(firmware);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
    let flags: Flags = Arc::default();
    let known = loaded(&dir, &flags);
    let have: HashMap<u64, HashSet<u32>> = known
        .iter()
        .map(|(key, functions)| (*key, functions.iter().flat_map(|function| function.heads.iter().copied()).collect()))
        .collect();
    let count = known.values().map(Vec::len).sum();
    let (jobs, work) = channel();
    let (send, made) = channel();
    let (folder, all) = (dir.clone(), flags.clone());
    std::thread::Builder::new()
        .name("compiler".into())
        .stack_size(16 << 20)
        .spawn(move || behind(&folder, &work, &send, &all, have, count, &tell))?;
    Ok((Host { dir, known, jobs, made }, Count { flags }))
}

/// The compiler's thread: gathers what the run met, and makes a DLL of it at a time.
fn behind(
    dir: &Path,
    work: &Receiver<Job>,
    send: &Sender<(u64, Function)>,
    flags: &Flags,
    mut have: HashMap<u64, HashSet<u32>>,
    mut compiled: usize,
    tell: &(dyn Fn(News) + Send + Sync),
) {
    let mut codes: HashMap<u64, Code> = HashMap::new();
    // The places met and not yet looked at, the first met first.
    let mut met: VecDeque<(u64, u32)> = VecDeque::new();
    loop {
        // It waits only when nothing is left to make.
        let first = if met.is_empty() {
            let Ok(first) = work.recv() else { return };
            Some(first)
        } else {
            None
        };
        for job in first.into_iter().chain(work.try_iter()) {
            match job {
                Job::Code(key, start, bytes) => {
                    codes.entry(key).or_insert_with(|| Code::new(start, &bytes));
                }
                Job::Met(key, places) => met.extend(places.into_iter().map(|place| (key, place))),
            }
        }
        let started = std::time::Instant::now();
        let (mut module, mut listed, mut left) = (module(), Vec::new(), BTreeMap::new());
        // So many functions at a time, so the run has the first of them while the rest are made.
        while listed.len() < BATCH {
            let Some((key, place)) = met.pop_front() else { break };
            if let Some(code) = codes.get(&key) {
                lift(code, key, &[place], have.entry(key).or_default(), &mut module, &mut listed, &mut left);
            }
        }
        if listed.is_empty() {
            continue;
        }
        tell(News::Found);
        let all = compiled + listed.len();
        tell(News::Program { compiled, all });
        let counted = Mutex::new(compiled);
        let done = |functions: usize| {
            let mut counted = counted.lock().unwrap_or_else(PoisonError::into_inner);
            *counted += functions;
            tell(News::Program { compiled: *counted, all });
        };
        match build(dir, module, &listed, BEHIND, true, &done).and_then(|dll| load(&dll)) {
            Ok(library) => {
                compiled = all;
                flags.lock().unwrap_or_else(PoisonError::into_inner).push(library.ran);
                if std::env::var_os("RAS_PS3_COMPILES").is_some() {
                    eprintln!(
                        "ra: compiled {} functions of the code found in {:.1} s",
                        library.functions.len(),
                        started.elapsed().as_secs_f64()
                    );
                }
                for made in library.functions {
                    if send.send(made).is_err() {
                        return;
                    }
                }
                tell(News::Over);
            }
            Err(error) => {
                eprintln!("ra: {} functions of the code found stay the interpreter's: {error:#}", listed.len());
                tell(News::Failed);
            }
        }
    }
}

impl Compiler for Host {
    fn found(&mut self, start: u32, bytes: &[u8]) -> (u64, Vec<Function>) {
        let key = key(start, bytes);
        // The code is kept beside its functions, for `ras port` to compile all of it.
        let kept = self.dir.join(format!("{key:016x}.code"));
        if !kept.exists() {
            let mut file = start.to_le_bytes().to_vec();
            file.extend_from_slice(bytes);
            let _ = std::fs::write(kept, file);
        }
        let _ = self.jobs.send(Job::Code(key, start, Arc::new(bytes.to_vec())));
        (key, self.known.get(&key).cloned().unwrap_or_default())
    }

    fn met(&mut self, key: u64, places: &[u32]) {
        // The places are kept beside the code: a run that ends before they are compiled leaves
        // them for `ras port`, which finds by itself only what the code calls by an address.
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join(format!("{key:016x}.met"))) {
            let bytes: Vec<u8> = places.iter().flat_map(|place| place.to_le_bytes()).collect();
            let _ = file.write_all(&bytes);
        }
        let _ = self.jobs.send(Job::Met(key, places.to_vec()));
    }

    fn made(&mut self) -> Vec<(u64, Function)> {
        let made: Vec<(u64, Function)> = self.made.try_iter().collect();
        for (key, function) in &made {
            self.known.entry(*key).or_default().push(function.clone());
        }
        made
    }
}

/// `ras port` of a firmware's folder: every function of the code its runs loaded, compiled
/// ahead of the next.
pub(crate) fn ahead(firmware: &Path) -> Result<()> {
    let dir = folder(firmware);
    let flags: Flags = Arc::default();
    let known = loaded(&dir, &flags);
    let mut codes: Vec<(u64, Code)> = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("no run of the firmware has left its code in {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "code") {
            let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let Some((start, bytes)) = bytes.split_first_chunk::<4>() else { continue };
            let start = u32::from_le_bytes(*start);
            // A file of another lift's naming is of no run this one will have.
            if path.file_stem().and_then(|stem| stem.to_str()) == Some(format!("{:016x}", key(start, bytes)).as_str()) {
                codes.push((key(start, bytes), Code::new(start, bytes)));
            } else {
                std::fs::remove_file(&path)?;
            }
        }
    }
    anyhow::ensure!(!codes.is_empty(), "no run of the firmware has left its code in {}: run it once with `ras run`", dir.display());
    codes.sort_by_key(|(key, _)| *key);
    let mut left = BTreeMap::new();
    let (mut made, mut kept) = (0, 0);
    let mut mets = Vec::new();
    let (mut module_now, mut listed) = (module(), Vec::new());
    let started = std::time::Instant::now();
    let flush = |module_now: &mut Module, listed: &mut Vec<Listed>, made: &mut usize| -> Result<()> {
        if listed.is_empty() {
            return Ok(());
        }
        build(&dir, std::mem::replace(module_now, module()), listed, AHEAD, false, &|_| {})?;
        *made += listed.len();
        eprintln!("ra: {made} functions compiled, {:.0} s", started.elapsed().as_secs_f64());
        listed.clear();
        Ok(())
    };
    for (key, code) in &codes {
        let mut have: HashSet<u32> = known.get(key).into_iter().flatten().flat_map(|function| function.heads.iter().copied()).collect();
        kept += known.get(key).map_or(0, Vec::len);
        // The functions the code calls by their addresses, and the places runs came to besides:
        // those are dropped once they are compiled.
        let met = dir.join(format!("{key:016x}.met"));
        let places = std::fs::read(&met).unwrap_or_default();
        let places: BTreeSet<u32> =
            places.chunks_exact(4).map(|place| u32::from_le_bytes([place[0], place[1], place[2], place[3]])).collect();
        let starts: Vec<u32> = code.starts.iter().copied().chain(places).collect();
        mets.push(met);
        for some in starts.chunks(64) {
            lift(code, *key, some, &mut have, &mut module_now, &mut listed, &mut left);
            if listed.len() >= BATCH {
                flush(&mut module_now, &mut listed, &mut made)?;
            }
        }
    }
    flush(&mut module_now, &mut listed, &mut made)?;
    for met in mets {
        let _ = std::fs::remove_file(met);
    }
    println!("{}: {made} functions compiled of {} stretches of code, {kept} there already", dir.display(), codes.len());
    let mut most: Vec<(usize, u32)> = left.into_iter().map(|(word, times)| (times, word)).collect();
    most.sort_unstable_by(|a, b| b.cmp(a));
    if !most.is_empty() {
        let shown: Vec<String> = most.iter().take(12).map(|(times, word)| format!("{word:08x}×{times}")).collect();
        println!(
            "{} instructions are the interpreter's, the most met: {}",
            most.iter().map(|(times, _)| times).sum::<usize>(),
            shown.join(" ")
        );
    }
    Ok(())
}
