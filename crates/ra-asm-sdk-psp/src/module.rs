//! What a program carries so the loader can link it: the module information, the table of what
//! it exports, the table of what it imports, and a stub of code for each imported function.
//!
//! The records are built here as bytes, with no allocator: [`Module::sizes`] says how big each
//! section is, the linker gives each an address, and [`Module::write`] fills one in. Every word
//! that holds an address is reported as it is written, with the [`Target`] it points into, so a
//! relocatable module gets a relocation for each.
//!
//! The sections, by the names the console's object files give them:
//!
//! - `.sceStub.text`: eight bytes of code for each imported function, library after library in
//!   the order of the imports. As linked, each is [`STUB`]: a return and nothing. The loader
//!   writes the real call over it: [`stub_syscall`] for a user program, [`stub_jump`] for a
//!   kernel module.
//! - `.lib.ent`: an [`ExportEntry`] for each library the module exports.
//! - `.lib.stub`: an [`ImportEntry`] for each library it imports from.
//! - `.rodata.sceModuleInfo`: the [`ModuleInfo`], which points at the two tables.
//! - `.rodata.sceResident`: each export's ids and addresses, then the libraries' names.
//! - `.rodata.sceNid`: the ids of the imported functions, in the order of the stubs.
//!
//! Imported variables are not built. A signed or encrypted module is another file format and is
//! not made here.

use crate::nid::nid;

/// The module attribute of a user program: none.
pub const MODULE_USER: u16 = 0;
/// The module attribute of a kernel-mode module.
pub const MODULE_KERNEL: u16 = 0x1000;

/// The attributes the export entry of a module's own names has.
pub const EXPORT_OWN: u16 = 0x8000;
/// The attributes an import entry of one of the kernel's libraries has in a user program.
pub const IMPORT_SYSTEM: u16 = 0x4009;
/// The attributes an import entry of a user-mode library has.
pub const IMPORT_USER: u16 = 0x0009;

/// The id of the function the loader calls to start a module.
pub const MODULE_START: u32 = nid("module_start");
/// The id of the function the loader calls to stop a module.
pub const MODULE_STOP: u32 = nid("module_stop");
/// The id of the variable that is the module information itself.
pub const MODULE_INFO: u32 = nid("module_info");
/// The id of the variable that holds the SDK version a module was built for.
pub const MODULE_SDK_VERSION: u32 = nid("module_sdk_version");

/// The instruction `jr $ra`.
pub const JR_RA: u32 = 0x03e0_0008;
/// The bytes of code an imported function has.
pub const STUB_SIZE: usize = 8;
/// A stub as it is linked: a return, and nothing in its delay slot.
pub const STUB: [u32; 2] = [JR_RA, 0];

/// A stub as the loader leaves it in a user program: a return with the system call in its
/// delay slot.
pub const fn stub_syscall(number: u32) -> [u32; 2] {
    [JR_RA, (number & 0xf_ffff) << 6 | 0x0c]
}

/// A stub as the loader leaves it in a kernel module: a jump to the function, and nothing in
/// its delay slot.
pub const fn stub_jump(target: u32) -> [u32; 2] {
    [0x0800_0000 | (target >> 2 & 0x03ff_ffff), 0]
}

/// Why a module's tables cannot be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The module's name is longer than the 27 bytes its field holds.
    NameTooLong,
    /// A library has more functions or variables than its entry's counts can say.
    TooMany,
    /// The bytes handed to fill are not the section's size.
    WrongSize,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Error::NameTooLong => "the module's name is longer than 27 bytes",
            Error::TooMany => "a library has more functions or variables than an entry can count",
            Error::WrongSize => "the buffer is not the size of the section",
        })
    }
}

impl core::error::Error for Error {}

/// The module information, `.rodata.sceModuleInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModuleInfo {
    /// [`MODULE_USER`] or [`MODULE_KERNEL`].
    pub attributes: u16,
    /// The version: the major part, then the minor.
    pub version: (u8, u8),
    /// The name, padded with zero bytes; the last byte is zero.
    pub name: [u8; 28],
    /// The value of `$gp` the module's code assumes.
    pub gp: u32,
    /// The export table's first byte and the byte after its last.
    pub ent_top: u32,
    pub ent_end: u32,
    /// The import table's first byte and the byte after its last.
    pub stub_top: u32,
    pub stub_end: u32,
}

