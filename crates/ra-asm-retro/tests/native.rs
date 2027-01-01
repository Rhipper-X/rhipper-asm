//! Whether the C means what the processors do: every statement there is, built by the host's
//! compiler and run on the same registers and memory as the instruction in the interpreter.
//! Without a `clang` there is nothing to build it with, and the test says so and passes.

use std::fmt::Write;
use std::path::PathBuf;
use std::process::Command;

use ra_asm_retro::code::{Flow, Table};
use ra_asm_retro::{arm, m68k, m6502, sm83, spc700, w65816, z80};

/// A processor under test, with 64 KB of memory.
struct Subject {
    name: &'static str,
    table: &'static Table,
    /// The registers by their names in the C, with their bits. The flags are those of one bit that
    /// a statement may leave alone.
    registers: &'static [(&'static str, u32)],
    flags: &'static [&'static str],
    /// What the header leaves to the program, and what sets up its places.
    extra: &'static str,
    /// Where the instruction is.
    at: u32,
    run: fn(&[u8], u8, &mut [u32], &mut [u8]),
    /// Statements that the C says otherwise or not at all, by how they start.
    skip: &'static [&'static str],
}

const CASES: usize = 24;

fn next(random: &mut u64) -> u32 {
    *random ^= *random << 13;
    *random ^= *random >> 7;
    *random ^= *random << 17;
    (*random >> 16) as u32
}

/// What a run's memory is taken from, at a place that differs.
fn pattern() -> Vec<u8> {
    (0..0x2_0000u32).map(|i| (i.wrapping_mul(0x9e37_79b1) >> 13) as u8).collect()
}

fn sum(memory: &[u8]) -> u32 {
    let words = memory.as_chunks::<8>().0.iter().map(|w| u64::from_le_bytes(*w));
    (words.fold(0x811c_9dc5, |h: u64, w| (h ^ w).wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(29)) >> 32) as u32
}

struct Case {
    text: String,
    bytes: Vec<u8>,
    mode: u8,
    loud: bool,
}

