//! The PSP's flash: the chip behind the memory stick's and the disc's drivers that the firmware
//! itself is on, its controller, and the image of one with a firmware's files.
//!
//! The chip has 2048 blocks of 32 pages, or the second model's twice as many, a page 512 bytes and 16
//! spare ones. The first 64 blocks are outside the disk, and the fifth of them names those the start-up
//! program is in, none here; after them come segments of 496 blocks that hold
//! 480 logical ones each, wherever in the segment they are: a block's spare bytes say which it is. On that
//! disk is a chain of partitions, each a FAT volume: `flash0` with the system, `flash1` with the
//! settings, and two more.

const PAGE: usize = 512;
const SPARE: usize = 16;
const PAGES: usize = 32;
/// The blocks before the disk, the segments' size and the logical blocks in one.
const BEFORE: usize = 64;
const SEGMENT: usize = 496;
const LOGICAL: usize = 480;
/// The block that has the numbers of the ones with the start-up program, up to a zero.
const START_UP: usize = 4;
/// What a disk's block has in its spare bytes beside its number.
const MARK: [u8; 4] = [0x38, 0x4a, 0xc6, 0x6d];

/// The block that says what console this is: an index of two pages, which has the number of the leaf in
/// each page of the block and the ones after, then the leaves.
const LEAVES: usize = 48;
const LEAVES_MARK: [u8; 4] = [0x73, 1, 1, 1];
/// What the index has for a page of its own, and for one with no leaf.
const INDEX: u16 = 0xfff5;
const NO_LEAF: u16 = 0xffff;
/// The certificate of the console's kind, kept twice, and where in the leaf it is.
const KIND: [u16; 2] = [0x100, 0x120];
const KIND_AT: usize = 0x38;
/// How the certificate starts, high bytes first: the maker, the region (America) and the model.
const KIND_IS: [u8; 9] = [0, 0, 0, 1, 0, 4, 0, 1, 0];

/// The sectors in a cluster of any partition.
const CLUSTER: u32 = 32;

/// A kind of chip: its blocks, what it answers for its maker and kind, and the sectors of the first
/// partition on it.
struct Chip {
    blocks: usize,
    id: [u8; 2],
    system: u32,
}

/// The first model's chip, and the later ones', which is taken for what does not fit on that.
const CHIPS: [Chip; 2] =
    [Chip { blocks: 2048, id: [0xec, 0x75], system: 0xbfe0 }, Chip { blocks: 4096, id: [0xec, 0x76], system: 0x1_afe0 }];

/// The sectors of the partitions after the first.
const AFTER: [u32; 3] = [0x1fe0, 0x07e0, 0x02e0];
/// The sectors of each of the last two where the system needs their room.
const LEAST: u32 = 0xe0;
/// The bytes of a block with its spare ones.
const BLOCK: usize = PAGES * (PAGE + SPARE);

impl Chip {
    /// The blocks of the disk on it.
    fn logical(&self) -> usize {
        LOGICAL * ((self.blocks - BEFORE) / SEGMENT)
    }

    /// The partitions it may have: the console's own, and then with all the room for the system
    /// that the disk has left and the last two partitions can do without. The firmware reads the
    /// sizes from the disk, and how much of a chip it takes for the disk is the model's, not the
    /// chip's: a system larger than the console's own is to fit on the same chip.
    fn layouts(&self) -> [[u32; 4]; 2] {
        let most = (self.logical() * PAGES) as u32 - 5 * 0x20 - AFTER[0] - 2 * LEAST;
        [[self.system, AFTER[0], AFTER[1], AFTER[2]], [most, AFTER[0], LEAST, LEAST]]
    }
}

/// The blocks of the disk that the second partition is in, which has the settings, after a first of
/// `system` sectors.
fn settings(system: u32) -> std::ops::Range<usize> {
    let start = (system as usize + 0x40) / PAGES;
    start..start + (AFTER[0] as usize + 0x20) / PAGES
}

/// Where a block of the disk is on a new chip.
fn physical(logical: usize) -> usize {
    BEFORE + logical / LOGICAL * SEGMENT + logical % LOGICAL
}

