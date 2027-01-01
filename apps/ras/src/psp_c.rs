//! The modules of a `PlayStation Portable` (PRX), to C and back: `ras decompile` of one or of a
//! folder of them, a firmware's, and `ras rebuild`.
//!
//! A module runs wherever it is loaded, so its C is made twice, of the module at two addresses:
//! where the two texts differ is an address in the module, which the C gives as `AT(offset)`. The
//! console's own compiler makes the functions again, each goes where the original's was if it fits
//! and in front of the module otherwise, and the module's relocations are written anew.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_format::elf::{LowHalf, PspVariable, Segment, psp, reloc};
use ra_asm_pe::Image;

/// Where a module is loaded for its C, and how far apart the two times are: once as a program's and
/// once as the kernel's, or an address with its segment cleared would look like the address.
const BASE: u64 = 0x0881_0000;
const APART: u64 = 0x8010_0000;

/// Where the variables a module has of others are for its C, one every [`VARIABLE_STEP`], and how far
/// apart the two times: by another number than the module, so one is not taken for the other.
const VARIABLES: u32 = 0x4000_0000;
const VARIABLE_STEP: u32 = 0x0040_0000;
const VARIABLES_APART: u32 = 0x0230_0000;

/// The most variables of others a module's C names.
const MOST_VARIABLES: u32 = 128;

/// The type of a section that has no bytes in the file, and of one that has.
const SHT_NOBITS: u32 = 8;
const SHT_PROGBITS: u32 = 1;

/// The flag of a section that is in memory when the program runs.
const SHF_ALLOC: u32 = 2;

/// The most upper halves of a variable's address that a list has before the lower one that completes
/// them: as many as the longest run in a firmware's own lists.
const MOST_UPPER: usize = 7;

/// As far as a module is aligned where it is loaded, and so the most anything in it can be.
const MOST_ALIGNED: u32 = 256;

/// The most stack a thread is started with that may be too little for its C.
const SMALL_STACK: u64 = 0x800;

/// The bits of an address below those that say through which segment it is.
const SEGMENT: u32 = 0x1fff_ffff;

/// The list of the modules in a folder of their C: the path of each from where they were taken.
const LIST: &str = "modules.txt";

/// The functions of a module whose machine code stays though there is C of them, in its folder:
/// how one that goes wrong is found, half of them at a time.
const KEEP: &str = "keep.txt";

const FLAGS: &str = "-std=gnu17 -G0 -Os -ffreestanding -fno-builtin -ffunction-sections -fno-jump-tables \
    -mno-check-zero-division -fno-toplevel-reorder -fno-inline -fno-delete-null-pointer-checks -fno-ipa-cp -fno-ipa-sra \
    -fno-ipa-ra -fno-ipa-pure-const -fno-ipa-icf -fno-ipa-modref -fno-reorder-functions -fno-merge-constants \
    -fno-tree-switch-conversion -fno-tree-loop-distribute-patterns -fno-strict-aliasing \
    -fno-optimize-sibling-calls -w";

/// What the sources of a module name its addresses with.
const ADDRESSES: &str = "
/* What is at an address of the module, wherever it is loaded. */
extern u8 ra_module[] __attribute__((aligned(16)));
#define AT(offset) ((u32)&ra_module[offset])
/* What is at a variable of another module, or that far from it. */
#define OF(variable, offset) ((u32)&variable[offset])
";

/// The name the C has for a variable of another module's.
fn variable_name(v: &PspVariable) -> String {
    let library: String = v.library.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    format!("V_{library}_{:08X}", v.nid)
}

/// What stands for the `n`th variable of another module's in the C of one at `base`.
fn variable_at(base: u64, n: u32) -> u32 {
    let apart = if base == BASE { 0 } else { VARIABLES_APART };
    VARIABLES + VARIABLE_STEP * n + apart
}

/// Whether `ras decompile` has a module of this console at `path`, or a folder of them.
pub(crate) fn is(path: &Path) -> bool {
    if path.is_dir() {
        return modules(path).is_ok_and(|found| !found.is_empty());
    }
    std::fs::read(path).is_ok_and(|bytes| is_module(&bytes))
}

/// Whether `ras decompile` wrote the C in `folder` of such modules.
pub(crate) fn is_c(folder: &Path) -> bool {
    folder.join(LIST).is_file()
}

fn is_module(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x7fELF")
        && bytes.get(16..18) == Some(&[0xa0, 0xff])
        && Image::psp_module(bytes.to_vec(), 0).is_ok_and(|image| image.elf.is_some_and(|elf| elf.prx.is_some()))
}

/// The modules in a folder and in those in it, by their paths from it.
fn modules(folder: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(&next).with_context(|| format!("cannot read {}", next.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("prx")) && is_module(&std::fs::read(&path)?) {
                let name = path.strip_prefix(folder).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                out.push(name);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Runs `work` on each of `items`, a few at a time.
fn each<T: Sync>(items: &[T], work: impl Fn(&T) -> Result<()> + Sync) -> Result<()> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(2, usize::from).div_ceil(2).min(6);
    std::thread::scope(|scope| {
        let run = || -> Result<()> {
            while let Some(item) = items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                work(item)?;
            }
            Ok(())
        };
        // A function's blocks may go deep.
        let start = || std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, run);
        let all = (0..workers).map(|_| start()).collect::<std::io::Result<Vec<_>>>()?;
        all.into_iter().try_for_each(|one| one.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// The folder a module's C is in.
fn folder_of(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(stem, _)| stem)
}

/// Writes the C of the module at `path`, or of those in the folder it is, into `out`.
pub(crate) fn decompile(path: &Path, out: &Path) -> Result<()> {
    let (root, names) = if path.is_dir() {
        (path.to_path_buf(), modules(path)?)
    } else {
        let name = path.file_name().context("it has no name")?.to_string_lossy().into_owned();
        (path.parent().map(Path::to_path_buf).unwrap_or_default(), vec![name])
    };
    let read = |name: &String| std::fs::read(root.join(name)).with_context(|| format!("cannot read {name}"));
    // The largest first: one of those begun last would be waited for alone.
    let mut by_size = names.clone();
    by_size.sort_by_key(|name| std::cmp::Reverse(std::fs::metadata(root.join(name)).map_or(0, |m| m.len())));
    let takes = arguments(&by_size, read)?;
    each(&by_size, |name| {
        let bytes = read(name)?;
        let folder = out.join(folder_of(name));
        std::fs::create_dir_all(&folder).with_context(|| format!("cannot create {}", folder.display()))?;
        for (file, text) in sources(&bytes, &takes).with_context(|| format!("the C of {name}"))? {
            std::fs::write(folder.join(file), text)?;
        }
        std::fs::write(folder.join("module.prx"), &bytes)?;
        Ok(())
    })?;
    std::fs::write(out.join(LIST), names.iter().map(|name| format!("{name}\n")).collect::<String>())?;
    Ok(())
}

/// The module `file` loaded at `base` for its C.
fn loaded(file: &[u8], base: u64) -> Result<Image> {
    let mut image = Image::psp_module(file.to_vec(), base)?;
    image.own_words = true;
    // The variables of other modules are somewhere, or the code would name nothing but how far from
    // them. One that cannot be put there is not named, and what names it stays as it is.
    let uses: Vec<Vec<(u32, u64)>> = image
        .elf
        .as_ref()
        .and_then(|elf| elf.prx.as_ref())
        .map(|prx| prx.variables.iter().map(|v| v.uses.clone()).collect())
        .unwrap_or_default();
    for (n, uses) in uses.iter().enumerate().take(MOST_VARIABLES as usize) {
        let _ = ra_asm_pe::psp_firmware::bind_variable(&mut image, uses, variable_at(base, n as u32));
    }
    Ok(image)
}

/// How many arguments, words and singles, each function takes, by its name.
type Takes = HashMap<String, (usize, usize)>;

/// How many arguments the functions the modules have for each other take, by name. A function
/// that hands on what it was given takes as many as the other does, so all are asked until none
/// takes more; one that is not C, or takes any number, is not in the list.
fn arguments(names: &[String], read: impl Fn(&String) -> Result<Vec<u8>> + Sync) -> Result<Takes> {
    if names.len() < 2 {
        return Ok(HashMap::new());
    }
    // What each module has for others and wants of them.
    let sides = std::sync::Mutex::new(BTreeMap::new());
    each(names, |name| {
        let image = loaded(&read(name)?, BASE)?;
        let wants: HashSet<String> = image.imports.iter().filter_map(|import| import.name.clone()).collect();
        // One function may have more names than one, and two functions the same name: the numbers
        // later firmware has for its functions are new ones, some of them an old one's.
        let has: Vec<(String, u64)> = image
            .exports
            .iter()
            .flat_map(|exports| &exports.exports)
            .filter_map(|export| export.name.clone().zip(export.va))
            .filter(|(name, _)| !name.starts_with("module_"))
            .collect();
        sides.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.clone(), (wants, has));
        Ok(())
    })?;
    let sides = sides.into_inner().unwrap_or_default();
    let mut takes: Takes = sides.values().flat_map(|(_, has)| has).map(|(name, _)| (name.clone(), (0, 0))).collect();
    let mut asked: Vec<&String> = names.iter().collect();
    let mut unknown: HashSet<String> = HashSet::new();
    while !asked.is_empty() {
        let found = std::sync::Mutex::new(Vec::new());
        each(&asked, |name| {
            let taken = crate::real_c::module_arguments(&loaded(&read(name)?, BASE)?, &takes)?;
            let says = sides[*name].1.iter().map(|(name, at)| (name.clone(), taken.get(at).copied().flatten()));
            found.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(says);
            Ok(())
        })?;
        let mut moved: HashSet<String> = HashSet::new();
        for (name, count) in found.into_inner().unwrap_or_default() {
            match count {
                Some(count) => {
                    if let Some(had) = takes.get_mut(&name)
                        && (had.0 < count.0 || had.1 < count.1)
                    {
                        *had = (had.0.max(count.0), had.1.max(count.1));
                        moved.insert(name);
                    }
                }
                None => {
                    if unknown.insert(name.clone()) {
                        takes.remove(&name);
                        moved.insert(name);
                    }
                }
            }
        }
        asked = names.iter().filter(|name| sides[*name].0.iter().any(|wanted| moved.contains(wanted))).collect();
    }
    Ok(takes)
}

/// The C of the module `file`: its header, its source and the list of its functions.
fn sources(file: &[u8], takes: &Takes) -> Result<Vec<(&'static str, String)>> {
    let taken = |base: u64| -> Result<(HashMap<String, String>, u64)> {
        let image = loaded(file, base)?;
        let size = u64::from(image.size_of_image());
        let texts = crate::real_c::module_sources(&image, takes)?;
        Ok((texts.into_iter().map(|(name, text)| (name, by_offset(&text, base, size))).collect(), size))
    };
    let ((a, size), (b, _)) = std::thread::scope(|scope| -> Result<_> {
        // A function's blocks may go deep.
        let other = std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, || taken(BASE + APART))?;
        let first = taken(BASE);
        Ok((first?, other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))?))
    })?;
    let of = |texts: &HashMap<String, String>, name: &str| texts.get(name).cloned().unwrap_or_default();
    let (first, second) = (functions(&of(&a, "program.c"), BASE), functions(&of(&b, "program.c"), BASE + APART));
    let mut c = "#include \"module.h\"\n".to_owned();
    let mut unlike = HashSet::new();
    let module = Image::psp_module(file.to_vec(), 0)?;
    let variables: Vec<String> = module
        .elf
        .as_ref()
        .and_then(|elf| elf.prx.as_ref())
        .map(|prx| prx.variables.iter().map(variable_name).collect())
        .unwrap_or_default();
    let decrypts = ra_asm_platform::psp::plain::decrypting_routine(file).map(u64::from);
    for (at, text) in &first {
        if decrypts == Some(*at) {
            continue;
        }
        match second.get(at).and_then(|other| symbolic(text, other, size)).and_then(|text| named(&text, &variables)) {
            Some(text) => write!(c, "\n/* {at:#010x} */\n{}\n", roomier(text.trim()))?,
            None => {
                unlike.insert(*at);
            }
        }
    }
    let mut list = String::new();
    for line in of(&a, "functions.txt").lines() {
        let (at, rest) = line.split_once(' ').context("a function has no size")?;
        let at = number(at).context("a function has no address")? - BASE;
        let why = if unlike.contains(&at) {
            " its C is another at another address"
        } else if decrypts == Some(at) {
            " ras run knows it by its instructions, to have it take a plain file"
        } else {
            ""
        };
        writeln!(list, "{at:#010x} {rest}{why}")?;
    }
    let mut header = of(&a, "program.h");
    let place = header.rfind("/* What is at an address").unwrap_or(header.len());
    let end = header[place..].find("#define RA_UNUSED").map_or(header.len(), |n| place + n);
    let mut addresses = ADDRESSES.trim_start().to_owned();
    let mut declared = HashSet::new();
    for name in variables.iter().filter(|name| declared.insert(name.as_str())) {
        writeln!(addresses, "extern u8 {name}[];")?;
    }
    header.insert_str(end, &format!("{addresses}\n"));
    Ok(vec![("module.h", header), ("module.c", c), ("functions.txt", list)])
}

