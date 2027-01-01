//! The `PlayStation 3`'s processor against a reference one: `testdata/ps3/ppu.elf` runs every
//! instruction a program may use on 32 sets of operands, and what it writes is what the reference
//! processor wrote, `testdata/ps3/ppu.expected` (`testdata/ps3/build.sh` makes both).
//!
//! With `PS3_PPU_RAW` naming the records the reference wrote, a routine that differs shows its
//! first record that does.

use std::path::PathBuf;

use ra_asm_platform::ps3::memory::Memory;
use ra_asm_platform::ps3::ppu::{Ppu, Stop};

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ps3").join(name)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// Runs the program, a static ELF file for Linux, and gives what it wrote to its first two files.
fn run(elf: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut memory = Memory::new();
    let (table, count) = (u64_at(elf, 0x20) as usize, u16::from_be_bytes([elf[0x38], elf[0x39]]) as usize);
    for n in 0..count {
        let at = table + n * 0x38;
        if u32::from_be_bytes(elf[at..at + 4].try_into().unwrap()) != 1 {
            continue;
        }
        let (offset, address) = (u64_at(elf, at + 8) as usize, u64_at(elf, at + 0x10) as u32);
        let (in_file, in_memory) = (u64_at(elf, at + 0x20) as usize, u64_at(elf, at + 0x28) as u32);
        memory.map(address, in_memory);
        assert!(memory.write(address, &elf[offset..offset + in_file]));
    }
    let mut ppu = Ppu::new();
    ppu.pc = u64_at(elf, 0x18) as u32;
    let mut written = (Vec::new(), Vec::new());
    loop {
        match ppu.run(&mut memory, 100_000_000) {
            Stop::Call => match ppu.r[0] {
                1 => return written,
                4 => {
                    let mut bytes = vec![0; ppu.r[5] as usize];
                    assert!(memory.read(ppu.r[4] as u32, &mut bytes));
                    if ppu.r[3] == 1 { &mut written.0 } else { &mut written.1 }.extend(bytes);
                }
                other => panic!("system call {other}"),
            },
            stop => panic!("{stop:x?} at {:#x} after {} instructions", ppu.pc, ppu.steps),
        }
    }
}

#[test]
fn every_instruction_does_what_the_reference_processor_does() {
    let (sums, records) = run(&std::fs::read(data("ppu.elf")).unwrap());
    let expected = std::fs::read(data("ppu.expected")).unwrap();
    let reference = std::env::var_os("PS3_PPU_RAW").map(|path| std::fs::read(path).unwrap());
    assert_eq!(sums.len(), expected.len(), "the number of routines");
    let mut wrong = Vec::new();
    for (n, (ours, theirs)) in sums.chunks(32).zip(expected.chunks(32)).enumerate() {
        if ours == theirs {
            continue;
        }
        let name = String::from_utf8_lossy(&theirs[..24]).trim_end_matches('\0').to_owned();
        let mut line = name;
        if let Some(reference) = &reference {
            let (ours, theirs) = (&records[n * 1024..][..1024], &reference[n * 1024..][..1024]);
            let differing = ours.chunks(32).zip(theirs.chunks(32)).filter(|(a, b)| a != b).count();
            if let Some((record, (a, b))) = ours.chunks(32).zip(theirs.chunks(32)).enumerate().find(|(_, (a, b))| a != b) {
                line = format!("{line}: {differing} records, the first is {record}\n    ours   {a:02x?}\n    theirs {b:02x?}");
            }
        }
        wrong.push(line);
    }
    assert!(wrong.is_empty(), "{} of {} routines differ:\n{}", wrong.len(), expected.len() / 32, wrong.join("\n"));
}
