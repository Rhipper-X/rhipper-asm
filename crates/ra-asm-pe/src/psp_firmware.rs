//! The firmware of a `PlayStation Portable`, as the folder of modules its flash holds: `kd` the
//! kernel's, `vsh` the menu's. One loader reads every revision. What a console starts depends on
//! its revision, its model and what it starts for, and a list in `kd` says it: a text file for
//! each purpose in the first revisions (`pspbtcnf.txt`, `pspbtcnf_game.txt`), a table for each
//! model in the later ones (`pspbtcnf.bin`, `pspbtcnf_02g.bin`), whose modules have a bit for each
//! purpose they start for.
//!
//! The modules must be plain ELF files: a flash keeps them encrypted, which nothing here undoes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_format::Reader;
use ra_asm_format::elf::{Prx, psp, reloc};

use crate::image::Image;

/// Where the kernel's first module goes: the start of RAM, through the kernel's mirror of it.
pub const KERNEL_ADDRESS: u64 = 0x8800_0000;
/// Every module starts at a multiple of this, the memory manager's unit.
const BLOCK: u64 = 0x100;
const VERSION: &str = "vsh/etc/version.txt";

/// Which revision a firmware is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Revision {
    /// As the console shows it: `6.61`.
    pub name: String,
    /// As its programs compare it: `0x06060110`.
    pub number: u32,
}

impl Revision {
    /// Reads `vsh/etc/version.txt`: a `release:` line and a `system:` line that ends in the number.
    pub fn parse(text: &str) -> Result<Self> {
        let line = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key));
        let name = line("release:").context("the version file has no release line")?.trim_end_matches(':').to_owned();
        let system = line("system:").context("the version file has no system line")?;
        let number = system.rsplit("0x").next().unwrap_or_default().trim_end_matches(':');
        let number = u32::from_str_radix(number, 16).with_context(|| format!("the version file's system line has no number: {system}"))?;
        Ok(Self { name, number })
    }
}

/// What a console starts for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Menu,
    Game,
    Updater,
    /// A program of the first `PlayStation`.
    Classic,
}

impl Purpose {
    pub const ALL: [Self; 4] = [Self::Menu, Self::Game, Self::Updater, Self::Classic];

    pub fn name(self) -> &'static str {
        match self {
            Self::Menu => "menu",
            Self::Game => "game",
            Self::Updater => "updater",
            Self::Classic => "classic",
        }
    }

    /// The bit of a table's modules that start for it.
    fn bit(self) -> u32 {
        match self {
            Self::Menu => 1,
            Self::Game => 2,
            Self::Updater => 4,
            Self::Classic => 8,
        }
    }

    /// The text list of a first revision.
    fn text_file(self) -> Option<&'static str> {
        match self {
            Self::Menu => Some("kd/pspbtcnf.txt"),
            Self::Game => Some("kd/pspbtcnf_game.txt"),
            Self::Updater => Some("kd/pspbtcnf_updater.txt"),
            Self::Classic => None,
        }
    }
}

/// One module of a start-up list, by its place in the flash: `/kd/sysmem.prx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    /// It goes to user RAM, not the kernel's.
    pub user: bool,
}

/// A text list: a path a line, `%` before one that goes to user RAM, `%%` before the program the
/// console ends up in. The one name of no file marks where a program's own modules go.
fn text_list(text: &str) -> Vec<Entry> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.contains("/dummy_anchor_"))
        .map(|l| Entry { path: l.trim_start_matches('%').to_owned(), user: l.starts_with('%') })
        .collect()
}

