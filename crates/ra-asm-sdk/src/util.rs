//! Helpers over a [`Console`] that return owned data, for a program that has an allocator.

use alloc::vec::Vec;

use crate::console::Console;
use crate::types::{DirEntry, Error, Result, open};

/// The whole file at `path`.
pub fn read_file(console: &dyn Console, path: &str) -> Result<Vec<u8>> {
    let file = console.file_open(path, open::READ)?;
    let read = (|| {
        let size = usize::try_from(console.file_size(file)?).map_err(|_| Error::NoMemory)?;
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(|_| Error::NoMemory)?;
        data.resize(size, 0);
        let mut at = 0;
        while at < size {
            let count = console.file_read(file, &mut data[at..])?;
            if count == 0 {
                break;
            }
            at += count;
        }
        data.truncate(at);
        Ok(data)
    })();
    let closed = console.file_close(file);
    let data = read?;
    closed?;
    Ok(data)
}

/// Writes `data` as the whole file at `path`, made or emptied first.
pub fn write_file(console: &dyn Console, path: &str, data: &[u8]) -> Result<()> {
    let file = console.file_open(path, open::WRITE | open::CREATE | open::TRUNCATE)?;
    let written = (|| {
        let mut at = 0;
        while at < data.len() {
            let count = console.file_write(file, &data[at..])?;
            if count == 0 {
                return Err(Error::NoSpace);
            }
            at += count;
        }
        Ok(())
    })();
    let closed = console.file_close(file);
    written?;
    closed
}

/// Every entry of the directory at `path`, in the console's order. A name too long for an
/// entry is left out.
pub fn list_dir(console: &dyn Console, path: &str) -> Result<Vec<DirEntry>> {
    let dir = console.dir_open(path)?;
    let listed = (|| {
        let mut entries = Vec::new();
        loop {
            match console.dir_read(dir) {
                Ok(Some(entry)) => entries.push(entry),
                Ok(None) => return Ok(entries),
                Err(Error::TooLong) => {}
                Err(error) => return Err(error),
            }
        }
    })();
    let closed = console.dir_close(dir);
    let entries = listed?;
    closed?;
    Ok(entries)
}
