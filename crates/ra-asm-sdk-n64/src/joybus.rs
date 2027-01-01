//! The PIF's command block and the controller's protocol in it.
//!
//! A program speaks to the controllers by handing the PIF 64 bytes. The first 63 hold one
//! request after another, one for each channel in turn: the four controller ports, then the
//! cartridge's own channel. A request is the count of bytes to send, the count of bytes to
//! receive, the bytes to send, and room for the answer. The last byte of the block is the
//! PIF's own command byte. When the PIF has run the block, the room holds each device's answer,
//! and the receive count of a request nobody answered has its top bit set.

/// The size of the block.
pub const BLOCK_SIZE: usize = 64;
/// Where the PIF's command byte is in the block.
pub const COMMAND_BYTE: usize = 63;
/// The channels of the controller ports.
pub const PORTS: usize = 4;
/// The channel of the cartridge, where its small save memory answers.
pub const CARTRIDGE_CHANNEL: usize = 4;

/// The PIF's command byte: the requests in the block are to be run.
pub const PIF_RUN: u8 = 0x01;
/// The PIF's command byte: the program is up. A program writes this once soon after it starts,
/// or the PIF stops the console.
pub const PIF_STARTED: u8 = 0x08;

/// In place of a send count: the channel has no request.
pub const SKIP_CHANNEL: u8 = 0x00;
/// In place of a send count: the channel is reset.
pub const RESET_CHANNEL: u8 = 0xfd;
/// In place of a send count: the requests end here.
pub const END: u8 = 0xfe;
/// In place of a send count: a byte of padding.
pub const PADDING: u8 = 0xff;
/// The bits of a count byte that are the count.
pub const COUNT_MASK: u8 = 0x3f;
/// In the receive count after a run: no device answered.
pub const NO_DEVICE: u8 = 0x80;
/// In the receive count after a run: the answer was cut short.
pub const BAD_ANSWER: u8 = 0x40;

/// The first byte sent: what the device is asked.
pub mod command {
    /// What the device is and whether something is in its slot: three bytes back.
    pub const INFO: u8 = 0x00;
    /// A controller's buttons and stick: four bytes back.
    pub const READ_CONTROLLER: u8 = 0x01;
    /// Reads 32 bytes of what is in the controller's slot: an address goes out, the bytes and
    /// a checksum come back.
    pub const READ_PAK: u8 = 0x02;
    /// Writes 32 bytes to what is in the controller's slot: an address and the bytes go out, a
    /// checksum comes back.
    pub const WRITE_PAK: u8 = 0x03;
    /// Reads a block of eight bytes of the cartridge's small save memory.
    pub const READ_EEPROM: u8 = 0x04;
    /// Writes a block of eight bytes of the cartridge's small save memory.
    pub const WRITE_EEPROM: u8 = 0x05;
    /// Resets the device; the answer is the same as [`INFO`]'s.
    pub const RESET: u8 = 0xff;
}

/// What a device says it is: the first two bytes of the answer to [`command::INFO`].
pub mod device {
    /// The standard controller.
    pub const CONTROLLER: u16 = 0x0500;
    /// The mouse.
    pub const MOUSE: u16 = 0x0200;
    /// The voice recognition unit.
    pub const VOICE: u16 = 0x0001;
    /// The keyboard.
    pub const KEYBOARD: u16 = 0x0002;
    /// A cartridge's save memory of 4 kilobits.
    pub const EEPROM_4K: u16 = 0x0080;
    /// A cartridge's save memory of 16 kilobits.
    pub const EEPROM_16K: u16 = 0x00c0;
}

/// The third byte of the answer to [`command::INFO`], for a controller.
pub mod slot {
    /// Something is in the controller's slot.
    pub const FILLED: u8 = 0x01;
    /// Nothing is in the slot.
    pub const EMPTY: u8 = 0x02;
    /// The last address sent had a bad checksum.
    pub const ADDRESS_ERROR: u8 = 0x04;
}

/// Addresses of what is in a controller's slot.
pub mod pak {
    /// The size of a memory pak: its addresses start at zero.
    pub const MEMORY_SIZE: u16 = 0x8000;
    /// The bytes one read or write moves.
    pub const BLOCK: usize = 32;
    /// Where a pak is asked what it is.
    pub const PROBE: u16 = 0x8000;
    /// Where a rumble pak's motor is switched: a block of ones starts it, of zeros stops it.
    pub const MOTOR: u16 = 0xc000;
}

