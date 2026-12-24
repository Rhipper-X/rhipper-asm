//! The lift of images built here, word by word.

use crate::{DISPLACED, LiftOptions, Loaded, RaiseLevel, Whole};

/// Where both programs of [`a_displaced_program_is_the_one_while_its_bytes_are_in_ram`] run.
const AT: u32 = 0x8003_0000;

/// Writes `words` into `bytes` from `from`.
fn put(bytes: &mut [u8], from: usize, words: &[u32]) {
    for (i, word) in words.iter().enumerate() {
        bytes[from + 4 * i..from + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// The text of a program at [`AT`]: its entry calls the function at `callee` past it, which
/// returns `value`, and then waits.
fn program(callee: u32, value: u16) -> Vec<u8> {
    let mut text = vec![0u8; 0x100];
    // jal; nop; b .; nop.
    put(&mut text, 0, &[0x0c00_0000 | (((AT + callee) & 0x0fff_ffff) >> 2), 0, 0x1000_ffff, 0]);
    // addiu v0, zero, value; jr ra; nop.
    put(&mut text, callee as usize, &[0x2402_0000 | u32::from(value), 0x03e0_0008, 0]);
    text
}

/// A BIOS ROM that copies `shell` from its offset 0x10000 to [`AT`] and calls it: its reset code
/// sets the memory control's address first, as a ROM does; then the copy's arguments `lui a0,
/// 0xbfc1; lui a1, 0x8003; ori a2, zero, 0x100`; then `lui t0, 0x8003; jalr t0; nop`, and it waits.
fn rom(shell: &[u8]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x8_0000];
    put(&mut rom, 0, &[0x3c01_1f80, 0x3c04_bfc1, 0x3c05_8003, 0x3406_0100, 0x3c08_8003, 0x0100_f809, 0, 0x1000_ffff, 0]);
    rom[0x1_0000..0x1_0000 + shell.len()].copy_from_slice(shell);
    rom
}

/// A PS-X EXE of `text` at [`AT`], entered at its first word.
fn exe(text: &[u8]) -> Vec<u8> {
    let mut exe = vec![0u8; 0x800];
    exe[..8].copy_from_slice(b"PS-X EXE");
    put(&mut exe, 0x10, &[AT]);
    put(&mut exe, 0x18, &[AT, text.len() as u32]);
    exe.extend_from_slice(text);
    exe
}

/// A program loaded where the ROM's shell runs: the shell's functions are lifted under
/// [`DISPLACED`] addresses beside the program's, and the function at an address is the shell's
/// while the RAM holds the shell's bytes, the program's once the program's were written over
/// them, and the shell's again when they come back. Every function of either is lifted, so none
/// of them is left to the processor while its program is in RAM.
#[test]
fn a_displaced_program_is_the_one_while_its_bytes_are_in_ram() {
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    assert_eq!(image.psx_bios_parts().expect("the ROM's parts").len(), 1, "the ROM keeps its shell for RAM");
    let loaded = Loaded::new(exe(&program(0x20, 2)), "program.exe", &[], &[]).expect("the program loads");
    let whole = Whole::lift_with(&image, &[loaded], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let resident = |tag: u64| {
        lifted
            .resident
            .iter()
            .find(|r| r.tag == tag && r.start == u64::from(AT))
            .unwrap_or_else(|| panic!("no resident program tagged {tag:#x}"))
    };
    let (shell, loaded) = (resident(DISPLACED), resident(0));
    let callee = |part: &crate::Resident| u64::from(AT) + if part.tag == 0 { 0x20 } else { 0x10 };
    for (what, part) in [("the shell", shell), ("the program", loaded)] {
        for at in [u64::from(AT), callee(part)] {
            assert!(part.functions.contains_key(&at), "{what}: no function at {at:#x}");
        }
        for &entry in part.functions.keys() {
            let name = lifted.functions.get(&(part.tag | entry)).unwrap_or_else(|| panic!("{what}: {entry:#x} is no function of the lift"));
            assert!(lifted.module.functions.iter().any(|f| &f.name == name), "{what}: {name} is not lifted");
        }
    }
    let mut ram = vec![0u8; shell.bytes.len().max(loaded.bytes.len())];
    for (what, part, other) in [("the shell", shell, loaded), ("the program over it", loaded, shell), ("the shell again", shell, loaded)] {
        ram.fill(0);
        ram[..part.bytes.len()].copy_from_slice(&part.bytes);
        let read = |start: u64, len: u64| {
            let from = usize::try_from(start - u64::from(AT)).ok()?;
            ram.get(from..from + usize::try_from(len).ok()?).map(<[u8]>::to_vec)
        };
        let function = |at: u64| {
            lifted.resident_function(at, |index, tagged| {
                Ok::<_, ()>(lifted.functions.contains_key(&tagged) && lifted.resident[index].holds(at, read))
            })
        };
        for &entry in part.functions.keys() {
            assert_eq!(function(entry), Ok(Some(part.tag | entry)), "{what}: the function at {entry:#x}");
        }
        // The other's callee lies where the one in RAM has no function: code the lift never saw.
        let theirs = callee(other);
        assert_eq!(function(theirs), Ok(None), "{what}: the other's function at {theirs:#x}");
    }
}

/// Code a run wrote down as its program loaded it, lifted as one more program at the address the
/// ROM's shell and a loaded program share: each of the three is under a tag of its own, every
/// function of each is lifted, and the function at an address is the one of the program whose
/// bytes the RAM holds, as each is written over the one before and the first comes back. The
/// record reads back from its file as code a run loaded, as the port's run reads it.
#[test]
fn loaded_programs_at_one_address_each_run_while_their_bytes_are_in_ram() {
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let game = Loaded::new(exe(&program(0x20, 2)), "program.exe", &[], &[]).expect("the program loads");
    assert!(!game.recorded, "a program off the disc is no record");
    let record =
        Loaded::recorded(AT, &program(0x30, 3), "loaded-1.exe", &[u64::from(AT)], &[]).expect("the record is a program of its own");
    assert!(record.recorded, "a record is one");
    let again = Loaded::new(record.image.file().to_vec(), "loaded-1.exe", &record.entries, &record.continuations).expect("it reads back");
    assert!(again.recorded, "the record's file reads back as code a run loaded");
    let whole = Whole::lift_with(&image, &[game, record], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let at = |tag: u64| {
        lifted
            .resident
            .iter()
            .find(|r| r.tag == tag && r.start == u64::from(AT))
            .unwrap_or_else(|| panic!("no resident program tagged {tag:#x}"))
    };
    // The callee of each program, and the program.
    let programs = [(0x10, "the shell", at(DISPLACED)), (0x20, "the program", at(0)), (0x30, "the record", at(2 * DISPLACED))];
    for &(callee, what, part) in &programs {
        for entry in [u64::from(AT), u64::from(AT) + callee] {
            assert!(part.functions.contains_key(&entry), "{what}: no function at {entry:#x}");
        }
        for &entry in part.functions.keys() {
            let name = lifted.functions.get(&(part.tag | entry)).unwrap_or_else(|| panic!("{what}: {entry:#x} is no function of the lift"));
            assert!(lifted.module.functions.iter().any(|f| &f.name == name), "{what}: {name} is not lifted");
        }
    }
    let mut ram = vec![0u8; programs.iter().map(|(_, _, part)| part.bytes.len()).max().unwrap_or(0)];
    for index in [0, 1, 2, 0] {
        let (_, what, part) = programs[index];
        ram.fill(0);
        ram[..part.bytes.len()].copy_from_slice(&part.bytes);
        let read = |start: u64, len: u64| {
            let from = usize::try_from(start - u64::from(AT)).ok()?;
            ram.get(from..from + usize::try_from(len).ok()?).map(<[u8]>::to_vec)
        };
        let function = |at: u64| {
            lifted.resident_function(at, |index, tagged| {
                Ok::<_, ()>(lifted.functions.contains_key(&tagged) && lifted.resident[index].holds(at, read))
            })
        };
        for &entry in part.functions.keys() {
            assert_eq!(function(entry), Ok(Some(part.tag | entry)), "{what}: the function at {entry:#x}");
        }
        for &(callee, other, _) in programs.iter().filter(|(_, other, _)| *other != what) {
            let theirs = u64::from(AT) + callee;
            assert_eq!(function(theirs), Ok(None), "{what} in RAM: the function of {other} at {theirs:#x}");
        }
    }
}

/// The tables a port holds give its run the lift the port was made with, the ROM's shell, a
/// loaded program and a record among its programs in RAM: the functions, the entry, each
/// program in RAM with its tag and its functions' ranges, the windows and the module. Reading
/// them back lifts nothing, and they write again as they were.
#[test]
fn port_tables_read_back_as_the_lift_without_lifting() {
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let game = Loaded::new(exe(&program(0x20, 2)), "program.exe", &[], &[]).expect("the program loads");
    let record = Loaded::recorded(AT, &program(0x30, 3), "loaded-1.exe", &[u64::from(AT)], &[]).expect("the record loads");
    let whole = Whole::lift_with(&image, &[game, record], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let tables = crate::port::tables(lifted);
    let lifts = crate::LIFTS.with(std::cell::Cell::get);
    assert!(lifts > 0, "the lift was not counted");
    let started = crate::port::start(&tables).expect("the tables read back");
    assert_eq!(crate::LIFTS.with(std::cell::Cell::get), lifts, "the port's start lifted");
    assert_eq!(started.functions, lifted.functions);
    assert_eq!(started.entry, lifted.entry);
    assert!(lifted.resident.len() >= 3, "the shell, the program and the record are code in RAM: {}", lifted.resident.len());
    assert_eq!(started.resident, lifted.resident);
    assert_eq!(started.windows, lifted.windows);
    assert_eq!((started.bits, started.isa, started.standalone), (lifted.bits, lifted.isa, lifted.standalone));
    assert_eq!(started.module.to_ll(), lifted.module.to_ll(), "the module differs");
    assert_eq!(crate::port::tables(&started), tables, "the tables write again otherwise");
}
