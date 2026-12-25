//! The programs a run finds loaded that the port has no functions of, compiled while it runs. A
//! console's program loads others over the same RAM as it goes; the processor runs one the
//! first time it is met, a thread behind the run lifts and compiles what was found of it, and
//! the run calls the compiled functions from then on. A program is met a few functions at a
//! time, and each time the ones the run has not are compiled, never those it has. A DLL made so is
//! kept beside the record it was made of, for the next run of the same port; making the port again
//! compiles them into it.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};

use anyhow::Context;
use ra_asm_ir::interp::native::Code;
use ra_asm_lift::port::Build;
use ra_asm_lift::run::loaded_code::{self, Program, Record};
use ra_asm_lift::{LiftOptions, Loaded, RaiseLevel, Resident, Whole};

use crate::shared::{add_imports, watch};
use crate::{Function, Host};

/// The most parts a program's module is compiled in.
const PARTS: usize = 16;

/// What a person is told of the code found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News {
    /// Some was found, and waits for the compiler or is with it until it is `Over`.
    Found,
    /// So many of the functions known of the program it is of are compiled, out of all: those the
    /// run had before count.
    Program { compiled: usize, all: usize },
    /// The compiler is done with one find: the run has its functions, or it had them all.
    Over,
    /// The compiler is done with one, which did not compile: the processor goes on running it.
    Failed,
}

/// Starts the compiler behind the run: `image` is the port's ROM, `port` the programs the port
/// was made with, `dir` where the run records the code it finds, and `tell` is told what becomes
/// of it.
pub(crate) fn start(
    image: Vec<u8>,
    programs: &[Resident],
    dir: &Path,
    host: *mut Host,
    tell: impl Fn(News) + Send + Sync + 'static,
) -> anyhow::Result<()> {
    let port = std::env::current_exe()?;
    let library = ra_asm_lift::port::import_library(&port);
    // A port made before programs were compiled as it runs exports nothing they need.
    anyhow::ensure!(library.is_file(), "the port was made without {}: make it again", library.display());
    let made = std::fs::metadata(&port)?.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let mut work = Work {
        programs: programs.to_vec(),
        library,
        dir: dir.join("compiled"),
        port: format!("{:016x}", made as u64),
        host: host as usize,
        have: HashMap::new(),
    };
    std::fs::create_dir_all(&work.dir)?;
    work.sweep();
    let (sender, receiver): (Sender<Record>, Receiver<Record>) = channel();
    let tell = std::sync::Arc::new(tell);
    let found = tell.clone();
    let sender = Mutex::new(sender);
    loaded_code::compile_with(Box::new(move |record| {
        found(News::Found);
        let _ = sender.lock().unwrap_or_else(PoisonError::into_inner).send(record);
    }));
    // The lift of a large function goes deep.
    std::thread::Builder::new().name("compiler".into()).stack_size(64 << 20).spawn(move || {
        // The program someone plays comes first.
        // SAFETY: the calls are on this thread's own handle.
        unsafe { SetThreadPriority(GetCurrentThread(), -1) };
        let image = match ra_asm_pe::Image::parse(image) {
            Ok(image) => image,
            Err(error) => {
                eprintln!("ra: no program is compiled as the port runs: {error:#}");
                return;
            }
        };
        let rom = Whole::rom_alone(&image);
        while let Ok(record) = receiver.recv() {
            // A record that grew while the compiler was busy is there more than once, the last
            // time with all the others have.
            let mut records = vec![record];
            for record in receiver.try_iter() {
                if let Some(old) = records.iter_mut().find(|old| old.start == record.start && old.bytes == record.bytes) {
                    *old = record;
                    tell(News::Over);
                } else {
                    records.push(record);
                }
            }
            for record in records {
                let started = std::time::Instant::now();
                match work.program(&image, &rom, &record, tell.as_ref()) {
                    Ok(None) => tell(News::Over),
                    Ok(Some(program)) => {
                        eprintln!(
                            "ra: compiled {} functions of the program found at {:#010x} in {:.1} s",
                            program.functions.len(),
                            record.start,
                            started.elapsed().as_secs_f64()
                        );
                        loaded_code::deliver(program);
                        tell(News::Over);
                    }
                    Err(error) => {
                        eprintln!("ra: the program found at {:#010x} stays the processor's: {error:#}", record.start);
                        tell(News::Failed);
                    }
                }
            }
        }
    })?;
    Ok(())
}

