//! The counted lift against the console's interpreter: each instruction it has, lifted alone and
//! run over the IR's interpreter on the bytes of a processor and a page of memory, leaves both as
//! the `PlayStation 3`'s interpreter leaves them after the same instruction, on chosen inputs and
//! on those at the edges: the least and the greatest numbers, zero divisors, floats that are no
//! number, and vectors whose elements saturate.

use ra_asm_ir::interp::{Host, Memory as Vmem, Region, Stop as Stopped, Value, Vm};
use ra_asm_ir::{FnType, Module};
use ra_asm_platform::ps3::memory::Memory;
use ra_asm_platform::ps3::ppu::{self, Ppu, Stop};
use ra_asm_ppc::lift64::counted::{self, CALL, Layout, ON, ONE};

/// Where the instruction is and the page of data its addresses are in, in the console's memory.
const CODE: u32 = 0x1_0000;
const DATA: u32 = 0x2_0000;
/// Where the interpreter of the IR has the processor, the table of pages and the pages.
const PPU: u64 = 0x1000_0000;
const TABLE: u64 = 0x2000_0000;
const PAGES: u64 = 0x4000_0000;
const FRAMES: (u64, u64) = (0x3000_0000, 0x1_0000);
const STATICS: (u64, u64) = (0x3800_0000, 0x1_0000);

fn layout() -> Layout {
    let at = ppu::LAYOUT;
    Layout {
        r: at.r as u64,
        f: at.f as u64,
        v: at.v as u64,
        pc: at.pc as u64,
        lr: at.lr as u64,
        ctr: at.ctr as u64,
        cr: at.cr as u64,
        so: at.so as u64,
        ov: at.ov as u64,
        ca: at.ca as u64,
        count: at.count as u64,
        fpscr: at.fpscr as u64,
        vscr: at.vscr as u64,
        vrsave: at.vrsave as u64,
        time: at.time as u64,
        reserved: at.reserved as u64,
        reserved_at: at.reserved_at as u64,
        reserved_value: at.reserved_value as u64,
        steps: at.steps as u64,
        limit: at.limit as u64,
        pages: at.pages as u64,
    }
}

/// Numbers that follow from a seed, the same on every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn of<T: Copy>(&mut self, some: &[T]) -> T {
        some[(self.next() % some.len() as u64) as usize]
    }
}

const WHOLE: [u64; 14] = [
    0,
    1,
    2,
    u64::MAX,
    i64::MIN as u64,
    i64::MAX as u64,
    0x8000_0000,
    0x7fff_ffff,
    0xffff_ffff,
    0xffff_ffff_8000_0000,
    0x1_0000_0000,
    31,
    32,
    64,
];

fn floats() -> [f64; 16] {
    [
        0.0,
        -0.0,
        1.0,
        -1.5,
        2.5,
        0.1,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(0xfff4_0000_0000_1234),
        1e300,
        f64::from_bits(1),
        2_147_483_648.5,
        -9.3e18,
        3.5e38,
    ]
}

const WORDS: [u32; 14] = [
    0,
    1,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x3f80_0000,
    0xbf00_0000,
    0x7f80_0000,
    0xff80_0000,
    0x7fa0_0001,
    0x4f00_0000,
    0xcf80_0000,
    0x8000_7fff,
    0x00ff_ff80,
];

