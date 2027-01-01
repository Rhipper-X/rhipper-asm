//! The kernel's calls, by their numbers: the number is in `r11`, the arguments are in `r3` to
//! `r10`, and `r3` gets what the call gives, zero or a negative error. A call that puts its thread
//! to wait gives its value when the wait ends.
//!
//! A number that is not here stops the run and says so: what the system software asks for is
//! added as it asks.

use std::collections::VecDeque;

#[allow(clippy::wildcard_imports)]
use super::kernel::errors::*;
use super::kernel::{ENTER, ENTERS, Kernel, State, TIME_BASE, Wait, failed};
use super::memory::PAGE;
use super::objects::{Object, kind};

/// The seconds from 1970 to the day the console's clock starts at, the first of 2007.
const CLOCK_STARTS: u64 = 1_167_609_600;
/// The memory a process may ask for.
const USER_MEMORY: u64 = 0x0d50_0000;
/// The key of shared memory that is not shared by a key.
const NO_KEY: u64 = 0xffff_0000_0000_0000;
/// What asks for pages of a mebibyte.
const LARGE_PAGES: u64 = 0x400;

/// The name of a call, for a trace.
fn name(number: u64) -> &'static str {
    match number {
        1 => "sys_process_getpid",
        22 | 26 => "sys_process_exit",
        41 => "sys_ppu_thread_exit",
        43 => "sys_ppu_thread_yield",
        44 => "sys_ppu_thread_join",
        45 => "sys_ppu_thread_detach",
        46 => "sys_ppu_thread_get_join_state",
        47 => "sys_ppu_thread_set_priority",
        48 => "sys_ppu_thread_get_priority",
        49 => "sys_ppu_thread_get_stack_information",
        52 => "sys_ppu_thread_create",
        53 => "sys_ppu_thread_start",
        56 => "sys_ppu_thread_rename",
        70 => "sys_timer_create",
        71 => "sys_timer_destroy",
        73 => "sys_timer_start",
        74 => "sys_timer_stop",
        75 => "sys_timer_connect_event_queue",
        76 => "sys_timer_disconnect_event_queue",
        82 => "sys_event_flag_create",
        83 => "sys_event_flag_destroy",
        85 => "sys_event_flag_wait",
        86 => "sys_event_flag_trywait",
        87 => "sys_event_flag_set",
        90 => "sys_semaphore_create",
        91 => "sys_semaphore_destroy",
        92 => "sys_semaphore_wait",
        93 => "sys_semaphore_trywait",
        94 => "sys_semaphore_post",
        95 => "sys_lwmutex_create",
        96 => "sys_lwmutex_destroy",
        97 => "sys_lwmutex_lock",
        98 => "sys_lwmutex_unlock",
        99 => "sys_lwmutex_trylock",
        100 => "sys_mutex_create",
        101 => "sys_mutex_destroy",
        102 => "sys_mutex_lock",
        103 => "sys_mutex_trylock",
        104 => "sys_mutex_unlock",
        105 => "sys_cond_create",
        106 => "sys_cond_destroy",
        107 => "sys_cond_wait",
        108 => "sys_cond_signal",
        109 => "sys_cond_signal_all",
        110 => "sys_cond_signal_to",
        111 => "sys_lwcond_create",
        112 => "sys_lwcond_destroy",
        113 => "sys_lwcond_queue_wait",
        114 => "sys_semaphore_get_value",
        115 => "sys_lwcond_signal",
        116 => "sys_lwcond_signal_all",
        117 => "sys_lwmutex_unlock2",
        118 => "sys_event_flag_clear",
        120 => "sys_rwlock_create",
        121 => "sys_rwlock_destroy",
        122 => "sys_rwlock_rlock",
        123 => "sys_rwlock_tryrlock",
        124 => "sys_rwlock_runlock",
        125 => "sys_rwlock_wlock",
        126 => "sys_rwlock_trywlock",
        127 => "sys_rwlock_wunlock",
        128 => "sys_event_queue_create",
        129 => "sys_event_queue_destroy",
        130 => "sys_event_queue_receive",
        131 => "sys_event_queue_tryreceive",
        133 => "sys_event_queue_drain",
        134 => "sys_event_port_create",
        135 => "sys_event_port_destroy",
        136 => "sys_event_port_connect_local",
        137 => "sys_event_port_disconnect",
        138 => "sys_event_port_send",
        139 => "sys_event_flag_get",
        141 => "sys_timer_usleep",
        142 => "sys_timer_sleep",
        145 => "sys_time_get_current_time",
        147 => "sys_time_get_timebase_frequency",
        348 => "sys_memory_allocate",
        349 => "sys_memory_free",
        351 => "sys_memory_get_page_attribute",
        352 => "sys_memory_get_user_memory_size",
        403 => "sys_tty_write",
        461 => "sys_prx_get_module_id_by_address",
        480 => "sys_prx_load_module",
        481 => "sys_prx_start_module",
        484 => "sys_prx_register_module",
        486 => "sys_prx_register_library",
        496 => "sys_prx_get_module_id_by_name",
        801 => "sys_fs_open",
        802 => "sys_fs_read",
        803 => "sys_fs_write",
        804 => "sys_fs_close",
        805 => "sys_fs_opendir",
        806 => "sys_fs_readdir",
        807 => "sys_fs_closedir",
        808 => "sys_fs_stat",
        809 => "sys_fs_fstat",
        811 => "sys_fs_mkdir",
        812 => "sys_fs_rename",
        813 => "sys_fs_rmdir",
        814 => "sys_fs_unlink",
        818 => "sys_fs_lseek",
        _ => "?",
    }
}

