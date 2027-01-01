//! The storage devices as the kernel lists them: the flash the system software is on, the hard
//! disk, and the disc drive, each with its regions. A program asks what there is and how large;
//! what is on them it reads through the file systems, so a device opened here reads as zeros.

use super::kernel::errors::{EFAULT, EINVAL, ENOENT, ESRCH};
use super::kernel::{Kernel, failed};

/// The kinds of device, which a device's number holds beside its region.
const FLASH: u64 = 0x0100_0000_0000_0001;
const SECOND_FLASH: u64 = 0x0100_0000_0000_0003;
const SMALL_FLASH: u64 = 0x0100_0000_0000_0004;
const DISC: u64 = 0x0101_0000_0000_0006;
const DISK: u64 = 0x0101_0000_0000_0007;
const PLUGGED: u64 = 0x0103_0000_0000_000a;

/// The sectors of each region of the flash, the small flash and the hard disk.
const FLASH_REGIONS: [u64; 7] = [0x8_0000, 0x75f8, 0x6_3e00, 0x8000, 0x400, 0x2000, 0x200];
const SMALL_REGIONS: [u64; 4] = [0x8000, 0x77f8, 0x100, 0x400];
const DISK_REGIONS: [u64; 3] = [0x2540_0000, 0x2500_0000, 0x40_0000];

/// The size in bytes of the hard disk's region that holds the console's files.
pub(super) const DISK_SIZE: u64 = DISK_REGIONS[1] * 0x200;

/// Where the file system's own description of itself is in that region, and how long it is.
const DESCRIBED: u64 = 0x1_0000;
const DESCRIPTION: usize = 0x1000;

/// The file system's description of itself: its blocks and their pieces, its groups, and that it
/// was left clean. The files are a folder of the host's, so nothing else of it is here.
fn description() -> Vec<u8> {
    let mut all = vec![0u8; DESCRIPTION];
    let (block, piece, pieces) = (0x4000u32, 0x1000u32, 4u32);
    let (group, nodes) = (0x1_0000u32, 0x8000u32);
    let size = DISK_SIZE / u64::from(piece);
    let groups = size.div_ceil(u64::from(group)) as u32;
    let data = 28 + nodes / (block / 256 / pieces);
    let words: [(usize, u32); 26] = [
        (8, 20),
        (12, 24),
        (16, 28),
        (20, data),
        (44, groups),
        (48, block),
        (52, piece),
        (56, pieces),
        (60, 8),
        (72, !(block - 1)),
        (76, !(piece - 1)),
        (80, 14),
        (84, 12),
        (88, 8),
        (92, 2048),
        (96, 2),
        (100, 3),
        (104, DESCRIPTION as u32),
        (116, block / 8),
        (120, block / 256),
        (156, (groups * 16).next_multiple_of(piece)),
        (160, block),
        (184, nodes),
        (188, group),
        (860, block),
        (1320, 120),
    ];
    for (at, word) in words {
        all[at..at + 4].copy_from_slice(&word.to_be_bytes());
    }
    // Not changed since it was last written, and left clean.
    all[209] = 1;
    let longs: [(usize, u64); 5] =
        [(1000, DESCRIBED), (1080, size), (1088, size - u64::from(data) * u64::from(groups)), (1096, u64::from(data)), (1328, 1 << 50)];
    for (at, long) in longs {
        all[at..at + 8].copy_from_slice(&long.to_be_bytes());
    }
    all[1324..1328].copy_from_slice(&2u32.to_be_bytes());
    // What is changed on it is written in an order that keeps it whole, which the check of it
    // asks for before it takes the word that it is clean.
    all[1312..1316].copy_from_slice(&2u32.to_be_bytes());
    all[1372..1376].copy_from_slice(&0x1954_0119u32.to_be_bytes());
    all
}

/// A sector of the hard disk's region for files, as it is before anything is written to it.
pub(super) fn disk_sector(sector: u64) -> Vec<u8> {
    let at = sector * 0x200;
    // Each group of the file system keeps a copy of the description, twenty pieces in.
    let (group, copy) = (0x1_0000 * 0x1000, 20 * 0x1000);
    let within = at % group;
    let from = if (DESCRIBED..DESCRIBED + DESCRIPTION as u64).contains(&at) {
        at - DESCRIBED
    } else if (copy..copy + DESCRIPTION as u64).contains(&within) {
        within - copy
    } else {
        return vec![0; 0x200];
    };
    description()[from as usize..from as usize + 0x200].to_vec()
}

