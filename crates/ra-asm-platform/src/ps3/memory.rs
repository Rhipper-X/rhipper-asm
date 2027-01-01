//! The memory of a `PlayStation 3` process: four gibibytes of addresses, of which the pages the
//! kernel has mapped hold bytes. A page is 64 KiB, the smaller of the two sizes the console has.

/// The size of a page, and the bits of an address within one.
pub const PAGE: usize = 0x1_0000;
const BITS: u32 = 16;

pub struct Memory {
    pages: Vec<Option<Box<[u8]>>>,
}

impl Default for Memory {
    fn default() -> Self {
        Self::new()
    }
}

impl Memory {
    pub fn new() -> Self {
        Self { pages: (0..1usize << (32 - BITS)).map(|_| None).collect() }
    }

    /// Maps the pages that hold `size` bytes from `at`, as zeros; a page already there stays.
    pub fn map(&mut self, at: u32, size: u32) {
        if size == 0 {
            return;
        }
        let last = (u64::from(at) + u64::from(size) - 1) >> BITS;
        for page in (at >> BITS) as usize..=(last as usize).min(self.pages.len() - 1) {
            self.pages[page].get_or_insert_with(|| vec![0; PAGE].into_boxed_slice());
        }
    }

    /// Takes away the pages wholly or partly within `size` bytes from `at`.
    pub fn unmap(&mut self, at: u32, size: u32) {
        if size == 0 {
            return;
        }
        let last = (u64::from(at) + u64::from(size) - 1) >> BITS;
        for page in (at >> BITS) as usize..=(last as usize).min(self.pages.len() - 1) {
            self.pages[page] = None;
        }
    }

    /// Takes the page that holds an address out, with its bytes.
    pub fn take(&mut self, at: u32) -> Option<Box<[u8]>> {
        self.pages[(at >> BITS) as usize].take()
    }

    /// Puts a page of bytes where an address is.
    pub fn put(&mut self, at: u32, page: Box<[u8]>) {
        debug_assert_eq!(page.len(), PAGE);
        self.pages[(at >> BITS) as usize] = Some(page);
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
