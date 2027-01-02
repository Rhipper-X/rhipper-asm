//! The compiler of the Emotion Engine's code beside a run of the whole machine: the regions the run
//! asks for lifted, compiled with clang and loaded as DLLs, which are kept for the next run.

use std::ffi::{c_char, c_void};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context as _;
use ra_asm_lift::ee::Lifts;
use ra_asm_lift::port::Build;
use ra_asm_platform::ps2::ee::Ee;
use ra_asm_platform::ps2::iop::Iop;
use ra_asm_platform::ps2::native::{Code, Compiled, Compiler, Enter, Offsets, Region};

use crate::late::News;

pub mod vectors;
pub mod whole;

/// The most regions of a DLL, and the compilers beside the run.
const TOGETHER: usize = 48;
const WORKERS: usize = 2;
/// Raised when the code made of a region changes.
const VERSION: u32 = 5;

/// The record a DLL exports, or a part of an executable has, as its C has it.
#[repr(C)]
pub struct Record {
    enter: Enter,
    functions: *const Code,
    count: u64,
    words: *const u32,
    size: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(module: isize, name: *const c_char) -> *const c_void;
}

/// Compilers that take what a run asks for as it comes, as many regions at once as wait.
pub struct Beside {
    ask: Sender<Region>,
    done: Receiver<Compiled>,
    kept: Vec<Compiled>,
    count: Count,
    news: Sender<News>,
}

/// The regions there are, and those there will be, of both processors.
type Count = Arc<[AtomicUsize; 2]>;

impl Beside {
    /// The compilers of the main processor's code and of the I/O processor's, with the graphs and
    /// the bar of what is compiled over the program's window.
    pub fn shown(dir: &Path) -> anyhow::Result<[Self; 2]> {
        let (tell, news) = channel();
        crate::overlay::start(vec![(news, crate::overlay::CODE)])?;
        Self::both(dir, &tell)
    }

    /// Both, into `dir`, whose DLLs of earlier runs are there from the start.
    pub fn new(dir: &Path) -> anyhow::Result<[Self; 2]> {
        Self::both(dir, &channel().0)
    }

    fn both(dir: &Path, news: &Sender<News>) -> anyhow::Result<[Self; 2]> {
        let count = Count::default();
        let of = |offsets| Self::telling(dir, offsets, count.clone(), news.clone());
        Ok([of(Ee::OFFSETS)?, of(Iop::OFFSETS)?])
    }

    fn telling(dir: &Path, offsets: Offsets, count: Count, news: Sender<News>) -> anyhow::Result<Self> {
        // The code is for one layout of the core and one compiler of it.
        let mut hash = std::hash::DefaultHasher::new();
        (VERSION, offsets).hash(&mut hash);
        let dir = dir.join(format!("{:016x}", hash.finish()));
        std::fs::create_dir_all(&dir).with_context(|| format!("cannot make {}", dir.display()))?;
        let mut kept = Vec::new();
        for file in std::fs::read_dir(&dir)?.flatten() {
            if file.path().extension().is_some_and(|e| e == "dll")
                && let Ok(compiled) = load(&file.path())
            {
                kept.extend(compiled);
            }
        }
        let (ask, asked) = channel::<Region>();
        let (tell, done) = channel();
        let asked = Arc::new(Mutex::new(asked));
        for _ in 0..WORKERS {
            let (asked, tell, dir, news) = (asked.clone(), tell.clone(), dir.clone(), news.clone());
            let mut lifts = Lifts::new(offsets)?;
            std::thread::Builder::new().name("ps2 compiler".to_owned()).spawn(move || {
                ra_asm_platform::thread::behind();
                loop {
                    let regions = {
                        let asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
                        let Ok(first) = asked.recv() else { return };
                        // What is found together comes within a moment.
                        std::thread::sleep(std::time::Duration::from_millis(40));
                        let mut regions = vec![first];
                        while regions.len() < TOGETHER
                            && let Ok(region) = asked.try_recv()
                        {
                            regions.push(region);
                        }
                        regions
                    };
                    match compile(&mut lifts, &dir, &regions) {
                        Ok(compiled) => {
                            for one in compiled {
                                if tell.send(one).is_err() {
                                    return;
                                }
                            }
                        }
                        Err(error) => {
                            eprintln!("code stays interpreted: {error:#}");
                            for _ in &regions {
                                let _ = news.send(News::Failed);
                            }
                        }
                    }
                }
            })?;
        }
        for number in count.iter() {
            number.fetch_add(kept.len(), Relaxed);
        }
        Ok(Self { ask, done, kept, count, news })
    }

    /// One more is compiled, or was found.
    fn tell(&self, compiled: usize, found: usize) {
        self.count[0].fetch_add(compiled, Relaxed);
        self.count[1].fetch_add(found, Relaxed);
        let [compiled, all] = [0, 1].map(|n| self.count[n].load(Relaxed));
        // Nobody may be there to be told.
        let _ = self.news.send(News::Program { compiled, all });
    }
}