/// The code the controller keeps of a run of bytes whose bits a power of two counts: for each bit
/// of a bit's number the parity of the bits that have it clear, then of those that have it set.
fn code(bytes: &[u8]) -> u32 {
    let numbers = bytes.len().trailing_zeros() + 3;
    let mut out = 0;
    for (n, byte) in bytes.iter().enumerate() {
        for bit in (0..8).filter(|bit| byte >> bit & 1 != 0) {
            let number = 8 * n as u32 + bit;
            for k in 0..numbers {
                out ^= 1 << (2 * k + (number >> k & 1));
            }
        }
    }
    out
}

/// The code of a block's number and mark in a page's spare bytes, for which the drivers have an order
/// of their own: a bit for each half that the bit number's digits are clear in, then for each other.
fn spare_code(bytes: &[u8]) -> u16 {
    let mut out = 0;
    for number in (0..64).filter(|number| bytes[number / 8] >> (number % 8) & 1 != 0) {
        for k in 0..6 {
            out ^= 1 << (k + 6 * (number >> k & 1));
        }
    }
    out | 0xf000
}

/// What the keys of the first block of a scrambled partition are made from, in every revision.
const FIRST: u32 = 0xc453_6de6;
/// The key of the other blocks of the first and third partitions, which revisions have their own of.
const OTHERS: [u32; 2] = [0x9232_ca96, 0x556d_81fe];

/// How a revision's drivers expect the flash, by its start-up program, which has them too: the key of
/// [`OTHERS`], or nothing for the first revisions, whose flash is plain.
pub fn scrambling(stage: &[u8]) -> Result<Option<u32>, String> {
    // The upper half of a constant, as `lui` loads it into any register.
    let loads =
        |value: u32| stage.chunks_exact(4).any(|word| u16::from_le_bytes([word[0], word[1]]) == (value >> 16) as u16 && word[3] == 0x3c);
    if !loads(FIRST) {
        return Ok(None);
    }
    OTHERS.into_iter().find(|key| loads(*key)).map(Some).ok_or_else(|| "the start-up program has a flash key that is not known".to_owned())
}

/// The keys a partition's pages are scrambled with, its first block's and the others', on a console
/// whose fuses are all clear, as this one's are: the drivers mix a console's own number in. The
/// second partition is plain.
fn keys(partition: usize, others: u32) -> Option<[u32; 2]> {
    let first = FIRST.rotate_left(partition as u32);
    match partition {
        0 | 2 => Some([first, others]),
        3 => Some([first, 0x3c22_812a]),
        _ => None,
    }
}

/// A page as the later firmware's drivers keep it at `number`, counted from the chip's start: the
/// sixteens of bytes turned round by a number the key and the page give, and a running sum of
/// what was before added to each word.
fn scrambled(page: &[u8], number: u32, key: u32) -> [u8; PAGE] {
    let mut out = [0; PAGE];
    let step = key.rotate_right(21);
    let mut sum = number.rotate_right(17) ^ step.wrapping_mul(7);
    let first = ((number ^ step) & 31) as usize;
    for (n, four) in page.chunks_exact(16).enumerate() {
        let to = &mut out[(first + n) % 32 * 16..][..16];
        for (k, word) in four.chunks_exact(4).enumerate() {
            let word = u32::from_le_bytes(word.try_into().unwrap());
            to[4 * k..4 * k + 4].copy_from_slice(&word.wrapping_add(sum).to_le_bytes());
            sum = match k {
                1 => sum ^ word,
                2 => sum.wrapping_sub(word),
                _ => sum.wrapping_add(word),
            };
        }
        sum = sum.wrapping_add(step).reverse_bits();
    }
    out
}

pub struct Nand {
    chip: &'static Chip,
    /// The sectors of the first partition.
    system: u32,
    /// Every page with its spare bytes after it.
    cells: Vec<u8>,
    /// The controller's buffer for a page and its spare bytes.
    pub page: [u8; PAGE],
    pub spare: [u8; SPARE],
    control: u32,
    protected: bool,
    command: u32,
    address: u32,
    /// How far the reads of the data register got.
    taken: usize,
    transfer: u32,
    /// The transfers done and not acknowledged, and the ones that ask for no interrupt.
    done: u32,
    masked: u32,
    /// Pages read and written, for a report.
    pub reads: u64,
    pub writes: u64,
}

impl Nand {
    /// A chip with a disk on it that holds these files: a partition, a path in it, and the bytes.
    /// `scramble` is what [`scrambling`] gives for the firmware.
    pub fn new(files: &[(usize, String, Vec<u8>)], scramble: Option<u32>) -> Result<Self, String> {
        let mut tried = CHIPS.iter().flat_map(|chip| chip.layouts().map(|partitions| Self::on(chip, partitions, files, scramble)));
        let first = tried.next().expect("a chip");
        first.or_else(|error| tried.find_map(Result::ok).ok_or(error))
    }

