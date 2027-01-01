//! The kernel's calls, made as a thread makes them: the number and the arguments in its
//! registers. No program of the console is needed: a thread here never runs an instruction.

use super::kernel::errors::{EBUSY, EEXIST, EROFS};
use super::kernel::{Kernel, Places, State, failed};
use super::memory::PAGE;

/// Where the tests keep what a call reads and writes.
const DATA: u32 = 0x2000_0000;

/// A kernel with `threads` ready threads, which all start at the same made-up function.
fn kernel(places: Places, threads: usize) -> Kernel {
    let mut kernel = Kernel::new(places);
    kernel.memory.map(DATA, PAGE as u32);
    kernel.memory.set_u32(DATA + 0xff00, DATA + 0xff10);
    for n in 0..threads {
        let made = kernel.spawn(DATA + 0xff00, &format!("thread {n}"), 1000, 0x4000, true).unwrap();
        kernel.threads[made].state = State::Ready;
    }
    kernel
}

/// Makes a call as a thread. Gives what the call gave, or nothing if the thread waits.
fn call(kernel: &mut Kernel, thread: usize, number: u64, arguments: &[u64]) -> Option<u64> {
    kernel.switch(kernel.threads[thread].process);
    kernel.current = thread;
    let ppu = &mut kernel.threads[thread].ppu;
    ppu.r[11] = number;
    ppu.r[3..11].fill(0);
    ppu.r[3..3 + arguments.len()].copy_from_slice(arguments);
    kernel.call(number).unwrap();
    (kernel.threads[thread].state == State::Ready).then(|| kernel.threads[thread].ppu.r[3])
}

fn word(kernel: &Kernel, at: u32) -> u64 {
    u64::from(kernel.memory.u32(at).unwrap())
}

#[test]
fn a_mutex_goes_to_who_waited_when_it_is_unlocked() {
    let mut k = kernel(Places::default(), 2);
    // Its attributes: the order of those that wait, and that it is not recursive.
    k.memory.set_u32(DATA + 0x100, 2);
    assert_eq!(call(&mut k, 0, 100, &[u64::from(DATA), u64::from(DATA + 0x100)]), Some(0));
    let mutex = word(&k, DATA);
    assert_eq!(call(&mut k, 0, 102, &[mutex, 0]), Some(0));
    assert_eq!(call(&mut k, 0, 102, &[mutex, 0]), Some(failed(0x8001_0008)), "locked twice by one thread");
    assert_eq!(call(&mut k, 1, 103, &[mutex]), Some(failed(EBUSY)), "tried by another");
    assert_eq!(call(&mut k, 1, 102, &[mutex, 0]), None, "the other waits");
    assert_eq!(call(&mut k, 0, 104, &[mutex]), Some(0));
    assert_eq!((k.threads[1].state.clone(), k.threads[1].ppu.r[3]), (State::Ready, 0), "and has it");
    assert_eq!(call(&mut k, 0, 104, &[mutex]), Some(failed(0x8001_0009)), "which the first no longer does");
    assert_eq!(call(&mut k, 0, 101, &[mutex]), Some(failed(EBUSY)), "nor can it be destroyed while held");
}

#[test]
fn a_wait_with_a_time_ends_when_the_time_has_passed() {
    let mut k = kernel(Places::default(), 1);
    assert_eq!(call(&mut k, 0, 90, &[u64::from(DATA), u64::from(DATA + 0x100), 0, 1]), Some(0));
    let semaphore = word(&k, DATA);
    assert_eq!(call(&mut k, 0, 92, &[semaphore, 5000]), None);
    // Nothing is ready, so the time goes to the wait's end: five milliseconds.
    k.run(6_000_000);
    assert_eq!(k.threads[0].ppu.r[3], failed(0x8001_000b));
    assert!(k.time >= 5_000_000);
}

