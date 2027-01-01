//! The EE kernel's system calls: their numbers and names, the two records they read, and typed
//! functions over a [`Kernel`].
//!
//! A program calls the kernel with the `syscall` instruction, the call's number in `v1` and its
//! arguments in `a0` on; the answer comes back in `v0`. A call made from an interrupt handler has
//! a form of its own, whose number is the negative of its slot in the kernel's table. [`Kernel`]
//! is that instruction and nothing else, so that everything above it runs in a test.
//!
//! The numbers and names are those of the table the repository's lift uses for programs of this
//! console, and a test holds the two tables together. What each call does is as the
//! repository's machine answers it.

/// The kernel, as one instruction. It is a type and not a value: there is one kernel under a
/// program, and a thread's entry must reach it with nothing in its hands.
pub trait Kernel {
    /// The system call `number` on its register arguments, `a0` first; what `v0` holds after.
    fn syscall(number: i32, arguments: &[u64]) -> u64;
}

/// The calls a program makes, by number. The handler form of a call, where it has one, is the
/// same name with `I_` in front.
pub mod number {
    /// Resets the devices the argument's bits name.
    pub const RESET_EE: i32 = 0x01;
    /// Sets the video mode: interlace, the television system, and frame or field.
    pub const SET_GS_CRT: i32 = 0x02;
    /// Ends the program.
    pub const K_EXIT: i32 = 0x04;
    /// Loads and starts another program.
    pub const LOAD_EXEC_PS2: i32 = 0x06;
    /// Starts a program already in memory.
    pub const EXEC_PS2: i32 = 0x07;
    /// Adds a handler of one of the I/O processor's interrupts.
    pub const ADD_SBUS_INTC_HANDLER: i32 = 0x0a;
    /// Removes one.
    pub const REMOVE_SBUS_INTC_HANDLER: i32 = 0x0b;
    /// Interrupts the I/O processor.
    pub const INTERRUPT_2_IOP: i32 = 0x0c;
    /// Sets the handler of the TLB refill exception.
    pub const SET_VTLB_REFILL_HANDLER: i32 = 0x0d;
    /// Sets the handler of a common exception.
    pub const SET_V_COMMON_HANDLER: i32 = 0x0e;
    /// Sets the handler of an interrupt's cause.
    pub const SET_V_INTERRUPT_HANDLER: i32 = 0x0f;
    /// Adds a handler of a line of the interrupt controller: the line, the handler, whether it
    /// goes ahead of the others (zero) or behind them, and a word the handler gets.
    pub const ADD_INTC_HANDLER: i32 = 0x10;
    /// Removes one: the line and the handler's id.
    pub const REMOVE_INTC_HANDLER: i32 = 0x11;
    /// Adds a handler of a DMA channel, as [`ADD_INTC_HANDLER`].
    pub const ADD_DMAC_HANDLER: i32 = 0x12;
    /// Removes one.
    pub const REMOVE_DMAC_HANDLER: i32 = 0x13;
    /// Lets a line of the interrupt controller interrupt.
    pub const ENABLE_INTC: i32 = 0x14;
    /// Stops it.
    pub const DISABLE_INTC: i32 = 0x15;
    /// Lets a DMA channel interrupt.
    pub const ENABLE_DMAC: i32 = 0x16;
    /// Stops it.
    pub const DISABLE_DMAC: i32 = 0x17;
    /// Calls a handler after a number of lines of the picture.
    pub const SET_ALARM: i32 = 0x18;
    /// Takes an alarm back.
    pub const RELEASE_ALARM: i32 = 0x19;
    /// The handler form of [`ENABLE_INTC`].
    pub const I_ENABLE_INTC: i32 = -0x1a;
    /// The handler form of [`DISABLE_INTC`].
    pub const I_DISABLE_INTC: i32 = -0x1b;
    /// The handler form of [`ENABLE_DMAC`].
    pub const I_ENABLE_DMAC: i32 = -0x1c;
    /// The handler form of [`DISABLE_DMAC`].
    pub const I_DISABLE_DMAC: i32 = -0x1d;
    /// The handler form of [`SET_ALARM`].
    pub const I_SET_ALARM: i32 = -0x1e;
    /// The handler form of [`RELEASE_ALARM`].
    pub const I_RELEASE_ALARM: i32 = -0x1f;
    /// Makes a thread from a [`super::ThreadParam`]; its id.
    pub const CREATE_THREAD: i32 = 0x20;
    /// Frees a thread that has ended.
    pub const DELETE_THREAD: i32 = 0x21;
    /// Starts a thread with one argument.
    pub const START_THREAD: i32 = 0x22;
    /// Ends the calling thread.
    pub const EXIT_THREAD: i32 = 0x23;
    /// Ends the calling thread and frees it.
    pub const EXIT_DELETE_THREAD: i32 = 0x24;
    /// Ends another thread.
    pub const TERMINATE_THREAD: i32 = 0x25;
    /// The handler form of [`TERMINATE_THREAD`].
    pub const I_TERMINATE_THREAD: i32 = -0x26;
    /// Stops the kernel from switching threads.
    pub const DISABLE_DISPATCH_THREAD: i32 = 0x27;
    /// Lets it switch again.
    pub const ENABLE_DISPATCH_THREAD: i32 = 0x28;
    /// Sets a thread's priority: the id and the priority.
    pub const CHANGE_THREAD_PRIORITY: i32 = 0x29;
    /// The handler form of [`CHANGE_THREAD_PRIORITY`].
    pub const I_CHANGE_THREAD_PRIORITY: i32 = -0x2a;
    /// Moves the first ready thread of a priority behind the others of it.
    pub const ROTATE_THREAD_READY_QUEUE: i32 = 0x2b;
    /// The handler form of [`ROTATE_THREAD_READY_QUEUE`].
    pub const I_ROTATE_THREAD_READY_QUEUE: i32 = -0x2c;
    /// Ends another thread's wait.
    pub const RELEASE_WAIT_THREAD: i32 = 0x2d;
    /// The handler form of [`RELEASE_WAIT_THREAD`].
    pub const I_RELEASE_WAIT_THREAD: i32 = -0x2e;
    /// The calling thread's id.
    pub const GET_THREAD_ID: i32 = 0x2f;
    /// The handler form of [`GET_THREAD_ID`].
    pub const I_GET_THREAD_ID: i32 = -0x2f;
    /// Fills in a thread's status.
    pub const REFER_THREAD_STATUS: i32 = 0x30;
    /// The handler form of [`REFER_THREAD_STATUS`].
    pub const I_REFER_THREAD_STATUS: i32 = -0x31;
    /// Waits until another thread wakes this one.
    pub const SLEEP_THREAD: i32 = 0x32;
    /// Wakes a sleeping thread, or lets its next sleep return at once.
    pub const WAKEUP_THREAD: i32 = 0x33;
    /// The handler form of [`WAKEUP_THREAD`].
    pub const I_WAKEUP_THREAD: i32 = -0x34;
    /// Forgets the wake-ups a thread has not taken.
    pub const CANCEL_WAKEUP_THREAD: i32 = 0x35;
    /// The handler form of [`CANCEL_WAKEUP_THREAD`].
    pub const I_CANCEL_WAKEUP_THREAD: i32 = -0x36;
    /// Holds a thread where it is.
    pub const SUSPEND_THREAD: i32 = 0x37;
    /// The handler form of [`SUSPEND_THREAD`].
    pub const I_SUSPEND_THREAD: i32 = -0x38;
    /// Lets a held thread go on.
    pub const RESUME_THREAD: i32 = 0x39;
    /// The handler form of [`RESUME_THREAD`].
    pub const I_RESUME_THREAD: i32 = -0x3a;
    /// The start routine's call: the main thread's `gp`, stack and stack size.
    pub const SETUP_THREAD: i32 = 0x3c;
    /// The start routine's call: where the heap starts and its size.
    pub const SETUP_HEAP: i32 = 0x3d;
    /// Where the heap ends.
    pub const END_OF_HEAP: i32 = 0x3e;
    /// Makes a semaphore from a [`super::SemaParam`]; its id.
    pub const CREATE_SEMA: i32 = 0x40;
    /// Frees a semaphore.
    pub const DELETE_SEMA: i32 = 0x41;
    /// Adds one to a semaphore's count, up to its most.
    pub const SIGNAL_SEMA: i32 = 0x42;
    /// The handler form of [`SIGNAL_SEMA`].
    pub const I_SIGNAL_SEMA: i32 = -0x43;
    /// Takes one from a semaphore's count, waiting while it is zero.
    pub const WAIT_SEMA: i32 = 0x44;
    /// Takes one from a semaphore's count, or fails at once.
    pub const POLL_SEMA: i32 = 0x45;
    /// The handler form of [`POLL_SEMA`].
    pub const I_POLL_SEMA: i32 = -0x46;
    /// Fills in a semaphore's count and its most.
    pub const REFER_SEMA_STATUS: i32 = 0x47;
    /// The handler form of [`REFER_SEMA_STATUS`].
    pub const I_REFER_SEMA_STATUS: i32 = -0x48;
    /// The handler form of [`DELETE_SEMA`].
    pub const I_DELETE_SEMA: i32 = -0x49;
    /// Sets the console's kept settings.
    pub const SET_OSD_CONFIG_PARAM: i32 = 0x4a;
    /// Reads them.
    pub const GET_OSD_CONFIG_PARAM: i32 = 0x4b;
    /// Reads the horizontal video parameters.
    pub const GET_GS_H_PARAM: i32 = 0x4c;
    /// Reads the vertical video parameters.
    pub const GET_GS_V_PARAM: i32 = 0x4d;
    /// Sets the horizontal video parameters.
    pub const SET_GS_H_PARAM: i32 = 0x4e;
    /// Sets the vertical video parameters.
    pub const SET_GS_V_PARAM: i32 = 0x4f;
    /// Sets an entry of the TLB.
    pub const SET_TLB_ENTRY: i32 = 0x56;
    /// Copies memory.
    pub const COPY: i32 = 0x5a;
    /// The entry point of a program in memory.
    pub const GET_ENTRY_ADDRESS: i32 = 0x5b;
    /// Turns one handler of an interrupt line on.
    pub const ENABLE_INTC_HANDLER: i32 = 0x5c;
    /// Turns it off.
    pub const DISABLE_INTC_HANDLER: i32 = 0x5d;
    /// Turns one handler of a DMA channel on.
    pub const ENABLE_DMAC_HANDLER: i32 = 0x5e;
    /// Turns it off.
    pub const DISABLE_DMAC_HANDLER: i32 = 0x5f;
    /// Sets how the cached kernel segment is reached.
    pub const K_SEG0: i32 = 0x60;
    /// Turns a cache on.
    pub const ENABLE_CACHE: i32 = 0x61;
    /// Turns a cache off.
    pub const DISABLE_CACHE: i32 = 0x62;
    /// Reads a register of coprocessor 0.
    pub const GET_COP0: i32 = 0x63;
    /// Writes a cache out and empties it.
    pub const FLUSH_CACHE: i32 = 0x64;
    /// Sets the processor's configuration register.
    pub const CPU_CONFIG: i32 = 0x66;
    /// The handler form of [`GET_COP0`].
    pub const I_GET_COP0: i32 = -0x67;
    /// The handler form of [`FLUSH_CACHE`].
    pub const I_FLUSH_CACHE: i32 = -0x68;
    /// The handler form of [`CPU_CONFIG`].
    pub const I_CPU_CONFIG: i32 = -0x6a;
    /// Stops the SIF's channels.
    pub const SIF_STOP_DMA: i32 = 0x6b;
    /// Sets the handler of the processor's own timer.
    pub const SET_CPU_TIMER_HANDLER: i32 = 0x6c;
    /// Sets the processor's own timer.
    pub const SET_CPU_TIMER: i32 = 0x6d;
    /// Sets the second block of kept settings.
    pub const SET_OSD_CONFIG_PARAM_2: i32 = 0x6e;
    /// Reads it.
    pub const GET_OSD_CONFIG_PARAM_2: i32 = 0x6f;
    /// The Graphics Synthesizer's interrupt mask, which cannot be read from the chip.
    pub const GS_GET_IMR: i32 = 0x70;
    /// The handler form of [`GS_GET_IMR`].
    pub const I_GS_GET_IMR: i32 = -0x70;
    /// Sets that mask; the one before.
    pub const GS_PUT_IMR: i32 = 0x71;
    /// The handler form of [`GS_PUT_IMR`].
    pub const I_GS_PUT_IMR: i32 = -0x71;
    /// Sets the handler of the first console's graphics interface.
    pub const SET_PGIF_HANDLER: i32 = 0x72;
    /// Names a word the kernel sets to one, and a doubleword it copies the synthesizer's status
    /// to, at each vertical blank.
    pub const SET_V_SYNC_FLAG: i32 = 0x73;
    /// Puts a function in the kernel's table.
    pub const SET_SYSCALL: i32 = 0x74;
    /// Whether a transfer over the SIF is still queued or under way.
    pub const SIF_DMA_STAT: i32 = 0x76;
    /// The handler form of [`SIF_DMA_STAT`].
    pub const I_SIF_DMA_STAT: i32 = -0x76;
    /// Queues transfers to the I/O processor: an array of [`crate::sif::Transfer`] and its count.
    pub const SIF_SET_DMA: i32 = 0x77;
    /// The handler form of [`SIF_SET_DMA`].
    pub const I_SIF_SET_DMA: i32 = -0x77;
    /// Starts the channel that receives from the I/O processor.
    pub const SIF_SET_D_CHAIN: i32 = 0x78;
    /// The handler form of [`SIF_SET_D_CHAIN`].
    pub const I_SIF_SET_D_CHAIN: i32 = -0x78;
    /// Sets one of the SIF's registers, or a software one.
    pub const SIF_SET_REG: i32 = 0x79;
    /// Reads one.
    pub const SIF_GET_REG: i32 = 0x7a;
    /// Starts the console's own menu program.
    pub const EXEC_OSD: i32 = 0x7b;
    /// The debugging link's call.
    pub const DECI2_CALL: i32 = 0x7c;
    /// Switches to the first console's mode.
    pub const PS_MODE: i32 = 0x7d;
    /// The kind of machine.
    pub const MACHINE_TYPE: i32 = 0x7e;
    /// The bytes of main memory.
    pub const GET_MEMORY_SIZE: i32 = 0x7f;
    /// Sets the TLB up afresh.
    pub const INIT_TLB: i32 = 0x82;
}

