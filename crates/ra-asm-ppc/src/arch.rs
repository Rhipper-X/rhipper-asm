//! The PowerPC as the analysis reads a processor: each word of code as an instruction with where
//! control goes after it. A branch with its link is a call, one to the link register a return,
//! one to the counter a jump through a register; a branch under a condition may do either, and
//! says so.
//!
//! The text of an instruction is the disassembler's ([`crate::disasm`]). A word it has no text
//! for is still an instruction, named by its bits, while its first six are those of one the
//! processor has: code holds instructions the disassembler does not know yet, and a function
//! does not end at one.

use ra_asm_arch::{Access, Arch, Flow, Instr, Operand, Prefixes, RegClass, Register, Target};

/// The registers by the decoder's numbers: the general ones, then the ones with fractions, then
/// the rest.
pub const R0: u16 = 0;
pub const SP: u16 = 1;
pub const TOC: u16 = 2;
pub const F0: u16 = 32;
pub const LR: u16 = 64;
pub const CTR: u16 = 65;
pub const CR: u16 = 66;
pub const XER: u16 = 67;
pub const PC: u16 = 68;

const GENERAL: [&str; 32] = [
    "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15", "r16", "r17", "r18", "r19",
    "r20", "r21", "r22", "r23", "r24", "r25", "r26", "r27", "r28", "r29", "r30", "r31",
];
const FLOATS: [&str; 32] = [
    "f0", "f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12", "f13", "f14", "f15", "f16", "f17", "f18", "f19",
    "f20", "f21", "f22", "f23", "f24", "f25", "f26", "f27", "f28", "f29", "f30", "f31",
];

/// The PowerPC of a console: the 32-bit one, or the 64-bit one the later consoles have.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ppc {
    pub wide: bool,
}

impl Ppc {
    /// The register of a number.
    pub fn register(self, id: u16) -> Register {
        let bits = if self.wide { 64 } else { 32 };
        let (name, class, bits) = match id {
            SP => ("r1", RegClass::StackPointer, bits),
            0..=31 => (GENERAL[usize::from(id)], RegClass::General, bits),
            32..=63 => (FLOATS[usize::from(id - F0)], RegClass::Float, 64),
            LR => ("lr", RegClass::Other, bits),
            CTR => ("ctr", RegClass::Other, bits),
            CR => ("cr", RegClass::Flags, 32),
            XER => ("xer", RegClass::Flags, 32),
            _ => ("pc", RegClass::InstructionPointer, bits),
        };
        Register { id, name, class, full: id, bits, shift: 0 }
    }

    /// Whether the first six bits of a word are those of an instruction the processor has.
    fn known(self, word: u32) -> bool {
        match word >> 26 {
            0 | 1 | 5 | 6 | 22 => false,
            2 | 30 | 58 | 62 => self.wide,
            4 | 9 | 56 | 57 | 60 | 61 => word >> 26 == 4,
            _ => true,
        }
    }
}

