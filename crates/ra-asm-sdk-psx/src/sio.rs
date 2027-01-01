//! The two serial ports, and the protocol of what plugs into the first. The controller port
//! ([`JOY`]) reaches the two controllers and the two memory cards: the console sends a byte,
//! the device answers with the byte it had ready and pulls its acknowledge line while it has
//! more to say. The other port ([`SIO`]) is the link cable's, with the same registers.
//!
//! A transfer starts with the device's address, `01` for a controller and `81` for a card, and
//! the port's select line picks which of the two slots hears it.

use crate::bus::Bus;
use crate::map;

/// The registers of one of the two ports, by its base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Port(pub u32);

/// The controller and memory card port.
pub const JOY: Port = Port(map::JOY);
/// The serial port.
pub const SIO: Port = Port(map::SIO);

impl Port {
    /// The data: a byte written goes out, a read takes the byte that came in.
    pub const fn data(self) -> u32 {
        self.0
    }

    /// The status.
    pub const fn status(self) -> u32 {
        self.0 + 0x04
    }

    /// The mode: sixteen bits.
    pub const fn mode(self) -> u32 {
        self.0 + 0x08
    }

    /// The control: sixteen bits.
    pub const fn control(self) -> u32 {
        self.0 + 0x0a
    }

    /// The baud rate's reload value: sixteen bits.
    pub const fn baud(self) -> u32 {
        self.0 + 0x0e
    }
}

flags! {
    /// A port's status.
    Status: u32 {
        /// A byte can be written.
        TX_READY = 1 << 0;
        /// A byte came in and waits to be read.
        RX_READY = 1 << 1;
        /// Nothing is on the wire.
        TX_IDLE = 1 << 2;
        /// The device's acknowledge line is pulled now.
        ACK_LOW = 1 << 7;
        /// The port asked for its interrupt; [`Control::ACKNOWLEDGE`] lowers it.
        IRQ = 1 << 9;
    }
}

flags! {
    /// A port's control.
    Control: u16 {
        /// Bytes written go out.
        TX_ENABLE = 1 << 0;
        /// The select line is pulled: a device listens.
        SELECT = 1 << 1;
        /// Bytes are taken in even with the select line up.
        RX_ENABLE = 1 << 2;
        /// Lowers [`Status::IRQ`]. Reads as zero.
        ACKNOWLEDGE = 1 << 4;
        /// Resets the port's registers. Reads as zero.
        RESET = 1 << 6;
        /// The interrupt comes when a byte can be written.
        TX_IRQ = 1 << 10;
        /// The interrupt comes when bytes came in.
        RX_IRQ = 1 << 11;
        /// The interrupt comes when the device acknowledges.
        ACK_IRQ = 1 << 12;
        /// The select line is the second slot's; clear, the first's.
        SECOND_SLOT = 1 << 13;
    }
}

flags! {
    /// A port's mode.
    Mode: u16 {
        /// The baud rate's factor: two bits, 1 for one, 2 for sixteen, 3 for sixty-four.
        FACTOR = 3;
        /// The factor of one.
        FACTOR_1 = 1;
        /// The character's length: two bits, 3 for eight bits.
        LENGTH = 3 << 2;
        /// Characters of eight bits.
        LENGTH_8 = 3 << 2;
        /// A parity bit follows each character.
        PARITY = 1 << 4;
        /// The parity is odd.
        PARITY_ODD = 1 << 5;
        /// The clock idles low; clear, high.
        CLOCK_LOW = 1 << 8;
    }
}

/// The mode the controller port speaks to its devices in: eight bits, no parity.
pub const JOY_MODE: Mode = Mode(Mode::FACTOR_1.0 | Mode::LENGTH_8.0);
/// The baud rate's reload value for the controller port: 250000 bits a second.
pub const JOY_BAUD: u16 = 0x88;

/// A controller's address.
pub const PAD: u8 = 0x01;
/// A memory card's address.
pub const CARD: u8 = 0x81;

/// The controller's side of the protocol.
pub mod pad {
    /// The command that reads the buttons and the sticks.
    pub const POLL: u8 = 0x42;
    /// The command that enters or leaves the configuration: its first parameter is 1 or 0.
    pub const CONFIGURE: u8 = 0x43;
    /// In the configuration: sets the sticks on (1) or off (0), and with a second parameter of
    /// 3 locks the pad's mode button.
    pub const SET_MODE: u8 = 0x44;
    /// In the configuration: asks what the pad is.
    pub const QUERY: u8 = 0x45;
    /// In the configuration: says which of a poll's parameters drives which motor.
    pub const MAP_MOTORS: u8 = 0x4d;

