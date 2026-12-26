//! Programs of random pairs, compiled and interpreted from the same registers and memory.

use ra_asm_platform::ps2::vu::Vu;

use super::*;

const NOP: u32 = 0x2ff;
const END: u32 = 1 << 30;

struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }

    fn of(&mut self, count: u32) -> u32 {
        self.next() % count
    }

    /// A number a program has, or one where the arithmetic turns.
    fn value(&mut self) -> u32 {
        const TURNS: [u32; 12] = [
            0,
            0x8000_0000,
            1,
            0x007f_ffff,
            0x0080_0000,
            0x3f80_0000,
            0xbf80_0000,
            0x7f7f_ffff,
            0x7fff_ffff,
            0xffff_ffff,
            0x7f80_0000,
            0x4b00_0001,
        ];
        let n = self.next();
        match n % 8 {
            0 => TURNS[(n >> 8) as usize % TURNS.len()],
            1 => self.next(),
            // Near one another, so that sums take away.
            _ => (n & 0x8000_0000) | (0x3c00_0000 + (self.next() & 0x07ff_ffff)),
        }
    }

    fn upper(&mut self) -> u32 {
        let fields = self.of(16) << 21 | self.of(8) << 16 | self.of(8) << 11;
        match self.of(8) {
            0 => NOP,
            1 | 2 => {
                // Those whose code is in two fields: the accumulator's, the conversions, the clip.
                let code = [
                    0, 5, 10, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 44, 45,
                    46,
                ];
                let code = code[self.of(code.len() as u32) as usize];
                let fields = if matches!(code, 31 | 46) { fields & !(15 << 21) | 0xe << 21 } else { fields };
                fields | (code >> 2) << 6 | 60 | code & 3
            }
            _ => fields | self.of(8) << 6 | self.of(48),
        }
    }

    fn lower(&mut self) -> u32 {
        let fields = self.of(16) << 21 | self.of(8) << 16 | self.of(8) << 11;
        let small = |this: &mut Self| this.next() & 0x7ff;
        match self.of(12) {
            0 | 1 => 0,
            2 => fields | small(self),
            3 => 1 << 25 | fields | small(self),
            4 => (8 + self.of(2)) << 25 | fields | small(self),
            // The flags' readers and writers.
            5 | 6 => {
                let op = [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x1a, 0x1b, 0x1c][self.of(12) as usize];
                op << 25 | fields | small(self)
            }
            7 => (4 + self.of(2)) << 25 | fields | small(self),
            8 => 0x40 << 25 | fields | self.of(8) << 6 | [48, 49, 50, 52, 53][self.of(5) as usize],
            _ => {
                let codes = [
                    48, 49, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 100, 104, 105, 108, 112, 113, 114, 115, 118,
                    120, 121, 122, 123,
                ];
                let code = codes[self.of(codes.len() as u32) as usize];
                0x40 << 25 | fields | (code >> 2) << 6 | 60 | code & 3
            }
        }
    }

    /// A program with a loop, a condition ahead and a call.
    fn program(&mut self) -> Vec<(u32, u32)> {
        let mut pairs = vec![(NOP, 8 << 25 | 9 << 16 | 5)];
        for _ in 0..40 {
            let immediate = self.of(12) == 0;
            let lower = if immediate { self.value() } else { self.lower() };
            pairs.push((self.upper() | u32::from(immediate) << 31, lower));
        }
        // Forward over three pairs on a register the pair before may have written.
        let test = [0x28, 0x29, 0x2c, 0x2d, 0x2e, 0x2f][self.of(6) as usize];
        pairs[12].1 = test << 25 | self.of(8) << 16 | self.of(8) << 11 | 4;
        pairs[13].1 = 0;
        // The call goes behind the end, and comes back.
        pairs[20] = (self.upper(), 0x21 << 25 | 10 << 16 | (pairs.len() as u32 + 5 - 21));
        pairs[21].1 = 0;
        for n in [13, 20, 21] {
            pairs[n].0 &= !(1 << 31);
        }
        pairs.push((NOP, 9 << 25 | 9 << 16 | 9 << 11 | 1));
        pairs.push((self.upper(), 0));
        let back = 1i32 - pairs.len() as i32 - 1;
        pairs.push((NOP, 0x29 << 25 | 9 << 11 | back.cast_unsigned() & 0x7ff));
        pairs.push((self.upper(), 0));
        pairs.push((self.upper() | END, 0));
        assert_eq!(pairs.len(), 46);
        pairs.insert(46, (self.upper(), 0));
        // The call's pairs, which a jump through the link ends.
        pairs.push((self.upper(), 0));
        pairs.push((self.upper(), 0x24 << 25 | 10 << 11));
        pairs.push((self.upper(), 0));
        pairs[20].1 = 0x21 << 25 | 10 << 16 | (47 - 21);
        pairs
    }
}

