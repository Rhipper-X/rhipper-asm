//! `ras refine`: makes the C of a program's functions into what somebody would write.
//!
//! The emitter's C says what each instruction did. Here the values used once go where they are
//! used, addresses become fields of the structures somebody named (`known.rs`), and each function
//! goes to the source it belongs to. Nothing of it may change what a function does: the compiler
//! has to make the same instructions of both, and one of which it does not is given again with
//! less done to it (`Level`).

mod known;
mod passes;
mod syntax;
mod typed;

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Context as _, Result};
use known::Known;
use syntax::{Function, Parser};

pub(crate) struct Options {
    /// The directory of the emitter's sources, with `bios.h` and `functions.txt`.
    pub from: PathBuf,
    pub out: PathBuf,
    /// What is known, as text.
    pub known: Option<String>,
    /// `<function> <level>` a line, for those that are not to have everything.
    pub levels: Option<PathBuf>,
    /// The program's image, for the texts its functions name.
    pub image: Option<PathBuf>,
}

/// How much is done to a function, each with all before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    /// The emitter's own text.
    Plain,
    /// Only the way it is written: numbers, conditions, signs.
    Clean,
    /// The structures and the variables have their names.
    Typed,
    /// Each variable is declared where it begins.
    Placed,
    /// A value used once is where it is used.
    Whole,
}

impl Level {
    const ALL: [Self; 5] = [Self::Plain, Self::Clean, Self::Typed, Self::Placed, Self::Whole];
}

/// The machine's division: it has a result for a divisor of zero, and for the one quotient that
/// does not fit.
const DIVISIONS: &str = "\
#define RA_FITS(a, b) ((b) == 0 || ((a) == 0x80000000u && (b) == -1u) ? 1u : (b))
#define DIVU(a, b) ((b) == 0 ? -1u : (a) / ((b) == 0 ? 1u : (b)))
#define MODU(a, b) ((b) == 0 ? (a) : (a) % ((b) == 0 ? 1u : (b)))
#define DIV(a, b) ((b) == 0 ? ((s32)(a) < 0 ? 1u : -1u) : (u32)((s32)(a) / (s32)RA_FITS(a, b)))
#define MOD(a, b) ((b) == 0 ? (a) : (u32)((s32)(a) % (s32)RA_FITS(a, b)))
";

/// The functions of a source with their text: each begins after the remark with its address.
fn split(text: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    for line in text.lines() {
        if let Some(at) = line.strip_prefix("// 0x").and_then(|at| u32::from_str_radix(at.trim(), 16).ok()) {
            out.push((at, String::new()));
        } else if !line.starts_with("/* 0x")
            && let Some((_, body)) = out.last_mut()
        {
            let _ = writeln!(body, "{line}");
        }
    }
    out
}

/// The text with the functions' own names.
fn renamed(text: &str, known: &Known) -> String {
    let mut out = String::with_capacity(text.len());
    for part in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
        let word = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        out.push_str(known.renamed.get(word).map_or(word, String::as_str));
        out.push_str(&part[word.len()..]);
    }
    out
}

/// Whether what is `known` is of the program whose `functions.txt` this is: it has a function
/// wherever one is given another name.
pub(crate) fn known(known: &str, functions: &str) -> Result<bool> {
    let known = Known::read(known)?;
    let names: std::collections::HashSet<&str> = functions.lines().filter_map(|line| line.split(' ').nth(2)).collect();
    Ok(!known.renamed.is_empty() && known.renamed.keys().all(|name| names.contains(name.as_str())))
}

