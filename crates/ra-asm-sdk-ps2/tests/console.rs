//! The SDK's console over a machine whose Graphics Synthesizer is the repository's own: what the
//! console says it has, its clock, threads, mutexes and events through the kernel's calls, its
//! log, and the frame a program draws as the synthesizer then shows it.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

use common::{MAIN, Os, Wire, blank, calls, machine, picture};
use ra_asm_sdk::{Console, Error, Event, FOREVER, LogLevel, MemoryKind, Mutex, PixelFormat, Region, Thread, caps, event, open};
use ra_asm_sdk_ps2::kernel::number;
use ra_asm_sdk_ps2::{Config, Ps2, Shared, console, dma, gs, map, timer};

const STAGING: u32 = 0x10_0000;
const STACK: usize = 4096;

/// A console with room for `pixels` bytes of frame and `staging` bytes on their way to the chip.
fn console_with(pal: bool, pixels: usize, staging: u32) -> Ps2<Wire, Os> {
    let stacks = Box::leak(vec![0u8; console::THREADS * STACK].into_boxed_slice());
    let config = Config {
        shared: Box::leak(Box::new(Shared::new())),
        pixels: Box::leak(vec![0xaa; pixels].into_boxed_slice()),
        staging: STAGING,
        staging_len: staging,
        heap: Region { base: 0x20_0000, len: 0x100_0000 },
        stacks: Region { base: stacks.as_ptr() as usize, len: stacks.len() },
        gp: 0x12_90f0,
        pal,
        timer: 1,
        patience: 16,
    };
    Ps2::new(Wire, config)
}

fn console(pal: bool) -> Ps2<Wire, Os> {
    console_with(pal, 640 * 512 * 4, 64 << 10)
}

#[test]
fn it_says_what_it_has_and_refuses_the_rest() {
    let ps2 = console(false);
    let info = ps2.info();
    assert_eq!((info.name(), info.cpus, info.pad_ports, info.ram_bytes), ("ps2", 1, 0, 32 << 20));
    assert_eq!(info.caps, caps::MEMORY | caps::CLOCK | caps::SLEEP | caps::THREADS | caps::FRAME | caps::VBLANK | caps::LOG | caps::KERNEL);
    let region = |n: u32| ps2.memory_region(n).map(|r| (r.region.base, r.region.len, r.kind));
    assert_eq!(region(0), Ok((0, 32 << 20, MemoryKind::MAIN)));
    assert_eq!(region(1), Ok((0x7000_0000, 0x4000, MemoryKind::MAIN)));
    assert_eq!(region(2), Ok((0x1fc0_0000, 4 << 20, MemoryKind::ROM)));
    assert_eq!(region(3), Err(Error::NotFound));
    assert_eq!(ps2.heap(), Ok(Region { base: 0x20_0000, len: 0x100_0000 }));
    assert_eq!(ps2.file_open("cdrom0:/A", open::READ).err(), Some(Error::Unsupported));
    assert_eq!(ps2.device(0).err(), Some(Error::Unsupported));
    assert_eq!(ps2.sound_open(48_000, 2).err(), Some(Error::Unsupported));
    assert_eq!(ps2.pad_read(0).err(), Some(Error::Unsupported));
    assert_eq!(ps2.frame_set_palette(&[0]).err(), Some(Error::Unsupported));
}

#[test]
fn it_starts_its_timer_the_dma_controller_and_the_count_of_blanks() {
    let _ps2 = console(false);
    machine(|m| {
        assert_eq!(m.registers[&(timer::base(1) + timer::MODE)], 0xc83, "the lines of the picture, counting");
        assert_eq!(m.registers[&dma::D_CTRL] & 1, 1);
        assert!(m.handler.is_some() && m.line_on);
    });
    assert_eq!(calls(number::CHANGE_THREAD_PRIORITY), [[MAIN as u64, 64]]);
    assert_eq!(calls(number::ADD_INTC_HANDLER)[0][2], u64::MAX, "behind the handlers already there");
    assert_eq!(calls(number::ENABLE_INTC), [[2]]);
}

