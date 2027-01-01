//! The PSP's cipher unit: a command with a source and a destination in memory. The hashes and the
//! random numbers are what the console gives. The ciphers' keys are the console's own and are not
//! here: what this unit enciphers it leaves as it is, and deciphers the same way, so whatever
//! the firmware put away with it comes back; signatures are taken as good.

/// The commands.
const ENCIPHER: std::ops::RangeInclusive<u32> = 4..=6;
const DECIPHER: std::ops::RangeInclusive<u32> = 7..=9;
const HASH: u32 = 0x0b;
const KEY_PAIR: u32 = 0x0c;
const MULTIPLY: u32 = 0x0d;
const RANDOM: u32 = 0x0e;
const SEED: u32 = 0x0f;
const SIGN: u32 = 0x10;
/// The bytes of a cipher command's header: the mode, two words, the key's number and the size.
const HEADER: usize = 0x14;

/// SHA-1 of `bytes`.
pub fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut state = [0x6745_2301u32, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    let mut padded = bytes.to_vec();
    padded.push(0x80);
    padded.resize((bytes.len() + 9).next_multiple_of(64) - 8, 0);
    padded.extend_from_slice(&(8 * bytes.len() as u64).to_be_bytes());
    for block in padded.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (word, four) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes([four[0], four[1], four[2], four[3]]);
        }
        for n in 16..80 {
            w[n] = (w[n - 3] ^ w[n - 8] ^ w[n - 14] ^ w[n - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = state;
        for (n, word) in w.iter().enumerate() {
            let (f, k) = match n / 20 {
                0 => (b & c | !b & d, 0x5a82_7999),
                1 => (b ^ c ^ d, 0x6ed9_eba1),
                2 => (b & c | b & d | c & d, 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*word);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
        }
        for (sum, part) in state.iter_mut().zip([a, b, c, d, e]) {
            *sum = sum.wrapping_add(part);
        }
    }
    let mut out = [0; 20];
    for (four, word) in out.chunks_exact_mut(4).zip(state) {
        four.copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub struct Kirk {
    command: u32,
    result: u32,
    status: u32,
    mask: u32,
    source: u32,
    target: u32,
    random: [u8; 20],
    /// The commands run, for a report.
    pub ran: Vec<u32>,
}

impl Default for Kirk {
    fn default() -> Self {
        Self { command: 0, result: 0, status: 0, mask: 0, source: 0, target: 0, random: sha1(b"a console's start"), ran: Vec::new() }
    }
}

impl Kirk {
    /// Whether the unit asks for an interrupt.
    pub fn line(&self) -> bool {
        self.status & self.mask != 0
    }

    pub fn load(&self, at: u32) -> u32 {
        match at {
            // The unit's mark and its version.
            0x00 => 0x4b52_494b,
            0x04 => 0x3031_3030,
            0x10 => self.command,
            0x14 => self.result,
            0x1c => self.status,
            0x20 => self.mask,
            0x2c => self.source,
            0x30 => self.target,
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32, ram: &mut [u8]) {
        match at {
            0x0c if value & 1 != 0 => {
                self.result = self.run(ram);
                self.status = 1;
            }
            0x0c => self.status |= 2,
            0x10 => self.command = value,
            0x20 => self.mask = value,
            0x24 => self.mask &= !value,
            0x28 => self.status &= !value,
            0x2c => self.source = value,
            0x30 => self.target = value,
            _ => {}
        }
    }

    fn numbers(&mut self, size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < size {
            self.random = sha1(&self.random);
            out.extend_from_slice(&self.random);
        }
        out.truncate(size);
        out
    }

    fn run(&mut self, ram: &mut [u8]) -> u32 {
        let from = (self.source & 0x1ff_ffff) as usize;
        let to = (self.target & 0x1ff_ffff) as usize;
        let size =
            |ram: &[u8], at: usize| ram.get(at..at + 4).map_or(0, |four| u32::from_le_bytes([four[0], four[1], four[2], four[3]]) as usize);
        self.ran.push(self.command);
        let out = match self.command {
            command if ENCIPHER.contains(&command) || DECIPHER.contains(&command) => {
                let bytes = size(ram, from + 0x10).next_multiple_of(16);
                if bytes == 0 {
                    return 0x10;
                }
                // An enciphered block keeps its header, and says it is one to decipher.
                let skipped = if ENCIPHER.contains(&command) { 0 } else { HEADER };
                let mut out = ram.get(from + skipped..from + HEADER + bytes).unwrap_or(&[]).to_vec();
                if skipped == 0 && !out.is_empty() {
                    out[0] = 5;
                }
                out
            }
            HASH => {
                let bytes = size(ram, from);
                if bytes == 0 {
                    return 0x10;
                }
                sha1(ram.get(from + 4..from + 4 + bytes).unwrap_or(&[])).to_vec()
            }
            KEY_PAIR => self.numbers(60),
            MULTIPLY | SIGN => self.numbers(40),
            RANDOM => self.numbers(20),
            SEED => return 0,
            _ => return 0,
        };
        if let Some(there) = ram.get_mut(to..to + out.len()) {
            there.copy_from_slice(&out);
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_of_a_known_text() {
        let hex: String = sha1(b"abc").iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, "a9993e364706816aba3e25717850c26c9cd0d89d");
    }

    #[test]
    fn what_is_enciphered_comes_back() {
        let (mut kirk, mut ram) = (Kirk::default(), vec![0; 0x200]);
        ram[0x10] = 16;
        ram[HEADER..HEADER + 16].copy_from_slice(b"sixteen letters.");
        for (command, from, to) in [(4, 0, 0x100), (7, 0x100, 0x180)] {
            for (at, value) in [(0x10, command), (0x2c, from), (0x30, to), (0x0c, 1)] {
                kirk.store(at, value, &mut ram);
            }
            assert_eq!((kirk.load(0x1c) & 0x33, kirk.load(0x14)), (1, 0));
        }
        assert_eq!(&ram[0x180..0x190], b"sixteen letters.");
    }
}