/// A function's C with the variables of other modules by their names, not their numbers, or nothing
/// where it has a number of none.
fn named(text: &str, variables: &[String]) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    for token in tokens(text) {
        match token.strip_prefix("ra_variable_") {
            Some(n) => out.push_str(variables.get(n.parse::<usize>().ok()?)?),
            None => out.push_str(token),
        }
    }
    Some(out)
}

/// The number a word of C is.
fn number(word: &str) -> Option<u64> {
    let digits = word.trim_end_matches(['u', 'U', 'l', 'L']);
    match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => digits.parse().ok(),
    }
}

/// The words, marks and blanks of a text of C; a comment is one.
fn tokens(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        let len = if rest.starts_with(b"/*") {
            text[at..].find("*/").map_or(rest.len(), |n| n + 2)
        } else if rest.starts_with(b"//") {
            rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len())
        } else if word(rest[0]) {
            rest.iter().position(|&b| !word(b)).unwrap_or(rest.len())
        } else if rest[0].is_ascii_whitespace() {
            rest.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(rest.len())
        } else {
            text[at..].chars().next().map_or(1, char::len_utf8)
        };
        out.push(&text[at..at + len]);
        at += len;
    }
    out
}

/// The text with the addresses in its names counted from the module's start.
fn by_offset(text: &str, base: u64, size: u64) -> String {
    let mut out = String::with_capacity(text.len());
    for token in tokens(text) {
        // Ours are a letter and a line: the number at the end of another module's function is no address.
        let named = token.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && token.as_bytes().get(1) == Some(&b'_');
        let place = named.then(|| {
            let mut at = 0;
            token.split('_').find_map(|part| {
                let start = at;
                at += part.len() + 1;
                // The number of a function without a name is in capitals, and so are the names of
                // the cases of one whose name is its address.
                let place = part.len() >= 7 && (token.starts_with("F_") && start == 2 || !part.contains(|c: char| c.is_ascii_uppercase()));
                let value = u64::from_str_radix(part, 16).ok().filter(|_| place)?;
                (base..base + size).contains(&value).then_some((start, start + part.len(), value - base))
            })
        });
        match place.flatten() {
            Some((start, end, offset)) => {
                let _ = write!(out, "{}{offset:08x}{}", &token[..start], &token[end..]);
            }
            None => out.push_str(token),
        }
    }
    out
}

/// The C of each function by its place in the module loaded at `base`.
fn functions(text: &str, base: u64) -> BTreeMap<u64, String> {
    let mut out: BTreeMap<u64, String> = BTreeMap::new();
    let mut last = None;
    for line in text.lines() {
        let mark = line.strip_prefix("/* ").and_then(|l| l.strip_suffix(" */")).filter(|at| at.starts_with("0x")).and_then(number);
        if let Some(at) = mark {
            last = at.checked_sub(base);
        } else if let Some(at) = last.filter(|_| !line.starts_with("// 0x")) {
            let of = out.entry(at).or_default();
            of.push_str(line);
            of.push('\n');
        }
    }
    out
}

/// A function's C with its addresses told from its numbers, or nothing where the two of it say
/// different things.
fn symbolic(a: &str, b: &str, size: u64) -> Option<String> {
    let says = |t: &&str| !t.trim().is_empty() && !t.starts_with("/*") && !t.starts_with("//");
    let sign = |t: &str| t == "+" || t == "-";
    let (a, b) = (tokens(a), tokens(b));
    let mut other = b.into_iter().filter(says);
    let mut out: Vec<String> = Vec::with_capacity(a.len());
    // Where the last mark is, and what the other text has there.
    let (mut mark, mut there) = (0, "");
    for x in a {
        if !says(&x) {
            out.push(x.to_owned());
            continue;
        }
        let y = other.next()?;
        let signs = out.get(mark).map_or("", String::as_str).to_owned();
        let turned = signs != there && (sign(&signs) || sign(there));
        if x == y || sign(x) && sign(y) {
            // A sum with an address in the upper half of memory is written as a difference.
            if x == y && turned {
                return None;
            }
            out.push(x.to_owned());
        } else {
            let (x, y) = (number(x)?, number(y)?);
            let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
            let signed = |sign: &str, n: u32| if sign == "-" { n.wrapping_neg() } else { n };
            if let Some(address) = address(signed(&signs, x), signed(there, y), size) {
                if sign(&signs) {
                    "+".clone_into(&mut out[mark]);
                }
                out.push(address);
            } else if !turned {
                out.push(address(x, y, size)?);
            } else {
                return None;
            }
        }
        (mark, there) = (out.len() - 1, y);
    }
    other.next().is_none().then(|| out.concat())
}

/// A function's C with more stack for the threads it starts with hardly any: what a compiler makes of
/// the C may keep more there than the original did.
fn roomier(text: &str) -> String {
    const CALL: &str = "sceKernelCreateThread(";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(CALL) {
        let (before, after) = rest.split_at(at + CALL.len());
        out.push_str(before);
        rest = after;
        // The size is the fourth of what it is given.
        let (mut depth, mut commas, mut start) = (0, 0, 0);
        for (n, c) in after.char_indices() {
            match c {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                ',' | ')' if depth == 0 => {
                    commas += 1;
                    if commas == 4 {
                        let size = after[start..n].trim();
                        if number(size).is_some_and(|size| (1..=SMALL_STACK).contains(&size)) {
                            out.push_str(&after[..start]);
                            out.push_str(&format!(" RA_STACK({size})"));
                            rest = &after[n..];
                        }
                        break;
                    }
                    if c == ')' {
                        break;
                    }
                    start = n + 1;
                }
                _ => {}
            }
        }
    }
    out + rest
}

/// How the C says a number that is `x` in the module at [`BASE`] and `y` in the one [`APART`].
fn address(x: u32, y: u32, size: u64) -> Option<String> {
    // The global pointer may lie past the end, by as much as an instruction reaches back.
    let inside = |at: u32| (BASE..=BASE + size + 0x8000).contains(&u64::from(at)).then(|| format!("AT({:#x})", u64::from(at) - BASE));
    let apart = APART as u32;
    // A variable of another module's, which the text names by its number for now.
    let variable = |at: u32| {
        let n = at.wrapping_add(0x8000).checked_sub(VARIABLES)? / VARIABLE_STEP;
        let offset = at.wrapping_sub(VARIABLES + VARIABLE_STEP * n).cast_signed();
        let sign = if offset < 0 { "-" } else { "" };
        (n < MOST_VARIABLES).then(|| format!("OF(ra_variable_{n}, {sign}{:#x})", offset.unsigned_abs()))
    };
    if y.wrapping_sub(x) == VARIABLES_APART {
        return variable(x);
    }
    if x.wrapping_sub(y) == VARIABLES_APART {
        return variable(x.wrapping_neg()).map(|at| format!("(0u - {at})"));
    }
    if y.wrapping_sub(x) == apart {
        return inside(x);
    }
    // Counted down from, it is taken from nothing.
    if x.wrapping_sub(y) == apart {
        return inside(x.wrapping_neg()).map(|at| format!("(0u - {at})"));
    }
    // What tells through which segment memory is seen was cleared, and maybe set anew.
    if y.wrapping_sub(x) == apart & SEGMENT {
        let at = inside(x & SEGMENT)?;
        let segment = x & !SEGMENT;
        let place = format!("({at} & {SEGMENT:#x}u)");
        return Some(if segment == 0 { place } else { format!("({segment:#x}u | {place})") });
    }
    None
}

// The machine code of the C

/// The WSL distribution that has the console's compiler, on Windows: the one that is named, or the
/// first that has it.
fn distribution() -> Option<&'static str> {
    static FOUND: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let find = || {
        if !cfg!(windows) {
            return None;
        }
        if let Ok(name) = std::env::var("WSL_DISTRO") {
            return Some(name);
        }
        let listed = Command::new("wsl").args(["-l", "-q"]).stdin(Stdio::null()).output().ok()?.stdout;
        let wide: Vec<u16> = listed.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let has = |name: &&str| {
            let test = ["-d", name, "--exec", "bash", "-c", "test -x ~/pspdev/bin/psp-gcc || test -x /usr/local/pspdev/bin/psp-gcc"];
            Command::new("wsl").args(test).stdin(Stdio::null()).output().is_ok_and(|out| out.status.success())
        };
        String::from_utf16_lossy(&wide).lines().map(str::trim).filter(|name| !name.is_empty()).find(has).map(str::to_owned)
    };
    FOUND.get_or_init(find).as_deref()
}

/// The path as the compiler's side has it.
fn there(path: &Path) -> Result<String> {
    let path = std::path::absolute(path)?.to_string_lossy().replace('\\', "/");
    let path = path.trim_start_matches("//?/").to_owned();
    Ok(match path.split_once(":/") {
        Some((drive, rest)) if cfg!(windows) => format!("/mnt/{}/{rest}", drive.to_lowercase()),
        _ => path,
    })
}

/// Compiles the C of the modules in `folders`, each into the object beside it.
fn compile(from: &Path, folders: &[&str]) -> Result<()> {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    let mut script = format!("cd {} || exit 1\n", quoted(&there(from)?));
    script.push_str(
        "for at in \"$PSPDEV\" ~/pspdev /usr/local/pspdev; do [ -x \"$at/bin/psp-gcc\" ] && export PATH=\"$at/bin:$PATH\" && break; done\n",
    );
    script.push_str("command -v psp-gcc >/dev/null || { echo 'there is no psp-gcc: set PSPDEV, or see tools/check-env.ps1'; exit 1; }\n");
    writeln!(script, "export FLAGS={}", quoted(FLAGS))?;
    script.push_str(
        "xargs -P \"$(( ($(nproc) + 1) / 2 ))\" -I{} bash -c 'cd \"$1\" || exit; \
         [ module.o -nt module.c ] && [ module.o -nt module.h ] && [ \"$(cat flags.txt 2>/dev/null)\" = \"$FLAGS\" ] && exit; \
         rm -f module.o; psp-gcc $FLAGS -c module.c -o module.o 2>module.log; echo \"$FLAGS\" >flags.txt' _ {} <<'END'\n",
    );
    for folder in folders {
        writeln!(script, "{folder}")?;
    }
    script.push_str("END\nexit 0\n");
    let path = from.join("compile.sh");
    std::fs::write(&path, script)?;
    let mut command = match distribution() {
        Some(name) => {
            let mut command = Command::new("wsl");
            command.args(["-d", name, "--exec", "bash"]);
            command
        }
        None => Command::new("bash"),
    };
    let out = command.arg(there(&path)?).stdin(Stdio::null()).output().context("cannot run the console's compiler")?;
    ensure!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Ok(())
}

