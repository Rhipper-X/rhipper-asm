//! The loader against the fixtures under `testdata/bin`, and against `llvm-readobj` when it is on
//! the PATH.

use std::path::{Path, PathBuf};
use std::process::Command;

use ra_asm_pe::{CxxAbi, Image, Machine, OptionalMagic, RelocKind, RichHeader, RichTool, Toolset};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin").join(name)
}

fn load(name: &str) -> Image {
    let image = ra_asm_pe::load(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e:#}"));
    assert!(image.warnings.is_empty(), "{name} loaded with warnings: {:?}", image.warnings);
    image
}

#[test]
fn hello64_headers_and_sections() {
    let image = load("hello64.exe");
    assert_eq!(image.machine(), Machine::Amd64);
    assert_eq!(image.headers.optional.magic, OptionalMagic::Pe32Plus);
    assert_eq!(image.image_base(), 0x1_4000_0000);
    assert!(!image.headers.coff.is_dll());
    assert_eq!(image.headers.optional.subsystem_name(), "windows_cui");
    let names: Vec<_> = image.sections.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, [".text", ".rdata", ".pdata"]);
    let entry = image.entry_point().unwrap();
    assert!(image.is_code(entry), "the entry point {entry:#x} lies in a code section");
    assert_eq!(image.section_of(entry).unwrap().name, ".text");
}

fn rhtest(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rhtest").join(name)
}

#[test]
fn the_clang_fixtures_are_clang_and_lld() {
    for name in ["hello64.exe", "hello32.exe", "control64.exe"] {
        let image = load(name);
        assert!(image.headers.rich.is_none(), "{name}: lld writes no rich header");
        let toolset = Toolset::of(&image);
        assert_eq!(toolset.name, "clang/lld", "{name}: {toolset:?}");
        assert_eq!(toolset.cxx_abi(), CxxAbi::Msvc);
    }
    // clang-cl over the MSVC runtime: the startup is MSVC's, linked in or from the runtime DLLs.
    let image = ra_asm_pe::load(&rhtest("core-static.exe")).unwrap();
    let toolset = Toolset::of(&image);
    assert_eq!(toolset.name, "clang/lld", "{toolset:?}");
    assert_eq!(toolset.crt.as_ref().map(|c| c.vendor), Some("MSVC"), "{toolset:?}");
}

#[test]
fn the_msvc_rhtest_build_is_msvc_14_51() {
    let image = ra_asm_pe::load(&rhtest("core-O2.exe")).unwrap();
    let rich = image.headers.rich.as_ref().expect("link writes a rich header");
    let linker = rich.linker().expect("the rich header names the linker");
    assert_eq!((linker.product_name(), linker.build), (Some("Linker1400"), 36252));
    assert!(rich.entries.iter().any(|e| e.tool() == RichTool::Compiler && e.build == linker.build), "{rich:?}");
    let toolset = Toolset::of(&image);
    assert_eq!(toolset.name, "MSVC 14.51", "{toolset:?}");
    assert_eq!(toolset.crt.as_ref().map(|c| c.vendor), Some("MSVC"), "{toolset:?}");
    assert_eq!(toolset.runtime_key().as_deref(), Some("msvc-14.51"));
    assert_eq!(toolset.fill, Some(0xcc));
}

/// The Visual Studio 2010 builds are made elsewhere and join the fixtures when they are there.
#[test]
fn the_vs2010_rhtest_build_is_msvc_16_00() {
    let path = rhtest("core-vs2010.exe");
    if !path.exists() {
        eprintln!("{} is not here: the VS2010 fingerprint is skipped", path.display());
        return;
    }
    let image = ra_asm_pe::load(&path).unwrap();
    let linker = image.headers.rich.as_ref().and_then(RichHeader::linker).expect("link 10.00 writes a rich header");
    assert_eq!(linker.product_name(), Some("Linker1000"));
    let toolset = Toolset::of(&image);
    assert_eq!(toolset.name, "MSVC 16.00", "{toolset:?}");
    assert_eq!(toolset.runtime_key().as_deref(), Some("msvc-16.00"));
}

/// The MSVC 14.51 build with the products of its rich header moved to Visual Studio 2010's
/// (`Linker1400` to `Linker1000`, `Utc1900_*` to `Utc1600_*`, at build 30319) and link 10.00's
/// linker version: the fingerprint reads it as `MSVC 16.00`, while no VS2010 build is here.
#[test]
fn a_vs2010_rich_header_is_msvc_16_00() {
    let mut bytes = std::fs::read(rhtest("core-O2.exe")).unwrap();
    let rich = ra_asm_pe::load(&rhtest("core-O2.exe")).unwrap().headers.rich.unwrap();
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    for at in (rich.offset + 16..).step_by(8).take(rich.entries.len()) {
        let id = u32_at(&bytes, at) ^ rich.key;
        let product = match id >> 16 {
            p @ 0x00ff..=0x0101 => p - 0x00ff + 0x009a,
            0x0102 => 0x009d,
            0x0103 => 0x009e,
            p @ 0x0104..=0x010e => p - 0x0104 + 0x00aa,
            p => p,
        };
        let build = if product == id >> 16 { id & 0xffff } else { 30319 };
        bytes[at..at + 4].copy_from_slice(&(((product << 16) | build) ^ rich.key).to_le_bytes());
    }
    let pe = usize::try_from(u32_at(&bytes, 0x3c)).unwrap();
    bytes[pe + 24 + 2..pe + 24 + 4].copy_from_slice(&[10, 0]);

    let image = Image::parse(bytes).unwrap();
    let linker = image.headers.rich.as_ref().and_then(RichHeader::linker).expect("the rewritten header names its linker");
    assert_eq!((linker.product_name(), linker.build), (Some("Linker1000"), 30319));
    let toolset = Toolset::of(&image);
    assert_eq!(toolset.name, "MSVC 16.00", "{toolset:?}");
    assert_eq!(toolset.runtime_key().as_deref(), Some("msvc-16.00"));
}