#[test]
fn the_clock_adds_the_lines_since_it_was_last_asked() {
    let ps2 = console(false);
    machine(|m| m.lines_a_read = 100);
    // A line is 63.5 microseconds.
    assert_eq!(ps2.clock_us(), Ok(100 * 585_625 / 9_216));
    assert_eq!(ps2.clock_us(), Ok(12_708));
    // The timer's sixteen bits go round, and the clock goes on.
    machine(|m| m.lines_a_read = 0x6000);
    let times: Vec<u64> = (0..4).map(|_| ps2.clock_us().unwrap()).collect();
    assert!(
        times.windows(2).all(|pair| pair[1] - pair[0] == 0x6000 * 585_625 / 9_216 || pair[1] - pair[0] == 0x6000 * 585_625 / 9_216 + 1)
    );
    assert_eq!(times[3], (200 + 4 * 0x6000) * 585_625 / 9_216);
}

#[test]
fn a_sleep_gives_way_until_its_time_has_passed() {
    let ps2 = console(false);
    machine(|m| m.lines_a_read = 100);
    let before = ps2.clock_us().unwrap();
    ps2.sleep_us(50_000).unwrap();
    assert!(ps2.clock_us().unwrap() - before >= 50_000);
    let gave_way = calls(number::ROTATE_THREAD_READY_QUEUE);
    assert!(!gave_way.is_empty() && gave_way.iter().all(|arguments| arguments == &[64]));
    ps2.thread_yield().unwrap();
    assert_eq!(calls(number::ROTATE_THREAD_READY_QUEUE).len(), gave_way.len() + 1);
}

#[test]
fn the_blanks_are_counted_by_the_kernels_handler() {
    let ps2 = console(false);
    assert_eq!(ps2.frame_count(), Ok(0));
    blank();
    blank();
    assert_eq!(ps2.frame_count(), Ok(2));
    machine(|m| m.blank_on_yield = true);
    assert_eq!(ps2.frame_wait_vblank(), Ok(()));
    assert_eq!(ps2.frame_count(), Ok(3));
    // Without a blank the wait ends after a second of the clock.
    machine(|m| (m.blank_on_yield, m.lines_a_read) = (false, 1000));
    assert_eq!(ps2.frame_wait_vblank(), Err(Error::TimedOut));
}

static RAN: AtomicUsize = AtomicUsize::new(0);

extern "C" fn run(argument: usize) {
    RAN.fetch_add(argument, SeqCst);
}

#[test]
fn a_thread_is_the_kernels_and_a_join_waits_for_its_end() {
    let ps2 = console(false);
    assert_eq!(ps2.thread_current(), Ok(Thread::MAIN));
    let thread = ps2.thread_spawn(run, 7, 0).unwrap();
    assert_eq!((thread, RAN.load(SeqCst)), (Thread(1), 7), "the machine's kernel runs a thread as it is started");
    let (param, stacks) = machine(|m| (m.threads[0], m.threads.len()));
    assert_eq!((stacks, param.stack_size, param.gp, param.priority), (1, STACK as i32, 0x12_90f0, 64));
    assert_eq!(calls(number::START_THREAD)[0][0], 2);
    assert_eq!(calls(number::SIGNAL_SEMA), [[0]], "the thread's end is signalled");
    assert_eq!(calls(number::EXIT_DELETE_THREAD).len(), 1);
    // Seen from the thread itself.
    machine(|m| m.current = 2);
    assert_eq!(ps2.thread_current(), Ok(thread));
    assert_eq!(ps2.thread_join(thread), Err(Error::InvalidArgument), "a thread does not wait for itself");
    machine(|m| m.current = 9);
    assert_eq!(ps2.thread_current(), Err(Error::NotFound));
    machine(|m| m.current = MAIN);
    assert_eq!(ps2.thread_join(thread), Ok(()));
    assert_eq!(machine(|m| m.semaphores[0]), None, "the semaphore is freed");
    assert_eq!(ps2.thread_join(thread), Err(Error::BadHandle), "a thread is joined once");
    assert_eq!(ps2.thread_join(Thread::MAIN), Err(Error::InvalidArgument));
    assert_eq!(ps2.thread_join(Thread(99)), Err(Error::BadHandle));
}

extern "C" fn idle(_argument: usize) {}

