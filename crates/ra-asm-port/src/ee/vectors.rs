//! The compiler of the vector units' programs beside a run: each written as C, compiled with clang
//! into a DLL of its own, and kept with its C for the next run.

use std::ffi::c_void;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::Context as _;
use ra_asm_lift::port::Build;
use ra_asm_lift::vu_program::Program;
use ra_asm_platform::ps2::vu::native::{Asked, Code, Compiler, Made};

const WORKERS: usize = 3;
/// Raised when the code made of a program changes.
const VERSION: u32 = 1;

pub struct Programs {
    ask: Sender<Asked>,
    done: Receiver<Made>,
    kept: Vec<Made>,
}

impl Programs {
    /// The compilers of both units, into `dir`, whose programs of earlier runs are there from the
    /// start.
    pub fn both(dir: &Path) -> anyhow::Result<[Box<dyn Compiler>; 2]> {
        Ok([Box::new(Self::new(&dir.join(format!("vu0-{VERSION}")))?), Box::new(Self::new(&dir.join(format!("vu1-{VERSION}")))?)])
    }

    fn new(dir: &Path) -> anyhow::Result<Self> {
        std::fs::create_dir_all(dir).with_context(|| format!("cannot make {}", dir.display()))?;
        let mut kept = Vec::new();
        for file in std::fs::read_dir(dir)?.flatten() {
            if file.path().extension().is_some_and(|e| e == "pairs")
                && let Ok(made) = read(&file.path())
            {
                kept.push(made);
            }
        }
        let (ask, asked) = channel::<Asked>();
        let (tell, done) = channel();
        let asked = Arc::new(Mutex::new(asked));
        for _ in 0..WORKERS {
            let (asked, tell, dir) = (asked.clone(), tell.clone(), dir.to_owned());
            std::thread::Builder::new().name("ps2 vector compiler".to_owned()).spawn(move || {
                loop {
                    let Ok(program) = asked.lock().unwrap_or_else(PoisonError::into_inner).recv() else { return };
                    match compile(&dir, program) {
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
        Ok(Self { ask, done, kept })
    }
}

impl Compiler for Programs {
    fn ask(&mut self, program: Asked) {
        // With no compiler left the program stays the interpreter's.
        let _ = self.ask.send(program);
    }

    fn done(&mut self) -> Vec<Made> {
        let mut done = std::mem::take(&mut self.kept);
        done.extend(self.done.try_iter());
        done
    }
}

/// The program compiled, or found from before.
pub fn compile(dir: &Path, asked: Asked) -> anyhow::Result<Made> {
    let Asked { entry, words, status } = asked;
    let program = Program { entry, words, status };
    let Some(source) = program.compile() else {
        // Nothing but this very program memory is known not to compile.
        let pairs = program.words.as_chunks::<2>().0.iter().zip(0..).map(|(words, n)| (n, *words)).collect();
        return Ok(Made { entry, status, pairs, code: None });
    };
    let mut hash = std::hash::DefaultHasher::new();
    source.c.hash(&mut hash);
    let name = format!("{entry:03x}-{:016x}", hash.finish());
    let pairs = dir.join(format!("{name}.pairs"));
    if !pairs.exists() {
        let at = dir.join(format!("{name}.{}", std::process::id()));
        std::fs::create_dir_all(&at)?;
        std::fs::write(at.join("vu.c"), &source.c)?;
        let build = Build {
            dir: &at,
            sources: vec!["vu.c".to_owned()],
            libraries: Vec::new(),
            output: "vu.dll".to_owned(),
            dll: true,
            behind: true,
            compiled: &|_| (),
        };
        build.run().with_context(|| format!("the program at {entry:#x} in {}", at.display()))?;
        std::fs::rename(at.join("vu.dll"), pairs.with_extension("dll"))?;
        std::fs::rename(at.join("vu.c"), pairs.with_extension("c"))?;
        let _ = std::fs::remove_dir_all(&at);
        // The entry, whether the status is kept, and each pair's number with its words.
        let mut record = vec![u32::from(entry), u32::from(status)];
        for &n in &source.pairs {
            let at = 2 * usize::from(n);
            record.extend([u32::from(n), program.words[at], program.words[at + 1]]);
        }
        std::fs::write(&pairs, record.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>())?;
    }
    read(&pairs)
}

fn read(record: &PathBuf) -> anyhow::Result<Made> {
    let words: Vec<u32> = std::fs::read(record)?.as_chunks::<4>().0.iter().map(|word| u32::from_le_bytes(*word)).collect();
    let [entry, status, pairs @ ..] = words.as_slice() else { anyhow::bail!("{} is no program's", record.display()) };
    let code = super::export(&record.with_extension("dll"), c"ra_vu")?;
    // SAFETY: the DLL is one `compile` made, whose export is this function.
    let code = unsafe { std::mem::transmute::<*const c_void, Code>(code) };
    let pairs = pairs.as_chunks::<3>().0.iter().map(|&[n, lower, upper]| (n as u16, [lower, upper])).collect();
    Ok(Made { entry: *entry as u16, status: *status != 0, pairs, code: Some(code) })
}

#[cfg(test)]
mod tests;