fn check(subject: &Subject) {
    let isa = subject.table.isa;
    let mut random = 0x1234_5678_9abc_def1u64;
    let mut cases = Vec::new();
    for (base, mode) in isa.shapes() {
        for live in [0, 0xffff] {
            let mut bytes = base.clone();
            // The numbers are other ones than zero.
            let Some(empty) = isa.read(&bytes, subject.at, mode, live) else { continue };
            for hole in &empty.holes {
                let value = next(&mut random);
                let before = bytes.clone();
                let near = subject.at + 0x10;
                // The last are what a program counter gives an instruction, which is no choice.
                let tries =
                    [value, value & 0xffff, value & 0x7f, value & 0x7e | 2, value >> 9 & 7, near, 4, 1, subject.at + 8, subject.at + 4];
                let _ = tries.iter().any(|v| {
                    bytes.clone_from(&before);
                    (hole.put)(*v, &mut bytes, hole.at, subject.at)
                });
            }
            let Some(insn) = isa.read(&bytes, subject.at, mode, live) else { continue };
            // One with a star before it is anywhere in the statement.
            let skipped = |s: &&str| s.strip_prefix('*').map_or_else(|| insn.text.starts_with(*s), |inside| insn.text.contains(inside));
            if matches!(insn.flow, Flow::Back | Flow::Out | Flow::Call) || insn.odd || subject.skip.iter().any(skipped) {
                continue;
            }
            let text = match (&insn.cond, insn.flow) {
                (Some(cond), Flow::Goto) => format!("if ({cond}) TAKEN = 1;"),
                (Some(cond), _) => format!("if ({cond}) {};", insn.text),
                (None, Flow::Goto) => continue,
                _ => format!("{};", insn.text),
            };
            cases.push(Case { text, bytes: bytes[..insn.len].to_vec(), mode, loud: live != 0 });
        }
    }
    let folder = std::env::temp_dir().join(format!("ra-asm-retro-native-{}-{}", subject.name, std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let mut c = format!(
        "#include \"{}.h\"\n#include <stdio.h>\n#include <string.h>\nstatic uint8_t memory[65536 + 16];\nstatic unsigned TAKEN;\n{}\n",
        isa.name(),
        subject.extra
    );
    for (name, bits) in subject.registers {
        let kind = match bits {
            1 => "bool",
            8 => "uint8_t",
            16 => "uint16_t",
            _ => "uint32_t",
        };
        // One with a place in another register is no variable of its own.
        if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            let _ = writeln!(c, "{kind} {name};");
        }
    }
    for (i, case) in cases.iter().enumerate() {
        let _ = writeln!(c, "static void t{i}(void) {{ {} }}", case.text);
    }
    c.push_str("static void (*const all[])(void) = {");
    (0..cases.len()).for_each(|i| _ = write!(c, "t{i},"));
    c.push_str("};\nint main(int argc, char **argv) {\n  uint32_t in[64];\n  static uint8_t pattern[131072];\n  for (uint32_t i = 0; i < 131072; i++) pattern[i] = (uint8_t)(i * 0x9e3779b1u >> 13);\n  FILE *file = fopen(argv[1], \"rb\");\n");
    let count = subject.registers.len();
    let _ = writeln!(c, "  while (fread(in, 4, {}, file) == {}) {{", count + 2, count + 2);
    c.push_str("    memcpy(memory, pattern + (in[1] & 0xffff), 65536);\n    memset(memory + 65536, 0, 16);\n    TAKEN = 0;\n");
    for (i, (name, bits)) in subject.registers.iter().enumerate() {
        let _ = writeln!(c, "    {name} = in[{}]{};", i + 2, if *bits == 1 { " & 1" } else { "" });
    }
    c.push_str("    all[in[0]]();\n    uint64_t h = 0x811c9dc5, *w = (uint64_t *)memory;\n    for (uint32_t i = 0; i < 8192; i++) { h = (h ^ w[i]) * 0x9e3779b97f4a7c15u; h = h << 29 | h >> 35; }\n    printf(\"%x %x\", (unsigned)(h >> 32), TAKEN);\n");
    for (name, _) in subject.registers {
        let _ = writeln!(c, "    printf(\" %x\", (unsigned){name});");
    }
    c.push_str("    printf(\"\\n\");\n  }\n}\n");
    let source = folder.join("all.c");
    std::fs::write(&source, c).unwrap();
    std::fs::write(folder.join("retro.h"), include_str!("../src/code/retro.h")).unwrap();
    std::fs::write(folder.join(format!("{}.h", isa.name())), isa.header()).unwrap();
    let program: PathBuf = folder.join("all.exe");
    let built = Command::new("clang").args(["-O1", "-std=c23", "-Wno-everything", "-o"]).arg(&program).arg(&source).output();
    let Ok(built) = built else {
        eprintln!("there is no clang: nothing is compared");
        return;
    };
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr).chars().take(4000).collect::<String>());

    let mut given = Vec::new();
    let mut starts = Vec::new();
    for (i, case) in cases.iter().enumerate() {
        for _ in 0..CASES {
            let seed = next(&mut random);
            let mut registers: Vec<u32> = subject
                .registers
                .iter()
                .map(|(_, bits)| next(&mut random).rotate_left(7) & if *bits == 32 { !0 } else { (1u32 << bits) - 1 })
                .collect();
            settle(subject.registers, case.mode, &mut registers);
            given.extend([i as u32, seed].iter().chain(&registers).flat_map(|w| w.to_le_bytes()));
            starts.push((i, seed, registers));
        }
    }
    let input = folder.join("in");
    std::fs::write(&input, given).unwrap();
    let output = Command::new(&program).arg(&input).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let mut wrong = std::collections::BTreeMap::new();
    let mut memory = vec![0; 0x1_0000];
    let pattern = pattern();
    assert_eq!(text.lines().count(), starts.len(), "the C stopped early");
    for ((case, seed, registers), line) in starts.iter().zip(text.lines()) {
        let case = &cases[*case];
        let found: Vec<u32> = line.split(' ').map(|w| u32::from_str_radix(w, 16).unwrap()).collect();
        memory.copy_from_slice(&pattern[*seed as usize & 0xffff..][..0x1_0000]);
        let mut after = registers.clone();
        after.push(0);
        // The instruction itself is not in the memory that is compared: what it writes there would
        // depend on where it is.
        (subject.run)(&case.bytes, case.mode, &mut after, &mut memory);
        let taken = after.pop().unwrap();
        let mut say = String::new();
        if found[0] != sum(&memory) {
            say.push_str(" the memory");
        }
        if found[1] != taken {
            say.push_str(" the jump");
        }
        for (i, (name, _)) in subject.registers.iter().enumerate() {
            if (case.loud || !subject.flags.contains(name)) && found[i + 2] != after[i] {
                let _ = write!(say, " {name}: {:x} in C, {:x} in the processor;", found[i + 2], after[i]);
            }
        }
        if !say.is_empty() {
            wrong.entry(case.text.clone()).or_insert(format!("{:02x?}: {say} from {registers:x?}", case.bytes));
        }
    }
    let _ = std::fs::remove_dir_all(&folder);
    println!("{}: {} statements, {} runs of each", subject.name, cases.len(), CASES);
    assert!(wrong.is_empty(), "{}: {} of {} statements are wrong: {wrong:#?}", subject.name, wrong.len(), cases.len());
}