    fn on(chip: &'static Chip, partitions: [u32; 4], files: &[(usize, String, Vec<u8>)], scramble: Option<u32>) -> Result<Self, String> {
        let logical = chip.logical();
        let mut disk = vec![0; logical * PAGES * PAGE];
        let mut start = 0x20;
        // The key of each block of the disk; the partitions' tables have blocks of their own.
        let mut locks = vec![None; logical];
        put_table(&mut disk, 0, &[(5, 0x20, (logical * PAGES) as u32 - 0x20)]);
        for (n, sectors) in partitions.iter().enumerate() {
            let mut table = vec![(1, 0x20, *sectors)];
            if let Some(next) = partitions.get(n + 1) {
                table.push((5, start + 0x20 + sectors - 0x20, next + 0x20));
            }
            put_table(&mut disk, start as usize, &table);
            let from = (start + 0x20) as usize * PAGE;
            let files = files.iter().filter(|file| file.0 == n).map(|(_, path, bytes)| (path.as_str(), bytes.as_slice()));
            let volume = &mut disk[from..from + *sectors as usize * PAGE];
            crate::fat::format(volume, start + 0x20, CLUSTER, files).map_err(|error| format!("flash{n}: {error}"))?;
            if let Some([first, others]) = scramble.and_then(|others| keys(n, others)) {
                let block = (start + 0x20) as usize / PAGES;
                locks[block..(start + 0x20 + sectors) as usize / PAGES].fill(Some(others));
                locks[block] = Some(first);
            }
            start += 0x20 + sectors;
        }
        let mut cells = vec![0xff; chip.blocks * BLOCK];
        let mut put = |number: usize, block: usize, mark: [u8; 4], page: &[u8]| {
            let at = number * (PAGE + SPARE);
            cells[at..at + PAGE].copy_from_slice(page);
            let spare = &mut cells[at + PAGE..at + PAGE + SPARE];
            spare[..4].copy_from_slice(&code(page).to_le_bytes());
            spare[4..6].copy_from_slice(&[0, 0xff]);
            spare[6..8].copy_from_slice(&(block as u16).to_be_bytes());
            spare[8..12].copy_from_slice(&mark);
            let check = spare_code(&spare[4..12]);
            spare[12..14].copy_from_slice(&check.to_le_bytes());
        };
        for page in 0..PAGES {
            put(START_UP * PAGES + page, 0, MARK, &[0; PAGE]);
        }
        // These pages have their mark where a disk's have the block's number.
        let number = usize::from(u16::from_be_bytes([LEAVES_MARK[0], LEAVES_MARK[1]]));
        let rest = [LEAVES_MARK[2], LEAVES_MARK[3], 0xff, 0xff];
        let mut index = [NO_LEAF; PAGE];
        index[..2].fill(INDEX);
        for (n, leaf) in KIND.into_iter().enumerate() {
            index[2 + n] = leaf;
            let mut page = [0; PAGE];
            page[KIND_AT..KIND_AT + KIND_IS.len()].copy_from_slice(&KIND_IS);
            put(LEAVES * PAGES + 2 + n, number, rest, &page);
        }
        let index: Vec<u8> = index.iter().flat_map(|leaf| leaf.to_le_bytes()).collect();
        for (n, page) in index.chunks(PAGE).enumerate() {
            put(LEAVES * PAGES + n, number, rest, page);
        }
        for (logical, block) in disk.chunks(PAGES * PAGE).enumerate() {
            for (n, page) in block.chunks(PAGE).enumerate() {
                let number = physical(logical) * PAGES + n;
                let turned = locks[logical].map(|key| scrambled(page, number as u32, key));
                put(number, logical, MARK, turned.as_ref().map_or(page, |page| page.as_slice()));
            }
        }
        Ok(Self {
            chip,
            system: partitions[0],
            cells,
            page: [0; PAGE],
            spare: [0; SPARE],
            control: 0,
            protected: true,
            command: 0,
            address: 0,
            taken: 0,
            transfer: 0,
            done: 0,
            masked: 3,
            reads: 0,
            writes: 0,
        })
    }

