//! The kernel's errors. A call's result that is not zero is one of these, in the low 32 bits of
//! `r3`: `0x8001` over a number of the kernel's own.

/// Try again: what was asked for is not there now.
pub const EAGAIN: u32 = 0x8001_0001;
/// An argument is not valid.
pub const EINVAL: u32 = 0x8001_0002;
/// The kernel has no such call.
pub const ENOSYS: u32 = 0x8001_0003;
/// Out of memory.
pub const ENOMEM: u32 = 0x8001_0004;
/// No thread, mutex or other object of that id.
pub const ESRCH: u32 = 0x8001_0005;
/// No such file or folder.
pub const ENOENT: u32 = 0x8001_0006;
/// The wait would never end: a thread joins itself, or locks what it holds.
pub const EDEADLK: u32 = 0x8001_0008;
/// Not allowed: a mutex unlocked by a thread that does not hold it.
pub const EPERM: u32 = 0x8001_0009;
/// In use: a mutex another thread holds, tried without waiting.
pub const EBUSY: u32 = 0x8001_000a;
/// The time given to a wait has passed.
pub const ETIMEDOUT: u32 = 0x8001_000b;
/// An address the process does not have.
pub const EFAULT: u32 = 0x8001_000d;
/// A size or an address off its alignment.
pub const EALIGN: u32 = 0x8001_0010;
/// The path names a folder.
pub const EISDIR: u32 = 0x8001_0012;
/// It is there already.
pub const EEXIST: u32 = 0x8001_0014;
/// The device cannot be written.
pub const EROFS: u32 = 0x8001_0026;
/// The file cannot be reached that way.
pub const EACCES: u32 = 0x8001_0029;
/// No file is open by that number.
pub const EBADF: u32 = 0x8001_002a;
/// The device failed.
pub const EIO: u32 = 0x8001_002b;
/// Too many files are open.
pub const EMFILE: u32 = 0x8001_002c;

/// Every error named here, with its name.
pub const ALL: &[(&str, u32)] = &[
    ("EAGAIN", EAGAIN),
    ("EINVAL", EINVAL),
    ("ENOSYS", ENOSYS),
    ("ENOMEM", ENOMEM),
    ("ESRCH", ESRCH),
    ("ENOENT", ENOENT),
    ("EDEADLK", EDEADLK),
    ("EPERM", EPERM),
    ("EBUSY", EBUSY),
    ("ETIMEDOUT", ETIMEDOUT),
    ("EFAULT", EFAULT),
    ("EALIGN", EALIGN),
    ("EISDIR", EISDIR),
    ("EEXIST", EEXIST),
    ("EROFS", EROFS),
    ("EACCES", EACCES),
    ("EBADF", EBADF),
    ("EIO", EIO),
    ("EMFILE", EMFILE),
];

/// Whether what a call gave is an error.
pub const fn failed(result: u64) -> bool {
    result as u32 & 0x8000_0000 != 0
}
