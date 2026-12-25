//! The lift of images built here, word by word.

use crate::{DISPLACED, LiftOptions, Loaded, RaiseLevel, Whole};

/// Where both programs of [`a_displaced_program_is_the_one_while_its_bytes_are_in_ram`] run.
pub(crate) const AT: u32 = 0x8003_0000;

/// Writes `words` into `bytes` from `from`.
fn put(bytes: &mut [u8], from: usize, words: &[u32]) {
    for (i, word) in words.iter().enumerate() {
        bytes[from + 4 * i..from + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// The text of a program at [`AT`]: its entry calls the function at `callee` past it, which
/// returns `value`, and then waits.
pub(crate) fn program(callee: u32, value: u16) -> Vec<u8> {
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
pub(crate) fn rom(shell: &[u8]) -> Vec<u8> {
    let mut rom = vec![0u8; 0x8_0000];
    put(&mut rom, 0, &[0x3c01_1f80, 0x3c04_bfc1, 0x3c05_8003, 0x3406_0100, 0x3c08_8003, 0x0100_f809, 0, 0x1000_ffff, 0]);
    rom[0x1_0000..0x1_0000 + shell.len()].copy_from_slice(shell);
    rom
}

/// A PS-X EXE of `text` at [`AT`], entered at its first word.
pub(crate) fn exe(text: &[u8]) -> Vec<u8> {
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

/// A routine that keeps its caller's place and returns to its caller's caller, through an `ra` it
/// loads from the program's data: the call on it goes through the run, which goes on where it
/// returned to, and one on a function that takes its `ra` back from its stack is a plain call.
#[test]
fn a_call_on_a_routine_that_returns_elsewhere_goes_through_the_run() {
    let mut text = vec![0u8; 0x100];
    let jal = |to: u32| 0x0c00_0000 | (((AT + to) & 0x0fff_ffff) >> 2);
    // jal 0x40; nop; jal 0x80; nop; b .; nop.
    put(&mut text, 0, &[jal(0x40), 0, jal(0x80), 0, 0x1000_ffff, 0]);
    // lui at, 0x8003; sw ra, 0xf0(at); lui ra, 0x8003; lw ra, 0xf4(ra); nop; jr ra; nop.
    put(&mut text, 0x40, &[0x3c01_8003, 0xac3f_00f0, 0x3c1f_8003, 0x8fff_00f4, 0, 0x03e0_0008, 0]);
    // addiu sp, sp, -8; sw ra, 4(sp); lw ra, 4(sp); nop; jr ra; addiu sp, sp, 8.
    put(&mut text, 0x80, &[0x27bd_fff8, 0xafbf_0004, 0x8fbf_0004, 0, 0x03e0_0008, 0x27bd_0008]);
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let loaded = Loaded::new(exe(&text), "program.exe", &[], &[]).expect("the program loads");
    let whole = Whole::lift_with(&image, &[loaded], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let name = |at: u32| lifted.functions.get(&u64::from(AT + at)).unwrap_or_else(|| panic!("no function at {at:#x}"));
    let entry = lifted.module.functions.iter().find(|f| &f.name == name(0)).expect("the entry is lifted");
    let callees: Vec<&str> = entry
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match &i.inst {
            ra_asm_ir::Inst::Call { callee: ra_asm_ir::Callee::Direct(callee), .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    assert!(callees.contains(&"ra_call"), "the call on the routine is the run's: {callees:?}");
    assert!(!callees.contains(&name(0x40).as_str()), "{callees:?}");
    assert!(callees.contains(&name(0x80).as_str()), "the other is a plain call: {callees:?}");
}

/// A thread switched away from goes on at the address of the block it was in. The block a taken
/// branch leaves its function through has its target's, the branch's slot having run, and the
/// blocks of a load in a slot have the branch's, the load having not: none has the slot's, from
/// where the processor would go on past the branch as if it was not taken.
#[test]
fn no_block_goes_on_at_a_delay_slot() {
    let mut text = vec![0u8; 0x100];
    // bgtz a2, 0x40; nop; bgtz a2, 0x20; lw v0, 0(a0); jr ra; nop, and at 0x20: jr ra; nop.
    put(&mut text, 0, &[0x1cc0_000f, 0, 0x1cc0_0005, 0x8c82_0000, 0x03e0_0008, 0]);
    put(&mut text, 0x20, &[0x03e0_0008, 0]);
    put(&mut text, 0x40, &[0x24c6_ffff, 0x03e0_0008, 0]);
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let elsewhere = u64::from(AT + 0x40);
    let loaded = Loaded::new(exe(&text), "program.exe", &[elsewhere], &[elsewhere]).expect("the program loads");
    let whole = Whole::lift_with(&image, &[loaded], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let name = &lifted.functions[&u64::from(AT)];
    let entry = lifted.module.functions.iter().find(|f| &f.name == name).expect("the entry is lifted");
    let at = |hint: &str| {
        let block = entry.blocks.iter().find(|b| b.name.starts_with(hint));
        block.unwrap_or_else(|| panic!("no block {hint}: {:?}", entry.blocks.iter().map(|b| &b.name).collect::<Vec<_>>())).address
    };
    assert_eq!(at("tail_").map(|a| a as u32), Some(AT + 0x40), "the branch's target");
    assert_eq!(at("aligned_").map(|a| a as u32), Some(AT + 8), "the slot's branch");
    for slot in [AT + 4, AT + 12] {
        assert!(entry.blocks.iter().all(|b| b.address.map(|a| a as u32) != Some(slot)), "a block goes on at the slot {slot:#x}");
    }
}

/// A program that leaves room in its file for code it reads from its disc: the call on the room,
/// and the one on the filler past it, go through the run, which looks at what is there by then;
/// lifted as plain calls they would run the blank the file has, on into the filler. A call with
/// no such room before its function stays a plain one.
#[test]
fn a_call_past_a_blank_of_the_file_goes_through_the_run() {
    let mut text = vec![0u8; 0x3000];
    let jal = |to: u32| 0x0c00_0000 | (((AT + to) & 0x0fff_ffff) >> 2);
    // jal 0x80; nop; jal 0x1000; nop; jal 0x2800; nop; b .; nop.
    put(&mut text, 0, &[jal(0x80), 0, jal(0x1000), 0, jal(0x2800), 0, 0x1000_ffff, 0]);
    // jr ra; nop, near and past the blank.
    put(&mut text, 0x80, &[0x03e0_0008, 0]);
    put(&mut text, 0x2800, &[0x03e0_0008, 0]);
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let loaded = Loaded::new(exe(&text), "program.exe", &[], &[]).expect("the program loads");
    let whole = Whole::lift_with(&image, &[loaded], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let entry = &lifted.functions[&u64::from(AT)];
    let entry = lifted.module.functions.iter().find(|f| &f.name == entry).expect("the entry is lifted");
    let callees: Vec<&str> = entry
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match &i.inst {
            ra_asm_ir::Inst::Call { callee: ra_asm_ir::Callee::Direct(callee), .. } => Some(callee.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(callees.iter().filter(|c| **c == "ra_call").count(), 2, "the calls past the blank are the run's: {callees:?}");
    assert!(callees.contains(&lifted.functions[&u64::from(AT + 0x80)].as_str()), "the near one is a plain call: {callees:?}");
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

/// A program some of whose functions a run has is lifted without them: the calls on one, and the
/// code that goes on into one, are the run's to place, and name nothing the module lacks.
#[test]
fn a_program_is_lifted_without_the_functions_a_run_has() {
    let mut text = vec![0u8; 0x100];
    let jal = |to: u32| 0x0c00_0000 | (((AT + to) & 0x0fff_ffff) >> 2);
    // jal 0x40; nop; jal 0x48; nop; b .; nop.
    put(&mut text, 0, &[jal(0x40), 0, jal(0x48), 0, 0x1000_ffff, 0]);
    // At 0x40, `addiu v0, zero, 1; nop`, and on into 0x48: `addiu v1, zero, 2; jr ra; nop`.
    put(&mut text, 0x40, &[0x2402_0001, 0, 0x2403_0002, 0x03e0_0008, 0]);
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let rom = Whole::rom_alone(&image);
    let at = |offset: u32| u64::from(AT + offset);
    let program = Loaded::recorded(AT, &text, "loaded.exe", &[at(0), at(0x40), at(0x48)], &[]).expect("the record is a program");
    let lift = |have: &[u64]| {
        let have = have.iter().copied().collect();
        Whole::lift_program(&image, &rom, &program, &have, LiftOptions::default(), RaiseLevel::Machine).lifted
    };
    let all = lift(&[]);
    let of_program = |lifted: &crate::Lifted| -> Vec<u64> { lifted.resident[0].functions.keys().copied().collect() };
    assert_eq!(of_program(&all), [at(0), at(0x40), at(0x48)]);
    for have in [&[at(0x48)][..], &[at(0x40), at(0x48)], &[at(0), at(0x48)]] {
        let lifted = lift(have);
        let expected: Vec<u64> = of_program(&all).into_iter().filter(|at| !have.contains(at)).collect();
        assert_eq!(of_program(&lifted), expected);
        let named: Vec<&str> = lifted.module.functions.iter().map(|f| f.name.as_str()).collect();
        for f in &lifted.module.functions {
            for i in f.blocks.iter().flat_map(|b| &b.instrs) {
                if let ra_asm_ir::Inst::Call { callee: ra_asm_ir::Callee::Direct(callee), .. } = &i.inst {
                    assert!(!callee.starts_with("F_") || named.contains(&callee.as_str()), "{} calls {callee}, which is not there", f.name);
                }
            }
        }
    }
}