/// A processor in a state made of a seed, its addresses in the page of data.
fn state(seed: u64, ppu: &mut Ppu) {
    let mut numbers = Numbers(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let every = floats();
    for n in 0..32 {
        ppu.r[n] = if numbers.next() % 3 == 0 { numbers.next() } else { numbers.of(&WHOLE) };
        ppu.f[n] = if numbers.next() % 4 == 0 { f64::from_bits(numbers.next()) } else { numbers.of(&every) };
        for word in 0..4 {
            let value = if numbers.next() % 3 == 0 { numbers.next() as u32 } else { numbers.of(&WORDS) };
            ppu.v[n][4 * word..4 * word + 4].copy_from_slice(&value.to_be_bytes());
        }
    }
    // The registers the instructions under test take their addresses from.
    ppu.r[4] = u64::from(DATA) + 0x100 + (numbers.next() % 0x40);
    ppu.r[5] = numbers.next() % 0x40;
    ppu.r[1] = u64::from(DATA) + 0x800;
    ppu.pc = CODE;
    ppu.lr = if numbers.next() % 2 == 0 { numbers.next() } else { 0x1_2344 };
    ppu.ctr = numbers.of(&[0, 1, 2, 0x1_5678, u64::MAX]);
    ppu.cr = numbers.next() as u32;
    (ppu.so, ppu.ov, ppu.ca) = (numbers.next() % 2 == 0, numbers.next() % 2 == 0, numbers.next() % 2 == 0);
    ppu.count = (numbers.next() % 128) as u8;
    ppu.fpscr = (numbers.next() as u32 & !3) | (seed as u32 & 3);
    ppu.vscr = 0;
    ppu.vrsave = numbers.next() as u32;
    ppu.time = numbers.next();
    ppu.steps = numbers.next() % 1000;
    ppu.reserved = seed % 2 == 0;
    ppu.reserved_at = (ppu.r[4] + if seed % 3 == 0 { ppu.r[5] } else { 0 }) as u32;
    ppu.reserved_value = 0;
}

/// What is told of a processor's state, to hold one against another.
fn told(ppu: &Ppu) -> Vec<String> {
    let mut all = Vec::new();
    (0..32).for_each(|n| all.push(format!("r{n} {:#x}", ppu.r[n])));
    (0..32).for_each(|n| all.push(format!("f{n} {:#x}", ppu.f[n].to_bits())));
    (0..32).for_each(|n| all.push(format!("v{n} {:02x?}", ppu.v[n])));
    all.push(format!("pc {:#x} lr {:#x} ctr {:#x} cr {:#x}", ppu.pc, ppu.lr, ppu.ctr, ppu.cr));
    all.push(format!("so {} ov {} ca {} count {}", ppu.so, ppu.ov, ppu.ca, ppu.count));
    all.push(format!("fpscr {:#x} vscr {:#x} vrsave {:#x}", ppu.fpscr, ppu.vscr, ppu.vrsave));
    all.push(format!("reserved {} at {:#x} value {:#x}", ppu.reserved, ppu.reserved_at, ppu.reserved_value));
    all.push(format!("steps {}", ppu.steps));
    all
}

struct Nothing;

impl Host for Nothing {
    fn call(&mut self, _vm: &mut Vm<'_>, name: &str, _ty: &FnType, _args: &[Value]) -> Result<Value, Stopped> {
        Err(Stopped::fault(format!("the lifted instruction calls {name}")))
    }
}

/// The bytes of the page of data before an instruction runs.
static PAGE: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| {
    let mut numbers = Numbers(0x1234_5678_9abc_def1);
    (0..0x1_0000).map(|_| numbers.next() as u8).collect()
});

/// An instruction lifted, and the interpreter of the IR with room for what it works on.
struct Lifted {
    module: Module,
    whole: bool,
}

fn lifted(word: u32) -> Lifted {
    let piece = counted::piece(&layout(), "one", u64::from(CODE), &|at| (at == u64::from(CODE)).then_some(word), &|_| false, 16, None);
    let mut module = Module::x86_64_windows("one");
    let whole = piece.left.is_empty();
    piece.declarations.into_iter().for_each(|declaration| module.declare(declaration));
    module.functions.push(piece.function);
    Lifted { module, whole }
}