/// Compiles the C that `ras decompile` wrote into `from` and puts it into a copy of `original`, the
/// module or the folder of them it came from, at `out`.
pub(crate) fn rebuild(from: &Path, original: &Path, out: &Path) -> Result<()> {
    ensure!(original.canonicalize()? != out.canonicalize().unwrap_or_default(), "{} is the original itself", out.display());
    let list = std::fs::read_to_string(from.join(LIST))?;
    let names: Vec<&str> = list.lines().filter(|line| !line.is_empty()).collect();
    let folders: Vec<&str> = names.iter().map(|name| folder_of(name)).collect();
    compile(from, &folders)?;
    if original.is_dir() {
        copy(original, out)?;
    }
    let report = std::sync::Mutex::new(BTreeMap::new());
    let one = |name: &&str| -> Result<()> {
        let folder = from.join(folder_of(name));
        let (source, target) =
            if original.is_dir() { (original.join(name), out.join(name)) } else { (original.to_path_buf(), out.to_path_buf()) };
        let file = std::fs::read(&source).with_context(|| format!("cannot read {}", source.display()))?;
        let Ok(object) = std::fs::read(folder.join("module.o")) else {
            let log = std::fs::read_to_string(folder.join("module.log")).unwrap_or_default();
            bail!("{name}: its C does not compile: {}", log.lines().take(8).collect::<Vec<_>>().join("\n"));
        };
        let known = known(&std::fs::read_to_string(folder.join("functions.txt"))?)?;
        let mut made = Object::read(&object).with_context(|| format!("the object of {name}"))?;
        for kept in std::fs::read_to_string(folder.join(KEEP)).unwrap_or_default().split_whitespace() {
            ensure!(known.iter().any(|f| f.name == kept), "{name}: {KEEP} names {kept}, which it has not");
            made.code.remove(kept);
        }
        let built = link(&file, &known, &made).with_context(|| name.to_string())?;
        std::fs::write(&target, &built.file).with_context(|| format!("cannot write {}", target.display()))?;
        report.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_string(), built);
        Ok(())
    };
    // What is wrong with any of them is said at once.
    let wrong = std::sync::Mutex::new(BTreeMap::new());
    each(&names, |name| {
        if let Err(error) = one(name) {
            wrong.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_string(), format!("{error:#}"));
        }
        Ok(())
    })?;
    let wrong = wrong.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    ensure!(wrong.is_empty(), "{} of {} modules:\n{}", wrong.len(), names.len(), wrong.into_values().collect::<Vec<_>>().join("\n"));
    let report = report.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (mut c, mut all, mut bytes, mut of) = (0, 0, 0, 0);
    let mut said = serde_json::Map::new();
    for (name, built) in &report {
        c += built.c.len();
        all += built.functions;
        bytes += built.bytes;
        of += built.of;
        said.insert(
            name.clone(),
            serde_json::json!({ "c": built.c, "stay": built.stay, "bytes": built.bytes, "of": built.of, "front": built.front }),
        );
    }
    std::fs::write(from.join("report.json"), serde_json::to_string_pretty(&said)?)?;
    eprintln!("ra: {} modules: {c} of {all} functions are C, {bytes} of {of} bytes", report.len());
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("cannot create {}", to.display()))?;
    for entry in std::fs::read_dir(from)? {
        let path = entry?.path();
        let target = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).with_context(|| format!("cannot write {}", target.display()))?;
        }
    }
    Ok(())
}

/// A function of a module, as `functions.txt` lists it.
struct Known {
    at: u32,
    size: u32,
    name: String,
    /// It stands for another module's.
    import: bool,
}

fn known(list: &str) -> Result<Vec<Known>> {
    let mut out: Vec<Known> = list
        .lines()
        .map(|line| {
            let mut fields = line.splitn(6, ' ');
            let at = fields.next().and_then(number).with_context(|| format!("`{line}`"))? as u32;
            let size = fields.next().and_then(number).with_context(|| format!("`{line}`"))? as u32;
            let name = fields.next().with_context(|| format!("`{line}`"))?.to_owned();
            Ok(Known { at, size, name, import: line.ends_with("it calls another module") })
        })
        .collect::<Result<_>>()?;
    out.sort_by_key(|f| f.at);
    Ok(out)
}

fn word(bytes: &[u8], at: usize) -> Result<u32> {
    let word = bytes.get(at..).and_then(|b| b.first_chunk::<4>()).with_context(|| format!("nothing is at {at:#x}"))?;
    Ok(u32::from_le_bytes(*word))
}

fn put(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// The lower half of an instruction, with its sign.
fn low(word: u32) -> u32 {
    i32::from(word as u16 as i16).cast_unsigned()
}

/// The upper half that makes `value` with its lower one.
fn high(value: u32) -> u32 {
    value.wrapping_add(0x8000) >> 16
}

fn with_half(word: u32, half: u32) -> u32 {
    word & 0xffff_0000 | half & 0xffff
}

/// A name in a function's code: what it is of, and what comes on top.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Named {
    kind: u32,
    at: u32,
    symbol: String,
    /// All of the address past the symbol's, with the low half for an upper one too.
    more: u32,
}

/// What an object file has of each function: its code and the names in it.
#[derive(Default)]
struct Object {
    code: BTreeMap<String, Vec<u8>>,
    names: HashMap<String, Vec<Named>>,
    /// Functions that need what no module can be given, and what it is.
    lost: HashMap<String, String>,
    /// What it has that is no code, by its section's name: constants, texts, variables.
    data: BTreeMap<String, Data>,
}

/// A section of an object file that is no code.
#[derive(Default)]
struct Data {
    bytes: Vec<u8>,
    align: u32,
    /// The addresses in it.
    names: Vec<Named>,
    /// Why no module can be given it.
    lost: Option<String>,
}

impl Object {
    fn read(file: &[u8]) -> Result<Self> {
        let text = |table: u32, at: u32| -> Result<String> {
            let bytes = file.get((table + at) as usize..).context("a name past the end")?;
            Ok(String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned())
        };
        let start = word(file, 32)? as usize;
        let counts = word(file, 48)?;
        let sections = (0..counts as usize & 0xffff)
            .map(|n| (0..10).map(|k| word(file, start + 40 * n + 4 * k)).collect::<Result<Vec<u32>>>())
            .collect::<Result<Vec<_>>>()?;
        let strings = sections.get(counts as usize >> 16).context("it has no names")?[4];
        let titles = sections.iter().map(|s| text(strings, s[0])).collect::<Result<Vec<_>>>()?;
        let mut symbols = Vec::new();
        for s in sections.iter().filter(|s| s[1] == 2) {
            let strings = sections.get(s[6] as usize).context("its symbols have no names")?[4];
            for at in (s[4]..s[4] + s[5]).step_by(16) {
                let at = at as usize;
                let info = word(file, at + 12)?;
                symbols.push((text(strings, word(file, at)?)?, word(file, at + 4)?, info >> 16, info & 15));
            }
        }
        let mut out = Self::default();
        for (s, title) in sections.iter().zip(&titles) {
            if let Some(name) = title.strip_prefix(".text.") {
                let code = file.get(s[4] as usize..(s[4] + s[5]) as usize).context("code past the end")?;
                out.code.insert(name.to_owned(), code.to_vec());
            } else if s[2] & SHF_ALLOC != 0 && matches!(s[1], SHT_PROGBITS | SHT_NOBITS) && s[5] != 0 && title != ".text" {
                // Memory that starts as nought has no bytes in the file.
                let bytes = match s[1] {
                    SHT_NOBITS => vec![0; s[5] as usize],
                    _ => file.get(s[4] as usize..(s[4] + s[5]) as usize).context("data past the end")?.to_vec(),
                };
                let lost = (s[8] > MOST_ALIGNED).then(|| format!("{title} is aligned to {}", s[8]));
                out.data.insert(title.clone(), Data { bytes, align: s[8].max(4), names: Vec::new(), lost });
            }
        }
        for s in sections.iter().filter(|s| s[1] == 9) {
            let Some(title) = titles.get(s[7] as usize) else { continue };
            let function = title.strip_prefix(".text.").filter(|of| out.code.contains_key(*of));
            let bytes = match function {
                Some(of) => &out.code[of],
                None => match out.data.get(title) {
                    Some(data) => &data.bytes,
                    None => continue,
                },
            };
            let mut names = Vec::new();
            let mut lost = None;
            for at in (s[4]..s[4] + s[5]).step_by(8) {
                let (at, info) = (word(file, at as usize)?, word(file, at as usize + 4)?);
                let (symbol, value, section, kind) = symbols.get(info as usize >> 8).context("a name that is not there")?;
                let mut symbol = symbol.clone();
                // A name of the object's own: in the function, or in a part that is no function.
                let local = *section != 0 && *section < 0xff00 && (*kind == 3 || !out.code.contains_key(&symbol));
                if local {
                    let of = titles.get(*section as usize).context("a name in no section")?;
                    match of.strip_prefix(".text.") {
                        Some(name) => name.clone_into(&mut symbol),
                        None if out.data.contains_key(of) => of.clone_into(&mut symbol),
                        None => {
                            lost = Some(format!("it wants {of}"));
                            continue;
                        }
                    }
                }
                let value = if local { *value } else { 0 };
                let has = word(bytes, at as usize)?;
                let more = match info & 0xff {
                    reloc::MIPS_32 => has,
                    // Of a branch over nothing, or a mark for the linker.
                    0 | 37 => continue,
                    kind if function.is_none() => {
                        lost = Some(format!("{title} has a relocation of kind {kind}"));
                        continue;
                    }
                    reloc::MIPS_26 => (has & 0x3ff_ffff) << 2,
                    reloc::MIPS_HI16 => has << 16,
                    reloc::MIPS_LO16 => low(has),
                    kind => {
                        lost = Some(format!("a relocation of kind {kind}"));
                        continue;
                    }
                };
                names.push(Named { kind: info & 0xff, at, symbol, more: more.wrapping_add(value) });
            }
            // An upper half goes with the next lower one of the same name.
            for n in 0..names.len() {
                if names[n].kind != reloc::MIPS_HI16 {
                    continue;
                }
                let lower = names[n + 1..].iter().find(|other| other.kind == reloc::MIPS_LO16 && other.symbol == names[n].symbol);
                match lower {
                    Some(lower) => names[n].more = names[n].more.wrapping_add(lower.more),
                    None => lost = Some(format!("half of the address of {}", names[n].symbol)),
                }
            }
            match function {
                Some(of) => {
                    out.names.entry(of.to_owned()).or_default().append(&mut names);
                    if let Some(lost) = lost {
                        out.lost.insert(of.to_owned(), lost);
                    }
                }
                None => {
                    if let Some(data) = out.data.get_mut(title) {
                        data.names.append(&mut names);
                        data.lost = data.lost.take().or(lost);
                    }
                }
            }
        }
        Ok(out)
    }
}

/// The halves of a variable's address, each with its kind and what it has with it, as a loader
/// reads them: an upper one is completed by the next lower one, so each is before one that has as
/// much with it, and no more of them before one than [`MOST_UPPER`]. Nothing where that cannot be.
fn in_order<T: Copy>(halves: &[(u32, u16, T)]) -> Option<Vec<(u32, T)>> {
    let mut with: Vec<u16> = Vec::new();
    for &(_, value, _) in halves {
        if !with.contains(&value) {
            with.push(value);
        }
    }
    let mut out = Vec::with_capacity(halves.len());
    for value in with {
        let of = |kind: u32| halves.iter().filter(move |half| half.0 == kind && half.1 == value).map(|half| (half.0, half.2));
        let (upper, lower): (Vec<_>, Vec<_>) = (of(reloc::MIPS_HI16).collect(), of(reloc::MIPS_LO16).collect());
        if upper.len() + lower.len() != halves.iter().filter(|half| half.1 == value).count() {
            return None;
        }
        let mut next = 0;
        for (n, half) in lower.iter().enumerate() {
            let share = (upper.len() - next).div_ceil(lower.len() - n);
            if share > MOST_UPPER {
                return None;
            }
            out.extend(&upper[next..next + share]);
            out.push(*half);
            next += share;
        }
        if next != upper.len() {
            return None;
        }
    }
    Some(out)
}

/// A place that names a variable of another module's: where it was, or the function of C it is in
/// now and how far into it.
#[derive(Clone, Copy)]
enum Place {
    Kept(u32),
    New(usize, u32),
}