/// Every call of [`number`] with the name the kernel's own documentation and the lift give it.
#[allow(clippy::wildcard_imports, reason = "the table names every constant of the module")]
pub const NAMES: [(i32, &str); 116] = {
    use number::*;
    [
        (RESET_EE, "ResetEE"),
        (SET_GS_CRT, "SetGsCrt"),
        (K_EXIT, "KExit"),
        (LOAD_EXEC_PS2, "_LoadExecPS2"),
        (EXEC_PS2, "_ExecPS2"),
        (ADD_SBUS_INTC_HANDLER, "AddSbusIntcHandler"),
        (REMOVE_SBUS_INTC_HANDLER, "RemoveSbusIntcHandler"),
        (INTERRUPT_2_IOP, "Interrupt2Iop"),
        (SET_VTLB_REFILL_HANDLER, "SetVTLBRefillHandler"),
        (SET_V_COMMON_HANDLER, "SetVCommonHandler"),
        (SET_V_INTERRUPT_HANDLER, "SetVInterruptHandler"),
        (ADD_INTC_HANDLER, "AddIntcHandler"),
        (REMOVE_INTC_HANDLER, "RemoveIntcHandler"),
        (ADD_DMAC_HANDLER, "AddDmacHandler"),
        (REMOVE_DMAC_HANDLER, "RemoveDmacHandler"),
        (ENABLE_INTC, "_EnableIntc"),
        (DISABLE_INTC, "_DisableIntc"),
        (ENABLE_DMAC, "_EnableDmac"),
        (DISABLE_DMAC, "_DisableDmac"),
        (SET_ALARM, "_SetAlarm"),
        (RELEASE_ALARM, "_ReleaseAlarm"),
        (I_ENABLE_INTC, "_iEnableIntc"),
        (I_DISABLE_INTC, "_iDisableIntc"),
        (I_ENABLE_DMAC, "_iEnableDmac"),
        (I_DISABLE_DMAC, "_iDisableDmac"),
        (I_SET_ALARM, "_iSetAlarm"),
        (I_RELEASE_ALARM, "_iReleaseAlarm"),
        (CREATE_THREAD, "CreateThread"),
        (DELETE_THREAD, "DeleteThread"),
        (START_THREAD, "StartThread"),
        (EXIT_THREAD, "ExitThread"),
        (EXIT_DELETE_THREAD, "ExitDeleteThread"),
        (TERMINATE_THREAD, "TerminateThread"),
        (I_TERMINATE_THREAD, "iTerminateThread"),
        (DISABLE_DISPATCH_THREAD, "DisableDispatchThread"),
        (ENABLE_DISPATCH_THREAD, "EnableDispatchThread"),
        (CHANGE_THREAD_PRIORITY, "ChangeThreadPriority"),
        (I_CHANGE_THREAD_PRIORITY, "iChangeThreadPriority"),
        (ROTATE_THREAD_READY_QUEUE, "RotateThreadReadyQueue"),
        (I_ROTATE_THREAD_READY_QUEUE, "_iRotateThreadReadyQueue"),
        (RELEASE_WAIT_THREAD, "ReleaseWaitThread"),
        (I_RELEASE_WAIT_THREAD, "iReleaseWaitThread"),
        (GET_THREAD_ID, "GetThreadId"),
        (I_GET_THREAD_ID, "_iGetThreadId"),
        (REFER_THREAD_STATUS, "ReferThreadStatus"),
        (I_REFER_THREAD_STATUS, "iReferThreadStatus"),
        (SLEEP_THREAD, "SleepThread"),
        (WAKEUP_THREAD, "WakeupThread"),
        (I_WAKEUP_THREAD, "_iWakeupThread"),
        (CANCEL_WAKEUP_THREAD, "CancelWakeupThread"),
        (I_CANCEL_WAKEUP_THREAD, "iCancelWakeupThread"),
        (SUSPEND_THREAD, "SuspendThread"),
        (I_SUSPEND_THREAD, "_iSuspendThread"),
        (RESUME_THREAD, "ResumeThread"),
        (I_RESUME_THREAD, "iResumeThread"),
        (SETUP_THREAD, "SetupThread"),
        (SETUP_HEAP, "SetupHeap"),
        (END_OF_HEAP, "EndOfHeap"),
        (CREATE_SEMA, "CreateSema"),
        (DELETE_SEMA, "DeleteSema"),
        (SIGNAL_SEMA, "SignalSema"),
        (I_SIGNAL_SEMA, "iSignalSema"),
        (WAIT_SEMA, "WaitSema"),
        (POLL_SEMA, "PollSema"),
        (I_POLL_SEMA, "iPollSema"),
        (REFER_SEMA_STATUS, "ReferSemaStatus"),
        (I_REFER_SEMA_STATUS, "iReferSemaStatus"),
        (I_DELETE_SEMA, "iDeleteSema"),
        (SET_OSD_CONFIG_PARAM, "SetOsdConfigParam"),
        (GET_OSD_CONFIG_PARAM, "GetOsdConfigParam"),
        (GET_GS_H_PARAM, "GetGsHParam"),
        (GET_GS_V_PARAM, "GetGsVParam"),
        (SET_GS_H_PARAM, "SetGsHParam"),
        (SET_GS_V_PARAM, "SetGsVParam"),
        (SET_TLB_ENTRY, "_SetTLBEntry"),
        (COPY, "Copy"),
        (GET_ENTRY_ADDRESS, "GetEntryAddress"),
        (ENABLE_INTC_HANDLER, "EnableIntcHandler"),
        (DISABLE_INTC_HANDLER, "DisableIntcHandler"),
        (ENABLE_DMAC_HANDLER, "EnableDmacHandler"),
        (DISABLE_DMAC_HANDLER, "DisableDmacHandler"),
        (K_SEG0, "KSeg0"),
        (ENABLE_CACHE, "EnableCache"),
        (DISABLE_CACHE, "DisableCache"),
        (GET_COP0, "GetCop0"),
        (FLUSH_CACHE, "FlushCache"),
        (CPU_CONFIG, "CpuConfig"),
        (I_GET_COP0, "iGetCop0"),
        (I_FLUSH_CACHE, "iFlushCache"),
        (I_CPU_CONFIG, "iCpuConfig"),
        (SIF_STOP_DMA, "SifStopDma"),
        (SET_CPU_TIMER_HANDLER, "SetCPUTimerHandler"),
        (SET_CPU_TIMER, "SetCPUTimer"),
        (SET_OSD_CONFIG_PARAM_2, "SetOsdConfigParam2"),
        (GET_OSD_CONFIG_PARAM_2, "GetOsdConfigParam2"),
        (GS_GET_IMR, "GsGetIMR"),
        (I_GS_GET_IMR, "iGsGetIMR"),
        (GS_PUT_IMR, "GsPutIMR"),
        (I_GS_PUT_IMR, "iGsPutIMR"),
        (SET_PGIF_HANDLER, "SetPgifHandler"),
        (SET_V_SYNC_FLAG, "SetVSyncFlag"),
        (SET_SYSCALL, "SetSyscall"),
        (SIF_DMA_STAT, "SifDmaStat"),
        (I_SIF_DMA_STAT, "iSifDmaStat"),
        (SIF_SET_DMA, "SifSetDma"),
        (I_SIF_SET_DMA, "iSifSetDma"),
        (SIF_SET_D_CHAIN, "SifSetDChain"),
        (I_SIF_SET_D_CHAIN, "iSifSetDChain"),
        (SIF_SET_REG, "SifSetReg"),
        (SIF_GET_REG, "SifGetReg"),
        (EXEC_OSD, "ExecOSD"),
        (DECI2_CALL, "Deci2Call"),
        (PS_MODE, "PSMode"),
        (MACHINE_TYPE, "MachineType"),
        (GET_MEMORY_SIZE, "GetMemorySize"),
        (INIT_TLB, "_InitTLB"),
    ]
};