/// Runs the instruction both ways from the state of each seed, after `set` has had its say, and
/// holds one against the other. `bails` says the lift may leave the instruction to the
/// interpreter on some inputs (a trap that is taken, an address over two pages); it says how
/// many times the lift ran the instruction itself.
fn held(word: u32, seeds: std::ops::Range<u64>, set: &dyn Fn(&mut Ppu, &mut Memory), bails: bool) -> usize {
    let lifted = lifted(word);
    assert!(lifted.whole, "{word:08x} is not lifted");
    let size = std::mem::size_of::<Ppu>();
    let mut ran = 0;
    for seed in seeds {
        let start = || {
            let (mut ppu, mut memory) = (Ppu::new(), Memory::new());
            memory.map(CODE, 0x1_0000);
            memory.map(DATA, 0x1_0000);
            memory.write(CODE, &word.to_be_bytes());
            memory.write(DATA, &PAGE);
            state(seed, &mut ppu);
            set(&mut ppu, &mut memory);
            // The reservation's value is what is there, a word or a doubleword as the store
            // conditional under test takes it, or is not, by the seed.
            let (mut four, mut eight) = ([0; 4], [0; 8]);
            memory.read(ppu.reserved_at, &mut four);
            memory.read(ppu.reserved_at, &mut eight);
            let there = if word >> 1 & 0x3ff == 150 { u64::from(u32::from_be_bytes(four)) } else { u64::from_be_bytes(eight) };
            ppu.reserved_value = there ^ u64::from(seed % 5 == 0);
            (ppu, memory)
        };
        // The console's interpreter.
        let (mut ppu, mut memory) = start();
        let before = told(&ppu);
        let stop = ppu.run(&mut memory, 1);
        let mut data = vec![0; 0x1_0000];
        memory.read(DATA, &mut data);
        // The lifted instruction.
        let (mut other, mut other_memory) = start();
        other.limit = other.steps + 1;
        other.pages = TABLE as usize;
        let mut vmem = Vmem::new();
        for (start, len, name) in [(PPU, size as u64, "processor"), (TABLE, 0x80, "table"), (PAGES, 0x1_0000, "page")] {
            vmem.add_region(Region::owned(start, len, name));
        }
        vmem.add_region(Region::owned(FRAMES.0, FRAMES.1, "frames"));
        vmem.add_region(Region::owned(STATICS.0, STATICS.1, "statics"));
        let mut vm = Vm::new(&lifted.module, vmem);
        vm.set_static_region(STATICS.0, STATICS.1);
        vm.set_frame_region(FRAMES.0, FRAMES.1);
        vm.place().unwrap();
        // SAFETY: the processor is a record of plain numbers, read as its bytes.
        let bytes = unsafe { std::slice::from_raw_parts(std::ptr::from_ref(&other).cast::<u8>(), size) }.to_vec();
        vm.memory.write(PPU, &bytes).unwrap();
        // Only the page of data is the lifted instruction's to read: its own word it has.
        for (n, at) in [DATA].into_iter().enumerate() {
            let place = PAGES + 0x1_0000 * n as u64;
            vm.memory.write(TABLE + 8 * u64::from(at >> 16), &place.to_le_bytes()).unwrap();
            let mut bytes = vec![0; 0x1_0000];
            other_memory.read(at, &mut bytes);
            vm.memory.write(place, &bytes).unwrap();
        }
        let how = vm.call_named(&mut Nothing, "one", vec![Value::Int(u128::from(PPU))]);
        let how = how.unwrap_or_else(|stopped| panic!("{word:08x}, seed {seed}: {stopped:?}")).as_u64() as u32;
        let bytes = vm.memory.read_vec(PPU, size as u64).unwrap();
        // SAFETY: the bytes are a processor's, whose flags the lift writes as zero or one.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), std::ptr::from_mut(&mut other).cast::<u8>(), size) };
        let other_data = vm.memory.read_vec(PAGES, 0x1_0000).unwrap();
        let after = told(&other);
        match stop {
            Stop::Budget if how == ONE && after == before => {
                assert!(bails, "{word:08x}, seed {seed}: left to the interpreter");
                assert!(other_data == page_after(&start), "{word:08x}, seed {seed}: left to the interpreter with memory changed");
            }
            Stop::Budget | Stop::Call => {
                let differ: Vec<String> =
                    told(&ppu).into_iter().zip(&after).filter(|(a, b)| a != *b).map(|(a, b)| format!("{a} / lifted {b}")).collect();
                assert!(differ.is_empty(), "{word:08x}, seed {seed}: {differ:#?}");
                let place = data.iter().zip(&other_data).position(|(a, b)| a != b);
                assert!(place.is_none(), "{word:08x}, seed {seed}: memory differs at {place:x?}");
                assert_eq!(
                    how,
                    if stop == Stop::Call {
                        CALL
                    } else if other.pc == CODE {
                        ONE
                    } else {
                        ON
                    },
                    "{word:08x}, seed {seed}"
                );
                ran += 1;
            }
            _ => {
                assert_eq!(how, ONE, "{word:08x}, seed {seed}: the interpreter stops with {stop:?}");
                assert!(
                    after == before,
                    "{word:08x}, seed {seed}: the interpreter stops with {stop:?}, and the lift changed the processor"
                );
            }
        }
    }
    ran
}

