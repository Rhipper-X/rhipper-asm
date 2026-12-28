//! The engine behind the window: `ras`, run as a child process. What a title does to the engine
//! (a panic of the lift, a fault of a run) ends that process and not the window. A [`Job`] is one
//! or more commands run in order on a thread, its lines kept for the console.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

/// The lines a job keeps: a title that prints without end drops its oldest.
const KEPT_LINES: usize = 5000;

/// Where `ras` is: what `RHIPPER_RAS` names, the one beside this executable, or the one on the
/// `PATH`.
pub(crate) fn find() -> Option<PathBuf> {
    let name = format!("ras{}", std::env::consts::EXE_SUFFIX);
    if let Some(named) = std::env::var_os("RHIPPER_RAS").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(named);
    }
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(&name)));
    let on_path = std::env::var_os("PATH").into_iter().flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>());
    beside.into_iter().chain(on_path.map(|dir| dir.join(&name))).find(|p| p.is_file())
}

/// The Windows flag of a process that gets no console window.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A command that opens no console window of its own.
pub(crate) fn quiet(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    // A port says of the frames that ran late, and what of, as they happen.
    command.env("RA_SLOW_FRAMES", "1");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
    command
}

/// What `ras` prints on stdout for `args`; its last error line when it fails.
pub(crate) fn ask<S: AsRef<std::ffi::OsStr>>(ras: &Path, args: &[S]) -> Result<String> {
    let out = quiet(ras).args(args).stdin(Stdio::null()).output().with_context(|| format!("cannot start {}", ras.display()))?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        bail!("{}", text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("ras failed and said nothing"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A command of a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The directory it runs in; the window's own without one.
    pub dir: Option<PathBuf>,
}

/// Which stream a line came from: the job's own words, the command's output or its errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum From {
    Job,
    Out,
    Err,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Running,
    Done,
    /// A command ended with this exit code; `None` when it could not start or was killed.
    Failed(Option<i32>),
    Stopped,
}

struct Shared {
    lines: Mutex<VecDeque<(From, String)>>,
    /// The state, and how long the job took once it ended.
    state: Mutex<(State, Option<Duration>)>,
    child: Mutex<Option<Child>>,
    stop: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn say(&self, from: From, line: String) {
        let mut lines = lock(&self.lines);
        if lines.len() == KEPT_LINES {
            lines.pop_front();
        }
        lines.push_back((from, line));
    }

    /// Runs `step` to its end.
    fn run(self: &Arc<Self>, step: &Step, environment: &[(&'static str, String)]) -> State {
        let mut command = quiet(&step.program);
        command.envs(environment.iter().map(|(name, value)| (name, value)));
        command.args(&step.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Some(dir) = &step.dir {
            command.current_dir(dir);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                self.say(From::Err, format!("cannot start {}: {e}", step.program.display()));
                return State::Failed(None);
            }
        };
        let readers = [
            child.stdout.take().map(|s| self.read(From::Out, Box::new(s))),
            child.stderr.take().map(|s| self.read(From::Err, Box::new(s))),
        ];
        *lock(&self.child) = Some(child);
        let ended = loop {
            // a stop between two steps, or before the child was kept, is seen here
            if self.stop.load(Ordering::Relaxed) {
                self.kill();
            }
            let status = lock(&self.child).as_mut().map(Child::try_wait);
            match status {
                Some(Ok(None)) => std::thread::sleep(Duration::from_millis(30)),
                Some(Ok(Some(status))) => break status.code().filter(|_| !self.stop.load(Ordering::Relaxed)),
                Some(Err(_)) | None => break None,
            }
        };
        *lock(&self.child) = None;
        for reader in readers.into_iter().flatten() {
            let _ = reader.join();
        }
        match ended {
            _ if self.stop.load(Ordering::Relaxed) => State::Stopped,
            Some(0) => State::Done,
            code => State::Failed(code),
        }
    }

    /// Keeps the lines of `stream` as they come.
    fn read(self: &Arc<Self>, from: From, stream: Box<dyn Read + Send>) -> std::thread::JoinHandle<()> {
        let shared = Arc::clone(self);
        std::thread::spawn(move || {
            let mut stream = BufReader::new(stream);
            let mut line = Vec::new();
            while stream.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                shared.say(from, String::from_utf8_lossy(&line).trim_end().to_owned());
                line.clear();
            }
        })
    }

    /// Ends the running command and what it started: a port may go on in a process of its own.
    fn kill(&self) {
        let mut child = lock(&self.child);
        let Some(child) = child.as_mut() else { return };
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(windows)]
        {
            let _ = quiet(Path::new("taskkill")).args(["/T", "/F", "/PID", &child.id().to_string()]).output();
        }
        let _ = child.kill();
    }
}

/// Commands at work, or done: what they print, and how they ended.
pub(crate) struct Job {
    /// What the job is, for its header: `Recompile`.
    pub name: String,
    started: Instant,
    shared: Arc<Shared>,
}

impl Job {
    /// Starts `steps`, one after another; the first that fails ends the job.
    pub(crate) fn start(name: &str, steps: Vec<Step>) -> Self {
        Self::start_in(name, steps, Vec::new())
    }

    /// As [`Self::start`], with `environment` added to the window's own.
    pub(crate) fn start_in(name: &str, steps: Vec<Step>, environment: Vec<(&'static str, String)>) -> Self {
        let shared = Arc::new(Shared {
            lines: Mutex::default(),
            state: Mutex::new((State::Running, None)),
            child: Mutex::default(),
            stop: AtomicBool::new(false),
        });
        let started = Instant::now();
        let work = Arc::clone(&shared);
        std::thread::spawn(move || {
            let mut state = State::Done;
            for step in &steps {
                let words: Vec<_> = step.args.iter().map(|a| a.to_string_lossy()).collect();
                let program = step.program.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                work.say(From::Job, format!("{program} {}", words.join(" ")));
                state = work.run(step, &environment);
                if state != State::Done {
                    break;
                }
            }
            *lock(&work.state) = (state, Some(started.elapsed()));
        });
        Self { name: name.to_owned(), started, shared }
    }

    pub(crate) fn state(&self) -> State {
        lock(&self.shared.state).0
    }

    /// How long the job has run, or took.
    pub(crate) fn elapsed(&self) -> Duration {
        lock(&self.shared.state).1.unwrap_or_else(|| self.started.elapsed())
    }

    pub(crate) fn lines<R>(&self, read: impl FnOnce(&VecDeque<(From, String)>) -> R) -> R {
        read(&lock(&self.shared.lines))
    }

    /// Asks the job to end; its thread ends the running command.
    pub(crate) fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }

    /// Ends the job now: what it started is gone when this returns.
    pub(crate) fn end(&self) {
        self.stop();
        self.shared.kill();
    }
}

impl Drop for Job {
    /// A job goes with the window, or with the next job: nothing it started is left running.
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::{From, Job, State, Step};
    use std::time::{Duration, Instant};

    fn cargo(args: &[&str]) -> Step {
        Step { program: env!("CARGO").into(), args: args.iter().map(Into::into).collect(), dir: None }
    }

    fn ended(job: &Job) -> State {
        let from = Instant::now();
        while job.state() == State::Running && from.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(10));
        }
        job.state()
    }

    #[test]
    fn a_job_keeps_what_its_steps_print() {
        let job = Job::start("versions", vec![cargo(&["--version"]), cargo(&["--version"])]);
        assert_eq!(ended(&job), State::Done);
        let printed = job.lines(|lines| lines.iter().filter(|(from, line)| *from == From::Out && line.starts_with("cargo ")).count());
        assert_eq!(printed, 2);
    }

    #[test]
    fn a_failed_step_ends_the_job() {
        let job = Job::start("fails", vec![cargo(&["no-such-command-here"]), cargo(&["--version"])]);
        assert!(matches!(ended(&job), State::Failed(Some(_))));
        assert!(job.lines(|lines| lines.iter().all(|(from, _)| *from != From::Out)), "the second step ran");
    }

    #[test]
    fn a_program_that_is_not_there_is_a_failure() {
        let job = Job::start("missing", vec![Step { program: "no-such-program-here".into(), args: Vec::new(), dir: None }]);
        assert_eq!(ended(&job), State::Failed(None));
    }
}