#[test]
fn hello64_imports_three_kernel32_functions() {
    let image = load("hello64.exe");
    let mut names: Vec<_> = image.imports.iter().map(|i| (i.dll.as_str(), i.name.as_deref().unwrap())).collect();
    names.sort_unstable();
    assert_eq!(names, [("KERNEL32.dll", "ExitProcess"), ("KERNEL32.dll", "GetStdHandle"), ("KERNEL32.dll", "WriteFile")]);
    // Every IAT slot lies in a data section and is the width of a pointer apart from the next.
    for import in &image.imports {
        assert_eq!(image.section_of(import.iat_va).unwrap().name, ".rdata");
        assert!(image.import_at(import.iat_va).is_some());
    }
}

#[test]
fn hello32_is_pe32_with_relocations() {
    let image = load("hello32.exe");
    assert_eq!(image.machine(), Machine::I386);
    assert_eq!(image.headers.optional.magic, OptionalMagic::Pe32);
    assert_eq!(image.pointer_size(), 4);
    assert_eq!(image.image_base(), 0x40_0000);
    assert!(!image.relocations.is_empty(), "a 32-bit image with dynamic base holds HIGHLOW relocations");
    assert!(image.relocations.iter().all(|r| r.kind == RelocKind::HighLow));
    // Each relocated field holds an address inside the image.
    for r in &image.relocations {
        let target = u64::from(image.u32(r.va).unwrap());
        assert!(image.is_mapped(target), "relocation at {:#x} points at {target:#x}, outside the image", r.va);
    }
    assert!(image.runtime_functions.is_empty(), "x86 has no exception table");
}

/// The resource directory of the resources fixture: a string table block and an RCDATA block,
/// the strings decoded by id, and the `.res` form that opens with the format's empty entry.
#[test]
fn resources64_has_a_string_table_and_an_rcdata_block() {
    use ra_asm_pe::ResourceId;
    let image = load("resources64.exe");
    let leaves: Vec<_> = image.resources.iter().map(|r| (r.kind.clone(), r.name.clone(), r.language)).collect();
    assert_eq!(leaves, [(ResourceId::Id(6), ResourceId::Id(1), 1033), (ResourceId::Id(10), ResourceId::Id(100), 1033)]);
    let rcdata = &image.resources[1];
    assert_eq!(rcdata.data(&image).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(rcdata.file_name(&image.resources), "RCDATA/100.bin");
    let strings = ra_asm_pe::resources::string_table(&image);
    assert_eq!(
        strings,
        [
            (1, "hello from the string table".to_owned()),
            (2, "a second string".to_owned()),
            (3, "the third, with a tab\tand quotes \"here\"".to_owned())
        ]
    );
    let res = ra_asm_pe::resources::res_file(&image);
    assert_eq!(&res[..8], [0, 0, 0, 0, 32, 0, 0, 0]);
    assert!(res.len() > 32 + 194 + 8 && res.len() % 4 == 0, "{} bytes", res.len());
    assert!(ra_asm_pe::load(&fixture("hello64.exe")).unwrap().resources.is_empty());
}

#[test]
fn control64_has_runtime_functions_for_its_code_and_a_pdb_record() {
    let image = load("control64.exe");
    // The leaf functions have no entry; the seven with a frame or a call do.
    assert!(image.runtime_functions.len() >= 6, "control has at least six functions with frames, found {}", image.runtime_functions.len());
    let mut last_end = 0;
    for f in &image.runtime_functions {
        assert!(f.begin >= last_end, "the exception table is sorted and the entries do not overlap");
        assert!(image.is_code(f.begin) && image.is_code(f.end - 1));
        let unwind = f.unwind_info(&image).unwrap();
        assert_eq!(unwind.version, 1);
        last_end = f.end;
    }
    let entry = image.entry_point().unwrap();
    assert!(image.runtime_functions.iter().any(|f| f.contains(entry)), "the entry point has an entry");
    let codeview = image.debug.iter().find_map(|d| d.codeview.as_ref()).expect("a CodeView record");
    assert_eq!(codeview.pdb_path, "control.pdb");
    assert_eq!(codeview.age, 1);
}

#[test]
fn helloa64_has_an_arm64_exception_table() {
    use ra_asm_pe::{Arm64Unwind, Arm64UnwindOp};
    let image = load("helloa64.exe");
    assert_eq!(image.machine(), Machine::Arm64);
    assert_eq!(image.pointer_size(), 8);
    // square is a leaf without a frame; the entry has one, described by a full .xdata record.
    let entry = image.entry_point().unwrap();
    assert_eq!(image.runtime_functions.len(), 1, "{:?}", image.runtime_functions);
    let f = image.runtime_functions[0];
    assert_eq!(f.begin, entry);
    assert_eq!(f.len(), 148);
    assert!(image.is_code(f.end - 4));
    assert!(f.unwind_info(&image).is_err(), "an ARM64 entry has no x64 UNWIND_INFO");
    let unwind = f.arm64_unwind(&image).unwrap();
    let Arm64Unwind::Full { version, epilogs, codes, handler, .. } = &unwind else { panic!("a full record: {unwind:?}") };
    assert_eq!((*version, epilogs.len(), handler), (0, 0, &None));
    assert_eq!(codes, &[0xd2, 0xc3, 0xd0, 0x02, 0x02, 0xe4, 0xe3, 0xe3]);
    // str x30, [sp, #24]; str x19, [sp, #16]; sub sp, sp, #32; end; padding.
    assert_eq!(
        unwind.operations().unwrap(),
        [
            Arm64UnwindOp::SaveReg { reg: 30, offset: 24, pre_indexed: false },
            Arm64UnwindOp::SaveReg { reg: 19, offset: 16, pre_indexed: false },
            Arm64UnwindOp::Alloc(32),
            Arm64UnwindOp::End,
            Arm64UnwindOp::Nop,
            Arm64UnwindOp::Nop,
        ]
    );
}

#[test]
fn control_reads_its_strings() {
    for name in ["control64.exe", "control32.exe"] {
        let image = load(name);
        let rdata = image.sections.iter().find(|s| s.name == ".rdata").unwrap();
        let bytes = image.read_to_section_end(image.va(rdata.virtual_address)).unwrap();
        let offset = bytes.windows(6).position(|w| w == b"fail\r\n").unwrap_or_else(|| panic!("{name} holds the fail string"));
        let va = image.va(rdata.virtual_address) + offset as u64;
        assert_eq!(image.cstr(va, 64).unwrap(), "fail\r\n");
        assert_eq!(image.printable_cstr(va, 4, 64), Some("fail\r\n"));
    }
}

#[test]
fn exports64_lists_names_an_ordinal_only_export_and_a_forwarder() {
    let image = load("exports64.dll");
    assert!(image.headers.coff.is_dll());
    let table = image.exports.as_ref().expect("an export table");
    assert_eq!(table.dll_name, "exports64.dll");
    let add = table.by_name("ra_add").expect("ra_add");
    assert!(image.is_code(add.va.unwrap()));
    let counter = table.by_name("ra_counter").expect("ra_counter");
    assert_eq!(image.u32(counter.va.unwrap()).unwrap(), 7);
    let tick = table.by_name("ra_tick").expect("ra_tick");
    assert_eq!(tick.forwarder.as_deref(), Some("KERNEL32.GetTickCount"));
    assert!(tick.va.is_none());
    let hidden = table.exports.iter().find(|e| e.ordinal == 20).expect("ordinal 20");
    assert!(hidden.name.is_none(), "ra_hidden is exported by ordinal only");
    assert!(image.is_code(hidden.va.unwrap()));
}

#[test]
fn a_read_outside_every_section_is_refused_with_the_address() {
    let image = load("hello64.exe");
    let gap = image.va(image.sections[0].end_rva()) + 0x100;
    let error = image.read(gap, 4).unwrap_err();
    assert!(format!("{error:#}").contains(&format!("{gap:#x}")), "{error:#}");
    assert!(image.read(image.image_base() - 1, 1).is_err());
    assert!(image.read(image.va(image.size_of_image()), 1).is_err());
}

#[test]
fn a_truncated_file_names_the_field() {
    let bytes = std::fs::read(fixture("hello64.exe")).unwrap();
    let error = Image::parse(bytes[..0x80].to_vec()).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("past the end"), "{text}");
    let error = Image::parse(b"not a pe".to_vec()).unwrap_err();
    assert_eq!(format!("{error:#}"), "the DOS magic at offset 0x0 is 0x6f6e, not MZ");
}

