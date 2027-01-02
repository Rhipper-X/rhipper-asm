//! The graphics chip as the kernel gives it to a process: its own memory, a context with the three
//! parts a program shares with it, the map from the chip's addresses to the program's, what the
//! display shows, and the events of each frame. The commands a program queues for it are read
//! here, and what they draw is the drawing part's.

use std::collections::VecDeque;

use super::kernel::errors::{EINVAL, ENOMEM};
use super::kernel::{Kernel, failed};
use super::objects::{Object, kind};

/// Where the chip's own memory is in a process.
pub const LOCAL: u32 = 0xc000_0000;
/// The id of the first context, which is the only one.
const CONTEXT: u32 = 0x5555_5555;
/// What the chip's calls give for a value they do not take.
const ILLEGAL: u32 = 0x8001_0002;
/// A frame of the display, in nanoseconds: 59.94 a second.
const FRAME: u64 = 16_683_350;
/// The most commands read at once, so that a queue that loops leaves the threads their turn.
const MOST: usize = 0x4_0000;

/// The parts of the control: where the program has written to, where the chip has read to, and
/// the number the program last asked to be told of.
const PUT: u32 = 0x40;
const GET: u32 = 0x44;
const REFERENCE: u32 = 0x48;

/// The parts of what the chip tells the program of itself.
const HEADS: u32 = 0x10b8;
const HANDLERS: u32 = 0x12c0;
const USER_COMMAND: u32 = 0x12cc;
const QUEUE: u32 = 0x12d0;

/// The events, as bits: a frame, a picture shown on the second output, a picture queued for an
/// output, a command of the program's own, and the second frame counter of an output.
const EVENT_FRAME: u64 = 1 << 1;
const EVENT_SHOWN: u64 = 1 << 4;
const EVENT_QUEUED: u64 = 1 << 5;
const EVENT_USER: u64 = 1 << 7;
const EVENT_SECOND_FRAME: u64 = 1 << 10;

/// A picture the display can show: where it is in the chip's memory, and its shape.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buffer {
    pub offset: u32,
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
}

/// The one context a process has of the chip.
#[derive(Debug)]
pub struct Context {
    /// The process it is of.
    pub process: u32,
    /// Where the control, what the chip tells of itself, and its reports are.
    pub control: u32,
    pub information: u32,
    pub reports: u32,
    port: u32,
    pub buffers: [Buffer; 8],
    /// Where each megabyte of the chip's addresses is in the program's, if anywhere.
    pub map: Vec<Option<u32>>,
    /// Where a called part of the commands returns to.
    back: Option<u32>,
    /// The offset within the reports that the commands' marks are written at.
    mark: u32,
    /// Whether the second frame counter sends its event.
    second: bool,
    /// The last value each command was given, by the command's number over four.
    pub registers: Vec<u32>,
}

#[derive(Debug, Default)]
pub struct Rsx {
    /// Where the chip's registers are mapped, or zero.
    device: u32,
    /// The part of the addresses the device and the context are in, or zero.
    area: u32,
    /// The size of the chip's own memory, or zero while there is none.
    pub local: u32,
    pub context: Option<Context>,
    /// When the next frame starts.
    pub next: Option<u64>,
    /// The pictures shown that nobody has taken yet, each the buffer's number.
    pub shown: VecDeque<u32>,
    /// How many frames there were, and how many pictures were shown.
    pub frames: u64,
    pub flips: u64,
    /// How many commands were read.
    pub commands: u64,
    /// What the values of the commands read together are kept in, from one lot to the next.
    values: Vec<u32>,
    /// How many times each command was read, when that is counted.
    pub census: Option<std::collections::BTreeMap<u32, u64>>,
    /// The pictures whose commands are listed as they are read: from this many shown, to this.
    pub listed: Option<(u64, u64)>,
    /// The buffer the display shows now.
    pub showing: Option<u32>,
    /// The buffer a program asked to have shown, which the display takes when its next frame
    /// starts.
    asked: Option<u32>,
    /// How many pictures a program has asked to have shown, which numbers the one being drawn.
    pub asks: u64,
    /// Whether the picture asked for was drawn, when only some are.
    drawn: bool,
    /// What is kept of what is being drawn.
    pub draw: super::draw::Draw,
}

impl Kernel {
    fn rsx_area(&mut self) -> Option<u32> {
        if self.rsx.area == 0 {
            self.rsx.area = self.mapped_area.take(0x1000_0000, 0x1000_0000)?;
        }
        Some(self.rsx.area)
    }

    /// Where the commands are written to and read to, and the number last asked for, for a report.
    pub fn rsx_control(&mut self) -> Option<[u32; 3]> {
        let (process, control) = self.rsx.context.as_ref().map(|context| (context.process, context.control))?;
        let before = self.process;
        self.switch(process);
        let all = [PUT, GET, REFERENCE].map(|part| self.memory.u32(control + part).unwrap_or(0));
        self.switch(before);
        Some(all)
    }

