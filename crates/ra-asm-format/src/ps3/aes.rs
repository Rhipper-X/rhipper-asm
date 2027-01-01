//! The block cipher the console's sealed files use, with keys of 128 or 256 bits, and the two ways
//! they chain its blocks: each block mixed with the one before it (for the key of a file's
//! headers), and a counter enciphered and mixed into the bytes (for the headers and the data).

/// A key, expanded to what each round mixes in.
pub(super) struct Aes {
    rounds: Vec<[u8; 16]>,
    forward: [u8; 256],
    back: [u8; 256],
}

/// Twice a number of the cipher's field.
fn twice(x: u8) -> u8 {
    x << 1 ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

/// The product of two numbers of the cipher's field.
fn times(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = twice(a);
        b >>= 1;
    }
    product
}

impl Aes {
    /// The cipher of a key of 16 or 32 bytes.
    pub(super) fn new(key: &[u8]) -> Self {
        assert!(matches!(key.len(), 16 | 32), "a key of {} bytes", key.len());
        // The substitution: each number's inverse in the field, its bits then mixed.
        let (mut forward, mut back) = ([0u8; 256], [0u8; 256]);
        let (mut p, mut q) = (1u8, 1u8);
        loop {
            p ^= twice(p);
            q ^= q << 1;
            q ^= q << 2;
            q ^= q << 4;
            if q & 0x80 != 0 {
                q ^= 0x09;
            }
            let mixed = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
            forward[usize::from(p)] = mixed;
            if p == 1 {
                break;
            }
        }
        forward[0] = 0x63;
        for (n, &to) in forward.iter().enumerate() {
            back[usize::from(to)] = n as u8;
        }
        let words = key.len() / 4;
        let mut all: Vec<[u8; 4]> = key.chunks_exact(4).map(|word| word.try_into().expect("four bytes")).collect();
        let mut constant = 1u8;
        for n in words..4 * (words + 7) {
            let mut word = all[n - 1];
            if n % words == 0 {
                word.rotate_left(1);
                word = word.map(|b| forward[usize::from(b)]);
                word[0] ^= constant;
                constant = twice(constant);
            } else if words > 6 && n % words == 4 {
                word = word.map(|b| forward[usize::from(b)]);
            }
            let before = all[n - words];
            all.push(std::array::from_fn(|i| before[i] ^ word[i]));
        }
        let rounds = all.chunks_exact(4).map(|four| std::array::from_fn(|i| four[i / 4][i % 4])).collect();
        Self { rounds, forward, back }
    }

    fn mix(block: &mut [u8; 16], round: &[u8; 16]) {
        block.iter_mut().zip(round).for_each(|(b, r)| *b ^= r);
    }

    /// One block enciphered.
    pub(super) fn encipher(&self, block: &mut [u8; 16]) {
        let last = self.rounds.len() - 1;
        Self::mix(block, &self.rounds[0]);
        for (n, round) in self.rounds.iter().enumerate().skip(1) {
            // Each byte substituted, each row turned by its number.
            let was = *block;
            *block = std::array::from_fn(|i| self.forward[usize::from(was[(i + 4 * (i % 4)) % 16])]);
            if n != last {
                for column in block.chunks_exact_mut(4) {
                    let a: [u8; 4] = column.try_into().expect("four bytes");
                    for (r, to) in column.iter_mut().enumerate() {
                        *to = twice(a[r]) ^ twice(a[(r + 1) % 4]) ^ a[(r + 1) % 4] ^ a[(r + 2) % 4] ^ a[(r + 3) % 4];
                    }
                }
            }
            Self::mix(block, round);
        }
    }

    /// One block deciphered.
    pub(super) fn decipher(&self, block: &mut [u8; 16]) {
        let last = self.rounds.len() - 1;
        for (n, round) in self.rounds.iter().enumerate().skip(1).rev() {
            Self::mix(block, round);
            if n != last {
                for column in block.chunks_exact_mut(4) {
                    let a: [u8; 4] = column.try_into().expect("four bytes");
                    for (r, to) in column.iter_mut().enumerate() {
                        *to = times(a[r], 14) ^ times(a[(r + 1) % 4], 11) ^ times(a[(r + 2) % 4], 13) ^ times(a[(r + 3) % 4], 9);
                    }
                }
            }
            let was = *block;
            *block = std::array::from_fn(|i| self.back[usize::from(was[(i + 16 - 4 * (i % 4)) % 16])]);
        }
        Self::mix(block, &self.rounds[0]);
    }

    /// Bytes enciphered in chained blocks; whole blocks only.
    #[cfg(test)]
    pub(super) fn chain(&self, mut before: [u8; 16], bytes: &mut [u8]) {
        for block in bytes.chunks_exact_mut(16) {
            let mut mixed: [u8; 16] = std::array::from_fn(|i| block[i] ^ before[i]);
            self.encipher(&mut mixed);
            block.copy_from_slice(&mixed);
            before = mixed;
        }
    }

    /// Bytes deciphered that were enciphered in chained blocks; whole blocks only.
    pub(super) fn unchain(&self, mut before: [u8; 16], bytes: &mut [u8]) {
        for block in bytes.chunks_exact_mut(16) {
            let was: [u8; 16] = (&*block).try_into().expect("sixteen bytes");
            let mut plain = was;
            self.decipher(&mut plain);
            block.iter_mut().zip(plain.iter().zip(&before)).for_each(|(to, (p, b))| *to = p ^ b);
            before = was;
        }
    }

    /// Bytes mixed with the counter's stream, which enciphers and deciphers alike.
    pub(super) fn count(&self, mut counter: [u8; 16], bytes: &mut [u8]) {
        for block in bytes.chunks_mut(16) {
            let mut stream = counter;
            self.encipher(&mut stream);
            block.iter_mut().zip(&stream).for_each(|(b, s)| *b ^= s);
            for digit in counter.iter_mut().rev() {
                *digit = digit.wrapping_add(1);
                if *digit != 0 {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: [u8; 16] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];

    /// The standard's own examples, of both key sizes.
    #[test]
    fn a_block_enciphers_as_the_standard_says_and_comes_back() {
        let key: Vec<u8> = (0..32).collect();
        for (size, cipher) in [
            (16, [0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4, 0xc5, 0x5a]),
            (32, [0x8e, 0xa2, 0xb7, 0xca, 0x51, 0x67, 0x45, 0xbf, 0xea, 0xfc, 0x49, 0x90, 0x4b, 0x49, 0x60, 0x89]),
        ] {
            let aes = Aes::new(&key[..size]);
            let mut block = PLAIN;
            aes.encipher(&mut block);
            assert_eq!(block, cipher, "a key of {size} bytes");
            aes.decipher(&mut block);
            assert_eq!(block, PLAIN);
        }
    }

    #[test]
    fn chained_and_counted_bytes_come_back() {
        let aes = Aes::new(&[7; 32]);
        let text: Vec<u8> = (0..80).collect();
        let mut bytes = text.clone();
        aes.chain([3; 16], &mut bytes);
        assert_ne!(bytes[16..32], bytes[..16]);
        aes.unchain([3; 16], &mut bytes);
        assert_eq!(bytes, text);
        // A counter that carries, over bytes that do not fill the last block.
        let mut counter = [0xff; 16];
        counter[0] = 0;
        let mut bytes = text[..77].to_vec();
        aes.count(counter, &mut bytes);
        assert_ne!(bytes, text[..77]);
        aes.count(counter, &mut bytes);
        assert_eq!(bytes, text[..77]);
    }
}
