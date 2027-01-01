//! The id of a function or a variable of a library: the first four bytes of the SHA-1 of its
//! name, as a little-endian word. Both are `const`, so an id is worked out where it is used and
//! no table of ids is kept.

/// The SHA-1 of `data`.
pub const fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0];
    // The message, a byte of 0x80, zeros up to eight short of a block, and the length in bits.
    let padded = (data.len() + 9).div_ceil(64) * 64;
    let bits = (data.len() as u64) * 8;
    let mut at = 0;
    while at < padded {
        let mut block = [0u8; 64];
        let mut n = 0;
        while n < 64 {
            let index = at + n;
            block[n] = if index < data.len() {
                data[index]
            } else if index == data.len() {
                0x80
            } else if index >= padded - 8 {
                (bits >> (8 * (padded - 1 - index))) as u8
            } else {
                0
            };
            n += 1;
        }
        state = compress(state, &block);
        at += 64;
    }
    let mut out = [0u8; 20];
    let mut n = 0;
    while n < 5 {
        let bytes = state[n].to_be_bytes();
        out[4 * n] = bytes[0];
        out[4 * n + 1] = bytes[1];
        out[4 * n + 2] = bytes[2];
        out[4 * n + 3] = bytes[3];
        n += 1;
    }
    out
}

/// One block into the state. The names are the standard's.
#[allow(clippy::many_single_char_names)]
const fn compress(state: [u32; 5], block: &[u8; 64]) -> [u32; 5] {
    let mut w = [0u32; 80];
    let mut n = 0;
    while n < 16 {
        w[n] = u32::from_be_bytes([block[4 * n], block[4 * n + 1], block[4 * n + 2], block[4 * n + 3]]);
        n += 1;
    }
    while n < 80 {
        w[n] = (w[n - 3] ^ w[n - 8] ^ w[n - 14] ^ w[n - 16]).rotate_left(1);
        n += 1;
    }
    let [mut a, mut b, mut c, mut d, mut e] = state;
    n = 0;
    while n < 80 {
        let (f, k) = match n / 20 {
            0 => ((b & c) | (!b & d), 0x5a82_7999),
            1 => (b ^ c ^ d, 0x6ed9_eba1),
            2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6_u32),
        };
        let next = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(w[n]);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = next;
        n += 1;
    }
    [state[0].wrapping_add(a), state[1].wrapping_add(b), state[2].wrapping_add(c), state[3].wrapping_add(d), state[4].wrapping_add(e)]
}

/// The id of the function or variable named `name`.
pub const fn nid(name: &str) -> u32 {
    let hash = sha1(name.as_bytes());
    u32::from_le_bytes([hash[0], hash[1], hash[2], hash[3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(hash: [u8; 20]) -> [u8; 40] {
        let mut out = [0; 40];
        for (n, byte) in hash.iter().enumerate() {
            out[2 * n] = b"0123456789abcdef"[usize::from(byte >> 4)];
            out[2 * n + 1] = b"0123456789abcdef"[usize::from(byte & 15)];
        }
        out
    }

    #[test]
    fn the_hash_gives_the_standard_vectors() {
        // FIPS 180's examples, and the empty message.
        assert_eq!(&hex(sha1(b"")), b"da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(&hex(sha1(b"abc")), b"a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(&hex(sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), b"84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(
            &hex(sha1(b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu")),
            b"a49b2446a02c645bf419f995b67091253a04a259"
        );
        assert_eq!(&hex(sha1(b"The quick brown fox jumps over the lazy dog")), b"2fd4e1c67a2d28fced849ee1bb76e7391b93eb12");
    }

    #[test]
    fn the_hash_is_right_at_every_length_around_a_block() {
        // 55 bytes are the most whose padding fits their block, 56 the fewest that need another,
        // 64 a whole block, 119 the most of two blocks. The hashes are another program's.
        let long = [b'a'; 1000];
        assert_eq!(&hex(sha1(&long[..55])), b"c1c8bbdc22796e28c0e15163d20899b65621d65a");
        assert_eq!(&hex(sha1(&long[..56])), b"c2db330f6083854c99d4b5bfb6e8f29f201be699");
        assert_eq!(&hex(sha1(&long[..64])), b"0098ba824b5c16427bd7a1122a5a442a25ec644d");
        assert_eq!(&hex(sha1(&long[..119])), b"ee971065aaa017e0632a8ca6c77bb3bf8b1dfc56");
        assert_eq!(&hex(sha1(&long)), b"291e9a6c66994949b57ba5e650361e98fc36b1ba");
    }

    #[test]
    fn an_id_is_the_first_four_bytes_little_endian() {
        const AT_BUILD: u32 = nid("sceIoWrite");
        // The two names every module exports, as the fixture program's export table has them.
        assert_eq!(nid("module_start"), 0xd632_acdb);
        assert_eq!(nid("module_info"), 0xf01d_73a7);
        assert_eq!(AT_BUILD, 0x42ec_03ac);
    }
}
