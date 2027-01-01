//! The firmware's libraries a program calls: a module a library, with a [`crate::call::Function`]
//! for each function and the numbers its arguments take. A function is named as the firmware
//! names it, because the name is what its id is made from.
//!
//! An id of a thread, a semaphore, a file and so on is a positive word; a negative result is an
//! error of [`crate::error`].

/// Threads, semaphores, event flags, callbacks and the system's clock.
pub mod threadman {
    library! {
        "ThreadManForUser";
        /// Makes a thread that is not yet running; its id. `option` is null.
        fn sceKernelCreateThread(name: Text, entry: Code, priority: Word, stack_size: Word, attributes: Word, option: Pointer);
        /// Starts a thread: `size` bytes at `block` are copied to its stack, and its entry gets
        /// the size and the address of the copy.
        fn sceKernelStartThread(thread: Word, size: Word, block: Pointer);
        /// Ends the calling thread; it stays until it is deleted.
        fn sceKernelExitThread(status: Word);
        /// Ends the calling thread and deletes it.
        fn sceKernelExitDeleteThread(status: Word);
        /// Deletes a thread that has ended.
        fn sceKernelDeleteThread(thread: Word);
        /// Stops another thread and deletes it.
        fn sceKernelTerminateDeleteThread(thread: Word);
        /// Waits for a thread to end; `timeout` is the address of microseconds, or null.
        fn sceKernelWaitThreadEnd(thread: Word, timeout: Pointer);
        /// [`sceKernelWaitThreadEnd`], with callbacks run while it waits.
        fn sceKernelWaitThreadEndCB(thread: Word, timeout: Pointer);
        /// The calling thread's id.
        fn sceKernelGetThreadId();
        /// The calling thread's priority; a lower number runs first.
        fn sceKernelGetThreadCurrentPriority();
        /// Sets a thread's priority.
        fn sceKernelChangeThreadPriority(thread: Word, priority: Word);
        /// Puts the running thread of a priority behind the others of it; zero is the caller's.
        fn sceKernelRotateThreadReadyQueue(priority: Word);
        /// Sleeps until another thread wakes the caller.
        fn sceKernelSleepThread();
        /// [`sceKernelSleepThread`], with callbacks run while it sleeps.
        fn sceKernelSleepThreadCB();
        /// Wakes a sleeping thread.
        fn sceKernelWakeupThread(thread: Word);
        /// Sleeps for a number of microseconds.
        fn sceKernelDelayThread(microseconds: Word);
        /// [`sceKernelDelayThread`], with callbacks run while it sleeps.
        fn sceKernelDelayThreadCB(microseconds: Word);
        /// Makes a semaphore that counts from `initial` up to `most`; its id.
        fn sceKernelCreateSema(name: Text, attributes: Word, initial: Word, most: Word, option: Pointer);
        /// Deletes a semaphore.
        fn sceKernelDeleteSema(semaphore: Word);
        /// Adds to a semaphore's count.
        fn sceKernelSignalSema(semaphore: Word, count: Word);
        /// Waits until the count is at least `count` and takes that much.
        fn sceKernelWaitSema(semaphore: Word, count: Word, timeout: Pointer);
        /// [`sceKernelWaitSema`], with callbacks run while it waits.
        fn sceKernelWaitSemaCB(semaphore: Word, count: Word, timeout: Pointer);
        /// Takes `count` if the semaphore has it, and does not wait.
        fn sceKernelPollSema(semaphore: Word, count: Word);
        /// Fills in a record of a semaphore's state.
        fn sceKernelReferSemaStatus(semaphore: Word, status: Pointer);
        /// Makes an event flag, a word of bits threads wait on; its id.
        fn sceKernelCreateEventFlag(name: Text, attributes: Word, bits: Word, option: Pointer);
        /// Deletes an event flag.
        fn sceKernelDeleteEventFlag(flag: Word);
        /// Sets bits of an event flag.
        fn sceKernelSetEventFlag(flag: Word, bits: Word);
        /// Keeps only the bits of an event flag that are set in `bits`.
        fn sceKernelClearEventFlag(flag: Word, bits: Word);
        /// Waits for bits of an event flag, by the `WAIT_*` mode; `out` gets the bits as they were.
        fn sceKernelWaitEventFlag(flag: Word, bits: Word, mode: Word, out: Pointer, timeout: Pointer);
        /// [`sceKernelWaitEventFlag`], with callbacks run while it waits.
        fn sceKernelWaitEventFlagCB(flag: Word, bits: Word, mode: Word, out: Pointer, timeout: Pointer);
        /// Looks at an event flag as a wait would, and does not wait.
        fn sceKernelPollEventFlag(flag: Word, bits: Word, mode: Word, out: Pointer);
        /// Makes a callback: code the system runs in the thread that made it; its id.
        fn sceKernelCreateCallback(name: Text, function: Code, argument: Pointer);
        /// Deletes a callback.
        fn sceKernelDeleteCallback(callback: Word);
        /// Asks for a callback to be run.
        fn sceKernelNotifyCallback(callback: Word, argument: Word);
        /// Runs the caller's callbacks that are due.
        fn sceKernelCheckCallback();
        /// Microseconds since the system started.
        fn sceKernelGetSystemTimeWide() -> Wide;
        /// The low 32 bits of [`sceKernelGetSystemTimeWide`].
        fn sceKernelGetSystemTimeLow();
        /// [`sceKernelGetSystemTimeWide`] into the 64-bit word at `clock`.
        fn sceKernelGetSystemTime(clock: Pointer);
    }

