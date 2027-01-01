//! The SuperFX, a processor in some cartridges of the Super Nintendo: sixteen registers, the
//! cartridge's ROM and memory, a cache for its program, and an instruction that draws a dot into
//! tiles. An instruction is read while the one before it runs, so the one after a jump runs too.

const ZERO: u16 = 2;
const CARRY: u16 = 4;
const SIGN: u16 = 8;
const OVER: u16 = 0x10;
const GO: u16 = 0x20;
const ALT1: u16 = 0x100;
const ALT2: u16 = 0x200;
const WITH: u16 = 0x1000;
const ASKS: u16 = 0x8000;

pub struct SuperFx {
    r: [u16; 16],
    flags: u16,
    bank: u8,
    rom_bank: u8,
    ram_bank: u8,
    config: u8,
    screen: u8,
    fast: bool,
    /// How the screen lies, and who has the ROM and the memory.
    mode: u8,
    cache_at: u16,
    cache: [u8; 512],
    cached: u32,
    colour: u8,
    plot: u8,
    from: usize,
    to: usize,
    /// The next instruction, and whether the one that runs jumped.
    pipe: u8,
    jumped: bool,
    rom_byte: u8,
    ram_at: u16,
    pub ram: Vec<u8>,
    clocks: i64,
}

impl SuperFx {
    pub fn new(ram: Vec<u8>) -> Self {
        Self {
            r: [0; 16],
            flags: 0,
            bank: 0,
            rom_bank: 0,
            ram_bank: 0,
            config: 0,
            screen: 0,
            fast: false,
            mode: 0,
            cache_at: 0,
            cache: [0; 512],
            cached: 0,
            colour: 0,
            plot: 0,
            from: 0,
            to: 0,
            pipe: 1,
            jumped: false,
            rom_byte: 0,
            ram_at: 0,
            ram,
            clocks: 0,
        }
    }

    pub fn runs(&self) -> bool {
        self.flags & GO != 0
    }

    pub fn asks(&self) -> bool {
        self.flags & ASKS != 0
    }

    pub fn has_rom(&self) -> bool {
        self.runs() && self.mode & 0x10 != 0
    }

    /// The console reads one of the registers, from 0x3000 on.
    pub fn read(&mut self, at: u16) -> u8 {
        let at = at & 0x3ff;
        match at {
            0..0x20 => self.r[usize::from(at / 2)].to_le_bytes()[usize::from(at & 1)],
            0x30 => self.flags as u8,
            0x31 => {
                let value = (self.flags >> 8) as u8;
                self.flags &= !ASKS;
                value
            }
            0x34 => self.bank,
            0x36 => self.rom_bank,
            0x3b => 4,
            0x3c => self.ram_bank,
            0x3e | 0x3f => self.cache_at.to_le_bytes()[usize::from(at & 1)],
            0x100..0x300 => self.cache[usize::from((at - 0x100).wrapping_add(self.cache_at) & 0x1ff)],
            _ => 0,
        }
    }

    pub fn write(&mut self, at: u16, value: u8, rom: &[u8]) {
        let at = at & 0x3ff;
        match at {
            0..0x20 => {
                let n = usize::from(at / 2);
                let mut pair = self.r[n].to_le_bytes();
                pair[usize::from(at & 1)] = value;
                self.r[n] = u16::from_le_bytes(pair);
                if n == 14 {
                    self.rom_byte = self.rom(rom, self.rom_bank, self.r[14]);
                }
                if at == 0x1f {
                    self.flags |= GO;
                }
            }
            0x30 => {
                let ran = self.runs();
                self.flags = self.flags & 0xff00 | u16::from(value);
                if ran && !self.runs() {
                    (self.cache_at, self.cached) = (0, 0);
                }
            }
            0x31 => self.flags = self.flags & 0xff | u16::from(value) << 8,
            0x34 => {
                self.bank = value & 0x7f;
                self.cached = 0;
            }
            0x37 => self.config = value,
            0x38 => self.screen = value,
            0x39 => self.fast = value & 1 != 0,
            0x3a => self.mode = value,
            0x100..0x300 => {
                let place = (at - 0x100).wrapping_add(self.cache_at) & 0x1ff;
                self.cache[usize::from(place)] = value;
                if place & 15 == 15 {
                    self.cached |= 1 << (place / 16);
                }
            }
            _ => {}
        }
    }