impl ModuleInfo {
    /// The bytes of the record.
    pub const SIZE: usize = 52;
    /// The alignment its section has.
    pub const ALIGN: usize = 16;
    /// The offsets of its words that are addresses: `gp` and the four ends of the tables.
    pub const ADDRESSES: [usize; 5] = [32, 36, 40, 44, 48];

    /// The name as the record holds it.
    pub fn name(name: &str) -> Result<[u8; 28], Error> {
        if name.len() > 27 {
            return Err(Error::NameTooLong);
        }
        let mut out = [0; 28];
        out[..name.len()].copy_from_slice(name.as_bytes());
        Ok(out)
    }

    /// The record's bytes.
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[0..2].copy_from_slice(&self.attributes.to_le_bytes());
        out[2] = self.version.1;
        out[3] = self.version.0;
        out[4..32].copy_from_slice(&self.name);
        for (at, word) in Self::ADDRESSES.into_iter().zip([self.gp, self.ent_top, self.ent_end, self.stub_top, self.stub_end]) {
            out[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }
}

/// One library a module exports, in `.lib.ent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportEntry {
    /// The address of the library's name; zero for the module's own names.
    pub name: u32,
    pub version: u16,
    pub attributes: u16,
    /// How many variables and how many functions the library has.
    pub variables: u8,
    pub functions: u16,
    /// The address of its table: the ids of the functions, the ids of the variables, then an
    /// address for each in the same order.
    pub table: u32,
}

impl ExportEntry {
    /// The bytes of the record: four words.
    pub const SIZE: usize = 16;

    /// The record's bytes.
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[0..4].copy_from_slice(&self.name.to_le_bytes());
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.attributes.to_le_bytes());
        out[8] = (Self::SIZE / 4) as u8;
        out[9] = self.variables;
        out[10..12].copy_from_slice(&self.functions.to_le_bytes());
        out[12..16].copy_from_slice(&self.table.to_le_bytes());
        out
    }
}

/// One library a module imports functions from, in `.lib.stub`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportEntry {
    /// The address of the library's name.
    pub name: u32,
    pub version: u16,
    pub attributes: u16,
    /// How many functions are imported.
    pub functions: u16,
    /// The address of their ids.
    pub ids: u32,
    /// The address of their stubs, [`STUB_SIZE`] bytes each in the order of the ids.
    pub stubs: u32,
}

impl ImportEntry {
    /// The bytes of the record: five words.
    pub const SIZE: usize = 20;

    /// The record's bytes.
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut out = [0; Self::SIZE];
        out[0..4].copy_from_slice(&self.name.to_le_bytes());
        out[4..6].copy_from_slice(&self.version.to_le_bytes());
        out[6..8].copy_from_slice(&self.attributes.to_le_bytes());
        out[8] = (Self::SIZE / 4) as u8;
        out[10..12].copy_from_slice(&self.functions.to_le_bytes());
        out[12..16].copy_from_slice(&self.ids.to_le_bytes());
        out[16..20].copy_from_slice(&self.stubs.to_le_bytes());
        out
    }
}

/// The functions a module imports from one library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Import<'a> {
    pub library: &'a str,
    pub version: u16,
    /// [`IMPORT_SYSTEM`] or [`IMPORT_USER`].
    pub attributes: u16,
    /// The ids of the functions; stub `n` of the library is function `n`.
    pub ids: &'a [u32],
}

impl<'a> Import<'a> {
    /// Functions of one of the kernel's libraries, for a user program.
    pub const fn system(library: &'a str, ids: &'a [u32]) -> Self {
        Self { library, version: 0, attributes: IMPORT_SYSTEM, ids }
    }
}

/// The functions and variables a module exports as one library: each an id and an address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Export<'a> {
    /// The library's name; `None` for the module's own names, which the loader reads.
    pub library: Option<&'a str>,
    pub version: u16,
    pub attributes: u16,
    pub functions: &'a [(u32, u32)],
    pub variables: &'a [(u32, u32)],
}

