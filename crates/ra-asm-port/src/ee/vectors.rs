//! The compiler of the vector units' programs beside a run: each written as C, compiled with clang
//! into a DLL of its own, and kept with its C for the next run.

use std::collections::HashSet;
use std::ffi::c_void;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use anyhow::Context as _;
use ra_asm_lift::port::Build;
use ra_asm_lift::vu_program::Program;
use ra_asm_platform::ps2::vu::native::{Asked, Code, Compiler, Made};

const WORKERS: usize = 3;
/// Raised when the code made of a program changes.
const VERSION: u32 = 1;

pub struct Programs {
    queue: Arc<Queue>,
    done: Receiver<Made>,
    kept: Vec<Made>,
}

impl Programs {
    /// The compilers of both units, into `dir`, whose programs of earlier runs are there from the
    /// start.
    pub fn both(dir: &Path) -> anyhow::Result<[Box<dyn Compiler>; 2]> {
        Self::beside(dir, Default::default())
    }

    /// The same, with the programs an executable has.
    pub fn beside(dir: &Path, [of_0, of_1]: [Vec<Made>; 2]) -> anyhow::Result<[Box<dyn Compiler>; 2]> {
        Ok([Box::new(Self::new(&folder(dir, 0), of_0)?), Box::new(Self::new(&folder(dir, 1), of_1)?)])
    }

    fn new(dir: &Path, mut kept: Vec<Made>) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
        for file in std::fs::read_dir(dir)?.flatten() {
            if file.path().extension().is_some_and(|e| e == "pairs")
                && let Ok(made) = read(&file.path())
            {
                kept.push(made);
            }
        }
        let (tell, done) = channel();
        let queue = Arc::new(Queue::default());
        for _ in 0..WORKERS {
            let (queue, tell, dir) = (queue.clone(), tell.clone(), dir.to_owned());
            std::thread::Builder::new().name("ps2 vector compiler".to_owned()).spawn(move || {
                ra_asm_platform::thread::behind();
                while let Some(program) = queue.next() {
                    let made = match Work::of(program) {
                        // What another request has begun or done is told of once.
                        Ok(work) if !queue.begins(&work.name) => continue,
                        Ok(work) => work.done(&dir),
                        Err(made) => Ok(made),
                    };
                    match made {
                        Ok(made) => {
                            if tell.send(made).is_err() {
                                return;
                            }
                        }
                        Err(error) => eprintln!("a vector program stays interpreted: {error:#}"),
                    }
                }
            })?;
        }
        Ok(Self { queue, done, kept })
    }
}

impl Drop for Programs {
    fn drop(&mut self) {
        self.queue.list().closed = true;
        self.queue.more.notify_all();
    }
}

/// What is asked for and not begun. The last asked for is the first to be done: it is what the
/// picture needs now.
#[derive(Default)]
struct Queue {
    asked: Mutex<List>,
    more: Condvar,
}

#[derive(Default)]
struct List {
    waiting: Vec<Asked>,
    begun: HashSet<String>,
    closed: bool,
}

