//! `ras smoke`: the analysis, the lift and the emit over every executable and library under a
//! directory, so a crash is found by the corpus before a person finds it. Each file runs in a
//! process of its own with a time limit: a panic, a stack overflow or a hang of one file is a line
//! of the report, not the end of the run.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::{Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

/// The extensions taken without `--ext`: programs, libraries, drivers and the other PE images
/// Windows ships under their own names.
const EXTENSIONS: &[&str] = &["exe", "dll", "sys", "ocx", "cpl", "scr", "drv", "efi"];

/// The slowest files the report lists.
const SLOWEST: usize = 20;

/// The end of a crashed child's stderr the report keeps.
const STDERR_TAIL: usize = 2000;

/// The Win32 structures laid out apart at the two pointer widths (a pointer or a handle among
/// their fields), each with the imports that always take one. An import whose structure may be
/// null (`WriteFile`'s `OVERLAPPED`, a `SECURITY_ATTRIBUTES`) is no line of the census, since a
/// static count cannot tell a null from a record; `CREATESTRUCTA` reaches the window procedure
/// through `CreateWindowExA`. A 32-bit program that calls one of these needs the runtime's adapter
/// of the structure, and has it when the runtime shims the import under its own name
/// ([`ra_asm_lift::raise::prototypes::x86_shim`]): a shimmed import is not in the IR under its
/// Win32 name, so it never matches here. The rows the roadmap's conformance table names come
/// first, then the process structures a program's startup reads.
const STRUCTURES: &[(&str, &[&str])] = &[
    ("WNDCLASSA", &["RegisterClassA"]),
    ("WNDCLASSW", &["RegisterClassW"]),
    ("WNDCLASSEXA", &["RegisterClassExA"]),
    ("WNDCLASSEXW", &["RegisterClassExW"]),
    ("CREATESTRUCTA", &["CreateWindowExA"]),
    ("CREATESTRUCTW", &["CreateWindowExW"]),
    ("MSG", &["GetMessageA", "GetMessageW", "PeekMessageA", "PeekMessageW", "TranslateMessage", "DispatchMessageA", "DispatchMessageW"]),
    ("PAINTSTRUCT", &["BeginPaint", "EndPaint"]),
    ("OVERLAPPED", &["GetOverlappedResult", "GetOverlappedResultEx", "GetQueuedCompletionStatus"]),
    ("MEMORY_BASIC_INFORMATION", &["VirtualQuery", "VirtualQueryEx"]),
    (
        "SLIST_HEADER",
        &["InitializeSListHead", "InterlockedPushEntrySList", "InterlockedPopEntrySList", "InterlockedFlushSList", "QueryDepthSList"],
    ),
    ("INIT_ONCE", &["InitOnceInitialize", "InitOnceExecuteOnce", "InitOnceBeginInitialize", "InitOnceComplete"]),
    ("WSADATA", &["WSAStartup"]),
    (
        "CRITICAL_SECTION",
        &[
            "InitializeCriticalSection",
            "InitializeCriticalSectionAndSpinCount",
            "InitializeCriticalSectionEx",
            "EnterCriticalSection",
            "TryEnterCriticalSection",
            "LeaveCriticalSection",
            "DeleteCriticalSection",
        ],
    ),
    ("STARTUPINFOA", &["GetStartupInfoA", "CreateProcessA"]),
    ("STARTUPINFOW", &["GetStartupInfoW", "CreateProcessW"]),
    ("PROCESS_INFORMATION", &["CreateProcessA", "CreateProcessW"]),
    ("SYSTEM_INFO", &["GetSystemInfo", "GetNativeSystemInfo"]),
    // The records a call hands back that hold pointers or `SIZE_T` fields, met on real programs:
    // the host's are larger, and the program reads its own offsets.
    ("MEMORYSTATUS", &["GlobalMemoryStatus"]),
    ("IP_ADAPTER_INFO", &["GetAdaptersInfo"]),
    ("hostent", &["gethostbyname", "gethostbyaddr"]),
    ("addrinfo", &["getaddrinfo", "freeaddrinfo"]),
    ("OPENFILENAMEA", &["GetOpenFileNameA", "GetSaveFileNameA"]),
    ("OPENFILENAMEW", &["GetOpenFileNameW", "GetSaveFileNameW"]),
    ("WAVEHDR", &["waveOutPrepareHeader", "waveOutWrite", "waveOutUnprepareHeader", "waveInPrepareHeader", "waveInAddBuffer"]),
];

