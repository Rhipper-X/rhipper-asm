//! The packing of the programs in a PlayStation 2 boot ROM: the menu's and the test mode's ELF is
//! a small one that expands the real program into memory and calls it.
//!
//! Packed data is the size it expands to, then blocks. A block starts with a big-endian word: a bit
//! for each of its up to 30 tokens from the top one down, and in the lowest two how it splits a
//! copy's word between the distance and the length. A token without its bit is a byte; one with it
//! is a big-endian half-word that copies 3 bytes or more from up to 16 KB back. The last block ends
//! with the data.

use anyhow::{Context, Result, ensure};

const TOKENS: usize = 30;

/// How many bits of a copy's word are the distance, for a block's split.
fn distance_bits(split: usize) -> usize {
    14 - split
}

fn longest(split: usize) -> usize {
    (1 << (16 - distance_bits(split))) + 2
}

/// What `packed` expands to, and how many bytes of it that takes.
///
/// # Errors
///
/// When the data ends early, or a copy starts before what there is.
pub fn expand(packed: &[u8]) -> Result<(Vec<u8>, usize)> {
    let size = u32::from_le_bytes(packed.get(..4).context("the packed data ends in its size")?.try_into()?) as usize;
    let mut at = 4;
    let mut out = Vec::new();
    while out.len() < size {
        let head = packed.get(at..at + 4).with_context(|| format!("the packed data ends in the block at {at:#x}"))?;
        let head = u32::from_be_bytes(head.try_into()?);
        at += 4;
        let bits = distance_bits(head as usize & 3);
        for token in 0..TOKENS {
            if out.len() >= size {
                break;
            }
            let byte = |at: usize| packed.get(at).copied().with_context(|| format!("the packed data ends at {at:#x}"));
            if head << token >> 31 == 0 {
                out.push(byte(at)?);
                at += 1;
                continue;
            }
            let word = usize::from(u16::from_be_bytes([byte(at)?, byte(at + 1)?]));
            at += 2;
            let distance = (word & ((1 << bits) - 1)) + 1;
            ensure!(distance <= out.len(), "the copy at {:#x} starts before the data", at - 2);
            for _ in 0..(word >> bits) + 3 {
                out.push(out[out.len() - distance]);
            }
        }
    }
    ensure!(out.len() == size, "the packed data expands to {:#x} bytes, not {size:#x}", out.len());
    Ok((out, at))
}

/// The longest copies at every place: for each split, the length and the distance.
fn copies(data: &[u8]) -> Vec<[(u8, u16); 4]> {
    let mut last = vec![usize::MAX; 1 << 16];
    let mut before = vec![usize::MAX; data.len()];
    let mut found = vec![[(0, 0); 4]; data.len()];
    for at in 0..data.len().saturating_sub(2) {
        let hash = (usize::from(data[at]) | usize::from(data[at + 1]) << 8) ^ usize::from(data[at + 2]) << 5;
        let mut from = last[hash];
        last[hash] = at;
        before[at] = from;
        let most = (data.len() - at).min(longest(3));
        let mut best = 2;
        while from != usize::MAX && at - from <= 1 << distance_bits(0) && best < most {
            let length = (0..most).take_while(|n| data[from + n] == data[at + n]).count();
            if length > best {
                best = length;
                let distance = at - from;
                for (split, slot) in found[at].iter_mut().enumerate() {
                    if distance <= 1 << distance_bits(split) {
                        *slot = (length.min(longest(split)) as u8, (distance - 1) as u16);
                    }
                }
            }
            from = before[from];
        }
    }
    found
}

/// `data` packed into as few bytes as the format has for it.
#[must_use]
pub fn compress(data: &[u8]) -> Vec<u8> {
    let copies = copies(data);
    // From the end: the fewest bytes for the rest of the data with `left` tokens to go in a block
    // of a split, and the token to take, a copy's length or 1.
    let width = longest(3) + 1;
    let mut cost = vec![[[0u32; TOKENS + 1]; 4]; width];
    let mut take = vec![[[0u8; TOKENS + 1]; 4]; data.len()];
    let mut splits = vec![0u8; data.len()];
    for at in (0..data.len()).rev() {
        let mut here = [[u32::MAX; TOKENS + 1]; 4];
        for split in 0..4 {
            let most = usize::from(copies[at][split].0);
            for left in 1..=TOKENS {
                let rest = |by: usize| if at + by == data.len() { 0 } else { cost[(at + by) % width][split][left - 1] };
                let mut best = (rest(1) + 1, 1);
                for length in 3..=most {
                    best = best.min((rest(length) + 2, length as u8));
                }
                (here[split][left], take[at][split][left]) = best;
            }
        }
        let split = (0..4).min_by_key(|s| here[*s][TOKENS]).unwrap_or(0);
        splits[at] = split as u8;
        // With no token left the next block starts.
        for other in &mut here {
            other[0] = 0;
        }
        let fresh = here[split][TOKENS] + 4;
        for other in &mut here {
            other[0] = fresh;
        }
        cost[at % width] = here;
    }

    let mut out = (data.len() as u32).to_le_bytes().to_vec();
    let mut at = 0;
    while at < data.len() {
        let split = usize::from(splits[at]);
        let mut head = split as u32;
        let mut tokens = Vec::new();
        for token in 0..TOKENS {
            if at == data.len() {
                break;
            }
            let length = usize::from(take[at][split][TOKENS - token]);
            if length == 1 {
                tokens.push(data[at]);
            } else {
                head |= 1 << (31 - token);
                let word = (length - 3) << distance_bits(split) | usize::from(copies[at][split].1);
                tokens.extend((word as u16).to_be_bytes());
            }
            at += length;
        }
        out.extend(head.to_be_bytes());
        out.extend(tokens);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_packed_expands_to_itself() {
        let mut state = 1u32;
        let mut noise = || {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (state >> 16) as u8
        };
        let mut mixed: Vec<u8> = (0..3000).map(|_| noise() & 7).collect();
        mixed.extend(std::iter::repeat_n(0, 40_000));
        mixed.extend((0..3000).map(|_| noise()));
        mixed.extend_from_within(100..2000);
        for data in [&[][..], &[1], &[1, 2, 3], &[5; 35], &mixed] {
            let packed = compress(data);
            let (back, used) = expand(&packed).unwrap();
            assert_eq!(back, data);
            assert_eq!(used, packed.len());
        }
        assert!(compress(&mixed).len() < mixed.len() / 4);
    }

    /// One block by hand: three bytes, then six from three back, by the split with the longest distance.
    #[test]
    fn a_block_is_read_as_the_boot_rom_does() {
        let packed = [9, 0, 0, 0, 0x10, 0, 0, 0, b'a', b'b', b'c', 0xc0, 2];
        assert_eq!(expand(&packed).unwrap(), (b"abcabcabc".to_vec(), 13));
        assert_eq!(compress(b"abcabcabc"), packed);
        assert!(expand(&packed[..12]).is_err());
        let before = [9, 0, 0, 0, 0x10, 0, 0, 0, b'a', b'b', b'c', 0xc0, 3];
        assert!(expand(&before).is_err());
    }
}
