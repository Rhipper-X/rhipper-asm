//! Each instruction a region compiles, against the interpreter on the same registers and memory.

use ra_asm_platform::ps2::machine::Machine;
use ra_asm_platform::ps2::native::{Processor, Region};

use super::*;

const RAM: u32 = 0x8010_0000;
const CODE: u32 = 0x8000_4000;

/// A generator of the same numbers every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    /// A register's half: often a value where an operation turns.
    fn half(&mut self) -> u64 {
        const TURNS: [u64; 10] = [
            0,
            1,
            u64::MAX,
            0x7fff_ffff,
            0xffff_ffff_8000_0000,
            0x8000_7fff_8000_7fff,
            0x7f7f_8080_00ff_ff00,
            0x3f80_0000,
            0x7f80_0000,
            31,
        ];
        let n = self.next();
        match n % 4 {
            0 => TURNS[(n >> 8) as usize % TURNS.len()],
            1 => (n as i32 as i64).cast_unsigned(),
            _ => n,
        }
    }
}

/// The words tested: each opcode of the integer, multimedia, memory and float instructions, over
/// registers 8 to 15, with 0 now and then.
fn words(numbers: &mut Numbers) -> Vec<u32> {
    let mut register = |shift: u32| {
        let n = numbers.next();
        (if n % 9 == 0 { 0 } else { 8 + (n >> 8) as u32 % 8 }) << shift
    };
    let mut words = Vec::new();
    for _ in 0..2 {
        for op in [8, 9, 10, 11, 12, 13, 14, 15, 24, 25] {
            words.push(op << 26 | register(21) | register(16) | 0x8ff5);
        }
        // The memory ones are on `t8`, which holds an address.
        for op in [26, 27, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 49, 55, 57, 63] {
            words.extend([0, 3, 8].map(|at| op << 26 | 24 << 21 | register(16) | at));
        }
        for funct in [0, 2, 3, 4, 6, 7, 10, 11, 16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 27, 32, 33, 34, 35, 36, 37, 38, 39, 42, 43, 44, 45]
        {
            words.push(register(21) | register(16) | register(11) | 5 << 6 | funct);
        }
        for funct in [40, 41, 46, 47, 56, 58, 59, 60, 62, 63] {
            words.push(register(21) | register(16) | register(11) | 5 << 6 | funct);
        }
        for funct in [0, 1, 4, 16, 17, 18, 19, 24, 25, 26, 27, 32, 33, 52, 54, 55, 60, 62, 63] {
            words.push(28 << 26 | register(21) | register(16) | register(11) | 5 << 6 | funct);
        }
        for funct in [8, 9, 40, 41, 48] {
            for form in 0..32 {
                words.push(28 << 26 | register(21) | register(16) | register(11) | form << 6 | funct);
            }
        }
        for funct in [0, 1, 2, 3, 4, 5, 6, 7, 22, 24, 25, 26, 28, 29, 30, 31, 36, 40, 41, 48, 50, 52, 54] {
            words.push(17 << 26 | 16 << 21 | register(16) | register(11) | register(6) | funct);
        }
        // `sync`, of loads and stores and of the pipeline.
        words.extend([0xf, 0x40f]);
        words.push(17 << 26 | 20 << 21 | register(11) | register(6) | 32);
        words.extend([17 << 26 | register(16) | register(11), 17 << 26 | 4 << 21 | register(16) | register(11)]);
        words.extend([17 << 26 | 2 << 21 | register(16) | 31 << 11, 17 << 26 | 6 << 21 | register(16) | 31 << 11]);
    }
    words
}

/// Runs the compiled code of `Compiler` as soon as the run comes to it.
struct Ready(Vec<Compiled>);

impl Compiler for Ready {
    fn ask(&mut self, _: Region) {}

    fn done(&mut self) -> Vec<Compiled> {
        std::mem::take(&mut self.0)
    }
}