    fn rom(&self, rom: &[u8], bank: u8, at: u16) -> u8 {
        let (bank, at) = (usize::from(bank & 0x7f), usize::from(at));
        match bank {
            0..0x40 => rom[(bank << 15 | at & 0x7fff) % rom.len()],
            0x40..0x60 => rom[((bank & 0x1f) << 16 | at) % rom.len()],
            _ => self.ram[((bank & 1) << 16 | at) % self.ram.len()],
        }
    }

    fn slow(&mut self, clocks: i64) {
        self.clocks -= clocks;
    }

    fn fetch(&mut self, rom: &[u8]) -> u8 {
        let at = self.r[15];
        let away = at.wrapping_sub(self.cache_at);
        if away >= 512 {
            self.slow(if self.fast { 5 } else { 6 });
            return self.rom(rom, self.bank, at);
        }
        // The cache lies by the address and not by where it starts.
        let place = at & 0x1ff;
        let line = place / 16;
        if self.cached >> line & 1 == 0 {
            self.cached |= 1 << line;
            for i in 0..16 {
                self.cache[usize::from(line * 16 + i)] = self.rom(rom, self.bank, at & !15 | i);
            }
            self.slow(if self.fast { 80 } else { 96 });
        }
        self.slow(if self.fast { 1 } else { 2 });
        self.cache[usize::from(place)]
    }

    /// The byte after the instruction.
    fn operand(&mut self, rom: &[u8]) -> u8 {
        let value = self.pipe;
        self.r[15] = self.r[15].wrapping_add(1);
        self.pipe = self.fetch(rom);
        value
    }

    fn set(&mut self, n: usize, value: u16, rom: &[u8]) {
        self.r[n] = value;
        if n == 14 {
            self.rom_byte = self.rom(rom, self.rom_bank, value);
        } else if n == 15 {
            self.jumped = true;
        }
    }

    fn flag(&mut self, flag: u16, on: bool) {
        self.flags = if on { self.flags | flag } else { self.flags & !flag };
    }

    fn told(&mut self, value: u16) {
        self.flag(ZERO, value == 0);
        self.flag(SIGN, value >> 15 != 0);
    }

    /// Sets the register that was chosen, and the flags.
    fn give(&mut self, value: u16, rom: &[u8]) {
        self.told(value);
        self.set(self.to, value, rom);
    }

    fn memory(&mut self, at: u16) -> usize {
        self.slow(if self.fast { 5 } else { 6 });
        (usize::from(self.ram_bank & 1) << 16 | usize::from(at)) % self.ram.len()
    }

    fn load(&mut self, at: u16) -> u16 {
        self.ram_at = at;
        let (low, high) = (self.memory(at), self.memory(at ^ 1));
        u16::from_le_bytes([self.ram[low], self.ram[high]])
    }

    fn store(&mut self, at: u16, value: u16) {
        self.ram_at = at;
        let (low, high) = (self.memory(at), self.memory(at ^ 1));
        [self.ram[low], self.ram[high]] = value.to_le_bytes();
    }

    fn depth(&self) -> usize {
        [2, 4, 4, 8][usize::from(self.mode & 3)]
    }