/// The registers that a mode says: how wide the others of the 65816 are.
fn settle(registers: &[(&str, u32)], mode: u8, values: &mut [u32]) {
    for ((name, _), value) in registers.iter().zip(values) {
        match *name {
            "NARROW_A" => *value = u32::from(mode & 1),
            "NARROW_X" => *value = u32::from(mode >> 1),
            "x_.all" | "y_.all" if mode & 2 != 0 => *value &= 0xff,
            // What an instruction of ARM stores for its program counter.
            "reg[15]" => *value = 0x800c,
            _ => {}
        }
    }
}

/// The memory of a run, with the instruction beside it.
struct Flat<'a> {
    memory: &'a mut [u8],
    code: &'a [u8],
    at: u32,
    fetched: bool,
}

impl m6502::Bus for Flat<'_> {
    fn read(&mut self, at: u16) -> u8 {
        // What the instruction reads as data is the memory even at its own address, which only
        // the first accesses are to.
        let away = u32::from(at).wrapping_sub(self.at) as usize;
        if away < self.code.len() && !self.fetched {
            self.fetched = away + 1 == self.code.len();
            return self.code[away];
        }
        self.memory[usize::from(at)]
    }

    fn write(&mut self, at: u16, value: u8) {
        self.memory[usize::from(at)] = value;
    }
}

fn run_6502(kind: m6502::Kind, code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = m6502::Core::new(kind);
    [core.a, core.x, core.y, core.s] = [r[0] as u8, r[1] as u8, r[2] as u8, r[3] as u8];
    let places = [7, 6, 3, 2, 1, 0];
    core.p = places.iter().enumerate().fold(if kind == m6502::Kind::Huc { 0 } else { 0x20 }, |p, (i, bit)| p | (r[4 + i] as u8) << bit);
    core.pc = 0x8000;
    core.step(&mut Flat { memory, code, at: 0x8000, fetched: false });
    [r[0], r[1], r[2], r[3]] = [core.a, core.x, core.y, core.s].map(u32::from);
    for (i, bit) in places.iter().enumerate() {
        r[4 + i] = u32::from(core.p >> bit & 1);
    }
    r[10] = u32::from(core.pc != 0x8000 + code.len() as u16);
}

impl sm83::Bus for Flat<'_> {
    fn read(&mut self, at: u16) -> u8 {
        m6502::Bus::read(self, at)
    }

    fn write(&mut self, at: u16, value: u8) {
        self.memory[usize::from(at)] = value;
    }

    fn idle(&mut self) {}

    fn asked(&mut self) -> u8 {
        0
    }

    fn take(&mut self, _: u8) {}
}

fn run_sm83(code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = sm83::Core { a: r[0] as u8, pc: 0x8000, sp: r[7] as u16, ..sm83::Core::default() };
    core.r = std::array::from_fn(|i| r[i + 1] as u8);
    core.f = (0..4).fold(0, |f, i| f | (r[8 + i] as u8) << (7 - i));
    core.step(&mut Flat { memory, code, at: 0x8000, fetched: false });
    r[0] = u32::from(core.a);
    (0..6).for_each(|i| r[i + 1] = u32::from(core.r[i]));
    r[7] = u32::from(core.sp);
    (0..4).for_each(|i| r[8 + i] = u32::from(core.f >> (7 - i) & 1));
    r[12] = u32::from(core.pc != 0x8000 + code.len() as u16);
}