#[test]
fn an_event_sent_to_a_port_reaches_who_waits_at_its_queue() {
    let mut k = kernel(Places::default(), 2);
    k.memory.set_u32(DATA + 0x100, 2);
    assert_eq!(call(&mut k, 0, 128, &[u64::from(DATA), u64::from(DATA + 0x100), 0, 8]), Some(0));
    let queue = word(&k, DATA);
    assert_eq!(call(&mut k, 0, 134, &[u64::from(DATA + 8), 1, 0x77]), Some(0));
    let port = word(&k, DATA + 8);
    assert_eq!(call(&mut k, 0, 138, &[port, 1, 2, 3]), Some(failed(0x8001_0016)), "not connected yet");
    assert_eq!(call(&mut k, 0, 136, &[port, queue]), Some(0));
    assert_eq!(call(&mut k, 1, 130, &[queue, 0, 0]), None);
    assert_eq!(call(&mut k, 0, 138, &[port, 1, 2, 3]), Some(0));
    assert_eq!(k.threads[1].state, State::Ready);
    assert_eq!(k.threads[1].ppu.r[3..8], [0, 0x77, 1, 2, 3], "the port's name and the three values");
    // With nobody waiting, events queue up to the queue's size.
    for n in 0..8 {
        assert_eq!(call(&mut k, 0, 138, &[port, n, 0, 0]), Some(0));
    }
    assert_eq!(call(&mut k, 0, 138, &[port, 9, 0, 0]), Some(failed(EBUSY)));
}

#[test]
fn a_flag_wakes_who_waits_for_its_bits_and_tells_it_the_pattern() {
    let mut k = kernel(Places::default(), 2);
    k.memory.set_u32(DATA + 0x100, 2);
    assert_eq!(call(&mut k, 0, 82, &[u64::from(DATA), u64::from(DATA + 0x100), 0b0001]), Some(0));
    let flag = word(&k, DATA);
    // All of two bits, cleared once seen; the pattern is to be written at DATA + 0x40.
    assert_eq!(call(&mut k, 1, 85, &[flag, 0b0110, 1 | 0x10, u64::from(DATA + 0x40), 0]), None);
    assert_eq!(call(&mut k, 0, 87, &[flag, 0b0010]), Some(0));
    assert!(matches!(k.threads[1].state, State::Waiting(_)), "one bit of the two is not enough");
    assert_eq!(call(&mut k, 0, 87, &[flag, 0b0100]), Some(0));
    assert_eq!(k.threads[1].state, State::Ready);
    // What the waiter is told is written when it next runs: it may be of another process.
    assert_eq!(k.threads[1].writes, [(DATA + 0x40, 0b0111)]);
    assert_eq!(call(&mut k, 0, 139, &[flag, u64::from(DATA + 0x48)]), Some(0));
    assert_eq!(k.memory.u64(DATA + 0x48), Some(0b0001), "the two bits were cleared");
}

#[test]
fn what_is_made_with_a_key_is_one_object_for_every_process() {
    let mut k = kernel(Places::default(), 1);
    // A mutex's attributes: shared between processes, by a key, made or taken as it comes.
    let attributes = DATA + 0x100;
    k.memory.set_u32(attributes, 2);
    k.memory.set_u32(attributes + 8, 0x100);
    k.memory.set_u64(attributes + 16, 0x1234);
    k.memory.set_u32(attributes + 24, 3);
    assert_eq!(call(&mut k, 0, 100, &[u64::from(DATA), u64::from(attributes)]), Some(0));
    assert_eq!(call(&mut k, 0, 100, &[u64::from(DATA + 4), u64::from(attributes)]), Some(0));
    assert_eq!(word(&k, DATA), word(&k, DATA + 4), "the same mutex");
    // Asked to be made anew, it is refused: there is one.
    k.memory.set_u32(attributes + 24, 1);
    assert_eq!(call(&mut k, 0, 100, &[u64::from(DATA + 4), u64::from(attributes)]), Some(failed(EEXIST)));
    // Without the word that says it is shared, the key is not looked at.
    k.memory.set_u32(attributes + 8, 0x200);
    assert_eq!(call(&mut k, 0, 100, &[u64::from(DATA + 4), u64::from(attributes)]), Some(0));
    assert_ne!(word(&k, DATA), word(&k, DATA + 4));
}