flags! {
    /// A controller's buttons: the first answer byte in the upper half.
    Buttons: u16 {
        /// The A button.
        A = 0x8000;
        /// The B button.
        B = 0x4000;
        /// The trigger under the stick.
        Z = 0x2000;
        /// The start button.
        START = 0x1000;
        /// Up on the pad.
        UP = 0x0800;
        /// Down on the pad.
        DOWN = 0x0400;
        /// Left on the pad.
        LEFT = 0x0200;
        /// Right on the pad.
        RIGHT = 0x0100;
        /// The controller re-centred its stick: both shoulders and start were held.
        RESET = 0x0080;
        /// The left shoulder.
        L = 0x0020;
        /// The right shoulder.
        R = 0x0010;
        /// The upper C button.
        C_UP = 0x0008;
        /// The lower C button.
        C_DOWN = 0x0004;
        /// The left C button.
        C_LEFT = 0x0002;
        /// The right C button.
        C_RIGHT = 0x0001;
    }
}

/// What a controller holds: its buttons and its stick, right and up positive, about eighty
/// either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Controller {
    pub buttons: Buttons,
    pub x: i8,
    pub y: i8,
}

impl Controller {
    /// The state in the four bytes of an answer to [`command::READ_CONTROLLER`].
    pub const fn from_bytes(bytes: [u8; 4]) -> Self {
        Self { buttons: Buttons(u16::from_be_bytes([bytes[0], bytes[1]])), x: bytes[2].cast_signed(), y: bytes[3].cast_signed() }
    }
}

/// What a device is: the answer to [`command::INFO`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    /// One of [`device`]'s values.
    pub device: u16,
    /// For a controller, [`slot`]'s bits.
    pub slot: u8,
}

/// The five-bit checksum of a pak address, whose upper eleven bits name a block of 32 bytes.
pub const fn address_checksum(address: u16) -> u8 {
    let bits = address & 0xffe0;
    let (mut sum, mut bit) = (0u8, 0);
    while bit < 16 {
        let carry = sum & 0x10 != 0;
        sum = ((sum << 1) | ((bits >> (15 - bit)) & 1) as u8) & 0x1f;
        if carry {
            sum ^= 0x15;
        }
        bit += 1;
    }
    sum
}

/// A pak address as it is sent: the block's bits with their checksum below.
pub const fn checked_address(address: u16) -> u16 {
    (address & 0xffe0) | address_checksum(address) as u16
}

/// The checksum a device sends back over 32 bytes of pak data. A controller with nothing in its
/// slot sends the inverse.
pub const fn data_checksum(data: &[u8; pak::BLOCK]) -> u8 {
    let (mut sum, mut index) = (0u8, 0);
    while index <= pak::BLOCK {
        let byte = if index < pak::BLOCK { data[index] } else { 0 };
        let mut bit = 0;
        while bit < 8 {
            let carry = sum & 0x80 != 0;
            sum = (sum << 1) | ((byte >> (7 - bit)) & 1);
            if carry {
                sum ^= 0x85;
            }
            bit += 1;
        }
        index += 1;
    }
    sum
}

/// The 64 bytes handed to the PIF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block(pub [u8; BLOCK_SIZE]);

impl Default for Block {
    fn default() -> Self {
        Self([0; BLOCK_SIZE])
    }
}

/// The answer of one channel after a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer<'a> {
    /// The channel had no request.
    Skipped,
    /// No device answered.
    Missing,
    /// The answer was cut short.
    Failed,
    /// The bytes the device sent.
    Data(&'a [u8]),
}

impl<'a> Answer<'a> {
    /// The bytes, when the device sent exactly `N`.
    pub fn bytes<const N: usize>(self) -> Option<[u8; N]> {
        match self {
            Answer::Data(data) => data.try_into().ok(),
            _ => None,
        }
    }

    /// The answer as a controller's state.
    pub fn controller(self) -> Option<Controller> {
        self.bytes().map(Controller::from_bytes)
    }

    /// The answer as what a device is.
    pub fn info(self) -> Option<Info> {
        self.bytes::<3>().map(|[high, low, slot]| Info { device: u16::from_be_bytes([high, low]), slot })
    }

    /// The bytes sent, or `None`.
    pub fn data(self) -> Option<&'a [u8]> {
        match self {
            Answer::Data(data) => Some(data),
            _ => None,
        }
    }
}

impl Block {
    /// A block with the same request for each of the first `channels` channels.
    pub fn for_each(channels: usize, send: &[u8], receive: usize) -> Option<Self> {
        let mut builder = Builder::new();
        for _ in 0..channels {
            builder.request(send, receive)?;
        }
        Some(builder.finish())
    }

    /// A block that reads the four controllers.
    pub fn read_controllers() -> Self {
        Self::for_each(PORTS, &[command::READ_CONTROLLER], 4).unwrap_or_default()
    }

