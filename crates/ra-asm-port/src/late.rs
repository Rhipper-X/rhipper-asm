//! The programs a run finds loaded that the port has no functions of, compiled while it runs. A
//! console's program loads others over the same RAM as it goes; the processor runs one the
//! first time it is met, a thread behind the run lifts and compiles what was found of it, and
//! the run calls the compiled functions from then on. A DLL made so is kept beside the record it
//! was made of, for the next run of the same port; making the port again compiles them into it.

use std::collections::BTreeSet;
use std::ffi::{CStr, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};

use anyhow::Context;
use ra_asm_ir::interp::native::Code;
use ra_asm_lift::port::Build;
use ra_asm_lift::run::loaded_code::{self, Program, Record};
use ra_asm_lift::{LiftOptions, Loaded, RaiseLevel, Whole};

use crate::shared::{add_imports, watch};
use crate::{Function, Host};

/// The most parts a program's module is compiled in.
const PARTS: usize = 8;

/// What a person is told of the programs found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum News {
    /// One was found at an address, and waits for the compiler or is with it.
    Found(u32),
    /// The run has the functions of one, so many.
    Compiled(usize),
    /// One did not compile: the processor goes on running it.
    Failed,
}

/// Starts the compiler behind the run: `image` is the port's ROM, `dir` where the run records
/// the code it finds, and `tell` is told what becomes of it.
pub(crate) fn start(image: Vec<u8>, dir: &Path, host: *mut Host, tell: impl Fn(News) + Send + Sync + 'static) -> anyhow::Result<()> {
    let port = std::env::current_exe()?;
    let library = ra_asm_lift::port::import_library(&port);
    // A port made before programs were compiled as it runs exports nothing they need.
    anyhow::ensure!(library.is_file(), "the port was made without {}: make it again", library.display());
    let made = std::fs::metadata(&port)?.modified()?.duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let work = Work {
        image,
        library,
        dir: dir.join("compiled"),
        port: format!("{:016x}", made as u64),
        host: host as usize,
        begun: Mutex::default(),
    };
    std::fs::create_dir_all(&work.dir)?;
    work.sweep();
    let (sender, receiver): (Sender<Record>, Receiver<Record>) = channel();
    let tell = std::sync::Arc::new(tell);
    let found = tell.clone();
    let sender = Mutex::new(sender);
    loaded_code::compile_with(Box::new(move |record| {
        found(News::Found(record.start));
        let _ = sender.lock().unwrap_or_else(PoisonError::into_inner).send(record);
    }));
    // The lift of a large function goes deep.
    std::thread::Builder::new().name("compiler".into()).stack_size(64 << 20).spawn(move || {
        // The program someone plays comes first.
        // SAFETY: the calls are on this thread's own handle.
        unsafe { SetThreadPriority(GetCurrentThread(), -15) };
        let image = match ra_asm_pe::Image::parse(work.image.clone()) {
            Ok(image) => image,
            Err(error) => {
                eprintln!("ra: no program is compiled as the port runs: {error:#}");
                return;
            }
        };
        while let Ok(record) = receiver.recv() {
            let started = std::time::Instant::now();
            // An earlier run's, which has fewer of the functions, until this one's is compiled.
            if let Some(program) = work.earlier(&record) {
                loaded_code::deliver(program);
            }
            match work.program(&image, &record) {
                Ok(program) => {
                    let functions = program.functions.len();
                    eprintln!(
                        "ra: compiled the program found at {:#010x}: {functions} functions in {:.1} s",
                        record.start,
                        started.elapsed().as_secs_f64()
                    );
                    loaded_code::deliver(program);
                    tell(News::Compiled(functions));
                }
                Err(error) => {
                    eprintln!("ra: the program found at {:#010x} stays the processor's: {error:#}", record.start);
                    tell(News::Failed);
                }
            }
        }
    })?;
    Ok(())
}