    /// The identifier of the digital pad: two bytes of buttons follow.
    pub const DIGITAL: u8 = 0x41;
    /// The identifier of the analog pad with its sticks on: the buttons, then four bytes of
    /// sticks.
    pub const ANALOG: u8 = 0x73;
    /// The identifier of an analog pad inside its configuration.
    pub const CONFIGURATION: u8 = 0xf3;
    /// The byte that follows every identifier.
    pub const READY: u8 = 0x5a;

    /// The bytes an identifier says follow the [`READY`]: its low nibble counts pairs.
    pub const fn report_bytes(identifier: u8) -> usize {
        (identifier & 0xf) as usize * 2
    }

    /// The buttons, a bit each, as the two button bytes carry them, low byte first. On the wire
    /// a pressed button's bit is zero; [`super::Report::buttons`] has them turned over.
    pub mod button {
        /// Select.
        pub const SELECT: u16 = 1 << 0;
        /// The left stick pressed in.
        pub const L3: u16 = 1 << 1;
        /// The right stick pressed in.
        pub const R3: u16 = 1 << 2;
        /// Start.
        pub const START: u16 = 1 << 3;
        /// The direction pad, up.
        pub const UP: u16 = 1 << 4;
        /// The direction pad, right.
        pub const RIGHT: u16 = 1 << 5;
        /// The direction pad, down.
        pub const DOWN: u16 = 1 << 6;
        /// The direction pad, left.
        pub const LEFT: u16 = 1 << 7;
        /// The lower left shoulder.
        pub const L2: u16 = 1 << 8;
        /// The lower right shoulder.
        pub const R2: u16 = 1 << 9;
        /// The upper left shoulder.
        pub const L1: u16 = 1 << 10;
        /// The upper right shoulder.
        pub const R1: u16 = 1 << 11;
        /// The triangle, the upper face button.
        pub const TRIANGLE: u16 = 1 << 12;
        /// The circle, the right face button.
        pub const CIRCLE: u16 = 1 << 13;
        /// The cross, the lower face button.
        pub const CROSS: u16 = 1 << 14;
        /// The square, the left face button.
        pub const SQUARE: u16 = 1 << 15;
    }
}

/// The memory card's side of the protocol.
pub mod card {
    /// The command that reads a sector.
    pub const READ: u8 = b'R';
    /// The command that writes a sector.
    pub const WRITE: u8 = b'W';
    /// The command that asks what the card is.
    pub const IDENTIFY: u8 = b'S';
    /// The card's two identifier bytes.
    pub const IDENTIFIER: [u8; 2] = [0x5a, 0x5d];
    /// The two bytes a card acknowledges a command with.
    pub const ACKNOWLEDGE: [u8; 2] = [0x5c, 0x5d];
    /// A transfer's last byte: it went through.
    pub const GOOD: u8 = 0x47;
    /// A transfer's last byte: the checksum did not hold.
    pub const BAD_CHECKSUM: u8 = 0x4e;
    /// A transfer's last byte: the card has no such sector.
    pub const BAD_SECTOR: u8 = 0xff;
    /// The flag byte's bit: no sector was written since the card went in.
    pub const FLAG_FRESH: u8 = 0x08;
    /// The flag byte's bit: the last write failed.
    pub const FLAG_FAILED: u8 = 0x04;
    /// The bytes of a sector.
    pub const SECTOR: usize = 128;
    /// The sectors of a card.
    pub const SECTORS: u16 = 1024;
    /// The sectors of one of a card's sixteen blocks.
    pub const BLOCK_SECTORS: u16 = 64;
}

/// How long the functions here wait, in reads of the status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Patience {
    /// For a byte to go out and its answer to come in.
    pub byte: u32,
    /// For the device's acknowledge after a byte. A device that has no more to say never
    /// acknowledges, so every transfer's last byte waits this long.
    pub acknowledge: u32,
}

impl Patience {
    /// Enough for the console: a byte takes about 1100 of the processor's cycles, and a device
    /// acknowledges within about 3500.
    pub const USUAL: Self = Self { byte: 4096, acknowledge: 1024 };
}

