//! The BIOS's functions, by table and number. A program calls one by jumping to the table's
//! address, `a0`, `b0` or `c0`, with the function's number in register `t1` and its arguments
//! where a C function's are. Two more services are reached by the `syscall` instruction with
//! their number in `a0`.
//!
//! The tables here are the functions the repository's lift names, and a test holds the two
//! lists together. A number that is not here may still be a function of the BIOS.

/// One of the three tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Table {
    /// The C library and the higher services.
    A0 = 0xa0,
    /// The kernel's services: events, counters, files, the pad.
    B0 = 0xb0,
    /// The kernel's own parts: the exception handlers and their queues.
    C0 = 0xc0,
}

impl Table {
    /// The address a call of this table jumps to.
    pub const fn vector(self) -> u32 {
        self as u32
    }

    /// The table's functions, in the order of their numbers.
    pub const fn functions(self) -> &'static [(u8, &'static str)] {
        match self {
            Table::A0 => A0,
            Table::B0 => B0,
            Table::C0 => C0,
        }
    }

    /// The name of function `number`.
    pub fn name(self, number: u8) -> Option<&'static str> {
        self.functions().iter().find(|(n, _)| *n == number).map(|&(_, name)| name)
    }

    /// The number of the function `name`; the lowest, where a function has two.
    pub fn number(self, name: &str) -> Option<u8> {
        self.functions().iter().find(|(_, n)| *n == name).map(|&(number, _)| number)
    }
}

/// The `syscall` that turns interrupts off and answers whether they were on.
pub const SYSCALL_ENTER_CRITICAL_SECTION: u32 = 1;
/// The `syscall` that turns interrupts on.
pub const SYSCALL_EXIT_CRITICAL_SECTION: u32 = 2;

/// The `A0` table.
pub const A0: &[(u8, &str)] = &[
    (0x00, "FileOpen"),
    (0x01, "FileSeek"),
    (0x02, "FileRead"),
    (0x03, "FileWrite"),
    (0x04, "FileClose"),
    (0x06, "exit"),
    (0x08, "FileGetc"),
    (0x09, "FilePutc"),
    (0x0a, "todigit"),
    (0x0c, "strtoul"),
    (0x0d, "strtol"),
    (0x0e, "abs"),
    (0x0f, "labs"),
    (0x10, "atoi"),
    (0x11, "atol"),
    (0x13, "setjmp"),
    (0x15, "strcat"),
    (0x16, "strncat"),
    (0x17, "strcmp"),
    (0x18, "strncmp"),
    (0x19, "strcpy"),
    (0x1a, "strncpy"),
    (0x1b, "strlen"),
    (0x1c, "index"),
    (0x1d, "rindex"),
    (0x1e, "strchr"),
    (0x1f, "strrchr"),
    (0x20, "strpbrk"),
    (0x21, "strspn"),
    (0x22, "strcspn"),
    (0x23, "strtok"),
    (0x24, "strstr"),
    (0x25, "toupper"),
    (0x26, "tolower"),
    (0x27, "bcopy"),
    (0x28, "bzero"),
    (0x29, "bcmp"),
    (0x2a, "memcpy"),
    (0x2b, "memset"),
    (0x2c, "memmove"),
    (0x2d, "memcmp"),
    (0x2e, "memchr"),
    (0x2f, "rand"),
    (0x30, "srand"),
    (0x33, "malloc"),
    (0x34, "free"),
    (0x37, "calloc"),
    (0x38, "realloc"),
    (0x39, "InitHeap"),
    (0x3a, "SystemErrorExit"),
    (0x3b, "std_in_getchar"),
    (0x3c, "std_out_putchar"),
    (0x3d, "std_in_gets"),
    (0x3e, "std_out_puts"),
    (0x3f, "printf"),
    (0x44, "FlushCache"),
    (0x49, "GPU_cw"),
    (0x54, "_96_init"),
    (0x55, "_bu_init"),
    (0x56, "_96_remove"),
    (0x70, "_bu_init"),
    (0x71, "_96_init"),
    (0x72, "_96_remove"),
    (0x9f, "SetMemSize"),
    (0xa1, "SystemErrorBootOrDiskFailure"),
    (0xab, "_card_info"),
    (0xac, "_card_async_load_directory"),
    (0xad, "set_card_auto_format"),
    (0xaf, "card_write_test"),
    (0xb4, "GetSystemInfo"),
];

