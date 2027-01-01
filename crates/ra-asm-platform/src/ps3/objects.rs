//! What a process's threads wait on: mutexes, condition variables, semaphores, the lighter
//! mutexes whose fast path is the process's own, queues of events with the ports that send them,
//! event flags, locks for readers and a writer, and timers.
//!
//! A call here gives what the thread's register gets, or nothing when the thread was put to wait:
//! it gets its value when it is woken.

use std::collections::VecDeque;

use super::kernel::errors::{EBUSY, ECANCELED, EDEADLK, EINVAL, EISCONN, ENOENT, ENOTCONN, EPERM, ESRCH, ETIMEDOUT};
use super::kernel::{Kernel, State, Thread, Wait, failed};

/// The order threads that wait are woken in: the first to wait first, or the highest priority.
const FIFO: u32 = 1;
/// The modes of a wait on an event flag: all the bits or any, and what is cleared after.
const ALL: u32 = 1;
const ANY: u32 = 2;
const CLEAR: u32 = 0x10;
const CLEAR_ALL: u32 = 0x20;

/// The bytes of a device's event before what describes the device.
const DEVICE_EVENT: usize = 0x28;
/// What describes a pad to who listens for one: the vendor and the product its plug says it is,
/// at the twelfth byte, among what the pads' library reads of its kind.
const PAD: [u8; 0x1a] = [1, 1, 2, 2, 0, 0, 0, 0, 0, 0, 0x05, 0x4c, 0x02, 0x68, 0, 0x10, 0x91, 0x88, 4, 0, 0, 7, 0, 0, 0, 0];

/// The first byte of each kind's ids.
pub(super) mod kind {
    pub(crate) const MEMORY: u32 = 0x08;
    pub(crate) const CONFIG: u32 = 0x41;
    pub(crate) const LISTENER: u32 = 0x42;
    pub(crate) const SERVICE: u32 = 0x43;
    pub(crate) const PORT: u32 = 0x0e;
    pub(crate) const TIMER: u32 = 0x11;
    pub(crate) const MUTEX: u32 = 0x85;
    pub(crate) const CONDITION: u32 = 0x86;
    pub(crate) const RW: u32 = 0x88;
    pub(crate) const QUEUE: u32 = 0x8d;
    pub(crate) const LIGHT_MUTEX: u32 = 0x95;
    pub(crate) const SEMAPHORE: u32 = 0x96;
    pub(crate) const LIGHT_CONDITION: u32 = 0x97;
    pub(crate) const FLAG: u32 = 0x98;
}

pub(super) enum Object {
    Mutex {
        protocol: u32,
        recursive: bool,
        owner: Option<u32>,
        count: u32,
        waiters: Vec<u32>,
    },
    Condition {
        mutex: u32,
        waiters: Vec<u32>,
    },
    Semaphore {
        protocol: u32,
        value: i32,
        most: i32,
        waiters: Vec<u32>,
    },
    /// The kernel's half of a light mutex: who sleeps on it, and an unlock nobody was there for.
    LightMutex {
        protocol: u32,
        /// An unlock nobody was there for: 1, the next to lock has it; 2, the next is to try again.
        signalled: u8,
        waiters: Vec<u32>,
    },
    LightCondition {
        waiters: Vec<u32>,
    },
    Queue {
        protocol: u32,
        size: usize,
        events: VecDeque<[u64; 4]>,
        waiters: Vec<u32>,
    },
    Port {
        name: u64,
        queue: Option<u32>,
    },
    Flag {
        pattern: u64,
        waiters: Vec<u32>,
    },
    ReadWrite {
        protocol: u32,
        writer: Option<u32>,
        readers: u32,
        reading: Vec<u32>,
        writing: Vec<u32>,
    },
    Timer {
        queue: Option<u32>,
        name: u64,
        data: [u64; 2],
        next: Option<u64>,
        period: u64,
    },
    /// A process's way into the list of the console's devices: the queue it hears of them by.
    Config {
        queue: u32,
    },
    /// Who wants to hear of a kind of device, once or every time, through which way in.
    Listener {
        config: u32,
        service: u64,
        least: u64,
        once: bool,
    },
    /// A device, or what stands for one: its kind, which one of the kind it is, how much it says
    /// of itself, what describes it, and whether it is there.
    Service {
        service: u64,
        user: u64,
        verbosity: u64,
        data: Vec<u8>,
        there: bool,
    },
    /// Memory made to be mapped, by any process that has its id or its key: its pages, each here
    /// unless the process that runs has it mapped, and the process and address of each mapping.
    Shared {
        pages: Vec<Option<Box<[u8]>>>,
        maps: Vec<(u32, u32)>,
    },
}

