//! The Maple bus: the four ports on the front of the console, and the controllers, memory units
//! and other devices in them.
//!
//! A program does not drive the bus itself. It writes a table into main RAM, one entry for every
//! frame to send: a word that names the port and the frame's length, the address the answer is
//! to be written at, and the frame. Holly sends them all by DMA, writes each answer, and raises
//! a line when it is through. A frame is a header word (the command, who it is to, who it is
//! from, and the count of data words) and its data; an answer has the same form.
//!
//! The access layer builds a table ([`Table`]), starts the transfer ([`start`]) and reads a
//! controller's answer ([`Condition`]).

use crate::bus::Bus;
use crate::sysbus;

/// The address in main RAM of the table to send.
pub const MDSTAR: u32 = 0x005f_6c04;
/// What starts a transfer: 0 a write to `MDST`, 1 the blank.
pub const MDTSEL: u32 = 0x005f_6c10;
/// A one turns the bus's DMA on.
pub const MDEN: u32 = 0x005f_6c14;
/// A one starts a transfer and stays while it runs.
pub const MDST: u32 = 0x005f_6c18;
/// The bus's settings: its speed and how long it waits for an answer.
pub const MSYS: u32 = 0x005f_6c80;
/// The bus's state; read only.
pub const MST: u32 = 0x005f_6c84;
/// A one empties the bus's state.
pub const MSHTCL: u32 = 0x005f_6c88;
/// The range of main RAM a table and its answers may be in.
pub const MDAPRO: u32 = 0x005f_6c8c;

/// `MSYS`: the shift of the wait for an answer, 16 bits.
pub const MSYS_TIMEOUT: u32 = 16;
/// The wait for an answer a program sets.
pub const MSYS_TIMEOUT_USUAL: u32 = 0x3a98;
/// `MDAPRO`: the key a write must carry in its top half.
pub const MDAPRO_KEY: u32 = 0x6155 << 16;

/// `MDAPRO` for a range of main RAM: megabytes `first` to `last` of its 16, counted from 0.
pub const fn mdapro(first: u32, last: u32) -> u32 {
    MDAPRO_KEY | ((0x40 | (first & 0xf)) << 8) | 0x40 | (last & 0xf)
}

/// The four ports.
pub const PORTS: u8 = 4;
/// A device address: the main unit of a port, the controller itself.
pub const MAIN_UNIT: u8 = 0x20;
/// The sub units of a port, five at most, each a bit of a device address.
pub const SUB_UNITS: u8 = 5;

/// The address of the console's side of `port`.
pub const fn host(port: u8) -> u8 {
    (port & 3) << 6
}

/// The address of the main unit of `port`.
pub const fn main_unit(port: u8) -> u8 {
    host(port) | MAIN_UNIT
}

/// The address of sub unit `unit` of `port`: the first is 0.
pub const fn sub_unit(port: u8, unit: u8) -> u8 {
    host(port) | (1 << unit)
}

/// The port of a device address.
pub const fn port_of(address: u8) -> u8 {
    address >> 6
}

/// A table entry's first word: what to do on the port.
pub mod pattern {
    /// The entry is the table's last.
    pub const LAST: u32 = 1 << 31;
    /// The shift of the port, two bits.
    pub const PORT: u32 = 16;
    /// The shift of the pattern, three bits.
    pub const PATTERN: u32 = 8;
    /// The pattern: send the frame that follows.
    pub const FRAME: u32 = 0;
    /// The pattern: start a light gun's timing.
    pub const LIGHT_GUN: u32 = 2;
    /// The pattern: reset the devices of the port.
    pub const RESET: u32 = 3;
    /// The pattern: end a light gun's timing.
    pub const LIGHT_GUN_END: u32 = 4;
    /// The pattern: nothing.
    pub const NOTHING: u32 = 7;
    /// The bits of the count of the frame's data words.
    pub const WORDS: u32 = 0xff;
}