/// The name of the call `number`.
pub fn name(number: i32) -> Option<&'static str> {
    NAMES.iter().find(|(n, _)| *n == number).map(|(_, name)| *name)
}

/// The number of the call `name`.
pub fn number_of(name: &str) -> Option<i32> {
    NAMES.iter().find(|(_, n)| *n == name).map(|(number, _)| *number)
}

/// What `CreateThread` reads. The layout is the kernel's where a pointer is four bytes, as it is
/// on the console; the kernel reads the entry, the stack, its size, `gp` and the priority.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThreadParam {
    /// The thread's state, which the kernel fills in.
    pub status: i32,
    /// The function the thread runs: it takes the argument `StartThread` was given.
    pub entry: usize,
    /// The lowest address of the stack.
    pub stack: usize,
    /// The bytes of the stack.
    pub stack_size: i32,
    /// What the thread's `gp` register holds.
    pub gp: usize,
    /// The thread's priority: 1 is the most urgent, 127 the least.
    pub priority: i32,
    /// The priority it has now, which the kernel fills in.
    pub current_priority: i32,
    /// Not used.
    pub attributes: u32,
    /// Not used.
    pub option: u32,
}

/// What `CreateSema` reads: the kernel takes the most the count can be and the count it starts
/// with. The layout is the kernel's where a pointer is four bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SemaParam {
    /// The count now, which the kernel fills in.
    pub count: i32,
    /// The most the count can be.
    pub max_count: i32,
    /// The count the semaphore starts with.
    pub init_count: i32,
    /// The threads that wait, which the kernel fills in.
    pub wait_threads: i32,
    /// Not used.
    pub attributes: u32,
    /// Not used.
    pub option: u32,
}