struct Work {
    image: Vec<u8>,
    library: PathBuf,
    dir: PathBuf,
    /// What tells this build of the port from another, whose DLLs are no use to it.
    port: String,
    host: usize,
    /// The records this run has begun with.
    begun: Mutex<BTreeSet<String>>,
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

    /// The DLLs earlier runs made of `record`, the newest first.
    fn kept(&self, record: &str) -> Vec<PathBuf> {
        let start = format!("{}-{record}-", self.port);
        let files = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut kept: Vec<_> = files
            .filter(|file| {
                let name = file.file_name().to_string_lossy().into_owned();
                name.starts_with(&start) && name.ends_with(".dll")
            })
            .filter_map(|file| Some((file.metadata().ok()?.modified().ok()?, file.path())))
            .collect();
        kept.sort_unstable();
        kept.into_iter().rev().map(|(_, path)| path).collect()
    }

    /// The program of `record` as an earlier run compiled it, where that one had not met all its
    /// entries: once, before the first of this run's own is compiled.
    fn earlier(&self, record: &Record) -> Option<Program> {
        let name = record.name();
        if !self.begun.lock().unwrap_or_else(PoisonError::into_inner).insert(name.clone()) || self.dll(record).is_file() {
            return None;
        }
        let mut kept = self.kept(&name).into_iter();
        let newest = kept.next()?;
        for older in kept {
            let _ = std::fs::remove_file(older);
        }
        self.load(&newest).ok()
    }

    /// The DLL of `record` with all the entries it has now.
    fn dll(&self, record: &Record) -> PathBuf {
        // One record's entries grow from run to run, and each set of them is a DLL.
        let met = record.entries.iter().map(|&at| u64::from(at) << 1);
        let met = met.chain(record.continuations.iter().map(|&at| u64::from(at) << 1 | 1));
        let met = met.fold(0xcbf2_9ce4_8422_2325u64, |hash, at| (hash ^ at).wrapping_mul(0x0100_0000_01b3));
        self.dir.join(format!("{}-{}-{met:016x}.dll", self.port, record.name()))
    }

    /// The program of `record`: from the DLL an earlier run made of it, or a new one.
    fn program(&self, image: &ra_asm_pe::Image, record: &Record) -> anyhow::Result<Program> {
        let entries: Vec<u64> = record.entries.iter().map(|&at| u64::from(at)).collect();
        let continuations: Vec<u64> = record.continuations.iter().map(|&at| u64::from(at)).collect();
        let dll = self.dll(record);
        if !dll.is_file() {
            let at = dll.with_extension("");
            std::fs::create_dir_all(&at)?;
            let built = Self::compile(image, record, &entries, &continuations, &at, &self.library);
            // Under its own name only once it is whole: the run may end in the middle.
            let kept = built.and_then(|made| std::fs::rename(made, &dll).context("cannot keep the program's DLL"));
            let _ = std::fs::remove_dir_all(&at);
            kept?;
        }
        self.load(&dll)
    }

    fn compile(
        image: &ra_asm_pe::Image,
        record: &Record,
        entries: &[u64],
        continuations: &[u64],
        dir: &Path,
        library: &Path,
    ) -> anyhow::Result<PathBuf> {
        let program = Loaded::recorded(record.start, &record.bytes, "late.exe", entries, continuations)?;
        let options = LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
        let mut lifted = Whole::lift_program(image, &program, options, RaiseLevel::Machine).lifted;
        anyhow::ensure!(!lifted.functions.is_empty(), "no function was found in it");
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
        let mut sources = Vec::new();
        for (n, part) in ra_asm_lift::port::split(lifted.module, PARTS).iter().enumerate() {
            let name = Build::part(n);
            std::fs::write(dir.join(&name), ra_asm_lift::port::late_text(part))?;
            sources.push(name);
        }
        sources.push("late.c".to_owned());
        Build { dir, sources, libraries: vec![library.into()], output: "late.dll".to_owned(), dll: true, behind: true }.run()?;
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
