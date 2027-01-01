//! This crate's numbers against the repository's own: its table of ids, its emulated machine and
//! its fixture program. The table and the machine keep their own copies, most of them private,
//! so these tests read their source text and compare.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use ra_asm_sdk_psp::module::{self, ExportEntry, ImportEntry, ModuleInfo};
use ra_asm_sdk_psp::{ge, libs, map};

/// A file of the repository, by its path from the root.
fn repository(path: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

/// The text of a source file; a checkout may have either line ending.
fn source(path: &str) -> String {
    let path = repository(path);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).replace("\r\n", "\n")
}

fn hex(text: &str) -> u32 {
    u32::from_str_radix(&text.trim().trim_start_matches("0x").replace('_', ""), 16)
        .unwrap_or_else(|_| panic!("`{text}` is not a hex number"))
}

#[test]
fn every_id_is_the_one_the_repository_lists() {
    // Each line is `("library", 0x<id>, "name"),`.
    let text = source("crates/ra-asm-pe/src/psp_nids.rs");
    let mut listed = BTreeMap::new();
    for line in text.lines().filter_map(|line| line.trim().strip_prefix("(\"")) {
        let parts: Vec<&str> = line.trim_end_matches("),").split(", ").collect();
        let [library, id, name] = parts[..] else { panic!("`{line}` is not a line of the table") };
        listed.insert((library.trim_end_matches('"').to_owned(), name.trim_matches('"').to_owned()), hex(id));
    }
    assert!(listed.len() > 1000, "the table was read");
    let mut checked = 0;
    for (library, functions) in libs::ALL {
        for function in *functions {
            let theirs = listed.get(&((*library).to_owned(), function.name.to_owned()));
            assert_eq!(theirs, Some(&function.id), "{library} {}", function.name);
            checked += 1;
        }
    }
    assert_eq!(checked, libs::ALL.iter().map(|(_, functions)| functions.len()).sum::<usize>());
    assert!(checked > 140);
}

#[test]
fn the_display_lists_commands_are_the_machines() {
    let text = source("crates/ra-asm-platform/src/psp/ge.rs");
    let body = text.split_once("pub mod op {\n").expect("the machine names its commands").1.split_once("\n}").unwrap().0;
    let theirs: BTreeMap<&str, u32> = body
        .lines()
        .map(|line| {
            let (name, value) = line.trim().strip_prefix("pub const ").unwrap().trim_end_matches(';').split_once(": usize = ").unwrap();
            (name, hex(value))
        })
        .collect();
    let ours: BTreeMap<&str, u32> = ge::op::ALL.iter().map(|(name, value)| (*name, u32::from(*value))).collect();
    assert_eq!(ours, theirs);
    // How the machine takes a word, an address and a drawing apart.
    for read in [
        "let (op, data) = ((word >> 24) as usize, word & 0xff_ffff);",
        "((self.data(op::BASE) << 8 & 0xff00_0000 | data).wrapping_add(self.offset)) & 0x0fff_ffff",
        "let (count, kind) = (data & 0xffff, data >> 16 & 7);",
        "f32::from_bits(data << 8)",
        "let flat = self.kind >> 23 & 1 != 0;",
        "let format = layout.kind >> 11 & 3;",
        "word(op::FRAME_WIDTH, 0x04_0000 | 512),",
        "word(op::SCISSOR + 1, 271 << 10 | 479),",
    ] {
        assert!(text.contains(read), "the machine no longer has `{read}`");
    }
}

/// A number as the machine's sources write an address: eight hex digits in two groups.
fn grouped(value: u32) -> String {
    format!("0x{:04x}_{:04x}", value >> 16, value & 0xffff)
}