    /// The thread attribute of a user-mode thread.
    pub const THREAD_USER: u32 = 0x8000_0000;
    /// The thread attribute that lets a thread use the vector unit.
    pub const THREAD_VFPU: u32 = 0x4000;
    /// The priority a program's first thread has.
    pub const PRIORITY_USUAL: u32 = 32;
    /// The event flag attribute that lets more than one thread wait.
    pub const EVENT_MANY_WAITERS: u32 = 0x200;
    /// The wait that wants every bit asked for.
    pub const WAIT_AND: u32 = 0;
    /// The wait that wants any bit asked for.
    pub const WAIT_OR: u32 = 1;
    /// Added to a wait's mode: the flag's bits are all cleared when the wait ends.
    pub const WAIT_CLEAR: u32 = 0x20;
}

/// Files and directories. A path is `device:/directory/name`.
pub mod io {
    library! {
        "IoFileMgrForUser";
        /// Opens a file with the `O_*` flags; its descriptor.
        fn sceIoOpen(path: Text, flags: Word, mode: Word);
        /// Closes a file.
        fn sceIoClose(file: Word);
        /// Reads up to `size` bytes; the bytes read.
        fn sceIoRead(file: Word, buffer: Pointer, size: Word);
        /// Writes `size` bytes; the bytes written.
        fn sceIoWrite(file: Word, buffer: Pointer, size: Word);
        /// Moves a file's position by the `SEEK_*` rule; the new position.
        fn sceIoLseek(file: Word, offset: Wide, whence: Word) -> Wide;
        /// [`sceIoLseek`] with 32-bit positions.
        fn sceIoLseek32(file: Word, offset: Word, whence: Word);
        /// Deletes a file.
        fn sceIoRemove(path: Text);
        /// Makes a directory.
        fn sceIoMkdir(path: Text, mode: Word);
        /// Deletes an empty directory.
        fn sceIoRmdir(path: Text);
        /// Renames a file or a directory.
        fn sceIoRename(old: Text, new: Text);
        /// Opens a directory to list it; its descriptor.
        fn sceIoDopen(path: Text);
        /// Fills in the next entry: more than zero for an entry, zero after the last.
        fn sceIoDread(directory: Word, entry: Pointer);
        /// Closes a directory.
        fn sceIoDclose(directory: Word);
        /// Fills in the status of the file at a path.
        fn sceIoGetstat(path: Text, status: Pointer);
        /// Sets the directory a path with no device starts from.
        fn sceIoChdir(path: Text);
        /// Sends a command to a device's driver.
        fn sceIoDevctl(device: Text, command: Word, input: Pointer, input_size: Word, output: Pointer, output_size: Word);
    }