/// The COM interfaces a program reaches through an import that creates an object, by the creator.
/// A 32-bit program calls the object through an x86 vtable, which needs a row of the runtime's
/// COM thunks ([`COM_ROWS`]). `CoCreateInstance` names its interface by an IID the census does
/// not read: its line is `IUnknown`, which every object is. The DirectX creators are the ones a
/// game of the Direct3D 8 and 9 years links.
const INTERFACES: &[(&str, &[&str])] = &[
    ("IUnknown", &["CoCreateInstance", "CoCreateInstanceEx", "CoGetClassObject"]),
    ("IMalloc", &["CoGetMalloc", "SHGetMalloc"]),
    (
        "IStream",
        &["CreateStreamOnHGlobal", "SHCreateMemStream", "SHCreateStreamOnFileA", "SHCreateStreamOnFileW", "SHCreateStreamOnFileEx"],
    ),
    ("IDirect3D8", &["Direct3DCreate8"]),
    ("IDirect3D9", &["Direct3DCreate9", "Direct3DCreate9Ex"]),
    ("IDirectDraw", &["DirectDrawCreate"]),
    ("IDirectDraw7", &["DirectDrawCreateEx"]),
    ("IDirectDrawClipper", &["DirectDrawCreateClipper"]),
    ("IDirectSound", &["DirectSoundCreate"]),
    ("IDirectSound8", &["DirectSoundCreate8"]),
    ("IDirectSoundCapture", &["DirectSoundCaptureCreate", "DirectSoundCaptureCreate8"]),
    ("IDirectInput", &["DirectInputCreateA", "DirectInputCreateW", "DirectInputCreateEx"]),
    ("IDirectInput8", &["DirectInput8Create"]),
    ("IXAudio2", &["XAudio2Create"]),
];

/// The interfaces the runtime answers behind an x86 vtable: none yet. The host COM thunks fill
/// the list, and an interface on it leaves the census.
const COM_ROWS: &[&str] = &[];

/// The three lists of the boundary, in the order the census prints them: the key in the report,
/// the census's heading and the text report's.
const BOUNDARY: [(&str, &str, &str); 3] = [
    ("imports", "The imports without a prototype", "imports without a prototype"),
    ("structures", "The structure parameters without an adapter row", "structure parameters without an adapter row"),
    ("interfaces", "The COM interfaces without a row", "COM interfaces without a row"),
];

/// One share of the files, `<n>/<count>` with `n` from 1: every `count`th by size, so each share
/// has as many of the large ones, and the shares together are all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Part {
    n: usize,
    count: usize,
}

impl Part {
    fn of<T>(self, files: Vec<T>) -> Vec<T> {
        files.into_iter().skip(self.n - 1).step_by(self.count).collect()
    }
}

impl std::str::FromStr for Part {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let numbers = s.split_once('/').and_then(|(n, count)| Some((n.parse().ok()?, count.parse().ok()?)));
        match numbers {
            Some((n, count)) if (1..=count).contains(&n) => Ok(Self { n, count }),
            _ => Err("a share is written <n>/<count>, as 2/7 is the second of seven".to_owned()),
        }
    }
}

/// What `ras smoke` was asked for.
pub(crate) struct Options {
    /// The share of the files to run; all of them without one.
    pub part: Option<Part>,
    /// The time limit of one file.
    pub timeout: Duration,
    /// The files run at once.
    pub jobs: usize,
    /// The time limit of the whole run: the files not started when it is spent are skipped.
    pub budget: Option<Duration>,
    /// How many directory levels under the root to enter; every level with `None`.
    pub depth: Option<usize>,
    /// The extensions to take; [`EXTENSIONS`] when empty.
    pub extensions: Vec<String>,
    /// The `--signatures` of the command, passed to each file's process.
    pub signatures: Vec<PathBuf>,
    /// Where to write the report as JSON, beside what stdout gets.
    pub out: Option<PathBuf>,
    /// No line per file on stderr.
    pub quiet: bool,
    /// The report on stdout as JSON.
    pub json: bool,
    /// The census on stdout instead of the tables: the mnemonics the lift traps on, then the
    /// boundary (the imports without a prototype, the structures without an adapter row, the COM
    /// interfaces without a row), each as a pending list. The JSON report carries the same
    /// counts, so `json` wins over it.
    pub census: bool,
}

/// How one file ended.
struct Outcome {
    file: PathBuf,
    /// `ok`, `error` (the image is refused, such as a format the loader does not read), `panic`,
    /// `crash` (the process died without a word, such as a stack overflow), `timeout`, or
    /// `skipped` (not started before the run's budget was spent).
    status: &'static str,
    /// The stage the file was in when it ended.
    stage: String,
    seconds: f64,
    /// The result line of the file's process: its stage times, its coverage, its panic or its
    /// error; null when the process ended without one.
    result: Value,
    /// The exit code of a crash, in hexadecimal.
    exit_code: Option<String>,
    /// The end of a crash's stderr.
    stderr: String,
}