#[test]
fn the_sm83_in_c_is_the_sm83() {
    check(&Subject {
        name: "SM83",
        table: sm83::table(),
        registers: &[
            ("A", 8),
            ("bc.half.high", 8),
            ("bc.half.low", 8),
            ("de.half.high", 8),
            ("de.half.low", 8),
            ("hl.half.high", 8),
            ("hl.half.low", 8),
            ("SP", 16),
            ("Z", 1),
            ("N", 1),
            ("HC", 1),
            ("CY", 1),
        ],
        flags: &["Z", "N", "HC", "CY"],
        extra: "Pair bc, de, hl; uint8_t *byte_at(uint16_t a) { return memory + a; }",
        at: 0x8000,
        run: |code, _, r, memory| run_sm83(code, r, memory),
        skip: &["DI", "EI", "HALT", "STOP"],
    });
}

/// A port is a byte of the memory, and what is written goes to another place than the same reads.
impl z80::Bus for Flat<'_> {
    fn fetch(&mut self, at: u16) -> u8 {
        self.code.get((u32::from(at) - self.at) as usize).copied().unwrap_or(0)
    }

    fn read(&mut self, at: u16) -> u8 {
        self.memory[usize::from(at)]
    }

    fn write(&mut self, at: u16, value: u8) {
        self.memory[usize::from(at)] = value;
    }

    fn input(&mut self, port: u16) -> u8 {
        self.memory[usize::from(port)]
    }

    fn output(&mut self, port: u16, value: u8) {
        self.memory[usize::from(port ^ 0x5555)] = value;
    }

    fn asked(&mut self) -> bool {
        false
    }
}

const FLAGS_Z80: [u32; 6] = [7, 6, 4, 2, 1, 0];

fn run_z80(code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = z80::Core { a: r[0] as u8, pc: 0x8000, sp: r[7] as u16, ..z80::Core::default() };
    core.r = std::array::from_fn(|i| r[i + 1] as u8);
    core.index = [r[8] as u16, r[9] as u16];
    let shadow = |v: u32| (v as u16).to_be_bytes();
    (0..4).for_each(|i| core.other[2 * i..2 + 2 * i].copy_from_slice(&shadow(r[10 + i])));
    core.f = FLAGS_Z80.iter().zip(&r[14..]).fold(0, |f, (bit, v)| f | (*v as u8) << bit);
    let mut bus = Flat { memory, code, at: 0x8000, fetched: false };
    core.step(&mut bus);
    // One that repeats goes back to itself.
    while core.pc == 0x8000 {
        core.step(&mut bus);
    }
    r[0] = u32::from(core.a);
    (0..6).for_each(|i| r[i + 1] = u32::from(core.r[i]));
    r[7] = u32::from(core.sp);
    (0..2).for_each(|i| r[8 + i] = u32::from(core.index[i]));
    (0..4).for_each(|i| r[10 + i] = u32::from(core.other[2 * i]) << 8 | u32::from(core.other[2 * i + 1]));
    FLAGS_Z80.iter().zip(&mut r[14..]).for_each(|(bit, v)| *v = u32::from(core.f >> bit & 1));
    r[20] = u32::from(core.pc != 0x8000 + code.len() as u16);
}

#[test]
fn the_z80_in_c_is_the_z80() {
    check(&Subject {
        name: "Z80",
        table: z80::table(),
        registers: &[
            ("A", 8),
            ("bc.half.high", 8),
            ("bc.half.low", 8),
            ("de.half.high", 8),
            ("de.half.low", 8),
            ("hl.half.high", 8),
            ("hl.half.low", 8),
            ("SP", 16),
            ("ix.pair", 16),
            ("iy.pair", 16),
            ("other[0].pair", 16),
            ("other[1].pair", 16),
            ("other[2].pair", 16),
            ("other[3].pair", 16),
            ("S", 1),
            ("Z", 1),
            ("HC", 1),
            ("PV", 1),
            ("N", 1),
            ("CY", 1),
        ],
        flags: &["S", "Z", "HC", "PV", "N", "CY"],
        extra: "Pair bc, de, hl, ix, iy, other[4]; uint8_t I, R; uint8_t *byte_at(uint16_t a) { return memory + a; }
uint8_t port_in(uint16_t a) { return memory[a]; } void port_out(uint16_t a, uint8_t v) { memory[a ^ 0x5555] = v; }",
        at: 0x8000,
        run: |code, _, r, memory| run_z80(code, r, memory),
        // The registers of the interrupt and the refresh are the console's.
        skip: &["DI", "EI", "HALT", "IM(", "LOAD_", "I = ", "R = ", "SWAP_AF"],
    });
}