/// What a frame asks of a device.
pub mod command {
    /// What are you?
    pub const DEVICE_INFO: u8 = 1;
    /// What are you, at length?
    pub const EXTENDED_INFO: u8 = 2;
    /// Start over.
    pub const RESET: u8 = 3;
    /// Shut down.
    pub const SHUT_DOWN: u8 = 4;
    /// What is the state of a function: the buttons of a controller.
    pub const GET_CONDITION: u8 = 9;
    /// What is the medium of a storage function.
    pub const GET_MEDIA_INFO: u8 = 10;
    /// Read a block.
    pub const BLOCK_READ: u8 = 11;
    /// Write a part of a block.
    pub const BLOCK_WRITE: u8 = 12;
    /// A block's parts are all written: commit it.
    pub const BLOCK_COMMIT: u8 = 13;
    /// Set the state of a function: a screen's picture, a motor's strength.
    pub const SET_CONDITION: u8 = 14;
}

/// What a device answers.
pub mod response {
    /// What the device is.
    pub const DEVICE_INFO: u8 = 5;
    /// What the device is, at length.
    pub const EXTENDED_INFO: u8 = 6;
    /// Done, with nothing to say.
    pub const ACKNOWLEDGE: u8 = 7;
    /// The data asked for.
    pub const DATA: u8 = 8;
    /// The device could not do it: a bad block, a write that did not hold.
    pub const FILE_ERROR: u8 = 0xfb;
    /// The frame came damaged: send it again.
    pub const SEND_AGAIN: u8 = 0xfc;
    /// The device does not know the command.
    pub const UNKNOWN_COMMAND: u8 = 0xfd;
    /// The device has no such function.
    pub const NO_FUNCTION: u8 = 0xfe;
    /// No device answered.
    pub const NOTHING: u8 = 0xff;
}

/// The word the bus leaves where an answer's header would be when no device answered.
pub const NO_ANSWER: u32 = 0xffff_ffff;

/// The functions a device can have, a bit each, as the word reads from a frame.
pub mod function {
    /// A controller.
    pub const CONTROLLER: u32 = 0x0100_0000;
    /// Storage: a memory unit.
    pub const STORAGE: u32 = 0x0200_0000;
    /// A screen.
    pub const SCREEN: u32 = 0x0400_0000;
    /// A clock.
    pub const CLOCK: u32 = 0x0800_0000;
    /// A microphone.
    pub const MICROPHONE: u32 = 0x1000_0000;
    /// A keyboard.
    pub const KEYBOARD: u32 = 0x4000_0000;
    /// A light gun.
    pub const LIGHT_GUN: u32 = 0x8000_0000;
    /// A vibration motor.
    pub const VIBRATION: u32 = 0x0001_0000;
    /// A mouse.
    pub const MOUSE: u32 = 0x0002_0000;
}

/// The controller's buttons in its condition: a clear bit is a pressed button.
pub mod button {
    /// C.
    pub const C: u16 = 1 << 0;
    /// B.
    pub const B: u16 = 1 << 1;
    /// A.
    pub const A: u16 = 1 << 2;
    /// Start.
    pub const START: u16 = 1 << 3;
    /// The pad's up.
    pub const UP: u16 = 1 << 4;
    /// The pad's down.
    pub const DOWN: u16 = 1 << 5;
    /// The pad's left.
    pub const LEFT: u16 = 1 << 6;
    /// The pad's right.
    pub const RIGHT: u16 = 1 << 7;
    /// Z.
    pub const Z: u16 = 1 << 8;
    /// Y.
    pub const Y: u16 = 1 << 9;
    /// X.
    pub const X: u16 = 1 << 10;
    /// D.
    pub const D: u16 = 1 << 11;
    /// A second pad's up.
    pub const UP_2: u16 = 1 << 12;
    /// A second pad's down.
    pub const DOWN_2: u16 = 1 << 13;
    /// A second pad's left.
    pub const LEFT_2: u16 = 1 << 14;
    /// A second pad's right.
    pub const RIGHT_2: u16 = 1 << 15;
}

/// What the standard controller says it has, in the word after its function: the buttons it
/// has, the two triggers and the stick.
pub const STANDARD_CONTROLLER: u32 = 0xfe06_0f00;
/// The words of the data of a device's answer to what it is.
pub const DEVICE_INFO_WORDS: usize = 28;
/// Where, in the bytes of that data, the device's name is; 30 bytes, padded with spaces.
pub const DEVICE_INFO_NAME: core::ops::Range<usize> = 18..48;

