//! What an export has of its title's source: the C of the BIOS and of the program for the
//! console's own compiler, what the PC program is built from, the scripts that build each, and a
//! page that says how much of it all is C.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use ra_asm_pe::Image;

/// The folder an export has it in, and the page beside the program.
pub(crate) const SOURCE: &str = "source";
pub(crate) const REPORT: &str = "report.html";

const BUILD: &str = include_str!("source/build.py");
const PACK: &str = include_str!("source/pack.py");
const PAGE: &str = include_str!("source/report.html");
/// What is known of the BIOS, for a ROM that has the functions it names.
const KNOWN: &str = include_str!("refine/psx_bios.known");

/// A BIOS or a program whose C goes with the export.
struct Title {
    image: Image,
    path: PathBuf,
    /// Its name for a person, and its folder.
    name: String,
    folder: &'static str,
}

/// A function on the page: name, address, size, state, why, and the size of its C.
pub(crate) type Row = (String, u64, u64, u8, &'static str, u64);

pub(crate) const USED: u8 = 0;
pub(crate) const UNUSED: u8 = 1;
pub(crate) const KEPT: u8 = 2;

/// Writes the source of `titles` (discs, programs, ROMs) and of the port's program into `out`, and
/// the page. `entries` are the functions the port's runs found.
pub(crate) fn write(titles: &[PathBuf], entries: &[u64], port: &Path, out: &Path) -> Result<()> {
    let second = |path: &PathBuf| crate::ps2::rom(path).is_some() || crate::ps2::is_disc(path);
    if titles.iter().any(second) {
        ensure!(titles.iter().all(second), "an export has the source of one console's programs");
        return crate::ps2_c::source(titles, port, out);
    }
    let titles = titles.iter().map(|path| title(path)).collect::<Result<Vec<_>>>()?;
    for (n, title) in titles.iter().enumerate() {
        let twice = titles[..n].iter().any(|other| other.folder == title.folder);
        ensure!(!twice, "{} is a second {}: an export has the source of one", title.path.display(), title.folder);
    }
    let source = out.join(SOURCE);
    if source.is_dir() {
        std::fs::remove_dir_all(&source).with_context(|| format!("cannot replace {}", source.display()))?;
    }
    std::fs::create_dir_all(&source).with_context(|| format!("cannot create {}", source.display()))?;
    std::fs::write(source.join("build.py"), BUILD)?;
    std::fs::write(source.join("pack.py"), PACK)?;
    let parts = std::thread::scope(|scope| {
        let parts: Vec<_> = titles.iter().map(|title| scope.spawn(|| part(title, entries, &source))).collect();
        parts.into_iter().map(|part| part.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect::<Result<Vec<_>>>()
    })?;
    program(port, &source.join("pc"))?;
    let name = port.file_stem().unwrap_or_default().to_string_lossy();
    std::fs::write(source.join("README.txt"), readme(&titles, &name).replace('\n', "\r\n"))?;
    let parts: Vec<Part> = titles
        .iter()
        .zip(parts)
        .map(|(title, (rows, built))| Part { name: title.name.clone(), rows, built, bios: title.folder == "bios" })
        .collect();
    std::fs::write(out.join(REPORT), page(&name, &parts))?;
    Ok(())
}

fn title(path: &Path) -> Result<Title> {
    let image = crate::load(path, &[])?;
    let game = image.psx.is_some();
    let name = if !game {
        "BIOS".to_owned()
    } else if crate::disc_boot::is_disc(path) {
        format!("Game ({})", crate::disc_boot::boot_exe(path)?.0.trim_start_matches(['\\', '/']))
    } else {
        "Program".to_owned()
    };
    Ok(Title { image, path: path.to_owned(), name, folder: if game { "game" } else { "bios" } })
}

/// Writes the C of one, builds it if this machine can, and gives what became of its functions,
/// with whether it was built.
fn part(title: &Title, entries: &[u64], source: &Path) -> Result<(Vec<Row>, bool)> {
    let folder = source.join(title.folder);
    let c = folder.join("c");
    let bios = title.folder == "bios";
    eprintln!("ra: writing the C of the {}", title.folder);
    let original = if bios {
        // The ROM's C is written in two steps where its functions are known.
        let plain = folder.join("plain");
        crate::real_c::decompile(&title.image, &plain, &[])?;
        if crate::refine::known(KNOWN, &std::fs::read_to_string(plain.join("functions.txt"))?)? {
            crate::refine::refine(&crate::refine::Options {
                from: plain.clone(),
                out: c.clone(),
                known: Some(KNOWN.to_owned()),
                levels: None,
                image: Some(title.path.clone()),
            })?;
            std::fs::remove_dir_all(&plain)?;
        } else {
            std::fs::rename(&plain, &c)?;
        }
        let original = folder.join("original.bin");
        std::fs::write(&original, title.image.file())?;
        original
    } else {
        crate::real_c::decompile(&title.image, &c, entries)?;
        let original = folder.join("original.exe");
        std::fs::rename(c.join("program.exe"), &original)?;
        original
    };

    // Built out of the way: what it leaves is no source.
    let built = std::env::temp_dir().join(format!("ras-source-{}-{}", std::process::id(), title.folder));
    std::fs::create_dir_all(&built)?;
    let file = built.join("built.bin");
    let ran = Command::new("python").arg("-B").args([&source.join("build.py"), &original, &c, &file]).stdin(Stdio::null()).output();
    let failed = match &ran {
        Ok(ran) if ran.status.success() => None,
        Ok(ran) => Some(String::from_utf8_lossy(&ran.stderr).trim().to_owned()),
        Err(e) => Some(format!("python: {e}")),
    };
    let state = match failed {
        None => Some(std::fs::read_to_string(file.with_extension("state"))?),
        Some(why) => {
            eprintln!("warning: the C of the {} was not built here, so the report cannot say what of it is used: {why}", title.folder);
            None
        }
    };
    std::fs::remove_dir_all(&built).ok();
    let list = std::fs::read_to_string(c.join("functions.txt"))?;
    Ok((rows(&list, state.as_deref()), state.is_some()))
}

/// What became of each function of `functions.txt`, by the build's own list of the C's.
pub(crate) fn rows(list: &str, state: Option<&str>) -> Vec<Row> {
    let built: HashMap<&str, (u64, &str)> = state
        .unwrap_or("")
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            Some((words.next()?, (words.next()?.parse().ok()?, words.next()?)))
        })
        .collect();
    list.lines()
        .filter_map(|line| {
            let words: Vec<&str> = line.splitn(6, ' ').collect();
            let at = u64::from_str_radix(words.first()?.trim_start_matches("0x"), 16).ok()?;
            let (size, name) = (words.get(1)?.parse().ok()?, (*words.get(2)?).to_owned());
            let (state, why, c) = match (words.get(5), built.get(name.as_str())) {
                (_, Some((c, "used"))) => (USED, "", *c),
                (_, Some((c, "read"))) => (UNUSED, "Programs read or change its original code", *c),
                (_, Some((c, _))) => (UNUSED, "No room for it in the image", *c),
                (Some(why), None) => (KEPT, reason(why), 0),
                (None, None) if state.is_none() => (USED, "", 0),
                (None, None) => (KEPT, "Not in the C", 0),
            };
            Some((name, at, size, state, why, c))
        })
        .collect()
}

