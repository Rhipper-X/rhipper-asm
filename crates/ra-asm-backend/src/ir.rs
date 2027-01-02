//! A module of LLVM IR as the reader keeps it: the types, the constants, the globals and the
//! functions with their instructions, and the sizes the module's data layout gives its types.

use std::collections::HashMap;

/// A type of the IR. A vector, a wider float and a function type have no place here: the reader
/// refuses them where it meets them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Void,
    /// `iN`.
    Int(u32),
    Float,
    Double,
    Ptr,
    Label,
    Array(u64, Box<Type>),
    /// The fields, and whether the struct is packed.
    Struct(Vec<Type>, bool),
    /// `%name`, defined by the module or opaque.
    Named(String),
}

/// What the data layout says that the reader does not take as given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub big_endian: bool,
    /// The alignment of `i64` and of `double`, in bytes.
    pub i64_align: u64,
    pub f64_align: u64,
    /// The bytes of a pointer: four or eight.
    pub ptr_bytes: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    Int(u64),
    /// A number of a type wider than 64 bits that 64 bits do not hold.
    Wide(u128),
    Float(f64),
    Null,
    /// `zeroinitializer`.
    Zero,
    /// `undef` and `poison`: any value, and the back end makes it zero.
    Undef,
    Global(String),
    /// The elements of an array or the fields of a struct, each with its type.
    Agg(Vec<(Type, Const)>),
    /// `c"..."`.
    Bytes(Vec<u8>),
    Gep {
        base_ty: Type,
        base: Box<Const>,
        indices: Vec<(Type, Const)>,
    },
    /// `ptrtoint`, `inttoptr` and `bitcast` of a constant.
    Cast(Box<Const>),
    /// `add` or `sub` of two constants of 32 bits or of a pointer's, one of them an address: a
    /// number the code works out where it runs, and that no initializer of a global can hold.
    Arith {
        sub: bool,
        a: Box<Const>,
        b: Box<Const>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// The function's local of this number.
    Local(u32),
    Const(Const),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    UDiv,
    SDiv,
    URem,
    SRem,
    And,
    Or,
    Xor,
    Shl,
    LShr,
    AShr,
    FAdd,
    FSub,
    FMul,
    FDiv,
    FRem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IPred {
    Eq,
    Ne,
    Ugt,
    Uge,
    Ult,
    Ule,
    Sgt,
    Sge,
    Slt,
    Sle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FPred {
    False,
    Oeq,
    Ogt,
    Oge,
    Olt,
    Ole,
    One,
    Ord,
    Ueq,
    Ugt,
    Uge,
    Ult,
    Ule,
    Une,
    Uno,
    True,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastOp {
    Trunc,
    ZExt,
    SExt,
    PtrToInt,
    IntToPtr,
    Bitcast,
    SIToFP,
    UIToFP,
    FPToSI,
    FPToUI,
    FPExt,
    FPTrunc,
    Freeze,
}

/// How an argument or a result narrower than a register is widened, and whether an argument is
/// the address the result is written to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attrs {
    pub signext: bool,
    pub zeroext: bool,
    pub sret: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InstKind {
    Bin {
        op: BinOp,
        ty: Type,
        a: Value,
        b: Value,
    },
    FNeg {
        ty: Type,
        a: Value,
    },
    ICmp {
        pred: IPred,
        ty: Type,
        a: Value,
        b: Value,
    },
    FCmp {
        pred: FPred,
        ty: Type,
        a: Value,
        b: Value,
    },
    Select {
        cond: Value,
        ty: Type,
        a: Value,
        b: Value,
    },
    /// The incoming values, each with the number of the block it comes from.
    Phi {
        ty: Type,
        incoming: Vec<(Value, u32)>,
    },
    Br(u32),
    CondBr {
        cond: Value,
        then: u32,
        otherwise: u32,
    },
    Switch {
        ty: Type,
        value: Value,
        default: u32,
        cases: Vec<(u64, u32)>,
    },
    Ret(Option<(Type, Value)>),
    Unreachable,
    Call {
        ret: Type,
        ret_attrs: Attrs,
        callee: Value,
        args: Vec<(Type, Value, Attrs)>,
        /// The call states the type of a function that takes a variable number of arguments.
        variadic: bool,
    },
    /// `call ... asm`: the text, the constraints as the source has them, and the operands. The
    /// result is a struct where the text writes more than one value.
    Asm {
        ret: Type,
        text: String,
        constraints: String,
        args: Vec<(Type, Value)>,
    },
    /// `extractvalue`: the part of a struct or an array the indices lead to.
    Extract {
        ty: Type,
        agg: Value,
        path: Vec<u32>,
    },
    /// `insertvalue`: a struct or an array with the part the indices lead to replaced.
    Insert {
        ty: Type,
        agg: Value,
        part: Type,
        value: Value,
        path: Vec<u32>,
    },
    Load {
        ty: Type,
        ptr: Value,
        align: Option<u64>,
    },
    Store {
        ty: Type,
        value: Value,
        ptr: Value,
        align: Option<u64>,
    },
    Alloca {
        ty: Type,
        count: Option<(Type, Value)>,
        align: Option<u64>,
    },
    Gep {
        base_ty: Type,
        ptr: Value,
        indices: Vec<(Type, Value)>,
    },
    Cast {
        op: CastOp,
        from: Type,
        value: Value,
        to: Type,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Inst {
    /// The local the instruction defines.
    pub dst: Option<u32>,
    pub kind: InstKind,
    /// The line of the source the instruction is on.
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub insts: Vec<Inst>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub ty: Type,
    pub local: u32,
    pub attrs: Attrs,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    /// Whether other objects may call it: not `internal` and not `private`.
    pub global: bool,
    pub ret: Type,
    pub ret_attrs: Attrs,
    pub params: Vec<Param>,
    pub varargs: bool,
    /// Whether a load or a store of it is `volatile`.
    pub volatile: bool,
    pub blocks: Vec<Block>,
    /// The names of the locals, by their numbers.
    pub locals: Vec<String>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Global {
    pub name: String,
    pub global: bool,
    /// `constant`: the program never writes it.
    pub constant: bool,
    pub ty: Type,
    pub init: Const,
    pub align: Option<u64>,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub layout: Layout,
    /// Whether the source has a `target datalayout` line, and the line it is on.
    pub layout_given: bool,
    pub layout_line: u32,
    /// The named types; `None` for an opaque one.
    pub types: HashMap<String, Option<Type>>,
    /// The globals the module defines. One it only declares has no entry: its name is a symbol
    /// of another object.
    pub globals: Vec<Global>,
    pub functions: Vec<Function>,
}

impl Module {
    fn named(&self, name: &str) -> Result<&Type, String> {
        match self.types.get(name) {
            Some(Some(ty)) => Ok(ty),
            Some(None) => Err(format!("the opaque type %{name} has no size")),
            None => Err(format!("the type %{name} is not defined")),
        }
    }

    /// The type with a name followed to what it names.
    pub fn resolve<'a>(&'a self, ty: &'a Type) -> Result<&'a Type, String> {
        let mut ty = ty;
        while let Type::Named(name) = ty {
            ty = self.named(name)?;
        }
        Ok(ty)
    }

    /// The bytes a value of the type takes in memory, its padding to its alignment included.
    pub fn size_of(&self, ty: &Type) -> Result<u64, String> {
        Ok(match ty {
            Type::Void | Type::Label => return Err("a type with no size in memory".to_owned()),
            Type::Int(bits) => match bits {
                1..=8 => 1,
                16 => 2,
                32 => 4,
                64 => 8,
                128 if self.layout.ptr_bytes == 8 => 16,
                _ => return Err(format!("an i{bits} in memory")),
            },
            Type::Float => 4,
            Type::Ptr => self.layout.ptr_bytes,
            Type::Double => 8,
            Type::Array(count, element) => count * self.size_of(element)?,
            Type::Struct(fields, packed) => {
                let mut at = 0;
                for field in fields {
                    if !packed {
                        at = u64::next_multiple_of(at, self.align_of(field)?);
                    }
                    at += self.size_of(field)?;
                }
                at.next_multiple_of(self.align_of(ty)?)
            }
            Type::Named(name) => self.size_of(self.named(name)?)?,
        })
    }

    pub fn align_of(&self, ty: &Type) -> Result<u64, String> {
        Ok(match ty {
            Type::Int(64) => self.layout.i64_align,
            Type::Double => self.layout.f64_align,
            Type::Array(_, element) => self.align_of(element)?,
            Type::Struct(_, true) => 1,
            Type::Struct(fields, false) => {
                let mut align = 1;
                for field in fields {
                    align = align.max(self.align_of(field)?);
                }
                align
            }
            Type::Named(name) => self.align_of(self.named(name)?)?,
            _ => self.size_of(ty)?,
        })
    }

    /// Where the field `index` of a struct starts.
    pub fn field_offset(&self, fields: &[Type], packed: bool, index: usize) -> Result<u64, String> {
        let mut at = 0;
        for (n, field) in fields.iter().enumerate() {
            if !packed {
                at = u64::next_multiple_of(at, self.align_of(field)?);
            }
            if n == index {
                return Ok(at);
            }
            at += self.size_of(field)?;
        }
        Err(format!("a struct of {} fields has no field {index}", fields.len()))
    }

    /// What a constant pointer points at: a symbol or none, and the bytes past it.
    pub fn address(&self, value: &Const) -> Result<(Option<String>, i64), String> {
        match value {
            Const::Null | Const::Zero | Const::Undef => Ok((None, 0)),
            Const::Int(value) => Ok((None, *value as i64)),
            Const::Global(name) => Ok((Some(name.clone()), 0)),
            Const::Cast(inner) => self.address(inner),
            // An address and a number, or two numbers.
            Const::Arith { sub, a, b } => match (self.address(a)?, self.address(b)?, sub) {
                ((symbol, x), (None, y), true) => Ok((symbol, x.wrapping_sub(y))),
                ((symbol, x), (None, y), false) | ((None, x), (symbol, y), false) => Ok((symbol, x.wrapping_add(y))),
                _ => Err("a sum or a difference of two addresses as an address".to_owned()),
            },
            Const::Gep { base_ty, base, indices } => {
                let (symbol, mut offset) = self.address(base)?;
                let mut ty = base_ty.clone();
                for (n, (index_ty, index)) in indices.iter().enumerate() {
                    let Const::Int(index) = index else {
                        return Err("a getelementptr constant whose index is no number".to_owned());
                    };
                    let index = sign_extend(*index, index_ty);
                    if n == 0 {
                        offset += index * self.size_of(&ty)? as i64;
                        continue;
                    }
                    let (next, step) = self.step(&ty, index)?;
                    offset += step;
                    ty = next;
                }
                Ok((symbol, offset))
            }
            _ => Err("a constant that is no address".to_owned()),
        }
    }

    /// The type an index into `ty` reaches, and the bytes it is from the start of `ty`.
    pub fn step(&self, ty: &Type, index: i64) -> Result<(Type, i64), String> {
        match self.resolve(ty)? {
            Type::Array(_, element) => Ok(((**element).clone(), index * self.size_of(element)? as i64)),
            Type::Struct(fields, packed) => {
                let offset = self.field_offset(fields, *packed, index as usize)?;
                Ok((fields[index as usize].clone(), offset as i64))
            }
            _ => Err("a getelementptr index into a type with no elements".to_owned()),
        }
    }
}

/// An integer constant of the type as a signed number.
pub fn sign_extend(value: u64, ty: &Type) -> i64 {
    match ty {
        Type::Int(bits) if *bits < 64 => {
            let shift = 64 - bits;
            ((value << shift) as i64) >> shift
        }
        _ => value as i64,
    }
}