/// Every device there is, in the order they are reported.
fn devices() -> Vec<u64> {
    let regions = |kind: u64, count: u64| (0..count).map(move |region| kind | region << 32);
    std::iter::once(PLUGGED)
        .chain(regions(FLASH, 7))
        .chain(regions(DISK, 3))
        .chain([DISC])
        .chain(regions(SMALL_FLASH, 4))
        .chain([SECOND_FLASH])
        .collect()
}

impl Kernel {
    /// The storage calls, 600 to 621.
    pub(super) fn storage_call(&mut self, number: u64, a: &[u64; 8]) -> u64 {
        match number {
            600 => {
                if a[0] == 0 {
                    return failed(ENOENT);
                }
                self.serial += 1;
                self.storage.push(0x4500_0000 | self.serial);
                if self.memory.set_u32(a[2] as u32, 0x4500_0000 | self.serial).is_none() {
                    return failed(EFAULT);
                }
            }
            601 => self.storage.retain(|open| u64::from(*open) != a[0]),
            602 | 603 => {
                if !self.storage.iter().any(|open| u64::from(*open) == a[0]) {
                    return failed(ESRCH);
                }
                if number == 602 && !self.memory.write(a[4] as u32, &vec![0; (a[3] as usize).min(0x800) * 0x200]) {
                    return failed(EFAULT);
                }
                if self.memory.set_u32(a[5] as u32, a[3] as u32).is_none() {
                    return failed(EFAULT);
                }
            }
            // What a device is: a name, how many sectors of what size, and what it can do.
            609 => {
                let (kind, region) = (a[0] & 0x0fff_ff00_ffff_ffff, (a[0] >> 32 & 0xff) as usize);
                let (sectors, size, writable) = match kind {
                    FLASH => (FLASH_REGIONS.get(region).copied(), 0x200, 1),
                    SMALL_FLASH => (SMALL_REGIONS.get(region).copied(), 0x200, 0),
                    DISK => (DISK_REGIONS.get(region).copied(), 0x200, 1),
                    DISC => ((region == 0).then_some(0), 0x800, 0),
                    PLUGGED => ((region == 0).then_some(0), 0x200, 0),
                    SECOND_FLASH => ((region == 0).then_some(0x7fff_ffff), 0x800, 0),
                    _ => (Some(0), 0, 0),
                };
                let at = a[1] as u32;
                if !self.memory.write(at, &[0; 0x40]) {
                    return failed(EFAULT);
                }
                let Some(sectors) = sectors else { return (-5i64) as u64 };
                if size != 0 {
                    self.memory.write(at, b"unnamed");
                    self.memory.set_u64(at + 0x28, sectors);
                    self.memory.set_u32(at + 0x30, size);
                    self.memory.set_u32(at + 0x34, 1);
                    self.memory.write(at + 0x38, &[0, writable, 1, 0, 0, 0, 0, 1]);
                }
            }
            610 => {
                if self.memory.set_u32(a[0] as u32, 6).is_none() || self.memory.set_u32(a[1] as u32, devices().len() as u32).is_none() {
                    return failed(EFAULT);
                }
            }
            611 => {
                let (all, start, count) = (devices(), a[1] as usize, a[2] as usize);
                if count == 0 || start >= all.len() || count > all.len() - start {
                    return failed(EINVAL);
                }
                for (n, device) in all[start..start + count].iter().enumerate() {
                    if self.memory.set_u64(a[3] as u32 + n as u32 * 8, *device).is_none() {
                        return failed(EFAULT);
                    }
                }
            }
            // The queue told when a command given to be done later is done: at once, here.
            605 => self.storage_queue = Some(a[2] as u32),
            619 => {
                if let Some(queue) = self.storage_queue {
                    self.queue_send(queue, [0, a[6], a[6], a[6]]);
                }
            }
            // Commands to a device, its regions and who may use them, and the events of a disc
            // put in or taken out, which never come: all taken.
            _ => {}
        }
        0
    }
}
