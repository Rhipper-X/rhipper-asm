//! What the port's compiled code and the run both read, which grows as programs are compiled
//! while the port runs: the table of the runtime's functions and the ranges of RAM watched.

use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, PoisonError};

use ra_asm_ir::FnType;

use crate::Host;

/// The runtime's functions compiled code calls, by number: the port's first, then each late
/// program's. A longer table takes the place of the one before, which a call may be reading, so
/// none is freed.
static IMPORTS: AtomicPtr<Vec<(String, FnType)>> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn imports() -> &'static [(String, FnType)] {
    // SAFETY: a table once stored is never freed or written.
    unsafe { IMPORTS.load(Ordering::Acquire).as_ref() }.map_or(&[], Vec::as_slice)
}

/// Adds `more` to the table and gives the number of the first of them.
pub(crate) fn add_imports(more: Vec<(String, FnType)>) -> u64 {
    static ADDING: Mutex<()> = Mutex::new(());
    let _adding = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = imports().to_vec();
    let first = all.len() as u64;
    all.extend(more);
    IMPORTS.store(Box::into_raw(Box::new(all)), Ordering::Release);
    first
}

/// The ranges of the RAM a store goes through the run for, each a start and an end.
static WATCHED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());

/// Has the stores of the program in `ranges` (offsets into the RAM, with their lengths) go
/// through the run, beside those that do: the port looks at four ranges, so the nearest are one.
pub(crate) fn watch(host: &mut Host, ranges: impl IntoIterator<Item = (u64, u64)>) {
    let mut all = WATCHED.lock().unwrap_or_else(PoisonError::into_inner);
    all.extend(ranges.into_iter().filter(|r| r.1 != 0).map(|(start, len)| (start, start + len)));
    *all = joined(std::mem::take(&mut all), host.watched.len());
    host.watched = std::array::from_fn(|n| all.get(n).map_or([0, 0], |&(start, end)| [start, end - start]));
}

/// `ranges` in order, those that touch as one, and the nearest as one until there are `most`.
fn joined(mut ranges: Vec<(u64, u64)>, most: usize) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    while out.len() > most.max(1) {
        let nearest = (1..out.len()).min_by_key(|&n| out[n].0 - out[n - 1].1).unwrap_or(1);
        out[nearest - 1].1 = out[nearest].1;
        out.remove(nearest);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::joined;

    #[test]
    fn the_nearest_ranges_are_one_until_the_port_can_look_at_them_all() {
        assert_eq!(joined(vec![(50, 60), (0, 10), (10, 20), (55, 70)], 4), [(0, 20), (50, 70)]);
        assert_eq!(joined(vec![(0, 10), (100, 110), (115, 120), (300, 310)], 3), [(0, 10), (100, 120), (300, 310)]);
        assert_eq!(joined(Vec::new(), 4), []);
    }
}