/// Every bank is the same memory.
impl w65816::Bus for Flat<'_> {
    fn read(&mut self, at: u32) -> u8 {
        m6502::Bus::read(self, at as u16)
    }

    fn write(&mut self, at: u32, value: u8) {
        self.memory[usize::from(at as u16)] = value;
    }

    fn idle(&mut self) {}
}

const FLAGS_65816: [u32; 8] = [7, 6, 5, 4, 3, 2, 1, 0];

fn run_65816(code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = w65816::Core { pc: 0x8000, db: r[5] as u8, ..w65816::Core::default() };
    [core.a, core.x, core.y, core.s, core.d] = std::array::from_fn(|i| r[i] as u16);
    core.p = FLAGS_65816.iter().zip(&r[6..]).fold(0, |p, (bit, v)| p | (*v as u8) << bit);
    let mut bus = Flat { memory, code, at: 0x8000, fetched: false };
    core.step(&mut bus);
    // The copies go back to themselves.
    while core.pc == 0x8000 {
        bus.fetched = false;
        core.step(&mut bus);
    }
    [r[0], r[1], r[2], r[3], r[4], r[5]] = [core.a, core.x, core.y, core.s, core.d, u16::from(core.db)].map(u32::from);
    FLAGS_65816.iter().zip(&mut r[6..]).for_each(|(bit, v)| *v = u32::from(core.p >> bit & 1));
    r[14] = u32::from(core.pc != 0x8000 + code.len() as u16);
}

#[test]
fn the_65816_in_c_is_the_65816() {
    check(&Subject {
        name: "65816",
        table: w65816::table(),
        registers: &[
            ("a_.all", 16),
            ("x_.all", 16),
            ("y_.all", 16),
            ("s_.all", 16),
            ("DP", 16),
            ("DB", 8),
            ("N", 1),
            ("V", 1),
            ("NARROW_A", 1),
            ("NARROW_X", 1),
            ("DEC", 1),
            ("I", 1),
            ("Z", 1),
            ("C", 1),
        ],
        flags: &["N", "V", "Z", "C"],
        extra: "Half a_, x_, y_, s_; uint8_t PB; uint8_t *byte_at(uint32_t a) { return memory + (a & 0xffff); }",
        at: 0x8000,
        run: |code, _, r, memory| run_65816(code, r, memory),
        skip: &["SWAP_CE", "WAIT", "WDM"],
    });
}

impl spc700::Bus for Flat<'_> {
    fn fetch(&mut self, at: u16) -> u8 {
        z80::Bus::fetch(self, at)
    }

    fn read(&mut self, at: u16) -> u8 {
        self.memory[usize::from(at)]
    }

    fn write(&mut self, at: u16, value: u8) {
        self.memory[usize::from(at)] = value;
    }
}

fn run_spc700(code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = spc700::Core { a: r[0] as u8, x: r[1] as u8, y: r[2] as u8, sp: r[3] as u8, pc: 0x8000, ..Default::default() };
    core.p = FLAGS_65816.iter().zip(&r[4..]).fold(0, |p, (bit, v)| p | (*v as u8) << bit);
    core.step(&mut Flat { memory, code, at: 0x8000, fetched: false });
    [r[0], r[1], r[2], r[3]] = [core.a, core.x, core.y, core.sp].map(u32::from);
    FLAGS_65816.iter().zip(&mut r[4..]).for_each(|(bit, v)| *v = u32::from(core.p >> bit & 1));
    r[12] = u32::from(core.pc != 0x8000 + code.len() as u16);
}

#[test]
fn the_spc700_in_c_is_the_spc700() {
    check(&Subject {
        name: "SPC700",
        table: spc700::table(),
        registers: &[
            ("ya.half.low", 8),
            ("X", 8),
            ("ya.half.high", 8),
            ("SP", 8),
            ("N", 1),
            ("V", 1),
            ("P", 1),
            ("BREAK", 1),
            ("HC", 1),
            ("I", 1),
            ("Z", 1),
            ("C", 1),
        ],
        flags: &["N", "V", "HC", "Z", "C"],
        extra: "Both ya; uint8_t *byte_at(uint16_t a) { return memory + a; }",
        at: 0x8000,
        run: |code, _, r, memory| run_spc700(code, r, memory),
        skip: &[],
    });
}