    /// The file is read.
    pub const O_RDONLY: u32 = 0x0001;
    /// The file is written.
    pub const O_WRONLY: u32 = 0x0002;
    /// The file is read and written.
    pub const O_RDWR: u32 = 0x0003;
    /// Every write goes to the end.
    pub const O_APPEND: u32 = 0x0100;
    /// The file is made when it is not there.
    pub const O_CREAT: u32 = 0x0200;
    /// The file is emptied.
    pub const O_TRUNC: u32 = 0x0400;
    /// With [`O_CREAT`]: the open fails when the file is there.
    pub const O_EXCL: u32 = 0x0800;
    /// A seek from the start.
    pub const SEEK_SET: u32 = 0;
    /// A seek from the position.
    pub const SEEK_CUR: u32 = 1;
    /// A seek from the end.
    pub const SEEK_END: u32 = 2;
    /// The descriptors a program starts with: its input, its output and its errors.
    pub const STDIN: u32 = 0;
    pub const STDOUT: u32 = 1;
    pub const STDERR: u32 = 2;
    /// The bit of a status' mode that says a directory.
    pub const MODE_DIRECTORY: u32 = 0x1000;

    /// The size of a file's status: the mode, the attributes, the 64-bit size, three times of 16
    /// bytes each and six words of the driver's.
    pub const STAT_SIZE: usize = 88;
    /// Where a status has its mode and its size.
    pub const STAT_MODE: usize = 0;
    pub const STAT_LENGTH: usize = 8;
    /// The size of a directory entry: a status, a name of 256 bytes that ends in zero, and two
    /// words of the driver's.
    pub const DIRENT_SIZE: usize = STAT_SIZE + DIRENT_NAME_SIZE + 8;
    /// Where an entry has its name, and the name's bytes.
    pub const DIRENT_NAME: usize = STAT_SIZE;
    pub const DIRENT_NAME_SIZE: usize = 256;
}

/// The display: which memory it shows, and the vertical blank.
pub mod display {
    library! {
        "sceDisplay";
        /// Sets the display's mode and size; mode zero is the console's own screen.
        fn sceDisplaySetMode(mode: Word, width: Word, height: Word);
        /// Writes the mode, the width and the height to three words.
        fn sceDisplayGetMode(mode: Pointer, width: Pointer, height: Pointer);
        /// Names the frame buffer the display shows: its first pixel, its width in pixels from
        /// one row to the next, its `FORMAT_*`, and whether now or at the next blank.
        fn sceDisplaySetFrameBuf(top: Pointer, buffer_width: Word, format: Word, sync: Word);
        /// Writes the frame buffer's address, width and format to three words.
        fn sceDisplayGetFrameBuf(top: Pointer, buffer_width: Pointer, format: Pointer, sync: Word);
        /// Waits for the start of the next vertical blank.
        fn sceDisplayWaitVblankStart();
        /// [`sceDisplayWaitVblankStart`], with callbacks run while it waits.
        fn sceDisplayWaitVblankStartCB();
        /// Waits for the vertical blank, and not at all inside one.
        fn sceDisplayWaitVblank();
        /// [`sceDisplayWaitVblank`], with callbacks run while it waits.
        fn sceDisplayWaitVblankCB();
        /// The vertical blanks since the system started.
        fn sceDisplayGetVcount();
        /// Whether the display is in its vertical blank.
        fn sceDisplayIsVblank();
    }

    /// The picture's size, and the width of the buffer programs give it: a power of two.
    pub const WIDTH: u32 = 480;
    pub const HEIGHT: u32 = 272;
    pub const BUFFER_WIDTH: u32 = 512;
    /// 16 bits: five of blue on top, six of green, five of red.
    pub const FORMAT_565: u32 = 0;
    /// 16 bits: one of alpha on top, then five each of blue, green and red.
    pub const FORMAT_5551: u32 = 1;
    /// 16 bits: four each of alpha, blue, green and red.
    pub const FORMAT_4444: u32 = 2;
    /// 32 bits: eight each of alpha, blue, green and red; in memory red is the first byte.
    pub const FORMAT_8888: u32 = 3;
    /// The frame buffer changes at once.
    pub const SYNC_NOW: u32 = 0;
    /// The frame buffer changes at the next vertical blank.
    pub const SYNC_NEXT_FRAME: u32 = 1;
    /// Frames a second, in thousandths.
    pub const REFRESH_MHZ: u32 = 59_940;
}

