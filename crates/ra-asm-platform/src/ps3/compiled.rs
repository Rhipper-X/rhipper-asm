//! The main processor's code run as functions of the host. Whoever compiles ([`Compiler`]) is told
//! of each stretch of code the kernel loads and of each place a thread comes to that it has no
//! function for, and gives functions back as it makes them; a thread runs those, and the
//! interpreter ([`super::ppu`]) only what none covers.
//!
//! A compiled function works on the processor where it is ([`super::ppu::LAYOUT`]) and on memory
//! through the table of its pages. It runs from the processor's counter, which is the start of
//! one of its blocks, and comes back when the thread leaves it: to go on elsewhere, at a call of
//! the kernel, or for the interpreter to run the one instruction at the counter, which is how it
//! leaves whatever it does not do itself (an instruction it has not, an address that is not
//! mapped or that crosses two pages, a trap). Each block counts its instructions before it runs
//! and does not run if that would pass the count the thread may run to: the interpreter runs the
//! few that are left. So a thread runs exactly the instructions it would interpreted, and gives
//! way at the same one.

use super::memory::{MET, Memory, UNKNOWN, WITHIN};
use super::ppu::{Ppu, Stop};

/// A compiled function: it is given the processor, and says how it left.
pub type Entry = unsafe extern "C" fn(*mut Ppu) -> u32;

/// How a compiled function left: the thread goes on at the counter; the interpreter runs the
/// instruction at the counter; the thread calls the kernel, the counter past the call.
pub const ON: u32 = 0;
pub const ONE: u32 = 1;
pub const CALL: u32 = 2;

/// A function made of code that was loaded: the addresses a thread may enter it at, each the
/// start of a block, and the stretches of code it covers, each a start and a count of bytes.
#[derive(Debug, Clone)]
pub struct Function {
    pub code: usize,
    pub heads: Vec<u32>,
    pub covers: Vec<(u32, u32)>,
}

/// Who compiles a process's code for the host.
pub trait Compiler {
    /// Code was loaded at `start`. Gives the name its bytes have, and the functions already made
    /// of code of that name.
    fn found(&mut self, start: u32, bytes: &[u8]) -> (u64, Vec<Function>);

    /// A thread came to places in the code named `key` that no function can be entered at.
    fn met(&mut self, key: u64, places: &[u32]);

    /// The functions made since this was last asked, each with the name of its code.
    fn made(&mut self) -> Vec<(u64, Function)>;
}

/// What became of the instructions a run's threads ran.
#[derive(Debug, Default, Clone)]
pub struct Ran {
    /// The instructions the threads ran, and those of them the interpreter ran.
    pub all: u64,
    pub interpreted: u64,
    /// The turns the threads were given, and how long this machine took over them.
    pub turns: u64,
    pub spent: std::time::Duration,
    /// The places threads came to that no function could be entered at, each once.
    pub met: u64,
    /// Those of the last turn, for the compiler.
    pub(super) places: Vec<u32>,
}

impl Memory {
    /// Takes a function made of code loaded here: a thread that comes to one of its blocks runs it.
    pub fn take_function(&mut self, function: &Function) {
        for &(start, size) in &function.covers {
            for at in (start..start.saturating_add(size)).step_by(4) {
                if matches!(self.code(at), UNKNOWN | MET) {
                    self.set_code(at, WITHIN);
                }
            }
        }
        for &head in &function.heads {
            self.set_code(head, function.code);
        }
    }

    /// Runs at most `budget` instructions of a thread, as [`Ppu::run`] does, by the compiled
    /// functions wherever the thread is at the start of a block of one.
    pub fn run(&mut self, ppu: &mut Ppu, budget: u64, ran: &mut Ran) -> Stop {
        ppu.limit = ppu.steps + budget;
        ppu.pages = self.tops() as usize;
        // Whether the thread came to where it is by a branch: a place it only runs on to, or
        // was cut off at, is not one a function is made to start at.
        let mut came = !std::mem::take(&mut ppu.cut);
        while ppu.steps < ppu.limit {
            let code = self.code(ppu.pc);
            if code > WITHIN {
                // SAFETY: the address is of a function a compiler made for this processor's
                // layout, which stays loaded for the whole run; it reads and writes the
                // processor and the pages the table names, which nothing else does meanwhile.
                let left = unsafe { std::mem::transmute::<usize, Entry>(code)(ppu) };
                match left {
                    ON => {
                        came = true;
                        continue;
                    }
                    CALL => return Stop::Call,
                    // Its blocks before the one it stopped at may have spent the turn.
                    _ if ppu.steps >= ppu.limit => continue,
                    _ => {}
                }
            } else if code != MET && came && self.region(ppu.pc).is_some() {
                self.set_code(ppu.pc, MET);
                ran.met += 1;
                ran.places.push(ppu.pc);
            }
            ran.interpreted += 1;
            let before = ppu.pc;
            let stop = ppu.run(self, 1);
            if stop != Stop::Budget {
                return stop;
            }
            came = ppu.pc != before.wrapping_add(4);
        }
        ppu.cut = !came;
        Stop::Budget
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A function whose blocks spend what is left of the turn and that stops at the next.
    unsafe extern "C" fn spends(ppu: *mut Ppu) -> u32 {
        // SAFETY: the run gives it the processor it runs.
        let ppu = unsafe { &mut *ppu };
        ppu.steps = ppu.limit;
        ppu.pc += 8;
        ONE
    }

    /// A function that leaves its next block to the interpreter when the turn is spent has
    /// spent it: the interpreter runs nothing more, and the thread is where the function left it.
    #[test]
    fn a_turn_a_function_spends_is_over() {
        let mut memory = Memory::new();
        memory.map(0x1_0000, 0x1_0000);
        // Two instructions that do nothing, and one that adds one to a register.
        for (n, word) in [0x6000_0000u32, 0x6000_0000, 0x3863_0001].into_iter().enumerate() {
            memory.write(0x1_0000 + 4 * n as u32, &word.to_be_bytes());
        }
        memory.found(0x1_0000, 12, 1);
        memory.take_function(&Function {
            code: spends as *const () as usize,
            heads: vec![0x1_0000, 0x1_0008],
            covers: vec![(0x1_0000, 12)],
        });
        let (mut ppu, mut ran) = (Ppu::new(), Ran::default());
        ppu.pc = 0x1_0000;
        assert_eq!(memory.run(&mut ppu, 2, &mut ran), Stop::Budget);
        assert_eq!((ppu.steps, ppu.pc, ppu.r[3], ran.interpreted), (2, 0x1_0008, 0, 0));
    }
}