pub(crate) fn refine(options: &Options) -> Result<()> {
    let read = |path: &PathBuf| std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()));
    let known = match &options.known {
        Some(text) => Known::read(text)?,
        None => Known::default(),
    };
    let levels: HashMap<String, Level> = match &options.levels {
        Some(path) => read(path)?
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(name, level)| Some((name.to_owned(), *Level::ALL.get(level.trim().parse::<usize>().ok()?)?)))
            .collect(),
        None => HashMap::new(),
    };
    let levels: HashMap<String, Level> =
        levels.into_iter().map(|(name, level)| (known.renamed.get(&name).cloned().unwrap_or(name), level)).collect();
    let image = options.image.as_ref().map(std::fs::read).transpose()?;
    let types: Vec<String> = known.structures.iter().map(|s| s.name.clone()).collect();
    std::fs::create_dir_all(&options.out)?;

    let mut functions: BTreeMap<u32, (String, String, Function)> = BTreeMap::new();
    let mut paths: Vec<_> = std::fs::read_dir(&options.from)?.flatten().map(|e| e.path()).collect();
    paths.retain(|p| p.extension().is_some_and(|e| e == "c"));
    paths.sort();
    for path in paths {
        let source = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for (at, text) in split(&renamed(&read(&path)?, &known)) {
            let parsed = Parser::new(&text, types.clone()).and_then(|mut p| p.function());
            let function = parsed.with_context(|| format!("{source}, {at:#x}"))?.with_context(|| format!("nothing at {at:#x}"))?;
            functions.insert(at, (source.clone(), text, function));
        }
    }
    let program = typed::Program::new(&known, functions.iter().map(|(at, (_, _, f))| (*at, f)), image.as_deref());

    let mut sources: BTreeMap<String, String> = BTreeMap::new();
    let mut declared = String::new();
    let mut done = [0; Level::ALL.len()];
    for (at, (source, text, mut function)) in functions {
        let level = levels.get(&function.name).copied().unwrap_or(Level::Whole);
        done[level as usize] += 1;
        let own = known
            .sources
            .iter()
            .find(|s| [at, at | 0x8000_0000].iter().any(|at| (s.first..=s.last).contains(at)))
            .map_or(source, |s| s.name.clone());
        let out = sources.entry(own).or_insert_with(|| "#include \"bios.h\"\n".to_owned());
        let _ = write!(out, "\n/* {at:#010x} */\n");
        if level == Level::Plain {
            out.push_str(text.trim_end());
            out.push('\n');
            let _ = writeln!(declared, "{};", syntax::head(&function));
            continue;
        }
        passes::clean(&mut function);
        if level >= Level::Typed {
            program.apply(&mut function);
        }
        if level >= Level::Placed {
            passes::place(&mut function);
        }
        if level >= Level::Whole {
            passes::inline(&mut function);
            passes::quotients(&mut function);
            passes::shape(&mut function);
        }
        passes::numbers(&mut function, &program);
        if level >= Level::Typed {
            program.constants(&mut function);
            program.name(&mut function);
        }
        passes::tidy(&mut function);
        let _ = writeln!(declared, "{};", syntax::head(&function));
        out.push_str(&syntax::print_function(&function));
    }
    for (name, text) in &sources {
        std::fs::write(options.out.join(name), text)?;
    }
    // The words of the C stay; what follows them is declared anew.
    let header = renamed(&read(&options.from.join("bios.h"))?, &known);
    let words = header.find("\nu32 ").or_else(|| header.find("\nvoid ")).map_or(header.as_str(), |n| &header[..n]);
    let theirs: String = header[words.len()..]
        .lines()
        .filter(|line| {
            let name = line.split('(').next().and_then(|l| l.split_whitespace().last()).unwrap_or("");
            !name.is_empty() && !program.has(name.trim_start_matches('*'))
        })
        .fold(String::new(), |out, line| out + line + "\n");
    std::fs::write(options.out.join("bios.h"), format!("{words}\n{DIVISIONS}\n{}\n{theirs}{declared}", known.header()))?;
    // What builds the C reads the list, by the names the C has now.
    let list = options.from.join("functions.txt");
    if list.is_file() {
        std::fs::write(options.out.join("functions.txt"), renamed(&read(&list)?, &known))?;
    }
    for (level, count) in Level::ALL.iter().zip(done) {
        eprintln!("{count:5} {level:?}");
    }
    Ok(())
}