// region The llvm-readobj oracle

fn readobj(name: &str) -> Option<String> {
    let output = Command::new("llvm-readobj").args(["--sections", "--coff-imports", "--coff-exports"]).arg(fixture(name)).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// `llvm-readobj` prints `  Name: .text (2E 74 65 78 74 00 00 00)` and `  VirtualAddress: 0x1000` per section,
/// `  Symbol: ExitProcess (390)` per import, and `  Name: ra_add` with `  RVA: 0x1000` per export.
fn oracle_sections(text: &str) -> Vec<(String, u32, u32)> {
    let mut out = Vec::new();
    let mut name = None;
    let mut size = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Name: ").filter(|rest| rest.contains('(')) {
            name = Some(rest.split(" (").next().unwrap().to_owned());
        } else if let Some(rest) = line.strip_prefix("VirtualSize: ") {
            size = u32::from_str_radix(rest.trim_start_matches("0x"), 16).ok();
        } else if let Some(rest) = line.strip_prefix("VirtualAddress: ")
            && let (Some(n), Some(s)) = (name.take(), size.take())
        {
            out.push((n, u32::from_str_radix(rest.trim_start_matches("0x"), 16).unwrap(), s));
        }
    }
    out
}

fn oracle_imports(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut dll = String::new();
    let mut in_import = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "Import {" || trimmed == "DelayImport {" {
            in_import = true;
        } else if in_import && trimmed == "}" {
            in_import = false;
        } else if in_import {
            if let Some(rest) = trimmed.strip_prefix("Name: ") {
                rest.clone_into(&mut dll);
            } else if let Some(rest) = trimmed.strip_prefix("Symbol: ") {
                out.push((dll.clone(), rest.split(" (").next().unwrap().to_owned()));
            }
        }
    }
    out
}

#[test]
fn agrees_with_llvm_readobj() {
    let names = ["hello64.exe", "hello32.exe", "control64.exe", "control32.exe", "exports64.dll", "exports32.dll"];
    let mut compared = 0;
    for name in names {
        let Some(text) = readobj(name) else {
            eprintln!("llvm-readobj is not on the PATH: the oracle comparison is skipped");
            return;
        };
        let image = load(name);
        let ours: Vec<_> = image.sections.iter().map(|s| (s.name.clone(), s.virtual_address, s.virtual_size)).collect();
        assert_eq!(ours, oracle_sections(&text), "{name}: sections");
        let mut ours: Vec<_> = image.imports.iter().map(|i| (i.dll.clone(), i.display_name())).collect();
        let mut theirs = oracle_imports(&text);
        ours.sort();
        theirs.sort();
        assert_eq!(ours, theirs, "{name}: imports");
        compared += 1;
    }
    assert_eq!(compared, names.len());
}