#[test]
fn the_map_is_the_machines() {
    use map::line;

    let machine = source("crates/ra-asm-platform/src/psp/machine.rs");
    let places = [
        (map::SCRATCHPAD, map::SCRATCHPAD_SIZE),
        (map::VRAM, 4 * map::VRAM_SIZE),
        (map::RAM, map::RAM_SIZE),
        (map::VECTORS, map::VECTORS_SIZE),
        (map::INTERRUPTS, 0x30),
        (map::TIMERS, 0x200),
        (map::COPIER, 0x200),
        (map::DMA[0], 0x200),
        (map::DMA[1], 0x200),
        (map::NAND, 0x304),
        (map::NAND_PAGE, 0x200),
        (map::NAND_SPARE, 4),
        (map::KIRK, 0x100),
        (map::DRIVE, 0x100),
        (map::SOUND, 0x100),
        (map::I2C, 0x30),
        (map::PINS, 0x50),
        (map::SYSCON, 0x30),
        (map::GE, 0x1000),
    ];
    for (start, size) in places {
        let range = format!("{}..{}", grouped(start), grouped(start + size));
        assert!(machine.contains(&range), "the machine has nothing at {range}");
    }
    let registers = [
        map::SYSTEM_MEDIA_ASK,
        map::SYSTEM_RESETS,
        map::SYSTEM_SLOT,
        map::SYSTEM_TIME,
        map::SYSTEM_TIME_COMPARE,
        map::SERIAL,
        map::SERIAL_STATUS,
        map::DISPLAY_LINES,
        map::DISPLAY_LINES_AT_SYNC,
    ];
    for register in registers {
        assert!(machine.contains(&format!("{} =>", grouped(register))), "the machine has no register at {}", grouped(register));
    }
    assert!(machine.contains("at >> 8 == 0x1d_2000"), "the memory stick's controller");
    assert_eq!(map::STICK >> 8, 0x1d_2000);
    assert!(machine.contains("const LINES: u64 = 286;") && map::LINES == 286);
    assert!(machine.contains("const MEDIA: u32 = 4;") && machine.contains("const GRAPHICS: u32 = 8;"));
    assert_eq!((map::RESET_MEDIA, map::RESET_GRAPHICS), (4, 8));

    // The interrupt lines.
    let lines = machine.split_once("pub mod line {\n").unwrap().1.split_once("\n}").unwrap().0;
    let theirs: Vec<(&str, u32)> = lines
        .lines()
        .map(|line| {
            let (name, value) = line.trim().strip_prefix("pub const ").unwrap().trim_end_matches(';').split_once(": u32 = ").unwrap();
            (name, value.parse().unwrap())
        })
        .collect();
    let ours = [
        ("PINS", line::PINS),
        ("DISC", line::DISC),
        ("DRIVE", line::DRIVE),
        ("STICK", line::STICK),
        ("SOUND", line::SOUND),
        ("I2C", line::I2C),
        ("TIMER", line::TIMER),
        ("THREAD", line::THREAD),
        ("NAND", line::NAND),
        ("COPIER", line::COPIER),
        ("DMA", line::DMA),
        ("KIRK", line::KIRK),
        ("GE", line::GE),
        ("BLANK", line::BLANK),
        ("MEDIA", line::MEDIA),
    ];
    assert_eq!(theirs, ours);

    // The graphics engine's registers, as its `load` and `store` match them.
    let engine = source("crates/ra-asm-platform/src/psp/ge.rs");
    for (register, does) in [
        (map::ge::VRAM_SIZE, "=> 0x800,"),
        (map::ge::CONTROL, "=> u32::from(self.runs"),
        (map::ge::LIST, "=> self.list,"),
        (map::ge::STALL, "=> self.stall,"),
        (map::ge::VERTICES, "=> self.vertices,"),
        (map::ge::INDICES, "=> self.indices,"),
        (map::ge::OFFSET, "=> self.offset,"),
        (map::ge::STATUS, "=> self.status,"),
        (map::ge::MASK, "=> self.mask,"),
        (map::ge::MASK_CLEAR, "=> self.mask &= !value,"),
        (map::ge::STATUS_CLEAR, "=> self.status &= !value,"),
    ] {
        let arm = format!("{register:#05x} {does}");
        assert!(engine.contains(&arm), "the engine has no `{arm}`");
    }
    for (first, matrix) in [
        (map::ge::STATE, "self.state["),
        (map::ge::BONES, "self.bones["),
        (map::ge::WORLD, "self.world["),
        (map::ge::VIEW, "self.view["),
        (map::ge::PROJECTION, "self.projection["),
        (map::ge::TEXTURE, "self.texture["),
    ] {
        let arm = format!("{first:#05x}..");
        let line = engine.lines().find(|line| line.trim().starts_with(&arm)).unwrap_or_else(|| panic!("the engine has no `{arm}`"));
        assert!(line.contains(matrix), "{line}");
    }
    assert!(engine.contains(&format!("{:#x} | {:#x} => self.returns[", map::ge::RETURNS, map::ge::RETURNS + 4)));
    assert!(engine.contains(&format!("{:#x} | {:#x} => self.offsets[", map::ge::OFFSETS, map::ge::OFFSETS + 4)));
    assert!(engine.contains("const SIGNALLED: u32 = 1;\nconst ENDED: u32 = 2;\nconst FINISHED: u32 = 4;"));
    assert_eq!((map::ge::INTERRUPT_SIGNAL, map::ge::INTERRUPT_END, map::ge::INTERRUPT_FINISH), (1, 2, 4));

    // What a user program sees of it.
    let user = source("crates/ra-asm-platform/src/psp.rs");
    assert!(user.contains("mirrors: &[0x4000_0000 | VRAM]") && map::USER_UNCACHED == 0x4000_0000);
    let format = source("crates/ra-asm-format/src/elf.rs");
    assert!(format.contains(&format!("pub const LOAD_ADDRESS: u64 = {};", grouped(map::USER_LOAD))));
    assert!(format.contains(&format!("pub const MODULE_KERNEL: u16 = {:#x};", module::MODULE_KERNEL)));
    assert!(format.contains("name: \"user ram\", start: 0x0880_0000, size: 0x180_0000"));
    assert_eq!((map::USER_RAM, map::USER_RAM_SIZE), (0x0880_0000, 0x180_0000));
}