/// Why a transfer did not go through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// The port did not give a byte back in time.
    Stuck,
    /// Nothing in the slot answered.
    Absent,
    /// The device answered something the protocol does not have at that place.
    Unexpected(u8),
    /// A memory card's checksum did not hold.
    Checksum,
    /// A memory card has no such sector, or could not write it.
    Sector,
}

/// Sets the controller port up: its mode and baud rate, the select line up.
pub fn reset(bus: &mut impl Bus) {
    bus.write16(JOY.control(), Control::RESET.0);
    bus.write16(JOY.mode(), JOY_MODE.0);
    bus.write16(JOY.baud(), JOY_BAUD);
    bus.write16(JOY.control(), 0);
}

/// The control value that selects `slot` (0 or 1) for a transfer.
pub const fn selected(slot: u32) -> Control {
    let control = Control::TX_ENABLE.0 | Control::SELECT.0 | Control::ACK_IRQ.0;
    Control(if slot == 0 { control } else { control | Control::SECOND_SLOT.0 })
}

/// Pulls `slot`'s select line: the start of a transfer.
pub fn select(bus: &mut impl Bus, slot: u32) {
    bus.write16(JOY.control(), selected(slot).0 | Control::ACKNOWLEDGE.0);
}

/// Lets the select line go: the end of a transfer.
pub fn deselect(bus: &mut impl Bus) {
    bus.write16(JOY.control(), Control::ACKNOWLEDGE.0);
}

/// Sends `byte` to the selected slot: the byte that came back, and whether the device
/// acknowledged, which says it has more.
pub fn exchange(bus: &mut impl Bus, slot: u32, byte: u8, patience: Patience) -> Result<(u8, bool), Failure> {
    bus.write8(JOY.data(), byte);
    let mut came = false;
    for _ in 0..patience.byte {
        if bus.read32(JOY.status()) & Status::RX_READY.0 != 0 {
            came = true;
            break;
        }
    }
    if !came {
        return Err(Failure::Stuck);
    }
    let answer = bus.read8(JOY.data());
    let mut acknowledged = false;
    for _ in 0..patience.acknowledge {
        if bus.read32(JOY.status()) & Status::IRQ.0 != 0 {
            acknowledged = true;
            break;
        }
    }
    if acknowledged {
        bus.write16(JOY.control(), selected(slot).0 | Control::ACKNOWLEDGE.0);
    }
    Ok((answer, acknowledged))
}

/// What a controller answered a poll with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Report {
    /// The identifier: [`pad::DIGITAL`], [`pad::ANALOG`] or another device's.
    pub identifier: u8,
    /// The [`pad::button`] bits of the buttons held down.
    pub buttons: u16,
    /// The sticks, `80` at rest: the right one's across and down, then the left one's. All `80`
    /// for a pad that sent none.
    pub sticks: [u8; 4],
}

/// Polls the controller in `slot`.
pub fn poll(bus: &mut impl Bus, slot: u32, patience: Patience) -> Result<Report, Failure> {
    select(bus, slot);
    let report = poll_selected(bus, slot, patience);
    deselect(bus);
    report
}

fn poll_selected(bus: &mut impl Bus, slot: u32, patience: Patience) -> Result<Report, Failure> {
    let (_, heard) = exchange(bus, slot, PAD, patience)?;
    if !heard {
        return Err(Failure::Absent);
    }
    let (identifier, more) = exchange(bus, slot, pad::POLL, patience)?;
    if !more {
        return Err(if identifier == 0xff { Failure::Absent } else { Failure::Unexpected(identifier) });
    }
    let (ready, mut more) = exchange(bus, slot, 0, patience)?;
    if ready != pad::READY {
        return Err(Failure::Unexpected(ready));
    }
    let mut bytes = [0xff, 0xff, 0x80, 0x80, 0x80, 0x80];
    let count = pad::report_bytes(identifier).min(bytes.len());
    for byte in &mut bytes[..count] {
        if !more {
            return Err(Failure::Unexpected(identifier));
        }
        (*byte, more) = exchange(bus, slot, 0, patience)?;
    }
    Ok(Report { identifier, buttons: !u16::from_le_bytes([bytes[0], bytes[1]]), sticks: [bytes[2], bytes[3], bytes[4], bytes[5]] })
}