/// Why a function is kept, in few words for many reasons.
fn reason(why: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|word| why.contains(word));
    if has(&["the BIOS", "ra_bios_"]) {
        "Only calls a BIOS function by number"
    } else if has(&["jump"]) {
        "Jumps to a calculated place"
    } else if has(&["sets gp"]) {
        "Sets the global pointer"
    } else if has(&["caller", "after a call", "gives v1"]) {
        "Passes values in registers C has no say over"
    } else {
        "Works on the processor or the stack itself, or cannot be told in C yet"
    }
}

/// Copies what the port's program is built from.
fn program(port: &Path, out: &Path) -> Result<()> {
    let from = port.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(out)?;
    for entry in std::fs::read_dir(from).with_context(|| format!("cannot read {}", from.display()))? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let ours = ["port.c", "image.bin", "tables.bin", "build.cmd", "kernel.h", "kernel.c", "rom.c", "shell.c"];
        if name.ends_with(".ll") || name.starts_with(crate::port::LIBRARY) || ours.contains(&name.as_str()) {
            std::fs::copy(&path, out.join(&name)).with_context(|| format!("cannot copy {}", path.display()))?;
        }
    }
    Ok(())
}

fn readme(titles: &[Title], name: &str) -> String {
    let mut out = "Run each command in this folder.\n".to_owned();
    for Title { folder, .. } in titles {
        let (what, end) = if *folder == "bios" { ("BIOS", "bin") } else { ("program", "exe") };
        out += &format!(
            "\nThe {what} as C is in {folder}\\c. Build it back for the PlayStation:\n\n    \
             mkdir {folder}\\built\n    \
             python build.py {folder}\\original.{end} {folder}\\c {folder}\\built\\{folder}.{end}\n"
        );
    }
    out += &format!(
        "\nThat needs Python and PSn00bSDK in /opt/psn00bsdk, on Windows in WSL (build.py says how to\n\
         name another place). What is not C yet stays the original's own code: functions.txt lists\n\
         every function, with why it is kept if it is.\n\
         \n\
         {name}.exe is built from what is in pc, the recompiler's output for the original BIOS and\n\
         program. With clang on the PATH:\n\n    \
         cd pc\n    \
         .\\build.cmd\n\
         \n\
         A change to the C reaches the PC program through the recompiler: `ras disc` puts a rebuilt\n\
         program on a copy of its disc, and `ras port` recompiles that with a rebuilt BIOS.\n"
    );
    out
}