/// The list of the places that name a variable of another module's, to be written anew.
struct List {
    /// Where it was, how many words it had there with the nought that ends it, and the word that
    /// has its address.
    old: u32,
    room: u32,
    entry: u32,
    /// The places, each with its kind.
    uses: Vec<(u32, Place)>,
    /// Where it is now, when it is longer than it was.
    moved: Option<u32>,
}

/// A module with its functions of C in it.
struct Built {
    file: Vec<u8>,
    c: Vec<String>,
    stay: BTreeMap<String, String>,
    functions: usize,
    bytes: u32,
    of: u32,
    /// The bytes that are new in front of the module.
    front: u32,
}

/// A record of a relocation as it will be written: its kind, its place in the module, and the
/// segment what it names is counted from.
struct Record {
    kind: u32,
    at: u32,
    base: u32,
}

/// A relocation of a packed table: the header of the segment it is in and its place there, its kind,
/// the header it is counted from, and the lower half that completes an upper one.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Packed {
    segment: u32,
    offset: u32,
    kind: u32,
    base: u32,
    half: u16,
}

/// Whether a packed table numbers its types as the start-up program does, which loads the first two
/// modules itself: it has no 4, the number of an upper half anywhere else, but a 6.
fn numbered_early(table: &[u8]) -> bool {
    let kinds = 4 + usize::from(table.get(4).copied().unwrap_or(0));
    let size = usize::from(table.get(kinds).copied().unwrap_or(0));
    let kinds = table.get(kinds + 1..kinds + size).unwrap_or_default();
    !kinds.contains(&4) && kinds.contains(&6)
}

/// The packed table of these relocations, at program header `index`: the widths of a command's flags
/// and type, a list of each, and the commands, each a step from the place before.
fn packed(mut rows: Vec<Packed>, index: usize, early: bool) -> Result<Vec<u8>> {
    const BITS: u32 = 3;
    // The place is set; a step; one with a lower half behind it, or with the last one's; and those
    // three with a longer step.
    const FLAGS: [u8; 8] = [8, 0x00, 0x01, 0x11, 0x09, 0x13, 0x03, 0x0b];
    const PLACE: u32 = 1;
    const STEP: u32 = 2;
    const HALF: u32 = 3;
    const KEPT: u32 = 4;
    const FAR_HALF: u32 = 5;
    const FAR: u32 = 6;
    const FAR_KEPT: u32 = 7;
    // The lists take an even number of bytes, or the commands after them would be at odd places, where
    // the loader cannot read them: hence the nought.
    // The last is an address in the lower bits of a word that is no jump, which has other upper ones:
    // the start-up program's own modules have none.
    const KINDS: [u32; 6] = [reloc::MIPS_HI16, reloc::MIPS_LO16, reloc::MIPS_X_JAL26, reloc::MIPS_X_J26, reloc::MIPS_32, reloc::MIPS_26];
    let numbers: &[u8] = if early { &[6, 7, 3, 2, 5] } else { &[4, 5, 7, 6, 2, 3, 0] };
    let headers = (index.max(2) - 1).ilog2() + 1;
    let steps = 16 - 2 * BITS - headers;
    let mut out = vec![0, 0, BITS as u8, BITS as u8];
    out.extend(FLAGS);
    out.push(numbers.len() as u8 + 1);
    out.extend(numbers);
    rows.sort_unstable();
    let mut command = |word: u32| out.extend_from_slice(&(word as u16).to_le_bytes());
    let mut within = None;
    let (mut at, mut last) = (0, None);
    for r in rows {
        if within != Some(r.segment) {
            command(PLACE | r.segment << BITS);
            (within, at) = (Some(r.segment), 0);
        }
        let step = r.offset - at;
        at = r.offset;
        let near = step < 1 << (steps - 1);
        let upper = r.kind == reloc::MIPS_HI16;
        let kept = upper && last == Some(r.half);
        let flag = match (near, upper, kept) {
            (true, false, _) => STEP,
            (true, true, false) => HALF,
            (true, true, true) => KEPT,
            (false, false, _) => FAR,
            (false, true, false) => FAR_HALF,
            (false, true, true) => FAR_KEPT,
        };
        let kind = KINDS[..numbers.len().min(KINDS.len())]
            .iter()
            .position(|&kind| kind == r.kind)
            .with_context(|| format!("no packed relocation is of kind {}", r.kind))?;
        let high = if near { step } else { step >> 16 };
        command(flag | r.base << BITS | (kind as u32 + 1) << (BITS + headers) | high << (2 * BITS + headers));
        if !near {
            command(step);
        }
        if upper && !kept {
            command(r.half.into());
        }
        last = upper.then_some(r.half);
    }
    Ok(out)
}

