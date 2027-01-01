The Nintendo 64 and the Dreamcast: a cartridge and a boot program to C and back, and what their machines still lack.

### The Nintendo 64

- A cartridge is a `.z64`: a 64-byte header, the boot code, then the program. The fixtures' boot code loads an ELF that sits at ROM offset 0x1d00 (`n64::Boot::Elf` in `crates/ra-asm-format/src/n64.rs`); a Nintendo boot code copies a flat megabyte from 0x1000 and checks two sums in the header (`Boot::Flat`, `Cic`). The processor is the VR4300: big-endian, 64-bit registers, the o64 convention (four argument registers, eight-byte stack slots, a 32-byte home area, a 32-bit value in the second half of its slot).
- To C: `real_c::decompile` (`apps/ras/src/real_c.rs`) with `Bios::of_program` (`kernel_c.rs`), the `O64` constant of `Abi`, and `kernel_c::in_its_order`, which takes the lift's byte swaps out because the console's compiler does them itself. The header of the C is `apps/ras/src/n64.h`. A function is named by the ELF beside the ROM (`ra_asm_pe::load` reads `<stem>.elf`), and every function symbol is a function of its own.
- Back: `n64_c::rebuild` (`apps/ras/src/n64_c.rs`) compiles `program.c` with `/opt/libdragon/bin/mips64-elf-gcc` (the flags are `FLAGS`), reads the object (`mips_object.rs`) and `link` puts each function where it stood if it fits, else where another left room, with a jump at its old start. The program has no relocations, so it cannot grow. `functions.txt` and `report.json` give each kept function its reason; `keep.txt` in the C's folder names functions to keep, which is how a broken rebuild is halved down to the function at fault.
- The check of a round trip: put the rebuilt ROM beside a copy of the original's `.elf` under the same stem, run both with `ras run --headless --frames N --frame-dir DIR`, and compare the text and the frames (`apps/ras/tests/n64_c.rs` does this for both fixtures).
- What the lift leaves out on this processor, so a function with one is kept: `cache`, the TLB instructions and `eret`. A function that writes `gp` is kept: the value is the one the register is known to have, so its C would leave the write out.
- The fixtures are `testdata/n64/hello.z64` (prints and ends only at `--limit`) and `draw.z64` (draws; ends at `--frames`), each with its `.elf` and source.

### The Dreamcast

- A boot program is `1ST_READ.BIN`, loaded at 0x8c010000, little-endian SH-4; `testdata/dc/hello.elf` is the same program as an ELF, `testdata/sh4/*` are small SH-4 programs. The console's compiler is `sh-elf-gcc` under `/opt/toolchains/dc`.
- `crates/ra-asm-sh` decodes every instruction, and its lift (`src/lift.rs`) makes the whole program one function, `sh_run`, that dispatches on the address: there is no function of the IR per function of the program, and no analysis finds an SH-4 program's functions. The C pass needs both first. The code keeps its constants between its functions (literal pools read by `mov.l @(disp,pc)`), every branch but two has a delay slot, and a call is `bsr`, or `jsr` through a register a literal filled.
- The machine is `crates/ra-asm-platform/src/dreamcast.rs`; `docs/platform.md` lists what it lacks.

### The definitions

`crates/ra-asm-sdk-n64` and `crates/ra-asm-sdk-dc` hold each console's registers and structures. The machines still keep their own copies; moving them over is the toolchain roadmap's.