/// `llvm-readobj` over an ELF file prints `Entry: 0x20200` in the header, `Name: .text (33)`,
/// `Address: 0x20200` and `Size: 1580` per section, and `GP: 0x38850` in the MIPS register information.
#[test]
fn the_mips_control_agrees_with_llvm_readobj() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/mips/control");
    let Some(output) = Command::new("llvm-readobj")
        .args(["--file-headers", "--sections", "--arch-specific"])
        .arg(&path)
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        eprintln!("llvm-readobj is not on the PATH: the oracle comparison is skipped");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let hex = |rest: &str| u64::from_str_radix(rest.trim().trim_start_matches("0x"), 16).unwrap();
    let (mut entry, mut gp, mut sections, mut name, mut address) = (None, None, Vec::new(), None, None);
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Entry: ") {
            entry = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("GP: ") {
            gp = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("Name: ") {
            name = Some(rest.split(" (").next().unwrap().to_owned());
        } else if let Some(rest) = line.strip_prefix("Address: ") {
            address = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("Size: ")
            && let (Some(n), Some(a)) = (name.take(), address.take())
        {
            let size: u32 = rest.parse().unwrap();
            if a != 0 && size != 0 {
                sections.push((n, a, size));
            }
        }
    }

    let image = ra_asm_pe::load(&path).unwrap();
    assert_eq!(image.machine(), Machine::Mips);
    assert!(!image.big_endian());
    assert_eq!(image.entry_point(), entry);
    assert_eq!(image.global_pointer, gp);
    let ours: Vec<_> = image.sections.iter().map(|s| (s.name.clone(), image.va(s.virtual_address), s.virtual_size)).collect();
    assert_eq!(ours, sections);
}

/// The PSP fixture, a PRX linked at zero: loaded at the user loader's address, its relocations
/// written over the words, its module information read and every import named from its NID.
#[test]
fn the_psp_hello_loads_at_the_user_address_with_its_imports_named() {
    const LOAD: u64 = 0x0880_4000;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/psp/hello.prx");
    let image = ra_asm_pe::load(&path).unwrap();
    let unapplied: Vec<_> = image.warnings.iter().filter(|w| w.contains("PRX")).collect();
    assert!(unapplied.is_empty(), "{unapplied:?}");
    assert_eq!(image.machine(), Machine::Mips);
    assert_eq!(image.image_base(), LOAD);
    assert_eq!(image.entry_point(), Some(LOAD + 0x150));

    let prx = image.elf.as_ref().unwrap().prx.as_ref().unwrap();
    assert_eq!((prx.name.as_str(), prx.version, prx.is_kernel(), prx.load), ("hello", (1, 0), false, LOAD));
    assert_eq!(prx.gp, LOAD + 0x2_7ba0);
    assert_eq!(image.global_pointer, Some(prx.gp));
    // The file's 32, 26, HI16 and LO16 records, every one applied.
    assert_eq!(prx.relocations.len(), 3835);

    // The module information holds `$gp` and its tables' bounds as addresses, which the
    // relocations moved to the load address.
    let info = image.va(image.sections.iter().find(|s| s.name == ".rodata.sceModuleInfo").unwrap().virtual_address);
    assert_eq!(info, LOAD + 0x1_dba0);
    let words: Vec<u64> = (0..5).map(|i| u64::from(image.u32(info + 32 + 4 * i).unwrap())).collect();
    assert_eq!(words, [prx.gp, LOAD + 0x1_dac8, LOAD + 0x1_dad8, LOAD + 0x1_dae0, LOAD + 0x1_db94]);

    let libraries: Vec<_> = prx.imports.iter().map(|l| (l.name.as_str(), l.functions.len())).collect();
    assert_eq!(
        libraries,
        [
            ("sceUtility", 1),
            ("sceNetInet", 4),
            ("IoFileMgrForUser", 9),
            ("Kernel_Library", 3),
            ("ModuleMgrForUser", 1),
            ("StdioForUser", 3),
            ("SysMemUserForUser", 4),
            ("ThreadManForUser", 21),
            ("LoadExecForUser", 1)
        ]
    );
    for library in &prx.imports {
        for f in &library.functions {
            assert!(ra_asm_pe::elf::psp_nid_name(&library.name, f.nid).is_some(), "{} {:#010x} has no name", library.name, f.nid);
        }
    }
    assert_eq!(image.imports.len(), 47);
    assert_eq!(image.imports[0].iat_va, LOAD + 0x1_d94c);
    for (dll, name) in [("IoFileMgrForUser", "sceIoWrite"), ("LoadExecForUser", "sceKernelExitGame")] {
        let import = image.imports.iter().find(|i| i.name.as_deref() == Some(name)).unwrap_or_else(|| panic!("no import {name}"));
        assert_eq!(import.dll, dll);
        assert_eq!(image.section_of(import.iat_va).unwrap().name, ".sceStub.text");
    }

    let exports = image.exports.as_ref().unwrap();
    assert_eq!(exports.dll_name, "hello");
    let export = |name: &str| exports.exports.iter().find(|e| e.name.as_deref() == Some(name)).and_then(|e| e.va);
    assert_eq!(export("module_start"), image.entry_point());
    assert_eq!(export("module_info"), Some(info));
}

// endregion

// region The PlayStation

fn psx_hello() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/psx/hello.exe")
}

