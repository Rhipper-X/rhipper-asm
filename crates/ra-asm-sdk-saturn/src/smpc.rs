//! The system manager: a small processor that holds the resets of the others, the clock and a
//! few bytes of settings, and that reads the controller ports. Every register is a byte at an
//! odd address.
//!
//! A command goes in like this: wait until the busy flag is clear, set it, write the command's
//! arguments and then its number. The flag clears when the manager is done, and the answer is
//! in the output registers.
//!
//! The controllers are read with the command [`INTBACK`]: the manager asks each port what is
//! plugged in and hands back, for each port, a byte that says how many devices answered and
//! then each device's kind, size and data. [`ports`] reads that answer.

use crate::bus::{Bus, Stuck, wait8};
use crate::map::SMPC;

/// The first of the seven input registers, the arguments of a command; the others follow two
/// bytes apart.
pub const IREG0: u32 = SMPC + 0x01;
/// The command register.
pub const COMREG: u32 = SMPC + 0x1f;
/// The first of the 32 output registers, a command's answer; the others follow two bytes apart.
pub const OREG0: u32 = SMPC + 0x21;
/// The status register.
pub const SR: u32 = SMPC + 0x61;
/// The busy flag: bit 0 is set while a command runs.
pub const SF: u32 = SMPC + 0x63;
/// The data of port 1's pins, when the program drives the port itself.
pub const PDR1: u32 = SMPC + 0x75;
/// The data of port 2's pins.
pub const PDR2: u32 = SMPC + 0x77;
/// The direction of port 1's pins: a set bit is an output.
pub const DDR1: u32 = SMPC + 0x79;
/// The direction of port 2's pins.
pub const DDR2: u32 = SMPC + 0x7b;
/// Which ports the program drives itself: bit 0 port 1, bit 1 port 2.
pub const IOSEL: u32 = SMPC + 0x7d;
/// Which ports latch the video chip's counters from a light gun.
pub const EXLE: u32 = SMPC + 0x7f;

/// The address of input register `n`, 0 to 6.
pub const fn ireg(n: u32) -> u32 {
    IREG0 + 2 * n
}

/// The address of output register `n`, 0 to 31.
pub const fn oreg(n: u32) -> u32 {
    OREG0 + 2 * n
}

/// The command: lets the master processor go.
pub const MASTER_ON: u8 = 0x00;
/// The command: lets the slave processor go.
pub const SLAVE_ON: u8 = 0x02;
/// The command: holds the slave processor in reset.
pub const SLAVE_OFF: u8 = 0x03;
/// The command: lets the sound chip's 68000 go.
pub const SOUND_ON: u8 = 0x06;
/// The command: holds the sound chip's 68000 in reset.
pub const SOUND_OFF: u8 = 0x07;
/// The command: lets the CD block go.
pub const CD_ON: u8 = 0x08;
/// The command: holds the CD block in reset.
pub const CD_OFF: u8 = 0x09;
/// The command: resets the whole console.
pub const SYSTEM_RESET: u8 = 0x0d;
/// The command: changes the system clock to the one for 352 pixels across.
pub const CLOCK_352: u8 = 0x0e;
/// The command: changes the system clock to the one for 320 pixels across.
pub const CLOCK_320: u8 = 0x0f;
/// The command: hands back the console's status, the controllers' data, or both.
pub const INTBACK: u8 = 0x10;
/// The command: sets the clock from the seven input registers.
pub const SET_TIME: u8 = 0x16;
/// The command: keeps four bytes of settings.
pub const SET_MEMORY: u8 = 0x17;
/// The command: sends the master processor an NMI.
pub const NMI_REQUEST: u8 = 0x18;
/// The command: the reset button sends an NMI.
pub const RESET_ENABLE: u8 = 0x19;
/// The command: the reset button does nothing.
pub const RESET_DISABLE: u8 = 0x1a;

/// The status register after [`INTBACK`]: this answer is the first of the controllers' data.
pub const SR_FIRST: u8 = 1 << 6;
/// The status register after [`INTBACK`]: more of the controllers' data waits.
pub const SR_MORE: u8 = 1 << 5;
/// The status register: the reset button is held.
pub const SR_RESET: u8 = 1 << 4;

/// Runs a command that takes no arguments and waits for it to end, reading the busy flag at
/// most `limit` times before and after.
pub fn command(bus: &mut impl Bus, number: u8, limit: u32) -> Result<(), Stuck> {
    begin(bus, limit)?;
    finish(bus, number, limit)
}

/// Waits for the manager to be free and marks it busy; the caller then writes the arguments.
fn begin(bus: &mut impl Bus, limit: u32) -> Result<(), Stuck> {
    wait8(bus, SF, 1, 0, limit)?;
    bus.write8(SF, 1);
    Ok(())
}

/// Writes the command's number and waits for it to end.
fn finish(bus: &mut impl Bus, number: u8, limit: u32) -> Result<(), Stuck> {
    bus.write8(COMREG, number);
    wait8(bus, SF, 1, 0, limit)?;
    Ok(())
}