impl Kernel {
    /// Answers the call the running thread made.
    #[allow(clippy::too_many_lines)]
    pub(super) fn call(&mut self, number: u64) -> Result<(), String> {
        let thread = self.current;
        let a: [u64; 8] = std::array::from_fn(|n| self.arg(n));
        let id = a[0] as u32;
        let timeout = a[1];
        // `RAS_PS3_CALLS` has a run say every call of the kernel: the process, the thread, the
        // call and its first four arguments, then where it was made and where that returns
        // to. Two runs are compared by it.
        if std::env::var_os("RAS_PS3_CALLS").is_some() {
            let ppu = &self.threads[thread].ppu;
            eprintln!(
                "call: {} {thread} {number} {:x} {:x} {:x} {:x} at {:x} < {:x}",
                self.process, a[0], a[1], a[2], a[3], ppu.pc, ppu.lr
            );
        }
        let value: Option<u64> = match number {
            // The kernel's library has set itself up and goes on to the program: it is entered
            // with the registers a program starts with, whatever the library left in them.
            ENTER => {
                let entry = self.memory.u64(ENTERS + 48 + 64).unwrap_or(0);
                let Some(code) = self.memory.u32(entry as u32) else { return Err("the program's entry is not mapped".to_owned()) };
                let given: [u64; 8] = std::array::from_fn(|n| self.memory.u64(ENTERS + 48 + 8 * n as u32).unwrap_or(0));
                let ppu = &mut self.threads[thread].ppu;
                ppu.r[3..11].copy_from_slice(&given);
                (ppu.r[2], ppu.r[11], ppu.r[12], ppu.pc) = (entry, entry, 0x10_0000, code);
                return Ok(());
            }
            1 => Some(u64::from(self.process)),
            18 => Some(u64::from(self.parent)),
            3 | 22 | 26 => {
                self.end(self.process, a[0]);
                None
            }
            // A program as a process of its own: where its id goes, its first thread's priority,
            // and a block that starts with the address of its path, then its arguments' and its
            // environment's addresses, each list ended by a zero.
            21 => {
                let mut texts = [Vec::new(), Vec::new()];
                let mut at = a[3] as u32 + 8;
                for list in &mut texts {
                    while let Some(text) = self.memory.u64(at).filter(|&text| text != 0) {
                        list.push(self.path(text).ok_or("a new process's argument is not mapped")?);
                        at += 8;
                    }
                    at += 8;
                }
                let path = self.memory.u64(a[3] as u32).and_then(|path| self.path(path)).ok_or("a new process's path is not mapped")?;
                if self.trace {
                    eprintln!("starts {path} {texts:?}");
                }
                if self.host(&path).is_none_or(|(host, _)| !host.is_file()) {
                    Some(failed(ENOENT))
                } else {
                    let [arguments, environment] = texts;
                    let id = self.process(&path, &arguments, &environment, a[1] as i32)?;
                    self.memory.set_u32(a[0] as u32, id);
                    Some(0)
                }
            }
            // --- threads ---
            41 => {
                self.finish(thread, a[0]);
                None
            }
            43 => {
                self.left = 0;
                Some(0)
            }
            44 => match self.thread(id) {
                None => Some(failed(ESRCH)),
                Some(other) if other == thread => Some(failed(super::kernel::errors::EDEADLK)),
                Some(other) if !self.threads[other].joinable => Some(failed(EINVAL)),
                Some(other) if self.threads[other].state == State::Done => {
                    self.memory.set_u64(a[1] as u32, self.threads[other].result);
                    self.threads[other].joinable = false;
                    Some(0)
                }
                Some(_) => {
                    self.wait(Wait::Join(id), 0);
                    None
                }
            },
            45 => self.with_thread(id, |thread| thread.joinable = false),
            46 => {
                let joinable = self.threads[thread].joinable;
                self.memory.set_u32(a[0] as u32, u32::from(joinable));
                Some(0)
            }
            47 => self.with_thread(id, |thread| thread.priority = a[1] as i32),
            48 => match self.thread(id) {
                Some(other) => {
                    self.memory.set_u32(a[1] as u32, self.threads[other].priority as u32);
                    Some(0)
                }
                None => Some(failed(ESRCH)),
            },
            49 => {
                let (stack, size) = self.threads[thread].stack;
                self.memory.set_u32(a[0] as u32, stack);
                self.memory.set_u32(a[0] as u32 + 4, size);
                Some(0)
            }
            52 => {
                let (Some(entry), Some(tls)) = (self.memory.u32(a[1] as u32), self.memory.u32(a[1] as u32 + 4)) else {
                    return Err("a thread's parameters are not mapped".to_owned());
                };
                let name = if a[7] == 0 { String::new() } else { self.memory.text(a[7] as u32, 28).unwrap_or_default() };
                let made = self.spawn(entry, &name, a[4] as i32, a[5] as u32, a[6] & 1 != 0)?;
                let new = &mut self.threads[made];
                (new.ppu.r[3], new.ppu.r[4], new.ppu.r[13]) = (a[2], a[3], u64::from(tls));
                let new = new.id;
                self.memory.set_u64(a[0] as u32, u64::from(new));
                Some(0)
            }
            53 => match self.thread(id) {
                Some(other) if self.threads[other].state == State::New => {
                    self.threads[other].state = State::Ready;
                    Some(0)
                }
                Some(_) => Some(failed(super::kernel::errors::EBUSY)),
                None => Some(failed(ESRCH)),
            },
            56 => Some(0),
            // --- time ---
            70 => self.made(kind::TIMER, Object::Timer { queue: None, name: 0, data: [0; 2], next: None, period: 0 }, a[0]),
            71 => self.destroy(id, kind::TIMER),
            73 => {
                let now = self.time;
                match self.objects.get_mut(&id) {
                    // The first time is by the console's clock, in microseconds since it started.
                    Some(Object::Timer { next, period, .. }) => {
                        (*next, *period) = (Some((a[1] * 1000).max(now)), a[2] * 1000);
                        Some(0)
                    }
                    _ => Some(failed(ESRCH)),
                }
            }
            74 => match self.objects.get_mut(&id) {
                Some(Object::Timer { next, .. }) => {
                    *next = None;
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            75 | 76 => match self.objects.get_mut(&id) {
                Some(Object::Timer { queue, name, data, .. }) => {
                    *queue = (number == 75).then_some(a[1] as u32);
                    (*name, *data) = (if a[2] == 0 { 1 << 32 | u64::from(id) } else { a[2] }, [a[3], a[4]]);
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            141 | 142 => {
                let microseconds = if number == 141 { a[0] } else { a[0].saturating_mul(1_000_000) };
                if microseconds == 0 {
                    self.left = 0;
                    Some(0)
                } else {
                    self.wait(Wait::Sleep, microseconds);
                    None
                }
            }
            145 => {
                self.memory.set_u64(a[0] as u32, CLOCK_STARTS + self.time / 1_000_000_000);
                self.memory.set_u64(a[1] as u32, self.time % 1_000_000_000);
                Some(0)
            }
            147 => Some(TIME_BASE),
            // The clock the battery keeps, which counts its seconds from the first of 2000.
            119 => {
                self.memory.set_u64(a[0] as u32, CLOCK_STARTS - 946_684_800 + self.time / 1_000_000_000);
                Some(0)
            }
            // The clock is the world's, with no summer time; setting either is taken and dropped.
            144 => {
                self.memory.set_u32(a[0] as u32, 0);
                self.memory.set_u32(a[1] as u32, 0);
                Some(0)
            }
            143 | 146 => Some(0),
            // --- what threads wait on ---
            82 => {
                let (key, how) = self.sharing(a[1], 4, 8, 16);
                self.keyed(kind::FLAG, key, how, Object::Flag { pattern: a[2], waiters: Vec::new() }, a[0])
            }
            83 => self.destroy(id, kind::FLAG),
            85 => self.flag_wait(id, a[1], a[2] as u32, a[3], a[4], true),
            86 => self.flag_wait(id, a[1], a[2] as u32, a[3], 0, false),
            87 => self.flag_set(id, a[1]),
            118 | 139 => match self.objects.get_mut(&id) {
                Some(Object::Flag { pattern, .. }) if number == 118 => {
                    *pattern &= a[1];
                    Some(0)
                }
                Some(Object::Flag { pattern, .. }) => {
                    let pattern = *pattern;
                    self.memory.set_u64(a[1] as u32, pattern);
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            90 => {
                let protocol = self.memory.u32(a[1] as u32).unwrap_or(1);
                let (key, how) = self.sharing(a[1], 4, 8, 16);
                let new = Object::Semaphore { protocol, value: a[2] as i32, most: a[3] as i32, waiters: Vec::new() };
                self.keyed(kind::SEMAPHORE, key, how, new, a[0])
            }
            91 => self.destroy(id, kind::SEMAPHORE),
            92 => self.semaphore_wait(id, timeout, true),
            93 => self.semaphore_wait(id, 0, false),
            94 => self.semaphore_post(id, a[1] as i32),
            114 => match self.objects.get(&id) {
                Some(Object::Semaphore { value, .. }) => {
                    let value = *value;
                    self.memory.set_u32(a[1] as u32, value as u32);
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            95 => self.made(kind::LIGHT_MUTEX, Object::LightMutex { protocol: a[1] as u32, signalled: 0, waiters: Vec::new() }, a[0]),
            96 => self.destroy(id, kind::LIGHT_MUTEX),
            97 => self.light_lock(id, timeout, true),
            98 => self.light_unlock(id),
            99 => self.light_lock(id, 0, false),
            117 => self.light_unlock_again(id),
            111 => match self.objects.get(&(a[1] as u32)) {
                Some(Object::LightMutex { .. }) => self.made(kind::LIGHT_CONDITION, Object::LightCondition { waiters: Vec::new() }, a[0]),
                _ => Some(failed(ESRCH)),
            },
            112 => match self.objects.get(&id) {
                Some(Object::LightCondition { waiters }) if !waiters.is_empty() => Some(failed(EBUSY)),
                _ => self.destroy(id, kind::LIGHT_CONDITION),
            },
            113 => self.light_wait(id, a[1] as u32, a[2]),
            115 => self.light_signal(id, a[1] as u32, false, Some(a[2] as u32).filter(|&thread| thread != u32::MAX), a[3]),
            116 => self.light_signal(id, a[1] as u32, true, None, a[2]),
            100 => {
                let at = a[1] as u32;
                let (protocol, recursive) = (self.memory.u32(at).unwrap_or(1), self.memory.u32(at + 4) == Some(0x10));
                let (key, how) = self.sharing(a[1], 8, 16, 24);
                let new = Object::Mutex { protocol, recursive, owner: None, count: 0, waiters: Vec::new() };
                self.keyed(kind::MUTEX, key, how, new, a[0])
            }
            101 => self.destroy(id, kind::MUTEX),
            102 => self.mutex_lock(id, timeout, true),
            103 => self.mutex_lock(id, 0, false),
            104 => self.mutex_unlock(id),
            105 => {
                if !matches!(self.objects.get(&(a[1] as u32)), Some(Object::Mutex { .. })) {
                    Some(failed(ESRCH))
                } else {
                    let (key, how) = self.sharing(a[2], 0, 8, 4);
                    self.keyed(kind::CONDITION, key, how, Object::Condition { mutex: a[1] as u32, waiters: Vec::new() }, a[0])
                }
            }
            106 => self.destroy(id, kind::CONDITION),
            107 => self.condition_wait(id, timeout),
            108 => self.condition_signal(id, false, None),
            109 => self.condition_signal(id, true, None),
            110 => self.condition_signal(id, false, Some(a[1] as u32)),
            120 => {
                let protocol = self.memory.u32(a[1] as u32).unwrap_or(1);
                let (key, how) = self.sharing(a[1], 4, 8, 16);
                let new = Object::ReadWrite { protocol, writer: None, readers: 0, reading: Vec::new(), writing: Vec::new() };
                self.keyed(kind::RW, key, how, new, a[0])
            }
            121 => self.destroy(id, kind::RW),
            122 => self.read_lock(id, timeout, true),
            123 => self.read_lock(id, 0, false),
            124 => self.read_write_unlock(id, false),
            125 => self.write_lock(id, timeout, true),
            126 => self.write_lock(id, 0, false),
            127 => self.read_write_unlock(id, true),
            128 => {
                let protocol = self.memory.u32(a[1] as u32).unwrap_or(1);
                let size = (a[3] as usize).clamp(1, 127);
                let new = Object::Queue { protocol, size, events: VecDeque::new(), waiters: Vec::new() };
                self.keyed(kind::QUEUE, a[2], 1, new, a[0])
            }
            129 => self.destroy(id, kind::QUEUE),
            130 => self.queue_receive(id, a[2]),
            131 => self.queue_try(id, a[1], a[2], a[3]),
            133 => match self.objects.get_mut(&id) {
                Some(Object::Queue { events, .. }) => {
                    events.clear();
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            134 => self.made(kind::PORT, Object::Port { name: a[2], queue: None }, a[0]),
            135 => self.destroy(id, kind::PORT),
            136 => self.port_connect(id, a[1] as u32),
            137 => match self.objects.get_mut(&id) {
                Some(Object::Port { queue, .. }) => {
                    *queue = None;
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            138 => self.port_send(id, [a[1], a[2], a[3]]),
            // To a queue of any process, by the key it was made with.
            140 => match self.keys.get(&(kind::QUEUE, a[1])).copied() {
                Some(queue) => self.port_connect(id, queue),
                None => Some(failed(ESRCH)),
            },
            // --- memory a process maps where it says, its own or shared by a key ---
            // A part of the address space to map in: nothing is there until something is mapped.
            330 => {
                // This firmware's own programs ask with no alignment, and get the least.
                let (size, align) = (a[0] as u32, if a[2] == 0 { 0x1000_0000 } else { a[2] as u32 });
                if size == 0 || size % 0x1000_0000 != 0 || !align.is_power_of_two() || align < 0x1000_0000 {
                    Some(failed(EALIGN))
                } else {
                    match self.mapped_area.take(size, align) {
                        Some(at) => {
                            self.memory.set_u32(a[3] as u32, at);
                            Some(0)
                        }
                        None => Some(failed(ENOMEM)),
                    }
                }
            }
            331 => Some(if self.mapped_area.give(id).is_some() { 0 } else { failed(EINVAL) }),
            332 | 362 => {
                let (flags, id_at) = if number == 332 { (a[2], a[3]) } else { (a[3], a[4]) };
                let page = if flags & LARGE_PAGES != 0 { 0x10_0000 } else { PAGE as u64 };
                if a[1] == 0 || a[1] % page != 0 || a[1] > u64::from(u32::MAX) {
                    Some(failed(EALIGN))
                } else {
                    let key = if a[0] == NO_KEY { 0 } else { a[0] };
                    let pages = (0..a[1] as usize / PAGE).map(|_| Some(vec![0; PAGE].into_boxed_slice())).collect();
                    self.keyed(kind::MEMORY, key, 3, Object::Shared { pages, maps: Vec::new() }, id_at)
                }
            }
            329 => self.destroy(id, kind::MEMORY),
            334 => {
                if self.mapped_area.holding(id).is_none() {
                    Some(failed(EINVAL))
                } else {
                    self.share(a[1] as u32, id)
                }
            }
            // Mapped at the first place of a part that has room for it.
            337 => {
                let size = match self.objects.get(&(a[1] as u32)) {
                    Some(Object::Shared { pages, .. }) => (pages.len() * PAGE) as u32,
                    _ => return self.answer(thread, number, &a, Some(failed(ESRCH))),
                };
                let Some((start, length)) = self.mapped_area.holding(id) else {
                    return self.answer(thread, number, &a, Some(failed(EINVAL)));
                };
                let step = if size % 0x10_0000 == 0 { 0x10_0000 } else { PAGE as u32 };
                let free = (start..=start + (length - size.min(length)))
                    .step_by(step as usize)
                    .find(|&at| size <= length && (0..size).step_by(PAGE).all(|within| !self.memory.mapped(at + within)));
                match free {
                    Some(at) => {
                        let mapped = self.share(a[1] as u32, at);
                        if mapped == Some(0) {
                            self.memory.set_u32(a[3] as u32, at);
                        }
                        mapped
                    }
                    None => Some(failed(ENOMEM)),
                }
            }
            335 => match self.unshare(id) {
                Some(memory) => {
                    self.memory.set_u32(a[1] as u32, memory);
                    Some(0)
                }
                None => Some(failed(EINVAL)),
            },
            // --- memory ---
            348 => {
                let align = if a[1] & LARGE_PAGES != 0 { 0x10_0000 } else { PAGE as u32 };
                let size = a[0] as u32;
                if size == 0 || size % align != 0 {
                    Some(failed(EALIGN))
                } else if self.user_area.taken() + u64::from(size) > USER_MEMORY {
                    Some(failed(ENOMEM))
                } else {
                    match self.user_area.take(size, align) {
                        Some(at) => {
                            self.memory.map(at, size);
                            self.memory.set_u32(a[2] as u32, at);
                            Some(0)
                        }
                        None => Some(failed(ENOMEM)),
                    }
                }
            }
            349 => match self.user_area.give(id) {
                Some(size) => {
                    self.memory.unmap(id, size);
                    Some(0)
                }
                None => Some(failed(EINVAL)),
            },
            351 => {
                if !self.memory.mapped(id) {
                    Some(failed(EINVAL))
                } else {
                    // Read and written by everything, in pages of the smaller size.
                    let at = a[1] as u32;
                    self.memory.set_u64(at, 0x4_0000);
                    self.memory.set_u64(at + 8, 0xf);
                    self.memory.set_u32(at + 16, PAGE as u32);
                    self.memory.set_u32(at + 20, 0);
                    Some(0)
                }
            }
            352 => {
                let free = USER_MEMORY.saturating_sub(self.user_area.taken());
                self.memory.set_u32(a[0] as u32, USER_MEMORY as u32);
                self.memory.set_u32(a[0] as u32 + 4, free as u32);
                Some(0)
            }
            // --- the terminal ---
            403 => {
                let mut text = vec![0; (a[2] as usize).min(0x1_0000)];
                if self.memory.read(a[1] as u32, &mut text) {
                    if self.trace {
                        eprint!("{}", String::from_utf8_lossy(&text));
                    }
                    self.tty.extend(&text);
                    self.memory.set_u32(a[3] as u32, text.len() as u32);
                    Some(0)
                } else {
                    Some(failed(EFAULT))
                }
            }
            // --- modules ---
            // What this firmware asks of the process's own program before it loads anything, which
            // nothing this has seen describes: without an answer it goes on as for any program.
            462 => Some(failed(ENOSYS)),
            461 => Some(
                self.modules
                    .iter()
                    .find(|module| module.segments.iter().any(|&(at, size, _)| id >= at && id - at < size))
                    .map_or(failed(UNKNOWN_MODULE), |m| u64::from(m.id)),
            ),
            480 => {
                let Some(path) = self.path(a[0]) else { return Err("a module's path is not mapped".to_owned()) };
                match self.modules.iter().find(|module| module.path == path) {
                    Some(module) => Some(u64::from(module.id)),
                    None if self.host(&path).is_none_or(|(host, _)| !host.is_file()) => Some(failed(UNKNOWN_MODULE)),
                    None => {
                        let n = self.load(&path)?;
                        Some(u64::from(self.modules[n].id))
                    }
                }
            }
            481 => match self.modules.iter_mut().find(|module| module.id == id) {
                // Asked once for where the module starts, which the process then calls, and once
                // more with what that gave.
                Some(module) => {
                    let options = a[2] as u32;
                    if self.memory.u64(options + 8) == Some(1) {
                        let start = module.start.map_or(u64::MAX, u64::from);
                        self.memory.set_u64(options + 16, start);
                    } else {
                        module.started = true;
                    }
                    Some(0)
                }
                None => Some(failed(UNKNOWN_MODULE)),
            },
            // Stopped the same way: where it stops, and then what that gave.
            482 => match self.modules.iter_mut().find(|module| module.id == id) {
                Some(module) => {
                    let options = a[2] as u32;
                    if self.memory.u64(options + 8) == Some(1) {
                        let stop = module.stop.map_or(u64::MAX, u64::from);
                        self.memory.set_u64(options + 16, stop);
                    } else {
                        module.started = false;
                    }
                    Some(0)
                }
                None => Some(failed(UNKNOWN_MODULE)),
            },
            // Unloaded: its memory stays, since what it exported may still be called.
            483 => Some(if self.modules.iter().any(|module| module.id == id) { 0 } else { failed(UNKNOWN_MODULE) }),
            484 | 486 => Some(0),
            496 => {
                let Some(wanted) = self.path(a[0]) else { return Err("a module's name is not mapped".to_owned()) };
                Some(self.modules.iter().find(|module| module.name == wanted).map_or(failed(UNKNOWN_MODULE), |module| u64::from(module.id)))
            }
            // --- the system manager: the console's power, lights and buzzer ---
            // No event of the console waits: nothing is too hot, no button was held.
            378 => {
                for at in &a[..3] {
                    self.memory.set_u64(*at as u32, 0);
                }
                Some(failed(EAGAIN))
            }
            // How the console was started: as a retail one, by its power button.
            380 => {
                self.memory.store(a[0] as u32, [0u8]);
                self.memory.store(a[1] as u32, [0u8]);
                self.memory.set_u32(a[2] as u32, 0x200);
                self.memory.set_u64(a[3] as u32, 7);
                Some(0)
            }
            // The manager is started, a light or the buzzer is set: nothing of them is here.
            382 | 386 | 388 | 392 => Some(0),
            // The product mode is off, the flash is of the kind this firmware's console has, and
            // the console started from it.
            873 => {
                self.memory.store(a[0] as u32, [0xffu8]);
                Some(0)
            }
            874 => {
                self.memory.set_u64(a[0] as u32, 0xfe);
                Some(0)
            }
            875 => {
                self.memory.set_u64(a[0] as u32, 0x190);
                Some(0)
            }
            // A setting of this firmware's that its menu makes with two numbers, and reads no
            // answer to.
            55 => Some(0),
            // --- the other processors ---
            // How many of them the process may use, for threads and bare.
            169 => Some(0),
            155..=159 | 165 | 166 | 170..=182 | 184..=188 | 190..=194 | 250..=254 => self.spu_call(number, &a),
            // --- the graphics chip ---
            666..=677 => Some(self.rsx_call(number, &a)),
            // --- the sockets for devices, with nothing plugged in ---
            530 => {
                self.memory.set_u32(a[0] as u32, 0x115b);
                Some(0)
            }
            // An event of theirs: one a process sent itself, since no device comes or goes.
            540 => match self.usb.pop_front() {
                Some(event) => {
                    for (n, value) in event.into_iter().enumerate() {
                        self.memory.set_u64(a[1 + n] as u32, value);
                    }
                    Some(0)
                }
                None => {
                    self.threads[self.current].ppu.pc -= 4;
                    self.wait(Wait::Usb, 0);
                    None
                }
            },
            549 => {
                self.usb.push_back([a[1], a[2], a[3]]);
                for thread in &mut self.threads {
                    if thread.state == State::Waiting(Wait::Usb) {
                        thread.state = State::Ready;
                    }
                }
                Some(0)
            }
            // What is asked of a device, of which there is none.
            533 | 534 | 537..=539 | 542..=547 | 556 => Some(failed(EINVAL)),
            // The list of devices, which is empty, and the drivers that say what they are for.
            531 | 532 | 535 | 536 | 541 | 548 | 550 | 551 | 558 | 559 => Some(0),
            // What this firmware's settings ask once the registry is open, with a word to fill
            // that they cleared first: nothing this has seen describes it, and a word left at
            // zero takes them the ordinary way.
            561 => Some(0),
            // --- the network ---
            700..=726 => self.net_call(number, &a),
            // --- the storage devices ---
            600..=619 | 622 => Some(self.storage_call(number, &a)),
            // --- the radio the pads and headsets use, with nothing paired: all taken. The last
            // is one this firmware's settings ask until it gives zero. ---
            579 | 583..=598 | 635 => Some(0),
            // Sound to a headset over that radio: there is no such device to set up.
            640..=647 => Some(failed(ENODEV)),
            // --- the sound output ---
            650..=659 => Some(self.sound_call(number, &a)),
            // --- the pads ---
            500..=514 => Some(self.pad_call(number, &a)),
            // --- the line to the chip that drives the picture and sound outputs ---
            367 => Some(0),
            368 => self.av_receive(a[0] as u32, a[1], a[2]),
            369 => Some(self.av_send(a[0] as u32, a[1])),
            // --- the list of the console's devices ---
            516 => self.config_open(id, a[1]),
            517 => self.destroy(id, kind::CONFIG),
            518 => self.config_event(a[1] as u32, a[2], a[3]),
            519 => self.config_listen(id, a[1], a[2], a[5] == 0, a[6]),
            520 => self.destroy(a[1] as u32, kind::LISTENER),
            // A device a process stands for: every listener of its kind hears of it.
            521 => {
                let mut data = vec![0; (a[5] as usize).min(0x1000)];
                if self.memory.read(a[4] as u32, &mut data) {
                    let service =
                        self.add(kind::SERVICE, Object::Service { service: a[1], user: a[2], verbosity: a[3], data, there: true });
                    self.memory.set_u32(a[6] as u32, service);
                    self.announce_all(service);
                    Some(0)
                } else {
                    Some(failed(EFAULT))
                }
            }
            522 => match self.objects.get_mut(&(a[1] as u32)) {
                Some(Object::Service { there, .. }) => {
                    *there = false;
                    self.announce_all(a[1] as u32);
                    Some(0)
                }
                _ => Some(failed(ESRCH)),
            },
            // No device has failed, and nobody is told when one does.
            523 => Some(failed(ESRCH)),
            524 | 525 => Some(0),
            // --- the security services ---
            // What the console is: the kind of product, its own id, its product code and the id
            // it shows to others. None of a real console's is here: the id is made up, of the
            // shape one has, for the region the run is of.
            867 | 870 | 872 => {
                let (code, at) = match number {
                    867 => (a[0], a[1] as u32),
                    870 => (0x1_9003, a[0] as u32),
                    _ => (0x1_9005, a[0] as u32),
                };
                let region = self.region;
                let written = match code {
                    0x1_9002 => self.memory.store(at, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, region]),
                    0x1_9003 => self.memory.store(at, [0, 0, 0, 1, 0, region, 0, 0x0b, 0x10, 0, 0, 0, 0, 0, 0, 1]),
                    0x1_9004 => self.memory.store(at, [0, 1, 0, region, 0, 7, 0, 4]),
                    0x1_9005 => self.memory.store(at, [0x10, 0, 0, 0, 0, 0, 0, 1, 0x10, 0, 0, 0, 0, 0, 0, 2]),
                    _ => Some(()),
                };
                Some(if written.is_some() { 0 } else { failed(EFAULT) })
            }
            // The rights manager has nothing to say.
            862 => Some(0),
            // Numbers nobody can guess: here, the same ones every run, so that a run repeats.
            865 => match a[0] {
                1 => {
                    self.memory.store(a[1] as u32, [0u8; 0x18]);
                    Some(0)
                }
                2 => {
                    let bytes: Vec<u8> = (0..a[2].min(0x1_0000))
                        .map(|_| {
                            self.random ^= self.random << 13;
                            self.random ^= self.random >> 7;
                            self.random ^= self.random << 17;
                            (self.random >> 32) as u8
                        })
                        .collect();
                    Some(if self.memory.write(a[1] as u32, &bytes) { 0 } else { failed(EFAULT) })
                }
                _ => Some(0x8001_0509_u64 | 0xffff_ffff_0000_0000),
            },
            // The clock nobody can set: the time, and that it is sound.
            866 => match a[0] {
                0x3001 if a[2] != 0x20 => Some(0x8001_0500_u64 | 0xffff_ffff_0000_0000),
                0x3002 if a[1] > 1 => Some(0x8001_0500_u64 | 0xffff_ffff_0000_0000),
                0x3002 => {
                    self.memory.set_u64(a[2] as u32, CLOCK_STARTS + self.time / 1_000_000_000);
                    self.memory.set_u64(a[3] as u32, 0);
                    Some(0)
                }
                0x3001 | 0x3003 => Some(0),
                _ => Some(0x8001_0500_u64 | 0xffff_ffff_0000_0000),
            },
            // What is the console's alone, kept sealed in its flash: there is none to read, only
            // its size and that a read took the whole of what it was given.
            868 => {
                match a[0] {
                    0x1_7001 => self.memory.set_u64(a[2] as u32, 0x100),
                    0x1_7002 => self.memory.set_u64(a[4] as u32, a[3]),
                    _ => Some(()),
                };
                Some(0)
            }
            // Who a process is: the authority of this one's program, asked by its id or as itself.
            871 => match a[0] {
                1 if a[1] != u64::from(self.process) => Some(failed(ESRCH)),
                1 | 2 => {
                    self.memory.set_u64(a[if a[0] == 1 { 2 } else { 1 }] as u32, self.authority);
                    Some(0)
                }
                3 => Some(0),
                _ => Some(0x8001_051d_u64 | 0xffff_ffff_0000_0000),
            },
            // --- files ---
            801 => Some(self.file_open(a[0], a[1], a[2])),
            802 => Some(self.file_read(a[0], a[1], a[2], a[3])),
            803 => Some(self.file_write(a[0], a[1], a[2], a[3])),
            804 | 807 => Some(self.file_close(a[0])),
            805 => Some(self.folder_open(a[0], a[1])),
            806 => Some(self.folder_read(a[0], a[1], a[2])),
            808 => Some(self.file_status(a[0], a[1])),
            809 => Some(self.descriptor_status(a[0], a[1])),
            811 => Some(self.folder_make(a[0])),
            812 => Some(self.file_rename(a[0], a[1])),
            813 => Some(self.file_remove(a[0], true)),
            814 => Some(self.file_remove(a[0], false)),
            818 => Some(self.file_seek(a[0], a[1], a[2], a[3])),
            // What is written is the host's to keep: there is nothing to flush.
            819 | 820 | 839 => Some(0),
            // What a file system is asked beside reading and writing, by a number of its own. The
            // room left on a device's path is the one answered: in blocks of 512 bytes, the same
            // forty gigabytes. The others are taken and give nothing.
            817 => {
                if a[1] as u32 == 0xc000_0002 && a[3] >= 0x28 {
                    let at = a[2] as u32;
                    self.memory.set_u32(at + 0x18, 0);
                    self.memory.set_u32(at + 0x1c, 512);
                    self.memory.set_u64(at + 0x20, (40 << 30) / 512 - 1);
                }
                Some(0)
            }
            832 => Some(self.file_resize(a[0], a[1])),
            // The room left on a device: the host's disk is not the console's, so a round forty
            // gigabytes, all of it free to use.
            840 => {
                self.memory.set_u64(a[1] as u32, 40 << 30);
                self.memory.set_u64(a[2] as u32, 40 << 30);
                Some(0)
            }
            // What is mounted: the system software's own device, and what the process mounted.
            841 => {
                self.memory.set_u64(a[0] as u32, 1 + self.mounts.len() as u64);
                Some(0)
            }
            842 => {
                let system = ["/dev_flash".to_owned(), "CELL_FS_IOS:BUILTIN_FLSH1".to_owned(), "CELL_FS_FAT".to_owned()];
                let all: Vec<[String; 3]> = std::iter::once(system).chain(self.mounts.iter().cloned()).take(a[1] as usize).collect();
                for (n, [path, device, system]) in all.iter().enumerate() {
                    let at = a[0] as u32 + n as u32 * 0x94;
                    self.memory.write(at, &[0; 0x94]);
                    let path = if path.starts_with('/') { path.clone() } else { format!("/{path}") };
                    for (offset, room, text) in [(0, 0x1f, &path), (0x20, 0x1f, system), (0x40, 0x3f, device)] {
                        self.memory.write(at + offset, &text.as_bytes()[..text.len().min(room)]);
                    }
                }
                self.memory.set_u64(a[2] as u32, all.len() as u64);
                Some(0)
            }
            // A device of the console, with its file system, at a path: what is under the path is
            // a folder of the host's whatever the device is.
            837 => {
                let (Some(device), Some(system), Some(path)) = (self.path(a[0]), self.path(a[1]), self.path(a[2])) else {
                    return Err("a mount's names are not mapped".to_owned());
                };
                if self.trace {
                    eprintln!("mounts {device} ({system}) at {path}");
                }
                let name = path.trim_start_matches('/').to_owned();
                if self.mounts.iter().any(|mount| mount[0] == name) {
                    Some(failed(EBUSY))
                } else {
                    self.mounts.push([name, device, system]);
                    Some(0)
                }
            }
            838 => {
                let Some(path) = self.path(a[0]) else { return Err("a mount's path is not mapped".to_owned()) };
                let before = self.mounts.len();
                self.mounts.retain(|mount| mount[0] != path.trim_start_matches('/'));
                Some(if self.mounts.len() < before { 0 } else { failed(EINVAL) })
            }

            _ => {
                return Err(format!("call {number}, which this kernel does not have, with {:x?}", &a[..6]));
            }
        };
        self.answer(thread, number, &a, value)
    }

    /// Whether an object is one processes share, by its attributes: the key it is shared by and
    /// how it is to be made, read at the places of the word that says it is shared, of the key
    /// and of the flags.
    fn sharing(&self, attributes: u64, shared: u32, key: u32, flags: u32) -> (u64, u32) {
        let at = attributes as u32;
        if self.memory.u32(at + shared) == Some(0x100) {
            (self.memory.u64(at + key).unwrap_or(0), self.memory.u32(at + flags).unwrap_or(3))
        } else {
            (0, 0)
        }
    }

    /// Gives a call's value to its thread, unless it waits, and says the call if calls are said.
    fn answer(&mut self, thread: usize, number: u64, a: &[u64; 8], value: Option<u64>) -> Result<(), String> {
        if self.trace {
            let shown = value.map_or_else(|| "waits".to_owned(), |value| format!("{value:#x}"));
            let path = matches!(number, 480 | 496 | 801 | 805 | 808 | 811..=814).then(|| self.path(a[0])).flatten().unwrap_or_default();
            // Who asked, past the library that makes the call: the places without their addresses.
            let callers: Vec<String> = self
                .callers(&self.threads[thread].ppu, 4)
                .iter()
                .filter_map(|place| Some(place.split_once('(')?.1.trim_end_matches(')').to_owned()))
                .filter(|place| !place.starts_with("liblv2+"))
                .collect();
            eprintln!(
                "[{:>12}] {:#x} {} {number} {:x?} {path} = {shown} < {}",
                self.time / 1000,
                self.threads[thread].id,
                name(number),
                &a[..5],
                callers.join(" < ")
            );
        }
        if let Some(value) = value {
            self.give(thread, value);
        }
        Ok(())
    }

    /// Changes a thread the process names.
    fn with_thread(&mut self, id: u32, change: impl FnOnce(&mut super::kernel::Thread)) -> Option<u64> {
        match self.thread(id) {
            Some(thread) => {
                change(&mut self.threads[thread]);
                Some(0)
            }
            None => Some(failed(ESRCH)),
        }
    }
}