/// The PSn00bSDK fixture: its text at the header's address, the entry at its `pc` (the SDK's
/// `_start`, `0x80010094` in the ELF it was made from), and no `gp` in the header, which the start
/// routine sets.
#[test]
fn the_psx_hello_maps_its_text_at_the_header_address() {
    let bytes = std::fs::read(psx_hello()).unwrap();
    let image = ra_asm_pe::load(&psx_hello()).unwrap();
    assert!(image.warnings.is_empty(), "{:?}", image.warnings);
    let exe = image.psx.as_ref().expect("a PS-X EXE");
    assert_eq!((exe.pc, exe.gp, exe.text), (0x8001_0094, 0, (0x8001_0000, 0x800)));
    assert_eq!(image.machine(), Machine::Mips);
    assert!(!image.is_64() && !image.big_endian());
    assert_eq!(image.platform(), Some("psx"));
    assert_eq!(image.image_base(), 0x8001_0000);
    assert_eq!(image.entry_point(), Some(0x8001_0094));
    assert_eq!(image.global_pointer, None);
    assert_eq!(image.sections.len(), 1);
    assert!(image.is_code(0x8001_0094));
    // The text is the file after the 2 KiB header, byte for byte.
    assert_eq!(image.read(0x8001_0000, 0x800).unwrap(), &bytes[0x800..0x1000]);
    assert!(image.read(0x8001_0800, 1).is_err(), "the text ends at its size");
    assert!(image.read(0x8000_fffc, 4).is_err(), "nothing of the image lies below the text");

    // The other fixtures of the SDK load the same way.
    for name in ["hello_psx.exe", "gte_psx.exe"] {
        let other = load(name);
        assert_eq!(other.platform(), Some("psx"), "{name}");
        assert!(other.is_code(other.entry_point().unwrap()), "{name}");
    }
}

/// RAM reads the same through `kuseg`, `kseg0` and `kseg1`; the scratchpad and the hardware
/// registers are places of the map that the image does not hold.
#[test]
fn the_psx_memory_map_folds_the_mirrors_of_ram() {
    use ra_asm_format::psx::Region;
    let image = ra_asm_pe::load(&psx_hello()).unwrap();
    let word = image.u32(0x8001_0094).unwrap();
    for mirror in [0x0001_0094, 0xa001_0094] {
        assert_eq!(image.u32(mirror).unwrap(), word, "{mirror:#x}");
        assert_eq!(image.rva(mirror), image.rva(0x8001_0094), "{mirror:#x}");
    }
    assert_eq!(image.memory_region(0xa001_0094), Some((Region::Ram, 0x8001_0094)));
    assert_eq!(image.memory_region(0x1f80_0010), Some((Region::Scratchpad, 0x1f80_0010)));
    assert_eq!(image.memory_region(0x9f80_0010), Some((Region::Scratchpad, 0x1f80_0010)));
    assert_eq!(image.memory_region(0xbf80_0010), None, "the scratchpad is not on kseg1's bus");
    for gpu in [0x1f80_1810, 0x9f80_1810, 0xbf80_1810] {
        assert_eq!(image.memory_region(gpu), Some((Region::Hardware, 0x1f80_1810)), "{gpu:#x}");
        assert!(image.read(gpu, 4).is_err(), "a device register is no byte of the image");
    }
    assert_eq!(image.memory_region(0xbfc0_0000), Some((Region::Bios, 0x1fc0_0000)));
    assert_eq!(image.memory_region(0xfffe_0130), Some((Region::Hardware, 0xfffe_0130)));
    assert_eq!(image.memory_region(0x4000_0000), None);
    assert_eq!(load("hello64.exe").memory_region(0x1f80_1810), None, "a PE has no console's map");
}

/// A PS-X EXE cut short is refused at the field it lost.
#[test]
fn a_truncated_psx_header_is_refused_with_its_offset() {
    let bytes = std::fs::read(psx_hello()).unwrap();
    for (len, field) in [
        (0x18, "the text address at offset 0x18"),
        (0x400, "the region marker at offset 0x4c"),
        (0x900, "the text at offset 0x800 (0x800 bytes)"),
    ] {
        let error = Image::parse(bytes[..len].to_vec()).unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(field) && text.contains("past the end"), "{len:#x}: {text}");
    }
    let mut outside = bytes.clone();
    outside[0x10..0x14].copy_from_slice(&0x8002_0000u32.to_le_bytes());
    let error = Image::parse(outside).unwrap_err();
    assert_eq!(format!("{error:#}"), "the initial pc 0x80020000 at offset 0x10 does not lie in the text");
}

// endregion

// region The PlayStation 2

fn ps2_hello() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ps2/hello.elf")
}

/// The ps2sdk fixture: an R5900 ELF (n32, MIPS III) linked at `0x00100000`, whose allocated
/// sections, entry point and `gp` are those `llvm-readobj` prints: `Entry: 0x100B48`, per section
/// `Name: .text (27)`, `Flags [ (0x6)`, `Address: 0x100000` and `Size: 121520`, and `GP: 0x128FF0`.
#[test]
fn the_ps2_hello_loads_at_the_ee_address_as_an_r5900_image() {
    use ra_asm_format::elf::MipsAbi;
    let image = ra_asm_pe::load(&ps2_hello()).unwrap();
    assert!(image.warnings.is_empty(), "{:?}", image.warnings);
    assert_eq!(image.machine(), Machine::Mips);
    assert!(!image.is_64() && !image.big_endian());
    assert_eq!(image.platform(), Some("ps2"));
    assert_eq!(image.image_base(), ra_asm_format::elf::ps2::LOAD_ADDRESS);
    let mips = image.elf.as_ref().and_then(|e| e.mips.as_ref()).expect("a MIPS file");
    assert!(mips.is_r5900());
    assert_eq!((mips.abi, mips.arch(), mips.mach()), (MipsAbi::N32, Some("mips3"), Some("r5900")));
    assert!(image.is_code(image.entry_point().unwrap()));

    let Some(output) = Command::new("llvm-readobj")
        .args(["--file-headers", "--sections", "--arch-specific"])
        .arg(ps2_hello())
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        eprintln!("llvm-readobj is not on the PATH: the oracle comparison is skipped");
        return;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let hex = |rest: &str| u64::from_str_radix(rest.trim().trim_start_matches("0x"), 16).unwrap();
    let (mut entry, mut gp, mut sections) = (None, None, Vec::new());
    let (mut name, mut alloc, mut address) = (None, false, None);
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Entry: ") {
            entry = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("GP: ") {
            gp = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("Name: ") {
            name = Some(rest.split(" (").next().unwrap().to_owned());
        } else if let Some(rest) = line.strip_prefix("Flags [ (")
            && name.is_some()
        {
            alloc = hex(rest.trim_end_matches(')')) & 0x2 != 0;
        } else if let Some(rest) = line.strip_prefix("Address: ") {
            address = Some(hex(rest));
        } else if let Some(rest) = line.strip_prefix("Size: ")
            && let (Some(n), Some(a)) = (name.take(), address.take())
        {
            if alloc {
                sections.push((n, a, rest.parse::<u32>().unwrap()));
            }
        }
    }
    assert_eq!(image.entry_point(), entry);
    assert_eq!(image.global_pointer, gp);
    let ours: Vec<_> = image.sections.iter().map(|s| (s.name.clone(), image.va(s.virtual_address), s.virtual_size)).collect();
    assert_eq!(ours, sections);
}