    /// The chip's calls, 666 to 677.
    pub(super) fn rsx_call(&mut self, number: u64, a: &[u64; 8]) -> u64 {
        match number {
            // Its own memory, in megabytes, for as long as the process has it.
            668 => {
                let size = a[2];
                if size == 0 || size & 0xf_ffff != 0 || size > 0x1000_0000 {
                    return failed(ILLEGAL);
                }
                if self.rsx.local != 0 {
                    return failed(ENOMEM);
                }
                self.memory.map(LOCAL, size as u32);
                self.rsx.local = size as u32;
                self.memory.set_u32(a[0] as u32, 0x5a5a_5a5b);
                self.memory.set_u64(a[1] as u32, u64::from(LOCAL));
                0
            }
            669 => {
                if self.rsx.local == 0 || self.rsx.context.is_some() {
                    return failed(ENOMEM);
                }
                self.memory.unmap(LOCAL, self.rsx.local);
                self.rsx.local = 0;
                0
            }
            670 => self.rsx_context(a),
            671 => match self.rsx.context.take() {
                Some(context) if a[0] == u64::from(CONTEXT) => {
                    self.memory.unmap(context.control, 0x30_0000);
                    self.rsx.next = None;
                    0
                }
                other => {
                    self.rsx.context = other;
                    failed(EINVAL)
                }
            },
            672 | 673 => {
                let (io, to, size) = if number == 672 { (a[1], a[2], a[3]) } else { (a[1], 0, a[2]) };
                let Some(context) = self.rsx.context.as_mut().filter(|_| a[0] == u64::from(CONTEXT)) else {
                    return failed(EINVAL);
                };
                let aligned = (io | to | size) & 0xf_ffff == 0;
                if size == 0 || !aligned || io + size > 0x1000_0000 || to + size > 0x1_0000_0000 {
                    return failed(EINVAL);
                }
                for n in 0..(size >> 20) as usize {
                    let there = (number == 672).then(|| to as u32 + ((n as u32) << 20));
                    if there.is_some_and(|there| !self.memory.mapped(there)) {
                        return failed(EINVAL);
                    }
                    context.map[(io >> 20) as usize + n] = there;
                }
                0
            }
            674 => self.rsx_attribute(a),
            // The chip's registers, which nothing here is behind: programs only keep the address.
            675 => {
                if self.rsx.device == 0 {
                    let Some(area) = self.rsx_area() else { return failed(ENOMEM) };
                    self.memory.map(area, 0x10_0000);
                    self.rsx.device = area;
                }
                self.memory.set_u64(a[0] as u32, u64::from(self.rsx.device));
                0
            }
            // Opened, closed, unmapped, and attributes of the chip as a whole: all taken.
            _ => 0,
        }
    }

    fn rsx_context(&mut self, a: &[u64; 8]) -> u64 {
        if self.rsx.local == 0 {
            return failed(EINVAL);
        }
        if self.rsx.context.is_some() {
            return failed(ENOMEM);
        }
        let Some(area) = self.rsx_area() else { return failed(ENOMEM) };
        let (control, information, reports) = (area + 0x10_0000, area + 0x20_0000, area + 0x30_0000);
        self.memory.map(control, 0x30_0000);
        // The marks start at zero, which a program counts its frames from; no report or notice
        // has a time.
        for n in 0..64 {
            self.memory.set_u64(reports + 0x1000 + n * 16, u64::MAX);
        }
        for n in 0..2048 {
            self.memory.set_u64(reports + 0x1400 + n * 16, u64::MAX);
            self.memory.set_u32(reports + 0x1400 + n * 16 + 12, u32::MAX);
        }
        let facts = [
            (0, 0x211),
            (4, 0x5c),
            (8, self.rsx.local),
            (0x10, 500_000_000),
            (0x14, 650_000_000),
            (0x2c, 0x1000),
            (0x34, 0x1400),
            (0x50, a[5] as u32),
        ];
        for (at, value) in facts {
            self.memory.set_u32(information + at, value);
        }
        let port = self.add(kind::PORT, Object::Port { name: 0, queue: None });
        let queue = self.add(kind::QUEUE, Object::Queue { protocol: 2, size: 0x20, events: VecDeque::new(), waiters: Vec::new() });
        self.port_connect(port, queue);
        self.memory.set_u32(information + QUEUE, queue);
        self.rsx.context = Some(Context {
            process: self.process,
            control,
            information,
            reports,
            port,
            buffers: [Buffer::default(); 8],
            map: vec![None; 0x100],
            back: None,
            mark: 0,
            second: false,
            registers: vec![0; 0x4000],
        });
        self.rsx.next = Some(self.time + FRAME);
        self.memory.set_u32(a[0] as u32, CONTEXT);
        self.memory.set_u64(a[1] as u32, u64::from(control));
        self.memory.set_u64(a[2] as u32, u64::from(information));
        self.memory.set_u64(a[3] as u32, u64::from(reports));
        0
    }