impl Queue {
    fn list(&self) -> MutexGuard<'_, List> {
        self.asked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a program; None once the run is over.
    fn next(&self) -> Option<Asked> {
        let mut list = self.list();
        loop {
            if list.closed {
                return None;
            }
            if let Some(program) = list.waiting.pop() {
                return Some(program);
            }
            list = self.more.wait(list).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Whether the program `name` had not been begun.
    fn begins(&self, name: &str) -> bool {
        self.list().begun.insert(name.to_owned())
    }
}

fn folder(dir: &Path, unit: usize) -> PathBuf {
    dir.join(format!("vu{unit}-{VERSION}"))
}

/// The C and the record of each program of `unit` that runs with their compiler in `dir` left.
pub fn left(dir: &Path, unit: usize) -> anyhow::Result<Vec<(String, Vec<u32>)>> {
    let mut records: Vec<PathBuf> = std::fs::read_dir(folder(dir, unit))?.flatten().map(|file| file.path()).collect();
    records.retain(|file| file.extension().is_some_and(|e| e == "pairs"));
    records.sort();
    records.iter().map(|file| Ok((std::fs::read_to_string(file.with_extension("c"))?, words(file)?))).collect()
}

impl Compiler for Programs {
    fn ask(&mut self, program: Asked) {
        self.queue.list().waiting.push(program);
        self.queue.more.notify_one();
    }

    fn done(&mut self) -> Vec<Made> {
        let mut done = std::mem::take(&mut self.kept);
        done.extend(self.done.try_iter());
        done
    }
}

/// The program compiled, or found from before.
pub fn compile(dir: &Path, asked: Asked) -> anyhow::Result<Made> {
    Work::of(asked).map_or_else(Ok, |work| work.done(dir))
}

/// The C of a program, and what it is kept as.
struct Work {
    name: String,
    c: String,
    record: Vec<u32>,
}

impl Work {
    /// The program as C, or that it does not compile.
    fn of(Asked { entry, words, status }: Asked) -> Result<Self, Made> {
        let program = Program { entry, words, status };
        let Some(source) = program.compile() else {
            // Nothing but this very program memory is known not to compile.
            let pairs = program.words.as_chunks::<2>().0.iter().zip(0..).map(|(words, n)| (n, *words)).collect();
            return Err(Made { entry, status, pairs, code: None });
        };
        // The entry, whether the status is kept, and each pair's number with its words.
        let mut record = vec![u32::from(entry), u32::from(status)];
        for &n in &source.pairs {
            let at = 2 * usize::from(n);
            record.extend([u32::from(n), program.words[at], program.words[at + 1]]);
        }
        // Pairs that differ in bits of no meaning have the same C, and are looked up by their own.
        let mut hash = std::hash::DefaultHasher::new();
        (&source.c, &record).hash(&mut hash);
        Ok(Self { name: format!("{entry:03x}-{:016x}", hash.finish()), c: source.c, record })
    }

    fn done(&self, dir: &Path) -> anyhow::Result<Made> {
        let pairs = dir.join(format!("{}.pairs", self.name));
        if !pairs.exists() {
            let at = dir.join(format!("{}.{}", self.name, std::process::id()));
            std::fs::create_dir_all(&at)?;
            std::fs::write(at.join("vu.c"), &self.c)?;
            let build = Build {
                dir: &at,
                sources: vec!["vu.c".to_owned()],
                libraries: Vec::new(),
                output: "vu.dll".to_owned(),
                dll: true,
                behind: true,
                compiled: &|_| (),
            };
            build.run().with_context(|| format!("the program in {}", at.display()))?;
            std::fs::rename(at.join("vu.dll"), pairs.with_extension("dll"))?;
            std::fs::rename(at.join("vu.c"), pairs.with_extension("c"))?;
            let _ = std::fs::remove_dir_all(&at);
            std::fs::write(&pairs, self.record.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>())?;
        }
        read(&pairs)
    }
}

fn words(record: &Path) -> anyhow::Result<Vec<u32>> {
    Ok(std::fs::read(record)?.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect())
}

fn read(record: &Path) -> anyhow::Result<Made> {
    let code = super::export(&record.with_extension("dll"), c"ra_vu")?;
    // SAFETY: the DLL is one `compile` made, whose export is this function.
    let code = unsafe { std::mem::transmute::<*const c_void, Code>(code) };
    made(&words(record)?, code).with_context(|| format!("{} is no program's", record.display()))
}

/// The program of a record, whose code is `code`.
pub fn made(record: &[u32], code: Code) -> Option<Made> {
    let [entry, status, pairs @ ..] = record else { return None };
    let pairs = pairs.as_chunks::<3>().0.iter().map(|&[n, lower, upper]| (n as u16, [lower, upper])).collect();
    Some(Made { entry: *entry as u16, status: *status != 0, pairs, code: Some(code) })
}

#[cfg(test)]
mod tests;