/// Whether the table has anything for `purpose`, and the modules it starts then.
fn table_list(bytes: &[u8], purpose: Purpose) -> Result<Option<Vec<Entry>>> {
    const MAGIC: u32 = 0x0f80_3001;
    const RECORD: usize = 32;
    /// The module is a file; without it the entry only marks where a program's own ones go.
    const FILE: u32 = 0x8000_0000;
    const KERNEL: u32 = 0x0001_0000;
    let r = Reader::new(bytes);
    let word = |at: usize| r.u32(at, "the start-up table");
    ensure!(word(0)? == MAGIC, "the start-up table starts with {:#x}, not {MAGIC:#x}", word(0)?);
    let (purposes, purpose_count) = (word(0x10)? as usize, word(0x14)? as usize);
    let (modules, module_count) = (word(0x20)? as usize, word(0x24)? as usize);
    let (names, names_end) = (word(0x30)? as usize, word(0x34)? as usize);
    ensure!(purpose_count <= 32 && module_count <= 1024, "the start-up table has {purpose_count} purposes and {module_count} modules");
    let names = bytes.get(names..names_end).context("the start-up table's names go past its end")?;
    let mut known = false;
    for i in 0..purpose_count {
        known |= word(purposes.saturating_add(i * RECORD + 4))? == purpose.bit();
    }
    if !known {
        return Ok(None);
    }
    let mut list = Vec::new();
    for i in 0..module_count {
        let at = modules.saturating_add(i * RECORD);
        let (name, flags) = (word(at)? as usize, word(at.saturating_add(8))?);
        if flags & FILE == 0 || flags & purpose.bit() == 0 {
            continue;
        }
        let name = names.get(name..).and_then(|n| n.split(|&b| b == 0).next());
        let name = name.with_context(|| format!("the start-up table's module {i} has no name"))?;
        list.push(Entry { path: String::from_utf8_lossy(name).into_owned(), user: flags & KERNEL == 0 });
    }
    Ok(Some(list))
}

/// How a module reaches what another exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// A jump to its address.
    Jump(u64),
    /// A system call, from user code to the kernel's function at the address. The kernel hands
    /// out the numbers as it starts.
    Call(u64),
    /// The variable at the address, which the code names itself.
    Data(u64),
}

/// One function or variable a module imports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The module that imports it, by its index.
    pub module: usize,
    pub library: String,
    pub nid: u32,
    /// The places it is bound at: the stub a function's calls go through, or every use of a
    /// variable with its relocation's kind.
    pub places: Vec<(u32, u64)>,
    /// `None` when no module loaded exports it.
    pub target: Option<Target>,
    /// The module runs without it.
    pub weak: bool,
}

/// Every import of `modules` with the export it reaches, by library and number; `true` marks a
/// module in user RAM.
fn link(modules: &[(bool, &Prx)]) -> Vec<Link> {
    const WEAK_IMPORT: u16 = 0x0008;
    let mut exports: HashMap<(&str, u32), (bool, u64)> = HashMap::new();
    let mut data: HashMap<(&str, u32), u64> = HashMap::new();
    for &(user, prx) in modules {
        for library in prx.exports.iter().filter(|l| l.name != "syslib") {
            for f in &library.functions {
                exports.entry((&library.name, f.nid)).or_insert((user, f.address));
            }
            for v in &library.variables {
                data.entry((&library.name, v.nid)).or_insert(v.address);
            }
        }
    }
    let mut links = Vec::new();
    for (module, &(user, prx)) in modules.iter().enumerate() {
        for library in &prx.imports {
            for f in &library.functions {
                let target = exports
                    .get(&(library.name.as_str(), f.nid))
                    .map(|&(there, address)| if user && !there { Target::Call(address) } else { Target::Jump(address) });
                let weak = library.attributes & WEAK_IMPORT != 0;
                links.push(Link { module, library: library.name.clone(), nid: f.nid, places: vec![(0, f.address)], target, weak });
            }
        }
        for v in &prx.variables {
            let target = data.get(&(v.library.as_str(), v.nid)).copied().map(Target::Data);
            let weak = v.attributes & WEAK_IMPORT != 0;
            links.push(Link { module, library: v.library.clone(), nid: v.nid, places: v.uses.clone(), target, weak });
        }
    }
    links
}

/// Adds the address `at` of a variable of another module's to the places of `image` that name it,
/// each with its relocation's kind.
pub fn bind_variable(image: &mut Image, places: &[(u32, u64)], at: u32) -> Result<()> {
    let low_of = |image: &Image, place: u64| Ok::<_, anyhow::Error>(i32::from(image.u32(place)? as u16 as i16));
    // Every word is made from the words the file has, a high half reading a low one.
    let mut words = Vec::with_capacity(places.len());
    for (i, &(kind, place)) in places.iter().enumerate() {
        let word = image.u32(place)?;
        let word = match kind {
            reloc::MIPS_32 => word.wrapping_add(at),
            reloc::MIPS_LO16 => (word & 0xffff_0000) | (word.wrapping_add(at) & 0xffff),
            reloc::MIPS_HI16 => {
                // The low half after it, else the last one before: the compiler moves them.
                let is_low = |p: &&(u32, u64)| p.0 == reloc::MIPS_LO16;
                let low = places[i..].iter().find(is_low).or_else(|| places[..i].iter().rev().find(is_low));
                let low = low.map_or(Ok(0), |&(_, p)| low_of(image, p))?;
                let address = (word << 16).wrapping_add_signed(low).wrapping_add(at);
                (word & 0xffff_0000) | (address.wrapping_add(0x8000) >> 16)
            }
            kind => bail!("a use of a variable of kind {kind} at {place:#x}, which the loader does not know"),
        };
        words.push((place, word));
    }
    for (place, word) in words {
        image.write(place, &word.to_le_bytes())?;
    }
    Ok(())
}

