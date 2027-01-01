//! The program of a Nintendo 64 ROM, from its C back into the ROM: `ras rebuild` of what `ras
//! decompile` wrote of one.
//!
//! The program has no relocations, so everything keeps its address. The console's own compiler
//! makes the functions again; one that fits goes where the original's was, one that does not goes
//! where others left room, and its old place jumps there. What the compiler does not take, what
//! other code goes into the middle of and what finds no room stays the original's machine code.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_format::elf::reloc;
use ra_asm_format::n64::{Cic, PROGRAM_OFFSET, PROGRAM_SIZE};
use ra_asm_pe::Image;

use crate::mips_object::{Object, high, low, put, with_half, word};

/// The file that says a folder has the C of such a ROM.
pub(crate) const MARK: &str = "n64.txt";

/// The functions whose machine code stays though there is C of them: how one that goes wrong is
/// found, half of them at a time.
const KEEP: &str = "keep.txt";

/// What the name of the place of the program's small data is in its C.
const GP: &str = "ra_gp";

const FLAGS: &str = "-std=gnu17 -march=vr4300 -mtune=vr4300 -mabi=o64 -G0 -Os -ffreestanding -fno-builtin -ffunction-sections \
    -fno-jump-tables -mno-check-zero-division -mno-abicalls -fno-toplevel-reorder -fno-inline -fno-delete-null-pointer-checks \
    -fno-ipa-cp -fno-ipa-sra -fno-ipa-ra -fno-ipa-pure-const -fno-ipa-icf -fno-ipa-modref -fno-reorder-functions \
    -fno-merge-constants -fno-tree-switch-conversion -fno-tree-loop-distribute-patterns -fno-strict-aliasing \
    -fno-optimize-sibling-calls -w";

/// Where the compiler is looked for, after `N64_INST`.
const COMPILER: &str = "mips64-elf-gcc";
const INSTALLED: &str = "/opt/libdragon";