#[test]
fn memory_two_processes_map_holds_the_same_bytes_for_both() {
    let mut k = kernel(Places::default(), 1);
    let first = k.process;
    let second = k.new_process();
    k.switch(second);
    k.memory.map(DATA, PAGE as u32);
    k.memory.set_u32(DATA + 0xff00, DATA + 0xff10);
    let other = k.spawn(DATA + 0xff00, "of the second", 1000, 0x4000, true).unwrap();
    k.threads[other].state = State::Ready;
    assert_eq!((k.threads[0].process, k.threads[other].process), (first, second));
    // Each asks for a part of its addresses, and for the memory by the same key.
    let mut mapped = [0; 2];
    for (n, thread) in [0, other].into_iter().enumerate() {
        assert_eq!(call(&mut k, thread, 330, &[0x1000_0000, 0x200, 0, u64::from(DATA + 0x10)]), Some(0));
        assert_eq!(call(&mut k, thread, 332, &[0x77, 0x2_0000, 0x200, u64::from(DATA + 0x14)]), Some(0));
        let (part, memory) = (word(&k, DATA + 0x10), word(&k, DATA + 0x14));
        // The second maps it a page further in, so that the two addresses differ.
        mapped[n] = part as u32 + (n * PAGE) as u32;
        assert_eq!(call(&mut k, thread, 334, &[u64::from(mapped[n]), memory, 0x4_0000]), Some(0));
    }
    assert_ne!(mapped[0], mapped[1]);
    // The second is at hand: what it writes, the first reads at its own address, and back.
    assert!(k.memory.write(mapped[1] + 0x1_fff0, b"from the second"));
    k.switch(first);
    assert_eq!(k.memory.text(mapped[0] + 0x1_fff0, 32).as_deref(), Some("from the second"));
    assert!(!k.memory.mapped(mapped[1] + 0x1_0000) || mapped[1] + 0x1_0000 < mapped[0] + 0x2_0000);
    k.memory.set_u32(mapped[0], 0xcafe_f00d);
    k.switch(second);
    assert_eq!(k.memory.u32(mapped[1]), Some(0xcafe_f00d));
    // Unmapped by the second, it is still the first's, and cannot be freed while it is.
    assert_eq!(call(&mut k, other, 335, &[u64::from(mapped[1]), u64::from(DATA + 0x18)]), Some(0));
    let memory = word(&k, DATA + 0x18);
    assert!(!k.memory.mapped(mapped[1]));
    assert_eq!(call(&mut k, other, 329, &[memory]), Some(failed(EBUSY)));
    k.switch(first);
    assert_eq!(k.memory.u32(mapped[0]), Some(0xcafe_f00d));
}