/// A frame's header word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The command or the response.
    pub code: u8,
    /// The address it is sent to.
    pub to: u8,
    /// The address it is sent from.
    pub from: u8,
    /// The count of data words after it.
    pub words: u8,
}

impl Header {
    /// The header as its word.
    pub const fn word(self) -> u32 {
        u32::from_le_bytes([self.code, self.to, self.from, self.words])
    }

    /// The header a word is.
    pub const fn parse(word: u32) -> Self {
        let [code, to, from, words] = word.to_le_bytes();
        Self { code, to, from, words }
    }
}

/// A table being built in a buffer of main RAM. The entry added last is always marked as the
/// table's last, so the table can be sent as it stands.
#[derive(Debug)]
pub struct Table<'a> {
    words: &'a mut [u32],
    len: usize,
    last: Option<usize>,
}

impl<'a> Table<'a> {
    /// An empty table in `words`.
    pub const fn new(words: &'a mut [u32]) -> Self {
        Self { words, len: 0, last: None }
    }

    /// The words of the table so far.
    pub const fn len(&self) -> usize {
        self.len
    }

    /// Whether the table has no entry.
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn entry(&mut self, word: u32, rest: usize) -> Option<usize> {
        let at = self.len;
        if at + 1 + rest > self.words.len() {
            return None;
        }
        if let Some(last) = self.last {
            self.words[last] &= !pattern::LAST;
        }
        self.words[at] = word | pattern::LAST;
        (self.last, self.len) = (Some(at), at + 1 + rest);
        Some(at)
    }

    /// Adds a frame: `command` with `data` to the device at `to`, its answer to be written at
    /// the physical address `answer`. `false` when the buffer has no room for it.
    pub fn frame(&mut self, to: u8, command: u8, data: &[u32], answer: u32) -> bool {
        let port = port_of(to);
        let word = (u32::from(port) << pattern::PORT) | (pattern::FRAME << pattern::PATTERN) | data.len() as u32;
        let Some(at) = self.entry(word, 2 + data.len()) else {
            return false;
        };
        self.words[at + 1] = answer;
        self.words[at + 2] = Header { code: command, to, from: host(port), words: data.len() as u8 }.word();
        self.words[at + 3..at + 3 + data.len()].copy_from_slice(data);
        true
    }

    /// Adds an entry that sends no frame: one of the other patterns, on `port`.
    pub fn pattern(&mut self, port: u8, what: u32) -> bool {
        self.entry((u32::from(port & 3) << pattern::PORT) | (what << pattern::PATTERN), 0).is_some()
    }
}

/// A controller's condition: the data of its answer after the function word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Condition {
    /// The buttons, a clear bit for a pressed one.
    pub buttons: u16,
    /// The right trigger, 0 at rest to 255.
    pub right_trigger: u8,
    /// The left trigger.
    pub left_trigger: u8,
    /// The stick, left to right: 128 at rest.
    pub stick_x: u8,
    /// The stick, up to down.
    pub stick_y: u8,
    /// A second stick, left to right.
    pub stick_2_x: u8,
    /// A second stick, up to down.
    pub stick_2_y: u8,
}

impl Condition {
    /// A controller nobody touches.
    pub const REST: Self =
        Self { buttons: 0xffff, right_trigger: 0, left_trigger: 0, stick_x: 0x80, stick_y: 0x80, stick_2_x: 0x80, stick_2_y: 0x80 };

    /// The condition two data words hold.
    pub const fn from_words(words: [u32; 2]) -> Self {
        let [low, high, right_trigger, left_trigger] = words[0].to_le_bytes();
        let [stick_x, stick_y, stick_2_x, stick_2_y] = words[1].to_le_bytes();
        Self { buttons: u16::from_le_bytes([low, high]), right_trigger, left_trigger, stick_x, stick_y, stick_2_x, stick_2_y }
    }