#[test]
fn the_threads_and_their_stacks_are_as_many_as_the_console_has() {
    let ps2 = console(false);
    assert_eq!(ps2.thread_spawn(idle, 0, STACK + 1).err(), Some(Error::NoMemory), "no stack is that large");
    let threads: Vec<Thread> = (0..console::THREADS).map(|_| ps2.thread_spawn(idle, 0, STACK).unwrap()).collect();
    assert_eq!(ps2.thread_spawn(idle, 0, 0).err(), Some(Error::NoMemory));
    let stacks: Vec<usize> = machine(|m| m.threads.iter().map(|param| param.stack).collect());
    assert!(stacks.windows(2).all(|pair| pair[1] - pair[0] == STACK), "each its own eighth");
    ps2.thread_join(threads[3]).unwrap();
    assert_eq!(ps2.thread_spawn(idle, 0, 0), Ok(Thread(4)), "a joined thread's place is free");
}

#[test]
fn a_mutex_is_a_semaphore_of_one() {
    let ps2 = console(false);
    let mutex = ps2.mutex_create().unwrap();
    assert_eq!((mutex, machine(|m| m.semaphores[0])), (Mutex(1), Some((1, 1))));
    assert_eq!(ps2.mutex_unlock(mutex), Err(Error::InvalidArgument), "it is not locked");
    ps2.mutex_lock(mutex).unwrap();
    assert_eq!(machine(|m| m.semaphores[0]), Some((0, 1)));
    assert_eq!(ps2.mutex_destroy(mutex), Err(Error::Busy));
    ps2.mutex_unlock(mutex).unwrap();
    assert_eq!(machine(|m| m.semaphores[0]), Some((1, 1)));
    assert_eq!(ps2.mutex_destroy(mutex), Ok(()));
    assert_eq!(ps2.mutex_lock(mutex), Err(Error::BadHandle));
    assert_eq!(ps2.mutex_lock(Mutex(0)), Err(Error::BadHandle));
    assert_eq!(ps2.mutex_create(), Ok(Mutex(1)), "its place is free again");
}

#[test]
fn an_event_is_taken_by_one_wait_unless_it_is_manual() {
    let ps2 = console(false);
    assert_eq!(ps2.event_create(0x80).err(), Some(Error::InvalidArgument));
    let manual = ps2.event_create(event::MANUAL | event::SET).unwrap();
    assert_eq!((ps2.event_wait(manual, 0), ps2.event_wait(manual, FOREVER)), (Ok(()), Ok(())));
    ps2.event_reset(manual).unwrap();
    assert_eq!(ps2.event_wait(manual, 0), Err(Error::TimedOut));
    let single = ps2.event_create(0).unwrap();
    assert_eq!((manual, single), (Event(1), Event(2)));
    ps2.event_set(single).unwrap();
    assert_eq!((ps2.event_wait(single, 0), ps2.event_wait(single, 0)), (Ok(()), Err(Error::TimedOut)));
    // A wait with a time gives way until the time has passed.
    machine(|m| m.lines_a_read = 10);
    let before = calls(number::ROTATE_THREAD_READY_QUEUE).len();
    assert_eq!(ps2.event_wait(single, 10_000), Err(Error::TimedOut));
    assert!(calls(number::ROTATE_THREAD_READY_QUEUE).len() > before);
    ps2.event_destroy(single).unwrap();
    assert_eq!(ps2.event_set(single), Err(Error::BadHandle));
    assert_eq!(ps2.event_wait(Event(0), 0), Err(Error::BadHandle));
}

#[test]
fn a_line_of_the_log_goes_out_of_the_serial_port() {
    let ps2 = console(false);
    ps2.log(LogLevel::Info, "the frame is up").unwrap();
    ps2.log(LogLevel::Error, "").unwrap();
    assert_eq!(machine(|m| String::from_utf8(m.text.clone()).unwrap()), "I the frame is up\nE \n");
    // A port that never empties is given up.
    machine(|m| m.registers.insert(map::SIO_ISR, u64::from(map::SIO_ISR_TX_FULL)));
    assert_eq!(ps2.log(LogLevel::Warn, "x"), Err(Error::Io));
}

fn put(pixels: &mut [u8], width: usize, x: usize, y: usize, colour: u32) {
    pixels[4 * (y * width + x)..][..4].copy_from_slice(&colour.to_le_bytes());
}