/// A program on the page.
pub(crate) struct Part {
    pub name: String,
    pub rows: Vec<Row>,
    /// Whether it was built, which says what of the C is used.
    pub built: bool,
    /// Whether it is the first console's BIOS, whose three parts are shown too.
    pub bios: bool,
}

pub(crate) fn page(name: &str, parts: &[Part]) -> String {
    let built = parts.iter().all(|part| part.built);
    // With one not built, what is used is not told of the other either: C is C.
    let shown = |row: &Row| if built || row.3 != UNUSED { row.clone() } else { (row.0.clone(), row.1, row.2, USED, "", row.5) };
    let parts: Vec<(&Part, Vec<Row>)> = parts.iter().map(|part| (part, part.rows.iter().map(shown).collect())).collect();
    let tally = |rows: &mut dyn Iterator<Item = &Row>| {
        let (mut functions, mut bytes) = ([0u64; 3], [0u64; 3]);
        for row in rows {
            functions[usize::from(row.3)] += 1;
            bytes[usize::from(row.3)] += row.2;
        }
        serde_json::json!({ "n": functions, "b": bytes })
    };
    let mut groups: Vec<_> = parts.iter().map(|(part, rows)| (part.name.clone(), tally(&mut rows.iter()))).collect();
    for (whole, rows) in parts.iter().filter(|(part, _)| part.bios) {
        for (part, places) in [("kernel", 0..0x8001_0000), ("ROM", 0xa000_0000..u64::MAX), ("menu", 0x8001_0000..0xa000_0000)] {
            groups.push((format!("{}: {part}", whole.name), tally(&mut rows.iter().filter(|row| places.contains(&row.1)))));
        }
    }
    let rows: Vec<_> = parts
        .iter()
        .flat_map(|(part, rows)| rows.iter().map(|(name, at, size, state, why, c)| (&part.name, name, at, size, state, why, c)))
        .collect();
    let data = serde_json::json!({
        "name": name,
        "built": built,
        "titles": parts.len(),
        "groups": groups,
        "all": tally(&mut parts.iter().flat_map(|(_, rows)| rows)),
        "rows": rows,
    });
    PAGE.replace("/*DATA*/", &data.to_string().replace("</", "<\\/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_has_what_the_build_did_with_each_function() {
        let list = "0x80010000 16 one 0 1\n0x80010010 32 two 1 1\n0x80010030 8 three 0 0 it calls the BIOS: A0(3Fh)\n\
                    0x80010038 64 four ? 1 it sets gp\n";
        let states = |state| rows(list, state).into_iter().map(|row| (row.3, row.5)).collect::<Vec<_>>();
        // A function the C has is C whatever its line says after its name.
        assert_eq!(states(Some("one 12 used\ntwo 40 room\nthree 8 used\n")), [(USED, 12), (UNUSED, 40), (USED, 8), (KEPT, 0)]);
        // Without a build only what is C is known.
        assert_eq!(states(None).iter().map(|row| row.0).collect::<Vec<_>>(), [USED, USED, KEPT, KEPT]);
    }
}