/// Takes the thread that is woken next out of those that wait.
fn first(threads: &[Thread], waiters: &mut Vec<u32>, protocol: u32) -> Option<u32> {
    if waiters.is_empty() {
        return None;
    }
    let priority = |id: u32| threads.iter().find(|thread| thread.id == id).map_or(i32::MAX, |thread| thread.priority);
    let n = if protocol == FIFO { 0 } else { (0..waiters.len()).min_by_key(|&n| priority(waiters[n])).unwrap_or(0) };
    Some(waiters.remove(n))
}

impl Kernel {
    /// Adds an object, and gives its id.
    pub(super) fn add(&mut self, kind: u32, object: Object) -> u32 {
        self.serial += 1;
        let id = kind << 24 | self.serial & 0xff_ffff;
        self.objects.insert(id, object);
        id
    }

    /// Makes an object that processes share by a key, or gives the one there is: `how` is 1 to
    /// make it and fail if there is one, 2 to take the one there is and fail if there is none,
    /// and anything else for either. Without a key it is the process's own.
    pub(super) fn keyed(&mut self, kind: u32, key: u64, how: u32, object: Object, id_at: u64) -> Option<u64> {
        if key == 0 {
            return self.made(kind, object, id_at);
        }
        match (self.keys.get(&(kind, key)).copied(), how) {
            (Some(_), 1) => Some(failed(super::kernel::errors::EEXIST)),
            (None, 2) => Some(failed(ESRCH)),
            (Some(id), _) => {
                self.memory.set_u32(id_at as u32, id);
                Some(0)
            }
            (None, _) => {
                let id = self.add(kind, object);
                self.keys.insert((kind, key), id);
                self.memory.set_u32(id_at as u32, id);
                Some(0)
            }
        }
    }

    /// Moves the pages of the shared memory the process at hand has mapped: into its memory when
    /// it is about to run, back to where every process finds them when another is.
    pub(super) fn shared(&mut self, inward: bool) {
        for object in self.objects.values_mut() {
            let Object::Shared { pages, maps } = object else { continue };
            let Some(&(_, at)) = maps.iter().find(|(process, _)| *process == self.process) else { continue };
            for (n, page) in pages.iter_mut().enumerate() {
                let address = at + (n * super::memory::PAGE) as u32;
                if inward {
                    if let Some(page) = page.take() {
                        self.memory.put(address, page);
                    }
                } else {
                    *page = self.memory.take(address);
                }
            }
        }
    }