#[test]
fn a_frame_of_32_bits_is_drawn_sent_as_image_data_and_shown() {
    let ps2 = console(false);
    assert_eq!(ps2.frame_draw(&mut |_| {}), Err(Error::InvalidArgument), "no mode yet");
    let info = ps2.frame_set_mode(640, 448, PixelFormat::ARGB8888).unwrap();
    assert_eq!((info.width, info.height, info.stride, info.format, info.refresh_mhz), (640, 448, 2560, PixelFormat::ARGB8888, 59_940));
    assert_eq!(ps2.frame_info(), Ok(info));
    // What the synthesizer was told: the first circuit alone, two fields, the first buffer.
    machine(|m| {
        let read = |offset: u32| m.gs.read(u64::from(offset));
        assert_eq!(read(gs::privileged::PMODE), 0xff25);
        assert_eq!(read(gs::privileged::SMODE2), 1);
        assert_eq!(read(gs::privileged::DISPFB1), gs::dispfb(0, 640, gs::psm::CT32, 0, 0));
        assert_eq!(read(gs::privileged::DISPLAY1), 0x278 | 50 << 12 | 3 << 23 | 2559 << 32 | 447 << 44);
        assert_eq!(read(gs::privileged::IMR), 0x7f00);
    });
    assert_eq!(calls(number::SET_GS_CRT), [[1, 2, 0]]);
    let shown = picture();
    assert_eq!((shown.width, shown.height), (640, 448));
    assert!(shown.pixels.iter().all(|pixel| *pixel == 0), "the frame starts black, whatever the memory held");

    ps2.frame_draw(&mut |pixels| {
        assert_eq!(pixels.len(), 640 * 448 * 4);
        put(pixels, 640, 3, 2, 0x80ff_0000);
        put(pixels, 640, 100, 300, 0x8000_ff00);
        put(pixels, 640, 639, 447, 0x8012_34ff);
    })
    .unwrap();
    assert!(picture().pixels.iter().all(|pixel| *pixel == 0), "nothing is shown before it is presented");
    ps2.frame_present().unwrap();
    let at = |x: usize, y: usize| picture().pixels[y * 640 + x];
    assert_eq!([at(3, 2), at(100, 300), at(639, 447), at(4, 2), at(3, 3)], [0x00ff_0000, 0x0000_ff00, 0x0012_34ff, 0, 0]);
    // The other buffer is shown now, 140 pages on; the next frame goes to the first again.
    assert_eq!(machine(|m| m.gs.read(u64::from(gs::privileged::DISPFB1))), gs::dispfb(140, 640, gs::psm::CT32, 0, 0));
    ps2.frame_draw(&mut |pixels| put(pixels, 640, 3, 2, 0x8000_00ff)).unwrap();
    assert_eq!(at(3, 2), 0x00ff_0000);
    ps2.frame_present().unwrap();
    assert_eq!((at(3, 2), at(100, 300)), (0x0000_00ff, 0x0000_ff00));
    assert_eq!(machine(|m| m.gs.read(u64::from(gs::privileged::DISPFB1))), gs::dispfb(0, 640, gs::psm::CT32, 0, 0));
}

#[test]
fn the_other_32_bit_order_is_turned_to_the_chips() {
    let ps2 = console(false);
    ps2.frame_set_mode(256, 224, PixelFormat::RGBA8888).unwrap();
    assert_eq!(calls(number::SET_GS_CRT), [[1, 2, 1]], "half the lines are a frame both fields show");
    ps2.frame_draw(&mut |pixels| put(pixels, 256, 255, 223, 0x1234_5680)).unwrap();
    ps2.frame_present().unwrap();
    let shown = picture();
    assert_eq!((shown.width, shown.height, shown.pixels[223 * 256 + 255]), (256, 224, 0x0012_3456));
}