/// The page of data as a start leaves it.
fn page_after(start: &dyn Fn() -> (Ppu, Memory)) -> Vec<u8> {
    let (_, memory) = start();
    let mut data = vec![0; 0x1_0000];
    memory.read(DATA, &mut data);
    data
}

fn plain(word: u32) {
    assert_eq!(held(word, 0..24, &|_, _| {}, false), 24, "{word:08x}");
}

/// The fields of an instruction: the primary opcode and three registers.
fn form(primary: u32, d: u32, a: u32, b: u32) -> u32 {
    primary << 26 | d << 21 | a << 16 | b << 11
}

fn x(code: u32, d: u32, a: u32, b: u32) -> u32 {
    form(31, d, a, b) | code << 1
}

#[test]
fn the_arithmetic_and_the_logic_with_a_number() {
    for primary in [7, 8, 12, 13, 14, 15, 24, 25, 26, 27, 28, 29] {
        for number in [0, 1, 0x7fff, 0x8000, 0xffff, 0x1234] {
            plain(form(primary, 3, 6, 0) | number);
            plain(form(primary, 3, 0, 0) | number);
        }
    }
    // The compares, of words and of doublewords, into a field.
    for primary in [10, 11] {
        for number in [0, 1, 0x7fff, 0x8000, 0xffff] {
            plain(form(primary, 0, 6, 0) | number);
            plain(form(primary, 0b11101, 6, 0) | number);
        }
    }
}

#[test]
fn the_rotates() {
    for (shift, begin, end) in [(0, 0, 31), (1, 0, 30), (31, 31, 31), (8, 24, 7), (16, 16, 31), (4, 28, 3)] {
        for record in [0, 1] {
            plain(form(20, 7, 3, shift) | begin << 6 | end << 1 | record);
            plain(form(21, 7, 3, shift) | begin << 6 | end << 1 | record);
            plain(form(23, 7, 3, 8) | begin << 6 | end << 1 | record);
        }
    }
    // The doubleword's: the shift's sixth bit and the mask's are apart from the rest.
    for (shift, edge) in [(0, 0), (1, 63), (63, 1), (32, 32), (17, 40), (45, 3)] {
        for kind in 0..4 {
            for record in [0, 1] {
                let (low, high) = (shift & 31, shift >> 5);
                let mask = (edge & 31) << 6 | (edge >> 5) << 5;
                plain(form(30, 7, 3, low) | mask | kind << 2 | high << 1 | record);
            }
        }
        for kind in [8, 9] {
            let mask = (edge & 31) << 6 | (edge >> 5) << 5;
            plain(form(30, 7, 3, 8) | mask | kind << 1);
            plain(form(30, 7, 3, 8) | mask | kind << 1 | 1);
        }
    }
}