impl Arch for Ppc {
    fn name(&self) -> &'static str {
        if self.wide { "ppc64" } else { "ppc" }
    }

    fn address_bits(&self) -> u16 {
        // A console's 64-bit processor runs its programs with addresses of 32 bits.
        32
    }

    fn stack_pointer(&self) -> Register {
        self.register(SP)
    }

    fn instruction_pointer(&self) -> Register {
        self.register(PC)
    }

    fn decode(&self, bytes: &[u8], address: u64) -> Option<Instr> {
        let word = u32::from_be_bytes(*bytes.first_chunk::<4>()?);
        if word == 0 || !self.known(word) {
            return None;
        }
        let text = crate::disasm::disassemble(word, address).unwrap_or_else(|| format!(".long {word:#010x}"));
        let mnemonic = text.split_whitespace().next().unwrap_or_default().to_owned();
        let (link, absolute) = (word & 1 != 0, word & 2 != 0);
        let to = |offset: i64| if absolute { offset as u64 & 0xffff_ffff } else { address.wrapping_add_signed(offset) & 0xffff_ffff };
        // What a branch under a condition asks: bit 4 of the first field is no condition, bit 2
        // is no count.
        let always = word >> 21 & 0x14 == 0x14;
        let counts = word >> 21 & 4 == 0;
        let mut operands = Vec::new();
        let mut registers = Vec::new();
        let mut prefixes = Prefixes::default();
        let mut goes = |target: Target, registers: &mut Vec<(Register, Access)>| {
            if link {
                registers.push((self.register(LR), Access::Write));
                prefixes.conditional = !always;
                Flow::Call(target)
            } else if always {
                Flow::Jump(target)
            } else {
                Flow::CondJump(target)
            }
        };
        let flow = match word >> 26 {
            18 => {
                let target = to(i64::from((word & 0x03ff_fffc) as i32) << 38 >> 38);
                operands.push(Operand::Addr(target));
                if link {
                    registers.push((self.register(LR), Access::Write));
                    Flow::Call(Target::Direct(target))
                } else {
                    Flow::Jump(Target::Direct(target))
                }
            }
            16 => {
                let target = to(i64::from((word & 0xfffc) as u16 as i16));
                operands.push(Operand::Addr(target));
                registers.push((self.register(CR), Access::Read));
                if counts {
                    registers.push((self.register(CTR), Access::ReadWrite));
                }
                goes(Target::Direct(target), &mut registers)
            }
            19 if word >> 1 & 0x3ff == 16 => {
                registers.push((self.register(LR), Access::Read));
                operands.push(Operand::Reg(self.register(LR)));
                if counts {
                    registers.push((self.register(CTR), Access::ReadWrite));
                }
                match (link, always) {
                    (true, _) => goes(Target::Indirect, &mut registers),
                    (false, true) => Flow::Return,
                    (false, false) => {
                        // It returns under its condition, and else goes on.
                        prefixes.conditional = true;
                        prefixes.conditional_leave = true;
                        Flow::Next
                    }
                }
            }
            19 if word >> 1 & 0x3ff == 528 => {
                registers.push((self.register(CTR), Access::Read));
                operands.push(Operand::Reg(self.register(CTR)));
                if !link && !always {
                    prefixes.conditional = true;
                    prefixes.conditional_leave = true;
                    Flow::Next
                } else {
                    goes(Target::Indirect, &mut registers)
                }
            }
            17 => Flow::Interrupt,
            // A trap that is always taken: the word compilers put where nothing may run.
            31 if word & 0xffe0_07fe == 0x7fe0_0008 => Flow::Trap,
            _ => Flow::Next,
        };
        Some(Instr {
            address,
            len: 4,
            mnemonic,
            text,
            operands,
            flow,
            prefixes,
            registers,
            reads_memory: false,
            writes_memory: false,
            code: word,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow(word: u32) -> (Flow, Prefixes) {
        let instr = Ppc { wide: true }.decode(&word.to_be_bytes(), 0x1000).expect("an instruction");
        (instr.flow, instr.prefixes)
    }

    #[test]
    fn a_branch_is_a_call_a_jump_or_a_return_by_its_link_and_where_it_goes() {
        let plain = Prefixes::default();
        assert_eq!(flow(0x4800_0011), (Flow::Call(Target::Direct(0x1010)), plain), "bl");
        assert_eq!(flow(0x4bff_fff0), (Flow::Jump(Target::Direct(0xff0)), plain), "b back");
        assert_eq!(flow(0x4800_2002), (Flow::Jump(Target::Direct(0x2000)), plain), "ba");
        assert_eq!(flow(0x4182_0008), (Flow::CondJump(Target::Direct(0x1008)), plain), "beq");
        assert_eq!(flow(0x4200_fff8), (Flow::CondJump(Target::Direct(0xff8)), plain), "bdnz");
        assert_eq!(flow(0x4e80_0020), (Flow::Return, plain), "blr");
        assert_eq!(flow(0x4e80_0420), (Flow::Jump(Target::Indirect), plain), "bctr");
        assert_eq!(flow(0x4e80_0421), (Flow::Call(Target::Indirect), plain), "bctrl");
        assert_eq!(flow(0x4e80_0021), (Flow::Call(Target::Indirect), plain), "blrl");
        assert_eq!(flow(0x4400_0002), (Flow::Interrupt, plain), "sc");
        assert_eq!(flow(0x7fe0_0008), (Flow::Trap, plain), "trap");
        assert_eq!(flow(0x3860_0001), (Flow::Next, plain), "li");
    }

    #[test]
    fn a_return_under_a_condition_goes_on_and_says_it_may_leave() {
        let (flow, prefixes) = flow(0x4d82_0020);
        assert_eq!(flow, Flow::Next, "beqlr");
        assert!(prefixes.conditional && prefixes.conditional_leave);
        let (flow, prefixes) = super::tests::flow(0x4182_0009);
        assert_eq!(flow, Flow::Call(Target::Direct(0x1008)), "beql");
        assert!(prefixes.conditional && !prefixes.conditional_leave);
    }

    #[test]
    fn what_is_no_instruction_is_none_and_one_without_text_is_named_by_its_bits() {
        let ppc = Ppc { wide: true };
        assert!(ppc.decode(&[0, 0, 0, 0], 0).is_none());
        assert!(ppc.decode(&0x0400_0000u32.to_be_bytes(), 0).is_none());
        assert!(ppc.decode(&[0x4e, 0x80], 0).is_none());
        // A vector instruction, which the disassembler may not know: still an instruction.
        let vector = ppc.decode(&0x1000_0484u32.to_be_bytes(), 0).expect("an instruction");
        assert_eq!((vector.len, vector.flow, vector.code), (4, Flow::Next, 0x1000_0484));
        assert!(!vector.text.is_empty());
        // The 64-bit loads are the wide processor's only.
        assert!(Ppc { wide: false }.decode(&0xe801_0010u32.to_be_bytes(), 0).is_none());
        assert!(ppc.decode(&0xe801_0010u32.to_be_bytes(), 0).is_some());
        assert_eq!(ppc.stack_pointer().name, "r1");
        assert_eq!(ppc.register(F0 + 3).name, "f3");
    }
}