/// Runs every file under `dir` and prints the report; fails when a file panicked or crashed,
/// after the report is out.
pub(crate) fn smoke(dir: &Path, options: &Options) -> Result<()> {
    let extensions: Vec<String> =
        if options.extensions.is_empty() { EXTENSIONS.iter().map(|e| (*e).to_owned()).collect() } else { options.extensions.clone() };
    let mut files = files(dir, options.depth, &extensions);
    // The smallest first, so a budget that runs out leaves the fewest files unrun.
    files.sort_by_cached_key(|f| std::fs::metadata(f).map_or(u64::MAX, |m| m.len()));
    if let Some(part) = options.part {
        files = part.of(files);
    }
    let exe = std::env::current_exe().context("cannot find the ras executable to run the files with")?;
    let started = Instant::now();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let outcomes = Mutex::new(Vec::with_capacity(files.len()));
    std::thread::scope(|scope| {
        for _ in 0..options.jobs.max(1) {
            scope.spawn(|| {
                while let Some(file) = files.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let outcome = if options.budget.is_some_and(|b| started.elapsed() >= b) {
                        skipped(file)
                    } else {
                        run_file(&exe, file, &options.signatures, options.timeout)
                    };
                    let n = done.fetch_add(1, Ordering::SeqCst) + 1;
                    if !options.quiet {
                        eprintln!("[{n}/{}] {:<7} {:>7.1}s  {}", files.len(), outcome.status, outcome.seconds, file.display());
                    }
                    outcomes.lock().unwrap_or_else(PoisonError::into_inner).push(outcome);
                }
            });
        }
    });
    let mut outcomes = outcomes.into_inner().unwrap_or_else(PoisonError::into_inner);
    outcomes.sort_by(|a, b| a.file.cmp(&b.file));
    let report = report(dir, options.timeout, started.elapsed(), &outcomes);
    if let Some(out) = &options.out {
        std::fs::write(out, serde_json::to_string_pretty(&report)?).with_context(|| format!("cannot write {}", out.display()))?;
    }
    if options.json {
        let mut stdout = std::io::stdout().lock();
        serde_json::to_writer_pretty(&mut stdout, &report)?;
        writeln!(stdout)?;
    } else if options.census {
        print!("{}", census(&report));
    } else {
        print!("{}", text(&report));
    }
    let failed = outcomes.iter().filter(|o| matches!(o.status, "panic" | "crash")).count();
    if failed > 0 {
        bail!("{failed} of {} files panicked or crashed", outcomes.len());
    }
    Ok(())
}

/// The images under `root` (or `root` itself when it is a file) whose extension is one of
/// `extensions`, sorted. A directory that cannot be read is passed over, and a link is not
/// followed, so a junction cannot loop the walk.
fn files(root: &Path, depth: Option<usize>, extensions: &[String]) -> Vec<PathBuf> {
    if root.is_file() {
        return vec![root.to_path_buf()];
    }
    let mut out = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, level)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let path = entry.path();
            if kind.is_dir() {
                if depth.is_none_or(|d| level < d) {
                    pending.push((path, level + 1));
                }
            } else if kind.is_file() && path.extension().is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x))) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

/// A file the run's budget left no time for.
fn skipped(file: &Path) -> Outcome {
    Outcome {
        file: file.to_path_buf(),
        status: "skipped",
        stage: "start".to_owned(),
        seconds: 0.0,
        result: Value::Null,
        exit_code: None,
        stderr: String::new(),
    }
}