/// RAM reads the same through `kuseg`, `kseg0`, `kseg1` and the two uncached windows, and through
/// a `kseg0` address sign-extended to 64 bits; the scratchpad, the registers and the BIOS are
/// places of the map that the image does not hold.
#[test]
fn the_ps2_memory_map_folds_the_mirrors_of_ram() {
    use ra_asm_format::psx::Region;
    let image = ra_asm_pe::load(&ps2_hello()).unwrap();
    let entry = image.entry_point().unwrap();
    let word = image.u32(entry).unwrap();
    for mirror in [0x8000_0000, 0xa000_0000, 0x2000_0000, 0x3000_0000, 0xffff_ffff_8000_0000] {
        assert_eq!(image.u32(mirror + entry).unwrap(), word, "{:#x}", mirror + entry);
        assert_eq!(image.rva(mirror + entry), image.rva(entry), "{:#x}", mirror + entry);
        assert_eq!(image.memory_region(mirror + entry), Some((Region::Ram, entry)), "{:#x}", mirror + entry);
    }
    assert_eq!(image.memory_region(0x01ff_fffc), Some((Region::Ram, 0x01ff_fffc)));
    assert_eq!(image.memory_region(0x2200_0000), None, "RAM is 32 MiB");
    assert_eq!(image.memory_region(0x7000_3ff0), Some((Region::Scratchpad, 0x7000_3ff0)));
    assert_eq!(image.memory_region(0x7000_4000), None);
    // The serial port's transmit FIFO, which the fixture writes, and the vector units' memory.
    for device in [0x1000_f180, 0xb000_f180, 0x1100_0000] {
        let folded = device & 0x1fff_ffff;
        assert_eq!(image.memory_region(device), Some((Region::Hardware, folded)), "{device:#x}");
        assert!(image.read(device, 4).is_err(), "a device register is no byte of the image");
    }
    assert_eq!(image.memory_region(0x1200_0000), None, "the hardware ends at 0x12000000");
    assert_eq!(image.memory_region(0xbfc0_0000), Some((Region::Bios, 0x1fc0_0000)));
    assert_eq!(image.memory_region(0x4000_0000), None);
    assert_eq!(ra_asm_pe::load(&psx_hello()).unwrap().memory_region(0x7000_0000), None, "the PSX has no scratchpad there");
}

/// A program linked for `kseg0`, as the boot ROM's kernel is, is at the addresses it names itself
/// by; a low address is another program's.
#[test]
fn a_ps2_kernel_is_in_kseg0() {
    use ra_asm_format::psx::Region;
    let mut file = std::fs::read(ps2_hello()).unwrap();
    let word = |file: &[u8], at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    let entry = word(&file, 24) | 0x8000_0000;
    file[24..28].copy_from_slice(&entry.to_le_bytes());
    let (heads, sections) = (word(&file, 28) as usize, word(&file, 32) as usize);
    let count = |at: usize| usize::from(u16::from_le_bytes([file[at], file[at + 1]]));
    let mut places: Vec<usize> = (0..count(44)).flat_map(|n| [heads + n * 32 + 8, heads + n * 32 + 12]).collect();
    places.extend((0..count(48)).map(|n| sections + n * 40 + 12).filter(|at| word(&file, *at) != 0));
    for at in places {
        let there = word(&file, at) | 0x8000_0000;
        file[at..at + 4].copy_from_slice(&there.to_le_bytes());
    }
    let image = Image::parse(file).unwrap();
    assert_eq!(image.entry_point(), Some(u64::from(entry)));
    assert_eq!(image.memory_region(u64::from(entry)), Some((Region::Ram, u64::from(entry))));
    assert_eq!(image.memory_region(0x10_0000), Some((Region::Ram, 0x10_0000)));
    assert_eq!(image.memory_region(0xb000_f180), Some((Region::Hardware, 0x1000_f180)));
}

// endregion

// region The Dreamcast

fn dc_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/dc").join(name)
}

/// The KallistiOS fixture, `1ST_READ.BIN`: the whole file at `0x8c010000`, entered at its first
/// byte (KOS's `start`, the ELF's entry), its greeting where `grep -boa` finds it in the file.
#[test]
fn the_dreamcast_boot_program_maps_whole_at_the_boot_address() {
    let path = dc_fixture("1ST_READ.BIN");
    let bytes = std::fs::read(&path).unwrap();
    let image = ra_asm_pe::load(&path).unwrap();
    assert!(image.warnings.is_empty(), "{:?}", image.warnings);
    assert_eq!(image.dreamcast, Some(ra_asm_format::dreamcast::Boot { scrambled: false }));
    assert_eq!(image.machine(), Machine::Sh4);
    assert!(!image.is_64() && !image.big_endian());
    assert_eq!(image.platform(), Some("dreamcast"));
    assert_eq!(image.image_base(), 0x8c01_0000);
    assert_eq!(image.entry_point(), Some(0x8c01_0000));
    assert_eq!(image.size_of_image() as usize, bytes.len());
    assert!(image.is_code(0x8c01_0000));
    assert_eq!(image.read(0x8c01_0000, bytes.len()).unwrap(), &bytes[..]);
    assert!(image.read(0x8c01_0000 + bytes.len() as u64, 1).is_err(), "the image ends with the file");
    assert!(image.read(0x8c00_fffc, 4).is_err(), "nothing of the image lies below the base");
    let greeting = b"hello from the sh-4";
    assert_eq!(image.read(0x8c03_a064, greeting.len()).unwrap(), greeting);
}