    /// Tells the program of something, if it asked to be told of that.
    fn rsx_event(&mut self, bits: u64) {
        let Some(context) = &self.rsx.context else { return };
        let (port, handlers) = (context.port, self.memory.u32(context.information + HANDLERS).unwrap_or(0));
        let bits = bits & u64::from(handlers);
        if bits != 0 {
            self.port_send(port, [0, bits, 0]);
        }
    }

    /// A picture a program has finished and asks to have shown.
    fn rsx_ask(&mut self, buffer: u32) {
        self.draw_asked();
        self.rsx.asked = Some(buffer);
        self.rsx.drawn = self.rsx.draw.every <= 1 || self.rsx.asks % self.rsx.draw.every == 0;
        self.rsx.asks += 1;
    }

    /// Shows a picture on the display, and tells the program it is shown.
    fn rsx_show(&mut self, buffer: u32) {
        let Some(context) = &self.rsx.context else { return };
        let (head, reports) = (context.information + HEADS + 0x40, context.reports);
        let flags = self.memory.u32(head + 8).unwrap_or(0);
        self.memory.set_u32(head + 8, flags | 0x8000_0000);
        self.memory.set_u64(head, self.ticks());
        self.memory.set_u32(head + 0x10, buffer);
        self.memory.set_u64(reports + 0x10, 0);
        self.memory.set_u64(reports + 0x18, 0);
        self.rsx.shown.push_back(buffer);
        // When only some pictures are drawn, the one kept to look at is the last that was.
        if self.rsx.drawn {
            self.rsx.showing = Some(buffer);
        }
        self.rsx.flips += 1;
        self.rsx_event(EVENT_SHOWN);
    }

    /// A picture queued for an output, to be shown when the program next says.
    fn rsx_queue(&mut self, output: u32, buffer: u32) {
        let Some(context) = &self.rsx.context else { return };
        let head = context.information + HEADS + 0x40 * (output & 7);
        let flags = self.memory.u32(head + 8).unwrap_or(0);
        self.memory.set_u32(head + 0x14, buffer);
        self.memory.set_u32(head + 8, flags | 0x4000_0000 | 1 << (buffer & 7));
        self.rsx_event(EVENT_QUEUED << (output & 1));
    }

    fn rsx_attribute(&mut self, a: &[u64; 8]) -> u64 {
        let Some(context) = self.rsx.context.as_mut().filter(|_| a[0] == u64::from(CONTEXT)) else {
            return failed(EINVAL);
        };
        let (control, information) = (context.control, context.information);
        match a[1] {
            // Where the commands are read from and to, set anew.
            0x001 => {
                context.back = None;
                self.memory.set_u32(control + GET, a[2] as u32);
                self.memory.set_u32(control + PUT, a[3] as u32);
            }
            0x102 => {
                let buffer = if a[3] & 0x8000_0000 != 0 {
                    match a[3] & 0xf {
                        over if over > 7 => self.memory.u32(information + HEADS + 0x40 * (a[2] as u32 & 7) + 0x14).unwrap_or(0),
                        buffer => buffer as u32,
                    }
                } else {
                    context.buffers.iter().position(|buffer| u64::from(buffer.offset) == a[3] && buffer.width != 0).unwrap_or(0) as u32
                };
                self.rsx_ask(buffer);
            }
            0x103 => self.rsx_queue(a[2] as u32, a[3] as u32),
            0x104 => {
                let Some(buffer) = context.buffers.get_mut((a[2] & 0xff) as usize) else { return failed(ILLEGAL) };
                *buffer = Buffer { width: (a[3] >> 32) as u32, height: a[3] as u32, pitch: (a[4] >> 32) as u32, offset: a[4] as u32 };
            }
            0x108 if a[4] == 2 => context.second = a[3] != 4,
            0x10a => {
                if a[2] > 7 {
                    return failed(ILLEGAL);
                }
                let flags = information + HEADS + 0x40 * a[2] as u32 + 8;
                let now = self.memory.u32(flags).unwrap_or(0);
                self.memory.set_u32(flags, now & a[3] as u32 | a[4] as u32);
            }
            // The display's mode and timing, the cursor, and how the chip's memory is laid out
            // for its own speed: nothing that changes what a program reads back.
            0x100 | 0x101 | 0x105 | 0x106 | 0x108 | 0x10b..=0x10d | 0x300..=0x302 | 0x600..=0x603 => {}
            _ => return failed(EINVAL),
        }
        0
    }