#[cfg(target_pointer_width = "32")]
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(ThreadParam, entry) == 4 && offset_of!(ThreadParam, stack) == 8 && offset_of!(ThreadParam, stack_size) == 12);
    assert!(offset_of!(ThreadParam, gp) == 16 && offset_of!(ThreadParam, priority) == 20);
};
const _: () = {
    use core::mem::offset_of;
    assert!(offset_of!(SemaParam, max_count) == 4 && offset_of!(SemaParam, init_count) == 8);
};

/// A handler of an interrupt line or a DMA channel: it gets the line or channel and the word it
/// was added with. What its answer means to the kernel is unchecked; the handlers here answer
/// zero.
pub type Handler = extern "C" fn(cause: i32, argument: usize) -> i32;

/// The television systems `SetGsCrt` takes.
pub mod video {
    /// NTSC: 59.94 fields a second.
    pub const NTSC: u64 = 2;
    /// PAL: 50 fields a second.
    pub const PAL: u64 = 3;
}

/// An answer of the kernel as a number: a negative one is an error.
fn answer(value: u64) -> i32 {
    value as i32
}

/// The bytes of main memory.
pub fn memory_size<K: Kernel>() -> u32 {
    K::syscall(number::GET_MEMORY_SIZE, &[]) as u32
}