/// The sections of a 32-bit little-endian ELF file: each name with its address and its bytes.
fn sections(file: &[u8]) -> BTreeMap<String, (u32, Vec<u8>)> {
    let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let half = |at: usize| usize::from(u16::from_le_bytes(file[at..at + 2].try_into().unwrap()));
    let (headers, size, count, names) = (word(0x20), half(0x2e), half(0x30), half(0x32));
    let header = |n: usize| headers + size * n;
    let strings = word(header(names) + 16);
    (0..count)
        .filter(|n| word(header(*n) + 4) == 1)
        .map(|n| {
            let name = &file[strings + word(header(n))..];
            let name = String::from_utf8(name[..name.iter().position(|byte| *byte == 0).unwrap()].to_vec()).unwrap();
            let (address, offset, size) = (word(header(n) + 12), word(header(n) + 16), word(header(n) + 20));
            (name, (address as u32, file[offset..offset + size].to_vec()))
        })
        .collect()
}

#[test]
fn the_fixture_program_carries_what_the_module_builder_makes() {
    let file = fs::read(repository("testdata/psp/hello.prx")).unwrap();
    let entry = u32::from_le_bytes(file[24..28].try_into().unwrap());
    let sections = sections(&file);
    let section = |name: &str| sections.get(name).unwrap_or_else(|| panic!("the fixture has no {name}"));
    let (info_at, info) = section(".rodata.sceModuleInfo");
    let (ent_at, ent) = section(".lib.ent");
    let (stub_at, stub) = section(".lib.stub");
    let (resident_at, resident) = section(".rodata.sceResident");
    let (nid_at, nids) = section(".rodata.sceNid");
    let (text_at, text) = section(".sceStub.text");
    let word = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());

    // The information: only `$gp` is taken from the file.
    let ours = ModuleInfo {
        attributes: module::MODULE_USER,
        version: (1, 0),
        name: ModuleInfo::name("hello").unwrap(),
        gp: word(info, 32),
        ent_top: *ent_at,
        ent_end: ent_at + ent.len() as u32,
        stub_top: *stub_at,
        stub_end: stub_at + stub.len() as u32,
    };
    assert_eq!(info[..], ours.to_bytes());

    // The module's own names: its start and its information.
    let own = ExportEntry { name: 0, version: 0, attributes: module::EXPORT_OWN, variables: 1, functions: 1, table: *resident_at };
    assert_eq!(ent[..], own.to_bytes());
    let table: Vec<u32> = (0..4).map(|n| word(resident, 4 * n)).collect();
    assert_eq!(table, [module::MODULE_START, module::MODULE_INFO, entry, *info_at]);

    // The imports: each library's ids and stubs follow the one before's.
    let text_of = |address: u32| {
        let name = &resident[(address - resident_at) as usize..];
        String::from_utf8(name[..name.iter().position(|byte| *byte == 0).unwrap()].to_vec()).unwrap()
    };
    let (mut first, mut imported) = (0u32, Vec::new());
    for bytes in stub.chunks(ImportEntry::SIZE) {
        let library = text_of(word(bytes, 0));
        let functions = u16::from_le_bytes([bytes[10], bytes[11]]);
        let attributes = u16::from_le_bytes([bytes[6], bytes[7]]);
        let ours =
            ImportEntry { name: word(bytes, 0), version: 0, attributes, functions, ids: nid_at + 4 * first, stubs: text_at + 8 * first };
        assert_eq!(*bytes, ours.to_bytes(), "{library}");
        if library == "IoFileMgrForUser" || library == "ThreadManForUser" || library == "LoadExecForUser" {
            assert_eq!(attributes, module::IMPORT_SYSTEM, "{library}");
        }
        if library == "Kernel_Library" {
            assert_eq!(attributes, module::IMPORT_USER);
        }
        for n in first..first + u32::from(functions) {
            if let Some(function) = libs::find(&library, word(nids, 4 * n as usize)) {
                imported.push(function.name);
            }
        }
        first += u32::from(functions);
    }
    assert_eq!((nids.len() as u32, text.len() as u32), (4 * first, module::STUB_SIZE as u32 * first));
    assert!(text.chunks(8).all(|stub| [word(stub, 0), word(stub, 4)] == module::STUB));
    // The two functions the fixture's own code calls are among those this crate declares.
    assert!(imported.contains(&"sceIoWrite") && imported.contains(&"sceKernelExitGame"), "{imported:?}");
}