/// Puts the functions of `made` into the module `file` in place of its own.
fn link(file: &[u8], known: &[Known], made: &Object) -> Result<Built> {
    let elf = Image::psp_module(file.to_vec(), 0)?.elf.context("it is no module")?;
    let prx = elf.prx.as_ref().context("it is no module")?;
    let load: Vec<(usize, &Segment)> = elf.segments.iter().enumerate().filter(|(_, s)| s.is_load()).collect();
    ensure!(load.first().is_some_and(|(n, s)| *n == 0 && s.vaddr == 0), "its code is not its first segment");
    // The module as its file has it, before a loader changes it.
    // What was taken for a function may go on past that, where memory starts as nought.
    let end = load.iter().map(|(_, s)| (s.vaddr + s.filesz) as u32).chain(known.iter().map(|f| f.at + f.size)).max().unwrap_or(0) as usize;
    let mut raw = vec![0u8; end];
    for (_, s) in &load {
        let bytes = file.get(s.offset as usize..(s.offset + s.filesz) as usize).context("a segment past the end")?;
        raw[s.vaddr as usize..][..bytes.len()].copy_from_slice(bytes);
    }
    let segment = |at: u32| {
        let of = load.iter().rev().find(|(_, s)| (s.vaddr..s.vaddr + s.memsz.max(1)).contains(&u64::from(at)));
        of.map(|(n, s)| (*n as u32, s.vaddr as u32)).with_context(|| format!("no segment has {at:#x}"))
    };
    let inside = |at: u32| {
        let n = known.partition_point(|f| f.at <= at).checked_sub(1)?;
        (at < known[n].at + known[n].size).then_some(n)
    };

    /// A relocation of the original: what it names, as far as it tells.
    struct Ref {
        kind: u32,
        at: u32,
        base: u32,
        target: u32,
        /// The lower half in the file that completes an upper one, and where it is.
        low: Option<(u32, Option<u32>)>,
    }
    let mut refs = Vec::new();
    for r in &prx.relocations {
        let (at, base) = (r.place as u32, r.base as u32);
        let has = word(&raw, at as usize)?;
        let mut half = None;
        let (kind, target) = match r.kind {
            reloc::MIPS_32 => (reloc::MIPS_32, has.wrapping_add(base)),
            reloc::MIPS_26 => (reloc::MIPS_26, ((has & 0x3ff_ffff) << 2).wrapping_add(base)),
            reloc::MIPS_X_J26 | reloc::MIPS_X_JAL26 => {
                let op = if r.kind == reloc::MIPS_X_J26 { 2 } else { 3 };
                put(&mut raw, at as usize, op << 26 | has & 0x3ff_ffff);
                (reloc::MIPS_26, ((has & 0x3ff_ffff) << 2).wrapping_add(base))
            }
            reloc::MIPS_HI16 => {
                let (value, place) = match r.low.context("an upper half without its lower one")? {
                    LowHalf::At(place) => (low(word(&raw, place as usize)?), Some(place as u32)),
                    LowHalf::Value(value) => (i32::from(value).cast_unsigned(), None),
                };
                half = Some((value, place));
                (reloc::MIPS_HI16, (has << 16).wrapping_add(value).wrapping_add(base))
            }
            reloc::MIPS_LO16 => (reloc::MIPS_LO16, low(has).wrapping_add(base)),
            // Nothing a loader does anything for.
            0 => continue,
            kind => bail!("a relocation of kind {kind} at {at:#x}"),
        };
        refs.push(Ref { kind, at, base, target, low: half });
    }

    // Which functions can go: not those of which something else is still needed.
    let mut stay: BTreeMap<String, String> = made.lost.iter().map(|(name, why)| (name.clone(), why.clone())).collect();
    let titles: HashMap<&str, usize> = known.iter().enumerate().map(|(n, f)| (f.name.as_str(), n)).collect();
    // The variables of other modules, by the names the C has for them: two of one name are the first.
    let variables: HashMap<String, usize> = prx.variables.iter().enumerate().rev().map(|(n, v)| (variable_name(v), n)).collect();
    // Why a part of the object that is no code cannot be in the module: what it names is not there.
    let mut bad: HashMap<&str, String> = HashMap::new();
    loop {
        let before = bad.len();
        for (title, data) in &made.data {
            if bad.contains_key(title.as_str()) {
                continue;
            }
            let wants = |r: &Named| {
                let symbol = r.symbol.as_str();
                match bad.get(symbol) {
                    Some(why) => Some(why.clone()),
                    None if symbol == "ra_module" || titles.contains_key(symbol) || made.data.contains_key(symbol) => None,
                    None => Some(format!("it wants {symbol}")),
                }
            };
            if let Some(why) = data.lost.clone().or_else(|| data.names.iter().find_map(wants)) {
                bad.insert(title, why);
            }
        }
        if bad.len() == before {
            break;
        }
    }
    for name in made.code.keys() {
        let wants = made.names.get(name).into_iter().flatten().find_map(|r| {
            let symbol = r.symbol.as_str();
            if symbol == "ra_module" || titles.contains_key(symbol) {
                return None;
            }
            if variables.contains_key(symbol) {
                // A loader adds a variable's address to the two halves of one, which have how far from
                // it: no more than a lower half holds, as the original's have.
                let near = match r.kind {
                    reloc::MIPS_HI16 => r.more.wrapping_add(0x8000) < 0x1_0000,
                    kind => kind == reloc::MIPS_LO16,
                };
                return (!near).then(|| format!("it names {symbol} as no loader gives it"));
            }
            match bad.get(symbol) {
                Some(why) => Some(why.clone()),
                None if made.data.contains_key(symbol) => None,
                None => Some(format!("it wants {symbol}")),
            }
        });
        if let Some(why) = wants {
            stay.entry(name.clone()).or_insert(why);
        }
    }
    // The words of the lists of the places that name a variable: each names one, and is written anew
    // when that place is gone.
    let mut listed: HashSet<u32> = HashSet::new();
    for variable in &prx.variables {
        let first = variables[&variable_name(variable)];
        listed.extend((0..variable.uses.len() as u32).map(|n| variable.list as u32 + 4 * n));
        for &(_, place) in &variable.uses {
            let Some(of) = inside(place as u32) else { continue };
            let name = &known[of].name;
            // The C of a function that named a variable names it too, or it was made of a number.
            if made.code.contains_key(name)
                && !made.names.get(name).into_iter().flatten().any(|r| variables.get(r.symbol.as_str()) == Some(&first))
            {
                stay.entry(name.clone()).or_insert_with(|| format!("its C does not name the variable at {place:#x}"));
            }
        }
    }
    // The lists that are others when the functions of `ours` are C, or the variable whose list no
    // loader could read then.
    let planned = |raw: &[u8], ours: &BTreeSet<usize>| -> Result<Result<Vec<List>, usize>> {
        let gone = |at: u64| inside(at as u32).is_some_and(|n| ours.contains(&n));
        let mut fresh: BTreeMap<usize, Vec<(u32, u16, Place)>> = BTreeMap::new();
        for &n in ours {
            for r in made.names.get(&known[n].name).into_iter().flatten() {
                if let Some(&v) = variables.get(r.symbol.as_str()) {
                    fresh.entry(v).or_default().push((r.kind, r.more as u16, Place::New(n, r.at)));
                }
            }
        }
        let mut lists = Vec::new();
        for (v, variable) in prx.variables.iter().enumerate() {
            let new = fresh.remove(&v).unwrap_or_default();
            if new.is_empty() && !variable.uses.iter().any(|&(_, place)| gone(place)) {
                continue;
            }
            // What each half has with it: an upper one is completed by the next lower one of the list.
            let mut halves = Vec::new();
            for (n, &(kind, place)) in variable.uses.iter().enumerate() {
                let lower = match kind {
                    reloc::MIPS_LO16 => Some(place),
                    reloc::MIPS_HI16 => variable.uses[n..].iter().find(|(kind, _)| *kind == reloc::MIPS_LO16).map(|&(_, place)| place),
                    _ => None,
                };
                let Some(lower) = lower else { return Ok(Err(v)) };
                if !gone(place) {
                    halves.push((kind, word(raw, lower as usize)? as u16, Place::Kept(place as u32)));
                }
            }
            halves.extend(new);
            let Some(uses) = in_order(&halves) else { return Ok(Err(v)) };
            let room = variable.uses.len() as u32 + 1;
            lists.push(List { old: variable.list as u32, room, entry: variable.entry as u32, uses, moved: None });
        }
        Ok(Ok(lists))
    };
    let mut ours: BTreeSet<usize> =
        known.iter().enumerate().filter(|(_, f)| made.code.contains_key(&f.name) && f.size >= 8).map(|(n, _)| n).collect();
    // The branches, those on the FPU's and the VFPU's flags among them, and where one goes.
    let branch = |w: u32| matches!(w >> 26, 1 | 4..=7 | 20..=23) || matches!(w >> 26, 17 | 18) && w >> 21 & 31 == 8;
    let goes = |at: u32, w: u32| at.wrapping_add(4).wrapping_add(low(w) << 2);
    // What is between the functions around a place that is in none, and the one before.
    let between = |at: u32| {
        let next = known.partition_point(|f| f.at <= at);
        let before = next.checked_sub(1);
        (before.map_or(0, |n| known[n].at + known[n].size), known.get(next).map_or(raw.len() as u32, |f| f.at), before)
    };
    // Every word that is in no function and may be a branch to what is in none either.
    let mut strays: Vec<(u32, u32)> = Vec::new();
    for at in (0..raw.len().saturating_sub(3) as u32).step_by(4) {
        let w = word(&raw, at as usize)?;
        if branch(w) && inside(goes(at, w)).is_none() {
            strays.push((at, goes(at, w)));
        }
    }
    let entry = word(file, 24)?;
    // Whether the code at a place in no function can no more be come to when the functions of
    // `ours` are gone: nothing that stays names it, branches to it or runs on into it. It may then
    // name what was in one of them.
    let dead = |at: u32, ours: &BTreeSet<usize>| {
        let (from, to, before) = between(at);
        let within = |at: u32| (from..to).contains(&at);
        let stays = |at: u32| inside(at).is_none_or(|n| !ours.contains(&n));
        let named = refs.iter().any(|r| within(r.target) && !within(r.at) && stays(r.at));
        let come_to = strays.iter().any(|&(by, to)| within(to) && !within(by) && stays(by));
        let run_into = before.is_some_and(|n| {
            let f = &known[n];
            let last = if f.size >= 8 { word(&raw, (f.at + f.size - 8) as usize).unwrap_or(1) } else { 1 };
            let ends = f.import || last >> 26 == 2 || last >> 16 == 0x1000 || matches!(last & 0xfc00_003f, 8 | 0xc | 0xd);
            f.at + f.size == from && !ours.contains(&n) && !ends
        });
        // A module may start anywhere, and what has no function before it may be one no list has.
        !(named || come_to || run_into || within(entry) || before.is_none())
    };
    loop {
        ours.retain(|&n| !stay.contains_key(&known[n].name));
        let gone = stay.len();
        let mut stays = |n: usize, why: String| {
            stay.entry(known[n].name.clone()).or_insert(why);
        };
        for (n, f) in known.iter().enumerate().filter(|(n, _)| !ours.contains(n)) {
            for at in (f.at..f.at + f.size).step_by(4) {
                let w = word(&raw, at as usize)?;
                if branch(w)
                    && let Some(of) = inside(goes(at, w))
                    && ours.contains(&of)
                {
                    stays(of, format!("{} goes on in it", f.name));
                }
            }
            if f.size >= 8 && !f.import {
                let last = word(&raw, (f.at + f.size - 8) as usize)?;
                let ends = last >> 26 == 2 || last >> 16 == 0x1000 || matches!(last & 0xfc00_003f, 8 | 0xc | 0xd) || last == 0;
                let after = known.get(n + 1).filter(|next| next.at == f.at + f.size);
                if !ends && after.is_some() && ours.contains(&(n + 1)) {
                    stays(n + 1, format!("{} may run on into it", f.name));
                }
            }
        }
        for r in refs.iter().filter(|r| matches!(r.kind, reloc::MIPS_26 | reloc::MIPS_HI16)) {
            if let Some(of) = inside(r.target)
                && ours.contains(&of)
                && known[of].at != r.target
                && inside(r.at).is_none_or(|by| !ours.contains(&by))
                && !listed.contains(&r.at)
                && !(r.kind == reloc::MIPS_26 && inside(r.at).is_none() && dead(r.at, &ours))
            {
                stays(of, format!("{:#x} names what is in it", r.at));
            }
        }
        if let Err(v) = planned(&raw, &ours)? {
            let variable = &prx.variables[v];
            for &n in &ours {
                let named = variable.uses.iter().any(|&(_, place)| inside(place as u32) == Some(n));
                let names = made.names.get(&known[n].name).into_iter().flatten().any(|r| variables.get(r.symbol.as_str()) == Some(&v));
                if named || names {
                    stays(n, format!("no list has the halves of the address of {} then", variable_name(variable)));
                }
            }
        }
        if stay.len() == gone {
            break;
        }
    }
    let planned = planned(&raw, &ours)?;
    let mut lists =
        planned.map_err(|v| anyhow::anyhow!("no list has the halves of the address of {}", variable_name(&prx.variables[v])))?;

    // Each stands where it was if it fits; else a jump there leads to where there is room.
    let gone = |at: u32| inside(at).is_some_and(|n| ours.contains(&n));
    let mut free: Vec<(u32, u32)> = Vec::new();
    let mut places: BTreeMap<usize, u32> = BTreeMap::new();
    let mut later = Vec::new();
    for &n in &ours {
        let (f, size) = (&known[n], made.code[&known[n].name].len() as u32);
        raw[f.at as usize..][..f.size as usize].fill(0);
        let used = if size <= f.size {
            places.insert(n, f.at);
            size
        } else {
            later.push((size, n));
            8
        };
        free.push((f.at + used, f.at + f.size));
    }
    later.sort_by_key(|&(size, n)| (std::cmp::Reverse(size), n));
    // What a lower half in the file completes no more needs one of its own.
    let mut alone: Vec<(u32, u32)> = Vec::new();
    let lows: Vec<(u32, u32, u32)> = {
        let left = refs.iter().filter(|r| r.kind == reloc::MIPS_LO16 && !gone(r.at));
        left.map(|r| word(&raw, r.at as usize).map(|w| (r.base, low(w), r.at))).collect::<Result<_>>()?
    };
    let partner = |r: &Ref| {
        let (value, place) = r.low.unwrap_or_default();
        let same = lows.iter().filter(|(base, has, _)| *base == r.base && *has == value);
        let best = same.min_by_key(|(_, _, at)| (Some(*at) != place, at.abs_diff(r.at)));
        (value, best.map(|&(_, _, at)| at))
    };
    let mut completed: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut lonely: BTreeMap<(u32, u32), Vec<u32>> = BTreeMap::new();
    for r in refs.iter().filter(|r| r.kind == reloc::MIPS_HI16 && !gone(r.at)) {
        match partner(r) {
            (_, Some(at)) => completed.entry(at).or_default().push(r.at),
            (value, None) => lonely.entry((r.base, value)).or_default().push(r.at),
        }
    }
    let mut front = 0;
    let mut before: Vec<(usize, u32)> = Vec::new();
    for (size, n) in later {
        let spot = free.iter_mut().filter(|(from, to)| to - from >= size).min_by_key(|(from, to)| to - from);
        if let Some(spot) = spot {
            places.insert(n, spot.0);
            spot.0 += size;
        } else {
            before.push((n, front));
            front += size;
        }
    }
    for &key in lonely.keys() {
        alone.push(key);
        front += 4;
    }
    let first = front - 4 * alone.len() as u32;
    for list in &mut lists {
        let words = list.uses.len() as u32 + 1;
        if words > list.room {
            list.moved = Some(front);
            front += 4 * words;
        }
    }
    let rewritten: HashSet<u32> = lists.iter().flat_map(|list| (0..list.room).map(|n| list.old + 4 * n)).collect();
    let entries: HashSet<u32> = lists.iter().filter(|list| list.moved.is_some()).map(|list| list.entry).collect();
    // What the functions of C name that is no code, and what that names.
    let mut parts: BTreeSet<&str> = BTreeSet::new();
    let mut wanted: Vec<&str> =
        ours.iter().flat_map(|&n| made.names.get(&known[n].name).into_iter().flatten()).map(|r| r.symbol.as_str()).collect();
    while let Some(symbol) = wanted.pop() {
        if let Some((title, data)) = made.data.get_key_value(symbol)
            && parts.insert(title)
        {
            wanted.extend(data.names.iter().map(|r| r.symbol.as_str()));
        }
    }
    let mut data_at: BTreeMap<&str, u32> = BTreeMap::new();
    for title in parts {
        let data = &made.data[title];
        front = front.next_multiple_of(data.align);
        data_at.insert(title, front);
        front += (data.bytes.len() as u32).next_multiple_of(4);
    }
    // As far as a module is aligned where it is loaded: halves of addresses that share one still do.
    let up = front.next_multiple_of(MOST_ALIGNED);
    let mut image = vec![0u8; up as usize];
    image.extend_from_slice(&raw);
    let mut now: BTreeMap<usize, u32> = places.iter().map(|(&n, &at)| (n, at + up)).collect();
    now.extend(before);
    let address = |target: u32| match inside(target).filter(|&n| known[n].at == target).and_then(|n| now.get(&n)) {
        Some(&at) => at,
        None => target.wrapping_add(up),
    };
    // What is counted from the first segment has the new bytes on top; the others went up whole.
    let more = |base: u32| if base == 0 { up } else { 0 };

    let mut records: Vec<Record> = Vec::new();
    for list in &lists {
        image[(list.old + up) as usize..][..4 * list.room as usize].fill(0);
    }
    for r in refs.iter().filter(|r| !gone(r.at) && !rewritten.contains(&r.at) && !entries.contains(&r.at)) {
        let at = (r.at + up) as usize;
        let has = word(&image, at)?;
        match r.kind {
            reloc::MIPS_32 | reloc::MIPS_26 => {
                // An address stays that of the jump: a system call is looked for by it, and the
                // code's own halves of one are not told from numbers.
                let named = r.kind == reloc::MIPS_26 && address(r.target) != r.target.wrapping_add(up);
                let (base, value) =
                    if named { (0, address(r.target)) } else { (r.base, r.target.wrapping_sub(r.base).wrapping_add(more(r.base))) };
                let new = if r.kind == reloc::MIPS_32 { value } else { has & 0xfc00_0000 | value >> 2 & 0x3ff_ffff };
                put(&mut image, at, new);
                records.push(Record { kind: r.kind, at: r.at + up, base });
            }
            reloc::MIPS_HI16 => {
                let value = r.target.wrapping_sub(r.base).wrapping_add(more(r.base));
                put(&mut image, at, with_half(has, high(value)));
            }
            _ => {
                put(&mut image, at, with_half(has, has.wrapping_add(more(r.base))));
                // An upper half is followed by its lower one.
                for upper in completed.get(&r.at).into_iter().flatten() {
                    records.push(Record { kind: reloc::MIPS_HI16, at: upper + up, base: r.base });
                }
                records.push(Record { kind: reloc::MIPS_LO16, at: r.at + up, base: r.base });
            }
        }
    }
    for (n, key) in alone.iter().enumerate() {
        let at = first + 4 * n as u32;
        put(&mut image, at as usize, with_half(0, key.1.wrapping_add(more(key.0))));
        for upper in &lonely[key] {
            records.push(Record { kind: reloc::MIPS_HI16, at: upper + up, base: key.0 });
        }
        records.push(Record { kind: reloc::MIPS_LO16, at, base: key.0 });
    }
    for (&n, &at) in &now {
        let f = &known[n];
        let code = &made.code[&f.name];
        image[at as usize..][..code.len()].copy_from_slice(code);
        if at != f.at + up {
            put(&mut image, (f.at + up) as usize, 2 << 26 | at >> 2);
            records.push(Record { kind: reloc::MIPS_26, at: f.at + up, base: 0 });
        }
        for r in made.names.get(&f.name).into_iter().flatten() {
            // A variable of another module's is nowhere yet: the loader adds where to what is here.
            let variable = variables.contains_key(r.symbol.as_str());
            let of = match titles.get(r.symbol.as_str()) {
                Some(&n) if r.kind == reloc::MIPS_26 => address(known[n].at),
                Some(&n) => known[n].at + up,
                None if variable => 0,
                None => data_at.get(r.symbol.as_str()).copied().unwrap_or(up),
            };
            let value = of.wrapping_add(r.more);
            let place = (at + r.at) as usize;
            let has = word(&image, place)?;
            let new = match r.kind {
                reloc::MIPS_32 => value,
                reloc::MIPS_26 => has & 0xfc00_0000 | value >> 2 & 0x3ff_ffff,
                reloc::MIPS_HI16 => with_half(has, high(value)),
                _ => with_half(has, value),
            };
            put(&mut image, place, new);
            if !variable {
                records.push(Record { kind: r.kind, at: at + r.at, base: 0 });
            }
        }
    }
    for (title, &at) in &data_at {
        let data = &made.data[*title];
        image[at as usize..][..data.bytes.len()].copy_from_slice(&data.bytes);
        for r in &data.names {
            let of = match titles.get(r.symbol.as_str()) {
                Some(&n) => known[n].at + up,
                None => data_at.get(r.symbol.as_str()).copied().unwrap_or(up),
            };
            put(&mut image, (at + r.at) as usize, of.wrapping_add(r.more));
            records.push(Record { kind: reloc::MIPS_32, at: at + r.at, base: 0 });
        }
    }
    for list in &lists {
        let at = list.moved.unwrap_or(list.old + up);
        for (n, &(kind, place)) in list.uses.iter().enumerate() {
            let place = match place {
                Place::Kept(at) => at + up,
                Place::New(n, offset) => now[&n] + offset,
            };
            ensure!(place < 1 << 28 && place % 4 == 0 && kind < 64, "no list of a variable's places can name {place:#x}");
            let word = at + 4 * n as u32;
            put(&mut image, word as usize, kind << 26 | place >> 2);
            records.push(Record { kind: reloc::MIPS_26, at: word, base: 0 });
        }
        if list.moved.is_some() {
            put(&mut image, (list.entry + up) as usize, at);
            records.push(Record { kind: reloc::MIPS_32, at: list.entry + up, base: 0 });
        }
    }
    let packs = elf.segments.iter().position(|s| s.kind == psp::PT_PRXRELOC2);
    let mut table = Vec::with_capacity(records.len() * 8);
    let mut rows = Vec::new();
    for (n, r) in records.iter().enumerate() {
        // In the module's new bytes, or where it was before they came.
        let (of, start) = match r.at.checked_sub(up) {
            Some(at) => segment(at)?,
            None => (0, 0),
        };
        let offset = if of == 0 { r.at } else { r.at - up - start };
        let base = load.iter().find(|(_, s)| s.vaddr == u64::from(r.base)).context("it is counted from no segment")?.0 as u32;
        table.extend_from_slice(&offset.to_le_bytes());
        table.extend_from_slice(&(r.kind | of << 8 | base << 16).to_le_bytes());
        if packs.is_some() {
            let has = word(&image, r.at as usize)?;
            let kind = match r.kind {
                reloc::MIPS_26 if has >> 26 == 3 => reloc::MIPS_X_JAL26,
                reloc::MIPS_26 if has >> 26 == 2 => reloc::MIPS_X_J26,
                kind => kind,
            };
            // Its lower half, which here it has itself, is that of the next one in the plain form.
            let half = if kind == reloc::MIPS_HI16 {
                let next = records[n..].iter().find(|r| r.kind == reloc::MIPS_LO16).context("an upper half without its lower one")?;
                word(&image, next.at as usize)? as u16
            } else {
                0
            };
            rows.push(Packed { segment: of, offset, kind, base, half });
        }
    }
    if let Some(at) = packs {
        let s = &elf.segments[at];
        let was = file.get(s.offset as usize..(s.offset + s.filesz) as usize).context("a table past the end")?;
        table = packed(rows, at, numbered_early(was))?;
    }
    let new = write(file, &elf, &image, &table, up)?;
    check(
        file,
        &new,
        up,
        |at| {
            gone(at)
                || rewritten.contains(&at)
                || entries.contains(&at)
                || refs.iter().any(|r| r.at == at && known.iter().any(|f| f.at == r.target))
        },
        &refs_places(&refs.iter().map(|r| r.at).collect::<Vec<_>>()),
    )?;
    Ok(Built {
        file: new,
        c: ours.iter().map(|&n| known[n].name.clone()).collect(),
        stay,
        functions: known.iter().filter(|f| !f.import).count(),
        bytes: ours.iter().map(|&n| known[n].size).sum(),
        of: known.iter().filter(|f| !f.import).map(|f| f.size).sum(),
        front: up,
    })
}

