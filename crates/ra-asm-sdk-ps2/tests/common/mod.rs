//! A console for the tests of [`ra_asm_sdk_ps2::Ps2`]: main memory, the registers, the
//! repository's own Graphics Synthesizer behind the privileged registers and the GIF's DMA
//! channel, and a kernel that answers the calls the SDK makes. There is one to a test's thread,
//! since the kernel is a type and has nothing to hold.

use std::cell::RefCell;
use std::collections::HashMap;

use ra_asm_platform::host::Frame;
use ra_asm_platform::ps2::front::Gs;
use ra_asm_sdk_ps2::bus::Bus;
use ra_asm_sdk_ps2::kernel::{Handler, Kernel, SemaParam, ThreadParam, number};
use ra_asm_sdk_ps2::{dma, gs, map, timer};

/// The bytes of main memory the machine has: enough for the staging memory of a test.
pub(crate) const RAM: usize = 2 << 20;
/// The kernel's id of the thread a test runs on.
pub(crate) const MAIN: i32 = 1;

pub(crate) struct Machine {
    pub ram: Vec<u8>,
    pub gs: Gs,
    /// The registers that only keep what is written.
    pub registers: HashMap<u32, u64>,
    /// What went out of the serial port.
    pub text: Vec<u8>,
    /// The clock's timer, and how many lines pass at each read of it.
    pub count: u16,
    pub lines_a_read: u16,
    /// Every call of the kernel, in order.
    pub calls: Vec<(i32, Vec<u64>)>,
    /// Each semaphore's count and most.
    pub semaphores: Vec<Option<(i32, i32)>>,
    pub threads: Vec<ThreadParam>,
    pub current: i32,
    /// The handler of the vertical blank and its word, and whether its line is on.
    pub handler: Option<(u64, u64)>,
    pub line_on: bool,
    /// A thread that gives way finds a vertical blank has passed.
    pub blank_on_yield: bool,
    /// The GIF's channel never ends.
    pub stuck: bool,
}

thread_local! {
    static MACHINE: RefCell<Machine> = RefCell::new(Machine {
        ram: vec![0; RAM],
        gs: Gs::new(),
        registers: HashMap::new(),
        text: Vec::new(),
        count: 0,
        lines_a_read: 0,
        calls: Vec::new(),
        semaphores: Vec::new(),
        threads: Vec::new(),
        current: MAIN,
        handler: None,
        line_on: false,
        blank_on_yield: false,
        stuck: false,
    });
}

/// Looks at the test's machine, or changes it.
pub(crate) fn machine<R>(work: impl FnOnce(&mut Machine) -> R) -> R {
    MACHINE.with(|machine| work(&mut machine.borrow_mut()))
}

/// The picture of the field the synthesizer shows.
pub(crate) fn picture() -> Frame {
    machine(|m| m.gs.frame())
}

/// The calls of the kernel so far with this number.
pub(crate) fn calls(number: i32) -> Vec<Vec<u64>> {
    machine(|m| m.calls.iter().filter(|(n, _)| *n == number).map(|(_, arguments)| arguments.clone()).collect())
}

/// A vertical blank: the synthesizer's, and the kernel's call of the handler.
pub(crate) fn blank() {
    let handler = machine(|m| {
        m.gs.vblank();
        m.handler.filter(|_| m.line_on)
    });
    if let Some((handler, word)) = handler {
        // SAFETY: the word is the `Handler` the SDK gave `AddIntcHandler`.
        let handler = unsafe { std::mem::transmute::<usize, Handler>(handler as usize) };
        handler(2, word as usize);
    }
}

impl Machine {
    fn load(&mut self, at: u32, bytes: usize) -> u128 {
        let timers = timer::base(0)..timer::base(4);
        if (at as usize) < RAM {
            let mut all = [0; 16];
            all[..bytes].copy_from_slice(&self.ram[at as usize..at as usize + bytes]);
            u128::from_le_bytes(all)
        } else if (map::GS..map::GS + map::GS_SIZE).contains(&at) {
            u128::from(self.gs.read(u64::from(at - map::GS)))
        } else if timers.contains(&at) && at & 0x7f0 == timer::COUNT {
            self.count = self.count.wrapping_add(self.lines_a_read);
            u128::from(self.count)
        } else {
            u128::from(self.registers.get(&at).copied().unwrap_or(0))
        }
    }

