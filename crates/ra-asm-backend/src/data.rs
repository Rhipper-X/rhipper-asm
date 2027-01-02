//! The globals of a module as the assembler's data directives: bytes in the machine's order,
//! and a `.long` for each address the linker fills in.

use std::fmt::Write;

use crate::Error;
use crate::ir::{Const, Module, Type};
use crate::legalize::mangle;

enum Chunk {
    Bytes(Vec<u8>),
    /// The address of a symbol with a number added: four bytes.
    Symbol(String, i64),
    Zero(u64),
}

struct Data<'a> {
    module: &'a Module,
    chunks: Vec<Chunk>,
}

impl Data<'_> {
    fn bytes(&mut self, bytes: &[u8]) {
        if let Some(Chunk::Bytes(last)) = self.chunks.last_mut() {
            last.extend_from_slice(bytes);
        } else {
            self.chunks.push(Chunk::Bytes(bytes.to_vec()));
        }
    }

    fn zero(&mut self, count: u64) {
        if count == 0 {
        } else if let Some(Chunk::Zero(last)) = self.chunks.last_mut() {
            *last += count;
        } else {
            self.chunks.push(Chunk::Zero(count));
        }
    }

    /// The low `size` bytes of a number in the machine's order.
    fn number(&mut self, value: u64, size: u64) {
        // Of more than a doubleword only the low one is ever anything but zeros.
        if size > 8 {
            let (high, low) = (0, value);
            let (first, second) = if self.module.layout.big_endian { (high, low) } else { (low, high) };
            self.number(first, size - 8);
            self.number(second, 8);
            return;
        }
        let size = size as usize;
        if self.module.layout.big_endian {
            self.bytes(&value.to_be_bytes()[8 - size..]);
        } else {
            self.bytes(&value.to_le_bytes()[..size]);
        }
    }

    fn value(&mut self, ty: &Type, value: &Const) -> Result<(), String> {
        let ty = self.module.resolve(ty)?;
        let size = self.module.size_of(ty)?;
        if matches!(value, Const::Zero | Const::Undef | Const::Null) {
            self.zero(size);
            return Ok(());
        }
        match (ty, value) {
            (Type::Int(_), Const::Wide(value)) if size == 16 => {
                let (high, low) = ((*value >> 64) as u64, *value as u64);
                let (first, second) = if self.module.layout.big_endian { (high, low) } else { (low, high) };
                self.number(first, 8);
                self.number(second, 8);
            }
            (Type::Int(_), Const::Int(value)) => self.number(*value, size),
            (Type::Float, Const::Float(value)) => self.number(u64::from((*value as f32).to_bits()), 4),
            (Type::Double, Const::Float(value)) => self.number(value.to_bits(), 8),
            (Type::Ptr | Type::Int(32 | 64), Const::Global(_) | Const::Gep { .. } | Const::Cast(_) | Const::Int(_))
                if size == self.module.layout.ptr_bytes =>
            {
                match self.module.address(value)? {
                    (Some(symbol), offset) => self.chunks.push(Chunk::Symbol(mangle(&symbol), offset)),
                    (None, offset) => self.number(offset as u64, size),
                }
            }
            (Type::Array(..), Const::Bytes(bytes)) => self.bytes(bytes),
            (Type::Array(count, element), Const::Agg(elements)) => {
                if elements.len() as u64 != *count {
                    return Err("an array constant of the wrong length".to_owned());
                }
                for (_, value) in elements {
                    self.value(element, value)?;
                }
            }
            (Type::Struct(fields, packed), Const::Agg(values)) => {
                if fields.len() != values.len() {
                    return Err("a struct constant of the wrong number of fields".to_owned());
                }
                let mut at = 0;
                for (n, (field, (_, value))) in fields.iter().zip(values).enumerate() {
                    let offset = self.module.field_offset(fields, *packed, n)?;
                    self.zero(offset - at);
                    self.value(field, value)?;
                    at = offset + self.module.size_of(field)?;
                }
                self.zero(size - at);
            }
            (_, Const::Arith { .. }) => return Err("an `add` or `sub` of addresses in an initializer".to_owned()),
            _ => return Err("a constant that does not fit its type".to_owned()),
        }
        Ok(())
    }
}

/// Writes the module's globals: what is constant to `.rodata`, what is all zero to `.bss`,
/// the rest to `.data`.
pub(crate) fn globals(module: &Module, out: &mut String) -> Result<(), Error> {
    for global in &module.globals {
        if global.name.starts_with("llvm.") {
            continue;
        }
        let located = |message: String| Error::at(global.line, format!("@{}: {message}", global.name));
        let mut data = Data { module, chunks: Vec::new() };
        data.value(&global.ty, &global.init).map_err(located)?;
        let align = global.align.unwrap_or(module.align_of(&global.ty).map_err(located)?).max(1);
        if !align.is_power_of_two() {
            return Err(located(format!("an alignment of {align}")));
        }
        let blank = data.chunks.iter().all(|chunk| match chunk {
            Chunk::Zero(_) => true,
            Chunk::Bytes(bytes) => bytes.iter().all(|&byte| byte == 0),
            Chunk::Symbol(..) => false,
        });
        let section = if global.constant {
            ".rodata"
        } else if blank {
            ".bss"
        } else {
            ".data"
        };
        let _ = writeln!(out, "\t{section}");
        if align > 1 {
            let _ = writeln!(out, "\t.align {}", align.trailing_zeros());
        }
        let name = mangle(&global.name);
        if global.global {
            let _ = writeln!(out, "\t.global\t{name}");
        }
        let _ = writeln!(out, "{name}:");
        // An address is a word of the machine's pointers.
        let word = if module.layout.ptr_bytes == 8 { ".quad" } else { ".long" };
        for chunk in &data.chunks {
            match chunk {
                Chunk::Bytes(bytes) => {
                    for row in bytes.chunks(16) {
                        let row: Vec<String> = row.iter().map(u8::to_string).collect();
                        let _ = writeln!(out, "\t.byte\t{}", row.join(","));
                    }
                }
                Chunk::Symbol(symbol, 0) => {
                    let _ = writeln!(out, "\t{word}\t{symbol}");
                }
                Chunk::Symbol(symbol, offset) => {
                    let _ = writeln!(out, "\t{word}\t{symbol}{offset:+}");
                }
                Chunk::Zero(count) => {
                    let _ = writeln!(out, "\t.space\t{count}");
                }
            }
        }
    }
    Ok(())
}