/// Memory whose values of several bytes are in this machine's order, as the C has them, with a
/// little room after its end for one that begins in its last bytes.
struct Wide<'a> {
    memory: &'a mut [u8],
    after: [u8; 16],
    code: &'a [u8],
    at: u32,
}

impl Wide<'_> {
    fn byte(&mut self, at: usize) -> &mut u8 {
        if at < 0x1_0000 { &mut self.memory[at] } else { &mut self.after[at - 0x1_0000] }
    }
}

impl m68k::Bus for Wide<'_> {
    fn read(&mut self, at: u32, size: u8) -> u32 {
        let at = at as usize & 0xffff;
        (0..usize::from(size)).rev().fold(0, |all, n| all << 8 | u32::from(*self.byte(at + n)))
    }

    fn write(&mut self, at: u32, size: u8, value: u32) {
        let at = at as usize & 0xffff;
        (0..usize::from(size)).for_each(|n| *self.byte(at + n) = (value >> (n * 8)) as u8);
    }

    fn fetch(&mut self, at: u32) -> u16 {
        let away = at.wrapping_sub(self.at) as usize;
        self.code.get(away..away + 2).map_or(0x4e71, |b| u16::from_be_bytes([b[0], b[1]]))
    }
}

fn run_m68k(code: &[u8], r: &mut [u32], memory: &mut [u8]) {
    let mut core = m68k::Core::default();
    core.d.copy_from_slice(&r[..8]);
    core.a.copy_from_slice(&r[8..16]);
    core.pc = 0x8000;
    core.sr = r[16..21].iter().fold(0x2700, |sr, flag| (sr & 0xffe0) | (sr & 15) << 1 | *flag as u16);
    core.step(&mut Wide { memory, after: [0; 16], code, at: 0x8000 });
    r[..8].copy_from_slice(&core.d);
    r[8..16].copy_from_slice(&core.a);
    (0..5).for_each(|n| r[16 + n] = u32::from(core.sr >> (4 - n) & 1));
    r[21] = u32::from(core.pc != 0x8000 + code.len() as u32);
}

#[test]
fn the_68000_in_c_is_the_68000() {
    check(&Subject {
        name: "68000",
        table: m68k::table(),
        registers: &[
            ("dr[0].l", 32),
            ("dr[1].l", 32),
            ("dr[2].l", 32),
            ("dr[3].l", 32),
            ("dr[4].l", 32),
            ("dr[5].l", 32),
            ("dr[6].l", 32),
            ("dr[7].l", 32),
            ("ar[0].l", 32),
            ("ar[1].l", 32),
            ("ar[2].l", 32),
            ("ar[3].l", 32),
            ("ar[4].l", 32),
            ("ar[5].l", 32),
            ("ar[6].l", 32),
            ("ar[7].l", 32),
            ("X", 1),
            ("N", 1),
            ("Z", 1),
            ("V", 1),
            ("C", 1),
        ],
        flags: &["X", "N", "Z", "V", "C"],
        extra: "Reg dr[8], ar[8]; uint8_t *mem_at(uint32_t a) { return memory + (a & 0xffff); } void DIVIDE_BY_ZERO(void) {}",
        at: 0x8000,
        run: |code, _, r, memory| run_m68k(code, r, memory),
        skip: &["SET_SR", "GET_SR", "SET_USP", "GET_USP", "STOP", "RESET"],
    });
}

/// Memory in the order of this machine, which is the ARM's, with the instruction beside it.
struct Plain<'a> {
    memory: &'a mut [u8],
    code: &'a [u8],
    at: u32,
}

impl arm::Bus for Plain<'_> {
    fn read(&mut self, at: u32, size: u8) -> u32 {
        let at = at as usize & 0xffff;
        (0..usize::from(size)).fold(0, |all, n| all | u32::from(self.memory[at + n]) << (n * 8))
    }

    fn write(&mut self, at: u32, size: u8, value: u32) {
        let at = at as usize & 0xffff;
        (0..usize::from(size)).for_each(|n| self.memory[at + n] = (value >> (n * 8)) as u8);
    }

    fn fetch(&mut self, at: u32, size: u8) -> u32 {
        let away = at.wrapping_sub(self.at) as usize;
        (0..usize::from(size)).fold(0, |all, n| all | u32::from(self.code.get(away + n).copied().unwrap_or(0)) << (n * 8))
    }
}