#[test]
fn a_frame_of_16_bits_on_a_pal_console() {
    let ps2 = console(true);
    assert_eq!(ps2.frame_set_mode(320, 448, PixelFormat::RGB565).err(), Some(Error::Unsupported), "a PAL picture has 512 lines");
    let info = ps2.frame_set_mode(320, 256, PixelFormat::RGB565).unwrap();
    assert_eq!((info.stride, info.refresh_mhz), (640, 50_000));
    assert_eq!(calls(number::SET_GS_CRT), [[1, 3, 1]]);
    ps2.frame_draw(&mut |pixels| {
        pixels[2 * (7 * 320 + 5)..][..2].copy_from_slice(&0xf800_u16.to_le_bytes());
        pixels[2 * (255 * 320 + 319)..][..2].copy_from_slice(&0x07ff_u16.to_le_bytes());
    })
    .unwrap();
    ps2.frame_present().unwrap();
    let shown = picture();
    assert_eq!((shown.width, shown.height), (320, 256));
    assert_eq!([shown.pixels[7 * 320 + 5], shown.pixels[255 * 320 + 319], shown.pixels[0]], [0x00f8_0000, 0x0000_f8f8, 0]);
    // A buffer of 16 bits has pages of 64 lines: four rows of five.
    assert_eq!(machine(|m| m.gs.read(u64::from(gs::privileged::DISPFB1))), gs::dispfb(20, 320, gs::psm::CT16, 0, 0));
    // The formats with an alpha bit have their colours where the chip wants them too.
    for (format, red) in [(PixelFormat::ARGB1555, 0x7c00_u16), (PixelFormat::RGBA5551, 0xf800)] {
        ps2.frame_set_mode(320, 256, format).unwrap();
        ps2.frame_draw(&mut |pixels| pixels[..2].copy_from_slice(&red.to_le_bytes())).unwrap();
        ps2.frame_present().unwrap();
        assert_eq!(picture().pixels[..2], [0x00f8_0000, 0], "{format:?}");
    }
}

#[test]
fn a_mode_the_console_cannot_give_exactly_is_refused() {
    let ps2 = console(false);
    assert_eq!(ps2.frame_set_mode(640, 448, PixelFormat::INDEXED8).err(), Some(Error::Unsupported));
    assert_eq!(ps2.frame_set_mode(640, 480, PixelFormat::ARGB8888).err(), Some(Error::Unsupported));
    assert_eq!(ps2.frame_set_mode(600, 448, PixelFormat::ARGB8888).err(), Some(Error::Unsupported));
    assert_eq!(ps2.frame_present(), Err(Error::InvalidArgument), "no mode yet");
    // Too little memory for the frame, or for one line of it on its way.
    let small = console_with(false, 320 * 224 * 2, 64 << 10);
    assert_eq!(small.frame_set_mode(320, 224, PixelFormat::ARGB8888).err(), Some(Error::NoMemory));
    assert!(small.frame_set_mode(320, 224, PixelFormat::RGB565).is_ok());
    let narrow = console_with(false, 640 * 448 * 4, 16 * 100);
    assert_eq!(narrow.frame_set_mode(640, 448, PixelFormat::ARGB8888).err(), Some(Error::NoMemory));
}

#[test]
fn a_band_is_the_lines_the_staging_memory_holds() {
    // Room for the six quadwords in front and one line of 160.
    let ps2 = console_with(false, 640 * 224 * 4, 16 * 166);
    ps2.frame_set_mode(640, 224, PixelFormat::ARGB8888).unwrap();
    machine(|m| {
        assert_eq!(m.registers[&(dma::base(dma::channel::GIF) + dma::MADR)], u64::from(STAGING));
        // The last band sent: the last line, to the second buffer.
        let word = |at: usize| u64::from_le_bytes(m.ram[STAGING as usize + at..][..8].try_into().unwrap());
        assert_eq!([word(0), word(8)], [4 | 0x8000 | 1 << 60, 0xe]);
        assert_eq!([word(16), word(24)], [(70 * 32) << 32 | 10 << 48, 0x50]);
        assert_eq!([word(32), word(40)], [223 << 48, 0x51]);
        assert_eq!([word(48), word(56)], [0x280 | 1 << 32, 0x52]);
        assert_eq!([word(64), word(72)], [0, 0x53]);
        assert_eq!([word(80), word(88)], [0xa0 | 0x8000 | 2 << 58, 0]);
    });
    // A channel that never ends is the device's failure.
    machine(|m| m.stuck = true);
    assert_eq!(ps2.frame_present(), Err(Error::Io));
}