    /// Everything on the chip, spare bytes and all, to keep from one run to the next.
    pub fn image(&self) -> &[u8] {
        &self.cells
    }

    /// Takes the settings of what [`Nand::image`] gave, on either chip, or says that it is no such
    /// image. The system stays the one this flash was made with, which may be another by now.
    #[must_use]
    pub fn restore(&mut self, image: &[u8]) -> bool {
        if !CHIPS.iter().any(|chip| chip.blocks * BLOCK == image.len()) {
            return false;
        }
        let numbers = |block: &[u8]| -> Option<usize> {
            let spare = &block[PAGE..PAGE + SPARE];
            (spare[8..12] == MARK).then(|| usize::from(u16::from_be_bytes([spare[6], spare[7]])))
        };
        // The drivers write a block anew somewhere else in its segment.
        let mut kept = std::collections::HashMap::new();
        for (n, block) in image.chunks_exact(BLOCK).enumerate().skip(BEFORE) {
            if let Some(logical) = numbers(block)
                && (n - BEFORE) / SEGMENT == logical / LOGICAL
            {
                kept.insert(logical, block);
            }
        }
        // How large its first partition was is in that partition's table, the disk's second block.
        let size = |block: &&[u8]| u32::from_le_bytes(block[0x1be + 12..][..4].try_into().unwrap());
        let Some(had) = kept.get(&1).map(size).filter(|had| *had < (self.chip.logical() * PAGES) as u32) else { return false };
        for (old, new) in settings(had).zip(settings(self.system)) {
            let Some(block) = kept.get(&old) else { continue };
            let to = &mut self.cells[physical(new) * BLOCK..][..BLOCK];
            to.copy_from_slice(block);
            if old != new {
                for page in to.chunks_exact_mut(PAGE + SPARE) {
                    let spare = &mut page[PAGE..];
                    spare[6..8].copy_from_slice(&(new as u16).to_be_bytes());
                    let check = spare_code(&spare[4..12]);
                    spare[12..14].copy_from_slice(&check.to_le_bytes());
                }
            }
        }
        true
    }

    /// Whether the controller asks for an interrupt.
    pub fn line(&self) -> bool {
        self.done & !self.masked != 0
    }

    fn at(&self, address: u32) -> usize {
        (address as usize >> 10) % (self.chip.blocks * PAGES) * (PAGE + SPARE)
    }