struct Ready(Vec<Made>);

impl Compiler for Ready {
    fn ask(&mut self, program: Asked) {
        panic!("asked for the program at {}", program.entry);
    }

    fn done(&mut self) -> Vec<Made> {
        std::mem::take(&mut self.0)
    }
}

#[test]
fn compiled_programs_do_as_interpreted_ones() {
    let dir = std::env::temp_dir().join(format!("ra-vu-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut numbers = Numbers(0x1234_5678_9abc_def1);
    let programs: Vec<Vec<u32>> = (0..24)
        .map(|_| {
            let mut words: Vec<u32> = numbers.program().into_iter().flat_map(|(upper, lower)| [lower, upper]).collect();
            words.resize(1024, 0);
            words
        })
        .collect();
    let made: Vec<Made> = std::thread::scope(|scope| {
        let workers: Vec<_> = programs
            .chunks(6)
            .map(|some| {
                let dir = &dir;
                scope.spawn(move || {
                    let one = |words: &Vec<u32>| compile(dir, Asked { entry: 0, words: words.clone(), status: true }).unwrap();
                    some.iter().map(one).collect::<Vec<_>>()
                })
            })
            .collect();
        workers.into_iter().flat_map(|worker| worker.join().unwrap()).collect()
    });
    for (number, (words, made)) in programs.iter().zip(made).enumerate() {
        assert!(made.code.is_some(), "program {number} did not compile");
        let mut units = [Vu::new(0x1000), Vu::new(0x1000)];
        units[1].compile_with(Box::new(Ready(vec![made])), true);
        for unit in &mut units {
            unit.program = words.iter().flat_map(|word| word.to_le_bytes()).collect();
            unit.changed = true;
        }
        for _ in 0..200 {
            let memory: Vec<u8> = (0..0x400).flat_map(|_| numbers.value().to_le_bytes()).collect();
            let registers: Vec<u128> = (0..8).map(|_| (0..4).fold(0, |all, _| all << 32 | u128::from(numbers.value()))).collect();
            let integers: Vec<u32> = (0..8).map(|_| numbers.next() & 0xffff).collect();
            let sent = units.each_mut().map(|unit| {
                unit.memory.copy_from_slice(&memory);
                registers.iter().enumerate().for_each(|(n, value)| unit.set_vf(n, *value));
                integers.iter().enumerate().for_each(|(n, value)| unit.set_control(n, *value));
                let mut sent = Vec::new();
                unit.run(Some(0), &mut |memory, at| sent.push((at, memory[at..at + 16].to_vec())));
                sent
            });
            let state = units.each_ref().map(|unit| {
                let floats: Vec<u128> = (0..32).map(|n| unit.vf(n)).collect();
                (floats, (0..28).map(|n| unit.control(n)).collect::<Vec<_>>(), unit.ran, unit.memory.clone())
            });
            for n in 0..32 {
                assert_eq!(state[0].0[n], state[1].0[n], "vf{n} of program {number}: {:032x} and {:032x}", state[0].0[n], state[1].0[n]);
            }
            assert_eq!(state[0].1, state[1].1, "the control registers of program {number}");
            assert_eq!(state[0].2, state[1].2, "the pairs of program {number}");
            assert!(state[0].3 == state[1].3, "the memory of program {number}");
            assert_eq!(sent[0], sent[1], "the packets of program {number}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