    /// Where the dot of the two registers is.
    fn dot(&self) -> (usize, u8) {
        let (x, y) = (usize::from(self.r[1] & 0xff), usize::from(self.r[2] & 0xff));
        let high = self.mode >> 2 & 1 | self.mode >> 4 & 2;
        let tile = match if self.plot & 0x10 != 0 { 3 } else { high } {
            0 => (x >> 3) * 16 + (y >> 3),
            1 => (x >> 3) * 20 + (y >> 3),
            2 => (x >> 3) * 24 + (y >> 3),
            _ => (y & 0x80) << 2 | (x & 0x80) << 1 | (y >> 3 & 15) << 4 | x >> 3 & 15,
        };
        ((usize::from(self.screen) << 10) + tile * self.depth() * 8 + (y & 7) * 2, 7 - (x & 7) as u8)
    }

    fn draw(&mut self) {
        let mut colour = self.colour;
        let deep = self.depth() == 8;
        if self.plot & 2 != 0 && !deep {
            colour = if (self.r[1] ^ self.r[2]) & 1 != 0 { colour >> 4 } else { colour } & 15;
        }
        let seen = if deep && self.plot & 8 == 0 { colour } else { colour & 15 };
        if self.plot & 1 != 0 || seen != 0 {
            let (at, bit) = self.dot();
            for plane in 0..self.depth() {
                let at = (at + plane / 2 * 16 + plane % 2) % self.ram.len();
                self.ram[at] = self.ram[at] & !(1 << bit) | (colour >> plane & 1) << bit;
            }
            self.slow(self.depth() as i64);
        }
        self.r[1] = self.r[1].wrapping_add(1);
    }

    fn take_colour(&mut self, value: u8) {
        self.colour = match self.plot {
            p if p & 4 != 0 => self.colour & 0xf0 | value >> 4,
            p if p & 8 != 0 => self.colour & 0xf0 | value & 15,
            _ => value,
        };
    }

    fn add(&mut self, a: u16, b: u16, carry: u16, rom: &[u8], keep: bool) {
        let all = u32::from(a) + u32::from(b) + u32::from(carry);
        let out = all as u16;
        self.flag(CARRY, all > 0xffff);
        self.flag(OVER, !(a ^ b) & (a ^ out) & 0x8000 != 0);
        if keep { self.give(out, rom) } else { self.told(out) }
    }

    /// Runs for so many of the console's clocks.
    pub fn run(&mut self, clocks: u32, rom: &[u8]) {
        self.clocks += i64::from(clocks);
        while self.clocks > 0 && self.runs() {
            self.step(rom);
        }
        if !self.runs() {
            self.clocks = 0;
        }
    }

    fn step(&mut self, rom: &[u8]) {
        let opcode = self.pipe;
        self.pipe = self.fetch(rom);
        self.jumped = false;
        if self.execute(opcode, rom) {
            self.flags &= !(ALT1 | ALT2 | WITH);
            (self.from, self.to) = (0, 0);
        }
        if !self.jumped {
            self.r[15] = self.r[15].wrapping_add(1);
        }
    }

