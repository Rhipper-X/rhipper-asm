//! A process's files: the paths of the console, which name devices, over folders of the host.
//! The system software's own device cannot be written; what the console writes to its other
//! devices is kept apart, and nothing of it is kept when there is nowhere to.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};

use super::kernel::errors::{EBADF, EEXIST, EFAULT, EINVAL, EIO, EISDIR, ENOENT, ENOTDIR, ENOTEMPTY, EROFS};
use super::kernel::{Kernel, failed};

/// How a file is opened: what for, and what is done if it is or is not there.
const ACCESS: u64 = 3;
const CREATE: u64 = 0o100;
const EXCLUSIVE: u64 = 0o200;
const TRUNCATE: u64 = 0o1000;
const APPEND: u64 = 0o2000;
/// What a file's mode says it is.
const FOLDER: u32 = 0o040_000;
const REGULAR: u32 = 0o100_000;

enum Open {
    File {
        file: std::fs::File,
        append: bool,
    },
    /// A folder's entries, each a name and whether it is a folder, and how many were read.
    Folder {
        entries: Vec<(String, bool)>,
        read: usize,
    },
    /// A device's region as it is, not the files on it: how far in it is read, and its size.
    Region {
        at: u64,
        size: u64,
    },
}

#[derive(Default)]
pub(super) struct Files {
    open: HashMap<u32, Open>,
    last: u32,
    /// What was written to the hard disk's region as it is, by the sector.
    written: HashMap<u64, Vec<u8>>,
}

/// The sectors of a region are this long.
const SECTOR: u64 = 0x200;
/// What a device's region says it is.
const DEVICE: u32 = 0o060_000;

/// What `stat` says of a file: its mode, its owner, its times, its size and its block's size.
fn status(of: &std::fs::Metadata, writable: bool) -> [u8; 52] {
    let mut out = [0; 52];
    let mode = if of.is_dir() { FOLDER | 0o700 } else { REGULAR | 0o600 } & if writable { !0 } else { !0o200 };
    out[..4].copy_from_slice(&mode.to_be_bytes());
    let seconds = |time: std::io::Result<std::time::SystemTime>| {
        time.ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |since| since.as_secs())
    };
    for (n, time) in [of.accessed(), of.modified(), of.created()].into_iter().enumerate() {
        out[12 + 8 * n..20 + 8 * n].copy_from_slice(&seconds(time).to_be_bytes());
    }
    out[36..44].copy_from_slice(&(if of.is_dir() { 4096 } else { of.len() }).to_be_bytes());
    out[44..52].copy_from_slice(&4096u64.to_be_bytes());
    out
}

/// The kernel's error for one of the host's.
fn error(of: &std::io::Error) -> u64 {
    failed(match of.kind() {
        std::io::ErrorKind::NotFound => ENOENT,
        std::io::ErrorKind::AlreadyExists => EEXIST,
        std::io::ErrorKind::PermissionDenied => EROFS,
        _ => EIO,
    })
}

impl Kernel {
    /// The text of a path the process gives.
    pub(super) fn path(&self, at: u64) -> Option<String> {
        self.memory.text(at as u32, 1056)
    }

    fn opened(&mut self, open: Open, at: u64) -> u64 {
        self.files.last += 1;
        let descriptor = self.files.last + 2;
        self.files.open.insert(descriptor, open);
        self.memory.set_u32(at as u32, descriptor);
        0
    }