/// The graphics engine: its memory and its queue of display lists. The lists' words are
/// [`crate::ge`]'s.
pub mod ge {
    library! {
        "sceGe_user";
        /// The address of the video memory.
        fn sceGeEdramGetAddr() -> Address;
        /// The size of the video memory.
        fn sceGeEdramGetSize();
        /// Puts a list at the end of the queue; its id. The engine runs it up to `stall`, or to
        /// its end when `stall` is null.
        fn sceGeListEnQueue(list: Pointer, stall: Pointer, callbacks: Word, argument: Pointer);
        /// [`sceGeListEnQueue`] at the front of the queue.
        fn sceGeListEnQueueHead(list: Pointer, stall: Pointer, callbacks: Word, argument: Pointer);
        /// Takes a list that has not started out of the queue.
        fn sceGeListDeQueue(list: Word);
        /// Moves the address a list stops at.
        fn sceGeListUpdateStallAddr(list: Word, stall: Pointer);
        /// Waits for a list to finish (mode zero), or tells its state (mode one).
        fn sceGeListSync(list: Word, mode: Word);
        /// Waits for the whole queue to finish (mode zero), or tells its state (mode one).
        fn sceGeDrawSync(mode: Word);
        /// Registers the code the engine's signal and finish interrupts call; its id.
        fn sceGeSetCallback(callbacks: Pointer);
        /// Takes registered callbacks away.
        fn sceGeUnsetCallback(callbacks: Word);
        /// The word the engine last had for a command.
        fn sceGeGetCmd(command: Word);
        /// Copies one of the engine's matrices out.
        fn sceGeGetMtx(which: Word, matrix: Pointer);
        /// Copies the engine's state out.
        fn sceGeSaveContext(context: Pointer);
        /// Puts a saved state back.
        fn sceGeRestoreContext(context: Pointer);
        /// Stops the list that is running.
        fn sceGeBreak(mode: Word, parameter: Pointer);
        /// Lets a stopped list go on.
        fn sceGeContinue();
    }
}

/// The controller: the buttons and the stick.
pub mod ctrl {
    library! {
        "sceCtrl";
        /// Sets how often the controller is read; zero is once a frame. The setting before.
        fn sceCtrlSetSamplingCycle(cycle: Word);
        /// Writes the sampling cycle to a word.
        fn sceCtrlGetSamplingCycle(cycle: Pointer);
        /// Sets whether the stick is read, a `MODE_*`. The setting before.
        fn sceCtrlSetSamplingMode(mode: Word);
        /// Writes the sampling mode to a word.
        fn sceCtrlGetSamplingMode(mode: Pointer);
        /// Copies the latest `count` samples out and does not wait; a set bit is a held button.
        fn sceCtrlPeekBufferPositive(data: Pointer, count: Word);
        /// [`sceCtrlPeekBufferPositive`] with a clear bit for a held button.
        fn sceCtrlPeekBufferNegative(data: Pointer, count: Word);
        /// Waits for the next sample, then copies `count` out.
        fn sceCtrlReadBufferPositive(data: Pointer, count: Word);
        /// [`sceCtrlReadBufferPositive`] with a clear bit for a held button.
        fn sceCtrlReadBufferNegative(data: Pointer, count: Word);
        /// Copies out which buttons went down and up since the last read of the latch.
        fn sceCtrlPeekLatch(latch: Pointer);
        /// [`sceCtrlPeekLatch`], and starts the latch again.
        fn sceCtrlReadLatch(latch: Pointer);
    }

    /// Only the buttons are read.
    pub const MODE_DIGITAL: u32 = 0;
    /// The stick is read too.
    pub const MODE_ANALOG: u32 = 1;

    /// The size of one sample: a time, the buttons, the stick's two bytes and six more.
    pub const DATA_SIZE: usize = 16;
    /// Where a sample has its buttons and its stick: across, then down, each 0 to 255 with 128
    /// the middle.
    pub const DATA_BUTTONS: usize = 4;
    pub const DATA_STICK: usize = 8;