struct Work {
    /// The programs the port was made with.
    programs: Vec<Resident>,
    library: PathBuf,
    dir: PathBuf,
    /// What tells this build of the port from another, whose DLLs are no use to it.
    port: String,
    host: usize,
    /// The functions the run has of each record, by its name.
    have: HashMap<String, BTreeSet<u64>>,
}

/// What a late program's DLL gives the run ([`ra_asm_lift::port::late_source`]).
#[repr(C)]
struct Late {
    functions: *const Function,
    imports: *const *const c_char,
    first: *mut u64,
    tables: *const u8,
    tables_size: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetCurrentThread() -> isize;
    fn SetThreadPriority(thread: isize, priority: i32) -> i32;
    fn GetProcAddress(module: isize, name: *const c_char) -> *const c_void;
}

impl Work {
    /// Deletes the files other builds of the port left.
    fn sweep(&self) {
        let Ok(files) = std::fs::read_dir(&self.dir) else { return };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let ours = name.len() > 17 && name.as_bytes()[16] == b'-' && name[..16].bytes().all(|b| b.is_ascii_hexdigit());
            if ours && !name.starts_with(&self.port) {
                let path = file.path();
                let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
            }
        }
    }

    /// The functions the run has of the record `name` before any is compiled for it here: the
    /// port's own, and those of the DLLs earlier runs of it made, which the run takes now.
    fn before(&self, name: &str, record: &Record) -> BTreeSet<u64> {
        let of_port = self.programs.iter().filter(|part| part.start == u64::from(record.start) && part.bytes.starts_with(&record.bytes));
        let mut have: BTreeSet<u64> = of_port.flat_map(|part| part.functions.keys().copied()).collect();
        let start = format!("{}-{name}-", self.port);
        for file in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let file_name = file.file_name().to_string_lossy().into_owned();
            if file_name.starts_with(&start)
                && file_name.ends_with(".dll")
                && let Ok(program) = self.load(&file.path())
            {
                have.extend(program.resident.functions.keys());
                loaded_code::deliver(program);
            }
        }
        have
    }

    /// The functions of `record` the run has not, compiled; `None` where it has them all.
    fn program(
        &mut self,
        image: &ra_asm_pe::Image,
        rom: &ra_asm_lift::Analysis<'_>,
        record: &Record,
        tell: &(dyn Fn(News) + Sync),
    ) -> anyhow::Result<Option<Program>> {
        let name = record.name();
        if !self.have.contains_key(&name) {
            let before = self.before(&name, record);
            self.have.insert(name.clone(), before);
        }
        let have = &self.have[&name];
        let met = || record.entries.iter().chain(&record.continuations).map(|&at| u64::from(at));
        if met().all(|at| have.contains(&at)) {
            return Ok(None);
        }
        let entries: Vec<u64> = record.entries.iter().map(|&at| u64::from(at)).collect();
        let continuations: Vec<u64> = record.continuations.iter().map(|&at| u64::from(at)).collect();
        let program = Loaded::recorded(record.start, &record.bytes, "late.exe", &entries, &continuations)?;
        let options = LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
        let lifted = Whole::lift_program(image, rom, &program, have, options, RaiseLevel::Machine).lifted;
        if lifted.functions.is_empty() {
            return Ok(None);
        }
        // Each DLL is named for the functions it has.
        let hash = lifted.functions.keys().fold(0xcbf2_9ce4_8422_2325u64, |hash, at| (hash ^ at).wrapping_mul(0x0100_0000_01b3));
        let dll = self.dir.join(format!("{}-{name}-{hash:016x}.dll", self.port));
        let at = dll.with_extension("");
        std::fs::create_dir_all(&at)?;
        let built = Self::compile(lifted, &at, &self.library, have.len(), tell);
        // Under its own name only once it is whole: the run may end in the middle.
        let kept = built.and_then(|made| std::fs::rename(made, &dll).context("cannot keep the program's DLL"));
        let _ = std::fs::remove_dir_all(&at);
        kept?;
        let program = self.load(&dll)?;
        if let Some(have) = self.have.get_mut(&name) {
            have.extend(program.resident.functions.keys());
        }
        Ok(Some(program))
    }

    /// The DLL of `lifted`, whose program the run has `before` functions of.
    fn compile(
        mut lifted: ra_asm_lift::Lifted,
        dir: &Path,
        library: &Path,
        before: usize,
        tell: &(dyn Fn(News) + Sync),
    ) -> anyhow::Result<PathBuf> {
        // The run has the functions compiled or not at all: what it reads is all but their bodies.
        let mut module = std::mem::take(&mut lifted.module);
        let functions = std::mem::take(&mut module.functions);
        lifted.module = module.clone();
        lifted.module.globals.clear();
        std::fs::write(dir.join("tables.bin"), ra_asm_lift::port::tables(&lifted))?;
        module.functions = functions;
        ra_asm_lift::port::nativize(&mut module);
        lifted.module = module;
        std::fs::write(dir.join("late.c"), ra_asm_lift::port::late_source(&lifted))?;
        let (mut sources, mut sizes) = (Vec::new(), Vec::new());
        let parts = ra_asm_lift::port::split(lifted.module, PARTS);
        let all = before + parts.iter().map(|part| part.functions.len()).sum::<usize>();
        tell(News::Program { compiled: before, all });
        for (n, part) in parts.iter().enumerate() {
            let name = Build::part(n);
            std::fs::write(dir.join(&name), ra_asm_lift::port::late_text(part))?;
            sources.push(name);
            sizes.push(part.functions.len());
        }
        sources.push("late.c".to_owned());
        // The C beside the parts has none of the functions.
        let compiled = Mutex::new(before);
        let done = |number: usize| {
            // Told under the lock: the compilers end at once, and the count only rises.
            let mut compiled = compiled.lock().unwrap_or_else(PoisonError::into_inner);
            *compiled += sizes.get(number).copied().unwrap_or(0);
            tell(News::Program { compiled: *compiled, all });
        };
        let build = Build {
            dir,
            sources,
            libraries: vec![library.into()],
            output: "late.dll".to_owned(),
            dll: true,
            behind: true,
            compiled: &done,
        };
        build.run()?;
        Ok(dir.join("late.dll"))
    }

    fn load(&self, dll: &Path) -> anyhow::Result<Program> {
        let wide: Vec<u16> = dll.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: the DLL is one `compile` made: its record is a `Late`, whose tables end as the
        // port's do, and it is never unloaded.
        let (late, functions, names, tables) = unsafe {
            let module = LoadLibraryW(wide.as_ptr());
            anyhow::ensure!(module != 0, "cannot load {}: {}", dll.display(), std::io::Error::last_os_error());
            let late = GetProcAddress(module, c"ra_late".as_ptr()).cast::<Late>();
            anyhow::ensure!(!late.is_null(), "{} is no program compiled for a run", dll.display());
            let late = &*late;
            let mut functions: Vec<(u64, Code)> = Vec::new();
            let mut at = late.functions;
            while let Some(code) = (*at).code {
                functions.push(((*at).address, code));
                at = at.add(1);
            }
            let mut names = Vec::new();
            let mut at = late.imports;
            while !(*at).is_null() {
                names.push(CStr::from_ptr(*at).to_string_lossy().into_owned());
                at = at.add(1);
            }
            (late, functions, names, std::slice::from_raw_parts(late.tables, late.tables_size as usize))
        };
        let lifted = ra_asm_lift::port::start(tables)?;
        let first = add_imports(crate::typed(names, &lifted.module));
        // SAFETY: the DLL's own variable, which its code reads once the run calls it.
        unsafe { *late.first = first };
        let mut residents = lifted.resident;
        let resident = residents.pop().context("the program's tables name none")?;
        let compiled: BTreeSet<u64> = functions.iter().map(|(at, _)| at & u64::from(u32::MAX)).collect();
        anyhow::ensure!(resident.functions.keys().all(|at| compiled.contains(at)), "a function of the program was not compiled");
        let (start, len) = resident.code();
        let host = self.host;
        Ok(Program {
            resident,
            functions,
            windows: lifted.windows.into_iter().collect(),
            taken: Box::new(move || {
                // SAFETY: the port's own record, which only the run's thread touches, where this runs.
                watch(unsafe { &mut *(host as *mut Host) }, [(start & 0x1f_ffff, len)]);
            }),
        })
    }
}