/// A byte of a card's transfer that must be acknowledged.
fn card_byte(bus: &mut impl Bus, slot: u32, byte: u8, patience: Patience) -> Result<u8, Failure> {
    match exchange(bus, slot, byte, patience)? {
        (answer, true) => Ok(answer),
        (0xff, false) => Err(Failure::Absent),
        (answer, false) => Err(Failure::Unexpected(answer)),
    }
}

/// A byte of a card's transfer that must be `wanted`.
fn card_expect(bus: &mut impl Bus, slot: u32, wanted: u8, patience: Patience) -> Result<(), Failure> {
    match card_byte(bus, slot, 0, patience)? {
        answer if answer == wanted => Ok(()),
        answer => Err(Failure::Unexpected(answer)),
    }
}

/// A card transfer's start: the address, the command and the identifier. Gives the flag byte.
fn card_start(bus: &mut impl Bus, slot: u32, command: u8, patience: Patience) -> Result<u8, Failure> {
    card_byte(bus, slot, CARD, patience)?;
    let flag = card_byte(bus, slot, command, patience)?;
    card_expect(bus, slot, card::IDENTIFIER[0], patience)?;
    card_expect(bus, slot, card::IDENTIFIER[1], patience)?;
    Ok(flag)
}

/// The end of a card's transfer: its last byte, which is not acknowledged.
fn card_end(bus: &mut impl Bus, slot: u32, patience: Patience) -> Result<(), Failure> {
    match exchange(bus, slot, 0, patience)?.0 {
        card::GOOD => Ok(()),
        card::BAD_CHECKSUM => Err(Failure::Checksum),
        card::BAD_SECTOR => Err(Failure::Sector),
        other => Err(Failure::Unexpected(other)),
    }
}

/// Reads sector `sector` of the card in `slot`. Gives the card's flag byte.
pub fn read_card(bus: &mut impl Bus, slot: u32, sector: u16, into: &mut [u8; card::SECTOR], patience: Patience) -> Result<u8, Failure> {
    select(bus, slot);
    let read = (|| {
        let [high, low] = sector.to_be_bytes();
        let flag = card_start(bus, slot, card::READ, patience)?;
        card_byte(bus, slot, high, patience)?;
        card_byte(bus, slot, low, patience)?;
        card_expect(bus, slot, card::ACKNOWLEDGE[0], patience)?;
        card_expect(bus, slot, card::ACKNOWLEDGE[1], patience)?;
        // The card says the sector's number back; a sector it has not comes back as ones.
        if (card_byte(bus, slot, 0, patience)?, card_byte(bus, slot, 0, patience).unwrap_or(0xff)) != (high, low) {
            return Err(Failure::Sector);
        }
        let mut sum = high ^ low;
        for byte in into.iter_mut() {
            *byte = card_byte(bus, slot, 0, patience)?;
            sum ^= *byte;
        }
        if card_byte(bus, slot, 0, patience)? != sum {
            return Err(Failure::Checksum);
        }
        card_end(bus, slot, patience)?;
        Ok(flag)
    })();
    deselect(bus);
    read
}

