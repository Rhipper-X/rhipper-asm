//! What a run shows of a program's memory while it goes, for finding out what the program waits for.

use ra_asm_ir::interp::Vm;

/// With `RA_PEEK=<address>,<address>...` (hexadecimal), prints the words of the program's
/// memory there every twenty million instructions: what a program that waits is waiting on.
pub(super) fn peek(vm: &mut Vm<'_>) {
    // With `RA_DUMP=<path>@<instructions>`, the console's RAM is written there once that many
    // instructions have run, and with `RA_PROCESSOR_TRAIL` the last crossings are printed.
    static DUMP: std::sync::OnceLock<Option<(String, u64)>> = std::sync::OnceLock::new();
    static DUMPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let dump = DUMP.get_or_init(|| {
        let text = std::env::var("RA_DUMP").ok()?;
        let (path, at) = text.rsplit_once('@')?;
        Some((path.to_owned(), at.parse().ok()?))
    });
    if let Some((path, at)) = dump
        && vm.instructions >= *at
        && !DUMPED.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        match vm.memory.read_vec(0x8000_0000, 0x20_0000) {
            Ok(ram) => {
                let _ = std::fs::write(path, ram);
                eprintln!("ra: the RAM at {} instructions is in {path}", vm.instructions);
                super::r3000::stats::dump_trail(400);
            }
            Err(stop) => eprintln!("ra: no RAM to write: {stop:?}"),
        }
    }
    static ADDRESSES: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let addresses = ADDRESSES.get_or_init(|| {
        std::env::var("RA_PEEK")
            .map(|list| list.split(',').filter_map(|a| u64::from_str_radix(a.trim(), 16).ok()).collect())
            .unwrap_or_default()
    });
    if addresses.is_empty() || vm.instructions < NEXT.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    NEXT.store(vm.instructions + 20_000_000, std::sync::atomic::Ordering::Relaxed);
    let words: Vec<String> = addresses.iter().map(|a| format!("{a:x}={:x}", vm.memory.read_u32(*a).unwrap_or(0xdead_dead))).collect();
    eprintln!("peek @{}: {}", vm.instructions, words.join(" "));
}