/// The `B0` table.
pub const B0: &[(u8, &str)] = &[
    (0x00, "alloc_kernel_memory"),
    (0x01, "free_kernel_memory"),
    (0x02, "SetRCnt"),
    (0x03, "GetRCnt"),
    (0x04, "StartRCnt"),
    (0x05, "StopRCnt"),
    (0x06, "ResetRCnt"),
    (0x07, "DeliverEvent"),
    (0x08, "OpenEvent"),
    (0x09, "CloseEvent"),
    (0x0a, "WaitEvent"),
    (0x0b, "TestEvent"),
    (0x0c, "EnableEvent"),
    (0x0d, "DisableEvent"),
    (0x12, "InitPad"),
    (0x13, "StartPad"),
    (0x14, "StopPad"),
    (0x15, "OutdatedPadInitAndStart"),
    (0x16, "OutdatedPadGetButtons"),
    (0x17, "ReturnFromException"),
    (0x18, "SetDefaultExitFromException"),
    (0x19, "SetCustomExitFromException"),
    (0x20, "UnDeliverEvent"),
    (0x32, "FileOpen"),
    (0x33, "FileSeek"),
    (0x34, "FileRead"),
    (0x35, "FileWrite"),
    (0x36, "FileClose"),
    (0x38, "exit"),
    (0x3a, "FileGetc"),
    (0x3b, "FilePutc"),
    (0x3c, "std_in_getchar"),
    (0x3d, "std_out_putchar"),
    (0x3e, "std_in_gets"),
    (0x3f, "std_out_puts"),
    (0x40, "chdir"),
    (0x41, "FormatDevice"),
    (0x42, "firstfile"),
    (0x43, "nextfile"),
    (0x44, "FileRename"),
    (0x45, "FileDelete"),
    (0x46, "FileUndelete"),
    (0x47, "AddDevice"),
    (0x48, "RemoveDevice"),
    (0x49, "PrintInstalledDevices"),
    (0x4a, "InitCard"),
    (0x4b, "StartCard"),
    (0x4c, "StopCard"),
    (0x4e, "_card_write"),
    (0x4f, "_card_read"),
    (0x50, "_new_card"),
    (0x54, "get_last_error"),
    (0x56, "GetC0Table"),
    (0x57, "GetB0Table"),
    (0x58, "_card_chan"),
    (0x5b, "ChangeClearPad"),
    (0x5c, "_card_status"),
    (0x5d, "_card_wait"),
];

/// The `C0` table.
pub const C0: &[(u8, &str)] = &[
    (0x00, "EnqueueTimerAndVblankIrqs"),
    (0x01, "EnqueueSyscallHandler"),
    (0x02, "SysEnqIntRP"),
    (0x03, "SysDeqIntRP"),
    (0x07, "InstallExceptionHandlers"),
    (0x08, "SysInitMemory"),
    (0x0a, "ChangeClearRCnt"),
    (0x0c, "InitDefInt"),
    (0x12, "InstallDevices"),
    (0x13, "FlushStdInOutPut"),
    (0x1c, "AdjustA0Table"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_function_is_found_by_its_number_and_by_its_name() {
        assert_eq!(Table::A0.name(0x44), Some("FlushCache"));
        assert_eq!(Table::B0.number("TestEvent"), Some(0x0b));
        assert_eq!(Table::C0.name(0x0a), Some("ChangeClearRCnt"));
        assert_eq!(Table::A0.name(0x05), None);
        assert_eq!(Table::B0.vector(), 0xb0);
        for table in [Table::A0, Table::B0, Table::C0] {
            assert!(table.functions().windows(2).all(|pair| pair[0].0 < pair[1].0), "{table:?} is in order, each number once");
        }
    }
}