/// Sets the video mode: interlaced or not, a system of [`video`], and whether a field reads
/// every line of the buffer (a frame) or every other one.
pub fn set_gs_crt<K: Kernel>(interlaced: bool, system: u64, frame: bool) {
    K::syscall(number::SET_GS_CRT, &[u64::from(interlaced), system, u64::from(frame)]);
}

/// Sets the Graphics Synthesizer's interrupt mask; the one before.
pub fn gs_put_imr<K: Kernel>(mask: u64) -> u64 {
    K::syscall(number::GS_PUT_IMR, &[mask])
}

/// Adds `handler` for `line` of the interrupt controller, behind the handlers already there,
/// with `argument` for it; the handler's id, negative when the kernel has no room.
pub fn add_intc_handler<K: Kernel>(line: u32, handler: Handler, argument: usize) -> i32 {
    answer(K::syscall(number::ADD_INTC_HANDLER, &[u64::from(line), handler as usize as u64, u64::MAX, argument as u64]))
}

/// Lets `line` of the interrupt controller interrupt.
pub fn enable_intc<K: Kernel>(line: u32) {
    K::syscall(number::ENABLE_INTC, &[u64::from(line)]);
}

/// Makes a thread; its id, negative when the kernel has no room.
pub fn create_thread<K: Kernel>(param: &mut ThreadParam) -> i32 {
    answer(K::syscall(number::CREATE_THREAD, &[core::ptr::from_mut(param) as usize as u64]))
}