    /// Maps shared memory at an address of the process at hand.
    pub(super) fn share(&mut self, id: u32, at: u32) -> Option<u64> {
        let process = self.process;
        let Some(Object::Shared { pages, maps }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if maps.iter().any(|(by, _)| *by == process) {
            return Some(failed(EBUSY));
        }
        if (0..pages.len()).any(|n| self.memory.mapped(at + (n * super::memory::PAGE) as u32)) {
            return Some(failed(EBUSY));
        }
        // Another process that has it mapped does not run, so its pages are all here.
        for (n, page) in pages.iter_mut().enumerate() {
            if let Some(page) = page.take() {
                self.memory.put(at + (n * super::memory::PAGE) as u32, page);
            }
        }
        maps.push((process, at));
        Some(0)
    }

    /// Takes the shared memory mapped at an address of the process at hand out of it. Gives its id.
    pub(super) fn unshare(&mut self, at: u32) -> Option<u32> {
        let process = self.process;
        let (id, pages, maps) = self.objects.iter_mut().find_map(|(id, object)| match object {
            Object::Shared { pages, maps } if maps.contains(&(process, at)) => Some((*id, pages, maps)),
            _ => None,
        })?;
        for (n, page) in pages.iter_mut().enumerate() {
            *page = self.memory.take(at + (n * super::memory::PAGE) as u32);
        }
        maps.retain(|map| *map != (process, at));
        Some(id)
    }

    /// Writes a new object's id where the call asked, and gives the call's value.
    pub(super) fn made(&mut self, kind: u32, object: Object, id_at: u64) -> Option<u64> {
        let id = self.add(kind, object);
        self.memory.set_u32(id_at as u32, id);
        Some(0)
    }

    /// Takes an object away; the threads that wait on it get `ECANCELED`.
    pub(super) fn destroy(&mut self, id: u32, kind: u32) -> Option<u64> {
        if id >> 24 != kind {
            return Some(failed(ESRCH));
        }
        let Some(object) = self.objects.remove(&id) else { return Some(failed(ESRCH)) };
        if let Object::Shared { maps, .. } = &object {
            if !maps.is_empty() {
                self.objects.insert(id, object);
                return Some(failed(EBUSY));
            }
        }
        self.keys.retain(|_, of| *of != id);
        let waiters = match object {
            Object::Mutex { owner: Some(_), .. } => {
                self.objects.insert(id, object);
                return Some(failed(EBUSY));
            }
            Object::Mutex { waiters, .. }
            | Object::Condition { waiters, .. }
            | Object::Semaphore { waiters, .. }
            | Object::LightMutex { waiters, .. }
            | Object::LightCondition { waiters }
            | Object::Queue { waiters, .. }
            | Object::Flag { waiters, .. } => waiters,
            Object::ReadWrite { mut reading, writing, .. } => {
                reading.extend(writing);
                reading
            }
            Object::Port { .. }
            | Object::Timer { .. }
            | Object::Shared { .. }
            | Object::Config { .. }
            | Object::Listener { .. }
            | Object::Service { .. } => Vec::new(),
        };
        for waiter in waiters {
            self.wake(waiter, failed(ECANCELED));
        }
        Some(0)
    }

    /// Ends a wait whose time has come.
    pub(super) fn timed_out(&mut self, thread: usize, wait: &Wait) {
        let id = self.threads[thread].id;
        let gone = |waiters: &mut Vec<u32>| waiters.retain(|&waiter| waiter != id);
        match wait {
            Wait::Sleep | Wait::Line | Wait::Usb | Wait::Group(_) => self.wake(id, 0),
            Wait::Join(_) => self.wake(id, failed(ETIMEDOUT)),
            Wait::Object(object) | Wait::Flag { flag: object, .. } => {
                match self.objects.get_mut(object) {
                    Some(
                        Object::Mutex { waiters, .. }
                        | Object::Semaphore { waiters, .. }
                        | Object::LightMutex { waiters, .. }
                        | Object::LightCondition { waiters }
                        | Object::Queue { waiters, .. }
                        | Object::Flag { waiters, .. },
                    ) => gone(waiters),
                    Some(Object::ReadWrite { reading, writing, .. }) => {
                        gone(reading);
                        gone(writing);
                    }
                    _ => {}
                }
                self.wake(id, failed(ETIMEDOUT));
            }
            Wait::Condition { condition, mutex } => {
                if let Some(Object::Condition { waiters, .. }) = self.objects.get_mut(condition) {
                    gone(waiters);
                }
                self.threads[thread].pending = Some(failed(ETIMEDOUT));
                self.relock(id, *mutex);
            }
        }
    }

    // --- mutexes and condition variables --------------------------------------------------------

    pub(super) fn mutex_lock(&mut self, id: u32, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::Mutex { recursive, owner, count, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        match *owner {
            None => {
                (*owner, *count) = (Some(me), 1);
                Some(0)
            }
            Some(by) if by == me && *recursive => {
                *count += 1;
                Some(0)
            }
            Some(by) if by == me => Some(failed(EDEADLK)),
            Some(_) if !wait => Some(failed(EBUSY)),
            Some(_) => {
                waiters.push(me);
                self.wait(Wait::Object(id), timeout);
                None
            }
        }
    }

    pub(super) fn mutex_unlock(&mut self, id: u32) -> Option<u64> {
        let me = self.me();
        let Some(Object::Mutex { owner, count, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if *owner != Some(me) {
            return Some(failed(EPERM));
        }
        *count -= 1;
        if *count == 0 {
            self.pass(id);
        }
        Some(0)
    }

    /// Hands a mutex nobody holds to the next thread that waits for it.
    fn pass(&mut self, id: u32) {
        let Some(Object::Mutex { protocol, owner, count, waiters, .. }) = self.objects.get_mut(&id) else { return };
        *owner = first(&self.threads, waiters, *protocol);
        let Some(next) = *owner else { return };
        // A thread back from a condition holds the mutex as many times as before.
        *count = self.threads.iter_mut().find(|thread| thread.id == next).map_or(1, |thread| std::mem::take(&mut thread.depth).max(1));
        self.wake(next, 0);
    }

    /// Has a thread that waited on a condition take its mutex again, now or when it is free.
    fn relock(&mut self, thread: u32, mutex: u32) {
        let n = self.thread(thread);
        let Some(Object::Mutex { owner, count, waiters, .. }) = self.objects.get_mut(&mutex) else {
            return self.wake(thread, failed(ESRCH));
        };
        if owner.is_none() {
            *owner = Some(thread);
            *count = n.map_or(1, |n| std::mem::take(&mut self.threads[n].depth).max(1));
            self.wake(thread, 0);
        } else {
            waiters.push(thread);
            if let Some(n) = n {
                self.threads[n].state = State::Waiting(Wait::Object(mutex));
                self.threads[n].deadline = None;
            }
        }
    }

    pub(super) fn condition_wait(&mut self, id: u32, timeout: u64) -> Option<u64> {
        let me = self.me();
        let Some(Object::Condition { mutex, .. }) = self.objects.get(&id) else { return Some(failed(ESRCH)) };
        let mutex = *mutex;
        let Some(Object::Mutex { owner, count, .. }) = self.objects.get_mut(&mutex) else { return Some(failed(ESRCH)) };
        if *owner != Some(me) {
            return Some(failed(EPERM));
        }
        self.threads[self.current].depth = std::mem::take(count);
        *owner = None;
        self.pass(mutex);
        if let Some(Object::Condition { waiters, .. }) = self.objects.get_mut(&id) {
            waiters.push(me);
        }
        self.wait(Wait::Condition { condition: id, mutex }, timeout);
        None
    }

    /// Signals a condition: to one thread that waits, to all, or to the one named.
    pub(super) fn condition_signal(&mut self, id: u32, all: bool, to: Option<u32>) -> Option<u64> {
        let Some(Object::Condition { mutex, waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        let mutex = *mutex;
        let woken: Vec<u32> = match to {
            Some(thread) => {
                let Some(n) = waiters.iter().position(|&waiter| waiter == thread) else { return Some(failed(EPERM)) };
                vec![waiters.remove(n)]
            }
            None if all => std::mem::take(waiters),
            None => first(&self.threads, waiters, 2).into_iter().collect(),
        };
        for thread in woken {
            self.relock(thread, mutex);
        }
        Some(0)
    }

    // --- semaphores -----------------------------------------------------------------------------

    pub(super) fn semaphore_wait(&mut self, id: u32, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::Semaphore { value, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if *value > 0 {
            *value -= 1;
            return Some(0);
        }
        if !wait {
            return Some(failed(EBUSY));
        }
        waiters.push(me);
        self.wait(Wait::Object(id), timeout);
        None
    }

    pub(super) fn semaphore_post(&mut self, id: u32, by: i32) -> Option<u64> {
        let Some(Object::Semaphore { protocol, value, most, waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if by < 0 {
            return Some(failed(EINVAL));
        }
        if i64::from(*value) + i64::from(by) - waiters.len() as i64 > i64::from(*most) {
            return Some(failed(EBUSY));
        }
        let mut woken = Vec::new();
        for _ in 0..by {
            match first(&self.threads, waiters, *protocol) {
                Some(thread) => woken.push(thread),
                None => *value += 1,
            }
        }
        for thread in woken {
            self.wake(thread, 0);
        }
        Some(0)
    }

    // --- light mutexes --------------------------------------------------------------------------

    pub(super) fn light_lock(&mut self, id: u32, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::LightMutex { signalled, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        match std::mem::take(signalled) {
            0 => {}
            // Unlocked for a thread that was to try again: so is this one.
            2 => return Some(failed(EBUSY)),
            _ => return Some(0),
        }
        if !wait {
            return Some(failed(EBUSY));
        }
        waiters.push(me);
        self.wait(Wait::Object(id), timeout);
        None
    }

    pub(super) fn light_unlock(&mut self, id: u32) -> Option<u64> {
        let Some(Object::LightMutex { protocol, signalled, waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        match first(&self.threads, waiters, *protocol) {
            Some(thread) => self.wake(thread, 0),
            None => *signalled = 1,
        }
        Some(0)
    }

    /// Unlocks a light mutex for a thread that is to try for it again, not have it.
    pub(super) fn light_unlock_again(&mut self, id: u32) -> Option<u64> {
        let Some(Object::LightMutex { protocol, signalled, waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        match first(&self.threads, waiters, *protocol) {
            Some(thread) => self.wake(thread, failed(EBUSY)),
            None => *signalled = 2,
        }
        Some(0)
    }

    // --- light conditions -----------------------------------------------------------------------

    /// Waits on a light condition, and lets go of the kernel's half of its light mutex.
    pub(super) fn light_wait(&mut self, id: u32, mutex: u32, timeout: u64) -> Option<u64> {
        let me = self.me();
        if !matches!(self.objects.get(&mutex), Some(Object::LightMutex { .. })) {
            return Some(failed(ESRCH));
        }
        let Some(Object::LightCondition { waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        waiters.push(me);
        self.light_unlock(mutex);
        self.wait(Wait::Object(id), timeout);
        None
    }

    /// Signals a light condition: to one thread that waits, to all, or to the one named. How
    /// says what the thread woken is to do about the mutex: 1, the caller has it and the thread
    /// gets it when it is unlocked; 2, the thread tries for it itself; 3, as 1, in the order of
    /// those that wait for the mutex already.
    pub(super) fn light_signal(&mut self, id: u32, mutex: u32, all: bool, to: Option<u32>, how: u64) -> Option<u64> {
        let order = match self.objects.get(&mutex) {
            Some(Object::LightMutex { protocol, .. }) => Some(*protocol),
            _ if how == 2 => None,
            _ => return Some(failed(ESRCH)),
        };
        let Some(Object::LightCondition { waiters }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        let woken: Vec<u32> = match to {
            Some(thread) => waiters.iter().position(|&waiter| waiter == thread).map(|n| waiters.remove(n)).into_iter().collect(),
            None if all => std::mem::take(waiters),
            None => first(&self.threads, waiters, order.unwrap_or(2)).into_iter().collect(),
        };
        if woken.is_empty() && !all {
            return Some(match how {
                2 if to.is_none() => 0,
                3 if to.is_none() => failed(ENOENT),
                _ => failed(EPERM),
            });
        }
        for &thread in &woken {
            if how == 2 {
                self.wake(thread, failed(EBUSY));
                continue;
            }
            // It waits for the mutex now, for as long as that takes.
            if let Some(Object::LightMutex { waiters, .. }) = self.objects.get_mut(&mutex) {
                waiters.push(thread);
            }
            if let Some(n) = self.thread(thread) {
                self.threads[n].state = State::Waiting(Wait::Object(mutex));
                self.threads[n].deadline = None;
            }
            if how == 3 {
                if let Some(Object::LightMutex { protocol, waiters, .. }) = self.objects.get_mut(&mutex) {
                    if let Some(next) = first(&self.threads, waiters, *protocol) {
                        self.wake(next, 0);
                    }
                }
            }
        }
        Some(if all && how == 1 { woken.len() as u64 } else { 0 })
    }

    // --- event queues and ports -----------------------------------------------------------------

    pub(super) fn queue_receive(&mut self, id: u32, timeout: u64) -> Option<u64> {
        let me = self.me();
        let Some(Object::Queue { events, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if let Some(event) = events.pop_front() {
            self.threads[self.current].ppu.r[4..8].copy_from_slice(&event);
            return Some(0);
        }
        waiters.push(me);
        self.wait(Wait::Object(id), timeout);
        None
    }

    /// Puts an event in a queue, or hands it to a thread that waits for one.
    pub(super) fn queue_send(&mut self, id: u32, event: [u64; 4]) -> u64 {
        let Some(Object::Queue { protocol, size, events, waiters, .. }) = self.objects.get_mut(&id) else { return failed(ENOTCONN) };
        if let Some(thread) = first(&self.threads, waiters, *protocol) {
            if let Some(n) = self.thread(thread) {
                self.threads[n].ppu.r[4..8].copy_from_slice(&event);
            }
            self.wake(thread, 0);
        } else if events.len() < *size {
            events.push_back(event);
        } else {
            return failed(EBUSY);
        }
        0
    }

    /// Takes the events of a queue that are there, up to `most`, into an array of the process's.
    pub(super) fn queue_try(&mut self, id: u32, array: u64, most: u64, count_at: u64) -> Option<u64> {
        let Some(Object::Queue { events, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        let taken: Vec<[u64; 4]> = (0..most).map_while(|_| events.pop_front()).collect();
        for (n, event) in taken.iter().enumerate() {
            for (k, value) in event.iter().enumerate() {
                self.memory.set_u64(array as u32 + (n * 32 + k * 8) as u32, *value);
            }
        }
        self.memory.set_u32(count_at as u32, taken.len() as u32);
        Some(0)
    }

    pub(super) fn port_connect(&mut self, port: u32, to: u32) -> Option<u64> {
        if !matches!(self.objects.get(&to), Some(Object::Queue { .. })) {
            return Some(failed(ESRCH));
        }
        let Some(Object::Port { queue, .. }) = self.objects.get_mut(&port) else { return Some(failed(ESRCH)) };
        if queue.is_some() {
            return Some(failed(EISCONN));
        }
        *queue = Some(to);
        Some(0)
    }

    pub(super) fn port_send(&mut self, port: u32, data: [u64; 3]) -> Option<u64> {
        let Some(Object::Port { name, queue }) = self.objects.get(&port) else { return Some(failed(ESRCH)) };
        let Some(queue) = *queue else { return Some(failed(ENOTCONN)) };
        // A port with no name of its own is known by the process and its id.
        let source = if *name == 0 { u64::from(self.process) << 32 | u64::from(port) } else { *name };
        Some(self.queue_send(queue, [source, data[0], data[1], data[2]]))
    }

    // --- event flags ----------------------------------------------------------------------------

    /// Whether a flag's pattern is what a wait wants; if it is, what the wait clears is cleared.
    fn flagged(pattern: &mut u64, wanted: u64, mode: u32) -> Option<u64> {
        let met = if mode & 0xf == ALL { *pattern & wanted == wanted } else { *pattern & wanted != 0 };
        met.then(|| {
            let seen = *pattern;
            if mode & CLEAR_ALL != 0 {
                *pattern = 0;
            } else if mode & CLEAR != 0 {
                *pattern &= !wanted;
            }
            seen
        })
    }

    pub(super) fn flag_wait(&mut self, id: u32, wanted: u64, mode: u32, result: u64, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        if !matches!(mode & 0xf, ALL | ANY) {
            return Some(failed(EINVAL));
        }
        let Some(Object::Flag { pattern, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if let Some(seen) = Self::flagged(pattern, wanted, mode) {
            if result != 0 {
                self.memory.set_u64(result as u32, seen);
            }
            return Some(0);
        }
        if !wait {
            return Some(failed(EBUSY));
        }
        waiters.push(me);
        self.wait(Wait::Flag { flag: id, pattern: wanted, mode, result: result as u32 }, timeout);
        None
    }

    pub(super) fn flag_set(&mut self, id: u32, bits: u64) -> Option<u64> {
        let Some(Object::Flag { pattern, waiters, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        *pattern |= bits;
        let mut woken = Vec::new();
        waiters.retain(|&waiter| {
            let wanted = self.threads.iter().find(|thread| thread.id == waiter).and_then(|thread| match &thread.state {
                State::Waiting(Wait::Flag { pattern, mode, result, .. }) => Some((*pattern, *mode, *result)),
                _ => None,
            });
            let Some((wanted, mode, result)) = wanted else { return false };
            match Self::flagged(pattern, wanted, mode) {
                Some(seen) => {
                    woken.push((waiter, result, seen));
                    false
                }
                None => true,
            }
        });
        for (thread, result, seen) in woken {
            // The thread may be of another process: it is written when it runs.
            if let Some(n) = self.thread(thread).filter(|_| result != 0) {
                self.threads[n].writes.push((result, seen));
            }
            self.wake(thread, 0);
        }
        Some(0)
    }

    // --- locks for readers and a writer ---------------------------------------------------------

    pub(super) fn read_lock(&mut self, id: u32, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::ReadWrite { writer, readers, reading, writing, .. }) = self.objects.get_mut(&id) else {
            return Some(failed(ESRCH));
        };
        if writer.is_none() && writing.is_empty() {
            *readers += 1;
            return Some(0);
        }
        if !wait {
            return Some(failed(EBUSY));
        }
        reading.push(me);
        self.wait(Wait::Object(id), timeout);
        None
    }

    pub(super) fn write_lock(&mut self, id: u32, timeout: u64, wait: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::ReadWrite { writer, readers, writing, .. }) = self.objects.get_mut(&id) else { return Some(failed(ESRCH)) };
        if *writer == Some(me) {
            return Some(failed(EDEADLK));
        }
        if writer.is_none() && *readers == 0 {
            *writer = Some(me);
            return Some(0);
        }
        if !wait {
            return Some(failed(EBUSY));
        }
        writing.push(me);
        self.wait(Wait::Object(id), timeout);
        None
    }

    pub(super) fn read_write_unlock(&mut self, id: u32, written: bool) -> Option<u64> {
        let me = self.me();
        let Some(Object::ReadWrite { protocol, writer, readers, reading, writing }) = self.objects.get_mut(&id) else {
            return Some(failed(ESRCH));
        };
        if written {
            if *writer != Some(me) {
                return Some(failed(EPERM));
            }
            *writer = None;
        } else if *readers == 0 {
            return Some(failed(EPERM));
        } else {
            *readers -= 1;
        }
        let mut woken = Vec::new();
        if *readers == 0 && writer.is_none() {
            // The next writer, or every reader that waits.
            if let Some(next) = first(&self.threads, writing, *protocol) {
                *writer = Some(next);
                woken.push(next);
            } else {
                *readers = reading.len() as u32;
                woken = std::mem::take(reading);
            }
        }
        for thread in woken {
            self.wake(thread, 0);
        }
        Some(0)
    }

    // --- the console's devices ------------------------------------------------------------------

    /// Tells a listener of a device: an event in its queue, which names what it then asks for.
    fn announce(&mut self, listener: u32, service: u32) {
        let Some(Object::Listener { config, .. }) = self.objects.get(&listener) else { return };
        let config = *config;
        let Some(Object::Config { queue }) = self.objects.get(&config) else { return };
        let queue = *queue;
        let Some(Object::Service { data, there, .. }) = self.objects.get(&service) else { return };
        let (size, there) = (DEVICE_EVENT + data.len(), u64::from(*there));
        self.serial += 1;
        let event = self.serial;
        self.announced.insert(event, (listener, service));
        self.queue_send(queue, [1, u64::from(config), there << 32 | u64::from(event), size as u64]);
    }

    /// Tells every listener of a device's kind of it.
    pub(super) fn announce_all(&mut self, service: u32) {
        let Some(Object::Service { service: kind, verbosity, .. }) = self.objects.get(&service) else { return };
        let (kind, verbosity) = (*kind, *verbosity);
        let mut listeners: Vec<u32> = self
            .objects
            .iter()
            .filter_map(|(id, object)| {
                matches!(object, Object::Listener { service, least, .. } if *service == kind && *least <= verbosity).then_some(*id)
            })
            .collect();
        listeners.sort_unstable();
        for listener in listeners {
            self.announce(listener, service);
        }
    }

    /// A way into the list of devices. The first one asked for makes the list: a pad in the
    /// first port, which the kernel says twice, as its two services of pads.
    pub(super) fn config_open(&mut self, queue: u32, id_at: u64) -> Option<u64> {
        if !matches!(self.objects.get(&queue), Some(Object::Queue { .. })) {
            return Some(failed(ESRCH));
        }
        if !self.objects.values().any(|object| matches!(object, Object::Service { .. })) {
            for service in [0x11, 0x12] {
                self.add(kind::SERVICE, Object::Service { service, user: 0, verbosity: 1, data: PAD.to_vec(), there: true });
            }
        }
        self.made(kind::CONFIG, Object::Config { queue }, id_at)
    }

    /// Adds a listener, and tells it of the devices of its kind that are there.
    pub(super) fn config_listen(&mut self, config: u32, service: u64, least: u64, once: bool, id_at: u64) -> Option<u64> {
        if !matches!(self.objects.get(&config), Some(Object::Config { .. })) {
            return Some(failed(ESRCH));
        }
        let listener = self.add(kind::LISTENER, Object::Listener { config, service, least, once });
        self.memory.set_u32(id_at as u32, listener);
        let mut there: Vec<u32> = self
            .objects
            .iter()
            .filter_map(|(id, object)| {
                matches!(object, Object::Service { service: kind, verbosity, there: true, .. } if *kind == service && *verbosity >= least)
                    .then_some(*id)
            })
            .collect();
        there.sort_unstable();
        for service in there {
            self.announce(listener, service);
        }
        Some(0)
    }

    /// What an event of a device says: who it is for, whether the device is there, its kind,
    /// which one it is, how much it says, and what describes it.
    pub(super) fn config_event(&mut self, event: u32, to: u64, size: u64) -> Option<u64> {
        let Some(&(listener, service)) = self.announced.get(&event) else { return Some(failed(ESRCH)) };
        let Some(Object::Service { service: kind, user, verbosity, data, there }) = self.objects.get(&service) else {
            return Some(failed(ESRCH));
        };
        if size < (DEVICE_EVENT + data.len()) as u64 {
            return Some(failed(super::kernel::errors::EAGAIN));
        }
        let mut bytes = Vec::with_capacity(DEVICE_EVENT + data.len());
        bytes.extend(listener.to_be_bytes());
        bytes.extend(u32::from(*there).to_be_bytes());
        bytes.extend(kind.to_be_bytes());
        bytes.extend(user.to_be_bytes());
        bytes.extend(verbosity.to_be_bytes());
        bytes.extend((data.len() as u32).to_be_bytes());
        bytes.extend([0; 4]);
        bytes.extend(data);
        self.announced.remove(&event);
        if matches!(self.objects.get(&listener), Some(Object::Listener { once: true, .. })) {
            self.objects.remove(&listener);
        }
        Some(if self.memory.write(to as u32, &bytes) { 0 } else { failed(super::kernel::errors::EFAULT) })
    }

    // --- timers ---------------------------------------------------------------------------------

    /// Sends the events of the timers whose time has come.
    pub(super) fn timers(&mut self) {
        let now = self.time;
        let mut due = Vec::new();
        for object in self.objects.values_mut() {
            if let Object::Timer { queue, name, data, next, period } = object {
                if next.is_some_and(|at| at <= now) {
                    *next = (*period != 0).then(|| next.unwrap_or(now) + *period);
                    if let Some(queue) = queue {
                        due.push((*queue, [*name, data[0], data[1], 0]));
                    }
                }
            }
        }
        for (queue, event) in due {
            self.queue_send(queue, event);
        }
    }

    pub(super) fn next_timer(&self) -> Option<u64> {
        self.objects.values().filter_map(|object| if let Object::Timer { next, .. } = object { *next } else { None }).min()
    }
}