/// Binds an import in the module that has it. A system call has no number yet.
fn bind(image: &mut Image, link: &Link) -> Result<()> {
    match link.target {
        Some(Target::Jump(to)) => {
            for &(_, stub) in &link.places {
                // The two words of a stub: a jump, and nothing in its delay slot.
                image.write(stub, &(0x0800_0000 | ((to as u32) >> 2 & 0x03ff_ffff)).to_le_bytes())?;
                image.write(stub + 4, &[0; 4])?;
            }
        }
        Some(Target::Data(at)) => bind_variable(image, &link.places, at as u32)?,
        Some(Target::Call(_)) | None => {}
    }
    Ok(())
}

/// A module of a started firmware, at its address.
#[derive(Debug)]
pub struct Module {
    pub path: String,
    pub user: bool,
    pub image: Image,
    /// Where it starts and where the memory it needs ends.
    pub range: (u64, u64),
}

impl Module {
    pub fn prx(&self) -> Option<&Prx> {
        self.image.elf.as_ref()?.prx.as_ref()
    }
}

/// The modules a console starts, loaded and bound to each other.
#[derive(Debug)]
pub struct System {
    pub modules: Vec<Module>,
    pub links: Vec<Link>,
    /// The list's modules the folder has no file for.
    pub missing: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Firmware {
    pub root: PathBuf,
    pub revision: Revision,
}

impl Firmware {
    /// The firmware in `folder`: the flash's root, or what holds it as `F0` or `flash0`. `None`
    /// for a folder that has none.
    pub fn open(folder: &Path) -> Result<Option<Self>> {
        let roots = [folder.to_owned(), folder.join("F0"), folder.join("flash0")];
        let Some(root) = roots.into_iter().find(|r| r.join("kd").is_dir() && r.join(VERSION).is_file()) else { return Ok(None) };
        let path = root.join(VERSION);
        let text = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let revision = Revision::parse(&String::from_utf8_lossy(&text)).with_context(|| path.display().to_string())?;
        Ok(Some(Self { root, revision }))
    }

    /// Where a file of the flash is.
    fn file(&self, path: &str) -> Result<PathBuf> {
        let path = path.trim_start_matches('/');
        ensure!(!path.contains(['\\', ':']) && path.split('/').all(|p| p != ".."), "{path} is no path of the flash");
        Ok(self.root.join(path))
    }

    /// The table of the start-up lists for the console's `model`, from 1 for the first.
    fn table(&self, model: u8) -> PathBuf {
        let name = if model == 1 { "kd/pspbtcnf.bin".to_owned() } else { format!("kd/pspbtcnf_{model:02}g.bin") };
        self.root.join(name)
    }

    /// The models the firmware has a list for. A first revision knows only the first.
    pub fn models(&self) -> Vec<u8> {
        let models: Vec<u8> = (1..=99).filter(|&m| self.table(m).is_file()).collect();
        if models.is_empty() { vec![1] } else { models }
    }

    /// What the console starts, in order; `None` when the firmware does not start for `purpose`.
    pub fn start_up(&self, model: u8, purpose: Purpose) -> Result<Option<Vec<Entry>>> {
        let table = self.table(model);
        if table.is_file() {
            let bytes = std::fs::read(&table).with_context(|| format!("cannot read {}", table.display()))?;
            return table_list(&bytes, purpose).with_context(|| table.display().to_string());
        }
        if model != 1 {
            bail!("firmware {} has no start-up list for model {model}", self.revision.name);
        }
        let Some(path) = purpose.text_file().map(|f| self.root.join(f)).filter(|p| p.is_file()) else { return Ok(None) };
        let text = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        Ok(Some(text_list(&String::from_utf8_lossy(&text))))
    }