/// Starts a thread with `argument`; negative when it cannot be started.
pub fn start_thread<K: Kernel>(id: i32, argument: usize) -> i32 {
    answer(K::syscall(number::START_THREAD, &[id as u64, argument as u64]))
}

/// Ends the calling thread and frees it. On the console this does not return.
pub fn exit_delete_thread<K: Kernel>() {
    K::syscall(number::EXIT_DELETE_THREAD, &[]);
}

/// The calling thread's id.
pub fn thread_id<K: Kernel>() -> i32 {
    answer(K::syscall(number::GET_THREAD_ID, &[]))
}

/// Sets a thread's priority.
pub fn change_thread_priority<K: Kernel>(id: i32, priority: i32) {
    K::syscall(number::CHANGE_THREAD_PRIORITY, &[id as u64, priority as u64]);
}

/// Lets the next ready thread of `priority` run.
pub fn rotate_thread_ready_queue<K: Kernel>(priority: i32) {
    K::syscall(number::ROTATE_THREAD_READY_QUEUE, &[priority as u64]);
}

/// Makes a semaphore that starts at `count` and holds at most `most`; its id, negative when the
/// kernel has no room.
pub fn create_sema<K: Kernel>(count: i32, most: i32) -> i32 {
    let mut param = SemaParam { max_count: most, init_count: count, ..SemaParam::default() };
    answer(K::syscall(number::CREATE_SEMA, &[core::ptr::from_mut(&mut param) as usize as u64]))
}