    /// A block that asks the four ports what is on them.
    pub fn read_info() -> Self {
        Self::for_each(PORTS, &[command::INFO], 3).unwrap_or_default()
    }

    /// Word `index` of the sixteen, as the serial interface moves it.
    pub fn word(&self, index: usize) -> u32 {
        let at = index * 4;
        u32::from_be_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    /// Sets word `index` of the sixteen.
    pub fn set_word(&mut self, index: usize, word: u32) {
        self.0[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }

    /// The answers, channel by channel from the first.
    pub fn answers(&self) -> Answers<'_> {
        Answers { block: &self.0, at: 0 }
    }

    /// The four controllers' states from a run of [`Self::read_controllers`]; `None` where no
    /// controller answered.
    pub fn controllers(&self) -> [Option<Controller>; PORTS] {
        let mut states = [None; PORTS];
        for (state, answer) in states.iter_mut().zip(self.answers()) {
            *state = answer.controller();
        }
        states
    }
}

/// Walks a block's requests and gives each channel's answer.
#[derive(Debug, Clone)]
pub struct Answers<'a> {
    block: &'a [u8; BLOCK_SIZE],
    at: usize,
}

impl<'a> Iterator for Answers<'a> {
    type Item = Answer<'a>;

    fn next(&mut self) -> Option<Answer<'a>> {
        while self.at < COMMAND_BYTE {
            let send = self.block[self.at];
            match send {
                SKIP_CHANNEL | RESET_CHANNEL => {
                    self.at += 1;
                    return Some(Answer::Skipped);
                }
                END => break,
                PADDING => self.at += 1,
                _ => {
                    let counts = self.block.get(self.at + 1).copied()?;
                    let data = self.at + 2 + usize::from(send & COUNT_MASK);
                    let end = data + usize::from(counts & COUNT_MASK);
                    if end > COMMAND_BYTE {
                        break;
                    }
                    self.at = end;
                    return Some(if counts & NO_DEVICE != 0 {
                        Answer::Missing
                    } else if counts & BAD_ANSWER != 0 {
                        Answer::Failed
                    } else {
                        Answer::Data(&self.block[data..end])
                    });
                }
            }
        }
        self.at = COMMAND_BYTE;
        None
    }
}

/// Builds a block request by request.
#[derive(Debug, Clone)]
pub struct Builder {
    block: [u8; BLOCK_SIZE],
    at: usize,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new()
    }
}

impl Builder {
    /// An empty block.
    pub const fn new() -> Self {
        Self { block: [0; BLOCK_SIZE], at: 0 }
    }

    /// Leaves the next channel without a request. `None` when the block is full.
    pub fn skip(&mut self) -> Option<()> {
        self.marker(SKIP_CHANNEL)
    }

    /// Resets the next channel. `None` when the block is full.
    pub fn reset(&mut self) -> Option<()> {
        self.marker(RESET_CHANNEL)
    }

    fn marker(&mut self, byte: u8) -> Option<()> {
        // One byte stays free for the end.
        if self.at + 1 >= COMMAND_BYTE {
            return None;
        }
        self.block[self.at] = byte;
        self.at += 1;
        Some(())
    }

    /// Adds a request for the next channel: `send` goes out and `receive` bytes come back. Gives
    /// where in the block the answer will be, or `None` when the request does not fit or a count
    /// is zero or too large.
    pub fn request(&mut self, send: &[u8], receive: usize) -> Option<usize> {
        let counts = usize::from(COUNT_MASK);
        let answer = self.at + 2 + send.len();
        if send.is_empty() || send.len() > counts || receive > counts || answer + receive >= COMMAND_BYTE {
            return None;
        }
        self.block[self.at] = send.len() as u8;
        self.block[self.at + 1] = receive as u8;
        self.block[self.at + 2..answer].copy_from_slice(send);
        self.block[answer..answer + receive].fill(PADDING);
        self.at = answer + receive;
        Some(answer)
    }

    /// Adds a read of the 32 bytes at `address` of what is in the next channel's slot. The
    /// answer is the bytes and then their checksum.
    pub fn read_pak(&mut self, address: u16) -> Option<usize> {
        let [high, low] = checked_address(address).to_be_bytes();
        self.request(&[command::READ_PAK, high, low], pak::BLOCK + 1)
    }

    /// Adds a write of `data` at `address` of what is in the next channel's slot. The answer is
    /// one byte, the checksum the device made of the data.
    pub fn write_pak(&mut self, address: u16, data: &[u8; pak::BLOCK]) -> Option<usize> {
        let [high, low] = checked_address(address).to_be_bytes();
        let mut send = [0; 3 + pak::BLOCK];
        send[..3].copy_from_slice(&[command::WRITE_PAK, high, low]);
        send[3..].copy_from_slice(data);
        self.request(&send, 1)
    }

