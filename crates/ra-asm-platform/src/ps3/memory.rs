//! The memory of a `PlayStation 3` process: four gibibytes of addresses, of which the pages the
//! kernel has mapped hold bytes. A page is 64 KiB, the smaller of the two sizes the console has.

/// The size of a page, and the bits of an address within one.
pub const PAGE: usize = 0x1_0000;
const BITS: u32 = 16;

/// The instructions a page holds.
const WORDS: usize = PAGE / 4;

/// Code for the host that no function was compiled of is marked in a page's table by one of
/// these in place of the function's address: nothing is known of it, it was met and said to the
/// compiler, or it is inside a compiled function where a run cannot enter it.
pub const UNKNOWN: usize = 0;
pub const MET: usize = 1;
pub const WITHIN: usize = 2;

/// A stretch of code the kernel loaded: where it is, and the name its bytes have with whoever
/// compiles them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    pub start: u32,
    pub size: u32,
    pub key: u64,
}

pub struct Memory {
    pages: Vec<Option<Box<[u8]>>>,
    /// Where each page's bytes are on the host, zero for a page that is not mapped: what code
    /// compiled for the host reads memory through.
    tops: Vec<usize>,
    /// For each page that has compiled code, the function of the host to call for each
    /// instruction of it, or one of the marks.
    code: Vec<Option<Box<[usize]>>>,
    /// The code the kernel loaded here.
    pub regions: Vec<Region>,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory {
    pub fn new() -> Self {
        let count = 1usize << (32 - BITS);
        Self {
            pages: (0..count).map(|_| None).collect(),
            tops: vec![0; count],
            code: (0..count).map(|_| None).collect(),
            regions: Vec::new(),
        }
    }

    /// Maps the pages that hold `size` bytes from `at`, as zeros; a page already there stays.
    pub fn map(&mut self, at: u32, size: u32) {
        if size == 0 {
            return;
        }
        let last = (u64::from(at) + u64::from(size) - 1) >> BITS;
        for page in (at >> BITS) as usize..=(last as usize).min(self.pages.len() - 1) {
            let bytes = self.pages[page].get_or_insert_with(|| vec![0; PAGE].into_boxed_slice());
            self.tops[page] = bytes.as_mut_ptr() as usize;
        }
    }

    /// Takes away the pages wholly or partly within `size` bytes from `at`.
    pub fn unmap(&mut self, at: u32, size: u32) {
        if size == 0 {
            return;
        }
        let last = (u64::from(at) + u64::from(size) - 1) >> BITS;
        for page in (at >> BITS) as usize..=(last as usize).min(self.pages.len() - 1) {
            self.gone(page);
        }
    }

    /// A page's bytes are no longer there, and neither is what was compiled of them.
    fn gone(&mut self, page: usize) -> Option<Box<[u8]>> {
        self.tops[page] = 0;
        if self.code[page].take().is_some() {
            let (from, to) = ((page << BITS) as u64, ((page + 1) << BITS) as u64);
            self.regions.retain(|region| u64::from(region.start) >= to || u64::from(region.start) + u64::from(region.size) <= from);
        }
        self.pages[page].take()
    }

    /// Takes the page that holds an address out, with its bytes.
    pub fn take(&mut self, at: u32) -> Option<Box<[u8]>> {
        self.gone((at >> BITS) as usize)
    }

    /// Puts a page of bytes where an address is.
    pub fn put(&mut self, at: u32, mut page: Box<[u8]>) {
        debug_assert_eq!(page.len(), PAGE);
        self.gone((at >> BITS) as usize);
        self.tops[(at >> BITS) as usize] = page.as_mut_ptr() as usize;
        self.pages[(at >> BITS) as usize] = Some(page);
    }

    /// The table of where each page's bytes are, for code compiled for the host.
    pub fn tops(&self) -> *const usize {
        self.tops.as_ptr()
    }

    /// What is known of the code at an address: the function of the host to call for it, or a mark.
    #[inline]
    pub fn code(&self, at: u32) -> usize {
        match &self.code[(at >> BITS) as usize] {
            Some(page) => page[(at as usize & (PAGE - 1)) / 4],
            None => UNKNOWN,
        }
    }

    /// Sets what is known of the code at an address, in a page that is mapped.
    pub fn set_code(&mut self, at: u32, code: usize) {
        let page = (at >> BITS) as usize;
        if self.pages[page].is_some() {
            self.code[page].get_or_insert_with(|| vec![UNKNOWN; WORDS].into_boxed_slice())[(at as usize & (PAGE - 1)) / 4] = code;
        }
    }

    /// The code loaded at an address.
    pub fn region(&self, at: u32) -> Option<Region> {
        self.regions.iter().find(|region| at >= region.start && at - region.start < region.size).copied()
    }

    /// Takes code loaded at `start` as what `key` names: whatever was known of code there goes.
    pub fn found(&mut self, start: u32, size: u32, key: u64) {
        self.regions.retain(|region| region.start != start);
        self.regions.push(Region { start, size, key });
        for at in (start..start.saturating_add(size)).step_by(4) {
            if self.code(at) != UNKNOWN {
                self.set_code(at, UNKNOWN);
            }
        }
    }

    pub fn mapped(&self, at: u32) -> bool {
        self.pages[(at >> BITS) as usize].is_some()
    }

    /// The number of pages that hold bytes.
    pub fn pages(&self) -> usize {
        self.pages.iter().flatten().count()
    }

    /// Reads `out.len()` bytes from `at`, or says no if one of them is not mapped.
    pub fn read(&self, at: u32, out: &mut [u8]) -> bool {
        let mut at = at as usize;
        let mut done = 0;
        while done < out.len() {
            let (page, within) = (at >> BITS, at & (PAGE - 1));
            let Some(Some(bytes)) = self.pages.get(page) else { return false };
            let take = (PAGE - within).min(out.len() - done);
            out[done..done + take].copy_from_slice(&bytes[within..within + take]);
            done += take;
            at += take;
        }
        true
    }

    /// Writes `bytes` at `at`, or says no, having written nothing, if a byte's place is not mapped.
    pub fn write(&mut self, at: u32, bytes: &[u8]) -> bool {
        let start = at as usize;
        if bytes.is_empty() {
            return true;
        }
        let (first, last) = (start >> BITS, (start + bytes.len() - 1) >> BITS);
        if (first..=last).any(|page| !matches!(self.pages.get(page), Some(Some(_)))) {
            return false;
        }
        let (mut at, mut done) = (start, 0);
        while done < bytes.len() {
            let (page, within) = (at >> BITS, at & (PAGE - 1));
            let take = (PAGE - within).min(bytes.len() - done);
            self.pages[page].as_mut().expect("checked")[within..within + take].copy_from_slice(&bytes[done..done + take]);
            done += take;
            at += take;
        }
        true
    }

    /// `N` bytes at `at`.
    #[inline]
    pub fn load<const N: usize>(&self, at: u32) -> Option<[u8; N]> {
        let within = at as usize & (PAGE - 1);
        if within + N <= PAGE {
            let bytes = self.pages[(at >> BITS) as usize].as_deref()?;
            return bytes[within..within + N].try_into().ok();
        }
        let mut out = [0; N];
        self.read(at, &mut out).then_some(out)
    }

    #[inline]
    pub fn store<const N: usize>(&mut self, at: u32, value: [u8; N]) -> Option<()> {
        let within = at as usize & (PAGE - 1);
        if within + N <= PAGE {
            let bytes = self.pages[(at >> BITS) as usize].as_deref_mut()?;
            bytes[within..within + N].copy_from_slice(&value);
            return Some(());
        }
        self.write(at, &value).then_some(())
    }

    pub fn u8(&self, at: u32) -> Option<u8> {
        self.load::<1>(at).map(|b| b[0])
    }

    pub fn u16(&self, at: u32) -> Option<u16> {
        self.load(at).map(u16::from_be_bytes)
    }

    pub fn u32(&self, at: u32) -> Option<u32> {
        self.load(at).map(u32::from_be_bytes)
    }

    pub fn u64(&self, at: u32) -> Option<u64> {
        self.load(at).map(u64::from_be_bytes)
    }

    pub fn set_u32(&mut self, at: u32, value: u32) -> Option<()> {
        self.store(at, value.to_be_bytes())
    }

    pub fn set_u64(&mut self, at: u32, value: u64) -> Option<()> {
        self.store(at, value.to_be_bytes())
    }

    /// The text at `at` up to its zero, of at most `most` bytes.
    pub fn text(&self, at: u32, most: usize) -> Option<String> {
        let mut bytes = Vec::new();
        for n in 0..most as u32 {
            match self.u8(at.wrapping_add(n))? {
                0 => break,
                byte => bytes.push(byte),
            }
        }
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_mapped_holds_bytes_and_what_is_not_refuses() {
        let mut memory = Memory::new();
        assert!(memory.u32(0x1_0000).is_none());
        memory.map(0x1_fff0, 0x20);
        assert_eq!(memory.pages(), 2);
        // Across the two pages.
        assert!(memory.store(0x1_fffe, 0x1122_3344u32.to_be_bytes()).is_some());
        assert_eq!((memory.u16(0x1_fffe), memory.u16(0x2_0000), memory.u8(0x2_0001)), (Some(0x1122), Some(0x3344), Some(0x44)));
        // Past the second page nothing is written, not even the part that would fit.
        assert!(!memory.write(0x2_fffe, &[1, 2, 3]));
        assert_eq!(memory.u16(0x2_fffe), Some(0));
        assert!(memory.write(0x2_0010, b"a text\0more"));
        assert_eq!(memory.text(0x2_0010, 64).as_deref(), Some("a text"));
        memory.unmap(0x1_0000, 1);
        assert!(!memory.mapped(0x1_fffe) && memory.mapped(0x2_0000));
        memory.map(0xffff_fff0, 0x10);
        assert_eq!(memory.u64(0xffff_fff8), Some(0));
        assert!(memory.u64(0xffff_fffc).is_none(), "past the last address");
    }
}