    fn store(&mut self, at: u32, bytes: usize, value: u128) {
        let gif = dma::base(dma::channel::GIF);
        if (at as usize) < RAM {
            self.ram[at as usize..at as usize + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        } else if (map::GS..map::GS + map::GS_SIZE).contains(&at) {
            assert_eq!(bytes, 8, "a privileged register is written whole");
            self.gs.write(u64::from(at - map::GS), value as u64);
        } else if at == map::SIO_TXFIFO {
            self.text.push(value as u8);
        } else if at == gif + dma::CHCR && value as u32 & dma::chcr::START != 0 && !self.stuck {
            assert_eq!(value as u32, 0x101, "a run from memory");
            assert_ne!(self.registers[&dma::D_CTRL] & 1, 0, "the controller is on");
            let (from, quadwords) = (self.registers[&(gif + dma::MADR)] as usize, self.registers[&(gif + dma::QWC)] as usize);
            for at in (from..from + 16 * quadwords).step_by(16) {
                let half = |at: usize| u64::from_le_bytes(self.ram[at..at + 8].try_into().unwrap());
                let (low, high) = (half(at), half(at + 8));
                self.gs.gif(low, high);
            }
            self.registers.insert(at, 1);
        } else {
            self.registers.insert(at, value as u64);
        }
    }
}

/// The machine's bus.
pub(crate) struct Wire;

macro_rules! widths {
    ($($read:ident, $write:ident, $ty:ty, $bytes:literal;)*) => {
        impl Bus for Wire {
            $(
                fn $read(&mut self, physical: u32) -> $ty {
                    machine(|m| m.load(physical, $bytes)) as $ty
                }

                fn $write(&mut self, physical: u32, value: $ty) {
                    machine(|m| m.store(physical, $bytes, u128::from(value)));
                }
            )*
        }
    };
}

widths! {
    read8, write8, u8, 1;
    read16, write16, u16, 2;
    read32, write32, u32, 4;
    read64, write64, u64, 8;
    read128, write128, u128, 16;
}

/// The machine's kernel. A thread started runs at once, to its end, as a call nested in the one
/// that started it; a wait that would never end is a failed test.
pub(crate) struct Os;

impl Kernel for Os {
    fn syscall(call: i32, arguments: &[u64]) -> u64 {
        let a = |n: usize| arguments.get(n).copied().unwrap_or(0);
        let semaphore = |m: &mut Machine, work: &dyn Fn(&mut (i32, i32)) -> i64| match m.semaphores.get_mut(a(0) as usize) {
            Some(Some(state)) => work(state) as u64,
            _ => u64::MAX,
        };
        machine(|m| m.calls.push((call, arguments.to_vec())));
        match call {
            number::GET_MEMORY_SIZE => u64::from(map::RAM_SIZE),
            number::GET_THREAD_ID => machine(|m| m.current) as u64,
            number::CHANGE_THREAD_PRIORITY | number::EXIT_DELETE_THREAD => 0,
            number::ADD_INTC_HANDLER => machine(|m| {
                assert_eq!(a(0), 2, "the start of the vertical blank");
                m.handler = Some((a(1), a(3)));
                1
            }),
            number::ENABLE_INTC => machine(|m| {
                m.line_on |= a(0) == 2;
                0
            }),
            number::GS_PUT_IMR => machine(|m| {
                let before = m.gs.read(u64::from(gs::privileged::IMR));
                m.gs.write(u64::from(gs::privileged::IMR), a(0));
                before
            }),
            // As the machine's own kernel does it.
            number::SET_GS_CRT => machine(|m| {
                m.gs.write(u64::from(gs::privileged::SMODE2), a(0) & 1 | (a(2) & 1) << 1);
                0
            }),
            number::ROTATE_THREAD_READY_QUEUE => {
                if machine(|m| m.blank_on_yield) {
                    blank();
                }
                0
            }
            number::CREATE_SEMA => machine(|m| {
                // SAFETY: the argument is the address of the record the SDK made.
                let param = unsafe { &*(a(0) as usize as *const SemaParam) };
                m.semaphores.push(Some((param.init_count, param.max_count)));
                m.semaphores.len() as u64 - 1
            }),
            number::DELETE_SEMA => machine(|m| {
                m.semaphores[a(0) as usize] = None;
                a(0)
            }),
            number::SIGNAL_SEMA => machine(|m| {
                semaphore(m, &|(count, most)| {
                    *count = (*count + 1).min(*most);
                    0
                })
            }),
            number::WAIT_SEMA => machine(|m| {
                semaphore(m, &|(count, _)| {
                    assert!(*count > 0, "the wait would never end");
                    *count -= 1;
                    0
                })
            }),
            number::CREATE_THREAD => machine(|m| {
                // SAFETY: the argument is the address of the record the SDK made.
                m.threads.push(unsafe { *(a(0) as usize as *const ThreadParam) });
                m.threads.len() as u64 + MAIN as u64
            }),
            number::START_THREAD => {
                let (entry, before) = machine(|m| {
                    let entry = m.threads[(a(0) as i32 - MAIN - 1) as usize].entry;
                    (entry, std::mem::replace(&mut m.current, a(0) as i32))
                });
                // SAFETY: the word is the function the SDK gave `CreateThread`.
                let entry = unsafe { std::mem::transmute::<usize, extern "C" fn(usize)>(entry) };
                entry(a(1) as usize);
                machine(|m| m.current = before);
                a(0)
            }
            other => panic!("the kernel call {other:#x} is not answered"),
        }
    }
}