#[test]
fn the_firmwares_device_is_read_and_the_others_are_written_apart() {
    let root = std::env::temp_dir().join(format!("ra-ps3-files-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (firmware, files) = (root.join("firmware"), root.join("files"));
    std::fs::create_dir_all(firmware.join("dev_flash/vsh")).unwrap();
    std::fs::create_dir_all(firmware.join("dev_flash2/etc")).unwrap();
    std::fs::write(firmware.join("dev_flash/vsh/a.txt"), b"of the firmware").unwrap();
    std::fs::write(firmware.join("dev_flash2/etc/settings"), b"as packaged").unwrap();
    let mut k = kernel(Places { firmware: firmware.clone(), files: Some(files.clone()) }, 1);
    let (path, descriptor, buffer, count) = (DATA + 0x200, DATA, DATA + 0x400, DATA + 8);
    let open = |k: &mut Kernel, name: &str, flags: u64| {
        k.memory.write(path, format!("{name}\0").as_bytes());
        call(k, 0, 801, &[u64::from(path), flags, u64::from(descriptor)])
    };
    // Read from the firmware's device; it is not written.
    assert_eq!(open(&mut k, "/dev_flash/vsh/a.txt", 0), Some(0));
    let file = word(&k, descriptor);
    assert_eq!(call(&mut k, 0, 802, &[file, u64::from(buffer), 64, u64::from(count)]), Some(0));
    assert_eq!((k.memory.u64(count), k.memory.text(buffer, 64).as_deref()), (Some(15), Some("of the firmware")));
    assert_eq!(call(&mut k, 0, 804, &[file]), Some(0));
    assert_eq!(open(&mut k, "/dev_flash/vsh/a.txt", 1), Some(failed(EROFS)));
    assert_eq!(open(&mut k, "/dev_flash/vsh/none", 0), Some(failed(0x8001_0006)));
    assert_eq!(open(&mut k, "/dev_none/a", 0), Some(failed(0x8001_0006)), "a device there is none of");
    // A settings file is as packaged until it is written; then the written one is apart.
    assert_eq!(open(&mut k, "/dev_flash2/etc/settings", 0o1002), Some(0));
    let file = word(&k, descriptor);
    k.memory.write(buffer, b"changed");
    assert_eq!(call(&mut k, 0, 803, &[file, u64::from(buffer), 7, u64::from(count)]), Some(0));
    assert_eq!(call(&mut k, 0, 804, &[file]), Some(0));
    assert_eq!(std::fs::read(files.join("dev_flash2/etc/settings")).unwrap(), b"changed");
    assert_eq!(std::fs::read(firmware.join("dev_flash2/etc/settings")).unwrap(), b"as packaged");
    // A folder's entries, its own two first.
    k.memory.write(path, b"/dev_flash/vsh\0");
    assert_eq!(call(&mut k, 0, 805, &[u64::from(path), u64::from(descriptor)]), Some(0));
    let folder = word(&k, descriptor);
    let mut names = Vec::new();
    loop {
        assert_eq!(call(&mut k, 0, 806, &[folder, u64::from(buffer), u64::from(count)]), Some(0));
        if k.memory.u64(count) == Some(0) {
            break;
        }
        names.push(k.memory.text(buffer + 2, 255).unwrap());
    }
    assert_eq!(names, [".", "..", "a.txt"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_outputs_chip_answers_each_packet_and_a_read_waits_for_one() {
    let mut k = kernel(Places::default(), 2);
    let (packet, answer) = (DATA + 0x100, DATA + 0x200);
    // The reader waits: nothing was sent.
    assert_eq!(call(&mut k, 1, 368, &[u64::from(answer), 0x400, 1]), None);
    let waiting_at = k.threads[1].ppu.pc;
    // A packet of no body, sent in two parts.
    k.memory.write(packet, &[0, 1, 0, 4, 0x01, 0, 0, 0x01]);
    assert_eq!(call(&mut k, 0, 369, &[u64::from(packet), 5, 2]), Some(5));
    assert!(matches!(k.threads[1].state, State::Waiting(_)), "half a packet is not answered");
    assert_eq!(call(&mut k, 0, 369, &[u64::from(packet + 5), 3, 2]), Some(3));
    assert_eq!(k.threads[1].state, State::Ready);
    // It makes its call again, from the instruction before where a call leaves a thread.
    assert_eq!(waiting_at, k.threads[1].ppu.pc);
    let again: Vec<u64> = k.threads[1].ppu.r[3..6].to_vec();
    assert_eq!(call(&mut k, 1, 368, &again), Some(12));
    let mut bytes = [0; 12];
    k.memory.read(answer, &mut bytes);
    assert_eq!(bytes, [0, 1, 0, 8, 0x81, 0, 0, 0x01, 0, 0, 0, 0], "the packet's number marked, and done");
    assert_eq!(call(&mut k, 0, 368, &[u64::from(answer), 0x400, 0]), Some(0), "a read that does not wait");
}

#[test]
fn who_listens_for_a_pad_is_told_of_the_one_in_the_first_port() {
    let mut k = kernel(Places::default(), 1);
    k.memory.set_u32(DATA + 0x100, 2);
    assert_eq!(call(&mut k, 0, 128, &[u64::from(DATA), u64::from(DATA + 0x100), 0, 8]), Some(0));
    let queue = word(&k, DATA);
    assert_eq!(call(&mut k, 0, 516, &[queue, u64::from(DATA + 4)]), Some(0));
    let config = word(&k, DATA + 4);
    assert_eq!(call(&mut k, 0, 519, &[config, 0x11, 0, 0, 0, 1, u64::from(DATA + 8)]), Some(0));
    let listener = word(&k, DATA + 8);
    // The event: from a device, through this way in, of one that is there, with its size.
    assert_eq!(call(&mut k, 0, 130, &[queue, 0, 0]), Some(0));
    let [source, through, which, size] = k.threads[0].ppu.r[4..8] else { unreachable!() };
    assert_eq!((source, through, which >> 32, size), (1, config, 1, 0x28 + 0x1a));
    assert_eq!(call(&mut k, 0, 518, &[config, which & 0xffff_ffff, u64::from(DATA + 0x200), 0x20]), Some(failed(0x8001_0001)), "no room");
    assert_eq!(call(&mut k, 0, 518, &[config, which & 0xffff_ffff, u64::from(DATA + 0x200), 0x100]), Some(0));
    assert_eq!(word(&k, DATA + 0x200), listener);
    assert_eq!((word(&k, DATA + 0x204), k.memory.u64(DATA + 0x208), word(&k, DATA + 0x220)), (1, Some(0x11), 0x1a));
    // The vendor and the product of the pad.
    assert_eq!((k.memory.u16(DATA + 0x228 + 10), k.memory.u16(DATA + 0x228 + 12)), (Some(0x054c), Some(0x0268)));
    assert_eq!(
        call(&mut k, 0, 518, &[config, which & 0xffff_ffff, u64::from(DATA + 0x200), 0x100]),
        Some(failed(0x8001_0005)),
        "read once"
    );
}

#[test]
fn a_light_condition_hands_who_waited_to_its_mutex_or_has_it_try_again() {
    let mut k = kernel(Places::default(), 3);
    assert_eq!(call(&mut k, 0, 95, &[u64::from(DATA), 2]), Some(0));
    let mutex = word(&k, DATA);
    assert_eq!(call(&mut k, 0, 111, &[u64::from(DATA + 4), 0x1234, 0, 0]), Some(failed(0x8001_0005)), "of no mutex");
    assert_eq!(call(&mut k, 0, 111, &[u64::from(DATA + 4), mutex, 0, 0]), Some(0));
    let condition = word(&k, DATA + 4);
    let anyone = u64::from(u32::MAX);
    // Nobody waits: what that is depends on what the caller says of the mutex.
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, anyone, 2]), Some(0));
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, anyone, 3]), Some(failed(0x8001_0006)));
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, anyone, 1]), Some(failed(0x8001_0009)));
    assert_eq!(call(&mut k, 0, 116, &[condition, mutex, 1]), Some(0));
    // A wait lets go of the mutex: the next to lock has it at once.
    assert_eq!(call(&mut k, 1, 113, &[condition, mutex, 0]), None);
    assert_eq!(call(&mut k, 0, 97, &[mutex, 0]), Some(0));
    assert_eq!(call(&mut k, 0, 112, &[condition]), Some(failed(EBUSY)), "not destroyed while one waits");
    // Signalled by who holds the mutex, the thread waits for the mutex, and has it at the unlock.
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, anyone, 1]), Some(0));
    assert_ne!(k.threads[1].state, State::Ready);
    assert_eq!(call(&mut k, 0, 98, &[mutex]), Some(0));
    assert_eq!((k.threads[1].state.clone(), k.threads[1].ppu.r[3]), (State::Ready, 0));
    // Signalled by one that does not, it is told to try for the mutex itself; so are all.
    assert_eq!(call(&mut k, 1, 113, &[condition, mutex, 0]), None);
    assert_eq!(call(&mut k, 2, 113, &[condition, mutex, 0]), None);
    let second = u64::from(k.threads[2].id);
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, second, 2]), Some(0));
    assert_eq!((k.threads[2].state.clone(), k.threads[2].ppu.r[3]), (State::Ready, failed(EBUSY)));
    assert_eq!(call(&mut k, 0, 115, &[condition, mutex, second, 2]), Some(failed(0x8001_0009)), "it waits no longer");
    assert_eq!(call(&mut k, 2, 113, &[condition, mutex, 0]), None);
    assert_eq!(call(&mut k, 0, 116, &[condition, mutex, 1]), Some(2), "both are the mutex's now");
    assert_eq!(call(&mut k, 0, 98, &[mutex]), Some(0));
    assert_eq!(call(&mut k, 0, 98, &[mutex]), Some(0));
    assert_eq!((k.threads[1].state.clone(), k.threads[2].state.clone()), (State::Ready, State::Ready));
    // An unlock for one that is to try again says so to the next that locks, once.
    assert_eq!(call(&mut k, 0, 99, &[mutex]), Some(0), "the waits left it free");
    assert_eq!(call(&mut k, 0, 117, &[mutex]), Some(0));
    assert_eq!(call(&mut k, 0, 97, &[mutex, 0]), Some(failed(EBUSY)));
    assert_eq!(call(&mut k, 0, 99, &[mutex]), Some(failed(EBUSY)), "and it is not free after");
    assert_eq!(call(&mut k, 0, 112, &[condition]), Some(0));
}