#[test]
fn the_arithmetic_of_two_registers() {
    for code in [8, 10, 40, 104, 136, 138, 200, 202, 232, 234, 266, 233, 235, 457, 459, 489, 491] {
        for overflow in [0, 1 << 10] {
            for record in [0, 1] {
                plain(x(code, 3, 6, 7) | overflow | record);
                plain(x(code, 3, 6, 6) | overflow | record);
            }
        }
    }
    for code in [9, 11, 73, 75] {
        plain(x(code, 3, 6, 7));
        plain(x(code, 3, 6, 7) | 1);
    }
    // A division by zero, and the least number by minus one, give zero.
    for code in [457, 459, 489, 491] {
        let none = |ppu: &mut Ppu, _: &mut Memory| ppu.r[7] = 0;
        let past = |ppu: &mut Ppu, _: &mut Memory| (ppu.r[6], ppu.r[7]) = (i64::MIN as u64, u64::MAX);
        let word = |ppu: &mut Ppu, _: &mut Memory| (ppu.r[6], ppu.r[7]) = (0x8000_0000, 0xffff_ffff);
        for set in [&none as &dyn Fn(&mut Ppu, &mut Memory), &past, &word] {
            assert_eq!(held(x(code, 3, 6, 7) | 1 << 10 | 1, 0..4, set, false), 4);
        }
    }
}

#[test]
fn the_logic_and_the_shifts() {
    for code in [28, 60, 124, 284, 316, 412, 444, 476, 26, 58, 922, 954, 986, 24, 27, 536, 539, 792, 794] {
        for record in [0, 1] {
            plain(x(code, 7, 3, 8) | record);
        }
    }
    // The shifts by a register, by every count that matters.
    for code in [24, 27, 536, 539, 792, 794] {
        for by in [0, 1, 31, 32, 33, 63, 64, 65, 127, 128] {
            assert_eq!(held(x(code, 7, 3, 8) | 1, 0..6, &move |ppu, _| ppu.r[8] = by, false), 6);
        }
    }
    for by in [0, 1, 15, 31] {
        plain(x(824, 7, 3, by));
        plain(x(824, 7, 3, by) | 1);
        plain(x(826, 7, 3, by));
        plain(x(827, 7, 3, by) | 1);
    }
    for code in [0, 32] {
        plain(x(code, 0, 6, 7));
        plain(x(code, 0b10101, 6, 7));
    }
}

#[test]
fn the_condition_register_and_the_special_registers() {
    for code in [33, 129, 193, 225, 257, 289, 417, 449] {
        plain(form(19, 3, 9, 30) | code << 1);
        plain(form(19, 31, 0, 0) | code << 1);
    }
    plain(form(19, 0b01100, 0b10100, 0));
    plain(x(19, 3, 0, 0));
    for fields in [0xff, 0x80, 0x01, 0x5a, 0] {
        plain(x(144, 3, 0, 0) | fields << 12);
    }
    plain(x(512, 0b01000, 0, 0));
    for register in [1, 8, 9, 256, 268, 269] {
        plain(x(339, 3, register & 31, register >> 5));
    }
    plain(x(371, 3, 12, 8));
    plain(x(371, 3, 13, 8));
    for register in [1, 8, 9, 256] {
        plain(x(467, 3, register & 31, register >> 5));
    }
    // The hints of the cache change nothing.
    for code in [54, 86, 246, 278, 470, 598, 854, 982] {
        plain(x(code, 0, 4, 5));
    }
}

#[test]
fn the_branches() {
    for word in [0x4800_0010, 0x4800_0011, 0x4bff_fff0, 0x4800_0102, 0x4800_0103, 0x4800_0000] {
        plain(word);
    }
    // Every way a conditional branch decides, with and without the counter.
    for options in 0..32 {
        for bit in [0, 2, 31] {
            for tail in [0x20, 0x21, 0xfff0, 0x22] {
                plain(form(16, options, bit, 0) | tail);
            }
            for link in [0, 1] {
                plain(form(19, options, bit, 0) | 16 << 1 | link);
                plain(form(19, options | 4, bit, 0) | 528 << 1 | link);
            }
        }
    }
    // A call of the kernel is counted, and the counter is past it.
    plain(0x4400_0002);
}

