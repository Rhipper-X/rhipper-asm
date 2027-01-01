//! A Nintendo 64 program of our own from assembly text to a ROM, with no other toolchain, and
//! the ROM run on the repository's machine.
//!
//! The machine does not run a ROM's boot code: it brings the program in as the boot code would,
//! so the ROM here carries none. Where a console maker's boot code is at hand (a file of the
//! ROM's bytes `0x40` to `0x1000`, named by `RA_N64_BOOT_CODE`), a second test packages under it
//! and checks the checksums the packager then writes.

mod common;

use ra_asm_chain::{Built, Source, Target, build};
use ra_asm_format::n64::{Boot, Order, PROGRAM_OFFSET, Rom};

const SOURCES: [Source<'static>; 3] = [
    Source { name: "start.s", text: include_str!("n64/start.s") },
    Source { name: "main.s", text: include_str!("n64/main.s") },
    Source { name: "sum.s", text: include_str!("n64/sum.s") },
];

fn built(boot_code: &[u8]) -> Built {
    build(&Target::N64 { title: "CHAIN FIXTURE", boot_code }, &SOURCES).unwrap_or_else(|error| panic!("{error:#}"))
}

#[test]
fn the_sources_link_where_the_console_loads_a_program() {
    let Built { file, image } = built(&[]);
    assert_eq!((image.entry, image.symbol("_start")), (0x8000_0400, Some(0x8000_0400)));
    let text = image.segment(".text").expect("the code");
    assert_eq!(text.address, 0x8000_0400);
    // Every object's code is in the one segment, in the order of the sources.
    let (main, checksum, spin) = (image.symbol("main").unwrap(), image.symbol("checksum").unwrap(), image.symbol("spin").unwrap());
    assert!(text.address < spin && spin < main && main < checksum && checksum < text.end(), "{}", image.map);
    // The table is in the read-only data, as the source wrote it.
    let rodata = image.segment(".rodata").expect("the read-only data");
    assert_eq!(image.symbol("table"), Some(rodata.address));
    let table: Vec<u8> = common::TABLE.iter().flat_map(|word| word.to_be_bytes()).collect();
    assert_eq!(rodata.bytes, table);
    // The stack and the counter are zeroed storage, which the ROM does not carry.
    let bss = image.segment(".bss").expect("the zeroed storage");
    assert!(bss.zeroed() && bss.size >= 4096 + 4);
    // The names the program's start clears between are the layout's: from the end of the data,
    // before the storage's own alignment, to the end of the storage.
    let data = image.segment(".data").expect("the data");
    let (from, to) = (image.symbol("__bss_start").unwrap(), image.symbol("__bss_end").unwrap());
    assert!(data.end() <= from && from <= bss.address && to == bss.end(), "{}", image.map);

    // The ROM: the header, no boot code, and the program flat at offset 0x1000.
    let rom = Rom::parse(&file, Order::Z64).unwrap();
    assert_eq!((rom.title.as_str(), rom.entry, rom.cic), ("CHAIN FIXTURE", 0x8000_0400, None));
    assert_eq!(rom.boot, Boot::Flat { address: 0x8000_0400, size: 0x10_0000 });
    assert_eq!(&file[PROGRAM_OFFSET..PROGRAM_OFFSET + text.bytes.len()], &text.bytes[..]);
    let at = PROGRAM_OFFSET + (rodata.address - text.address) as usize;
    assert_eq!(&file[at..at + table.len()], &table[..]);
}

#[test]
fn the_rom_runs_on_the_machine_and_leaves_its_results() {
    use ra_asm_lift::run::{Capture, Console, Options};
    let Built { file, .. } = built(&[]);
    let image = ra_asm_pe::Image::parse(file).unwrap();
    assert_eq!(image.platform(), Some("n64"));
    let analysis = ra_asm_analysis::analyze(&image);
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, options);
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Machine);
    let signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);

    // Two frames of the video interface, and no more than this many instructions of the IR.
    let capture = Capture::new().limit(2).keep(&[2]);
    let console = Console { capture: Some(capture.clone()), ..Console::default() };
    let options = Options { console: Some(console), limit: 200_000_000, ..Options::default() };
    let outcome = ra_asm_lift::run::run(&image, &lifted, &signatures, &options).unwrap();
    assert_eq!((outcome.exit, &outcome.stop), (0, &None), "the run ends with its second frame, after {} steps", outcome.steps);

    // The five results as the program read them back from its memory.
    let printed: Vec<u8> = common::results().iter().flat_map(|word| word.to_be_bytes()).collect();
    assert_eq!(outcome.output, printed);

    // The frame buffer in RDRAM as the video interface shows it.
    let kept = capture.lock();
    let frame = kept.kept.get(&2).expect("the second frame was presented");
    assert_eq!(frame.width, 320);
    let at = |x: usize, y: usize| frame.pixels[y * 320 + x];
    assert_eq!((at(0, 0), at(31, 0), at(32, 0), at(63, 0)), (0, 0x00ff_0000, 0, 0x00ff_0000), "the ramp of red");
    assert!(at(1, 0) > at(0, 0) && at(30, 0) > at(1, 0), "the ramp rises");
    assert_eq!((at(0, 1), at(319, 1), at(0, 2)), (0x0000_00ff, 0x0000_00ff, 0), "the line of blue, and nothing below it");
}

/// Under a console maker's boot code the ROM has the checksums that boot code checks. The boot
/// code is the user's own file; without it the test has nothing to check.
#[test]
fn under_a_cic_s_boot_code_the_header_has_the_checksums() {
    let Some(path) = std::env::var_os("RA_N64_BOOT_CODE") else { return };
    let boot_code = std::fs::read(&path).unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let Built { file, .. } = built(&boot_code);
    let rom = Rom::parse(&file, Order::Z64).unwrap();
    let cic = rom.cic.expect("the boot code is a Nintendo CIC's");
    assert_eq!(rom.boot, Boot::Flat { address: 0x8000_0400, size: 0x10_0000 });
    assert_eq!(Some(rom.checksums), ra_asm_pack::n64::checksums(&file, cic));
    assert_eq!(&file[0x40..0x40 + boot_code.len()], &boot_code[..]);
}