/// Whether `ras decompile` wrote the C in `folder` of a Nintendo 64 ROM.
pub(crate) fn is_c(folder: &Path) -> bool {
    folder.join(MARK).is_file()
}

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
        let test = format!("test -x \"${{N64_INST:-{INSTALLED}}}/bin/{COMPILER}\"");
        let has = |name: &&str| {
            let test = ["-d", name, "--exec", "bash", "-c", &test];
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

/// Compiles the C in `from` into the object beside it.
fn compile(from: &Path) -> Result<()> {
    let quoted = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
    let mut script = format!("cd {} || exit 1\n", quoted(&there(from)?));
    writeln!(
        script,
        "for at in \"$N64_INST\" {INSTALLED}; do [ -x \"$at/bin/{COMPILER}\" ] && export PATH=\"$at/bin:$PATH\" && break; done"
    )?;
    writeln!(
        script,
        "command -v {COMPILER} >/dev/null || {{ echo 'there is no {COMPILER}: set N64_INST, or see tools/check-env.ps1'; exit 1; }}"
    )?;
    writeln!(script, "rm -f program.o; {COMPILER} {FLAGS} -c program.c -o program.o 2>program.log")?;
    script.push_str("exit 0\n");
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

/// A function of the program, as `functions.txt` lists it.
struct Known {
    at: u32,
    size: u32,
    name: String,
}

fn number(text: &str) -> Option<u64> {
    match text.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

fn known(list: &str) -> Result<Vec<Known>> {
    let mut out: Vec<Known> = list
        .lines()
        .map(|line| {
            let mut fields = line.splitn(4, ' ');
            let at = fields.next().and_then(number).with_context(|| format!("`{line}`"))? as u32;
            let size = fields.next().and_then(number).with_context(|| format!("`{line}`"))? as u32;
            let name = fields.next().with_context(|| format!("`{line}`"))?.to_owned();
            Ok(Known { at, size, name })
        })
        .collect::<Result<_>>()?;
    out.sort_by_key(|f| f.at);
    Ok(out)
}

/// A ROM with its functions of C in it.
struct Built {
    rom: Vec<u8>,
    c: Vec<String>,
    stay: BTreeMap<String, String>,
    functions: usize,
    bytes: u32,
    of: u32,
    /// How many of them are not where the original's were.
    moved: usize,
}

/// Compiles the C that `ras decompile` wrote into `from` and puts it into a copy of `original`, the
/// ROM it came from, at `out`. The copy has the ROM's bytes in their own order, as a `.z64` has.
pub(crate) fn rebuild(from: &Path, original: &Path, out: &Path) -> Result<()> {
    ensure!(original.canonicalize()? != out.canonicalize().unwrap_or_default(), "{} is the original itself", out.display());
    let image = ra_asm_pe::load(original)?;
    ensure!(image.n64.is_some(), "{} is no Nintendo 64 ROM", original.display());
    compile(from)?;
    let Ok(object) = std::fs::read(from.join("program.o")) else {
        let log = std::fs::read_to_string(from.join("program.log")).unwrap_or_default();
        bail!("its C does not compile: {}", log.lines().take(8).collect::<Vec<_>>().join("\n"));
    };
    let known = known(&std::fs::read_to_string(from.join("functions.txt"))?)?;
    let mut made = Object::read(&object).context("the object of its C")?;
    for kept in std::fs::read_to_string(from.join(KEEP)).unwrap_or_default().split_whitespace() {
        ensure!(known.iter().any(|f| f.name == kept), "{KEEP} names {kept}, which it has not");
        made.code.remove(kept);
    }
    let built = link(&image, &known, &made)?;
    std::fs::write(out, &built.rom).with_context(|| format!("cannot write {}", out.display()))?;
    let said = serde_json::json!({
        "c": built.c, "stay": built.stay, "bytes": built.bytes, "of": built.of, "moved": built.moved,
    });
    std::fs::write(from.join("report.json"), serde_json::to_string_pretty(&said)?)?;
    eprintln!("ra: {} of {} functions are C, {} of {} bytes", built.c.len(), built.functions, built.bytes, built.of);
    Ok(())
}

fn link(image: &Image, known: &[Known], made: &Object) -> Result<Built> {
    let header = image.n64.as_ref().context("it is no Nintendo 64 ROM")?;
    let big = true;
    ensure!(made.big == big, "the object's words are not in the console's order");
    let mut rom = image.file().to_vec();
    // Where an address of the program is in the ROM.
    let place = |at: u32| -> Option<usize> {
        let section = image.section_of(u64::from(at))?;
        let within = image.rva(u64::from(at))?.checked_sub(section.virtual_address)?;
        (within < section.raw_size).then(|| (section.raw_offset + within) as usize)
    };
    let inside = |at: u32| {
        let n = known.partition_point(|f| f.at <= at).checked_sub(1)?;
        (at < known[n].at + known[n].size).then_some(n)
    };
    let gp = crate::kernel_c::Bios::of_program(image).gp();
    let titles: HashMap<&str, usize> = known.iter().enumerate().map(|(n, f)| (f.name.as_str(), n)).collect();

    // Which functions can go: not those of which something else is still needed.
    let mut stay: BTreeMap<String, String> = made.lost.iter().map(|(name, why)| (name.clone(), why.clone())).collect();
    for name in made.code.keys() {
        let there = |symbol: &str| titles.contains_key(symbol) || symbol == GP && gp.is_some();
        if let Some(r) = made.names.get(name).into_iter().flatten().find(|r| !there(&r.symbol)) {
            stay.entry(name.clone()).or_insert_with(|| format!("it wants {}", r.symbol));
        }
    }
    let mut ours: BTreeSet<usize> = BTreeSet::new();
    for (n, f) in known.iter().enumerate().filter(|(_, f)| made.code.contains_key(&f.name) && f.size >= 8) {
        // All of it is in the ROM, and nothing of another's.
        if place(f.at).is_some() && place(f.at + f.size - 4).is_some() {
            ours.insert(n);
        }
    }
    // The program's code, a word at a time.
    let mut code: Vec<(u32, u32)> = Vec::new();
    for section in image.sections.iter().filter(|s| s.is_code() && s.raw_size != 0) {
        let start = image.va(section.virtual_address) as u32;
        for at in (start..start + section.raw_size.min(section.virtual_size)).step_by(4) {
            if let Some(place) = place(at) {
                code.push((at, word(&rom, place, big)?));
            }
        }
    }
    let mut places: BTreeMap<usize, u32>;
    loop {
        ours.retain(|&n| !stay.contains_key(&known[n].name));
        let gone = stay.len();
        let mut stays = |n: usize, why: String| {
            stay.entry(known[n].name.clone()).or_insert(why);
        };
        for &(at, w) in &code {
            if inside(at).is_some_and(|n| ours.contains(&n)) {
                continue;
            }
            // The branches, those on the FPU's flag among them, and the jumps within the program.
            let branch = matches!(w >> 26, 1 | 4..=7 | 20..=23) || w >> 26 == 17 && w >> 21 & 31 == 8;
            let to = at.wrapping_add(4).wrapping_add(low(w) << 2);
            if branch
                && let Some(of) = inside(to)
                && ours.contains(&of)
            {
                stays(of, format!("the code at {at:#x} goes on in it"));
            }
            let to = at.wrapping_add(4) & 0xf000_0000 | (w & 0x3ff_ffff) << 2;
            if matches!(w >> 26, 2 | 3)
                && let Some(of) = inside(to)
                && ours.contains(&of)
                && known[of].at != to
            {
                stays(of, format!("the code at {at:#x} jumps into it"));
            }
        }
        for (n, f) in known.iter().enumerate().filter(|(n, f)| !ours.contains(n) && f.size >= 8) {
            let Some(last) = place(f.at + f.size - 8) else { continue };
            let last = word(&rom, last, big)?;
            let ends = last >> 26 == 2 || last >> 16 == 0x1000 || matches!(last & 0xfc00_003f, 8 | 0xc | 0xd) || last == 0;
            let after = known.get(n + 1).filter(|next| next.at == f.at + f.size);
            if !ends && after.is_some() && ours.contains(&(n + 1)) {
                stays(n + 1, format!("{} may run on into it", f.name));
            }
        }
        // Each stands where it was if it fits; else a jump there leads to where there is room.
        let mut free: Vec<(u32, u32)> = Vec::new();
        let mut later = Vec::new();
        places = BTreeMap::new();
        for &n in &ours {
            let (f, size) = (&known[n], made.code[&known[n].name].len() as u32);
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
        for (size, n) in later {
            let spot = free.iter_mut().filter(|(from, to)| to - from >= size).min_by_key(|(from, to)| to - from);
            match spot {
                Some(spot) => {
                    places.insert(n, spot.0);
                    spot.0 += size;
                }
                None => stays(n, "there is no room for it".to_owned()),
            }
        }
        if stay.len() == gone {
            break;
        }
    }

    for &n in &ours {
        let f = &known[n];
        let at = place(f.at).context("a function that is not in the ROM")?;
        rom[at..at + f.size as usize].fill(0);
    }
    let mut moved = 0;
    for (&n, &at) in &places {
        let f = &known[n];
        let code = &made.code[&f.name];
        let start = place(at).context("room that is not in the ROM")?;
        rom[start..start + code.len()].copy_from_slice(code);
        if at != f.at {
            // A jump, and nothing in its delay slot.
            let old = place(f.at).context("a function that is not in the ROM")?;
            put(&mut rom, old, 2 << 26 | at >> 2 & 0x3ff_ffff, big);
            put(&mut rom, old + 4, 0, big);
            moved += 1;
        }
        for r in made.names.get(&f.name).into_iter().flatten() {
            let of = match titles.get(r.symbol.as_str()) {
                // A call goes where the function is; its address stays the one it had.
                Some(&n) if r.kind == reloc::MIPS_26 => places.get(&n).copied().unwrap_or(known[n].at),
                Some(&n) => known[n].at,
                None => gp.context("the place of the small data is not known")?,
            };
            let value = of.wrapping_add(r.more);
            let place = start + r.at as usize;
            let has = word(&rom, place, big)?;
            let new = match r.kind {
                reloc::MIPS_32 => value,
                reloc::MIPS_26 => has & 0xfc00_0000 | value >> 2 & 0x3ff_ffff,
                reloc::MIPS_HI16 => with_half(has, high(value)),
                _ => with_half(has, value),
            };
            put(&mut rom, place, new, big);
        }
    }
    if let Some(cic) = header.cic {
        let (first, second) = checksums(&rom, cic).with_context(|| format!("the checksum of a ROM of the CIC {}", cic.name()))?;
        put(&mut rom, 0x10, first, big);
        put(&mut rom, 0x14, second, big);
    }
    Ok(Built {
        rom,
        c: ours.iter().map(|&n| known[n].name.clone()).collect(),
        stay,
        functions: known.len(),
        bytes: ours.iter().map(|&n| known[n].size).sum(),
        of: known.iter().map(|f| f.size).sum(),
        moved,
    })
}

/// The two sums the boot code of a CIC works out over the program it copies, which the header
/// says: with another it does not start the program.
pub(crate) fn checksums(rom: &[u8], cic: Cic) -> Result<(u32, u32)> {
    let seed: u32 = match cic {
        Cic::Cic6101 | Cic::Cic6102 | Cic::Cic7102 => 0xf8ca_4ddc,
        Cic::Cic6103 => 0xa388_6759,
        Cic::Cic6105 => 0xdf26_f436,
        Cic::Cic6106 => 0x1fea_617a,
        Cic::Cic8303 => bail!("the 64DD's is not known"),
    };
    let at = |place: usize| rom.get(place..).and_then(|b| b.first_chunk::<4>()).map_or(0, |w| u32::from_be_bytes(*w));
    let (mut t1, mut t2, mut t3, mut t4, mut t5, mut t6) = (seed, seed, seed, seed, seed, seed);
    for place in (PROGRAM_OFFSET..PROGRAM_OFFSET + PROGRAM_SIZE).step_by(4) {
        let d = at(place);
        let (sum, carry) = t6.overflowing_add(d);
        t4 = t4.wrapping_add(u32::from(carry));
        t6 = sum;
        t3 ^= d;
        let turned = d.rotate_left(d & 31);
        t5 = t5.wrapping_add(turned);
        t2 ^= if t2 > d { turned } else { t6 ^ d };
        // The 6105's takes a word of its own boot code into each round.
        let with = if cic == Cic::Cic6105 { at(0x40 + 0x710 + (place & 0xff)) } else { t5 };
        t1 = t1.wrapping_add(with ^ d);
    }
    Ok(match cic {
        Cic::Cic6103 => ((t6 ^ t4).wrapping_add(t3), (t5 ^ t2).wrapping_add(t1)),
        Cic::Cic6106 => (t6.wrapping_mul(t4).wrapping_add(t3), t5.wrapping_mul(t2).wrapping_add(t1)),
        _ => (t6 ^ t4 ^ t3, t5 ^ t2 ^ t1),
    })
}