#[test]
fn the_traps() {
    for to in [0, 1, 2, 4, 8, 16, 31, 0b10100] {
        for number in [0, 1, 0xffff] {
            held(form(2, to, 6, 0) | number, 0..24, &|_, _| {}, true);
            held(form(3, to, 6, 0) | number, 0..24, &|_, _| {}, true);
        }
        held(x(4, to, 6, 7), 0..24, &|_, _| {}, true);
        held(x(68, to, 6, 7), 0..24, &|_, _| {}, true);
    }
    // One that is never taken is the lift's.
    plain(form(3, 0, 6, 0));
}

#[test]
fn the_loads_and_the_stores() {
    for primary in 32..=45 {
        plain(form(primary, 3, 4, 0) | 0x10);
        plain(form(primary, 3, 4, 0) | 0xfff0);
    }
    for primary in 48..=55 {
        plain(form(primary, 3, 4, 0) | 0x18);
    }
    // The registers from one on, loaded and stored.
    for first in [31, 28, 14] {
        plain(form(46, first, 4, 0) | 0x20);
        plain(form(47, first, 4, 0) | 0x20);
    }
    for tail in [0x20, 0x21, 0x22] {
        plain(form(58, 3, 4, 0) | tail);
    }
    for tail in [0x20, 0x21] {
        plain(form(62, 3, 4, 0) | tail);
    }
    for code in [23, 55, 21, 53, 87, 119, 279, 311, 343, 375, 341, 373, 534, 790, 151, 183, 149, 181, 215, 247, 407, 439, 662, 918] {
        plain(x(code, 3, 4, 5));
    }
    for code in [535, 567, 599, 631, 663, 695, 727, 759, 983] {
        plain(x(code, 3, 4, 5));
    }
    // A base of register zero is none.
    plain(x(23, 3, 0, 4));
    assert_eq!(held(form(32, 3, 0, 0) | 0x10, 0..4, &|_, _| {}, false), 0);
    // A line of the cache cleared.
    plain(x(1014, 0, 4, 5));
    // An address whose page is not mapped, and one over two pages, are the interpreter's.
    for word in [form(32, 3, 4, 0), x(21, 3, 4, 5), form(36, 3, 4, 0), form(62, 3, 4, 0)] {
        assert_eq!(held(word, 0..4, &|ppu, _| (ppu.r[4], ppu.r[5]) = (0x5_0000, 0), false), 0);
        assert_eq!(held(word, 0..4, &|ppu, _| (ppu.r[4], ppu.r[5]) = (0x1_ffff, 0), true), 0);
    }
}

#[test]
fn the_reservations() {
    for code in [20, 84] {
        assert_eq!(held(x(code, 3, 4, 5), 0..24, &|ppu, _| ppu.r[5] &= !7, false), 24);
    }
    // A store that holds, one whose value changed, one at another address and one with no
    // reservation: the seeds give each.
    for code in [150, 214] {
        let set = |ppu: &mut Ppu, _: &mut Memory| {
            ppu.r[5] &= !7;
            ppu.r[4] &= !7;
            ppu.reserved_at = (ppu.r[4] + if ppu.steps % 3 == 0 { 8 } else { ppu.r[5] }) as u32;
        };
        assert_eq!(held(x(code, 3, 4, 5) | 1, 0..48, &set, false), 48);
    }
}

#[test]
fn the_float_unit() {
    for primary in [59, 63] {
        for code in [18, 20, 21, 22, 25, 28, 29, 30, 31] {
            for record in [0, 1] {
                plain(form(primary, 3, 6, 7) | 8 << 6 | code << 1 | record);
            }
        }
    }
    plain(form(59, 3, 6, 7) | 24 << 1);
    plain(form(63, 3, 6, 7) | 8 << 6 | 23 << 1);
    plain(form(63, 3, 6, 7) | 26 << 1);
    for code in [0, 32] {
        plain(form(63, 0, 6, 7) | code << 1);
        plain(form(63, 0b01100, 6, 7) | code << 1);
    }
    for code in [12, 14, 15, 814, 815, 846, 40, 72, 136, 264, 583] {
        for record in [0, 1] {
            plain(form(63, 3, 0, 7) | code << 1 | record);
        }
    }
    for fields in [0xff, 0x01, 0x80, 0x24] {
        plain(form(63, 0, 0, 7) | fields << 17 | 711 << 1);
    }
    for field in [0, 3, 7] {
        plain(form(63, field << 2, 0, 0) | 0xb << 12 | 134 << 1);
        plain(form(63, 2 << 2, field << 2, 0) | 64 << 1);
    }
    for bit in [0, 5, 30, 31] {
        plain(form(63, bit, 0, 0) | 38 << 1);
        plain(form(63, bit, 0, 0) | 70 << 1 | 1);
    }
}

