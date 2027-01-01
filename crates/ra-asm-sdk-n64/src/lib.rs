//! The Nintendo 64's definitions, and the lowest layer of its SDK.
//!
//! This crate is the one place that says where a register is and what its bits mean. The
//! emulated machine and the SDK both build on it, so neither keeps a copy of its own. It has no
//! dependencies and does not need the standard library.
//!
//! What is here:
//!
//! - [`map`]: the memory map, the processor's segments and the cartridge's header.
//! - [`mi`], [`vi`], [`ai`], [`pi`], [`ri`], [`si`]: the RCP's interfaces, each with its
//!   registers and their bits.
//! - [`joybus`]: the 64 bytes a program hands the PIF, and the controller's protocol in them.
//! - [`sp`] and [`dp`]: the registers of the RSP and of the RDP.
//! - [`rdp`]: the RDP's drawing commands, built as 64-bit words.
//! - [`cop0`]: coprocessor 0's registers, the exception vectors and the causes.
//! - [`bus`]: how a register is reached. On the console it is a volatile access through the
//!   uncached segment; in a test it is [`fake::Fake`], a small memory that records every access.
//!
//! Each interface's module also holds a few functions over a [`bus::Bus`]: set a video mode,
//! copy from the cartridge, run a PIF block, hand the RDP a list. They do one plain thing each
//! and hide nothing.
//!
//! Everything is written from the public descriptions of the hardware and from how this
//! repository's own machine behaves. The console's boot code is not described here.

#![no_std]

/// A set of bits of one register, as a type of its own.
macro_rules! flags {
    ($(#[$meta:meta])* $name:ident: $ty:ty { $($(#[$flag_meta:meta])* $flag:ident = $value:expr;)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct $name(pub $ty);

        impl $name {
            /// No bit.
            pub const NONE: Self = Self(0);
            $($(#[$flag_meta])* pub const $flag: Self = Self($value);)*

            /// The bits as the register holds them.
            pub const fn bits(self) -> $ty {
                self.0
            }

            /// Whether every bit of `other` is set.
            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }

            /// Whether any bit of `other` is set.
            pub const fn intersects(self, other: Self) -> bool {
                self.0 & other.0 != 0
            }

            /// These bits and `other`'s.
            #[must_use]
            pub const fn with(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            /// These bits less `other`'s.
            #[must_use]
            pub const fn without(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }
        }

        impl core::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                self.with(other)
            }
        }

        impl core::ops::BitAnd for $name {
            type Output = Self;

            fn bitand(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }
        }
    };
}

pub mod ai;
pub mod bus;
pub mod cop0;
pub mod dp;
pub mod fake;
pub mod joybus;
pub mod map;
pub mod mi;
pub mod pi;
pub mod rdp;
pub mod ri;
pub mod si;
pub mod sp;
pub mod vi;