    /// Whether the instruction was one, and not a part of the next.
    fn execute(&mut self, opcode: u8, rom: &[u8]) -> bool {
        let n = usize::from(opcode & 15);
        let (one, two) = (self.flags & ALT1 != 0, self.flags & ALT2 != 0);
        let source = self.r[self.from];
        let carry = u16::from(self.flags & CARRY != 0);
        let number = if two { n as u16 } else { self.r[n] };
        match opcode {
            0x00 => {
                self.flags &= !GO;
                if self.config & 0x80 == 0 {
                    self.flags |= ASKS;
                }
                self.pipe = 1;
            }
            0x01 => {}
            0x02 => {
                if self.cache_at != self.r[15] & !15 {
                    (self.cache_at, self.cached) = (self.r[15] & !15, 0);
                }
            }
            0x03 => {
                self.flag(CARRY, source & 1 != 0);
                self.give(source >> 1, rom);
            }
            0x04 => {
                self.flag(CARRY, source >> 15 != 0);
                self.give(source << 1 | carry, rom);
            }
            0x05..=0x0f => {
                let away = self.operand(rom) as i8 as u16;
                let f = self.flags;
                let taken = match opcode {
                    0x05 => true,
                    0x06 => (f & SIGN != 0) == (f & OVER != 0),
                    0x07 => (f & SIGN != 0) != (f & OVER != 0),
                    0x08 => f & ZERO == 0,
                    0x09 => f & ZERO != 0,
                    0x0a => f & SIGN == 0,
                    0x0b => f & SIGN != 0,
                    0x0c => f & CARRY == 0,
                    0x0d => f & CARRY != 0,
                    0x0e => f & OVER == 0,
                    _ => f & OVER != 0,
                };
                if taken {
                    self.set(15, self.r[15].wrapping_add(away), rom);
                }
                return false;
            }
            0x10..=0x1f => {
                if self.flags & WITH == 0 {
                    self.to = n;
                    return false;
                }
                self.set(n, source, rom);
            }
            0x20..=0x2f => {
                (self.from, self.to) = (n, n);
                self.flags |= WITH;
                return false;
            }
            0x30..=0x3b => {
                let at = self.r[n];
                if one {
                    self.ram_at = at;
                    let place = self.memory(at);
                    self.ram[place] = source as u8;
                } else {
                    self.store(at, source);
                }
            }
            0x3c => {
                self.r[12] = self.r[12].wrapping_sub(1);
                self.told(self.r[12]);
                if self.r[12] != 0 {
                    self.set(15, self.r[13], rom);
                }
            }
            0x3d..=0x3f => {
                self.flags = self.flags & !WITH | u16::from(opcode - 0x3c) << 8;
                return false;
            }
            0x40..=0x4b => {
                let at = self.r[n];
                let value = if one {
                    self.ram_at = at;
                    let place = self.memory(at);
                    u16::from(self.ram[place])
                } else {
                    self.load(at)
                };
                self.set(self.to, value, rom);
            }
            0x4c if one => {
                let (at, bit) = self.dot();
                let value = (0..self.depth()).fold(0, |all, plane| {
                    all | u16::from(self.ram[(at + plane / 2 * 16 + plane % 2) % self.ram.len()] >> bit & 1) << plane
                });
                self.slow(20);
                self.give(value, rom);
            }
            0x4c => self.draw(),
            0x4d => self.give(source.swap_bytes(), rom),
            0x4e if one => self.plot = source as u8 & 0x1f,
            0x4e => self.take_colour(source as u8),
            0x4f => self.give(!source, rom),
            0x50..=0x5f => self.add(source, number, if one { carry } else { 0 }, rom, true),
            // The fourth is a comparison with a register, and not with a number.
            0x60..=0x6f if one && two => self.add(source, !self.r[n], 1, rom, false),
            0x60..=0x6f => self.add(source, !number, if one { carry } else { 1 }, rom, true),
            0x70 => {
                let value = self.r[7] & 0xff00 | self.r[8] >> 8;
                self.set(self.to, value, rom);
                self.flag(OVER, value & 0xc0c0 != 0);
                self.flag(SIGN, value & 0x8080 != 0);
                self.flag(CARRY, value & 0xe0e0 != 0);
                self.flag(ZERO, value & 0xf0f0 != 0);
            }
            0x71..=0x7f => self.give(source & if one { !number } else { number }, rom),
            0x80..=0x8f => {
                let value =
                    if one { (source & 0xff) * (number & 0xff) } else { (i32::from(source as i8) * i32::from(number as i8)) as u16 };
                self.slow(if self.config & 0x20 != 0 { 0 } else { 2 });
                self.give(value, rom);
            }
            0x90 => self.store(self.ram_at, source),
            0x91..=0x94 => self.r[11] = self.r[15].wrapping_add(n as u16),
            0x95 => self.give(source as i8 as u16, rom),
            0x96 => {
                self.flag(CARRY, source & 1 != 0);
                let half = (source as i16 >> 1) as u16;
                self.give(if one && source == 0xffff { 0 } else { half }, rom);
            }
            0x97 => {
                self.flag(CARRY, source & 1 != 0);
                self.give(source >> 1 | carry << 15, rom);
            }
            0x98..=0x9d if one => {
                self.bank = self.r[n] as u8 & 0x7f;
                self.set(15, source, rom);
                (self.cache_at, self.cached) = (source & !15, 0);
            }
            0x98..=0x9d => self.set(15, self.r[n], rom),
            0x9e => {
                self.set(self.to, source & 0xff, rom);
                self.flag(ZERO, source & 0xff == 0);
                self.flag(SIGN, source & 0x80 != 0);
            }
            0x9f => {
                let all = i32::from(source as i16) * i32::from(self.r[6] as i16);
                if one {
                    self.r[4] = all as u16;
                }
                self.flag(CARRY, all & 0x8000 != 0);
                self.give((all >> 16) as u16, rom);
                self.slow(if self.config & 0x20 != 0 { 3 } else { 7 });
            }
            0xa0..=0xaf => {
                let value = self.operand(rom);
                let at = u16::from(value) * 2;
                if one {
                    let value = self.load(at);
                    self.set(n, value, rom);
                } else if two {
                    self.store(at, self.r[n]);
                } else {
                    self.set(n, value as i8 as u16, rom);
                }
            }
            0xb0..=0xbf => {
                if self.flags & WITH == 0 {
                    self.from = n;
                    return false;
                }
                let value = self.r[n];
                self.flag(OVER, value & 0x80 != 0);
                self.give(value, rom);
            }
            0xc0 => {
                let value = source >> 8;
                self.set(self.to, value, rom);
                self.flag(ZERO, value == 0);
                self.flag(SIGN, value & 0x80 != 0);
            }
            0xc1..=0xcf => self.give(if one { source ^ number } else { source | number }, rom),
            0xd0..=0xde | 0xe0..=0xee => {
                let value = self.r[n].wrapping_add(if opcode < 0xe0 { 1 } else { 0xffff });
                self.told(value);
                self.set(n, value, rom);
            }
            0xdf => match (one, two) {
                (true, true) => self.rom_bank = source as u8 & 0x7f,
                (false, true) => self.ram_bank = source as u8 & 1,
                _ => self.take_colour(self.rom_byte),
            },
            0xef => {
                let byte = u16::from(self.rom_byte);
                let value = match (one, two) {
                    (false, false) => byte,
                    (true, false) => byte << 8 | source & 0xff,
                    (false, true) => source & 0xff00 | byte,
                    _ => byte as i8 as u16,
                };
                self.set(self.to, value, rom);
            }
            0xf0..=0xff => {
                let low = self.operand(rom);
                let word = u16::from_le_bytes([low, self.operand(rom)]);
                if one {
                    let value = self.load(word);
                    self.set(n, value, rom);
                } else if two {
                    self.store(word, self.r[n]);
                } else {
                    self.set(n, word, rom);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_draws_and_the_one_after_a_jump_runs() {
        // R1 = 0, R2 = 0, R12 = 4, R13 = the loop; COLOR 3; PLOT, LOOP with a NOP behind it; STOP.
        let mut rom = vec![0; 0x8000];
        let code = [0xa0, 3, 0x4e, 0xa1, 0, 0xa2, 0, 0xac, 4, 0x2f, 0x1d, 0x4c, 0x3c, 0xd3, 0, 1];
        rom[..code.len()].copy_from_slice(&code);
        let mut fx = SuperFx::new(vec![0; 0x1_0000]);
        fx.write(0x303a, 0x18, &rom);
        fx.write(0x301e, 0, &rom);
        fx.write(0x301f, 0x80, &rom);
        fx.run(100_000, &rom);
        assert!(!fx.runs() && fx.asks());
        assert_eq!((&fx.ram[..2], fx.r[1], fx.r[3]), (&[0xf0, 0xf0][..], 4, 4));
    }
}