fn refs_places(places: &[u32]) -> HashSet<u32> {
    places.iter().copied().collect()
}

/// Whether what is left of the module `old` is the same in `new`, which has `up` bytes before it:
/// loaded that much higher, the old one has the same words there, but for those `changed`.
fn check(old: &[u8], new: &[u8], up: u32, changed: impl Fn(u32) -> bool, named: &HashSet<u32>) -> Result<()> {
    for base in [0x0881_0000, 0x0893_4500] {
        let was = Image::psp_module(old.to_vec(), base + u64::from(up))?;
        let is = Image::psp_module(new.to_vec(), base)?;
        // An image starts at a page, which a module need not.
        let from = |image: &Image, at: u64| (at - image.image_base()) as usize;
        let (was, is) = (&was.mapped()[from(&was, base + u64::from(up))..], &is.mapped()[from(&is, base)..]);
        for at in (0..was.len().saturating_sub(3)).step_by(4) {
            if was.get(at..at + 4) != is.get(at + up as usize..at + up as usize + 4) && !changed(at as u32) {
                let how = if named.contains(&(at as u32)) { "an address" } else { "a word" };
                bail!("{how} at {at:#x} is another where it is loaded at {base:#x}");
            }
        }
    }
    Ok(())
}

/// The file of a module: its heads, its segments, and its relocations in one table. `up` bytes of
/// `image` are new before what it had.
fn write(file: &[u8], elf: &ra_asm_format::elf::ElfFile, image: &[u8], table: &[u8], up: u32) -> Result<Vec<u8>> {
    let heads = word(file, 28)? as usize;
    let first = elf.segments[0].offset as usize;
    let mut out = file.get(..first).context("it has no segment")?.to_vec();
    let mut offsets = Vec::new();
    let mut had = false;
    for (n, s) in elf.segments.iter().enumerate() {
        let head = heads + 32 * n;
        while out.len() % 16 != 0 {
            out.push(0);
        }
        let at = out.len() as u32;
        offsets.push(at);
        put(&mut out, head + 4, at);
        match s.kind {
            _ if s.is_load() => {
                let more = if n == 0 { up } else { 0 };
                let start = if n == 0 { 0 } else { s.vaddr as usize + up as usize };
                let size = s.filesz as u32 + more;
                out.extend_from_slice(&image[start..start + size as usize]);
                put(&mut out, head + 8, start as u32);
                put(&mut out, head + 16, size);
                put(&mut out, head + 20, s.memsz as u32 + more);
                if n == 0 {
                    // The place of what the module says of itself, and whether it is the kernel's.
                    let said = s.paddr as u32;
                    let place = (said & 0x7fff_ffff) - s.offset as u32 + at + up;
                    put(&mut out, head + 12, said & 0x8000_0000 | place);
                }
            }
            psp::PT_PRXRELOC | psp::PT_PRXRELOC2 => {
                let table = if had { &[][..] } else { table };
                had = true;
                put(&mut out, head + 16, table.len() as u32);
                out.extend_from_slice(table);
            }
            kind => bail!("a segment of kind {kind:#x}"),
        }
    }
    let entry = word(file, 24)?;
    if entry != u32::MAX {
        put(&mut out, 24, entry + up);
    }
    let sections = word(file, 32)? as usize;
    if sections == 0 || elf.sections.is_empty() {
        ensure!(had || table.is_empty(), "it has no place for its relocations");
        return Ok(out);
    }
    let mut rows = Vec::new();
    for n in 0..elf.sections.len() {
        let mut row = (0..10).map(|k| word(file, sections + 40 * n + 4 * k)).collect::<Result<Vec<u32>>>()?;
        // A section may start where the segment before its own ends: all its bytes tell.
        let bytes = if row[1] == SHT_NOBITS { 0 } else { row[5] };
        let of = elf.segments.iter().position(|s| {
            s.is_load()
                && (s.vaddr..=s.vaddr + s.memsz).contains(&u64::from(row[3]))
                && row[4] >= s.offset as u32
                && u64::from(row[4]) + u64::from(bytes) <= s.offset + s.filesz
        });
        // One may have an address in a segment and its bytes past those of any: a linker leaves what
        // it has no place for so.
        let past = row[1] != SHT_NOBITS && of.is_none();
        if row[2] & 2 != 0 && !past {
            let of = of.with_context(|| format!("section {n} is in no segment"))?;
            let s = &elf.segments[of];
            row[4] = row[4] - s.offset as u32 + offsets[of] + if of == 0 { up } else { 0 };
            if row[3] == 0 && row[5] != 0 {
                // The first has the new bytes.
                row[5] += up;
                row[4] -= up;
            } else {
                row[3] += up;
            }
        } else if row[1] != 0 {
            if row[2] & 2 != 0 {
                row[3] += up;
            }
            let data = match row[1] {
                psp::SHT_PRXRELOC if had => &[][..],
                psp::SHT_PRXRELOC => {
                    had = true;
                    table
                }
                _ => file.get(row[4] as usize..(row[4] + row[5]) as usize).context("a section past the end")?,
            };
            while out.len() % 4 != 0 {
                out.push(0);
            }
            row[4] = out.len() as u32;
            row[5] = data.len() as u32;
            out.extend_from_slice(data);
        }
        rows.push(row);
    }
    ensure!(had || table.is_empty(), "it has no place for its relocations");
    while out.len() % 4 != 0 {
        out.push(0);
    }
    let at = out.len() as u32;
    put(&mut out, 32, at);
    out.extend(rows.iter().flatten().flat_map(|w| w.to_le_bytes()));
    Ok(out)
}