    /// The two data words of the condition.
    pub const fn words(&self) -> [u32; 2] {
        let [low, high] = self.buttons.to_le_bytes();
        [
            u32::from_le_bytes([low, high, self.right_trigger, self.left_trigger]),
            u32::from_le_bytes([self.stick_x, self.stick_y, self.stick_2_x, self.stick_2_y]),
        ]
    }

    /// The condition in an answer, header first; `None` when the answer is not a controller's data.
    pub fn parse(answer: &[u32]) -> Option<Self> {
        let header = Header::parse(*answer.first()?);
        if header.code != response::DATA || header.words < 3 || *answer.get(1)? != function::CONTROLLER {
            return None;
        }
        Some(Self::from_words([*answer.get(2)?, *answer.get(3)?]))
    }

    /// Whether `button` is pressed.
    pub const fn pressed(&self, button: u16) -> bool {
        self.buttons & button == 0
    }
}

/// The memory unit: its storage is blocks of 512 bytes, read whole and written in four parts.
pub mod storage {
    /// The bytes of a block.
    pub const BLOCK_BYTES: usize = 512;
    /// The data words of a block.
    pub const BLOCK_WORDS: usize = 128;
    /// The parts a block is written in.
    pub const WRITE_PHASES: u8 = 4;
    /// The data words of one part of a block.
    pub const PHASE_WORDS: usize = 32;
    /// The blocks of the standard memory unit.
    pub const BLOCKS: u16 = 256;

    /// The word that names a block: the partition, the part of the block, and the block's
    /// number with its high byte first.
    pub const fn location(partition: u8, phase: u8, block: u16) -> u32 {
        let [high, low] = block.to_be_bytes();
        u32::from_le_bytes([partition, phase, high, low])
    }

    /// The data of a frame that reads `block`: the function and the block. The answer's data is
    /// the same two words and the block.
    pub const fn read(block: u16) -> [u32; 2] {
        [super::function::STORAGE, location(0, 0, block)]
    }

    /// The data of a frame that writes part `phase` of `block`: the function, the block, and
    /// the part's words.
    pub fn write(block: u16, phase: u8, part: &[u32; PHASE_WORDS]) -> [u32; 2 + PHASE_WORDS] {
        let mut data = [0; 2 + PHASE_WORDS];
        (data[0], data[1]) = (super::function::STORAGE, location(0, phase, block));
        data[2..].copy_from_slice(part);
        data
    }

    /// The data of the frame that commits `block` once its parts are written.
    pub const fn commit(block: u16) -> [u32; 2] {
        [super::function::STORAGE, location(0, WRITE_PHASES, block)]
    }
}

/// Sets the bus up: its wait for an answer, the whole of main RAM for its tables, transfers
/// started by the program, and its DMA on.
pub fn init(bus: &mut impl Bus) {
    bus.write32(MSHTCL, 1);
    bus.write32(MSYS, MSYS_TIMEOUT_USUAL << MSYS_TIMEOUT);
    bus.write32(MDAPRO, mdapro(0, 15));
    bus.write32(MDTSEL, 0);
    bus.write32(MDEN, 1);
}

/// Starts the transfer of the table at the physical address `table`.
pub fn start(bus: &mut impl Bus, table: u32) {
    bus.write32(MDSTAR, crate::map::physical(table));
    bus.write32(MDST, 1);
}

/// Whether a transfer is running.
pub fn busy(bus: &mut impl Bus) -> bool {
    bus.read32(MDST) & 1 != 0
}

/// Sends the table at `table` and waits until the bus is through with it.
pub fn transfer(bus: &mut impl Bus, table: u32) {
    start(bus, table);
    while busy(bus) {}
}