/// The registers and the memory after the code at `at` on a core set from `seed`.
fn after(machine: &mut Machine, at: u32, seed: u64) -> (Vec<u128>, Vec<u32>, u32, u32, Vec<u8>) {
    let mut numbers = Numbers(seed);
    let ee = &mut machine.ee;
    for n in 1..32 {
        ee.r[n] = u128::from(numbers.half()) | u128::from(numbers.half()) << 64;
        ee.f[n] = numbers.half() as u32;
    }
    (ee.hi, ee.lo) = (u128::from(numbers.half()), u128::from(numbers.half()) << 64 | u128::from(numbers.half()));
    (ee.f[0], ee.acc, ee.fcr31, ee.condition, ee.sa) = (numbers.half() as u32, numbers.half() as u32, 0x0100_0001, 0, 40);
    ee.r[24] = u128::from(u64::from(RAM + 0x20 + 8 * (seed as u32 % 8)));
    // The kernel's memory unmapped, interrupts off, every coprocessor on.
    ee.cop0[12] = 0x7000_0000;
    ee.cop0[13] = 0;
    let memory: Vec<u8> = (0..16).flat_map(|_| numbers.next().to_le_bytes()).collect();
    machine.write_memory(RAM & 0x1fff_ffff, &memory);
    machine.ee.r[31] = u128::from(at + 8);
    machine.run_alone(at, [at + 8, 0x8000_0180]);
    let ee = &machine.ee;
    let mut registers = ee.r.to_vec();
    registers.extend([ee.hi, ee.lo]);
    let floats = [&ee.f[..], &[ee.acc, u32::from(ee.condition), ee.sa, ee.cop0[14], ee.cop0[13]]].concat();
    let from = (RAM & 0x1fff_ffff) as usize;
    // The flags the unit keeps until they are cleared may see one more of a multiply-add's halves.
    (registers, floats, ee.fcr31 & !0x78, ee.pc, machine.hardware.memory_of_ee()[from..from + 128].to_vec())
}

#[test]
fn a_compiled_instruction_does_what_the_interpreter_does() {
    let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15);
    let words = words(&mut numbers);
    // Each is a loop of its own: the word, then a jump through a register away from it.
    let at = |n: usize| CODE + 16 * n as u32;
    let code: Vec<u8> = words.iter().flat_map(|w| [*w, 0, 0x03e0_0008, 0]).flat_map(u32::to_le_bytes).collect();
    let word = |address: u32| {
        let at = (address - CODE) as usize;
        code.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let regions: Vec<Region> = (0..words.len()).filter_map(|n| Region::read(Processor::Main, at(n), word)).collect();
    let dir = std::env::temp_dir().join(format!("ra-ee-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the folder is made");
    let mut lifts = Lifts::new(Ee::OFFSETS).expect("the lift starts");
    let parts: Vec<&[Region]> = regions.chunks(regions.len().div_ceil(4)).collect();
    let mut compiled = Vec::new();
    for part in parts {
        compiled.extend(compile(&mut lifts, &dir, part).expect("the regions compile"));
    }
    let mut machines = [Machine::new(Vec::new()), Machine::new(Vec::new())];
    for machine in &mut machines {
        machine.write_memory(CODE & 0x1fff_ffff, &code);
    }
    machines[1].compile_with(Box::new(Ready(compiled)));
    let mut wrong = Vec::new();
    for (n, word) in words.iter().enumerate() {
        for seed in 1..=24u64 {
            let seed = seed.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ u64::from(*word);
            let [one, two] = &mut machines;
            let (one, two) = (after(one, at(n), seed), after(two, at(n), seed));
            if one != two {
                let registers: Vec<String> = (0..34)
                    .filter(|&r| one.0[r] != two.0[r])
                    .map(|r| format!("r{r} {:x} / {:x}", one.0[r], two.0[r]))
                    .chain((0..one.1.len()).filter(|&f| one.1[f] != two.1[f]).map(|f| format!("f{f} {:x} / {:x}", one.1[f], two.1[f])))
                    .collect();
                wrong.push(format!(
                    "{word:#010x}: {} fcr {:x}/{:x} pc {:x}/{:x} memory {}",
                    registers.join(", "),
                    one.2,
                    two.2,
                    one.3,
                    two.3,
                    one.4 == two.4
                ));
                break;
            }
        }
    }
    assert!(machines[1].entered() > words.len() as u64, "the code ran");
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), words.len(), wrong.join("\n"));
}

