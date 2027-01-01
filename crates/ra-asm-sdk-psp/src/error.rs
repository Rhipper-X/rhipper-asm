//! The system's errors. A call's result with its top bit set is one: `0x8001` over a C library
//! error number for the file system's, `0x8002` over the kernel's own.

use ra_asm_sdk::Error;

/// No such file or directory.
pub const NO_ENTRY: u32 = 0x8001_0002;
/// The descriptor is not open.
pub const BAD_DESCRIPTOR: u32 = 0x8001_0009;
/// Out of memory, as the file system says it.
pub const NO_MEMORY_IO: u32 = 0x8001_000c;
/// The file cannot be reached that way.
pub const NO_ACCESS: u32 = 0x8001_000d;
/// The file is already there.
pub const EXISTS: u32 = 0x8001_0011;
/// No such device.
pub const NO_DEVICE: u32 = 0x8001_0013;
/// An argument is not valid.
pub const INVALID: u32 = 0x8001_0016;
/// Too many files are open.
pub const TOO_MANY_FILES: u32 = 0x8001_0018;
/// The device is full.
pub const NO_SPACE: u32 = 0x8001_001c;
/// The device cannot be written.
pub const READ_ONLY: u32 = 0x8001_001e;
/// A block of memory could not be had.
pub const BLOCK_ALLOC_FAILED: u32 = 0x8002_00d9;
/// The library of an import is in no loaded module.
pub const LIBRARY_NOT_FOUND: u32 = 0x8002_013c;
/// Out of memory.
pub const NO_MEMORY: u32 = 0x8002_0190;
/// The id is not a thread's.
pub const UNKNOWN_THREAD: u32 = 0x8002_0198;
/// The id is not a semaphore's.
pub const UNKNOWN_SEMAPHORE: u32 = 0x8002_0199;
/// The id is not an event flag's.
pub const UNKNOWN_EVENT_FLAG: u32 = 0x8002_019a;
/// The wait's time ran out.
pub const WAIT_TIMEOUT: u32 = 0x8002_01a8;
/// A poll found the semaphore's count too low.
pub const SEMAPHORE_ZERO: u32 = 0x8002_01ad;
/// A signal would take the semaphore past its most.
pub const SEMAPHORE_OVERFLOW: u32 = 0x8002_01ae;
/// A poll found the event flag's bits not as asked.
pub const EVENT_FLAG_CONDITION: u32 = 0x8002_01af;

/// Whether a call's result is an error.
pub const fn is_error(result: i64) -> bool {
    (result as i32) < 0
}

/// The SDK's error for one of the system's. One that is not listed here is [`Error::Io`].
pub const fn from_system(code: u32) -> Error {
    match code {
        NO_ENTRY | NO_DEVICE | LIBRARY_NOT_FOUND => Error::NotFound,
        BAD_DESCRIPTOR | UNKNOWN_THREAD | UNKNOWN_SEMAPHORE | UNKNOWN_EVENT_FLAG | crate::libs::audio::INVALID_CHANNEL => Error::BadHandle,
        NO_MEMORY_IO | TOO_MANY_FILES | BLOCK_ALLOC_FAILED | NO_MEMORY | crate::libs::audio::NO_CHANNELS => Error::NoMemory,
        NO_ACCESS | READ_ONLY => Error::ReadOnly,
        EXISTS => Error::Exists,
        INVALID | SEMAPHORE_OVERFLOW => Error::InvalidArgument,
        NO_SPACE => Error::NoSpace,
        WAIT_TIMEOUT | EVENT_FLAG_CONDITION => Error::TimedOut,
        SEMAPHORE_ZERO | crate::libs::audio::CHANNEL_BUSY => Error::Busy,
        _ => Error::Io,
    }
}

/// A call's result as the SDK's: the low 32 bits when they are not an error.
pub fn checked(result: i64) -> ra_asm_sdk::Result<u32> {
    if is_error(result) { Err(from_system(result as u32)) } else { Ok(result as u32) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_with_its_top_bit_set_is_an_error() {
        assert_eq!(checked(5), Ok(5));
        assert_eq!(checked(0), Ok(0));
        assert_eq!(checked(i64::from(NO_ENTRY as i32)), Err(Error::NotFound));
        assert_eq!(checked(i64::from(NO_ENTRY)), Err(Error::NotFound), "the high half does not matter");
        assert_eq!(checked(i64::from(WAIT_TIMEOUT)), Err(Error::TimedOut));
        assert_eq!(checked(i64::from(0x8002_0001_u32)), Err(Error::Io));
        assert_eq!(from_system(crate::libs::audio::CHANNEL_BUSY), Error::Busy);
    }
}