    /// Loads what the console starts: the kernel's modules one after the other from the start of
    /// RAM, the others from the start of user RAM, and every import bound to its export. The
    /// console's own loader may leave gaps this one does not.
    pub fn load(&self, model: u8, purpose: Purpose) -> Result<Option<System>> {
        let Some(list) = self.start_up(model, purpose)? else { return Ok(None) };
        let (mut modules, mut missing) = (Vec::new(), Vec::new());
        let (mut kernel, mut user) = (KERNEL_ADDRESS, psp::LOAD_ADDRESS);
        for entry in list {
            let path = self.file(&entry.path)?;
            if !path.is_file() {
                missing.push(entry.path);
                continue;
            }
            let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            if bytes.starts_with(b"~PSP") || bytes.starts_with(b"~SCE") {
                bail!("{} is encrypted, as the flash keeps it: the loader reads decrypted modules", path.display());
            }
            let next = if entry.user { &mut user } else { &mut kernel };
            let start = *next;
            let mut image = Image::psp_module(bytes, start).with_context(|| path.display().to_string())?;
            image.path = Some(path);
            let elf = image.elf.as_ref().filter(|e| e.prx.is_some());
            let elf = elf.with_context(|| format!("{} is no module of the console's", entry.path))?;
            let end = elf.segments.iter().filter(|s| s.is_load()).map(|s| s.vaddr.saturating_add(s.memsz)).max().unwrap_or(start);
            *next = end.next_multiple_of(BLOCK);
            modules.push(Module { path: entry.path, user: entry.user, image, range: (start, end) });
        }
        let links = link(&modules.iter().filter_map(|m| Some((m.user, m.prx()?))).collect::<Vec<_>>());
        for l in &links {
            let module = &mut modules[l.module];
            bind(&mut module.image, l).with_context(|| format!("{}: {} {:#010x}", module.path, l.library, l.nid))?;
        }
        Ok(Some(System { modules, links, missing }))
    }
}

#[cfg(test)]
mod tests {
    use ra_asm_format::elf::{PspEntry, PspLibrary, PspVariable};

    use super::*;

    #[test]
    fn a_version_file_names_the_revision() {
        let text = "release:6.61:\r\nbuild:1,0,3,1,0:builder@host\r\nsystem:58401@release_661,0x06060110:\r\nvsh:p1@r:\r\n";
        assert_eq!(Revision::parse(text).unwrap(), Revision { name: "6.61".into(), number: 0x0606_0110 });
        assert!(Revision::parse("release:1.50:\n").is_err());
        assert!(Revision::parse("release:1.50:\nsystem:none:\n").is_err());
    }

    #[test]
    fn a_text_list_marks_the_user_modules() {
        let list = text_list("/kd/a.prx\r\n\r\n#a remark\n%/kd/b.prx\n%%/vsh/module/c.prx\n");
        let entry = |path: &str, user| Entry { path: path.into(), user };
        assert_eq!(list, [entry("/kd/a.prx", false), entry("/kd/b.prx", true), entry("/vsh/module/c.prx", true)]);
    }

    #[test]
    fn a_table_lists_what_starts_for_a_purpose() {
        let names = b"/kd/a.prx\0/kd/b.prx\0/c.prx\0";
        let mut table = vec![0u8; 0x40 + 2 * 32 + 4 * 32];
        let names_at = table.len() as u32;
        let mut put = |at: usize, v: u32| table[at..at + 4].copy_from_slice(&v.to_le_bytes());
        let header = [(0, 0x0f80_3001), (0x10, 0x40), (0x14, 2), (0x20, 0x80), (0x24, 4), (0x30, names_at)];
        header.into_iter().for_each(|(at, v)| put(at, v));
        put(0x34, names_at + names.len() as u32);
        put(0x44, 1);
        put(0x64, 2);
        // for both, for the menu, a mark with no file, and a user one for the game
        for (i, (name, flags)) in [(0, 0x8001_0003), (10, 0x8001_0001), (0, 0x0004_0003), (20, 0x8002_0002)].into_iter().enumerate() {
            put(0x80 + 32 * i, name);
            put(0x80 + 32 * i + 8, flags);
        }
        table.extend_from_slice(names);
        let paths = |purpose| {
            let list = table_list(&table, purpose).unwrap()?;
            Some(list.into_iter().map(|e| (e.path, e.user)).collect::<Vec<_>>())
        };
        assert_eq!(paths(Purpose::Menu).unwrap(), [("/kd/a.prx".into(), false), ("/kd/b.prx".into(), false)]);
        assert_eq!(paths(Purpose::Game).unwrap(), [("/kd/a.prx".into(), false), ("/c.prx".into(), true)]);
        assert_eq!(paths(Purpose::Classic), None);
        assert!(table_list(&table[..0xa0], Purpose::Menu).is_err(), "a table cut short");
    }

