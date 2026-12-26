//! The checksum (EDC) and the error correction (ECC) of a mode 2, form 1 sector.

use crate::disc::RAW;

/// The checksum's step a byte.
const EDC: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut edc = n as u32;
        let mut bit = 0;
        while bit < 8 {
            edc = if edc & 1 != 0 { (edc >> 1) ^ 0xd801_8001 } else { edc >> 1 };
            bit += 1;
        }
        table[n] = edc;
        n += 1;
    }
    table
};

const fn twice(v: u8) -> u8 {
    (v << 1) ^ if v & 0x80 != 0 { 0x1d } else { 0 }
}

/// The value whose double and itself sum to each.
const UNDO: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut v = 0;
    while v < 256 {
        table[(v as u8 ^ twice(v as u8)) as usize] = v as u8;
        v += 1;
    }
    table
};

/// Makes the checksum and the error correction of the sector `raw`, all of its bytes.
pub fn seal(raw: &mut [u8]) {
    debug_assert_eq!(raw.len(), RAW);
    let edc = raw[16..2072].iter().fold(0u32, |edc, &byte| (edc >> 8) ^ EDC[usize::from(edc as u8 ^ byte)]);
    raw[2072..2076].copy_from_slice(&edc.to_le_bytes());
    // The address does not count in this mode.
    let header: [u8; 4] = [raw[12], raw[13], raw[14], raw[15]];
    raw[12..16].fill(0);
    parity(raw, 86, 24, 2, 86, 2076);
    parity(raw, 52, 43, 86, 88, 2248);
    raw[12..16].copy_from_slice(&header);
}

/// One of the two parities over the sector from its header on: `major` codes of `minor` bytes.
fn parity(raw: &mut [u8], major: usize, minor: usize, mult: usize, step: usize, to: usize) {
    let size = major * minor;
    for code in 0..major {
        let mut at = (code >> 1) * mult + (code & 1);
        let (mut a, mut b) = (0u8, 0u8);
        for _ in 0..minor {
            let byte = raw[12 + at];
            at += step;
            if at >= size {
                at -= size;
            }
            a = twice(a ^ byte);
            b ^= byte;
        }
        a = UNDO[usize::from(twice(a) ^ b)];
        raw[to + code] = a;
        raw[to + code + major] = a ^ b;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a sector has the checksum and the correction this makes for it.
    fn sealed(raw: &[u8]) -> bool {
        let mut again = raw.to_vec();
        seal(&mut again);
        again == raw
    }

    #[test]
    fn a_sector_of_zeros_has_no_correction() {
        assert!(sealed(&vec![0; RAW]));
    }

    #[test]
    fn a_changed_byte_shows() {
        let mut raw = crate::disc::made(20);
        seal(&mut raw);
        assert!(sealed(&raw));
        raw[100] ^= 1;
        assert!(!sealed(&raw));
    }

    #[test]
    fn both_parities_are_codes_of_the_sector() {
        let mut raw = crate::disc::made(20);
        for (n, byte) in raw[24..2072].iter_mut().enumerate() {
            *byte = (n * 7 + n / 256) as u8;
        }
        seal(&mut raw);
        // Each P code with its two parity bytes sums to nothing.
        raw[12..16].fill(0);
        for code in 0..86 {
            let sum = (0..26).fold(0, |sum, n| sum ^ raw[12 + code + 86 * n]);
            assert_eq!(sum, 0, "the code {code}");
        }
    }
}