/// One file in `ras smoke-file`, stopped at `timeout`.
fn run_file(exe: &Path, file: &Path, signatures: &[PathBuf], timeout: Duration) -> Outcome {
    let started = Instant::now();
    let mut command = Command::new(exe);
    for s in signatures {
        command.arg("--signatures").arg(s);
    }
    command.arg("smoke-file").arg(file).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut outcome = Outcome {
        file: file.to_path_buf(),
        status: "error",
        stage: "start".to_owned(),
        seconds: 0.0,
        result: Value::Null,
        exit_code: None,
        stderr: String::new(),
    };
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            outcome.result = json!({"message": format!("cannot start {}: {e}", exe.display())});
            return outcome;
        }
    };
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break Some(status);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    outcome.seconds = started.elapsed().as_secs_f64();
    let stdout = stdout.and_then(|h| h.join().ok()).unwrap_or_default();
    let stderr = stderr.and_then(|h| h.join().ok()).unwrap_or_default();
    for line in stdout.lines() {
        let Ok(value) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(stage) = value["stage"].as_str() {
            stage.clone_into(&mut outcome.stage);
        }
        if value.get("status").is_some() {
            outcome.result = value;
        }
    }
    match (status, outcome.result["status"].as_str()) {
        (_, Some("ok")) => outcome.status = "ok",
        (_, Some("panic")) => outcome.status = "panic",
        (_, Some(_)) => outcome.status = "error",
        (None, None) => outcome.status = "timeout",
        (Some(status), None) => {
            outcome.status = "crash";
            outcome.exit_code = Some(status.code().map_or_else(|| "none".to_owned(), |c| format!("{:#x}", c as u32)));
            let start = stderr.len().saturating_sub(STDERR_TAIL);
            let start = (start..stderr.len()).find(|&i| stderr.is_char_boundary(i)).unwrap_or(stderr.len());
            stderr[start..].clone_into(&mut outcome.stderr);
        }
    }
    outcome
}

/// Reads a pipe to its end on a thread of its own, so a child that writes much never blocks on
/// a full pipe while the time limit is watched.
fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// The stages of one file, in their order.
const STAGES: [&str; 6] = ["load", "analyze", "lift", "coverage", "raise", "emit"];

/// The stage the file's process is in, for its panic hook.
static STAGE: AtomicUsize = AtomicUsize::new(0);

/// Set by the first panic: the report takes that one, not the panics of the unwinding after it.
static PANICKED: AtomicBool = AtomicBool::new(false);

/// Writes one line of the protocol between `ras smoke-file` and `ras smoke`.
fn line(value: &Value) {
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
}

/// The time of each stage of one file.
struct Clock {
    started: Instant,
    times: serde_json::Map<String, Value>,
}

impl Clock {
    fn new() -> Self {
        line(&json!({"stage": STAGES[0]}));
        Clock { started: Instant::now(), times: serde_json::Map::new() }
    }

    /// Ends the current stage and starts `stage`; the line names it before it runs, so the stage
    /// of a process that dies in it is known.
    fn enter(&mut self, stage: usize) {
        self.finish();
        STAGE.store(stage, Ordering::SeqCst);
        line(&json!({"stage": STAGES[stage]}));
    }

    /// Ends the current stage; the times so far.
    fn finish(&mut self) -> Value {
        let current = STAGES[STAGE.load(Ordering::SeqCst)];
        self.times.insert(current.to_owned(), json!(round(self.started.elapsed().as_secs_f64())));
        self.started = Instant::now();
        Value::Object(self.times.clone())
    }
}

/// `ras smoke-file`: the analysis, the lift, the coverage, the raise and the C emit of one image,
/// a line on stdout as each stage starts and a result line at the end. A panic's result line is
/// written by the panic hook, with the backtrace.
pub(crate) fn file(pe: &Path, signatures: &[PathBuf]) {
    std::panic::set_hook(Box::new(|info| {
        if PANICKED.swap(true, Ordering::SeqCst) {
            return;
        }
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic without a message".to_owned());
        let location = info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let stage = STAGES[STAGE.load(Ordering::SeqCst)];
        line(&json!({"status": "panic", "stage": stage, "message": message, "location": location, "backtrace": backtrace}));
    }));
    let mut clock = Clock::new();
    let image = match crate::load(pe, signatures) {
        Ok(image) => image,
        Err(e) => {
            line(&json!({"status": "error", "stage": STAGES[0], "message": format!("{e:#}"), "times": clock.finish()}));
            return;
        }
    };
    clock.enter(1);
    let analysis = ra_asm_analysis::analyze(&image);
    clock.enter(2);
    let options = ra_asm_lift::LiftOptions { standalone: true, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, options);
    clock.enter(3);
    let coverage = ra_asm_lift::coverage(&analysis, &lifted);
    let boundary = boundary(&lifted, &coverage);
    clock.enter(4);
    let signatures = crate::lift::raise(&mut lifted, &analysis, ra_asm_lift::RaiseLevel::Abi);
    clock.enter(5);
    let annotations = BTreeMap::new();
    let options =
        crate::emit::Options { lang: "c", package: "smoke", trace: false, hand: &[], annotations: &annotations, checked: false, with: &[] };
    let translation = match crate::emit::translate(&image, &analysis, &mut lifted, &signatures, &options) {
        Ok(translation) => translation,
        Err(e) => {
            line(&json!({"status": "error", "stage": STAGES[5], "message": format!("{e:#}"), "times": clock.finish()}));
            return;
        }
    };
    let header = ra_asm_lift::image_header(&image, &analysis, &lifted, Some(&signatures));
    line(&json!({
        "status": "ok",
        "stage": STAGES[5],
        "times": clock.finish(),
        "functions": lifted.functions.len(),
        "bytes": translation.bytes() + header.len(),
        "coverage": crate::report::coverage_json(&coverage),
        "boundary": boundary,
    }));
}

