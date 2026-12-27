//! Compiled code for a vector unit's programs. A program is known by the pair it starts at and the
//! pairs it comes to; what is compiled runs while the program memory holds those, and what is not
//! yet is interpreted meanwhile.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use super::Vu;

/// A program to compile: where it starts, in pairs, and all of the program memory's words.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Asked {
    pub entry: u16,
    pub words: Vec<u32>,
    /// Whether anything reads the status register's flags.
    pub status: bool,
}

/// The unit as compiled code has it.
#[repr(C, align(16))]
pub struct Registers {
    f: [[u32; 4]; 33],
    vi: [u32; 16],
    q: u32,
    i: u32,
    r: u32,
    p: u32,
    mac: u32,
    clip: u32,
    status: u32,
    top: u32,
    itop: u32,
    pc: u32,
    left: i32,
    on: u32,
    memory: *mut u8,
    of: *mut c_void,
    send: extern "C" fn(*mut c_void, u32),
    elementary: extern "C" fn(u32, *const [u32; 4], u32) -> u32,
}

pub type Code = unsafe extern "C" fn(*mut Registers);

/// A compiled program, and the pairs it was made from with what they were.
pub struct Made {
    pub entry: u16,
    pub status: bool,
    /// The number of a pair and its two words, for each.
    pub pairs: Vec<(u16, [u32; 2])>,
    /// None where the program could not be compiled.
    pub code: Option<Code>,
}

/// What makes programs into code, beside the run.
pub trait Compiler: Send {
    fn ask(&mut self, program: Asked);
    /// The programs done since the last call.
    fn done(&mut self) -> Vec<Made>;
}

#[derive(Default)]
pub(super) struct Native {
    compiler: Option<Box<dyn Compiler>>,
    known: HashMap<u16, Vec<Arc<Made>>>,
    /// What is in the program memory now, by entry: None for what is not compiled yet.
    installed: HashMap<u16, Option<Arc<Made>>>,
    asked: HashSet<u64>,
    /// Something reads the status register's flags, or did.
    status: bool,
    runs: u32,
    /// Every program runs interpreted as well, and those that part from it are said.
    pub(super) shadowed: bool,
    parted: HashSet<usize>,
}

/// Where the packets a program sends go, with the size of its memory.
struct Out<'a> {
    kick: &'a mut dyn FnMut(&[u8], usize),
    memory: (*const u8, usize),
}

extern "C" fn send(of: *mut c_void, at: u32) {
    // SAFETY: `of` is the `Out` of the run that called the code, whose memory the code does not
    // write until this returns.
    let (out, memory) = unsafe {
        let out = &mut *of.cast::<Out>();
        (&mut out.kick, std::slice::from_raw_parts(out.memory.0, out.memory.1))
    };
    out(memory, at as usize);
}

extern "C" fn elementary(code: u32, value: *const [u32; 4], lane: u32) -> u32 {
    // SAFETY: the code gives a register's value.
    Vu::elementary_of(code, unsafe { *value }, lane as usize).0
}

impl Vu {
    /// Has the unit's programs compiled as they come.
    pub fn compile_with(&mut self, compiler: Box<dyn Compiler>, status: bool) {
        self.native = Native { compiler: Some(compiler), status, ..Native::default() };
    }

    /// Has each program run interpreted beside its compiled code, to find where they part.
    pub fn shadow(&mut self) {
        self.native.shadowed = true;
    }

    /// The compiled code of the program at the pair `entry`, asked for if there is none.
    fn code(&mut self, entry: u16) -> Option<Code> {
        let native = &mut self.native;
        let compiler = native.compiler.as_mut()?;
        native.runs = native.runs.wrapping_add(1);
        if native.runs % 256 == 1 {
            for made in compiler.done() {
                native.installed.remove(&made.entry);
                native.known.entry(made.entry).or_default().push(Arc::new(made));
            }
        }
        if std::mem::take(&mut self.changed) {
            native.installed.clear();
            native.status |= self.program.as_chunks::<8>().0.iter().any(|pair| {
                let word = u32::from_le_bytes([pair[0], pair[1], pair[2], pair[3]]);
                pair[7] >> 7 == 0 && matches!(word >> 25, 0x14 | 0x16 | 0x17)
            });
        }
        if let Some(made) = native.installed.get(&entry) {
            return made.as_ref().and_then(|made| made.code);
        }
        let word = |at: usize| u32::from_le_bytes(std::array::from_fn(|n| self.program[at + n]));
        let pair = |n: u16| [word(8 * usize::from(n)), word(8 * usize::from(n) + 4)];
        let status = native.status;
        let found = native
            .known
            .get(&entry)
            .into_iter()
            .flatten()
            .find(|made| (made.status || !status) && made.pairs.iter().all(|&(n, words)| pair(n) == words))
            .cloned();
        if found.is_none() {
            let words: Vec<u32> = (0..self.program.len()).step_by(4).map(word).collect();
            let mut hash = std::hash::DefaultHasher::new();
            let asked = Asked { entry, words, status };
            asked.hash(&mut hash);
            if native.asked.insert(hash.finish()) {
                compiler.ask(asked);
            }
        }
        let code = found.as_ref().and_then(|made| made.code);
        native.installed.insert(entry, found);
        code
    }

