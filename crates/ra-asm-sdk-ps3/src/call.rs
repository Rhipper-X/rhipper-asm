//! The kernel's calls as data. A program makes one with its number in `r11`, its arguments in
//! `r3` to `r10` in the order written here, and `sc`; what the kernel gives is in `r3`, zero for
//! done or one of [`crate::error`].
//!
//! An argument that is an address is one of the process's 32 bits in a register of 64. Where the
//! kernel writes something back, the name says so and [`Kind`] says how wide it writes.

/// What one argument of a call is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A number, a flag word or an id.
    Word,
    /// The address of data the kernel reads.
    Pointer,
    /// The address of text that ends in a zero byte.
    Text,
    /// The address of a word of 32 bits the kernel writes.
    Out32,
    /// The address of a doubleword the kernel writes.
    Out64,
}

/// One argument: its name and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
}

/// A call of the kernel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    /// The name of the function that makes it.
    pub name: &'static str,
    /// The number `r11` holds.
    pub number: u16,
    /// What it takes, in the order of the registers from `r3`.
    pub params: &'static [Param],
}

/// The calls: a constant each, named as the function is, and `ALL` with every one in the order
/// written.
macro_rules! calls {
    ($($(#[$meta:meta])* fn $name:ident($($arg:ident: $kind:ident),*) = $number:literal;)*) => {
        $(
            $(#[$meta])*
            #[allow(non_upper_case_globals)]
            pub const $name: Call = Call {
                name: stringify!($name),
                number: $number,
                params: &[$(Param { name: stringify!($arg), kind: Kind::$kind }),*],
            };
        )*
        /// Every call that has a function here.
        pub const ALL: &[Call] = &[$($name),*];
    };
}

calls! {
    /// The id of the process.
    fn sys_process_getpid() = 1;
    /// Ends the process with a code. It does not come back.
    fn sys_process_exit(code: Word) = 22;

    /// Ends the thread that calls it, with a value for who joins it.
    fn sys_ppu_thread_exit(value: Word) = 41;
    /// Lets another thread of the same priority run.
    fn sys_ppu_thread_yield() = 43;
    /// Waits for a thread to end, and writes the value it ended with.
    fn sys_ppu_thread_join(thread: Word, value: Out64) = 44;
    /// Says nobody will join a thread.
    fn sys_ppu_thread_detach(thread: Word) = 45;
    fn sys_ppu_thread_set_priority(thread: Word, priority: Word) = 47;
    fn sys_ppu_thread_get_priority(thread: Word, priority: Out32) = 48;
    /// Makes a thread, which does not run yet. `entry` is the address of two words: the address
    /// of the descriptor of its function, and what the thread finds in `r13`. The function is
    /// given `argument` in `r3`. Bit 0 of `flags` says it can be joined; `name` may be zero.
    fn sys_ppu_thread_create(thread: Out64, entry: Pointer, argument: Word, unused: Word, priority: Word, stack: Word, flags: Word, name: Text) = 52;
    /// Lets a made thread run.
    fn sys_ppu_thread_start(thread: Word) = 53;

    /// Makes a mutex by its attributes, whose first word is the order those that wait get it
    /// in (2: by priority).
    fn sys_mutex_create(mutex: Out32, attributes: Pointer) = 100;
    fn sys_mutex_destroy(mutex: Word) = 101;
    /// Locks a mutex, waiting at most `timeout` microseconds; zero waits without end.
    fn sys_mutex_lock(mutex: Word, timeout: Word) = 102;
    fn sys_mutex_trylock(mutex: Word) = 103;
    fn sys_mutex_unlock(mutex: Word) = 104;

    /// Sleeps for so many microseconds.
    fn sys_timer_usleep(microseconds: Word) = 141;
    /// Sleeps for so many seconds.
    fn sys_timer_sleep(seconds: Word) = 142;
    /// The time of day: seconds, and the nanoseconds past them.
    fn sys_time_get_current_time(seconds: Out64, nanoseconds: Out64) = 145;
    /// How many times a second the processor's time base counts. The result is the number.
    fn sys_time_get_timebase_frequency() = 147;

    /// Asks for memory: a size that is a multiple of its pages, the size of those in `flags`
    /// (0x400: a megabyte, 0x200: 64 kilobytes).
    fn sys_memory_allocate(size: Word, flags: Word, address: Out32) = 348;
    fn sys_memory_free(address: Word) = 349;

    /// Writes text to a channel of the terminal, and how many bytes were taken.
    fn sys_tty_write(channel: Word, text: Pointer, size: Word, written: Out32) = 403;

    /// Loads a module by its path. What it gives is the module's id, or an error.
    fn sys_prx_load_module(path: Text, flags: Word, options: Pointer) = 480;
    /// Starts a loaded module, in two calls. `options` is the address of three doublewords: their
    /// size, a command and an address. By command 1 the kernel writes the address of the
    /// descriptor of the module's start there, all ones when it has none; the program calls that
    /// and says by command 2 that it did.
    fn sys_prx_start_module(module: Word, flags: Word, options: Pointer) = 481;

    /// Opens a file by its path (`/dev_hdd0/...`). In `flags` the low two bits say read (0),
    /// write (1) or both (2), 0o100 makes it, 0o1000 empties it, 0o2000 writes at its end.
    fn sys_fs_open(path: Text, flags: Word, file: Out32, mode: Word, argument: Pointer, size: Word) = 801;
    fn sys_fs_read(file: Word, buffer: Pointer, size: Word, read: Out64) = 802;
    fn sys_fs_write(file: Word, buffer: Pointer, size: Word, written: Out64) = 803;
    fn sys_fs_close(file: Word) = 804;
}

/// The call of a name.
pub fn named(name: &str) -> Option<&'static Call> {
    ALL.iter().find(|call| call.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_found_by_its_name_and_fits_the_registers() {
        assert_eq!(named("sys_tty_write").map(|call| call.number), Some(403));
        assert_eq!(named("sys_tty_read"), None);
        for call in ALL {
            assert!(call.params.len() <= 8, "{} takes more than the registers hold", call.name);
        }
        let mut numbers: [u16; 64] = [0; 64];
        for (n, call) in ALL.iter().enumerate() {
            assert!(!numbers[..n].contains(&call.number), "{} has another's number", call.name);
            numbers[n] = call.number;
        }
    }
}