    /// Ends the requests and asks the PIF to run them.
    pub fn finish(mut self) -> Block {
        self.block[self.at] = END;
        self.block[COMMAND_BYTE] = PIF_RUN;
        Block(self.block)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_that_reads_the_controllers_is_four_requests_and_the_end() {
        let block = Block::read_controllers();
        let request = [1, 4, 0x01, 0xff, 0xff, 0xff, 0xff];
        for port in 0..PORTS {
            assert_eq!(block.0[port * 7..port * 7 + 7], request);
        }
        assert_eq!(block.0[28], END);
        assert!(block.0[29..63].iter().all(|&byte| byte == 0));
        assert_eq!(block.0[63], PIF_RUN);
        assert_eq!(block.word(0), 0x0104_01ff);
        assert_eq!(block.word(15), 0x0000_0001);
    }

    #[test]
    fn answers_are_walked_the_way_the_requests_were_laid() {
        let mut builder = Builder::new();
        let first = builder.request(&[command::READ_CONTROLLER], 4).unwrap();
        builder.skip().unwrap();
        let third = builder.request(&[command::INFO], 3).unwrap();
        let fourth = builder.request(&[command::READ_CONTROLLER], 4).unwrap();
        let mut block = builder.finish();
        assert_eq!((first, third, fourth), (3, 11, 17));
        // The PIF's part: answers on the first and third channels, none on the fourth.
        block.0[first..first + 4].copy_from_slice(&[0x90, 0x21, 0x50, 0xb0]);
        block.0[third..third + 3].copy_from_slice(&[0x05, 0x00, 0x01]);
        block.0[fourth - 2] |= NO_DEVICE;
        let mut answers = block.answers();
        let pad = answers.next().unwrap().controller().unwrap();
        assert_eq!(pad.buttons, Buttons::A | Buttons::START | Buttons::L | Buttons::C_RIGHT);
        assert_eq!((pad.x, pad.y), (80, -80));
        assert_eq!(answers.next(), Some(Answer::Skipped));
        assert_eq!(answers.next().unwrap().info(), Some(Info { device: device::CONTROLLER, slot: slot::FILLED }));
        assert_eq!(answers.next(), Some(Answer::Missing));
        assert_eq!(answers.next(), None);
        assert_eq!(answers.next(), None);
    }

    #[test]
    fn a_cut_answer_and_a_wrong_length_are_not_data() {
        let mut block = Block::read_controllers();
        block.0[1] |= BAD_ANSWER;
        let mut answers = block.answers();
        assert_eq!(answers.next(), Some(Answer::Failed));
        assert_eq!(answers.next().unwrap().info(), None, "four bytes of padding are no three-byte answer's shape");
        assert_eq!(block.controllers()[0], None);
        assert!(block.controllers()[1].is_some());
    }

    #[test]
    fn a_request_that_does_not_fit_is_refused_and_the_block_stays_whole() {
        let mut builder = Builder::new();
        assert_eq!(builder.request(&[], 1), None);
        assert_eq!(builder.read_pak(0), Some(5));
        assert_eq!(builder.read_pak(0x20), None, "two reads of a pak are more than a block");
        assert_eq!(builder.request(&[command::READ_CONTROLLER], 4), Some(41));
        let block = builder.finish();
        assert_eq!(block.0[45], END);
        assert_eq!(block.answers().count(), 2);
    }

    #[test]
    fn a_pak_address_carries_its_checksum() {
        assert_eq!(checked_address(0x0000), 0x0000);
        assert_eq!(checked_address(pak::PROBE), 0x8001);
        assert_eq!(checked_address(pak::MOTOR), 0xc01b);
        assert_eq!(checked_address(0x8013), 0x8001, "the low bits are not part of the address");
    }

    #[test]
    fn the_data_checksum_is_the_one_a_pak_answers_with() {
        assert_eq!(data_checksum(&[0; 32]), 0x00);
        // What a rumble pak answers to the probe's block, and what an empty slot does.
        assert_eq!(data_checksum(&[0xfe; 32]), 0xe1);
        assert_eq!(!data_checksum(&[0xfe; 32]), 0x1e);
    }

    #[test]
    fn a_pak_write_sends_the_address_and_the_block() {
        let mut builder = Builder::new();
        let answer = builder.write_pak(pak::MOTOR, &[1; 32]).unwrap();
        let block = builder.finish();
        assert_eq!(block.0[..5], [35, 1, command::WRITE_PAK, 0xc0, 0x1b]);
        assert!(block.0[5..37].iter().all(|&byte| byte == 1));
        assert_eq!((answer, block.0[37], block.0[38]), (37, PADDING, END));
    }
}