impl<'a> Export<'a> {
    /// The module's own names: the functions the loader calls, and the module information.
    pub const fn own(functions: &'a [(u32, u32)], variables: &'a [(u32, u32)]) -> Self {
        Self { library: None, version: 0, attributes: EXPORT_OWN, functions, variables }
    }
}

/// One of the sections a module's tables are in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    /// `.sceStub.text`
    StubText,
    /// `.lib.ent`
    Ent,
    /// `.lib.stub`
    Stub,
    /// `.rodata.sceModuleInfo`
    Info,
    /// `.rodata.sceResident`
    Resident,
    /// `.rodata.sceNid`
    Nid,
}

impl Section {
    /// Every section, in the order a linked program has them.
    pub const ALL: [Section; 6] = [Section::StubText, Section::Ent, Section::Stub, Section::Info, Section::Resident, Section::Nid];

    /// The section's name.
    pub const fn name(self) -> &'static str {
        match self {
            Section::StubText => ".sceStub.text",
            Section::Ent => ".lib.ent",
            Section::Stub => ".lib.stub",
            Section::Info => ".rodata.sceModuleInfo",
            Section::Resident => ".rodata.sceResident",
            Section::Nid => ".rodata.sceNid",
        }
    }

    /// The alignment of the section.
    pub const fn align(self) -> usize {
        match self {
            Section::Info => ModuleInfo::ALIGN,
            _ => 4,
        }
    }

    /// Whether the section is code.
    pub const fn is_code(self) -> bool {
        matches!(self, Section::StubText)
    }
}

/// A number for each section: its size, or its address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sections {
    pub stub_text: u32,
    pub ent: u32,
    pub stub: u32,
    pub info: u32,
    pub resident: u32,
    pub nid: u32,
}

impl Sections {
    /// The number of one section.
    pub const fn of(&self, section: Section) -> u32 {
        match section {
            Section::StubText => self.stub_text,
            Section::Ent => self.ent,
            Section::Stub => self.stub,
            Section::Info => self.info,
            Section::Resident => self.resident,
            Section::Nid => self.nid,
        }
    }
}

/// A module, as far as its tables say: its name, what it imports and what it exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Module<'a> {
    pub name: &'a str,
    /// [`MODULE_USER`] or [`MODULE_KERNEL`].
    pub attributes: u16,
    /// The version: the major part, then the minor.
    pub version: (u8, u8),
    /// The value of `$gp` the module's code assumes.
    pub gp: u32,
    pub imports: &'a [Import<'a>],
    pub exports: &'a [Export<'a>],
}

/// The bytes a name takes with its zero byte, up to a whole word.
const fn name_size(name: &str) -> u32 {
    (name.len() as u32 + 1).next_multiple_of(4)
}

/// What a word that holds an address points into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// One of the module's own table sections; the word is that section's place and an offset.
    Table(Section),
    /// The program: `$gp`, or something it exports. The word is the address the caller gave.
    Program,
}

/// Bytes being filled, and the report of each address among them.
struct Writer<'a, 'b> {
    out: &'a mut [u8],
    at: usize,
    report: &'b mut dyn FnMut(usize, Target),
}

impl Writer<'_, '_> {
    fn bytes(&mut self, bytes: &[u8]) {
        self.out[self.at..self.at + bytes.len()].copy_from_slice(bytes);
        self.at += bytes.len();
    }

    fn word(&mut self, word: u32) {
        self.bytes(&word.to_le_bytes());
    }

    /// A record, of whose words those at `addresses` are addresses.
    fn record(&mut self, bytes: &[u8], addresses: &[(usize, Target)]) {
        for &(offset, target) in addresses {
            (self.report)(self.at + offset, target);
        }
        self.bytes(bytes);
    }

    fn name(&mut self, name: &str) {
        let end = self.at + name_size(name) as usize;
        self.bytes(name.as_bytes());
        self.out[self.at..end].fill(0);
        self.at = end;
    }
}