/// The folder's modules, for the program that has them all.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_what_two_loads_have_apart() {
        let (a, b) = ("  x = U32(0x8811234) + 5;", "  x = U32(0x88911234) + 5;");
        assert_eq!(symbolic(a, b, 0x2000).as_deref(), Some("  x = U32(AT(0x1234)) + 5;"));
        assert_eq!(symbolic("y - 0xf77eedcc", "y - 0x776eedcc", 0x2000).as_deref(), Some("y + AT(0x1234)"));
        // A number that is another by anything else is no address.
        assert_eq!(symbolic("0xa8811234u", "0xa8911234u", 0x2000).as_deref(), Some("(0xa0000000u | (AT(0x1234) & 0x1fffffffu))"));
        // Taken from a word, it is counted down from.
        assert_eq!(symbolic("y + 0xf77eedccu", "y + 0x776eedccu", 0x2000).as_deref(), Some("y + (0u - AT(0x1234))"));
        // In the upper half of memory a sum may be written as a difference, here or there.
        assert_eq!(symbolic("y + 0x8811234", "y - 0x776eedcc", 0x2000).as_deref(), Some("y + AT(0x1234)"));
        // With its segment cleared it is not the address.
        assert_eq!(symbolic("x < 0x8811234u", "x < 0x8911234u", 0x2000).as_deref(), Some("x < (AT(0x1234) & 0x1fffffffu)"));
        assert_eq!(symbolic("x = 1;", "x = 2;", 0x2000), None);
        assert_eq!(symbolic("x = 0x9000000;", "x = 0x9100000;", 0x2000), None);
    }

    #[test]
    fn a_thread_with_little_stack_gets_more() {
        let of = |size: &str| format!("x = sceKernelCreateThread(AT(0x10), F(1u, 2u), a0, {size}, 0u, 0u);\ny = 512u;");
        assert_eq!(roomier(&of("512u")), of("RA_STACK(512u)"));
        for size in ["0x4000u", "a1", "(a1 + 512u)"] {
            assert_eq!(roomier(&of(size)), of(size));
        }
    }

    #[test]
    fn a_name_counts_from_the_modules_start() {
        assert_eq!(by_offset("F_08811234(0x08811234);", BASE, 0x2000), "F_00001234(0x08811234);");
        assert_eq!(by_offset("F_08911234();", BASE, 0x2000), "F_08911234();");
        assert_eq!(by_offset("sceLib_Module_08811234();", BASE, 0x2000), "sceLib_Module_08811234();");
    }

    #[test]
    fn a_packed_table_steps_from_place_to_place() {
        let row = |segment, offset, kind, base, half| Packed { segment, offset, kind, base, half };
        let rows = vec![
            row(1, 8, reloc::MIPS_32, 0, 0),
            row(0, 0x40, reloc::MIPS_HI16, 1, 0x8010),
            row(0, 0x48, reloc::MIPS_HI16, 1, 0x8010),
            row(0, 0x1_0048, reloc::MIPS_X_JAL26, 0, 0),
        ];
        let table = packed(rows, 2, false).unwrap();
        assert_eq!(table[..20], [0, 0, 3, 3, 8, 0, 1, 0x11, 9, 0x13, 3, 0xb, 8, 4, 5, 7, 6, 2, 3, 0]);
        let commands: Vec<u16> = table[20..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let command = |flag: u16, header: u16, kind: u16, step: u16| flag | header << 3 | kind << 4 | step << 7;
        let expected = [
            command(1, 0, 0, 0),
            command(3, 1, 1, 0x40),
            0x8010,
            command(4, 1, 1, 8),
            command(6, 0, 3, 1),
            0,
            command(1, 1, 0, 0),
            command(2, 0, 5, 8),
        ];
        assert_eq!(commands, expected);
        assert!(!numbered_early(&table));
        let early = packed(Vec::new(), 2, true).unwrap();
        assert!(numbered_early(&early) && early.len() % 2 == 0);
    }

    const JR_RA: u32 = 0x03e0_0008;
    const LUI_V0: u32 = 0x3c02_0000;
    const ADDIU_V0: u32 = 0x2442_0000;
    const LW_V0: u32 = 0x8c42_0000;
    const BREAK: u32 = 0x0000_000d;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    /// A module of one segment: its code, the places that name the one variable it has of another
    /// module, each with its kind, and the jumps in its code.
    fn module(code: &[u32], uses: &[(u32, u32)], jumps: &[u32]) -> Vec<u8> {
        const START: u32 = 0x80;
        let info = 4 * code.len() as u32;
        let (entry, name, table) = (info + 52, info + 76, info + 80);
        let list = table + 8;
        let mut segment = bytes(code);
        segment.extend([0, 0, 1, 1]);
        segment.extend(b"tiny");
        segment.extend([0; 24]);
        let stubs = if uses.is_empty() { (0, 0) } else { (entry, entry + 24) };
        segment.extend(bytes(&[0, 0, 0, stubs.0, stubs.1]));
        segment.extend(bytes(&[name, 0, 6 | 1 << 8, 0, 0, table]));
        segment.extend(b"Lib\0");
        segment.extend(bytes(&[list, 7]));
        segment.extend(bytes(&uses.iter().map(|&(kind, place)| kind << 26 | place >> 2).collect::<Vec<_>>()));
        segment.extend([0; 4]);
        let mut relocations = vec![(reloc::MIPS_32, entry), (reloc::MIPS_32, entry + 20), (reloc::MIPS_32, table)];
        if !uses.is_empty() {
            relocations.extend([(reloc::MIPS_32, info + 44), (reloc::MIPS_32, info + 48)]);
        }
        relocations.extend((0..uses.len() as u32).map(|n| (reloc::MIPS_26, list + 4 * n)));
        relocations.extend(jumps.iter().map(|&at| (reloc::MIPS_26, at)));
        let relocations: Vec<u32> = relocations.into_iter().flat_map(|(kind, at)| [at, kind]).collect();
        let size = segment.len() as u32;
        let mut file = vec![0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xa0, 0xff, 8, 0];
        file.extend(bytes(&[1, u32::MAX, 52, 0, 0x10a2_3001]));
        file.extend([52, 0, 32, 0, 2, 0, 40, 0, 0, 0, 0, 0]);
        file.extend(bytes(&[1, START, 0, START + info, size, size, 7, 16]));
        file.extend(bytes(&[psp::PT_PRXRELOC, START + size, 0, 0, 4 * relocations.len() as u32, 0, 0, 4]));
        file.resize(START as usize, 0);
        file.extend(segment);
        file.extend(bytes(&relocations));
        file
    }

    fn known_of(functions: &[(u32, u32, &str)]) -> Vec<Known> {
        functions.iter().map(|&(at, size, name)| Known { at, size, name: name.to_owned(), import: false }).collect()
    }

    fn name(kind: u32, at: u32, symbol: &str, more: u32) -> Named {
        Named { kind, at, symbol: symbol.to_owned(), more }
    }

    fn object(name: &str, code: &[u32], names: Vec<Named>) -> Object {
        let mut made = Object::default();
        made.code.insert(name.to_owned(), bytes(code));
        made.names.insert(name.to_owned(), names);
        made
    }

    /// The words of a built module where it is loaded at `base`, and what it says of itself.
    fn built(file: &[u8], base: u64) -> (Image, ra_asm_format::elf::Prx) {
        let image = Image::psp_module(file.to_vec(), base).unwrap();
        let prx = image.elf.as_ref().unwrap().prx.clone().unwrap();
        (image, prx)
    }

    /// The address two halves of one make.
    fn halves(image: &Image, upper: u64, lower: u64) -> u32 {
        (image.u32(upper).unwrap() << 16).wrapping_add(low(image.u32(lower).unwrap()))
    }

    #[test]
    fn an_object_keeps_what_is_no_code() {
        // The sections: their names, types, flags, bytes, links, what they are of, and alignments.
        let symbols = [[0, 0, 0, 0], [0, 0, 0, 3 | 3 << 16], [1, 0, 16, 0x12 | 1 << 16], [0, 0, 0, 3 | 4 << 16]];
        let relocations = [0, 1 << 8 | reloc::MIPS_HI16, 4, 1 << 8 | reloc::MIPS_LO16];
        let sections: [(&str, u32, u32, Vec<u8>, u32, u32, u32); 8] = [
            ("", 0, 0, Vec::new(), 0, 0, 0),
            (".text.f", 1, 6, bytes(&[LUI_V0, LW_V0 | 8, JR_RA, 0]), 0, 0, 4),
            (".rel.text.f", 9, 0, bytes(&relocations), 6, 1, 4),
            (".rodata.cst4", 1, 2, bytes(&[0x3fc0_0000, 0x4000_0000, 0x4040_0000]), 0, 0, 4),
            (".bss", SHT_NOBITS, 3, vec![0; 8], 0, 0, 8),
            (".rel.rodata.cst4", 9, 0, bytes(&[8, 3 << 8 | reloc::MIPS_32]), 6, 3, 4),
            (".symtab", 2, 0, bytes(symbols.as_flattened()), 7, 0, 4),
            (".strtab", 3, 0, b"\0f\0".to_vec(), 0, 0, 1),
        ];
        let mut titles = Vec::new();
        let mut file = vec![0; 52];
        let mut rows = Vec::new();
        for (title, kind, flags, data, link, of, align) in &sections {
            rows.push([titles.len() as u32, *kind, *flags, 0, file.len() as u32, data.len() as u32, *link, *of, *align, 0]);
            titles.extend(title.bytes().chain([0]));
            if *kind != SHT_NOBITS {
                file.extend(data);
            }
        }
        rows.push([titles.len() as u32, 3, 0, 0, file.len() as u32, titles.len() as u32 + 10, 0, 0, 1, 0]);
        titles.extend(b".shstrtab\0");
        file.extend(&titles);
        let (end, count) = (file.len() as u32, rows.len() as u32);
        put(&mut file, 32, end);
        put(&mut file, 48, count | (count - 1) << 16);
        file.extend(bytes(rows.as_flattened()));

        let made = Object::read(&file).unwrap();
        assert!(made.lost.is_empty());
        assert_eq!(made.code["f"], bytes(&[LUI_V0, LW_V0 | 8, JR_RA, 0]));
        let constants = &made.data[".rodata.cst4"];
        assert_eq!((constants.bytes.len(), constants.align, &constants.lost), (12, 4, &None));
        assert_eq!(constants.names, [name(reloc::MIPS_32, 8, ".bss", 0x4040_0000)]);
        assert_eq!((made.data[".bss"].bytes.len(), made.data[".bss"].align), (8, 8));
        let expected = [name(reloc::MIPS_HI16, 0, ".rodata.cst4", 8), name(reloc::MIPS_LO16, 4, ".rodata.cst4", 8)];
        assert_eq!(made.names["f"], expected);
    }

    #[test]
    fn what_an_object_has_that_is_no_code_goes_in_front() {
        let file = module(&[LUI_V0, LW_V0, JR_RA, 0, 0, 0], &[], &[]);
        let known = known_of(&[(0, 24, "f")]);
        let text = ".rodata.str1.4";
        let names = vec![name(reloc::MIPS_HI16, 0, ".rodata", 4), name(reloc::MIPS_LO16, 4, ".rodata", 4)];
        let mut made = object("f", &[LUI_V0, LW_V0 | 4, JR_RA, 0], names);
        let table = vec![name(reloc::MIPS_32, 4, text, 1), name(reloc::MIPS_32, 8, "f", 0), name(reloc::MIPS_32, 12, "ra_module", 0x10)];
        made.data.insert(".rodata".to_owned(), Data { bytes: bytes(&[7, 0, 0, 0]), align: 8, names: table, lost: None });
        made.data.insert(text.to_owned(), Data { bytes: b"text\0".to_vec(), align: 4, names: Vec::new(), lost: None });
        // One that nothing names stays out.
        made.data.insert(".data".to_owned(), Data { bytes: vec![1; 0x400], align: 4, names: Vec::new(), lost: None });
        let new = link(&file, &known, &made).unwrap();
        assert_eq!((new.c.as_slice(), new.stay.len(), new.front), (&["f".to_owned()][..], 0, 256));
        for base in [0x0880_0000, 0x8804_0000u64] {
            let (image, _) = built(&new.file, base);
            let f = base + 256;
            // The table is where eight bytes are aligned, and the function names its second word.
            let at = u64::from(halves(&image, f, f + 4));
            assert_eq!((at - 4) % 8, 0);
            assert!((base..f).contains(&at));
            assert_eq!(image.u32(at - 4).unwrap(), 7);
            assert_eq!(image.cstr(u64::from(image.u32(at).unwrap()), 8).unwrap(), "ext");
            assert_eq!(u64::from(image.u32(at + 4).unwrap()), f);
            assert_eq!(u64::from(image.u32(at + 8).unwrap()), f + 0x10);
        }
        // What the object has not, no function can be given.
        made.data.get_mut(text).unwrap().names.push(name(reloc::MIPS_32, 0, "other", 0));
        let new = link(&file, &known, &made).unwrap();
        assert_eq!(new.stay["f"], "it wants other");
        assert_eq!((new.c.len(), new.front), (0, 0));
    }

    #[test]
    fn a_variable_of_another_module_is_named_where_the_c_names_it() {
        // Two functions name it: the first will be C, the second stays.
        let f = [LUI_V0, ADDIU_V0, JR_RA, 0, 0, 0, 0, 0];
        let g = [LUI_V0, LW_V0 | 8, JR_RA, 0];
        let code = [&f[..], &g[..]].concat();
        let uses = [(reloc::MIPS_HI16, 0), (reloc::MIPS_LO16, 4), (reloc::MIPS_HI16, 32), (reloc::MIPS_LO16, 36)];
        let file = module(&code, &uses, &[]);
        let known = known_of(&[(0, 32, "f"), (32, 16, "g")]);
        let variable = "V_Lib_00000007";
        let (_, prx) = built(&file, 0);
        assert_eq!(variable_name(&prx.variables[0]), variable);
        let list = prx.variables[0].list;
        let at = 0x0a00_8000;
        let bound = |file: &[u8], base: u64| {
            let (mut image, prx) = built(file, base);
            ra_asm_pe::psp_firmware::bind_variable(&mut image, &prx.variables[0].uses, at).unwrap();
            (image, prx)
        };

        // The C names it once more than the original: the list has room for that.
        let once = [name(reloc::MIPS_HI16, 4, variable, 12), name(reloc::MIPS_LO16, 8, variable, 12)];
        let made = object("f", &[0, LUI_V0, ADDIU_V0 | 12, JR_RA, 0], once.to_vec());
        let new = link(&file, &known, &made).unwrap();
        assert_eq!((new.c.as_slice(), new.stay.len(), new.front), (&["f".to_owned()][..], 0, 0));
        for base in [0x0880_0000, 0x8804_0000u64] {
            let (image, prx) = bound(&new.file, base);
            let expected = [(reloc::MIPS_HI16, 32), (reloc::MIPS_LO16, 36), (reloc::MIPS_HI16, 4), (reloc::MIPS_LO16, 8)];
            assert_eq!(prx.variables[0].uses, expected.map(|(kind, place)| (kind, base + place)));
            assert_eq!(prx.variables[0].list, base + list);
            assert_eq!(halves(&image, base + 4, base + 8), at + 12);
            assert_eq!(halves(&image, base + 32, base + 36), at + 8);
            // Each word of the list is a place, which the loader moves with the module.
            for n in 0..4 {
                let moved = |r: &&ra_asm_format::elf::PrxRelocation| r.place == base + list + 4 * n && r.kind == reloc::MIPS_26;
                assert_eq!(prx.relocations.iter().filter(moved).count(), 1);
            }
        }

        // Named twice, with an upper half for each of two lower ones, the list is too long for its place.
        let mut twice = once.to_vec();
        twice.extend([name(reloc::MIPS_LO16, 16, variable, 0), name(reloc::MIPS_HI16, 12, variable, 0)]);
        let made = object("f", &[0, LUI_V0, ADDIU_V0 | 12, LUI_V0, ADDIU_V0, JR_RA, 0], twice);
        let new = link(&file, &known, &made).unwrap();
        assert_eq!((new.c.len(), new.front), (1, 256));
        for base in [0x0880_0000, 0x8804_0000u64] {
            let (image, prx) = bound(&new.file, base);
            let f = 256;
            let expected = [
                (5, f + 32),
                (6, f + 36),
                (reloc::MIPS_HI16, f + 4),
                (reloc::MIPS_LO16, f + 8),
                (reloc::MIPS_HI16, f + 12),
                (reloc::MIPS_LO16, f + 16),
            ];
            assert_eq!(prx.variables[0].uses, expected.map(|(kind, place)| (kind, base + place)));
            assert!(prx.variables[0].list < base + f);
            assert_eq!(halves(&image, base + f + 4, base + f + 8), at + 12);
            assert_eq!(halves(&image, base + f + 12, base + f + 16), at);
            assert_eq!(halves(&image, base + f + 32, base + f + 36), at + 8);
            // Where it was is nothing now.
            assert_eq!(image.u32(base + f + list).unwrap(), 0);
        }

        // C that does not name it was made of a number, and one that names what is far from it no
        // loader can be told.
        let made = object("f", &[JR_RA, 0], Vec::new());
        let new = link(&file, &known, &made).unwrap();
        assert_eq!(new.stay["f"], "its C does not name the variable at 0x0");
        assert_eq!(new.c.len(), 0);
        let far = vec![name(reloc::MIPS_HI16, 0, variable, 0x1_0000), name(reloc::MIPS_LO16, 4, variable, 0)];
        let new = link(&file, &known, &object("f", &[LUI_V0 | 1, ADDIU_V0, JR_RA, 0], far)).unwrap();
        assert_eq!(new.stay["f"], format!("it names {variable} as no loader gives it"));
    }

    #[test]
    fn an_upper_half_of_a_variables_address_is_listed_before_its_lower_one() {
        let (upper, lower) = (reloc::MIPS_HI16, reloc::MIPS_LO16);
        // Each with how much it has with it; those with as much are together.
        let halves =
            [(upper, 0, 'a'), (lower, 8, 'b'), (upper, 8, 'c'), (lower, 0, 'd'), (lower, 0, 'e'), (upper, 8, 'f'), (upper, 8, 'g')];
        let listed: String = in_order(&halves).unwrap().into_iter().map(|(_, name)| name).collect();
        assert_eq!(listed, "adecfgb");
        // Two lower ones share the upper ones between them.
        let more = [(upper, 0, 'a'), (upper, 0, 'b'), (upper, 0, 'c'), (lower, 0, 'd'), (lower, 0, 'e')];
        assert_eq!(in_order(&more).unwrap().into_iter().map(|(_, name)| name).collect::<String>(), "abdce");
        // An upper one is not completed by a lower one that has another number, nor are many by one.
        assert!(in_order(&[(upper, 0, 'a'), (lower, 8, 'b')]).is_none());
        assert!(in_order(&[(reloc::MIPS_32, 0, 'a')]).is_none());
        let run = |n: usize| [vec![(upper, 0, 'a'); n], vec![(lower, 0, 'b')]].concat();
        assert!(in_order(&run(MOST_UPPER)).is_some() && in_order(&run(MOST_UPPER + 1)).is_none());
    }

    #[test]
    fn a_lower_half_others_need_stays_or_is_there_anew() {
        // The first function has only the upper half of the variable's address: the second has the
        // lower one that completes both.
        let code = [LUI_V0, JR_RA, 0, 0, LUI_V0, LW_V0 | 8, JR_RA, 0];
        let (upper, lower) = (reloc::MIPS_HI16, reloc::MIPS_LO16);
        let file = module(&code, &[(upper, 0), (upper, 16), (lower, 20)], &[]);
        let known = known_of(&[(0, 16, "f"), (16, 16, "g")]);
        let variable = "V_Lib_00000007";
        let of = |function: &str, with: u32| {
            let names = vec![name(upper, 0, variable, with), name(lower, 4, variable, with)];
            object(function, &[LUI_V0, LW_V0 | with, JR_RA, 0], names)
        };
        let uses = |new: &Built| built(&new.file, 0).1.variables[0].uses.clone();
        // The second is C, and its lower half has as much with it: it completes the first's too.
        let new = link(&file, &known, &of("g", 8)).unwrap();
        assert_eq!((new.c.as_slice(), new.stay.len()), (&["g".to_owned()][..], 0));
        assert_eq!(uses(&new), [(upper, 0), (upper, 16), (lower, 20)]);
        // With another number it would complete the first's wrongly.
        let new = link(&file, &known, &of("g", 4)).unwrap();
        assert_eq!(new.stay["g"], format!("no list has the halves of the address of {variable} then"));
        assert_eq!(uses(&new), [(upper, 0), (upper, 16), (lower, 20)]);
        // The first is C and has both halves now: the list is longer, and in front of the module.
        let new = link(&file, &known, &of("f", 8)).unwrap();
        assert_eq!((new.c.as_slice(), new.stay.len(), new.front), (&["f".to_owned()][..], 0, 256));
        assert_eq!(uses(&new), [(upper, 272), (lower, 276), (upper, 256), (lower, 260)]);
    }

    #[test]
    fn code_in_no_function_holds_back_only_what_can_come_to_it() {
        // After the first function are two breaks and a jump back into it, in no function.
        let f = [0, 0, 0, 0, JR_RA, 0];
        let between = [BREAK, BREAK, 0x0800_0000 | 8 >> 2, 0];
        let code = |g: [u32; 4]| [&f[..], &between[..], &g[..]].concat();
        let known = known_of(&[(0, 24, "f"), (40, 16, "g")]);
        let made = object("f", &[JR_RA, 0], Vec::new());
        // Nothing comes to it once the function is C.
        let file = module(&code([0, 0, JR_RA, 0]), &[], &[32]);
        let new = link(&file, &known, &made).unwrap();
        assert_eq!((new.c.as_slice(), new.stay.len()), (&["f".to_owned()][..], 0));
        // A function that stays branches to it.
        let file = module(&code([0x1480_0000 | 0xfffb, 0, JR_RA, 0]), &[], &[32]);
        let new = link(&file, &known, &made).unwrap();
        assert_eq!(new.stay["f"], "0x20 names what is in it");
        // One that stays jumps to it.
        let file = module(&code([0x0800_0000 | 24 >> 2, 0, JR_RA, 0]), &[], &[32, 40]);
        let new = link(&file, &known, &made).unwrap();
        assert_eq!(new.stay["f"], "0x20 names what is in it");
        // The function before it stays and may run on into it.
        let known = known_of(&[(0, 8, "f"), (8, 16, "e"), (40, 16, "g")]);
        let code = [JR_RA, 0, 0, 0, 0, 0, BREAK, BREAK, 0x0800_0000 | 4 >> 2, 0, 0, 0, JR_RA, 0];
        let new = link(&module(&code, &[], &[32]), &known, &made).unwrap();
        assert_eq!(new.stay["f"], "0x20 names what is in it");
    }

    #[test]
    fn a_variable_of_another_module_is_told_from_the_module() {
        let (first, other) = (VARIABLES + VARIABLE_STEP, VARIABLES + VARIABLE_STEP + VARIABLES_APART);
        let text = |at: u32, far: u32| {
            format!(
                "x = U32({:#x}) + {:#x};",
                at.wrapping_add(far),
                0x0881_1234u32.wrapping_add(if at == first { 0 } else { APART as u32 })
            )
        };
        let names = ["V_a_00000001".to_owned(), "V_b_00000002".to_owned()];
        let told = |far: u32| symbolic(&text(first, far), &text(other, far), 0x2000).and_then(|text| named(&text, &names));
        assert_eq!(told(0).as_deref(), Some("x = U32(OF(V_b_00000002, 0x0)) + AT(0x1234);"));
        assert_eq!(told(0x7ff0).as_deref(), Some("x = U32(OF(V_b_00000002, 0x7ff0)) + AT(0x1234);"));
        assert_eq!(told(8u32.wrapping_neg()).as_deref(), Some("x = U32(OF(V_b_00000002, -0x8)) + AT(0x1234);"));
        // A variable the module has not is none, and a number made of one's address is no address.
        assert_eq!(told(VARIABLE_STEP), None);
        assert_eq!(symbolic(&format!("{:#x}", first >> 2), &format!("{:#x}", other >> 2), 0x2000), None);
        assert_eq!(symbolic(&format!("{:#x}", first & SEGMENT), &format!("{:#x}", other & SEGMENT), 0x2000), None);
        assert_eq!(variable_at(BASE, 1), first);
        assert_eq!(variable_at(BASE + APART, 1), other);
    }

    #[test]
    fn a_path_is_the_compilers_side_of_it() {
        if cfg!(windows) {
            assert_eq!(there(Path::new("C:\\a b\\c")).unwrap(), "/mnt/c/a b/c");
        }
    }
}