/// The scrambled form `scramble` made from the same file maps to the same image.
#[test]
fn the_scrambled_boot_program_unscrambles_to_the_plain_one() {
    let plain = std::fs::read(dc_fixture("1ST_READ.BIN")).unwrap();
    let scrambled = std::fs::read(dc_fixture("1ST_READ.scrambled")).unwrap();
    assert_ne!(scrambled, plain);
    assert_eq!(ra_asm_format::dreamcast::unscramble(&scrambled), plain);
    assert_eq!(ra_asm_format::dreamcast::scramble(&plain), scrambled);
    let image = Image::dreamcast(scrambled, true).unwrap();
    assert_eq!(image.dreamcast, Some(ra_asm_format::dreamcast::Boot { scrambled: true }));
    assert_eq!(image.read(0x8c01_0000, plain.len()).unwrap(), &plain[..]);
}

/// RAM reads the same through `P1` and `P2`; the Holly registers, the store queues and the
/// control registers are places of the map that the image does not hold.
#[test]
fn the_dreamcast_memory_map_folds_the_mirrors_of_ram() {
    use ra_asm_format::psx::Region;
    let image = ra_asm_pe::load(&dc_fixture("1ST_READ.BIN")).unwrap();
    let word = image.u32(0x8c01_0000).unwrap();
    assert_eq!(image.u32(0xac01_0000).unwrap(), word);
    assert_eq!(image.rva(0xac01_0000), Some(0));
    assert_eq!(image.memory_region(0xac01_0000), Some((Region::Ram, 0x8c01_0000)));
    assert_eq!(image.memory_region(0x0c01_0000), None, "P0 is the MMU's");
    for (va, region, folded) in [
        (0xa05f_8000, Region::Hardware, 0xa05f_8000),
        (0x805f_6900, Region::Hardware, 0xa05f_6900),
        (0xe000_0000, Region::StoreQueue, 0xe000_0000),
        (0xffe8_000c, Region::Hardware, 0xffe8_000c),
    ] {
        assert_eq!(image.memory_region(va), Some((region, folded)), "{va:#x}");
        assert!(image.read(va, 4).is_err(), "{va:#x} is no byte of the image");
    }
    assert_eq!(image.memory_region(0xa000_0000), Some((Region::Bios, 0xa000_0000)));
}

/// A file too large for the RAM above the base, or an empty one, is no boot program.
#[test]
fn a_boot_program_that_does_not_fit_is_refused() {
    assert!(Image::dreamcast(Vec::new(), false).is_err());
    let error = Image::dreamcast(vec![0; 0xff_0001], false).unwrap_err();
    assert_eq!(format!("{error:#}"), "the boot program's 0xff0001 bytes do not fit in the 0xff0000 bytes of RAM above 0x8c010000");
}

/// The IOP module fixture, an IRX linked at zero: loaded at the reader's address, its `.iopmod`
/// header and `IRX_ID` read, its relocations applied, and every import stub named from its
/// library's table by its ordinal.
#[test]
fn the_iop_hello_loads_with_its_imports_and_exports_named() {
    const LOAD: u64 = 0x0010_0000;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ps2/hello.irx");
    let image = ra_asm_pe::load(&path).unwrap();
    let unapplied: Vec<_> = image.warnings.iter().filter(|w| w.contains("PRX") || w.contains("IRX")).collect();
    assert!(unapplied.is_empty(), "{unapplied:?}");
    assert_eq!(image.machine(), Machine::Mips);
    assert_eq!(image.platform(), Some("iop"));
    assert_eq!(image.entry_point(), Some(LOAD + 0x174));

    let irx = image.elf.as_ref().unwrap().irx.as_ref().unwrap();
    assert_eq!((irx.name.as_str(), irx.version, irx.load), ("hello", 0x101, LOAD));

    // `exports.tab`: `_start`, `_retonly` three times and `hello_version`, under the module's name.
    let [hello] = irx.exports.as_slice() else { panic!("{:?}", irx.exports) };
    assert_eq!((hello.name.as_str(), hello.version, hello.table), ("hello", 0x101, (LOAD, LOAD + 0x2c)));
    let exported: Vec<u64> = hello.functions.iter().map(|f| f.address - LOAD).collect();
    assert_eq!(exported, [0x174, 0x2c, 0x2c, 0x2c, 0x16c]);
    let table = image.exports.as_ref().unwrap();
    assert_eq!(table.dll_name, "hello");
    assert_eq!(
        table.exports.iter().map(|e| e.name.as_deref().unwrap()).collect::<Vec<_>>(),
        ["hello_0", "hello_1", "hello_2", "hello_3", "hello_4"]
    );

    // `imports.lst`, a stub per function in its order.
    let libraries: Vec<_> = irx.imports.iter().map(|l| (l.name.as_str(), l.functions.len())).collect();
    assert_eq!(libraries, [("loadcore", 1), ("sifcmd", 4), ("stdio", 1), ("thbase", 3)]);
    let named: Vec<_> = image.imports.iter().map(|i| (i.iat_va - LOAD, i.dll.as_str(), i.name.as_deref().unwrap())).collect();
    assert_eq!(
        named,
        [
            (0x214, "loadcore", "RegisterLibraryEntries"),
            (0x238, "sifcmd", "sceSifInitRpc"),
            (0x240, "sifcmd", "sceSifRegisterRpc"),
            (0x248, "sifcmd", "sceSifSetRpcQueue"),
            (0x250, "sifcmd", "sceSifRpcLoop"),
            (0x274, "stdio", "printf"),
            (0x298, "thbase", "CreateThread"),
            (0x2a0, "thbase", "StartThread"),
            (0x2a8, "thbase", "GetThreadId"),
        ]
    );
    // The relocations moved the dispatcher's address the server registers to the load address.
    let (high, low) = (image.u32(LOAD + 0xfc).unwrap(), image.u32(LOAD + 0x11c).unwrap());
    assert_eq!(((high << 16) as i32 + i32::from(low as u16 as i16)) as u64, LOAD + 0x90);
}