    #[test]
    fn an_import_reaches_the_export_of_its_library_and_number() {
        let library = |name: &str, attributes, entries: &[(u32, u64)]| PspLibrary {
            name: name.into(),
            version: 0,
            attributes,
            functions: entries.iter().map(|&(nid, address)| PspEntry { nid, address }).collect(),
            variables: Vec::new(),
        };
        let module = |exports, imports| Prx {
            load: 0,
            name: String::new(),
            attributes: 0,
            version: (1, 0),
            gp: 0,
            exports,
            imports,
            variables: Vec::new(),
            relocations: Vec::new(),
        };
        let mut kernel = module(vec![library("syslib", 0x8000, &[(9, 0x90)]), library("A", 0, &[(1, 0x100), (2, 0x200)])], Vec::new());
        kernel.exports[1].variables.push(PspEntry { nid: 2, address: 0x300 });
        let user = module(Vec::new(), vec![library("A", 0, &[(2, 0x10), (3, 0x18)]), library("B", 8, &[(1, 0x20)])]);
        let mut twin = module(Vec::new(), vec![library("A", 0, &[(1, 0x30)]), library("syslib", 0, &[(9, 0x38)])]);
        let variable = |nid| PspVariable { library: "A".into(), attributes: 0, nid, entry: 0, list: 0, uses: vec![(reloc::MIPS_32, 0x40)] };
        twin.variables = vec![variable(2), variable(1)];
        let links = link(&[(false, &kernel), (true, &user), (false, &twin)]);
        let found: Vec<_> = links.iter().map(|l| (l.module, l.places[0].1, l.target, l.weak)).collect();
        let expected = [
            (1, 0x10, Some(Target::Call(0x200)), false),
            (1, 0x18, None, false),
            (1, 0x20, None, true),
            (2, 0x30, Some(Target::Jump(0x100)), false),
            (2, 0x38, None, false),
            (2, 0x40, Some(Target::Data(0x300)), false),
            // a function of that number is no variable
            (2, 0x40, None, false),
        ];
        assert_eq!(found, expected);
    }

    #[test]
    fn a_module_is_bound_where_the_kernel_puts_it() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/psp/hello.prx");
        let start = KERNEL_ADDRESS + 0x1_4700;
        let mut image = Image::psp_module(std::fs::read(path).unwrap(), start).unwrap();
        assert_eq!(image.entry_point(), Some(start + 0x150));
        let prx = image.elf.as_ref().unwrap().prx.as_ref().unwrap();
        assert_eq!((prx.load, prx.gp), (start, start + 0x2_7ba0));
        assert!(!image.warnings.iter().any(|w| w.contains("PRX")), "{:?}", image.warnings);

        let words = |image: &Image| [0, 4, 8, 12].map(|o| image.u32(start + o).unwrap());
        let write = |image: &mut Image, words: [u32; 4]| {
            words.iter().zip(0u64..).for_each(|(w, i)| image.write(start + 4 * i, &w.to_le_bytes()).unwrap());
        };
        let link = |target, places| Link { module: 0, library: "A".into(), nid: 1, places, target: Some(target), weak: false };
        // A low half that carries, one the compiler moved in front of its high half, and a word.
        write(&mut image, [0x2442_0008, 0x3c02_0000, 0x3c03_0000, 0x10]);
        let uses =
            vec![(reloc::MIPS_LO16, start), (reloc::MIPS_HI16, start + 4), (reloc::MIPS_HI16, start + 8), (reloc::MIPS_32, start + 12)];
        bind(&mut image, &link(Target::Data(0x8801_7ffc), uses)).unwrap();
        assert_eq!(words(&image), [0x2442_8004, 0x3c02_8802, 0x3c03_8802, 0x8801_800c]);
        bind(&mut image, &link(Target::Jump(0x8800_1234), vec![(0, start)])).unwrap();
        assert_eq!(words(&image)[..2], [0x0a00_048d, 0]);
    }
}
