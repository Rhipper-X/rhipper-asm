//! The writer of a linked program as a static 32-bit ELF executable.
//!
//! The file is the header, the program headers, the bytes of each load, the symbol table with
//! its names, the section names, and last the section headers. A load is a run of segments that
//! follow each other in memory; zeroed storage ends a load, as it has no bytes in the file.

use crate::image::{Image, SymbolKind};
use crate::object::{Order, SHF_ALLOC, SHF_EXECINSTR, SHF_WRITE, SHT_NOBITS, SHT_PROGBITS, SHT_STRTAB, SHT_SYMTAB, STT_FUNC, STT_OBJECT};

/// Two segments this far apart or further do not share a load.
const GAP: u32 = 0x1000;

/// A run of segments one program header loads.
struct Load {
    address: u32,
    bytes: Vec<u8>,
    memory: u32,
    align: u32,
    write: bool,
    execute: bool,
    offset: u32,
}

/// A table of names: each is added once and known by its offset.
struct Names(Vec<u8>);

impl Names {
    fn add(&mut self, name: &str) -> u32 {
        let at = self.0.len() as u32;
        self.0.extend_from_slice(name.as_bytes());
        self.0.push(0);
        at
    }
}

fn pad(out: &mut Vec<u8>, align: u32) {
    while !out.len().is_multiple_of(align as usize) {
        out.push(0);
    }
}

pub(crate) fn write(image: &Image) -> Vec<u8> {
    let order = Order(image.big);

    // The loads, and for each segment which load it is in.
    let mut loads: Vec<Load> = Vec::new();
    let mut load_of = Vec::new();
    for segment in &image.segments {
        let joins = loads.last().is_some_and(|load| {
            let end = load.address.wrapping_add(load.memory);
            let filled = load.bytes.len() as u32 == load.memory;
            segment.address >= end && segment.address - end < GAP && (filled || segment.zeroed())
        });
        if !joins {
            loads.push(Load { address: segment.address, bytes: Vec::new(), memory: 0, align: 4, write: false, execute: false, offset: 0 });
        }
        let load = loads.last_mut().expect("one was just pushed when there was none");
        if !segment.zeroed() {
            load.bytes.resize((segment.address - load.address) as usize, 0);
            load.bytes.extend_from_slice(&segment.bytes);
        }
        load.memory = segment.end() - load.address;
        load.align = load.align.max(segment.align);
        load.write |= segment.write;
        load.execute |= segment.execute;
        load_of.push(loads.len() - 1);
    }

    let mut out = vec![0; 52 + 32 * loads.len()];
    for load in &mut loads {
        // A load's place in the file agrees with its address, modulo its alignment.
        while out.len() as u32 % load.align != load.address % load.align {
            out.push(0);
        }
        load.offset = out.len() as u32;
        out.extend_from_slice(&load.bytes);
    }

    // The symbols: the empty one, the local ones, the global ones.
    let mut strings = Names(vec![0]);
    let mut table = vec![0; 16];
    let locals = 1 + image.symbols.iter().filter(|s| !s.global).count();
    for global in [false, true] {
        for symbol in image.symbols.iter().filter(|s| s.global == global) {
            order.put32(&mut table, strings.add(&symbol.name));
            order.put32(&mut table, symbol.address);
            order.put32(&mut table, symbol.size);
            let kind = match symbol.kind {
                SymbolKind::Function => STT_FUNC,
                SymbolKind::Object => STT_OBJECT,
                SymbolKind::Other => 0,
            };
            table.extend_from_slice(&[u8::from(global) << 4 | kind, 0]);
            order.put16(&mut table, symbol.segment.map_or(0xfff1, |n| n as u16 + 1));
        }
    }

    // The section headers: the empty one, the segments, and the three tables.
    let mut titles = Names(vec![0]);
    let mut headers: Vec<[u32; 10]> = vec![[0; 10]];
    for (segment, &load) in image.segments.iter().zip(&load_of) {
        let load = &loads[load];
        let flags = SHF_ALLOC | if segment.write { SHF_WRITE } else { 0 } | if segment.execute { SHF_EXECINSTR } else { 0 };
        let kind = if segment.zeroed() { SHT_NOBITS } else { SHT_PROGBITS };
        let offset = load.offset + (segment.address - load.address).min(load.bytes.len() as u32);
        headers.push([titles.add(&segment.name), kind, flags, segment.address, offset, segment.size, 0, 0, segment.align, 0]);
    }
    let first_table = headers.len() as u32;
    pad(&mut out, 4);
    headers.push([titles.add(".symtab"), SHT_SYMTAB, 0, 0, out.len() as u32, table.len() as u32, first_table + 1, locals as u32, 4, 16]);
    out.extend_from_slice(&table);
    headers.push([titles.add(".strtab"), SHT_STRTAB, 0, 0, out.len() as u32, strings.0.len() as u32, 0, 0, 1, 0]);
    out.extend_from_slice(&strings.0);
    let title = titles.add(".shstrtab");
    headers.push([title, SHT_STRTAB, 0, 0, out.len() as u32, titles.0.len() as u32, 0, 0, 1, 0]);
    out.extend_from_slice(&titles.0);
    pad(&mut out, 4);
    let headers_at = out.len() as u32;
    for header in &headers {
        for &field in header {
            order.put32(&mut out, field);
        }
    }

    // The file's header, and the program headers behind it.
    let mut head = b"\x7fELF".to_vec();
    head.extend_from_slice(&[1, if image.big { 2 } else { 1 }, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    order.put16(&mut head, 2);
    order.put16(&mut head, image.machine.code());
    for word in [1, image.entry, 52, headers_at, image.flags] {
        order.put32(&mut head, word);
    }
    for half in [52, 32, loads.len(), 40, headers.len(), headers.len() - 1] {
        order.put16(&mut head, half as u16);
    }
    for load in &loads {
        let flags = 4 | if load.write { 2 } else { 0 } | u32::from(load.execute);
        for word in [1, load.offset, load.address, load.address, load.bytes.len() as u32, load.memory, flags, load.align] {
            order.put32(&mut head, word);
        }
    }
    out[..head.len()].copy_from_slice(&head);
    out
}