/// Whether a transfer has ended since the last call: the line of the normal interrupts.
pub fn done(bus: &mut impl Bus) -> bool {
    sysbus::take(bus, sysbus::normal::MAPLE_DMA)
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, FakeBus};
    use crate::repo;

    #[test]
    fn the_registers_and_codes_agree_with_the_machine() {
        let platform = repo::PLATFORM;
        for (name, ours) in [("MDSTAR", MDSTAR), ("MDTSEL", MDTSEL), ("MDEN", MDEN), ("MDST", MDST)] {
            assert_eq!(repo::constant(platform, name), u64::from(ours), "{name}");
        }
        for (name, ours) in [
            ("DEVICE_INFO", command::DEVICE_INFO),
            ("GET_CONDITION", command::GET_CONDITION),
            ("INFO", response::DEVICE_INFO),
            ("ACKNOWLEDGE", response::ACKNOWLEDGE),
            ("DATA", response::DATA),
        ] {
            assert_eq!(repo::constant(platform, name), u64::from(ours), "{name}");
        }
        assert_eq!(repo::constant(platform, "CONTROLLER"), u64::from(function::CONTROLLER));
        assert_eq!(repo::constant(platform, "STANDARD"), u64::from(STANDARD_CONTROLLER));
        assert_eq!(repo::constant(platform, "NOTHING"), u64::from(NO_ANSWER));
        assert_eq!(Header::parse(NO_ANSWER).code, response::NOTHING);
    }

    #[test]
    fn the_buttons_agree_with_the_machine() {
        let buttons = [
            ("C", button::C),
            ("B", button::B),
            ("A", button::A),
            ("START", button::START),
            ("UP", button::UP),
            ("DOWN", button::DOWN),
            ("LEFT", button::LEFT),
            ("RIGHT", button::RIGHT),
            ("Z", button::Z),
            ("Y", button::Y),
            ("X", button::X),
            ("D", button::D),
        ];
        for (name, ours) in buttons {
            assert_eq!(repo::constant(repo::PLATFORM, name), u64::from(ours), "{name}");
        }
    }

    #[test]
    fn a_table_is_the_words_the_machine_reads() {
        // The table of the machine's own test: the first port's condition, then what the second
        // port's main unit is, the last entry.
        let source =
            "[1, 0x0c00_2000, 9 | (0x20 << 8) | (1 << 24), maple::CONTROLLER, 0x8001_0000, 0x0c00_3000, 1 | (0x60 << 8) | (0x40 << 16)]";
        assert!(repo::PLATFORM.contains(source));
        let mut words = [0; 16];
        let mut table = Table::new(&mut words);
        assert!(table.is_empty());
        assert!(table.frame(main_unit(0), command::GET_CONDITION, &[function::CONTROLLER], 0x0c00_2000));
        assert!(table.frame(main_unit(1), command::DEVICE_INFO, &[], 0x0c00_3000));
        assert_eq!(table.len(), 7);
        assert_eq!(
            words[..7],
            [1, 0x0c00_2000, 9 | (0x20 << 8) | (1 << 24), 0x0100_0000, 0x8001_0000, 0x0c00_3000, 1 | (0x60 << 8) | (0x40 << 16)]
        );
    }

    #[test]
    fn a_table_has_one_last_entry_and_no_more_than_fits() {
        let mut words = [0; 6];
        let mut table = Table::new(&mut words);
        assert!(table.pattern(2, pattern::RESET));
        assert!(table.frame(sub_unit(3, 0), command::GET_MEDIA_INFO, &[function::STORAGE, 0], 0x0c00_4000));
        assert!(!table.pattern(0, pattern::NOTHING), "the buffer is full");
        assert!(!table.frame(main_unit(0), command::RESET, &[], 0));
        assert_eq!(table.len(), 6);
        assert_eq!(words, [0x0002_0300, 0x8003_0002, 0x0c00_4000, 0x02c0_c10a, 0x0200_0000, 0]);
    }

    #[test]
    fn a_controllers_answer_is_read_as_the_machine_writes_it() {
        // The answer of the machine's own test: A and start pressed, the right trigger down.
        let platform = repo::PLATFORM;
        assert!(platform.contains("RAM + 0x2000), 0x0320_0008"));
        assert!(platform.contains("RAM + 0x2008), 0x00ff_fff3"));
        assert!(platform.contains("RAM + 0x200c), 0x8080_8080"));
        let answer = [0x0320_0008, function::CONTROLLER, 0x00ff_fff3, 0x8080_8080];
        assert_eq!(Header::parse(answer[0]), Header { code: response::DATA, to: host(0), from: main_unit(0), words: 3 });
        let condition = Condition::parse(&answer).unwrap();
        assert!(condition.pressed(button::A) && condition.pressed(button::START));
        assert!(!condition.pressed(button::B) && !condition.pressed(button::UP));
        assert_eq!((condition.right_trigger, condition.left_trigger), (0xff, 0));
        assert_eq!((condition.stick_x, condition.stick_y, condition.stick_2_x, condition.stick_2_y), (0x80, 0x80, 0x80, 0x80));
        assert_eq!(condition.words(), [0x00ff_fff3, 0x8080_8080]);
        // The machine puts the buttons low, the triggers above them, and the first stick first.
        assert!(platform.contains("[u32::from(!held) | (trigger(pad::R2) << 16) | (trigger(pad::L2) << 24), u32::from_le_bytes([left_x, left_y, right_x, right_y])]"));
        assert_eq!(Condition::REST.words(), [0x0000_ffff, 0x8080_8080]);
    }

    #[test]
    fn an_answer_that_is_no_condition_is_none() {
        assert_eq!(Condition::parse(&[NO_ANSWER]), None);
        assert_eq!(Condition::parse(&[]), None);
        assert_eq!(Condition::parse(&[0x0320_0008, function::STORAGE, 0, 0]), None);
        assert_eq!(Condition::parse(&[0x0020_0007]), None, "an acknowledgement");
        assert_eq!(Condition::parse(&[0x0320_0008, function::CONTROLLER, 0]), None, "cut short");
    }

    #[test]
    fn a_transfer_is_these_writes() {
        // The machine's test starts its transfer in the same order.
        let mut bus = FakeBus::new();
        bus.pin(MDST, 0);
        init(&mut bus);
        transfer(&mut bus, 0x8c00_1000);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x005f_6c88, 1),
                Access::write32(0x005f_6c80, 0x3a98_0000),
                Access::write32(0x005f_6c8c, 0x6155_404f),
                Access::write32(0x005f_6c10, 0),
                Access::write32(0x005f_6c14, 1),
                Access::write32(0x005f_6c04, 0x0c00_1000),
                Access::write32(0x005f_6c18, 1),
            ]
        );
    }

    #[test]
    fn a_transfer_is_waited_for_and_its_end_is_a_line() {
        let mut bus = FakeBus::new();
        // The machine ends a transfer as it starts: the start bit reads zero.
        assert!(repo::PLATFORM.contains("MDST => 0,"));
        bus.pin(MDST, 0);
        transfer(&mut bus, 0x0c00_1000);
        assert!(!busy(&mut bus));
        assert!(!done(&mut bus));
        bus.set(sysbus::ISTNRM, repo::constant(repo::PLATFORM, "MAPLE_DMA") as u32);
        assert!(done(&mut bus));
    }

    #[test]
    fn a_memory_units_blocks_are_named_high_byte_first() {
        assert_eq!(storage::location(0, 0, 0x01fe), 0xfe01_0000);
        assert_eq!(storage::read(255), [function::STORAGE, 0xff00_0000]);
        assert_eq!(storage::commit(255), [function::STORAGE, 0xff00_0400]);
        let data = storage::write(2, 3, &[7; storage::PHASE_WORDS]);
        assert_eq!((data[0], data[1], data[2], data[33]), (function::STORAGE, 0x0200_0300, 7, 7));
        assert_eq!(storage::BLOCK_WORDS * 4, storage::BLOCK_BYTES);
        assert_eq!(storage::PHASE_WORDS * usize::from(storage::WRITE_PHASES), storage::BLOCK_WORDS);
    }

    #[test]
    fn a_device_says_what_it_is_in_the_machines_layout() {
        // The machine's controller: 112 bytes, its name after the four words and two bytes.
        assert!(repo::PLATFORM.contains("info.len(), info[0], info[1]), (28, maple::CONTROLLER, maple::STANDARD)"));
        assert_eq!((DEVICE_INFO_WORDS, DEVICE_INFO_NAME), (28, 18..48));
    }
}