    /// Runs the program at the unit's place compiled and interpreted from the same state, and goes
    /// on from what the interpreter left. Says where the two part, once for a program.
    pub(super) fn run_shadowed(&mut self, kick: &mut dyn FnMut(&[u8], usize), limit: u32) {
        let entry = self.pc / 8;
        let state = |unit: &Self| (unit.f, unit.vi, [unit.q, unit.i, unit.r, unit.p, unit.mac, unit.clip], unit.pc);
        let (before, memory, status) = (state(self), self.memory.clone(), self.status);
        let mut sent = Vec::new();
        let compiled = self.run_compiled(&mut |_, at| sent.push(at), limit);
        let (after, written) = (state(self), std::mem::replace(&mut self.memory, memory.clone()));
        let restore = |unit: &mut Self| {
            (unit.f, unit.vi, [unit.q, unit.i, unit.r, unit.p, unit.mac, unit.clip], unit.pc) = before;
            unit.status = status;
        };
        restore(self);
        let mut right = Vec::new();
        self.interpret(&mut |memory, at| {
            right.push(at);
            kick(memory, at);
        });
        let now = state(self);
        if compiled && (now != after || sent != right || self.memory != written) && self.native.parted.insert(entry) {
            eprintln!("the compiled program at {entry:#x} parts from the interpreted one, packets {sent:x?} and {right:x?}");
            for n in (0..33).filter(|&n| now.0[n] != after.0[n]) {
                eprintln!("  vf{n}: {:08x?} for {:08x?}, from {:08x?}", after.0[n], now.0[n], before.0[n]);
            }
            eprintln!("  vi {:x?} for {:x?}", after.1, now.1);
            eprintln!("  q, i, r, p, mac and clip {:x?} for {:x?}, pc {:#x} for {:#x}", after.2, now.2, after.3, now.3);
            for (at, (got, want)) in written.as_chunks::<4>().0.iter().zip(self.memory.as_chunks::<4>().0).enumerate() {
                if got != want {
                    eprintln!("  memory {:#x}: {:08x} for {:08x}", 4 * at, u32::from_le_bytes(*got), u32::from_le_bytes(*want));
                }
            }
        }
    }

    /// Runs the compiled code of the program at the unit's place, if there is any: whether there
    /// was. A program that jumped where its code could not follow goes on from there.
    pub(super) fn run_compiled(&mut self, kick: &mut dyn FnMut(&[u8], usize), limit: u32) -> bool {
        let mut ran = false;
        let mut left = limit.cast_signed();
        while let Some(code) = self.code((self.pc / 8) as u16) {
            let mut out = Out { kick, memory: (self.memory.as_ptr(), self.memory.len()) };
            let mut registers = Registers {
                f: self.f,
                vi: self.vi.map(u32::from),
                q: self.q,
                i: self.i,
                r: self.r,
                p: self.p,
                mac: self.mac,
                clip: self.clip,
                status: self.status,
                top: u32::from(self.top),
                itop: u32::from(self.itop),
                pc: 0,
                left,
                on: 0,
                memory: self.memory.as_mut_ptr(),
                of: (&raw mut out).cast(),
                send,
                elementary,
            };
            // SAFETY: the code was made for this layout, and keeps to the unit's memory.
            unsafe { code(&raw mut registers) };
            self.f = registers.f;
            self.vi = registers.vi.map(|value| value as u16);
            (self.q, self.i, self.r, self.p) = (registers.q, registers.i, registers.r, registers.p);
            (self.mac, self.clip, self.status) = (registers.mac, registers.clip, registers.status);
            self.pc = registers.pc as usize * 8 % self.program.len();
            self.ran[0] += u64::from(!ran);
            self.ran[1] += u64::from(left.abs_diff(registers.left));
            left = registers.left;
            ran = true;
            if registers.on == 0 || left < 0 {
                self.ran[2] += u64::from(left < 0);
                return true;
            }
        }
        if ran {
            // The interpreter's from where the code left it.
            self.ran[0] -= 1;
        }
        false
    }
}