/// Reads all 32 output registers.
fn answer(bus: &mut impl Bus) -> [u8; 32] {
    let mut out = [0; 32];
    for (n, byte) in out.iter_mut().enumerate() {
        *byte = bus.read8(oreg(n as u32));
    }
    out
}

/// Asks for the controllers' data and gives the first answer: the 32 output registers. When
/// more data waits than one answer holds, the rest is dropped.
pub fn read_ports(bus: &mut impl Bus, limit: u32) -> Result<[u8; 32], Stuck> {
    begin(bus, limit)?;
    // No status; both ports in the mode that answers up to 15 bytes, the ports read; the fill.
    bus.write8(ireg(0), 0x00);
    bus.write8(ireg(1), 0x08);
    bus.write8(ireg(2), 0xf0);
    finish(bus, INTBACK, limit)?;
    let status = bus.read8(SR);
    let out = answer(bus);
    if status & SR_MORE != 0 {
        // The break request: the manager stops collecting.
        bus.write8(ireg(0), 0x40);
    }
    Ok(out)
}

/// The kinds of device [`ports`] knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The standard controller: a direction pad and nine buttons.
    Digital,
    /// A controller with a stick and two triggers that are measured.
    Analog,
}

/// The buttons of a controller, set when held. The manager's own bytes have them clear when
/// held; [`ports`] turns them over.
pub mod button {
    /// The direction pad, right.
    pub const RIGHT: u16 = 1 << 15;
    /// The direction pad, left.
    pub const LEFT: u16 = 1 << 14;
    /// The direction pad, down.
    pub const DOWN: u16 = 1 << 13;
    /// The direction pad, up.
    pub const UP: u16 = 1 << 12;
    /// Start.
    pub const START: u16 = 1 << 11;
    /// A.
    pub const A: u16 = 1 << 10;
    /// C.
    pub const C: u16 = 1 << 9;
    /// B.
    pub const B: u16 = 1 << 8;
    /// The right shoulder.
    pub const R: u16 = 1 << 7;
    /// X.
    pub const X: u16 = 1 << 6;
    /// Y.
    pub const Y: u16 = 1 << 5;
    /// Z.
    pub const Z: u16 = 1 << 4;
    /// The left shoulder.
    pub const L: u16 = 1 << 3;
    /// Every button.
    pub const ALL: u16 = 0xfff8;
}

/// The first device of one port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pad {
    /// What it is.
    pub kind: Kind,
    /// The [`button`] bits held.
    pub buttons: u16,
    /// The stick, across: 0 left, 128 the middle, 255 right. 128 for a digital controller.
    pub x: u8,
    /// The stick, down: 0 up, 128 the middle, 255 down.
    pub y: u8,
    /// The right trigger, 0 to 255.
    pub right: u8,
    /// The left trigger, 0 to 255.
    pub left: u8,
}

/// Reads the answer of [`read_ports`]: the first device of each of the two ports, or nothing
/// for a port that is empty or holds a device of a kind not known here.
pub fn ports(answer: &[u8; 32]) -> [Option<Pad>; 2] {
    let mut pads = [None; 2];
    let mut at = 0;
    for pad in &mut pads {
        let Some(&port) = answer.get(at) else { break };
        at += 1;
        // The low four bits count the devices behind the port: one for a controller plugged
        // straight in, more for a multitap.
        for device in 0..port & 0x0f {
            let Some(&id) = answer.get(at) else { break };
            let size = usize::from(id & 0x0f);
            let Some(data) = answer.get(at + 1..at + 1 + size) else { break };
            at += 1 + size;
            if device == 0 {
                *pad = decode(id >> 4, data);
            }
        }
    }
    pads
}

/// One device's data as a controller.
fn decode(kind: u8, data: &[u8]) -> Option<Pad> {
    let buttons = |data: &[u8]| !(u16::from(data[0]) << 8 | u16::from(data[1])) & button::ALL;
    match (kind, data.len()) {
        (0, 2..) => Some(Pad { kind: Kind::Digital, buttons: buttons(data), x: 128, y: 128, right: 0, left: 0 }),
        (1, 6..) => Some(Pad { kind: Kind::Analog, buttons: buttons(data), x: data[2], y: data[3], right: data[4], left: data[5] }),
        _ => None,
    }
}

/// The clock, as the manager keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    /// The year, all four digits.
    pub year: u16,
    /// The month, 1 to 12.
    pub month: u8,
    /// The day of the month, 1 to 31.
    pub day: u8,
    /// The day of the week, 0 for Sunday.
    pub weekday: u8,
    /// The hour, 0 to 23.
    pub hour: u8,
    /// The minute.
    pub minute: u8,
    /// The second.
    pub second: u8,
}

/// The console's status, from [`INTBACK`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Status {
    /// The clock.
    pub time: Time,
    /// The area the console was sold in, as the manager numbers them.
    pub area: u8,
    /// The four bytes of settings.
    pub memory: [u8; 4],
}