fn round(seconds: f64) -> f64 {
    (seconds * 1000.0).round() / 1000.0
}

/// The call sites of an import, or of the imports of one structure or interface, in one image.
#[derive(Default)]
struct Sites {
    count: u64,
    /// The entries of the functions the sites lie in.
    functions: BTreeSet<u64>,
    /// The lowest address of a site.
    first: Option<u64>,
}

impl Sites {
    fn merge(&mut self, other: &Self) {
        self.count += other.count;
        self.functions.extend(&other.functions);
        self.first = match (self.first, other.first) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
}

/// The call sites of every import in the machine IR, by the import's symbol: each call of the
/// import's wrapper, counted before the raise, at the address of the instruction it was lifted from.
fn import_sites(lifted: &ra_asm_lift::Lifted) -> BTreeMap<String, Sites> {
    use ra_asm_ir::{Callee, Inst};
    let mut sites: BTreeMap<String, Sites> = BTreeMap::new();
    for f in &lifted.module.functions {
        let Some(entry) = f.address else { continue };
        for block in &f.blocks {
            for i in &block.instrs {
                let Inst::Call { callee: Callee::Direct(name), .. } = &i.inst else { continue };
                let Some(import) = ra_asm_lift::import_of_wrapper(name) else { continue };
                let s = sites.entry(import.to_owned()).or_default();
                s.count += 1;
                s.functions.insert(entry);
                let address = i.address.or(block.address).unwrap_or(entry);
                s.first = Some(s.first.map_or(address, |a| a.min(address)));
            }
        }
    }
    sites
}

/// One line of the boundary: `name`, the sites of the `imports` the image calls among those
/// given, and which they are.
fn boundary_entry(sites: &BTreeMap<String, Sites>, name: &str, imports: &[&str]) -> Value {
    let mut total = Sites::default();
    let mut through = Vec::new();
    for import in imports {
        if let Some(s) = sites.get(*import) {
            total.merge(s);
            through.push(*import);
        }
    }
    json!({
        "name": name,
        "sites": total.count,
        "functions": total.functions.len(),
        "through": through,
        "example": total.first.map(|a| format!("{a:#x}")),
    })
}

/// What the image asks at the boundary that the host cannot answer, each with its call sites: the
/// imports without a prototype (the coverage's, with the sites counted here; one only the data
/// names has none), and, for a 32-bit image, the structures handed to an import with no adapter
/// row and the COM interfaces created with no row.
pub(crate) fn boundary(lifted: &ra_asm_lift::Lifted, coverage: &ra_asm_lift::Coverage) -> Value {
    let sites = import_sites(lifted);
    let none = Sites::default();
    let imports: Vec<Value> = coverage
        .unknown_imports
        .iter()
        .map(|name| {
            let s = sites.get(name).unwrap_or(&none);
            json!({
                "name": name,
                "sites": s.count,
                "functions": s.functions.len(),
                "through": [],
                "example": s.first.map(|a| format!("{a:#x}")),
            })
        })
        .collect();
    let table = |rows: &[(&str, &[&str])], with_row: &[&str]| -> Vec<Value> {
        if lifted.bits != 32 {
            return Vec::new();
        }
        rows.iter()
            .filter(|(name, _)| !with_row.contains(name))
            .map(|(name, imports)| boundary_entry(&sites, name, imports))
            .filter(|e| e["sites"].as_u64().unwrap_or(0) > 0)
            .collect()
    };
    json!({"imports": imports, "structures": table(STRUCTURES, &[]), "interfaces": table(INTERFACES, COM_ROWS)})
}

/// One mnemonic over the corpus: its traps, the functions and the files it traps in, and the
/// first instance.
#[derive(Default)]
struct Mnemonic {
    count: u64,
    functions: u64,
    files: usize,
    example: Option<(String, String)>,
}

/// One name of the boundary over the corpus: its call sites, the functions and the files they lie
/// in, the imports they go through, and the first instance.
#[derive(Default)]
struct Boundary {
    sites: u64,
    functions: u64,
    files: usize,
    through: BTreeSet<String>,
    example: Option<(String, String)>,
}

/// The report of a run as JSON: the files by status, the coverage and the boundary summed over
/// the files that went through, the slowest files, and every panic, crash, timeout and refused
/// image.
fn report(dir: &Path, timeout: Duration, elapsed: Duration, outcomes: &[Outcome]) -> Value {
    let mut statuses: BTreeMap<&str, usize> = ["ok", "error", "panic", "crash", "timeout", "skipped"].into_iter().map(|s| (s, 0)).collect();
    let mut functions = 0;
    let mut traps = 0;
    let mut trapping = 0;
    let mut function_traps = 0;
    let mut unresolved = 0;
    let mut mnemonics: BTreeMap<String, Mnemonic> = BTreeMap::new();
    let mut imports: BTreeMap<String, usize> = BTreeMap::new();
    let mut boundary: [BTreeMap<String, Boundary>; 3] = Default::default();
    for o in outcomes {
        *statuses.entry(o.status).or_default() += 1;
        let file = o.file.display().to_string();
        functions += o.result["functions"].as_u64().unwrap_or(0);
        let coverage = &o.result["coverage"];
        traps += coverage["traps"].as_u64().unwrap_or(0);
        trapping += coverage["functions"].as_array().map_or(0, Vec::len);
        function_traps += coverage["functions"].as_array().into_iter().flatten().filter_map(|f| f["traps"].as_u64()).sum::<u64>();
        unresolved += coverage["unresolved_jumps"].as_array().map_or(0, Vec::len);
        for u in coverage["uncovered"].as_array().into_iter().flatten() {
            let Some(name) = u["mnemonic"].as_str() else { continue };
            let m = mnemonics.entry(name.to_owned()).or_default();
            m.count += u["count"].as_u64().unwrap_or(0);
            m.functions += u["functions"].as_u64().unwrap_or(0);
            m.files += 1;
            if m.example.is_none() {
                m.example = Some((file.clone(), u["example"].as_str().unwrap_or_default().to_owned()));
            }
        }
        let names: BTreeSet<&str> = coverage["unknown_imports"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        for name in names {
            *imports.entry(name.to_owned()).or_default() += 1;
        }
        for ((key, ..), names) in BOUNDARY.iter().zip(&mut boundary) {
            for e in o.result["boundary"][key].as_array().into_iter().flatten() {
                let Some(name) = e["name"].as_str() else { continue };
                let b = names.entry(name.to_owned()).or_default();
                b.sites += e["sites"].as_u64().unwrap_or(0);
                b.functions += e["functions"].as_u64().unwrap_or(0);
                b.files += 1;
                b.through.extend(e["through"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                if b.example.is_none()
                    && let Some(addr) = e["example"].as_str()
                {
                    b.example = Some((file.clone(), addr.to_owned()));
                }
            }
        }
    }
    let mut uncovered: Vec<_> = mnemonics.into_iter().collect();
    uncovered.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));
    let mut imports: Vec<_> = imports.into_iter().collect();
    imports.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    // The most call sites first: the order of the remaining boundary work.
    let boundary: serde_json::Map<String, Value> = BOUNDARY
        .iter()
        .zip(&boundary)
        .map(|((key, ..), names)| {
            let mut rows: Vec<_> = names.iter().collect();
            rows.sort_by(|a, b| b.1.sites.cmp(&a.1.sites).then_with(|| b.1.functions.cmp(&a.1.functions)).then_with(|| a.0.cmp(b.0)));
            let rows = rows.into_iter().map(|(name, b)| {
                json!({
                    "name": name,
                    "sites": b.sites,
                    "functions": b.functions,
                    "files": b.files,
                    "through": b.through,
                    "example": b.example.as_ref().map(|(file, addr)| json!({"file": file, "addr": addr})),
                })
            });
            ((*key).to_owned(), Value::Array(rows.collect()))
        })
        .collect();
    let mut slowest: Vec<&Outcome> = outcomes.iter().collect();
    slowest.sort_by(|a, b| b.seconds.total_cmp(&a.seconds));
    slowest.truncate(SLOWEST);
    let with = |status: &'static str| outcomes.iter().filter(move |o| o.status == status);
    json!({
        "directory": dir.display().to_string(),
        "timeout": timeout.as_secs(),
        "seconds": round(elapsed.as_secs_f64()),
        "files": outcomes.len(),
        "status": statuses,
        "coverage": {
            "functions": functions,
            "traps": traps,
            "trapping_functions": trapping,
            "function_traps": function_traps,
            "unresolved_jumps": unresolved,
            "uncovered": uncovered.iter().map(|(name, m)| json!({
                "mnemonic": name,
                "count": m.count,
                "functions": m.functions,
                "files": m.files,
                "example": m.example.as_ref().map(|(file, addr)| json!({"file": file, "addr": addr})),
            })).collect::<Vec<_>>(),
            "unknown_imports": imports.iter().map(|(name, files)| json!({"name": name, "files": files})).collect::<Vec<_>>(),
        },
        "boundary": boundary,
        "slowest": slowest.iter().map(|o| json!({
            "file": o.file.display().to_string(),
            "seconds": round(o.seconds),
            "status": o.status,
            "stage": o.stage,
            "times": o.result["times"],
        })).collect::<Vec<_>>(),
        "panics": with("panic").map(|o| json!({
            "file": o.file.display().to_string(),
            "stage": o.stage,
            "message": o.result["message"],
            "location": o.result["location"],
            "backtrace": o.result["backtrace"],
        })).collect::<Vec<_>>(),
        "crashes": with("crash").map(|o| json!({
            "file": o.file.display().to_string(),
            "stage": o.stage,
            "exit_code": o.exit_code,
            "stderr": o.stderr,
        })).collect::<Vec<_>>(),
        "timeouts": with("timeout").map(|o| json!({"file": o.file.display().to_string(), "stage": o.stage})).collect::<Vec<_>>(),
        "errors": with("error").map(|o| json!({
            "file": o.file.display().to_string(),
            "stage": o.stage,
            "message": o.result["message"],
        })).collect::<Vec<_>>(),
    })
}

/// The report as tables for a person, each headed `<name> (<count>)`; an empty one says `none`.
fn text(report: &Value) -> String {
    let mut out = String::new();
    let rows = |key: &str| report[key].as_array().cloned().unwrap_or_default();
    let _ = writeln!(
        out,
        "{} files under {} in {}s, {}s each at most",
        report["files"],
        s(&report["directory"]),
        report["seconds"],
        report["timeout"]
    );
    let statuses: Vec<String> = report["status"].as_object().into_iter().flatten().map(|(status, n)| format!("{status} {n}")).collect();
    let _ = writeln!(out, "  {}", statuses.join(", "));
    let c = &report["coverage"];
    let _ = writeln!(
        out,
        "coverage: {} functions, {} traps in {} functions, {} unresolved indirect jumps",
        c["functions"], c["traps"], c["trapping_functions"], c["unresolved_jumps"]
    );
    let uncovered = c["uncovered"].as_array().cloned().unwrap_or_default();
    table(&mut out, "traps by mnemonic", &uncovered, |out, u| {
        let (mnemonic, example) = (s(&u["mnemonic"]), &u["example"]);
        let (addr, file) = (s(&example["addr"]), s(&example["file"]));
        let _ = writeln!(out, "  {mnemonic:<12} {:>8} in {:>5} files  {addr} in {file}", u["count"], u["files"]);
    });
    for (key, _, heading) in BOUNDARY {
        let rows = report["boundary"][key].as_array().cloned().unwrap_or_default();
        table(&mut out, heading, &rows, |out, b| {
            let _ = write!(
                out,
                "  {:<28} {:>7} call sites in {:>6} functions, {:>5} files",
                s(&b["name"]),
                b["sites"],
                b["functions"],
                b["files"]
            );
            let through: Vec<String> = b["through"].as_array().into_iter().flatten().map(s).collect();
            if !through.is_empty() {
                let _ = write!(out, "  through {}", through.join(", "));
            }
            let _ = writeln!(out);
        });
    }
    table(&mut out, "slowest files", &rows("slowest"), |out, o| {
        let seconds = o["seconds"].as_f64().unwrap_or(0.0);
        let _ = writeln!(out, "  {seconds:>8.1}s  {:<7}  {}  ({})", s(&o["status"]), s(&o["file"]), s(&o["stage"]));
    });
    table(&mut out, "panics", &rows("panics"), |out, p| {
        let _ = writeln!(out, "  {} in {}: {} at {}", s(&p["file"]), s(&p["stage"]), s(&p["message"]), s(&p["location"]));
        for frame in s(&p["backtrace"]).lines() {
            let _ = writeln!(out, "      {frame}");
        }
    });
    table(&mut out, "crashes", &rows("crashes"), |out, p| {
        let _ = writeln!(out, "  {} in {}: exit {}", s(&p["file"]), s(&p["stage"]), s(&p["exit_code"]));
        for line in s(&p["stderr"]).lines() {
            let _ = writeln!(out, "      {line}");
        }
    });
    table(&mut out, "timeouts", &rows("timeouts"), |out, t| {
        let _ = writeln!(out, "  {}  ({})", s(&t["file"]), s(&t["stage"]));
    });
    table(&mut out, "refused", &rows("errors"), |out, e| {
        let _ = writeln!(out, "  {} in {}: {}", s(&e["file"]), s(&e["stage"]), s(&e["message"]));
    });
    out
}

/// The census of a run: a line per mnemonic the lift traps on, the one that affects the most
/// functions first, so the lift's remaining work is ordered by what it frees; then the boundary's
/// three lists ([`BOUNDARY`]), each a line per import, structure or interface the host cannot
/// answer, the most call sites first, so the remaining Win32 work is ordered by what a program
/// calls. The shape is a pending list's: `#` lines of comment, then an entry a line whose first
/// word is its name; each list opens with a `# The ...` line.
fn census(report: &Value) -> String {
    let c = &report["coverage"];
    let n = |value: &Value| value.as_u64().unwrap_or(0);
    let mut rows = c["uncovered"].as_array().cloned().unwrap_or_default();
    rows.sort_by(|a, b| {
        let by_functions = n(&b["functions"]).cmp(&n(&a["functions"]));
        by_functions.then_with(|| n(&b["count"]).cmp(&n(&a["count"]))).then_with(|| s(&a["mnemonic"]).cmp(&s(&b["mnemonic"])))
    });
    let mut out = String::new();
    let _ = writeln!(out, "# The mnemonics the lift traps on under {}, the most functions affected first.", s(&report["directory"]));
    let _ = writeln!(
        out,
        "# {} in {} of {}, {} lifted.",
        counted(n(&c["traps"]), "trap"),
        counted(n(&c["trapping_functions"]), "function"),
        counted(n(&report["status"]["ok"]), "file"),
        counted(n(&c["functions"]), "function")
    );
    for u in &rows {
        let (functions, traps, files) =
            (counted(n(&u["functions"]), "function"), counted(n(&u["count"]), "trap"), counted(n(&u["files"]), "file"));
        let (addr, file) = (s(&u["example"]["addr"]), s(&u["example"]["file"]));
        let _ = writeln!(out, "{}: {functions}, {traps}, {files}, first {addr} in {file}", s(&u["mnemonic"]));
    }
    for (key, what, _) in BOUNDARY {
        let _ = writeln!(out, "# {what} under {}, the most call sites first.", s(&report["directory"]));
        for b in report["boundary"][key].as_array().into_iter().flatten() {
            let (sites, functions, files) =
                (counted(n(&b["sites"]), "call site"), counted(n(&b["functions"]), "function"), counted(n(&b["files"]), "file"));
            let through: Vec<String> = b["through"].as_array().into_iter().flatten().map(s).collect();
            let through = if through.is_empty() { String::new() } else { format!(", through {}", through.join(" ")) };
            // An import no code calls is named by the data alone: its address is taken.
            let example = &b["example"];
            let instance = if example.is_null() {
                "no call site, its address taken".to_owned()
            } else {
                format!("first {} in {}", s(&example["addr"]), s(&example["file"]))
            };
            let _ = writeln!(out, "{}: {sites}, {functions}, {files}{through}, {instance}", s(&b["name"]));
        }
    }
    out
}

/// A count with its noun, in the plural unless it is one.
fn counted(count: u64, noun: &str) -> String {
    if count == 1 { format!("1 {noun}") } else { format!("{count} {noun}s") }
}

/// One table of the text report: its heading with the row count, `none` or a line per row.
fn table(out: &mut String, name: &str, rows: &[Value], row: impl Fn(&mut String, &Value)) {
    let _ = writeln!(out, "{name} ({})", rows.len());
    if rows.is_empty() {
        let _ = writeln!(out, "  none");
    }
    for r in rows {
        row(out, r);
    }
}

/// A string of the report as itself, anything else as its JSON.
fn s(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::Part;

    #[test]
    fn the_shares_together_are_every_file_once() {
        let mut all = Vec::new();
        for n in 1..=7 {
            let share = format!("{n}/7").parse::<Part>().unwrap().of((0..30).collect());
            assert!((4..=5).contains(&share.len()), "{share:?}");
            all.extend(share);
        }
        all.sort_unstable();
        assert_eq!(all, (0..30).collect::<Vec<_>>());
        for wrong in ["0/7", "8/7", "0/0", "3", "a/7", "1/"] {
            assert!(wrong.parse::<Part>().is_err(), "{wrong}");
        }
    }
}