    pub(super) fn file_open(&mut self, path: u64, flags: u64, descriptor: u64) -> u64 {
        let Some(path) = self.path(path) else { return failed(EFAULT) };
        // A region mounted as it is has no files: its path is the region.
        let name = path.trim_matches('/');
        if self.mounts.iter().any(|mount| mount[0] == name && mount[2] == "CELL_FS_SIMPLEFS") {
            return self.opened(Open::Region { at: 0, size: super::storage::DISK_SIZE }, descriptor);
        }
        let writes = flags & ACCESS != 0 || flags & (CREATE | TRUNCATE) != 0;
        let host = if writes { self.host_to_write(&path) } else { self.host(&path).map(|(host, _)| host) };
        let Some(host) = host else {
            return failed(if writes && self.host(&path).is_some() { EROFS } else { ENOENT });
        };
        if host.is_dir() {
            return failed(EISDIR);
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(flags & ACCESS != 1).write(flags & ACCESS != 0);
        if flags & CREATE != 0 {
            if host.parent().is_some_and(|parent| !parent.exists()) {
                return failed(ENOENT);
            }
            options.write(true).create(true).create_new(flags & EXCLUSIVE != 0);
        }
        if flags & TRUNCATE != 0 {
            options.write(true).truncate(true);
        }
        match options.open(&host) {
            Ok(file) => self.opened(Open::File { file, append: flags & APPEND != 0 }, descriptor),
            Err(problem) => error(&problem),
        }
    }

    pub(super) fn file_read(&mut self, descriptor: u64, to: u64, length: u64, read_at: u64) -> u64 {
        if let Some(Open::Region { at, size }) = self.files.open.get(&(descriptor as u32)) {
            let (from, length) = (*at, length.min(size.saturating_sub(*at)).min(1 << 24));
            let mut bytes = vec![0; length as usize];
            for sector in from / SECTOR..(from + length).div_ceil(SECTOR) {
                let whole = match self.files.written.get(&sector) {
                    Some(written) => written.clone(),
                    None => super::storage::disk_sector(sector),
                };
                let start = sector * SECTOR;
                let (first, last) = (from.max(start), (from + length).min(start + SECTOR));
                bytes[(first - from) as usize..(last - from) as usize]
                    .copy_from_slice(&whole[(first - start) as usize..(last - start) as usize]);
            }
            if !self.memory.write(to as u32, &bytes) {
                return failed(EFAULT);
            }
            if let Some(Open::Region { at, .. }) = self.files.open.get_mut(&(descriptor as u32)) {
                *at += length;
            }
            self.memory.set_u64(read_at as u32, length);
            return 0;
        }
        let Some(Open::File { file, .. }) = self.files.open.get_mut(&(descriptor as u32)) else { return failed(EBADF) };
        let mut bytes = vec![0; length.min(1 << 28) as usize];
        let mut done = 0;
        while done < bytes.len() {
            match file.read(&mut bytes[done..]) {
                Ok(0) => break,
                Ok(more) => done += more,
                Err(problem) => return error(&problem),
            }
        }
        if !self.memory.write(to as u32, &bytes[..done]) {
            return failed(EFAULT);
        }
        self.memory.set_u64(read_at as u32, done as u64);
        0
    }

    pub(super) fn file_write(&mut self, descriptor: u64, from: u64, length: u64, written_at: u64) -> u64 {
        let mut bytes = vec![0; length.min(1 << 28) as usize];
        if !self.memory.read(from as u32, &mut bytes) {
            return failed(EFAULT);
        }
        if let Some(Open::Region { at, .. }) = self.files.open.get_mut(&(descriptor as u32)) {
            let from = *at;
            *at += bytes.len() as u64;
            for sector in from / SECTOR..(from + bytes.len() as u64).div_ceil(SECTOR) {
                let start = sector * SECTOR;
                let (first, last) = (from.max(start), (from + bytes.len() as u64).min(start + SECTOR));
                let whole = self.files.written.entry(sector).or_insert_with(|| super::storage::disk_sector(sector));
                whole[(first - start) as usize..(last - start) as usize]
                    .copy_from_slice(&bytes[(first - from) as usize..(last - from) as usize]);
            }
            self.memory.set_u64(written_at as u32, bytes.len() as u64);
            return 0;
        }
        let Some(Open::File { file, append }) = self.files.open.get_mut(&(descriptor as u32)) else { return failed(EBADF) };
        if *append {
            let _ = file.seek(SeekFrom::End(0));
        }
        if let Err(problem) = file.write_all(&bytes) {
            return error(&problem);
        }
        self.memory.set_u64(written_at as u32, bytes.len() as u64);
        0
    }

    pub(super) fn file_seek(&mut self, descriptor: u64, offset: u64, whence: u64, position_at: u64) -> u64 {
        if let Some(Open::Region { at, size }) = self.files.open.get_mut(&(descriptor as u32)) {
            *at = match whence {
                0 => offset,
                1 => at.wrapping_add(offset),
                2 => size.wrapping_add(offset),
                _ => return failed(EINVAL),
            };
            let position = *at;
            self.memory.set_u64(position_at as u32, position);
            return 0;
        }
        let Some(Open::File { file, .. }) = self.files.open.get_mut(&(descriptor as u32)) else { return failed(EBADF) };
        let to = match whence {
            0 => SeekFrom::Start(offset),
            1 => SeekFrom::Current(offset as i64),
            2 => SeekFrom::End(offset as i64),
            _ => return failed(EINVAL),
        };
        match file.seek(to) {
            Ok(position) => {
                self.memory.set_u64(position_at as u32, position);
                0
            }
            Err(_) => failed(EINVAL),
        }
    }

    pub(super) fn file_close(&mut self, descriptor: u64) -> u64 {
        if self.files.open.remove(&(descriptor as u32)).is_some() { 0 } else { failed(EBADF) }
    }

    pub(super) fn file_status(&mut self, path: u64, to: u64) -> u64 {
        let Some(path) = self.path(path) else { return failed(EFAULT) };
        let Some((host, writable)) = self.host(&path) else { return failed(ENOENT) };
        match std::fs::metadata(&host) {
            Ok(of) => {
                self.memory.write(to as u32, &status(&of, writable));
                0
            }
            Err(problem) => error(&problem),
        }
    }

    pub(super) fn descriptor_status(&mut self, descriptor: u64, to: u64) -> u64 {
        if let Some(Open::Region { size, .. }) = self.files.open.get(&(descriptor as u32)) {
            let mut out = [0; 52];
            out[..4].copy_from_slice(&(DEVICE | 0o600).to_be_bytes());
            out[36..44].copy_from_slice(&size.to_be_bytes());
            out[44..52].copy_from_slice(&SECTOR.to_be_bytes());
            self.memory.write(to as u32, &out);
            return 0;
        }
        let Some(Open::File { file, .. }) = self.files.open.get(&(descriptor as u32)) else { return failed(EBADF) };
        match file.metadata() {
            Ok(of) => {
                self.memory.write(to as u32, &status(&of, true));
                0
            }
            Err(problem) => error(&problem),
        }
    }

    pub(super) fn folder_open(&mut self, path: u64, descriptor: u64) -> u64 {
        let Some(path) = self.path(path) else { return failed(EFAULT) };
        let Some((host, _)) = self.host(&path) else { return failed(ENOENT) };
        if host.is_file() {
            return failed(ENOTDIR);
        }
        let listed = match std::fs::read_dir(&host) {
            Ok(listed) => listed,
            Err(problem) => return error(&problem),
        };
        let mut entries: Vec<(String, bool)> =
            listed.flatten().map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path().is_dir())).collect();
        entries.sort();
        entries.splice(0..0, [(".".to_owned(), true), ("..".to_owned(), true)]);
        self.opened(Open::Folder { entries, read: 0 }, descriptor)
    }

    /// The next entry of a folder: its kind, its name's length and its name; no bytes at its end.
    pub(super) fn folder_read(&mut self, descriptor: u64, to: u64, read_at: u64) -> u64 {
        let Some(Open::Folder { entries, read }) = self.files.open.get_mut(&(descriptor as u32)) else { return failed(EBADF) };
        let mut entry = [0u8; 258];
        let size = match entries.get(*read) {
            Some((name, folder)) => {
                *read += 1;
                let name = &name.as_bytes()[..name.len().min(255)];
                (entry[0], entry[1]) = (if *folder { 1 } else { 2 }, name.len() as u8);
                entry[2..2 + name.len()].copy_from_slice(name);
                entry.len() as u64
            }
            None => 0,
        };
        self.memory.write(to as u32, &entry);
        self.memory.set_u64(read_at as u32, size);
        0
    }

    pub(super) fn folder_make(&mut self, path: u64) -> u64 {
        let Some(path) = self.path(path) else { return failed(EFAULT) };
        let Some(host) = self.host_to_write(&path) else { return failed(EROFS) };
        if host.exists() {
            return failed(EEXIST);
        }
        std::fs::create_dir(&host).map_or_else(|problem| error(&problem), |()| 0)
    }

    /// Takes a file or an empty folder away.
    pub(super) fn file_remove(&mut self, path: u64, folder: bool) -> u64 {
        let Some(path) = self.path(path) else { return failed(EFAULT) };
        let Some((host, writable)) = self.host(&path) else { return failed(ENOENT) };
        if !host.exists() {
            return failed(ENOENT);
        }
        if !writable {
            return failed(EROFS);
        }
        let done = if folder { std::fs::remove_dir(&host) } else { std::fs::remove_file(&host) };
        match done {
            Ok(()) => 0,
            Err(_) if folder && host.is_dir() => failed(ENOTEMPTY),
            Err(problem) => error(&problem),
        }
    }

    pub(super) fn file_rename(&mut self, from: u64, to: u64) -> u64 {
        let (Some(from), Some(to)) = (self.path(from), self.path(to)) else { return failed(EFAULT) };
        let (Some(from), Some(to)) = (self.host_to_write(&from), self.host_to_write(&to)) else { return failed(EROFS) };
        std::fs::rename(from, to).map_or_else(|problem| error(&problem), |()| 0)
    }

    pub(super) fn file_resize(&mut self, descriptor: u64, size: u64) -> u64 {
        let Some(Open::File { file, .. }) = self.files.open.get(&(descriptor as u32)) else { return failed(EBADF) };
        file.set_len(size).map_or_else(|problem| error(&problem), |()| 0)
    }
}