    /// The buttons' bits.
    pub const SELECT: u32 = 0x0001;
    pub const START: u32 = 0x0008;
    pub const UP: u32 = 0x0010;
    pub const RIGHT: u32 = 0x0020;
    pub const DOWN: u32 = 0x0040;
    pub const LEFT: u32 = 0x0080;
    pub const LEFT_TRIGGER: u32 = 0x0100;
    pub const RIGHT_TRIGGER: u32 = 0x0200;
    pub const TRIANGLE: u32 = 0x1000;
    pub const CIRCLE: u32 = 0x2000;
    pub const CROSS: u32 = 0x4000;
    pub const SQUARE: u32 = 0x8000;
}

/// Sound: eight channels that each play buffers of 16-bit samples at 44100 a second, and one
/// output at a rate the program picks.
pub mod audio {
    library! {
        "sceAudio";
        /// Takes a channel, or any free one for [`NEXT_CHANNEL`], to play buffers of `samples`
        /// moments in a `FORMAT_*`; the channel.
        fn sceAudioChReserve(channel: Word, samples: Word, format: Word);
        /// Gives a channel back.
        fn sceAudioChRelease(channel: Word);
        /// Hands a channel a buffer at one volume, and does not wait: [`CHANNEL_BUSY`] while the
        /// buffer before is playing.
        fn sceAudioOutput(channel: Word, volume: Word, buffer: Pointer);
        /// [`sceAudioOutput`], waiting for the buffer before to be played.
        fn sceAudioOutputBlocking(channel: Word, volume: Word, buffer: Pointer);
        /// [`sceAudioOutput`] with a volume for each side.
        fn sceAudioOutputPanned(channel: Word, left: Word, right: Word, buffer: Pointer);
        /// [`sceAudioOutputBlocking`] with a volume for each side.
        fn sceAudioOutputPannedBlocking(channel: Word, left: Word, right: Word, buffer: Pointer);
        /// Sets how many moments a channel's buffers hold.
        fn sceAudioSetChannelDataLen(channel: Word, samples: Word);
        /// Sets a channel's format.
        fn sceAudioChangeChannelConfig(channel: Word, format: Word);
        /// Sets a channel's volumes.
        fn sceAudioChangeChannelVolume(channel: Word, left: Word, right: Word);
        /// The moments of a channel's buffer that are still to play.
        fn sceAudioGetChannelRestLen(channel: Word);
        /// [`sceAudioGetChannelRestLen`] under its other name.
        fn sceAudioGetChannelRestLength(channel: Word);
        /// Takes the output at a rate of the program's own.
        fn sceAudioSRCChReserve(samples: Word, rate: Word, channels: Word);
        /// Gives that output back.
        fn sceAudioSRCChRelease();
        /// Hands that output a buffer and waits for the one before.
        fn sceAudioSRCOutputBlocking(volume: Word, buffer: Pointer);
        /// Takes the same output at 44100 a second.
        fn sceAudioOutput2Reserve(samples: Word);
        /// Gives it back.
        fn sceAudioOutput2Release();
        /// Hands it a buffer and waits for the one before.
        fn sceAudioOutput2OutputBlocking(volume: Word, buffer: Pointer);
    }

    /// The channels a program can take.
    pub const CHANNELS: u32 = 8;
    /// The channel number that asks for any free one.
    pub const NEXT_CHANNEL: u32 = 0xffff_ffff;
    /// The samples a second a channel plays.
    pub const RATE: u32 = 44_100;
    /// Two samples a moment, left then right.
    pub const FORMAT_STEREO: u32 = 0;
    /// One sample a moment.
    pub const FORMAT_MONO: u32 = 0x10;
    /// The full volume of a side.
    pub const VOLUME_MAX: u32 = 0x8000;
    /// The channel still plays the buffer before.
    pub const CHANNEL_BUSY: u32 = 0x8026_0002;
    /// The channel is not one the program took.
    pub const INVALID_CHANNEL: u32 = 0x8026_0003;
    /// Every channel is taken.
    pub const NO_CHANNELS: u32 = 0x8026_0005;
}