    pub fn load(&mut self, at: u32) -> u32 {
        match at {
            0x00 => self.control,
            // Always ready; the write protection is off when its bit is set.
            0x04 => 1 | u32::from(!self.protected) << 7,
            0x0c => self.address,
            0x20 => self.address,
            0x24 => self.transfer & !1,
            0x38 => self.done | (!self.masked & 3) << 8,
            0x300 => {
                let taken = self.taken;
                match self.command {
                    0x70 => 0xc0 | u32::from(!self.protected) << 7,
                    0x90 => {
                        self.taken += 1;
                        u32::from(self.chip.id[taken & 1])
                    }
                    0x50 => {
                        self.taken += 4;
                        // Past a page's spare bytes come the next page's.
                        let at = self.at(self.address) + taken / SPARE * (PAGE + SPARE) + PAGE + taken % SPARE;
                        self.cells.get(at..at + 4).map_or(u32::MAX, |four| u32::from_le_bytes(four.try_into().unwrap()))
                    }
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32) {
        match at {
            0x00 => self.control = value,
            0x04 => self.protected = value & 0x80 == 0,
            0x08 => {
                self.taken = 0;
                if value == 0xd0 && self.command == 0x60 && !self.protected {
                    let block = self.at(self.address) / BLOCK * BLOCK;
                    self.cells[block..block + BLOCK].fill(0xff);
                }
                self.command = value;
            }
            0x0c | 0x20 => self.address = value,
            0x24 => {
                self.transfer = value;
                if value & 1 != 0 {
                    self.transfer_page(value);
                    self.done |= 1;
                }
            }
            0x38 => {
                self.done &= !(value & 3);
                self.masked = value >> 8 & 3;
            }
            _ => {}
        }
    }

    fn transfer_page(&mut self, how: u32) {
        let at = self.at(self.address);
        let (page, spare) = self.cells[at..at + PAGE + SPARE].split_at_mut(PAGE);
        if how & 2 == 0 {
            self.reads += 1;
            if how & 0x100 != 0 {
                self.page.copy_from_slice(page);
            }
            if how & 0x200 != 0 {
                self.spare.copy_from_slice(spare);
            }
            return;
        }
        self.writes += 1;
        if self.protected {
            return;
        }
        if how & 0x100 != 0 {
            // A cell is only ever cleared; an erased block's are all set.
            page.iter_mut().zip(self.page).for_each(|(cell, byte)| *cell &= byte);
        }
        if how & 0x200 != 0 {
            let mut bytes = self.spare;
            if self.control & 0x2_0000 != 0 {
                bytes[..4].copy_from_slice(&code(&self.page).to_le_bytes());
            }
            spare.iter_mut().zip(bytes).for_each(|(cell, byte)| *cell &= byte);
        }
    }
}

/// Writes a partition table: each entry's kind, its first sector from the table's, and its size.
fn put_table(disk: &mut [u8], sector: usize, entries: &[(u8, u32, u32)]) {
    let table = &mut disk[sector * PAGE..][..PAGE];
    for (n, (kind, start, sectors)) in entries.iter().enumerate() {
        let entry = &mut table[0x1be + 16 * n..][..16];
        entry[4] = *kind;
        entry[8..12].copy_from_slice(&start.to_le_bytes());
        entry[12..].copy_from_slice(&sectors.to_le_bytes());
    }
    table[0x1fe..].copy_from_slice(&[0x55, 0xaa]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_read_with_its_block_number() {
        let mut nand = Nand::new(&[(0, "kd/a.txt".to_owned(), b"hello".to_vec())], None).unwrap();
        // The first page of the second logical block.
        nand.store(0x20, ((BEFORE + 1) * PAGES << 10) as u32);
        nand.store(0x24, 0x301);
        assert_eq!((nand.load(0x38) & 3, &nand.spare[6..12]), (1, &[0, 1, 0x38, 0x4a, 0xc6, 0x6d][..]));
        // The first partition's volume starts there, two sectors on from its table.
        nand.store(0x20, (BEFORE * PAGES << 10) as u32);
        nand.store(0x24, 0x301);
        assert_eq!((nand.page[0x1c2], &nand.page[0x1fe..]), (5, &[0x55, 0xaa][..]));
    }

    #[test]
    fn a_scrambled_page_is_read_back_by_the_drivers_sum() {
        let page: Vec<u8> = (0..PAGE).map(|n| (n * 7 + n / 256) as u8).collect();
        let (number, key) = (0x1234, 0x556d_81fe_u32);
        let kept = scrambled(&page, number, key);
        assert_ne!(kept[..], page[..]);
        // As the driver does it: from the sixteen the page starts at, each word less the sum so far.
        let step = key.rotate_right(21);
        let mut sum = number.rotate_right(17) ^ ((step << 3).wrapping_sub(step));
        let mut at = ((number ^ step) & 31) as usize * 16;
        let mut out = Vec::new();
        for _ in 0..32 {
            let mut next = || {
                let word = u32::from_le_bytes(kept[at..at + 4].try_into().unwrap());
                at = (at + 4) % PAGE;
                word
            };
            let a = next().wrapping_sub(sum);
            sum = sum.wrapping_add(a);
            let b = next().wrapping_sub(sum);
            sum ^= b;
            let c = next().wrapping_sub(sum);
            sum = sum.wrapping_sub(c);
            let d = next().wrapping_sub(sum);
            sum = sum.wrapping_add(d).wrapping_add(step).reverse_bits();
            out.extend([a, b, c, d].iter().flat_map(|word| word.to_le_bytes()));
        }
        assert_eq!(out, page);
    }

    #[test]
    fn a_start_up_program_says_how_its_flash_is() {
        // lui t6,0xc453; ori t0,t6,0x6de6, and the second key's upper half.
        let first = [0x3c0e_c453u32, 0x35c8_6de6];
        let stage = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<_>>();
        assert_eq!(scrambling(&stage(&[0x3c04_556d])), Ok(None));
        assert_eq!(scrambling(&stage(&[first[0], first[1], 0x3c04_556d])), Ok(Some(0x556d_81fe)));
        assert!(scrambling(&stage(&first)).is_err());
    }

    #[test]
    fn the_index_says_where_the_consoles_kind_is() {
        let mut nand = Nand::new(&[], None).unwrap();
        let mut read = |page: usize| {
            nand.store(0x20, ((LEAVES * PAGES + page) << 10) as u32);
            nand.store(0x24, 0x301);
            (nand.page, nand.spare)
        };
        let (index, spare) = read(0);
        assert_eq!(spare[5..10], [0xff, 0x73, 1, 1, 1]);
        let page = index.chunks_exact(2).position(|leaf| leaf == [0x00, 0x01]).unwrap();
        assert_eq!(read(page).0[KIND_AT + 2..][..6], [0, 1, 0, 4, 0, 1]);
    }

    #[test]
    fn files_too_many_for_the_chip_are_refused() {
        let of = |size: usize| Nand::new(&[(0, "a.bin".to_owned(), vec![1; size])], None).map(|nand| nand.cells.len());
        assert_eq!(of(20 << 20), Ok(2048 * BLOCK));
        // More than the console's own system, on the same chip, which is all a first model's firmware reads.
        assert_eq!(of(25 << 20), Ok(2048 * BLOCK));
        assert_eq!(of(40 << 20), Ok(4096 * BLOCK));
        assert!(of(60 << 20).is_err());
    }

    #[test]
    fn the_settings_are_kept_and_the_system_is_not() {
        let made = |system: usize, name: &str| {
            let files = [(0, "kd/a.bin".to_owned(), vec![system as u8; system]), (1, name.to_owned(), b"kept".to_vec())];
            Nand::new(&files, None).unwrap()
        };
        let mut old = made(1000, "set.txt");
        // The second partition's first block, written anew at the end of its segment.
        let (from, to) = (physical(settings(CHIPS[0].system).start), BEFORE + 4 * SEGMENT - 1);
        old.cells.copy_within(from * BLOCK..(from + 1) * BLOCK, to * BLOCK);
        old.cells[from * BLOCK..(from + 1) * BLOCK].fill(0xff);
        for system in [2001, (25 << 20) + 5, (30 << 20) + 7] {
            let mut new = made(system, "new.txt");
            assert!(new.restore(old.image()));
            let has = |name: &[u8]| new.cells.windows(name.len()).any(|bytes| bytes == name);
            assert!(has(b"SET     TXT") && !has(b"NEW     TXT"));
            assert!(has(&[system as u8; 64]), "the system is the new one");
        }
        assert!(!made(1, "a").restore(&[0; 100]));
    }

    #[test]
    fn a_larger_system_leaves_the_settings_their_room_on_the_disk() {
        for chip in &CHIPS {
            for partitions in chip.layouts() {
                let end: u32 = 0x20 + partitions.iter().map(|sectors| 0x20 + sectors).sum::<u32>();
                assert!(end as usize <= chip.logical() * PAGES, "{partitions:x?}");
                assert_eq!(partitions[1], AFTER[0]);
                assert!(partitions.iter().all(|sectors| (sectors + 0x20) as usize % PAGES == 0), "a partition starts a block");
            }
        }
        let [usual, most] = CHIPS[0].layouts();
        assert!(most[0] > usual[0]);
        // The settings a console with the usual system kept are the ones after a larger system.
        let files = |size: usize| [(0, "a.bin".to_owned(), vec![7; size]), (1, "set.txt".to_owned(), b"kept".to_vec())];
        let old = Nand::new(&files(1000), None).unwrap();
        let mut new = Nand::new(&[(0, "a.bin".to_owned(), vec![7; 25 << 20])], None).unwrap();
        assert_eq!((old.system, new.system, new.cells.len()), (usual[0], most[0], old.cells.len()));
        assert!(new.restore(old.image()));
        let at = physical(settings(new.system).start) * BLOCK;
        assert!(new.cells[at..at + (AFTER[0] as usize + 0x20) / PAGES * BLOCK].windows(11).any(|bytes| bytes == b"SET     TXT"));
    }

    #[test]
    fn the_code_of_a_block_is_the_drivers() {
        assert_eq!(spare_code(&[0, 0xff, 6, 3, 0x38, 0x4a, 0xc6, 0x6d]), 0xfd0b);
        assert_eq!(spare_code(&[0, 0xff, 6, 4, 0x38, 0x4a, 0xc6, 0x6d]), 0xfbef);
    }

    #[test]
    fn a_changed_bit_changes_half_the_code() {
        let mut bytes = [0u8; 8];
        bytes[3] = 0x10;
        assert_eq!(code(&bytes).count_ones(), 6);
    }
}