// endregion

// region The Nintendo 64

fn n64_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/n64").join(name)
}

/// The libdragon fixture: libdragon's boot code, of no Nintendo CIC, loads the ELF file it finds
/// at ROM offset `0x1d00` by its segments, so the program lands where `hello.elf` links it
/// (`nm`: `_start` at `0x80000400`, `main` at `0x8000ea00`) and every allocated section of
/// `hello.elf` reads the same in the ROM's image.
#[test]
fn the_n64_hello_maps_its_program_where_its_elf_links_it() {
    use ra_asm_format::n64::{Boot, Order};
    let rom = ra_asm_pe::load(&n64_fixture("hello.z64")).unwrap();
    assert!(rom.warnings.is_empty(), "{:?}", rom.warnings);
    let header = rom.n64.as_ref().expect("a cartridge ROM");
    assert_eq!((header.order, header.title.as_str(), header.entry), (Order::Z64, "rhipper hello", 0x8000_0400));
    assert_eq!((header.cic, header.boot), (None, Boot::Elf { offset: 0x1d00 }));
    assert_eq!(rom.machine(), Machine::Mips);
    assert!(!rom.is_64() && rom.big_endian());
    assert_eq!(rom.platform(), Some("n64"));

    let elf = ra_asm_pe::load(&n64_fixture("hello.elf")).unwrap();
    assert_eq!(rom.entry_point(), Some(0x8000_0400));
    assert_eq!(rom.entry_point(), elf.entry_point());
    // `_start` is an assembler label of no function type, which the function symbols leave out; the
    // ELF's entry point is its address.
    let symbol = |name: &str| if name == "_start" { elf.entry_point() } else { elf.symbols.iter().find(|s| s.name == name).map(|s| s.va) };
    assert_eq!(symbol("main"), Some(0x8000_ea00));
    for name in ["_start", "main", "debug_init_emulog"] {
        let va = symbol(name).unwrap_or_else(|| panic!("no {name} in hello.elf"));
        assert!(rom.is_code(va), "{name} at {va:#x}");
        assert_eq!(rom.read(va, 32).unwrap(), elf.read(va, 32).unwrap(), "{name} at {va:#x}");
    }
    for section in &elf.sections {
        let va = elf.va(section.virtual_address);
        let size = section.virtual_size as usize;
        assert_eq!(rom.read(va, size).unwrap(), elf.read(va, size).unwrap(), "{} at {va:#x}", section.name);
    }
    assert_eq!(rom.u32(0x8000_ea00).unwrap(), elf.u32(0x8000_ea00).unwrap());
}

/// The `.v64` and `.n64` dumps of the same ROM, made here, fold back to the `.z64` order and map
/// the same image.
#[test]
fn the_swapped_dumps_of_the_n64_hello_load_identically() {
    use ra_asm_format::n64::Order;
    let z64 = std::fs::read(n64_fixture("hello.z64")).unwrap();
    let expected = Image::parse(z64.clone()).unwrap();
    let swapped = |unit: usize| -> Vec<u8> { z64.chunks(unit).flat_map(|c| c.iter().rev().copied()).collect() };
    for (bytes, order) in [(swapped(2), Order::V64), (swapped(4), Order::N64)] {
        assert_ne!(bytes, z64);
        let image = Image::parse(bytes).unwrap();
        assert_eq!(image.n64.as_ref().map(|r| r.order), Some(order));
        assert_eq!(image.file(), &z64[..], "{order:?}");
        assert_eq!(image.entry_point(), expected.entry_point(), "{order:?}");
        let layout = |i: &Image| i.sections.iter().map(|s| (s.name.clone(), i.va(s.virtual_address), s.virtual_size)).collect::<Vec<_>>();
        assert_eq!(layout(&image), layout(&expected), "{order:?}");
        assert_eq!(image.mapped(), expected.mapped(), "{order:?}");
    }
}

/// RDRAM reads the same through `kseg0` and `kseg1`; the RCP's registers and the cartridge domain,
/// where `debugf` writes the ISViewer buffer, are places of the map that the image does not hold.
#[test]
fn the_n64_memory_map_folds_the_mirrors_of_rdram() {
    use ra_asm_format::psx::Region;
    let image = ra_asm_pe::load(&n64_fixture("hello.z64")).unwrap();
    let main = 0x8000_ea00;
    let word = image.u32(main).unwrap();
    for mirror in [main, 0xa000_ea00, 0xffff_ffff_a000_ea00] {
        assert_eq!(image.u32(mirror).unwrap(), word, "{mirror:#x}");
        assert_eq!(image.memory_region(mirror), Some((Region::Ram, main)), "{mirror:#x}");
    }
    assert_eq!(image.memory_region(0x0000_ea00), None, "kuseg is the TLB's");
    for (device, folded) in [(0xa440_0010, 0xa440_0010), (0x8480_0018, 0xa480_0018), (0xb3ff_0020, 0xb3ff_0020)] {
        assert_eq!(image.memory_region(device), Some((Region::Hardware, folded)), "{device:#x}");
        assert!(image.read(device, 4).is_err(), "a device register is no byte of the image");
    }
    assert_eq!(ra_asm_pe::load(&n64_fixture("hello.elf")).unwrap().memory_region(main), None, "the ELF alone names no console");
}

// endregion