/// Frees a semaphore.
pub fn delete_sema<K: Kernel>(id: i32) {
    K::syscall(number::DELETE_SEMA, &[id as u64]);
}

/// Adds one to a semaphore's count; negative when there is no such semaphore.
pub fn signal_sema<K: Kernel>(id: i32) -> i32 {
    answer(K::syscall(number::SIGNAL_SEMA, &[id as u64]))
}

/// Takes one from a semaphore's count, waiting while it is zero; negative when there is no such
/// semaphore.
pub fn wait_sema<K: Kernel>(id: i32) -> i32 {
    answer(K::syscall(number::WAIT_SEMA, &[id as u64]))
}

/// Takes one from a semaphore's count; negative when it is zero.
pub fn poll_sema<K: Kernel>(id: i32) -> i32 {
    answer(K::syscall(number::POLL_SEMA, &[id as u64]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_found_by_its_number_and_by_its_name() {
        assert_eq!(name(0x02), Some("SetGsCrt"));
        assert_eq!(name(-0x43), Some("iSignalSema"));
        assert_eq!(name(0x75), None);
        assert_eq!(number_of("GetMemorySize"), Some(0x7f));
        assert_eq!(number_of("_iGetThreadId"), Some(-0x2f));
        assert_eq!(number_of("printf"), None);
    }

    #[test]
    fn no_number_and_no_name_is_there_twice() {
        for (n, (number, name)) in NAMES.iter().enumerate() {
            assert!(NAMES[n + 1..].iter().all(|(other, other_name)| other != number && other_name != name), "{name}");
        }
    }
}