/// The number of two decimal digits, four bits each.
const fn decimal(byte: u8) -> u8 {
    (byte >> 4) * 10 + (byte & 15)
}

/// Asks for the console's status: the clock, the area and the settings.
pub fn status(bus: &mut impl Bus, limit: u32) -> Result<Status, Stuck> {
    begin(bus, limit)?;
    // The status, no controllers; the fill.
    bus.write8(ireg(0), 0x01);
    bus.write8(ireg(1), 0x00);
    bus.write8(ireg(2), 0xf0);
    finish(bus, INTBACK, limit)?;
    let out = answer(bus);
    Ok(Status {
        time: Time {
            year: u16::from(decimal(out[1])) * 100 + u16::from(decimal(out[2])),
            weekday: out[3] >> 4,
            month: out[3] & 15,
            day: decimal(out[4]),
            hour: decimal(out[5]),
            minute: decimal(out[6]),
            second: decimal(out[7]),
        },
        area: out[9],
        memory: [out[12], out[13], out[14], out[15]],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake, w8};

    /// Plays the manager: a command ends at once.
    fn manager(bus: &mut Fake, access: Access) {
        if access.address == COMREG {
            bus.set8(SF, 0);
        }
    }

    #[test]
    fn a_command_waits_sets_the_flag_writes_the_number_and_waits() {
        let mut bus = Fake::new();
        bus.on_write(manager);
        bus.reply(SF, 1);
        assert_eq!(command(&mut bus, SLAVE_ON, 8), Ok(()));
        assert!(bus.wrote(&[w8(0x0010_0063, 1), w8(0x0010_001f, 0x02)]));
        assert_eq!(bus.reads(SF), 3);
        let mut dead = Fake::new();
        assert_eq!(command(&mut dead, SOUND_OFF, 4), Err(Stuck { register: SF, value: 1 }), "the manager never answers");
    }

    #[test]
    fn the_ports_are_asked_for_and_their_answer_read() {
        let mut bus = Fake::new();
        bus.on_write(manager);
        // Port 1: a digital controller with right and B held. Port 2: nothing.
        for (n, byte) in [0xf1, 0x02, 0x7e, 0xff, 0xf0].into_iter().enumerate() {
            bus.set8(oreg(n as u32), byte);
        }
        bus.set8(SR, 0xc0);
        let answer = read_ports(&mut bus, 8).unwrap();
        assert!(bus.wrote(&[w8(0x0010_0063, 1), w8(0x0010_0001, 0), w8(0x0010_0003, 8), w8(0x0010_0005, 0xf0), w8(0x0010_001f, 0x10),]));
        let [first, second] = ports(&answer);
        assert_eq!(first, Some(Pad { kind: Kind::Digital, buttons: button::RIGHT | button::B, x: 128, y: 128, right: 0, left: 0 }));
        assert_eq!(second, None);
    }

    #[test]
    fn an_analog_controller_a_multitap_and_a_break() {
        let mut answer = [0xff; 32];
        // Port 1: two devices behind a multitap, the first of an unknown kind. Port 2: a
        // controller with a stick.
        answer[..15].copy_from_slice(&[0x42, 0xe3, 1, 2, 3, 0x02, 0xff, 0xff, 0xf1, 0x16, 0xff, 0xf7, 0x10, 0xf0, 0x80]);
        answer[15] = 0x20;
        let [first, second] = ports(&answer);
        assert_eq!(first, None);
        assert_eq!(second, Some(Pad { kind: Kind::Analog, buttons: button::L, x: 0x10, y: 0xf0, right: 0x80, left: 0x20 }));
        assert_eq!(ports(&[0xf1; 32])[0], None, "a device of a kind not known is nothing");

        let mut bus = Fake::new();
        bus.on_write(manager);
        bus.set8(SR, 0xe0);
        read_ports(&mut bus, 8).unwrap();
        assert_eq!(bus.writes().last(), Some(&w8(0x0010_0001, 0x40)), "more data waits: the break");
    }

    #[test]
    fn the_status_gives_the_clock() {
        let mut bus = Fake::new();
        bus.on_write(manager);
        for (n, byte) in [0x80, 0x19, 0x97, 0x3b, 0x26, 0x23, 0x59, 0x07, 0, 0x04, 0, 0, 1, 2, 3, 4].into_iter().enumerate() {
            bus.set8(oreg(n as u32), byte);
        }
        let status = status(&mut bus, 8).unwrap();
        assert_eq!(bus.writes()[1..], [w8(0x0010_0001, 1), w8(0x0010_0003, 0), w8(0x0010_0005, 0xf0), w8(0x0010_001f, 0x10)]);
        assert_eq!(status.time, Time { year: 1997, month: 11, day: 26, weekday: 3, hour: 23, minute: 59, second: 7 });
        assert_eq!((status.area, status.memory), (4, [1, 2, 3, 4]));
    }
}