/// Memory: blocks of a partition.
pub mod sysmem {
    library! {
        "SysMemUserForUser";
        /// The size of the largest block that can be had.
        fn sceKernelMaxFreeMemSize();
        /// All the free memory, in however many pieces.
        fn sceKernelTotalFreeMemSize();
        /// Takes a block of a partition, placed by a `BLOCK_*` rule; its id.
        fn sceKernelAllocPartitionMemory(partition: Word, name: Text, placement: Word, size: Word, address: Pointer);
        /// Gives a block back.
        fn sceKernelFreePartitionMemory(block: Word);
        /// The address of a block.
        fn sceKernelGetBlockHeadAddr(block: Word) -> Address;
        /// The firmware's version, a byte a part.
        fn sceKernelDevkitVersion();
    }

    /// The partition a user program's memory is in.
    pub const PARTITION_USER: u32 = 2;
    /// The block goes at the lowest free address.
    pub const BLOCK_LOW: u32 = 0;
    /// The block goes at the highest free address.
    pub const BLOCK_HIGH: u32 = 1;
    /// The block goes at the address given.
    pub const BLOCK_AT: u32 = 2;
}

/// Leaving the program.
pub mod loadexec {
    library! {
        "LoadExecForUser";
        /// Ends the program and goes back to the menu.
        fn sceKernelExitGame();
        /// Names the callback the system runs when the user asks to leave.
        fn sceKernelRegisterExitCallback(callback: Word);
        /// Ends the program and starts another.
        fn sceKernelLoadExec(path: Text, parameters: Pointer);
    }
}

/// Other modules: loading, starting and stopping them.
pub mod modulemgr {
    library! {
        "ModuleMgrForUser";
        /// Loads a module from a file; its id.
        fn sceKernelLoadModule(path: Text, flags: Word, option: Pointer);
        /// Starts a loaded module with an argument block; `status` gets what its start returned.
        fn sceKernelStartModule(module: Word, size: Word, block: Pointer, status: Pointer, option: Pointer);
        /// Stops a module.
        fn sceKernelStopModule(module: Word, size: Word, block: Pointer, status: Pointer, option: Pointer);
        /// Unloads a stopped module.
        fn sceKernelUnloadModule(module: Word);
        /// Stops and unloads the calling module.
        fn sceKernelSelfStopUnloadModule(unknown: Word, size: Word, block: Pointer);
        /// Stops and unloads the calling module, with a status and an option.
        fn sceKernelStopUnloadSelfModule(size: Word, block: Pointer, status: Pointer, option: Pointer);
    }
}

/// The processor's caches and the C library's clock.
pub mod utils {
    library! {
        "UtilsForUser";
        /// Writes the whole data cache out to memory.
        fn sceKernelDcacheWritebackAll();
        /// Writes the whole data cache out and empties it.
        fn sceKernelDcacheWritebackInvalidateAll();
        /// Writes the data cache's lines of a range out.
        fn sceKernelDcacheWritebackRange(address: Pointer, size: Word);
        /// Writes the data cache's lines of a range out and empties them.
        fn sceKernelDcacheWritebackInvalidateRange(address: Pointer, size: Word);
        /// Empties the data cache's lines of a range without writing them.
        fn sceKernelDcacheInvalidateRange(address: Pointer, size: Word);
        /// Empties the whole instruction cache.
        fn sceKernelIcacheInvalidateAll();
        /// Empties the instruction cache's lines of a range.
        fn sceKernelIcacheInvalidateRange(address: Pointer, size: Word);
        /// Microseconds the system has run, as the C library's `clock`.
        fn sceKernelLibcClock();
        /// Seconds since 1970, also written to `time` when it is not null.
        fn sceKernelLibcTime(time: Pointer);
        /// The time of day as seconds and microseconds.
        fn sceKernelLibcGettimeofday(time: Pointer, zone: Pointer);
        /// Seeds a random number generator's state.
        fn sceKernelUtilsMt19937Init(state: Pointer, seed: Word);
        /// The generator's next number.
        fn sceKernelUtilsMt19937UInt(state: Pointer);
    }
}