/// Writes sector `sector` of the card in `slot`. Gives the card's flag byte as it was before.
pub fn write_card(bus: &mut impl Bus, slot: u32, sector: u16, from: &[u8; card::SECTOR], patience: Patience) -> Result<u8, Failure> {
    select(bus, slot);
    let written = (|| {
        let [high, low] = sector.to_be_bytes();
        let flag = card_start(bus, slot, card::WRITE, patience)?;
        card_byte(bus, slot, high, patience)?;
        card_byte(bus, slot, low, patience)?;
        let mut sum = high ^ low;
        for &byte in from {
            card_byte(bus, slot, byte, patience)?;
            sum ^= byte;
        }
        card_byte(bus, slot, sum, patience)?;
        card_expect(bus, slot, card::ACKNOWLEDGE[0], patience)?;
        card_expect(bus, slot, card::ACKNOWLEDGE[1], patience)?;
        card_end(bus, slot, patience)?;
        Ok(flag)
    })();
    deselect(bus);
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    /// A pad on the fake bus: each byte written is answered with the next of a script kept in
    /// cells, and acknowledged while the script has more.
    const SCRIPT: u32 = 0x9000;
    const AT: u32 = 0x8ffc;
    const LEN: u32 = 0x8ff8;

    fn device(bus: &mut Fake, address: u32, value: u32) {
        if address == JOY.control() && value & u32::from(Control::ACKNOWLEDGE.0) != 0 {
            let status = bus.get(JOY.status()) & !Status::IRQ.0;
            bus.set(JOY.status(), status);
        }
        if address != JOY.data() {
            return;
        }
        let (at, len) = (bus.get(AT), bus.get(LEN));
        let answer = if at < len { bus.get(SCRIPT + at) } else { 0xff };
        bus.set(AT, at + 1);
        bus.set(JOY.data(), answer);
        let more = at + 1 < len;
        bus.set(JOY.status(), Status::TX_READY.0 | Status::RX_READY.0 | Status::TX_IDLE.0 | if more { Status::IRQ.0 } else { 0 });
    }

    fn plugged(script: &[u8]) -> Fake {
        let mut bus = Fake::new();
        for (at, &byte) in (SCRIPT..).zip(script) {
            bus.set(at, u32::from(byte));
        }
        bus.set(LEN, script.len() as u32);
        bus.on_write(device);
        bus
    }

    const QUICK: Patience = Patience { byte: 4, acknowledge: 4 };

    #[test]
    fn the_registers_are_where_each_port_has_them() {
        assert_eq!(
            (JOY.data(), JOY.status(), JOY.mode(), JOY.control(), JOY.baud()),
            (0x1f80_1040, 0x1f80_1044, 0x1f80_1048, 0x1f80_104a, 0x1f80_104e)
        );
        assert_eq!(SIO.control(), 0x1f80_105a);
        assert_eq!((selected(0).0, selected(1).0, JOY_MODE.0), (0x1003, 0x3003, 0x000d));
    }

    #[test]
    fn a_poll_reads_a_digital_pad_and_an_analog_one() {
        let mut bus = plugged(&[0xff, pad::DIGITAL, pad::READY, 0xef, 0xbf]);
        let report = poll(&mut bus, 0, QUICK).unwrap();
        assert_eq!(report, Report { identifier: pad::DIGITAL, buttons: pad::button::UP | pad::button::CROSS, sticks: [0x80; 4] });
        let sent: [u32; 5] = [0x01, 0x42, 0, 0, 0];
        assert!(bus.written(JOY.data()).eq(sent));
        assert_eq!(bus.written(JOY.control()).next(), Some(0x1013));
        assert_eq!(bus.written(JOY.control()).last(), Some(0x0010));

        let mut bus = plugged(&[0xff, pad::ANALOG, pad::READY, 0xff, 0xff, 0x10, 0x20, 0x30, 0x40]);
        let report = poll(&mut bus, 1, QUICK).unwrap();
        assert_eq!(report, Report { identifier: pad::ANALOG, buttons: 0, sticks: [0x10, 0x20, 0x30, 0x40] });
        assert_eq!(bus.written(JOY.control()).next(), Some(0x3013));
    }

    #[test]
    fn an_empty_slot_and_a_dead_port_are_told_apart() {
        let mut bus = plugged(&[]);
        assert_eq!(poll(&mut bus, 0, QUICK), Err(Failure::Absent));
        let mut bus = Fake::new();
        assert_eq!(poll(&mut bus, 0, QUICK), Err(Failure::Stuck));
    }

    #[test]
    fn a_card_s_sector_is_read_with_its_checksum() {
        let mut script = [0u8; 10 + 128 + 2 + 1];
        script[..10].copy_from_slice(&[0xff, card::FLAG_FRESH, 0x5a, 0x5d, 0, 0, 0x5c, 0x5d, 0x01, 0x02]);
        for (i, byte) in script[10..138].iter_mut().enumerate() {
            *byte = i as u8;
        }
        script[138] = (0..128u8).fold(0x01 ^ 0x02, |sum, byte| sum ^ byte);
        script[139] = card::GOOD;
        let mut bus = plugged(&script[..140]);
        bus.record(false);
        let mut sector = [0; card::SECTOR];
        assert_eq!(read_card(&mut bus, 0, 0x0102, &mut sector, QUICK), Ok(card::FLAG_FRESH));
        assert!(sector.iter().enumerate().all(|(i, &byte)| byte == i as u8));
        // A wrong checksum is said.
        script[138] ^= 1;
        let mut bus = plugged(&script[..140]);
        bus.record(false);
        assert_eq!(read_card(&mut bus, 0, 0x0102, &mut sector, QUICK), Err(Failure::Checksum));
    }
}