    /// What the chip does as time passes: a frame starts when its time comes, and the commands
    /// the program queued are read. Another process's threads may be running; the context's
    /// memory is the process's that made it.
    pub(super) fn rsx_turn(&mut self) {
        let Some(process) = self.rsx.context.as_ref().map(|context| context.process) else { return };
        if self.rsx.next.is_some_and(|at| at <= self.time) {
            self.switch(process);
            self.rsx.next = self.rsx.next.map(|at| (at + FRAME).max(self.time + 1));
            self.rsx.frames += 1;
            if let Some(buffer) = self.rsx.asked.take() {
                self.rsx_show(buffer);
            }
            let Some(context) = &self.rsx.context else { return };
            let (information, second) = (context.information, context.second);
            let ticks = self.ticks();
            for output in 0..2 {
                let head = information + HEADS + 0x40 * output;
                let count = self.memory.u64(head + 0x30).unwrap_or(0);
                self.memory.set_u64(head + 0x30, count + 1);
                self.memory.set_u64(head + 0x20, ticks);
                self.memory.set_u32(head + 0x1c, ticks as u32);
                self.memory.set_u32(head + 0x3c, (ticks >> 32) as u32);
            }
            self.rsx_event(EVENT_FRAME | if second { EVENT_SECOND_FRAME << 1 } else { 0 });
        }
        if self.process == process {
            self.rsx_commands();
        }
    }

    /// Reads the commands between where the chip is and where the program has written to.
    fn rsx_commands(&mut self) {
        self.rsx.draw.turn += 1;
        for _ in 0..MOST {
            let Some(context) = self.rsx.context.as_mut() else { return };
            let control = context.control;
            let (Some(put), Some(get)) = (self.memory.u32(control + PUT), self.memory.u32(control + GET)) else { return };
            if put == get {
                return;
            }
            let at = |offset: u32| context.map.get((offset >> 20) as usize).copied().flatten().map(|base| base + (offset & 0xf_ffff));
            let Some(word) = at(get).and_then(|at| self.memory.u32(at)) else { return };
            // The commands that say where the next ones are.
            let next = if word & 0xe000_0003 == 0x2000_0000 {
                word & 0x1fff_fffc
            } else if word & 3 == 1 {
                word & 0xffff_fffc
            } else if word & 3 == 2 {
                context.back = Some(get + 4);
                word & 0xffff_fffc
            } else if word == 0x0002_0000 {
                match context.back.take() {
                    Some(back) => back,
                    None => return,
                }
            } else {
                let (count, first, each) = ((word >> 18) & 0x7ff, (word & 0xfffc) >> 2, u32::from(word & 0x4000_0000 == 0));
                let mut values = std::mem::take(&mut self.rsx.values);
                values.clear();
                for n in 0..count {
                    let Some(value) = at(get + 4 + n * 4).and_then(|at| self.memory.u32(at)) else { return };
                    values.push(value);
                }
                for (n, value) in values.iter().copied().enumerate() {
                    let command = first + each * n as u32;
                    if let Some(register) = self.rsx.context.as_mut().and_then(|context| context.registers.get_mut(command as usize)) {
                        *register = value;
                    }
                    self.rsx.commands += 1;
                    if let Some(census) = &mut self.rsx.census {
                        *census.entry(command << 2).or_default() += 1;
                    }
                    if self.rsx.listed.is_some_and(|(from, to)| (from..to).contains(&self.rsx.flips)) {
                        eprintln!("  {:#06x} {value:08x}", command << 2);
                    }
                    self.rsx_command(command << 2, value);
                }
                self.rsx.values = values;
                get + 4 + count * 4
            };
            self.memory.set_u32(control + GET, next);
        }
    }

    /// The commands that answer the program, or show a picture. The rest set what is drawn.
    fn rsx_command(&mut self, command: u32, value: u32) {
        let Some(context) = self.rsx.context.as_mut() else { return };
        let (control, information, reports) = (context.control, context.information, context.reports);
        match command {
            0x0050 => {
                self.memory.set_u32(control + REFERENCE, value);
            }
            0x0064 | 0x1d6c => context.mark = value,
            // A mark written when the commands before it are done, which here they are.
            0x006c | 0x1d74 => {
                self.memory.set_u32(reports + context.mark, value);
            }
            0x1d70 => {
                let swapped = value & 0xff00_ff00 | (value & 0xff) << 16 | (value >> 16) & 0xff;
                self.memory.set_u32(reports + context.mark, swapped);
            }
            0xe920 | 0xe924 | 0xfeac => self.rsx_ask(value & 7),
            0xe940..=0xe95c => self.rsx_queue((command - 0xe940) >> 2, value),
            0xeb00 => {
                self.memory.set_u32(information + USER_COMMAND, value);
                self.rsx_event(EVENT_USER);
            }
            _ => self.draw_command(command, value),
        }
    }
}