/// The calendar clock.
pub mod rtc {
    library! {
        "sceRtc";
        /// The clock's ticks in a second.
        fn sceRtcGetTickResolution();
        /// Writes the clock's ticks now to a 64-bit word.
        fn sceRtcGetCurrentTick(tick: Pointer);
        /// Fills in the date and time now, for a time zone in minutes.
        fn sceRtcGetCurrentClock(time: Pointer, zone: Word);
        /// Fills in the date and time now where the console is set to be.
        fn sceRtcGetCurrentClockLocalTime(time: Pointer);
        /// Turns a date and time into ticks.
        fn sceRtcGetTick(time: Pointer, tick: Pointer);
        /// Turns ticks into a date and time.
        fn sceRtcSetTick(time: Pointer, tick: Pointer);
    }
}

/// Power: the clocks' speeds and the battery.
pub mod power {
    library! {
        "scePower";
        /// Sets the megahertz of the clock generator, the processor and the bus.
        fn scePowerSetClockFrequency(generator: Word, processor: Word, bus: Word);
        /// The processor's megahertz.
        fn scePowerGetCpuClockFrequency();
        /// The bus' megahertz.
        fn scePowerGetBusClockFrequency();
        /// Whether a battery is in.
        fn scePowerIsBatteryExist();
        /// Whether the console runs from the mains.
        fn scePowerIsPowerOnline();
        /// The battery's charge, in hundredths.
        fn scePowerGetBatteryLifePercent();
        /// Names a callback for changes of the power's state, in a slot.
        fn scePowerRegisterCallback(slot: Word, callback: Word);
        /// Empties a slot.
        fn scePowerUnregisterCallback(slot: Word);
        /// Tells the system the program is in use, so it does not dim or sleep.
        fn scePowerTick(kind: Word);
    }
}

/// Every library declared here, by its name.
pub const ALL: &[(&str, &[crate::call::Function])] = &[
    (threadman::LIBRARY, threadman::ALL),
    (io::LIBRARY, io::ALL),
    (display::LIBRARY, display::ALL),
    (ge::LIBRARY, ge::ALL),
    (ctrl::LIBRARY, ctrl::ALL),
    (audio::LIBRARY, audio::ALL),
    (sysmem::LIBRARY, sysmem::ALL),
    (loadexec::LIBRARY, loadexec::ALL),
    (modulemgr::LIBRARY, modulemgr::ALL),
    (utils::LIBRARY, utils::ALL),
    (rtc::LIBRARY, rtc::ALL),
    (power::LIBRARY, power::ALL),
];

/// The function of `library` with this id, among those declared here.
pub fn find(library: &str, id: u32) -> Option<&'static crate::call::Function> {
    ALL.iter().find(|(name, _)| *name == library)?.1.iter().find(|function| function.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call::Returns;

    #[test]
    fn every_function_fits_the_eight_argument_registers_and_has_one_id_in_its_library() {
        for (library, functions) in ALL {
            for (n, function) in functions.iter().enumerate() {
                assert_eq!(function.library, *library);
                assert!(function.registers() <= 8, "{}", function.name);
                assert_eq!(function.id, crate::nid::nid(function.name));
                assert!(functions[..n].iter().all(|other| other.id != function.id), "{}", function.name);
                assert_eq!(find(library, function.id), Some(function));
            }
        }
        assert_eq!(find("sceCtrl", 1), None);
        assert_eq!(find("no such library", io::sceIoOpen.id), None);
    }

    #[test]
    fn a_declaration_keeps_its_arguments() {
        assert_eq!(io::sceIoLseek.registers(), 5);
        assert_eq!(
            (io::sceIoLseek.returns, io::sceIoRead.returns, ge::sceGeEdramGetAddr.returns),
            (Returns::Wide, Returns::Word, Returns::Address)
        );
        assert_eq!(display::sceDisplaySetFrameBuf.params.len(), 4);
        assert_eq!(display::sceDisplaySetFrameBuf.params[1].name, "buffer_width");
        assert_eq!(io::sceIoWrite.id, 0x42ec_03ac);
    }
}