impl Module<'_> {
    /// How many functions the module imports, over all libraries: its stubs.
    pub fn stubs(&self) -> usize {
        self.imports.iter().map(|import| import.ids.len()).sum()
    }

    /// Where, from the start of `.sceStub.text`, the stub of function `function` of import
    /// `import` is.
    pub fn stub_offset(&self, import: usize, function: usize) -> usize {
        (self.imports[..import].iter().map(|import| import.ids.len()).sum::<usize>() + function) * STUB_SIZE
    }

    /// The size of each section, or why the tables cannot be built.
    pub fn sizes(&self) -> Result<Sections, Error> {
        ModuleInfo::name(self.name)?;
        let mut resident = 0;
        for export in self.exports {
            if export.functions.len() > usize::from(u16::MAX) || export.variables.len() > usize::from(u8::MAX) {
                return Err(Error::TooMany);
            }
            resident += 8 * (export.functions.len() + export.variables.len()) as u32;
            resident += export.library.map_or(0, name_size);
        }
        for import in self.imports {
            if import.ids.len() > usize::from(u16::MAX) {
                return Err(Error::TooMany);
            }
            resident += name_size(import.library);
        }
        Ok(Sections {
            stub_text: (self.stubs() * STUB_SIZE) as u32,
            ent: (self.exports.len() * ExportEntry::SIZE) as u32,
            stub: (self.imports.len() * ImportEntry::SIZE) as u32,
            info: ModuleInfo::SIZE as u32,
            resident,
            nid: (self.stubs() * 4) as u32,
        })
    }

    /// Fills `out`, which is the whole of `section`, for a module whose sections are at `places`.
    /// `address` is called for each word that holds an address, with the word's offset in `out`
    /// and what it points into. With every place zero, a word that points into a table section
    /// is the offset in that section, which is what a relocation against the section wants.
    pub fn write(&self, section: Section, places: &Sections, out: &mut [u8], address: &mut dyn FnMut(usize, Target)) -> Result<(), Error> {
        let sizes = self.sizes()?;
        if out.len() != sizes.of(section) as usize {
            return Err(Error::WrongSize);
        }
        // The resident section: each export's table, then each export's name, then each import's.
        let tables: u32 = self.exports.iter().map(|export| 8 * (export.functions.len() + export.variables.len()) as u32).sum();
        let export_names: u32 = self.exports.iter().map(|export| export.library.map_or(0, name_size)).sum();
        let resident = Target::Table(Section::Resident);
        let mut w = Writer { out, at: 0, report: address };
        match section {
            Section::StubText => {
                for _ in 0..self.stubs() {
                    w.word(STUB[0]);
                    w.word(STUB[1]);
                }
            }
            Section::Nid => {
                for id in self.imports.iter().flat_map(|import| import.ids) {
                    w.word(*id);
                }
            }
            Section::Info => {
                let info = ModuleInfo {
                    attributes: self.attributes,
                    version: self.version,
                    name: ModuleInfo::name(self.name)?,
                    gp: self.gp,
                    ent_top: places.ent,
                    ent_end: places.ent + sizes.ent,
                    stub_top: places.stub,
                    stub_end: places.stub + sizes.stub,
                };
                let [gp, ent_top, ent_end, stub_top, stub_end] = ModuleInfo::ADDRESSES;
                // A module with no small data has no `$gp`, and its zero is not an address.
                if self.gp != 0 {
                    (w.report)(gp, Target::Program);
                }
                let (ent, stub) = (Target::Table(Section::Ent), Target::Table(Section::Stub));
                w.record(&info.to_bytes(), &[(ent_top, ent), (ent_end, ent), (stub_top, stub), (stub_end, stub)]);
            }
            Section::Ent => {
                let (mut table, mut name) = (places.resident, places.resident + tables);
                for export in self.exports {
                    let entry = ExportEntry {
                        name: if export.library.is_some() { name } else { 0 },
                        version: export.version,
                        attributes: export.attributes,
                        variables: export.variables.len() as u8,
                        functions: export.functions.len() as u16,
                        table,
                    };
                    if export.library.is_some() {
                        (w.report)(w.at, resident);
                    }
                    w.record(&entry.to_bytes(), &[(12, resident)]);
                    table += 8 * (export.functions.len() + export.variables.len()) as u32;
                    name += export.library.map_or(0, name_size);
                }
            }
            Section::Stub => {
                let mut name = places.resident + tables + export_names;
                let mut first = 0;
                for import in self.imports {
                    let entry = ImportEntry {
                        name,
                        version: import.version,
                        attributes: import.attributes,
                        functions: import.ids.len() as u16,
                        ids: places.nid + 4 * first,
                        stubs: places.stub_text + STUB_SIZE as u32 * first,
                    };
                    w.record(
                        &entry.to_bytes(),
                        &[(0, resident), (12, Target::Table(Section::Nid)), (16, Target::Table(Section::StubText))],
                    );
                    name += name_size(import.library);
                    first += import.ids.len() as u32;
                }
            }
            Section::Resident => {
                for export in self.exports {
                    for (id, _) in export.functions.iter().chain(export.variables) {
                        w.word(*id);
                    }
                    for (_, address) in export.functions.iter().chain(export.variables) {
                        (w.report)(w.at, Target::Program);
                        w.word(*address);
                    }
                }
                for name in self.exports.iter().filter_map(|export| export.library).chain(self.imports.iter().map(|import| import.library))
                {
                    w.name(name);
                }
            }
        }
        debug_assert_eq!(w.at, w.out.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;
    use crate::libs::{io, loadexec};

    const IO: [u32; 2] = [io::sceIoWrite.id, io::sceIoOpen.id];
    const EXIT: [u32; 1] = [loadexec::sceKernelExitGame.id];

    fn module<'a>(imports: &'a [Import<'a>], exports: &'a [Export<'a>]) -> Module<'a> {
        Module { name: "hello", attributes: MODULE_USER, version: (1, 0), gp: 0x2_7ba0, imports, exports }
    }

    /// A section's bytes, and its addresses: where each is and what it points into.
    type Built = (Vec<u8>, Vec<(usize, Target)>);

    /// Every section of a module at `places`.
    fn built(module: &Module, places: &Sections) -> Vec<Built> {
        let sizes = module.sizes().unwrap();
        Section::ALL
            .into_iter()
            .map(|section| {
                let mut bytes = vec![0xee; sizes.of(section) as usize];
                let mut addresses = Vec::new();
                module.write(section, places, &mut bytes, &mut |at, target| addresses.push((at, target))).unwrap();
                (bytes, addresses)
            })
            .collect()
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_stub_is_a_return_until_the_loader_writes_the_call() {
        assert_eq!(STUB, [0x03e0_0008, 0]);
        // `syscall 0x2015`, as the repository's processor takes it apart.
        let [first, second] = stub_syscall(0x2015);
        assert_eq!((first, second >> 26, second & 0x3f, second >> 6 & 0xf_ffff), (JR_RA, 0, 0x0c, 0x2015));
        assert_eq!(stub_jump(0x8801_2340), [0x0800_0000 | 0x0200_48d0, 0]);
    }

    #[test]
    fn the_tables_point_at_each_other() {
        let imports = [Import::system("IoFileMgrForUser", &IO), Import::system("LoadExecForUser", &EXIT)];
        let functions = [(MODULE_START, 0x150)];
        let variables = [(MODULE_INFO, 0x5000)];
        let library = [(0x1234_5678, 0x400), (0x9abc_def0, 0x480)];
        let exports = [
            Export::own(&functions, &variables),
            Export { library: Some("mine"), version: 0x0101, attributes: 1, functions: &library, variables: &[] },
        ];
        let module = module(&imports, &exports);
        let sizes = module.sizes().unwrap();
        assert_eq!(sizes, Sections { stub_text: 24, ent: 32, stub: 40, info: 52, resident: 16 + 16 + 8 + 20 + 16, nid: 12 });
        assert_eq!((module.stubs(), module.stub_offset(1, 0)), (3, 16));

        let places = Sections { stub_text: 0x1000, ent: 0x2000, stub: 0x3000, info: 0x5000, resident: 0x6000, nid: 0x7000 };
        let all = built(&module, &places);
        let [stub_text, ent, stub, info, resident, nids] = &all[..] else { panic!() };

        assert!(stub_text.0.chunks(8).all(|s| word(s, 0) == JR_RA && word(s, 4) == 0));
        assert_eq!(stub_text.1, []);
        assert_eq!((word(&nids.0, 0), word(&nids.0, 4), word(&nids.0, 8)), (IO[0], IO[1], EXIT[0]));
        assert_eq!(nids.1, []);

        // The information: the name, the version, and the two tables' ends.
        assert_eq!(&info.0[..12], [0, 0, 0, 1, b'h', b'e', b'l', b'l', b'o', 0, 0, 0]);
        assert_eq!([32, 36, 40, 44, 48].map(|at| word(&info.0, at)), [0x2_7ba0, 0x2000, 0x2020, 0x3000, 0x3028]);
        let (ent_table, stub_table, names) = (Target::Table(Section::Ent), Target::Table(Section::Stub), Target::Table(Section::Resident));
        assert_eq!(info.1, [(32, Target::Program), (36, ent_table), (40, ent_table), (44, stub_table), (48, stub_table)]);

        // The exports: the module's own has no name; the library's is after both tables.
        assert_eq!(
            ent.0[..16],
            ExportEntry { name: 0, version: 0, attributes: 0x8000, variables: 1, functions: 1, table: 0x6000 }.to_bytes()
        );
        assert_eq!(
            ent.0[16..],
            ExportEntry { name: 0x6020, version: 0x0101, attributes: 1, variables: 0, functions: 2, table: 0x6010 }.to_bytes()
        );
        assert_eq!(ent.1, [(12, names), (16, names), (28, names)]);
        let table: Vec<u32> = (0..8).map(|n| word(&resident.0, 4 * n)).collect();
        assert_eq!(table, [MODULE_START, MODULE_INFO, 0x150, 0x5000, 0x1234_5678, 0x9abc_def0, 0x400, 0x480]);
        assert_eq!(resident.1, [8, 12, 24, 28].map(|at| (at, Target::Program)));
        assert_eq!(&resident.0[0x20..], b"mine\0\0\0\0IoFileMgrForUser\0\0\0\0LoadExecForUser\0");

        // The imports: each names its library, its ids and its stubs.
        let io = ImportEntry { name: 0x6028, version: 0, attributes: 0x4009, functions: 2, ids: 0x7000, stubs: 0x1000 };
        let exit = ImportEntry { name: 0x603c, version: 0, attributes: 0x4009, functions: 1, ids: 0x7008, stubs: 0x1010 };
        assert_eq!((&stub.0[..20], &stub.0[20..]), (&io.to_bytes()[..], &exit.to_bytes()[..]));
        let (ids, stubs) = (Target::Table(Section::Nid), Target::Table(Section::StubText));
        assert_eq!(stub.1, [(0, names), (12, ids), (16, stubs), (20, names), (32, ids), (36, stubs)]);

        // With every place zero a word is the offset in the section it points into.
        let loose = built(&module, &Sections::default());
        assert_eq!([36, 40, 44, 48].map(|at| word(&loose[3].0, at)), [0, 32, 0, 40]);
        assert_eq!((word(&loose[2].0, 20), word(&loose[2].0, 32), word(&loose[2].0, 36)), (0x3c, 8, 16));
    }

    #[test]
    fn what_does_not_fit_is_refused() {
        let mut long = module(&[], &[]);
        long.name = "a name of twenty-eight bytes";
        assert_eq!(long.sizes(), Err(Error::NameTooLong));
        long.name = "a name of twenty-seven byte";
        assert_eq!(long.sizes().map(|sizes| sizes.info), Ok(52));
        let many = [(0, 0); 256];
        let exports = [Export::own(&[], &many)];
        assert_eq!(module(&[], &exports).sizes(), Err(Error::TooMany));
        let module = module(&[], &[]);
        assert_eq!(module.write(Section::Info, &Sections::default(), &mut [0; 51], &mut |_, _| {}), Err(Error::WrongSize));
        // A module with no small data has no `$gp`, and its zero is not an address.
        let mut bytes = [0; 52];
        let mut addresses = Vec::new();
        Module { gp: 0, ..module }.write(Section::Info, &Sections::default(), &mut bytes, &mut |at, _| addresses.push(at)).unwrap();
        assert_eq!(addresses, [36, 40, 44, 48]);
    }
}