/// The I/O processor's instructions, over registers 8 to 15 with 0 now and then.
fn words_of_drivers(numbers: &mut Numbers) -> Vec<u32> {
    let mut register = |shift: u32| {
        let n = numbers.next();
        (if n % 9 == 0 { 0 } else { 8 + (n >> 8) as u32 % 8 }) << shift
    };
    let mut words = Vec::new();
    for _ in 0..3 {
        for op in 8..=15 {
            words.push(op << 26 | register(21) | register(16) | 0x8ff5);
        }
        for op in [32, 33, 34, 35, 36, 37, 38, 40, 41, 42, 43, 46] {
            words.extend((0..4).map(|at| op << 26 | 24 << 21 | register(16) | at));
        }
        for funct in [0, 2, 3, 4, 6, 7, 16, 17, 18, 19, 32, 33, 34, 35, 36, 37, 38, 39, 42, 43] {
            words.push(register(21) | register(16) | register(11) | 5 << 6 | funct);
        }
        words.extend([24, 25, 26, 27].map(|funct| register(21) | register(16) | funct));
        words.extend([8, 12, 14, 15].map(|n| 16 << 26 | register(16) | n << 11));
    }
    words
}

fn after_drivers(machine: &mut Machine, at: u32, seed: u64) -> (Vec<u32>, u32, Vec<u8>) {
    let mut numbers = Numbers(seed);
    let iop = &mut machine.iop;
    for n in 1..32 {
        iop.r[n] = numbers.half() as u32;
    }
    (iop.hi, iop.lo) = (numbers.half() as u32, numbers.half() as u32);
    iop.r[24] = RAM + 0x20 + 4 * (seed as u32 % 8);
    iop.cop0 = [0; 32];
    iop.cop0[12] = 0x100;
    let memory: Vec<u8> = (0..16).flat_map(|_| numbers.next().to_le_bytes()).collect();
    let from = (RAM & 0x1f_ffff) as usize;
    machine.hardware.drivers.ram[from..from + 128].copy_from_slice(&memory);
    machine.iop.r[31] = at + 12;
    machine.run_drivers_alone(at, [at + 12, 0x8000_0080]);
    let iop = &machine.iop;
    let registers = [&iop.r[..], &[iop.hi, iop.lo, iop.cop0[8], iop.cop0[13], iop.cop0[14]]].concat();
    (registers, iop.pc, machine.hardware.drivers.ram[from..from + 128].to_vec())
}

#[test]
fn a_compiled_instruction_of_the_io_processor_does_what_its_interpreter_does() {
    let mut numbers = Numbers(0x2545_f491_4f6c_dd1d);
    let words = words_of_drivers(&mut numbers);
    // Nothing between the word and the jump reads what it loads.
    let at = |n: usize| CODE + 16 * n as u32;
    let code: Vec<u8> = words.iter().flat_map(|w| [*w, 0x03e0_0008, 0, 0]).flat_map(u32::to_le_bytes).collect();
    let word = |address: u32| {
        let at = (address - CODE) as usize;
        code.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let regions: Vec<Region> = (0..words.len()).filter_map(|n| Region::read(Processor::Io, at(n), word)).collect();
    assert_eq!(regions.len(), words.len());
    let dir = std::env::temp_dir().join(format!("ra-iop-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("the folder is made");
    let mut lifts = Lifts::new(Iop::OFFSETS).expect("the lift starts");
    let compiled = compile(&mut lifts, &dir, &regions).expect("the regions compile");
    let mut machines = [Machine::new(Vec::new()), Machine::new(Vec::new())];
    for machine in &mut machines {
        let from = (CODE & 0x1f_ffff) as usize;
        machine.hardware.drivers.ram[from..from + code.len()].copy_from_slice(&code);
    }
    machines[1].compile_drivers_with(Box::new(Ready(compiled)));
    let mut wrong = Vec::new();
    for (n, word) in words.iter().enumerate() {
        for seed in 1..=24u64 {
            let seed = seed.wrapping_mul(0x2545_f491_4f6c_dd1d) ^ u64::from(*word);
            let [one, two] = &mut machines;
            let (one, two) = (after_drivers(one, at(n), seed), after_drivers(two, at(n), seed));
            if one != two {
                let registers: Vec<String> =
                    (0..one.0.len()).filter(|&r| one.0[r] != two.0[r]).map(|r| format!("r{r} {:x} / {:x}", one.0[r], two.0[r])).collect();
                wrong.push(format!("{word:#010x}: {} pc {:x}/{:x} memory {}", registers.join(", "), one.1, two.1, one.2 == two.2));
                break;
            }
        }
    }
    let (entered, _) = machines[1].drivers_run();
    assert!(entered > words.len() as u64, "the code ran {entered} times");
    assert!(wrong.is_empty(), "{} of {} differ:\n{}", wrong.len(), words.len(), wrong.join("\n"));
}
