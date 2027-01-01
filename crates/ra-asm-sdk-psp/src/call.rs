//! How a program calls the system. A function of the firmware is a [`Function`]: the library it
//! is in, its name, its id and what it takes. A [`System`] is whatever can carry such a call
//! out: on the console a jump through the import stub the loader filled in, in a test a stand-in.
//!
//! The arguments of a call are the words the registers `$a0` to `$a3` and `$t0` to `$t3` hold, in
//! that order, which is how the console's calling convention passes the first eight. A 64-bit
//! argument takes two of them, the low half first, and starts at an even one; [`Function::call`]
//! takes the words already laid out that way, and [`wide`] splits a 64-bit value. The result is
//! `$v0` with `$v1` above it.
//!
//! A word is the machine's own: 32 bits on the console. A test on the build machine passes its
//! own wider addresses through the same calls.

/// What one argument of a function is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A number, a flag word or an id.
    Word,
    /// The address of data the function reads or fills.
    Pointer,
    /// The address of text that ends in a zero byte.
    Text,
    /// The address of code the system calls.
    Code,
    /// A 64-bit number, in two registers from an even one.
    Wide,
}

/// One argument of a function: its name and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
}

/// What a function's result is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Returns {
    /// A number or an id in the low 32 bits; negative, an error.
    Word,
    /// A 64-bit number.
    Wide,
    /// An address, which is never an error: the caller takes the result as a machine word.
    Address,
}

/// A function of one of the firmware's libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    /// The library's name, as an import table names it.
    pub library: &'static str,
    /// The function's name.
    pub name: &'static str,
    /// Its id: [`crate::nid::nid`] of the name.
    pub id: u32,
    /// What it takes, in order.
    pub params: &'static [Param],
    /// What the result is.
    pub returns: Returns,
}

impl Function {
    /// The registers the arguments take: one each, two for a 64-bit one and one more where it
    /// has to skip to an even register.
    pub const fn registers(&self) -> usize {
        let mut count = 0;
        let mut n = 0;
        while n < self.params.len() {
            count += match self.params[n].kind {
                Kind::Wide => 2 + count % 2,
                _ => 1,
            };
            n += 1;
        }
        count
    }

    /// Calls the function through `system` with the registers `args`, and gives the result: all
    /// 64 bits of a wide one or of an address, else the low 32 with their sign.
    ///
    /// # Panics
    ///
    /// In a debug build, when `args` is not [`Function::registers`] words.
    pub fn call(&self, system: &(impl System + ?Sized), args: &[usize]) -> i64 {
        debug_assert_eq!(args.len(), self.registers(), "{} takes {} registers", self.name, self.registers());
        let result = system.call(self, args);
        match self.returns {
            Returns::Word => i64::from(result as i32),
            Returns::Wide | Returns::Address => result,
        }
    }
}

/// The two registers of a 64-bit argument: the low half, then the high.
pub const fn wide(value: i64) -> [usize; 2] {
    [(value as u64 & 0xffff_ffff) as usize, (value as u64 >> 32) as usize]
}

/// Something that carries a call of the system out.
pub trait System: Sync {
    /// Calls `function` with `args` in the argument registers, and gives `$v0` with `$v1` above
    /// it. A function the system does not have answers with
    /// [`crate::error::LIBRARY_NOT_FOUND`] in the low half.
    fn call(&self, function: &Function, args: &[usize]) -> i64;
}

impl<S: System + ?Sized> System for &S {
    fn call(&self, function: &Function, args: &[usize]) -> i64 {
        (**self).call(function, args)
    }
}

/// The functions of one library: a constant a function, named as the firmware names it, and
/// `ALL` with every one in the order written.
macro_rules! library {
    ($library:literal; $($(#[$meta:meta])* fn $name:ident($($arg:ident: $kind:ident),*) $(-> $result:ident)?;)*) => {
        /// The library's name, as an import table names it.
        pub const LIBRARY: &str = $library;
        $(
            $(#[$meta])*
            #[allow(non_upper_case_globals)]
            pub const $name: $crate::call::Function = $crate::call::Function {
                library: $library,
                name: stringify!($name),
                id: $crate::nid::nid(stringify!($name)),
                params: &[$($crate::call::Param { name: stringify!($arg), kind: $crate::call::Kind::$kind }),*],
                returns: library!(@returns $($result)?),
            };
        )*
        /// Every function of the library that is declared here.
        pub const ALL: &[$crate::call::Function] = &[$($name),*];
    };
    (@returns) => { $crate::call::Returns::Word };
    (@returns $kind:ident) => { $crate::call::Returns::$kind };
}

#[cfg(test)]
mod tests {
    use super::*;

    const LSEEK: Function = Function {
        library: "IoFileMgrForUser",
        name: "sceIoLseek",
        id: 0,
        params: &[
            Param { name: "fd", kind: Kind::Word },
            Param { name: "offset", kind: Kind::Wide },
            Param { name: "whence", kind: Kind::Word },
        ],
        returns: Returns::Wide,
    };

    struct Echo;

    impl System for Echo {
        fn call(&self, _function: &Function, args: &[usize]) -> i64 {
            // The high half is noise a narrow result must not show.
            0x7_0000_0000 | args[0] as i64
        }
    }

    #[test]
    fn a_wide_argument_starts_at_an_even_register() {
        assert_eq!(LSEEK.registers(), 5);
        let two = Function { params: &[Param { name: "a", kind: Kind::Wide }, Param { name: "b", kind: Kind::Wide }], ..LSEEK };
        assert_eq!(two.registers(), 4);
        assert_eq!(wide(-2), [0xffff_fffe, 0xffff_ffff]);
        assert_eq!(wide(0x1_0000_0002), [2, 1]);
    }

    #[test]
    fn a_narrow_result_is_the_low_half_with_its_sign() {
        assert_eq!(LSEEK.call(&Echo, &[5, 0, 0, 0, 0]), 0x7_0000_0005);
        let narrow = Function { returns: Returns::Word, ..LSEEK };
        assert_eq!(narrow.call(&Echo, &[5, 0, 0, 0, 0]), 5);
        assert_eq!(narrow.call(&Echo, &[0x8002_0001, 0, 0, 0, 0]), i64::from(0x8002_0001_u32 as i32));
    }
}
