//! The line to the chip that drives the console's picture and sound outputs: the system software
//! sends it packets that set a mode or ask what is plugged in, and reads its answers.

use super::kernel::errors::EFAULT;
use super::kernel::{Kernel, State, Wait, failed};

/// The way of reading that waits for something to read.
const WAITS: u64 = 1;

/// What was sent and is not answered, and the answers not read yet.
#[derive(Default)]
pub(super) struct Line {
    /// The bytes sent that do not make a whole packet yet.
    sent: Vec<u8>,
    /// The answers' bytes, in the order they are read.
    answers: std::collections::VecDeque<u8>,
    /// Every packet sent, for a message: its number and its length.
    pub(super) packets: Vec<(u32, usize)>,
    /// The events the chip was asked to tell of, as bits, and whether it has told that the
    /// television is plugged in.
    events: u32,
    told: bool,
}

/// A packet's header: the version of the protocol, the length of what follows the length, and
/// the number of what is asked.
const HEADER: usize = 8;

/// What is asked that has more than "done" for an answer.
const INIT: u32 = 0x0000_0001;
const HARDWARE: u32 = 0x0000_0003;
const MONITOR: u32 = 0x0000_0004;
const EVENTS: u32 = 0x0000_0006;
const VIDEO_HARDWARE: u32 = 0x0100_0006;

/// What the chip tells unasked: something was plugged into the digital output. The bit that asks
/// for it is the second.
const PLUGGED: u32 = 0x1000_0002;
const TELL_PLUGGED: u32 = 2;

/// The outputs a monitor is asked of, and how an answer says it went.
const DIGITAL: u32 = 0x00;
const ANALOGUE: u32 = 0x10;
const DONE: u32 = 0;
const NO_SUCH_OUTPUT: u32 = 4;

/// What is on an output, as the chip describes it: on the digital one a television that takes
/// every resolution at both rates and is made for 1280 by 720, and on the analogue one whatever
/// takes what it is sent. Both take all three ways of sending colour, and two channels of plain
/// sound at any rate.
fn monitor(output: u32) -> Vec<u8> {
    let mut all = vec![0u8; 208];
    all[0] = output as u8;
    all[60..63].fill(1);
    all[85] = 1;
    all[87] = 1;
    all[88..92].copy_from_slice(&[1, 2, 127, 7]);
    if output == ANALOGUE {
        all[11] = 3;
        for resolutions in [28, 36, 52] {
            all[resolutions..resolutions + 4].fill(0xff);
        }
        return all;
    }
    // Who made it and when, as a monitor says it of itself, and its name.
    all[1..11].copy_from_slice(&[0x48, 0x33, 0, 1, 0, 0, 0, 1, 1, 26]);
    all[11] = 1;
    all[12..26].copy_from_slice(b"ras television");
    for resolutions in [28, 36, 44] {
        all[resolutions..resolutions + 4].fill(0xff);
    }
    all[35] = 4;
    all[43] = 4;
    all[55] = 1;
    // Where its three colours and its white are, its gamma, and its size in centimetres.
    for (at, value) in [(64, 1023u16), (70, 1023), (76, 341), (78, 341), (82, 100), (152, 60), (154, 34)] {
        all[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }
    all[84] = 1;
    all[156] = 0xf;
    all.truncate(204);
    all
}

impl Kernel {
    /// Takes what a process sends down the line. Gives how many bytes it took.
    pub(super) fn av_send(&mut self, from: u32, size: u64) -> u64 {
        let mut bytes = vec![0; size.min(0x2_0000) as usize];
        if !self.memory.read(from, &mut bytes) {
            return failed(EFAULT);
        }
        self.av.sent.extend(&bytes);
        // Each whole packet is answered in its turn.
        while self.av.sent.len() >= HEADER {
            let length = 4 + usize::from(u16::from_be_bytes([self.av.sent[2], self.av.sent[3]]));
            if self.av.sent.len() < length.max(HEADER) {
                break;
            }
            let packet: Vec<u8> = self.av.sent.drain(..length.max(HEADER)).collect();
            let number = u32::from_be_bytes([packet[4], packet[5], packet[6], packet[7]]);
            if self.trace {
                eprintln!("the outputs' chip is sent {number:#010x}: {:02x?}", &packet[HEADER..]);
            }
            self.av.packets.push((number, packet.len()));
            self.av_answer(number, &packet);
        }
        bytes.len() as u64
    }

    /// Gives a process what the line has for it, up to what it has room for. A thread that
    /// reads to wait, when there is nothing, makes its call again once there is.
    pub(super) fn av_receive(&mut self, to: u32, size: u64, mode: u64) -> Option<u64> {
        if self.av.answers.is_empty() && size != 0 && mode == WAITS {
            self.threads[self.current].ppu.pc -= 4;
            self.wait(Wait::Line, 0);
            return None;
        }
        let take = (size as usize).min(self.av.answers.len());
        let bytes: Vec<u8> = self.av.answers.drain(..take).collect();
        if !self.memory.write(to, &bytes) {
            return Some(failed(EFAULT));
        }
        Some(bytes.len() as u64)
    }

    /// Answers a packet: the same header with the number marked as an answer, a status, which
    /// is zero for done, and what was asked for. The console it answers for has a television on
    /// its analogue output, nothing in its digital one, and an optical output for sound.
    fn av_answer(&mut self, number: u32, packet: &[u8]) {
        let word = |at: usize| packet.get(at..at + 4).map_or(0, |bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")));
        let (status, more): (u32, Vec<u8>) = match number {
            // Started, with the events it is to tell of; one bit asks for a word back.
            INIT if word(HEADER) & 0x8000_0000 != 0 => (DONE, vec![0; 4]),
            // How many outputs of each kind there are: digital, analogue, optical.
            HARDWARE => (DONE, [1u16, 1, 1, 0].iter().flat_map(|count| count.to_be_bytes()).collect()),
            // The picture part's own hardware: not the kind an older console's programs need.
            VIDEO_HARDWARE => (DONE, vec![0; 4]),
            MONITOR => match word(HEADER) >> 16 {
                output @ (ANALOGUE | DIGITAL) => (DONE, monitor(output)),
                _ => (NO_SUCH_OUTPUT, Vec::new()),
            },
            EVENTS => {
                self.av.events |= word(HEADER);
                (DONE, Vec::new())
            }
            _ => (DONE, Vec::new()),
        };
        let mut answer = Vec::with_capacity(12 + more.len());
        answer.extend(&packet[..2]);
        answer.extend((8 + more.len() as u16).to_be_bytes());
        answer.extend((number | 0x8000_0000).to_be_bytes());
        answer.extend(status.to_be_bytes());
        answer.extend(more);
        self.av.answers.extend(answer);
        // The television was there before the console was on: it is told of once, when the
        // chip is first asked to tell of such things.
        if self.av.events & TELL_PLUGGED != 0 && !self.av.told {
            self.av.told = true;
            let described = monitor(DIGITAL);
            let mut event = Vec::with_capacity(HEADER + described.len());
            event.extend(&packet[..2]);
            event.extend((4 + described.len() as u16).to_be_bytes());
            event.extend(PLUGGED.to_be_bytes());
            event.extend(described);
            self.av.answers.extend(event);
        }
        // Who waited to read calls again, with its registers as its call left them.
        for thread in &mut self.threads {
            if thread.state == State::Waiting(Wait::Line) {
                thread.state = State::Ready;
            }
        }
    }
}