impl Compiler for Beside {
    fn ask(&mut self, region: Region) {
        // With no compiler left the code stays the interpreter's.
        if self.ask.send(region).is_ok() {
            let _ = self.news.send(News::Found);
            self.tell(0, 1);
        }
    }

    fn done(&mut self) -> Vec<Compiled> {
        let mut done = std::mem::take(&mut self.kept);
        for one in self.done.try_iter() {
            done.push(one);
            self.tell(1, 0);
            let _ = self.news.send(News::Over);
        }
        done
    }
}

/// The regions compiled, in one DLL for those at different addresses.
pub fn compile(lifts: &mut Lifts, dir: &Path, regions: &[Region]) -> anyhow::Result<Vec<Compiled>> {
    let mut left: Vec<&Region> = regions.iter().collect();
    let mut compiled = Vec::new();
    while !left.is_empty() {
        let mut taken = std::collections::HashSet::new();
        let (now, later): (Vec<&Region>, Vec<&Region>) = left.into_iter().partition(|r| taken.insert(r.entry));
        left = later;
        let now: Vec<Region> = now.into_iter().cloned().collect();
        let source = lifts.compile(&now)?;
        let mut hash = std::hash::DefaultHasher::new();
        source.ll.hash(&mut hash);
        source.c.hash(&mut hash);
        let dll = dir.join(format!("{:016x}.dll", hash.finish()));
        if !dll.exists() {
            let at = dll.with_extension(format!("{}", std::process::id()));
            std::fs::create_dir_all(&at)?;
            let built = build(&at, &source).and_then(|()| Ok(std::fs::rename(at.join("ee.dll"), &dll)?));
            if built.is_ok() {
                let _ = std::fs::remove_dir_all(&at);
            }
            built.with_context(|| format!("{} regions in {}", now.len(), at.display()))?;
        }
        compiled.extend(load(&dll)?);
    }
    Ok(compiled)
}

fn build(at: &Path, source: &ra_asm_lift::ee::Source) -> anyhow::Result<()> {
    std::fs::write(at.join("program.ll"), &source.ll)?;
    std::fs::write(at.join("ee.c"), &source.c)?;
    let build = Build {
        dir: at,
        sources: vec!["program.ll".to_owned(), "ee.c".to_owned()],
        libraries: Vec::new(),
        output: "ee.dll".to_owned(),
        dll: true,
        behind: true,
        compiled: &|_| (),
    };
    build.run()
}

fn load(dll: &Path) -> anyhow::Result<Vec<Compiled>> {
    let record = export(dll, c"ra_ee")?.cast::<Record>();
    // SAFETY: the DLL is one `compile` made, whose record is a `Record`; it is never unloaded.
    read(unsafe { &*record })
}

/// What `dll`, which is never unloaded, has as `name`.
fn export(dll: &Path, name: &std::ffi::CStr) -> anyhow::Result<*const c_void> {
    // A path from the root: another would be looked for beside the program too.
    let dll = std::path::absolute(dll)?;
    let wide: Vec<u16> = dll.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: both strings end in a zero.
    let at = unsafe {
        let module = LoadLibraryW(wide.as_ptr());
        anyhow::ensure!(module != 0, "cannot load {}: {}", dll.display(), std::io::Error::last_os_error());
        GetProcAddress(module, name.as_ptr())
    };
    anyhow::ensure!(!at.is_null(), "{} has no {}", dll.display(), name.to_string_lossy());
    Ok(at)
}

/// The code a record names.
fn read(record: &Record) -> anyhow::Result<Vec<Compiled>> {
    let enter = record.enter;
    // SAFETY: a record is what the C of `ra_asm_lift::ee` has, whose counts are its arrays'.
    let (functions, words) = unsafe {
        (
            std::slice::from_raw_parts(record.functions, record.count as usize),
            std::slice::from_raw_parts(record.words, record.size as usize),
        )
    };
    let mut words = words.iter().copied();
    let mut next = || words.next().context("the DLL's words end early");
    let mut compiled = Vec::new();
    for &code in functions {
        let (entries, floats, count) = (next()?, next()? != 0, next()?);
        let entries = (0..entries).map(|_| next()).collect::<anyhow::Result<Vec<u32>>>()?;
        let mut ranges = Vec::new();
        for _ in 0..count {
            let (start, len) = (next()?, next()?);
            ranges.push((start, (0..len).map(|_| next()).collect::<anyhow::Result<Vec<u32>>>()?));
        }
        compiled.push(Compiled { entries, floats, ranges, code, enter });
    }
    Ok(compiled)
}

#[cfg(test)]
mod tests;