fn run_arm(code: &[u8], mode: u8, r: &mut [u32], memory: &mut [u8]) {
    let mut core = arm::Core::default();
    core.r.copy_from_slice(&r[..16]);
    core.r[15] = 0x8000;
    core.cpsr = 0x1f | u32::from(mode & 1) << 5 | r[16..20].iter().fold(0, |flags, flag| flags << 1 | flag) << 28;
    core.step(&mut Plain { memory, code, at: 0x8000 });
    r[..15].copy_from_slice(&core.r[..15]);
    (0..4).for_each(|n| r[16 + n] = core.cpsr >> (31 - n) & 1);
    r[20] = u32::from(core.r[15] != 0x8000 + code.len() as u32);
}

#[test]
fn the_arm_in_c_is_the_arm() {
    check(&Subject {
        name: "ARM7",
        table: arm::table(),
        registers: &[
            ("reg[0]", 32),
            ("reg[1]", 32),
            ("reg[2]", 32),
            ("reg[3]", 32),
            ("reg[4]", 32),
            ("reg[5]", 32),
            ("reg[6]", 32),
            ("reg[7]", 32),
            ("reg[8]", 32),
            ("reg[9]", 32),
            ("reg[10]", 32),
            ("reg[11]", 32),
            ("reg[12]", 32),
            ("reg[13]", 32),
            ("reg[14]", 32),
            ("reg[15]", 32),
            ("N", 1),
            ("Z", 1),
            ("C", 1),
            ("V", 1),
        ],
        flags: &["N", "Z", "C", "V"],
        extra: "uint32_t reg[16]; uint8_t *mem_at(uint32_t a) { return memory + (a & 0xffff); }",
        at: 0x8000,
        run: run_arm,
        // The status and the registers of other modes are the console's, and so are its calls.
        skip: &["*CPSR", "*SPSR", "SWI", "USER_"],
    });
}

const REGISTERS_6502: &[(&str, u32)] =
    &[("A", 8), ("X", 8), ("Y", 8), ("S", 8), ("N", 1), ("V", 1), ("D", 1), ("I", 1), ("Z", 1), ("C", 1)];
const EXTRA_6502: &str = "uint8_t *byte_at(uint16_t a) { return memory + a; }";

#[test]
fn the_6502_in_c_is_the_6502() {
    check(&Subject {
        name: "6502",
        table: m6502::table(m6502::Kind::Nmos),
        registers: REGISTERS_6502,
        flags: &["N", "V", "Z", "C"],
        extra: EXTRA_6502,
        at: 0x8000,
        run: |code, _, r, memory| run_6502(m6502::Kind::Nmos, code, r, memory),
        skip: &[],
    });
}

#[test]
fn the_65c02_in_c_is_the_65c02() {
    check(&Subject {
        name: "65C02",
        table: m6502::table(m6502::Kind::Cmos),
        registers: REGISTERS_6502,
        flags: &["N", "V", "Z", "C"],
        extra: EXTRA_6502,
        at: 0x8000,
        run: |code, _, r, memory| run_6502(m6502::Kind::Cmos, code, r, memory),
        skip: &[],
    });
}

#[test]
fn the_huc6280_in_c_is_the_huc6280() {
    check(&Subject {
        name: "HuC6280",
        table: m6502::table(m6502::Kind::Huc),
        registers: REGISTERS_6502,
        flags: &["N", "V", "Z", "C"],
        // Its copies, for what of them is the processor's own.
        extra: "uint8_t *byte_at(uint16_t a) { return memory + a; }
bool T;
#define BLOCK(name, f, t) void name(uint16_t from, uint16_t to, uint16_t count) { \\
    uint16_t n = 0; do { U8(to + (t)) = U8(from + (f)); n++; } while (n != count); }
BLOCK(COPY, n, n) BLOCK(COPY_DOWN, -n, -n) BLOCK(COPY_TO_PORT, n, 0) BLOCK(COPY_TO_PAIR, n, n & 1) BLOCK(COPY_FROM_PAIR, n & 1, n)",
        at: 0x8000,
        run: |code, _, r, memory| run_6502(m6502::Kind::Huc, code, r, memory),
        // The banks, the video chip's ports and the clock are the console's, and so is the flag
        // that has the next instruction work on memory.
        skip: &["VDC_", "SET_BANK", "GET_BANK", "SLOW", "FAST", "T = "],
    });
}