/// The vector unit's instructions of two registers, by their codes.
#[test]
fn the_vector_unit() {
    let two = [
        0, 64, 128, 384, 512, 576, 640, 768, 832, 896, 1024, 1088, 1152, 1408, 1536, 1600, 1664, 1792, 1856, 1920, // sums
        2, 66, 130, 258, 322, 386, 514, 578, 642, 770, 834, 898, 1026, 1090, 1154, 1282, 1346, 1410, // least, greatest, mean
        4, 68, 132, 260, 324, 388, 516, 580, 644, 772, 836, 900, 452, 708, 1036, 1100, // shifts
        1028, 1092, 1156, 1220, 1284, // logic
        8, 72, 264, 328, 520, 584, 776, 840, // products
        10, 74, 1034, 1098, // floats
        12, 76, 140, 268, 332, 396, // merges
        14, 78, 142, 206, 270, 334, 398, 462, // packs
        6, 70, 134, 198, 454, 518, 582, 646, 710, 774, 838, 902, // compares
    ];
    for code in two {
        plain(form(4, 3, 6, 7) | code);
        plain(form(4, 3, 6, 6) | code);
        plain(form(4, 3, 3, 7) | code);
    }
    // The compares that record.
    for code in [6, 70, 134, 198, 454, 518, 582, 646, 710, 774, 838, 902] {
        plain(form(4, 3, 6, 7) | code | 0x400);
        plain(form(4, 3, 6, 6) | code | 0x400);
    }
    // Those of one register, some with a number.
    for code in [266, 330, 522, 586, 650, 714, 526, 590, 654, 718] {
        plain(form(4, 3, 0, 7) | code);
    }
    for code in [524, 588, 652, 780, 844, 908, 778, 842, 906, 970] {
        for number in [0, 1, 3, 15, 16, 31] {
            plain(form(4, 3, number, 7) | code);
        }
    }
    plain(form(4, 3, 0, 0) | 1540);
    plain(form(4, 0, 0, 7) | 1604);
    // Those of three.
    for code in [32, 33, 34, 36, 37, 38, 39, 40, 41, 42, 43, 46, 47] {
        plain(form(4, 3, 6, 7) | 8 << 6 | code);
        plain(form(4, 3, 3, 3) | 3 << 6 | code);
    }
    for by in [0, 1, 7, 15] {
        plain(form(4, 3, 6, 7) | by << 6 | 44);
    }
}

#[test]
fn the_vector_loads_and_stores() {
    for code in [6, 38, 7, 39, 71, 103, 359, 231, 487, 135, 167, 199] {
        plain(x(code, 3, 4, 5));
    }
    // A part of a register on one side of an address: nothing is on the right of one at the
    // start of its sixteen bytes, which the lift leaves to the interpreter.
    for code in [519, 775, 647, 903] {
        plain(x(code, 3, 4, 5));
    }
    for code in [551, 807, 679, 935] {
        assert_eq!(held(x(code, 3, 4, 5), 0..24, &|ppu, _| (ppu.r[4], ppu.r[5]) = (u64::from(DATA) + 0x100, ppu.r[5] | 1), false), 24);
        held(x(code, 3, 4, 5), 0..24, &|ppu, _| (ppu.r[4], ppu.r[5]) = (u64::from(DATA) + 0x100, 0), true);
    }
}
