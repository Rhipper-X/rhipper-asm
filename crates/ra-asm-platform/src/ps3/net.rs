//! The network as the kernel gives it to a process, with no cable in and no access point near:
//! sockets are made, named and listened on, nothing ever arrives at one, and nothing sent
//! leaves. A call of these gives a count, or the error's number taken from nothing.

use super::kernel::{Kernel, Wait};

/// The errors, as this stack numbers them.
const BAD_SOCKET: i64 = 9;
const WOULD_WAIT: i64 = 35;
const NO_NETWORK: i64 = 51;
const NOT_CONNECTED: i64 = 57;

/// The flag of a call, and the option of a socket, that say it never waits.
const NO_WAIT: u64 = 0x80;
const NEVER_WAITS: u64 = 0x1100;

#[derive(Debug, Default)]
pub(super) struct Net {
    /// The sockets open, each with whether it waits.
    sockets: Vec<Option<bool>>,
}

impl Kernel {
    /// The network's calls, 700 to 726. Nothing is given while the thread that asks waits.
    pub(super) fn net_call(&mut self, number: u64, a: &[u64; 8]) -> Option<u64> {
        let failed = |error: i64| Some((-error) as u64);
        let socket = self.net.sockets.get(a[0] as usize).copied().flatten();
        if matches!(number, 700..=712 | 714) && socket.is_none() {
            return failed(BAD_SOCKET);
        }
        match number {
            // Someone to connect, or something to read: neither comes.
            700 | 707 | 708 => {
                if socket == Some(false) || (number != 700 && a[3] & NO_WAIT != 0) {
                    return failed(WOULD_WAIT);
                }
                self.wait(Wait::Sleep, 0);
                None
            }
            702 | 709 | 710 => failed(NO_NETWORK),
            703 => failed(NOT_CONNECTED),
            // Its own name, which is no address, and its options, which are all off.
            704 | 705 => {
                let (to, size_at) = if number == 704 { (a[1], a[2]) } else { (a[3], a[4]) };
                let size = self.memory.u32(size_at as u32).unwrap_or(0).min(0x80);
                self.memory.write(to as u32, &vec![0; size as usize]);
                Some(0)
            }
            711 => {
                if a[2] == NEVER_WAITS {
                    let waits = self.memory.u32(a[3] as u32) == Some(0);
                    self.net.sockets[a[0] as usize] = Some(waits);
                }
                Some(0)
            }
            713 => {
                let free = self.net.sockets.iter().position(Option::is_none).unwrap_or(self.net.sockets.len());
                if free == self.net.sockets.len() {
                    self.net.sockets.push(None);
                }
                self.net.sockets[free] = Some(true);
                Some(free as u64)
            }
            714 => {
                self.net.sockets[a[0] as usize] = None;
                Some(0)
            }
            // Which of some sockets have something: none, once the time given has passed.
            715 => {
                for n in 0..a[1].min(0x400) as u32 {
                    self.memory.store(a[0] as u32 + n * 8 + 6, [0u8; 2]);
                }
                match a[2] as i32 {
                    0 => Some(0),
                    time => {
                        self.wait(Wait::Sleep, if time < 0 { 0 } else { time as u64 * 1000 });
                        None
                    }
                }
            }
            716 => {
                for set in &a[1..4] {
                    if *set != 0 {
                        self.memory.write(*set as u32, &[0; 0x80]);
                    }
                }
                let time = (a[4] != 0).then(|| {
                    let (seconds, rest) = (self.memory.u64(a[4] as u32).unwrap_or(0), self.memory.u64(a[4] as u32 + 8).unwrap_or(0));
                    seconds.saturating_mul(1_000_000).saturating_add(rest)
                });
                if time == Some(0) {
                    return Some(0);
                }
                self.wait(Wait::Sleep, time.unwrap_or(0));
                None
            }
            // Named, listened on, shut, and what is asked of the stack as a whole: taken.
            _ => Some(0),
        }
    }
}
