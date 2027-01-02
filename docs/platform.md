# Platform runtimes

A console's program is half software and half machine. `crates/ra-asm-platform` is the machine's
half: the devices behind the console's registers and the BIOS or kernel the program calls, over
this machine's picture, sound, input and files. It is no emulator: the program's own code runs as
the interpreter (or, later, the port) runs it, and only what the program reaches outside itself
is here.

## The boundary

Every console crosses the same three events, which the `Platform` trait fixes:

| Event | What it is | In the trait |
| --- | --- | --- |
| call | a BIOS or kernel function, by its name, on its register arguments | `call`, and `resume` for one that waits |
| access | a read or write of a device register, at the address the memory map folds it to | `fold`, `read`, `write` |
| deliver | what the machine does to the program: an interrupt handler, a thread's entry, a callback | `advance`, `deliver`, `delivered` |

A runtime never runs the program's code itself. When an interrupt comes due it hands the run a
`Delivery` (an entry, its arguments, a stack), the run makes the call, and tells the runtime when
it ended; a kernel function that waits answers `Answer::Wait` and the run lets the clock go on
until `resume` gives its result. So the same runtime sits behind any carrier of the program.

Time is the machine's cycles, and only moves when the carrier says so (`advance`), by the
instructions the program ran: a run is the same run every time.

Beside the three events a console says how its memory lies (`Platform::map`), which is all a
carrier has to know of it to put the machine behind a program:

| Of the `Map` | What |
| --- | --- |
| `order` | the order of a word's bytes in the console's memory and on its bus |
| `ports` | every run of addresses the device registers answer at, each mirror a run of its own |
| `ram`, `repeats` | the segments the RAM answers through beside the one the program is linked in, and how many times in a row it answers in each |
| `extras` | the memory beside the RAM (a scratchpad, the video memory), with its mirrors |

`Platform::start` is what the console's own start leaves the program (a boot program's report),
`Platform::cartridge` takes the ROM in the slot, and `Platform::interrupt` is the level of the
processor's interrupt line, for a console whose program takes its interrupts itself.

## What the consoles share

| Module | What |
| --- | --- |
| `host` | `Video`, `Audio`, `Input`, `Storage`, `Console`: what a runtime asks of this machine. `Capture` is the headless form of all of them (frames kept or written as PNG, samples kept, a pad script, the console's text); `Directory` is a disc image or a folder as the console's files |
| `window` | the host on Windows: a window, the keyboard and an XInput gamepad, wave-out sound, on the system's own calls |
| `clock` | the scheduler of the devices' events against the cycle count |
| `raster` | which pixels a triangle, a line or a rectangle covers and each pixel's weights; a console's closure makes the pixel |
| `scanout` | a frame buffer in the program's memory as the picture a video output makes of it: the pixel formats of the consoles, the bytes between two rows, either byte order, the two fields of an interlaced picture |
| `pad` | the controller both PlayStations take: its state, its report, its serial protocol; the other consoles' controllers are made of its state (`n64::controller`, `psp::buttons`, `dreamcast::condition`) |
| `adpcm` | the sound processors' ADPCM blocks |
| `disc` | a compact disc as the files a dump of one is kept in: a cue sheet with one file or one a track, or a bare `.bin`, `.img` or `.iso`; its tracks, and each sector as the 2352 bytes the drive reads |
| `iso` | a disc's ISO 9660 file system, over its user data |
| `png`, `printf` | frames as PNG (written stored, any 8-bit RGB or RGBA read), and the BIOS's `printf` |

A new console is a module that lays its devices over these and implements `Platform`; `of(name,
host)` names it by what `Image::platform` says, and `NAMES` lists the consoles that have one.
Nothing else names a console: the interpreter maps the registers, the RAM's mirrors and the
extra memory from the `Map`, so a console whose processor lifts runs as soon as its module is
there.

What every console has, and what is its own:

| Console | Registers | Picture | Input | Sound | Text | Interrupts | Kernel | Runs |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `psx` | all | the GPU, in software | pad, memory cards | SPU, XA, CD-DA | TTY | its kernel's, or delivered | answered, or a ROM's own | homebrew, a BIOS ROM, a commercial disc |
| `ps2` | the EE's | the GS, in software | none (the IOP) | none (the IOP) | serial port | delivered | the EE's, answered | a program from `main` |
| `n64` | the RCP's, the PIF | the frame buffer the VI shows | controllers, through the PIF | the AI's buffers | ISViewer | the VR4300's exception | none on the console | libdragon homebrew that draws itself |
| `psp` | none in user mode | the frame buffer the display shows | the controller | the sound channels | standard output | none in user mode | the display, controller, sound and clock, answered | homebrew that draws itself |
| `dreamcast` | Holly's, the SH-4's timers and serial port | the frame buffer the video output shows | controllers, on the Maple bus | none (the AICA) | serial port | the line's level | none on the console | at its registers: no carrier runs an SH-4 program |

## The consoles

**PlayStation (`psx`).** The interrupt controller, the DMA channels (the GPU's blocks and linked
lists, the ordering table's clear, the SPU's, the CD-ROM's and the MDEC's two), the three timers,
the controller port (the pad's byte protocol, and the memory card's: a card is the file
`mc/card0.mcd` or `mc/card1.mcd` of the `--files` directory, a raw image, formatted when new;
without `--files` a run with a window keeps them in `.rhipper/saves/<title's ID>/` of the user's
home directory, and the slots of a headless one are empty),
the macroblock decoder (its tables, colour and monochrome macroblocks at every depth), the CD-ROM
controller (commands, answers as interrupts, sector
reads off the host's disc), the GPU (every `GP0` drawing command in software: fills, flat, shaded
and textured polygons, lines and polylines, rectangles, the three copies, the drawing environment,
dithering, the four blends, the mask bit; `GP1`'s display side) and the SPU (24 ADPCM voices with
their envelopes and the reverb unit, mixed at 44100 Hz). The BIOS: the `A0`, `B0` and `C0` functions by
name (the TTY and `printf`, files through the host's storage, the string and memory functions, the
heap, events, the pad driver, the root counters, the handler chains, the exit hook) and the two
critical-section system calls.

A port in a window has the host's graphics processor do the GPU's drawing, and the software renderer
where there is no Vulkan 1.1 or no window; `PSX_RENDERER` picks `vulkan` or `software` for either.
The Vulkan renderer (`psx/gpu/renderer.rs`) is a compute shader over a copy of the video memory with
the GPU's own integer arithmetic, so its pixels are the software renderer's, bit for bit: texels,
dithering, the four blends and the mask bit. The rows a shape covers, which its time is counted by,
are still found on the processor, and a shape that reads what it draws over is drawn there.

`PSX_SCALE` (2, 4, 6 or 8; 4 in a window, and 1 for the console's own) has it draw every shape once
more into a copy of the video memory that many times as large, which is what is shown
(`psx/gpu/detail.wgsl`): a triangle's edges, colours and texels are worked out for each of the finer
pixels, and what was drawn and is then copied or used as a sixteen-bit texture keeps its detail.
Lines, rectangles and loaded images are the console's pixels, larger, and a 24-bit picture is shown
as it is. The console only ever reads its own video memory, which the scale does not change.

**PlayStation 2 (`ps2`).** The EE's side: the interrupt controller, the timers, the serial port,
the GIF with its DMA channel (normal and chained), the graphics synthesizer (the GIF's three packet
forms, the general registers, points, lines, strips, fans and sprites, shading, texturing with the
texture functions and the two indexed formats, the scissor, the alpha, destination-alpha and depth
tests, the blend, host-to-local and local-to-local transfers; its privileged registers and the
picture they select) and the EE kernel's functions by name (the start routine's stack and heap,
threads, semaphores, interrupt and DMA handlers, alarms, the GS's mask and mode).

That is the EE alone, for a program run from `main`. **The whole console**
(`crates/ra-asm-platform/src/ps2`) starts at its reset with a boot ROM (`ras run ROM`, or `ras run
DISC --bios ROM`): the EE with its coprocessor 0 and its caches' instructions, the two vector units
with their VIFs, the GIF's three paths, the GS with its memory in the hardware's pages and blocks,
the IPU, the DMA controller and the SIF; the I/O processor with its own DMA channels and timers,
the disc drive, the two controller ports with their memory cards (8 MB, kept as the PS1's are) and
the SPU2's two cores. No call of either kernel is answered: the ROM's own run.

The GS is drawn by the host's graphics processor in a window, and in software without one or where
there is no Vulkan 1.1; `PS2_RENDERER` picks `vulkan` or `software` for either. The Vulkan renderer
(`ps2/gpu.rs`) is a compute shader over a copy of the local memory that does the GS's own integer
arithmetic, tile by tile in the primitives' order, so every blend equation, destination alpha and
a buffer read as another format's texture are as they are in software, and not what the host's
blending units make of them. Colours and textures in perspective are of 32-bit floats there, so a
pixel may be a level off.

`PS2_SCALE` (2, 4 or 8; 2 in a window, and 1 for the console's own) has it draw everything once more
into a copy of the local memory that many times as large, which is what is shown
(`ps2/gpu/fine.wgsl`): edges, depths, colours and texels are worked out for each of the finer
pixels, and a texture that was itself drawn is read as fine as it is there. What the console writes
or copies within the memory has its own pixels, larger, and a film is shown as it is; the two fields
of an interlaced picture are each shown whole. The console only ever reads its own local memory,
which the scale does not change.

Its code is compiled. `ras port ROM --with DISC` runs both once, takes every function that ran on
either processor and every vector program, and links them into one program; what a later run finds
new is compiled as it runs, and only the instructions a compiled function cannot do are
interpreted. The way back is `ras decompile` and `ras rebuild`: the C of the ROM's programs and
modules and of the disc's executables, compiled by ps2dev's and PSn00bSDK's compilers into a copy
of the original. A function that does not become C, or whose C has no room, stays the original's.
A disc's programs that are no ELF, in a format of the game's own, are left as they are.

**Nintendo 64 (`n64`).** The RCP behind its registers, in the words' big-endian order: the MIPS
interface's interrupt register and its mask; the video interface, which shows the 16- or 32-bit
frame buffer at its origin in RDRAM, as wide and high as its scales make the lines it scans, and
interrupts once a frame; the audio interface, which plays each buffer it is handed at the DAC's
rate and holds one more; the peripheral interface's transfers between the cartridge's ROM and
RDRAM, with the `ISViewer` in the cartridge's domain as the console's text; the serial interface
with the PIF behind it, whose RAM is run as joybus frames: a controller in each port the host
has a pad in, what it is and its buttons and stick. The RSP's memories keep what is written and
its DMA copies; a task started on it ends at once, and the RDP's commands are read for the full
sync alone. The boot code's report is in the RSP's data memory at the start (`Platform::start`).
`testdata/n64/draw.z64` is the fixture: libdragon's display, graphics and joypad modules.
The way back is `ras decompile ROM --out C` and `ras rebuild C ROM --out NEW`: the program's
functions as C in the o64 convention, named by the ELF beside the ROM where there is one,
compiled by the console's compiler (`mips64-elf-gcc`) and put into a copy of the ROM. The program
has no relocations, so a function stands where it stood if its new code fits, else where another
left room, with a jump at its old start; the header's sums are made again for the boot codes that
check them. What stays the original's machine code, each with its reason in `functions.txt` and
`report.json`: a function with arithmetic on 64 bits, one that takes the address of an argument,
one that works on the caches or the TLB, the start (it sets `gp`), and one whose new code finds
no room. Of the two fixtures about a third of the functions come back from C, and the ROM runs
and draws as it did.

**PSP (`psp`).** A user module sees no register, so the console is its calls: the display
(`sceDisplaySetMode`, `sceDisplaySetFrameBuf` in the four pixel formats, the waits for the
vertical blank, the frame count), the video memory with its uncached mirror (`sceGeEdramGetAddr`),
the controller (`sceCtrlReadBufferPositive` and its kin), the eight sound channels and the output
at a rate of the program's own (a blocking output waits for the channel), the clock, the
callbacks a program registers to be told to exit, and the cache calls. The threads, the
semaphores, the mutexes and the memory blocks stay the interpreter's (`run/host.rs`), which
sends a function it does not answer itself here. `testdata/psp/draw.prx` is the fixture.

The console's own firmware loads too: `ras info FOLDER` takes a flash's
folder of decrypted modules (`kd`, `vsh`), of any revision, and `ra_asm_pe::psp_firmware` reads
its version and what each model starts for the menu, a game, the updater or a classic, puts every
module at its address and binds their imports. An updater keeps the modules encrypted; decrypting
them is another program's work.

`psp::machine` is the whole console, interpreted, for the firmware itself: revisions 1.50, 5.00 and
6.61 start from their own flash and reach the main menu, with the graphics engine, the buttons, the
sound the kernel mixes, the flash, the battery's memory and a memory stick that is read and written.
`ras run FOLDER` starts one in a window, or with `--frames` without one; `--files DIR` keeps the
flash and the stick there between runs; of the flash only the settings are taken from there, and the
system is always the folder's. Modules made anew are larger, and a system that needs more than the
console's own first partition gets the room the last two partitions can do without: the firmware
reads the sizes from the disk, while how much of the chip is the disk it has from the console's
model. Only what does not fit so gets the chip of twice the size that later models have, half of
which the later firmware never reads on this model. The example `psp_boot`
runs one for a developer: it stops at addresses, watches words and tells what the kernel prints. The
media processor's program and the disc drive are not there.

The way back is `ras decompile FOLDER` and `ras rebuild C FOLDER`, of a firmware's modules or of one
module, a program's too (`apps/ras/src/psp_c.rs`). A module runs wherever it is loaded, so its C is
made of it at two addresses, and what differs between the two texts is an address in the module,
`AT(offset)`; one of the two is in the kernel's half of memory, so that an address with its segment
cleared is told from the address. The
functions are ordinary C with the console's calling convention: words in `a0` to `t3`, singles in
`f12` to `f19`, a result in `v0`, `v0` and `v1`, or `f0`. The console's own compiler (`psp-gcc`)
builds them; each goes where the original's was if it fits and in front of the module otherwise, and
the module's relocations are written anew, in the plain or the packed form the file has. A function's
address stays the original's, since the kernel knows a system call by it. A thread the original gives
hardly any stack gets more (`RA_STACK`), as a compiler's frames may be larger. What C has no word for
stays machine code, and `functions.txt` says why. A variable a module imports from another is
named in the C (`OF(V_<library>_<NID>, offset)`), and the lists by which the loader puts its address
in are written anew for the new code. What the compiler puts in read-only data, a float or a string
added to the C, goes in front of the module with the functions. There is no native program of a
whole PSP, so `ras export` has nothing to make of a firmware.

**Dreamcast (`dreamcast`).** Holly: the three interrupt status registers and the masks of the
three levels; the Maple bus, whose command table is run from RAM (a controller in each port the
host has a pad in answers what it is and its condition, nothing else answers); the PowerVR's
video output, which shows the frame buffer its read registers name in the video memory in any of
the four depths, the two fields by turns when interlaced, with the blank's two interrupts and the
beam's status; the clock. The SH-4's own: the three timers on the peripheral clock, and the
serial port with its FIFO, which is the console's text. A render a program starts ends at once
with its interrupts.

## The 8- and 16-bit consoles and the older handhelds

These are in a crate of their own, `ra-asm-retro`, and do not go through the IR. A ROM is run in
the console's machine for a minute (with a window, or without one and buttons pressed at random),
and what ran is the code; from there the jumps and calls that can be followed are. `ras decompile`
writes that code as C in which every statement is one instruction (`A = U8(0x10);`,
`r0 = r1 + (r2 << 0x02);`, `if (Z) goto L_8123;`) with the loops and conditions found over it, and
the rest of the ROM as data. `ras rebuild` reads the C back with the same table of the processor
that wrote it, so the unchanged C gives the ROM byte for byte and needs no compiler. A changed
function that still fits stays where it was; one that grew goes to free room of its bank or
region, with a jump where it started. The checksum in the header is worked out again.

A header (`<processor>.h`) gives each statement a meaning in C, and a test builds every statement
of every processor with the host's `clang` and compares it with the interpreter on the same
registers and memory, 24 times each. The C of a whole ROM is not yet built for a host: it is what
the ROM is rebuilt from, and what is read and changed.

`ras info`, `ras run` (in a window with picture, sound and a pad, or `--headless`), `ras decompile`
and `ras rebuild` take a ROM by its file's extension. What a cartridge keeps is `<name>.sav` in the
folder of `--files`.

| Console | Files | Processor | What is there |
|---|---|---|---|
| NES (`nes`) | `.nes` | 6502 | the picture chip by the dot, five voices, bank chips 0, 1, 2, 3, 4, 7, 9, 11, 34, 66 and 71 |
| Atari 2600 (`a2600`) | `.a26` | 6507 | the TIA by the colour clock, the RIOT, cartridges of 2 to 32 KB with the usual bank switches and the one chip with data fetchers |
| Atari Lynx (`lynx`) | `.lnx` | 65C02 | Suzy's sprites and arithmetic, Mikey's timers, sound and display; the console's ROM beside it (`--bios`) or a loader of our own |
| PC Engine (`pce`) | `.pce` | HuC6280 | the tiled plane and sprites, six voices, the timer |
| Game Boy, Color (`gb`) | `.gb`, `.gbc` | SM83 | the picture by the dot, four voices, bank chips 1, 2, 3 (with its clock) and 5 |
| Master System, Game Gear (`sms`, `gg`) | `.sms`, `.gg` | Z80 | Sega's picture chip in its fourth mode, the SN76489, the usual bank registers |
| ColecoVision (`coleco`) | `.col` | Z80 | the TMS9918, the SN76489; needs the console's ROM (`--bios`) |
| Super Nintendo (`snes`) | `.sfc`, `.smc` | 65816, SPC700 | the picture's eight modes, the sound unit with its own processor, the copy channels, the SuperFX |
| Mega Drive (`md`) | `.md`, `.gen` | 68000, Z80 | the picture chip, the YM2612 and the SN76489, the pad with three buttons |
| Game Boy Advance (`gba`) | `.gba` | ARM7TDMI | the six picture modes with sprites, windows and blending, timers, copiers, the six voices, the three kinds of cartridge memory; the console's ROM beside it (`--bios`) or our own answers to its calls |

What was measured, on the ROMs the author has (none is in the repository): how many rebuild to the
same bytes from the unchanged C, and how much of the code a run executed is in a C function.

| Console | ROMs | Same bytes | Run code in C |
|---|---|---|---|
| NES | 1 | 1 | 100% |
| Atari 2600 | 44 | 44 | 99.9 to 100% |
| Atari Lynx | 15 | 15 | 100% |
| PC Engine | 3 | 3 | 100% |
| Game Boy and Color | 5 | 5 | 100% |
| Master System | 4 (the console's own ROMs) | 4 | 100% |
| ColecoVision | 2 | 2 | 100% |
| Super Nintendo | 3 | 3 | 100% |
| Mega Drive | 3 | 3 | 100% |
| Game Boy Advance | 2 | 2 | 100% |

The second measure is a change: a number that a function loads is made another one in the C, the
ROM is built of it, and the built ROM is run to see whether its picture differs and it still
plays. That showed on 1 of 1 for the NES, 38 of 44 for the Atari 2600 (the other six were not
measured), 15 of 15 for the Lynx, 3 of 3 for the PC Engine, 5 of 5 for the Game Boy and its Color,
2 of 2 for the ColecoVision, 4 of 4 for the Master System's own ROMs, 3 of 3 for the Super
Nintendo, 3 of 3 for the Mega Drive and 2 of 2 for the Game Boy Advance. A change may take half a
minute of play to reach the screen: three of these showed only when 1800 frames were run.

"Run code" is what a minute of play with random buttons reached, which is a part of a game: what
nothing ran and no jump leads to stays data in the C, and is still rebuilt as it was.

What does not work, or was not tried:

- Bank chips other than those named, and cartridges with a processor of their own other than the
  SuperFX. The SuperFX's own programs stay data.
- The Super Nintendo's picture modes of 512 dots are drawn at 256.
- The Master System: the mode of 224 lines, the FM sound unit, other mappers. No game of the
  Master System or the Game Gear was at hand; only the console's own ROMs were run.
- The Mega Drive: the pad with six buttons, cartridges that keep their scores in a serial chip,
  the second interlace mode; the FM chip is simplified. A few loose encodings stay `RAW(..)`.
- The Game Boy Advance: the cable, the clock and the sensors some cartridges have, the mosaic, and
  the limit on sprites a line has time for. A THUMB function that grows by more than its branches
  reach (2 KB) cannot be placed. Without the console's ROM its less common calls (the arc tangent,
  the Huffman and filter unpackers, the sound driver's own) are not answered.
- The Lynx: a changed cartridge runs in this machine and would not start on the console, whose
  loader checks a signature. Nothing here gets around that.
- The Atari 2600: most cartridges have no free byte, so a function can change and not grow.
- The HuC6280's T flag is known only where it is set by its own instruction.
- Code that a program unpacks into memory is not found; code it copies there as it is, is.
- Sound was measured as not silent and not listened to through.
- Nothing was tried on a real console.

## C and back: what made it, how much of it, and whether it starts

Four paths write a program as C and build it again: a PlayStation program or ROM, a PlayStation 2
disc or ROM, a PSP module or firmware, and a ROM of an older console. Three commands are the same
for all of them.

- `ras decompile` and `ras rebuild` leave `ras.json` in the folder of the C: the version of `ras`,
  the input and its hash, a hash of the C as it was written, and the last rebuild. `ras status
  FOLDER` says whether the folder is current (made by the version that runs, from an input that
  has not changed) and whether the C was edited since; it fails when it is not current, or when
  an older build made the folder and it has no stamp.
- `ras report FOLDER` says how much is C: the functions and bytes that are C and built in, those
  whose C was written but whose original bytes were kept, and those that are machine code only,
  with the reasons in a few groups that are the same for every console, and the programs or
  modules with the least C. The entries of other modules' functions are counted apart. A
  PlayStation program's folder does not tell built-in from left out, which the report says.
- `ras boots ORIGINAL REBUILT` runs both from new for the same frames and holds their pictures
  against each other at each quarter and at the end: the same, close, or different with the first
  frame where they part. `--pad` presses buttons in both and `--out` keeps the pictures. It takes
  a PSP firmware's folder or flash, a ROM of an older console and a PlayStation boot ROM. A new
  PSP with no input stops at the notice that its settings are gone, not at the menu, so that is
  how far a firmware is compared by default.

### The PlayStation 3's programs and modules

`ras decompile` of a PlayStation 3 program, a module or an unpacked firmware's folder writes each
one's functions as C (`apps/ras/src/ps3_c.rs`, against `ps3.h`), and `ras rebuild` compiles that
and puts it back (`apps/ras/src/ps3_back.rs`). The C is at the level of the registers: a function
of the processor is a function of C that takes the same registers, in the order of the
processor's own convention, so that a function of C and one that stayed machine code call each
other either way.

- A function's registers are locals, and those its code reads before it writes them are its
  parameters. What it keeps below the stack pointer it was entered with is in a buffer of its own
  (`FRAME`); what it reads above that, where a caller passes more than the registers hold, it
  reads where it is (`ENTRY_SP`).
- A `switch` is found by its shape: the entry of the table right after the jump, loaded by an
  index, made an address and moved to the count register. It becomes a `switch` of the index.
  The table is as long as the compare before it says, where the code runs straight from that
  compare to the jump; else it ends where code starts again, which is at the first of its own
  places after it or where a branch of the function goes. A place may be before the jump. A
  number that is none of the table's traps. A table whose end is not found, or with an entry
  that is no instruction of the function, keeps the function as machine code.
- A module is moved by its loader, which writes halves of addresses into its code. The C has no
  such halves: it finds each segment from the table of contents in `r2` (`SEG0`, `SEG1` in the
  module's header) and adds what the loader would have written. The relocations of code that was
  replaced are made harmless in the rebuilt module.
- A call through a pointer is made by the instructions themselves (`CALLR`), and so is a call
  whose result is a number with a fraction (`CALLF`), so that both of a function's results are
  had. A compiler reads a function's descriptor before the C has written it. Such a call is made
  in a frame of its own: what is called may write its arguments into the room its caller's
  frame has for them, and the compiler leaves that room only for the calls it knows of.
- A call with arguments in memory is made by the instructions too (`CALLS`, and `CALLRS` through
  a pointer), which copy those arguments into the frame the call is made in. A compiler that
  sees the function called would make the call its own way, with the arguments where that
  function's C has them. Which words those are is known from the stores before the call, by a
  displacement or by two registers of which one has the stack pointer and the other a number the
  code says, which is how a vector gets there.
- A call of the kernel (`SC`) leaves in all eight registers of the arguments what the kernel
  left there: some calls give more than one result.
- A function that reads or writes its caller's frame is never made part of another by the
  compiler (`noinline`): the frame it would find there is that one's caller's.
- Code that a jump of another function goes to, and that reads a register nothing set or takes
  one back from a frame it did not put it in, is no function but a piece of the one before it:
  compilers share the ends of functions. It is written as part of that one, which then never
  goes over its original (`apart` in `functions.txt`), so that the other's jump still finds it.
- The vector unit's registers are locals of sixteen bytes (`ra_v`), and each of its instructions
  is a word of the header written in C over the bytes, halfwords and words, doing what the
  machine's own (`ps3/ppu.rs`) does: what is kept within its limits sets the unit's status
  (`RA_SAT`, by an instruction of the unit that does), the numbers with fractions round to the
  nearest whatever the mode of the others says, and what the unit only estimates (`vrefp`,
  `vrsqrtefp`, `vexptefp`, `vlogefp`) and its status register are the unit's own instructions.
  The compiler is told not to use the unit, so the unit's own registers are left as they are
  between the functions: a vector that a caller passes is taken from there as the function
  starts, and one that a call gives after the call (`VGET`), what the function wrote to the registers of the arguments is put
  there before a call, a jump out and, for the one of the result, a return (`VPUT`), and what
  goes through a function untouched goes through. The registers the function keeps for its
  caller it never writes. The unit's mode that takes the smallest numbers for nought is not
  followed: the C does what the unit does with that mode off, as the machine's own does.
- A function that returns with what a callee left in `f1`, having written nothing there since,
  gives that on. If it has instructions of numbers with fractions of its own, the compiler may
  put what they compute in that register: the number is taken right after the call (`F1`) and
  given back at the return. A function with no such instruction has nothing the compiler would
  put there, and is written as it was. A function that gives on, untouched, the `f1` it was
  entered with and never reads is not told from one that gives nothing: its C leaves the
  register alone only because the compiler has no use for it.
- A function stays machine code, and `functions.txt` says why, when it has an instruction the
  writer has no words for (the kernel's own registers), is entered in its middle from another
  function, or reads a register as a call left it (of the vector unit's, any but the result's).
  So does one that moves its stack pointer by
  what a register holds: its frame in C is a buffer of a size known when it is compiled, and
  memory taken from the compiler's stack instead would be given back only when the function
  returns, while the code gives its own back, and takes it again, as often as it loops. Stubs
  of other modules' functions and numbers taken for code are counted apart.
- A compiled function goes over its original if it is no longer. If it is longer it goes after
  the code, with a jump where the original starts: a module's code segment grows, and the
  segments linked after it are linked that much further on; a program gets a segment more. The
  kernel's own programs, linked high, get no room: only what fits goes back.

The compiler that `ras rebuild` runs is the stock `clang` for the 64-bit PowerPC, in the Linux
beside Windows; the placing of the functions, the calls between them and the module's format
are this project's own.

#### This project's own back end for the 64-bit PowerPC

`ra-asm-backend` has a target for this processor (`PowerPc64`). `ras rebuild` uses it when the
environment variable `RAS_PS3_COMPILER` is `own`; otherwise (not set, or `clang`) the stock
compiler does everything, as above. With `own`:

- `clang` only reads the C and optimizes it: the same flags, with `-emit-llvm -S` and without the
  two passes that make vectors, write `module.ll` beside `module.c` (`part-0.ll` and on for a
  module cut in parts). IR newer than its C is not made again.
- This project's back end and assembler make `module.o` of it, in the same process, every time.
  The functions are then put back as from any object.
- There is no second try: a module with one construct the back end refuses has no object, all its
  functions stay machine code, and `module.log` says the line of the IR and the construct. The
  same holds for each part of a module cut in parts. One line at the end counts what was
  compiled, refused, and not read by `clang`.
- Going back to `clang` removes what the other way made, so the two are never mixed.

So `clang` still parses the C and does every optimization of the IR, and its back end still makes
all the code unless `own` is asked for. `cargo run -p ra-asm-backend --example survey -- file.ll`
compiles each function of a file by itself and counts what is refused, by construct.

The target takes the IR that `clang -emit-llvm -S` writes for `powerpc64-unknown-linux-gnu` and
writes assembly that `ra-asm-as` makes an object of (`Object::to_elf64`): 64 bits,
big-endian, relocatable, each function's code in a section `.text.` and its name, its
descriptor in `.opd`, and the addresses it reads in `.toc`. `cargo run -p ra-asm-backend
--example compile -- ppc64 file.ll file.o` does both steps.

What it covers:

- Integers of 1 to 64 bits in a register: arithmetic, logic, shifts, compares, division by the
  processor's own instructions, `select`, `switch` as a chain of compares, and the widenings.
  A 128-bit integer is two registers, enough for the upper half of a product: `add`, `sub`,
  `mul`, the logic, compares and shifts by a constant.
- Loads and stores of 8, 16, 32 and 64 bits, singles and doubles, at any alignment; a slot of
  the frame aligned to 16 at most; the address of a global through the table of contents.
- Calls by name (`bl` and a `nop`) and through a pointer to a descriptor, with the frame of
  the first ABI: the caller's stack pointer at the bottom, the link register 16 bytes up in the
  caller's frame, the table of contents kept at 40, arguments in `r3` to `r10` and `f1` to
  `f13` and then in the list above the 48 bytes of linkage. A function called with any number
  of arguments gets its floating-point ones in the list as well.
- Singles and doubles: the four operations, `fneg`, `llvm.fabs`, `llvm.fma` and
  `llvm.fmuladd` as one instruction, every `fcmp`, and the conversions to and from integers of
  up to 64 bits, signed and not.
- Structs and arrays as values, of up to 64 numbers and pointers, each in a register of its own:
  `load`, `store`, `phi`, `select`, `freeze`, `extractvalue`, `insertvalue`, and as an argument,
  where each part is an argument after the one before it.
- `llvm.ctlz`, `llvm.cttz`, `llvm.ctpop`, `llvm.bswap` of 16, 32 and 64 bits, `llvm.fshl` and
  `llvm.fshr` by any count, `llvm.bitreverse`, `llvm.is.fpclass`, `llvm.ucmp` and `llvm.scmp`,
  the sums, differences and products that say they are out of range (`llvm.uadd.with.overflow`
  and its kin), the sums and differences that stop at the type's end (`llvm.usub.sat` and its
  kin), `llvm.trap`, and `llvm.eh.dwarf.cfa` (the stack pointer the function was entered with,
  which the firmware's C reads).
- Inline assembly: the constraints `r`, `b`, `f`, `i`, a register by name (`{r3}`, `{f1}`), a
  result (`=`), one written early (`=&`), an operand tied to a result (`0`), several results,
  and the registers it destroys. The text goes to this project's assembler with the operands
  written in; a label that is a number (`1:`, `1b`) gets a name of its own.

What it refuses, each by name: vectors; division of a 128-bit integer, a shift of one by a
register, one as an argument or a result, and its conversions to and from floating point; a
function defined with a variable argument list, and `va_arg`; an `alloca` of a size that is no
constant; a struct or an array as a function's result, or passed `byval`; atomic operations; an
inline assembly that names a memory operand (`m`), an operand with a modifier (`${0:L}`), or
that destroys `cr2` to `cr4`, `r1`, `r2` or `r13`; module-level assembly; and the rest of what
the crate's documentation lists for every processor.

What it does not do: it keeps no value in the fields of the condition register a callee must
keep, writes no jump table and no unwinding information, and leaves the link between objects
to a linker. A conversion of a 64-bit integer to a single is rounded twice. Its code is
larger than `clang -Os` writes: no instruction is chosen for more than one operation of the
IR, and a floating-point number is put together in a register and passed through the frame.
A function that reads a global has relocations against the table of contents, which the
step that puts functions back does not take; the same is true of `clang`'s objects.

A module of much C is cut between its functions and compiled in parts of two megabytes, six at a
time or as many as `RAS_PS3_JOBS` says: whole, the largest take more memory than there is. What
`ras decompile` writes over an older folder it writes only where it differs, and the cuts stay
where they were when a function's C becomes longer, so that only what changed is compiled again.

`RAS_PS3_ONLY` (parts of paths, with commas) decompiles only some of a firmware's modules.
`RAS_PS3_BACK` (parts of folder names) and `RAS_PS3_FUNCTIONS` (a file of function names) put
back only some of what was compiled, which is how a function of C that does other than its
original is found: half of them at a time. `RAS_PS3_WATCH` (an address) has a run say what the
function there is called with and gives, `RAS_PS3_CALLS` every call of the kernel with where it
was made, and `RAS_PS3_LOADS` where each module is loaded; `RAS_PS3_MAP` has a rebuild say where
each function went. A compiled function may leave other values than its original in the
registers no function has to keep, so two runs are compared by their calls of the kernel.

`RAS_PS3_COMPILER=none` compiles nothing and puts back the objects a folder already has.
`RAS_PS3_CHECK` (a folder of the same C compiled by the other compiler) puts nothing back:
each function of both is run on this project's interpreter with the same registers and memory,
several times over, and those that call something else, store something else or give something
else are listed, "perhaps" where the difference may come of what neither had to set. With
`RAS_PS3_FUNCTIONS` only those are run, much longer, and each run is said. A function is checked
alone: what two functions do wrong only together it does not find.

A place of a function's own frame that the function reads and never stores to starts as zero in
the C (`U32(sp - 80) = 0;` before its first statement). The original leaves such a place to a
callee, through its address, and a callee that fails may not write it: the original then reads
what an earlier call left at that depth of the stack. A frame of C is elsewhere and of another
size with each compiler, so without this the same C takes one branch with one and another with
the other.

A program is entered with the registers its console gives it, whatever the kernel's library left
in them when it had set itself up: the library goes on to the kernel's own code, which enters
the program.

### The PlayStation 3's SDK

`crates/ra-asm-sdk-ps3` is what a new program for the console is built from, with this project's
own tools. The other consoles' SDK crates are Rust over their devices; this one is source for the
assembler, since nothing here compiles Rust or C for the 64-bit PowerPC yet.

What it has:

- The start code (`asm/start.s`): entered with the registers the kernel gives a program (the
  arguments in `r3` and `r4`, the environment in `r5` and `r6`, the first thread's id in `r7`, a
  thread's own data in `r8` to `r10`, the start's descriptor in `r11`, the heap's page size in
  `r12`), it sets the table of contents, gives the first thread its own data, runs the functions
  of `.init_array`, calls `main` and ends the process with what `main` gave.
- A function for each of 28 of the kernel's calls (`asm/calls.s`): the process's id and end,
  threads, mutexes, time, memory, the terminal, a module's load and start, and a file's open,
  read, write and close. The same calls are data in `src/call.rs`.
- Threads (`asm/thread.s`): `ra_thread_create` makes and starts a thread with data of its own,
  made from the program's image of it, whose function may return; `ra_thread_exit` ends one from
  anywhere in it. Either way its block goes back to the heap.
- A heap (`asm/heap.s`): `ra_malloc` and `ra_free`, first fit over the kernel's memory in pages of
  64 kilobytes, for any thread. A block given back twice stops the program at a trap.
- `memcpy`, `memset`, `memcmp` and `strlen` (`asm/memory.s`).
- All of it declared for C in `include/ra_ps3.h`.
- The kernel's error codes (`src/error.rs`).
- A sample (`asm/hello.s`) that writes a line to the terminal and ends with a code.

The tools it is built with:

- `ra-asm-as` assembles 64-bit PowerPC source with function descriptors (`.opd`), a table of
  contents (`.tc`, `name@toc` and its halves, `.TOC.@tocbase`), a thread's own data
  (`name@tprel` and its halves) and the directives a C compiler writes: common storage, weak
  names, sections with their flags, sizes and kinds of symbols, numbered labels and distances
  between labels. It writes the object as a relocatable 64-bit ELF file (`Object::to_elf64`).
- `ra-asm-link` links such objects into a program (`ra_asm_link::ps3`): descriptors in the
  console's form of two words, one table of contents, a stub for each function of another
  module with the table the loader fills, a descriptor of the program's own where such a
  function's address is taken, variables imported and exported, common storage, a thread's own
  data, the lists of functions to run before and after the program, and the segments of
  parameters. It leaves out what nothing reaches when asked. What comes out is the ELF file
  `ras info` and the repository's own kernel read.
- The same linker makes a module (`Program::module`, a `.sprx` but for its seal): two segments
  the loader puts where there is room, the relocations it does when it has, the module's
  information, and its start and stop as exports.

The crate's tests build the sample and a program for each part (a call of another module's
function through its stub, a thread with a mutex, threads that return, threads that share the
heap, the heap, the functions on memory, the functions to run before `main`, and a module that is
loaded, started, called and has its variable read) with those tools and run them on the
repository's kernel. That kernel enters a program through the firmware's own library, which is in no test: a
stand-in of three instructions, built by the same tools, is in its place.

What it has not:

- **A way onto a retail console. Programs built with it are unsigned: a retail console will not
  start them, and this project does not get around that.** They run on this repository's kernel.
- Any module of the firmware: graphics, sound, the controller, the network, the kernel's own
  library. The linker makes stubs and tables for what a program imports; the SDK names no
  function of the firmware's libraries, so who wants one gives the linker its library and number.
- A C library past those four functions, the run of `.fini_array` at a program's end, and a
  compiler: the C header is for the day this project's back end writes 64-bit PowerPC objects.
  Stock compilers for that processor write descriptors
  of three doublewords and addresses of 64 bits, which the linker narrows for descriptors only.
- Archives, a second table of contents, a thread's own data in a module, and the packaging of a
  program for the console's menu.

## Carriers

**The interpreter** (`crates/ra-asm-lift/src/run/console.rs`). `ras run` on an image of a
console in `NAMES` whose processor lifts (`psx`, `ps2`, `n64`, `psp`) runs it against its
machine: the registers are devices of the interpreter's memory at every run of the map's ports,
in the console's byte order, `ra_bios_*` and `ra_ee_*` calls and a PSP module's imports go to
the runtime, the clock moves two cycles a processor instruction, and deliveries are calls into
the lifted module on a state of their own.

A Nintendo 64 program has no kernel to deliver to: the RCP's interrupt is the VR4300's
(`vr4300_line`). The line's level is the cause register's pending bit, and with the status
register's interrupts on, the line let through and no exception being handled, the run sets
the exception level and calls the function the code at the general vector jumps to (a `j`, or
an address built in a register and a `jr`), on the registers of the code it interrupts, as the
processor enters it. The handler saves and restores what it uses, and its `eret` is the
function's return. The analysis seeds that function from the vectors of the image
(`ra-asm-analysis`), since nothing of the program calls it.

```
ras run game.exe                          a window; keyboard and gamepad; closes with the window
ras run --frames 8 --frame-dir out/f game.exe
ras run --headless --pad 30:start --pad 60:1:up+cross --disc game.iso game.exe
```

**The processor, for what the lift has no function for** (`crates/ra-asm-lift/src/run/r3000.rs`).
A PlayStation program has code the analysis never sees as a function of the image: code it
copies into RAM and runs there, code it reaches through another segment of the address space,
and what the R3000 does that no function of IR says (a branch in a delay slot). The run has the
processor for it: the instructions at an address run straight from the program's memory over
the same `%State`, with the load delay, from a function's entry to its return. Lifted and
unlifted code call each other: a jump that lands on a lifted function's entry runs the lifted
function, and where the lift cannot go on in a function (`give_up`) it calls the rest of the
function by its address. A call no lifted function answers is no longer the end of a run.

**The port** (`ras port`, `crates/ra-asm-lift/src/port.rs`, `crates/ra-asm-port`). A console's
program as a program of this machine: the image lifted whole at the machine level, compiled, and
run in the interpreter's own run with the compiled functions in place of their IR. The machine
level is the one a kernel needs: an interrupt and a thread switch save and restore the whole
state, which only that level keeps in memory.

```
ras port bios.bin --out rebio      program.ll, port.c, image.bin, tables.bin, the run's library, rebio.exe
rebio.exe                          a window; --disc, --files, --headless, --frames, --frame-dir
```

- `program.ll` is the module for a compiler: each lifted function `void f(ptr state)`, every
  access to the program's memory a call (`ra_ld<bits>`, `ra_st<bits>`), and a look at the
  machine where each block of the program starts (`ra_tick`), which counts the block's
  instructions for the console's clock and is where an interrupt is taken.
- `port.c` ties it to the run: the accessors, which read and write the console's RAM
  themselves (through any segment and mirror) and ask the run for the rest (a device's
  register, the ROM, a range of RAM the run watches); the runtime's functions the lift names,
  each through the run's one entry by its number; the table of the functions by address; the
  image's bytes; and `main`.
- `ra_asm_port.dll` is the run: it lifts the image again as it starts (for the functions'
  names, the code that lives in RAM and the IR of any function the port lacks), gives each
  function its compiled code (`Vm::set_native`), and runs it as `ras run` does. A call back
  that stops the run (a fault, an exit, a handler that leaves its exception for another frame)
  unwinds through the compiled frames to the call that entered them.

A large module is written in parts (`program.ll`, `program-1.ll`, ...), which clang compiles
beside one another.

**Programs found as the port runs** (`crates/ra-asm-port/src/late.rs`). A program loads others
over the same RAM. `ras port --with <disc>` lifts the one the disc boots and every other `PS-X
EXE` its file system has; what a disc keeps in archives of its own shows only once it is in RAM.
The processor runs that code the first time, and with `--entries` the run records it. A run with a
window (or `--live`) also compiles it as it goes: a thread behind the run lifts the record alone,
has clang make a DLL of it at a lower priority, linked to the port's own exports, and the run calls
its functions from then on while the RAM holds the program's bytes. A record grows as more of the
program is met, and each time only the functions the run has not are compiled. A bar over the
window shows how many functions of the program are, out of all known (`overlay.rs`). The DLLs are kept in `<entries>-loaded/compiled` for the port's next run, and
making the port again compiles the records into it. A loop the processor goes round often is
an entry too, so that a function it came into past its start is not left to it.

**What a frame costs** (`crates/ra-asm-platform/src/meter.rs`). The window of a run has graphs over
its corner, and `F9` goes through the details, nothing and the graphs alone. The window says when a
frame is over, the devices count as they work (`meter::add`, a store and no lock, and nothing while
no graph is shown), and a console says what its counts mean: `psx/meters.rs` gives its processor's
and its GPU's cycles used out of a frame's, and what the other parts did. The GPU's are those its
`GPUSTAT` reads busy for. The processor's are the frame's less those the run found the program only
waiting in, so they are a little high: a loop is known for a wait after a few rounds, and one that
only counts is work. A console with no counts of its own has the frames' graph.

A PlayStation 3's firmware run in a window (`ras run FOLDER`) has the same graphs and the same key:
`ps3/meters.rs` counts once a frame, from the totals the parts keep anyway, the instructions the
main processor's threads ran out of those a frame has time for, those of the other processors, the
graphics chip's commands, shapes and triangles with what drawing them cost this machine, and the
sound output's blocks. The bar at the window's top is up while a shader is made of a program of the
graphics chip, or while the host's graphics processor compiles one for a look it draws for the
first time, with the count of those made in the run; it goes a moment after the last. Whoever makes
one says so through `ra_asm_platform::notice`, a channel that nothing is sent on while nobody
listens, and the bar is drawn on the overlay's own thread. A run without a window has neither, and
`RAS_PS3_OVERLAY=none` runs in a window without them.

What the graphics chip draws wrongly is found a shape at a time. `RAS_PS3_SHAPES=picture` has a
run say each shape of that one picture (counted by the pictures shown before it) as it is drawn:
where it is drawn to, how it is mixed and tested, its arrays, the program that places its
vertices with the first of them placed, the textures its pixels' program reads with a few of
their texels, and that program's steps. With a folder after a comma
(`RAS_PS3_SHAPES=640,shapes`) the picture each shape was drawn to is written there after it as
`<shape>.png`, so the shape that first goes wrong is the first file that looks wrong.
`RAS_PS3_LEAVE=6,35-42` draws every picture without those of its shapes, which shows what a
shape adds.

The console's clock starts at the host's in a window, so that a program which colours what it
shows by the month and the hour has the day's, and at the first of 2007, midnight, in a run of
a counted number of frames, which is the same run every time. `RAS_PS3_CLOCK` (seconds from
1970) starts it anywhere in either.

The window's picture never comes to the host. The graphics chip's drawing is done by the host's
graphics processor (`ps3/gpu.rs`), which keeps each picture drawn to, and the window has pictures of
that processor's own (`vulkan/present.rs`, a swapchain on the window): each frame the picture the
display shows is copied there to the window's next one, as large as fits in a console's shape with
black beside it, each pixel the nearest of its own, as the system's stretch drew it before. The run
keeps its time by the sound it plays, so a picture goes to the screen when it is there and the run
does not wait for the screen's refresh too. A window that changes its size, `F11` included, has its
pictures made anew; the overlay is a window of its own over this one and is untouched. A console
says it shows so through `play::Whole::show`; one that does not, and this one where the host's
graphics processor does not draw or does not show in windows, gives a picture that the window
draws as before. A picture's pixels are brought to the host only when something needs them: a run
without a window for its last picture or for each in `--frame-dir`, `RAS_PS3_PICTURE`, and the
console's memory where a program or the chip reads what was drawn. The menu asks the chip each
frame to copy a row of numbers it drew to another place, and reads that place with the main
processor: nothing tells the chip of that read, so such a copy is made in the memory at once, and
the row is the one thing brought back each frame.

The firmware's code runs compiled for the host. `lift64::counted` lifts one function of it at a
time over the record the interpreter works on (`ps3/ppu.rs`, whose `LAYOUT` says where each
register is) and the table of the pages of memory, and what an instruction does is what the
interpreter does to the bit, which the crate's tests hold one against the other. A function is
given the processor and returns when the thread leaves it: at a call, a return, a call of the
kernel. So the run (`ps3/compiled.rs`) is a loop that asks memory for the function at the counter
and calls it, with no stack of the host's under a thread: the kernel switches threads, starts and
ends them and calls them back as it does under the interpreter. The scheduler is kept whole. Each
block of a function adds its count of instructions to the thread's before it runs and returns
where that would pass the limit of the thread's turn, and the interpreter runs what is left of the
turn; it also runs, one at a time, an instruction the lift has not, one whose address is not
mapped or lies over two pages, and a trap that is taken. A thread therefore runs the same
instructions and is cut off at the same one as under the interpreter, the console's time is the
same, and a run is the same whichever ran it and whenever a function arrives.

What is compiled is named by the code itself: a stretch of code as the kernel loaded it, with its
address, has a name made of its bytes, and a function made of it is good wherever code of that name
is loaded again; the kernel's choice of addresses is the same from run to run. The functions are
kept as DLLs in `FOLDER.compiled` beside the firmware, with the bytes of each stretch. A run loads
what is there, and compiles behind itself what its threads meet besides, a batch of functions at a
time with clang below the run's priority: the bar says so in a port's words (`Compiling new code`),
and the shaders' in their own. `ras port FOLDER` compiles ahead every function of the code earlier
runs loaded: those the code calls by an address, and the places runs came to with no function,
which a run writes beside the code so that one that ends before its compiler is done loses
nothing. A run without a window says at its end how many functions ran compiled, how many
places were met with none, how many instructions the interpreter ran, and how long this machine
took over the threads' turns. `RAS_PS3_TURNS` has a run say every turn a thread is given, which
is how a compiled run is held against an interpreted one: the two say the same lines. The
interpreter runs everything only to debug: under `RAS_PS3_FOLLOW` and `RAS_PS3_WATCH`, which look
at a thread an instruction at a time, and under `RAS_PS3_INTERPRETED`, to hold a compiled run
against.
`RAS_PS3_COMPILES` says each batch compiled and how long it took, and `RAS_PS3_KEEP_LIFT` keeps
what was written for clang.

The run looks at its machine every 256 instructions the compiled code counts, at once after a
store to a device's register (so the write is the device's before the next read of it), and an
interrupt is taken at the next block's start, not between two instructions of one.

`ras emit` still writes a console's raised C over the stub runtime of `runtime/rhipper.h`, which
logs each call: the raised level keeps no state in memory an interrupt could save, so it is
the port of a program, not of a kernel.

## The PlayStation's own BIOS as a program

A BIOS ROM is an image too (`psx-bios`): 512 KiB (or a replacement's 256 KiB, or 1 MiB with a
second ROM) whose kernel header at `0x100` holds a date and a maker's name, or, for a ROM of
another maker with code there, whose reset code sets the memory control's registers; mapped whole
at `0xbfc00000` and entered at the reset vector.

`ras run` on a ROM runs it whole from its reset vector, its kernel its own, the console's ROM as
a replacement's (OpenBIOS). Its lift names no BIOS function: a jump to `0xa0` is a jump, `syscall`
and `break` are the exceptions they are (`ra_psx_exception`, which also says when the instruction
is in a delay slot), and the run takes them as the processor does: the cause and the return
address into coprocessor 0, the status register's mode pushed, and the code at the vector run
until it jumps back to where the exception was taken. A handler that leaves for somewhere else
(another thread, a jump buffer, a handler of the program's own) ends the frames of the run down
to its first, and the processor goes on there. The processor of such a run raises the address
and bus errors too, and an arithmetic overflow. Interrupts are the level of the console's
interrupt line (`Platform::interrupt`) in the cause register, taken between two of the program's
instructions, lifted (`Host::boundary`) or the processor's, and `Platform::deliver` is not asked.
A write of the status register that cuts the data cache off (`ra_psx_status`) keeps the RAM as
it is until the cache is back, since the stores that flush the cache reach no memory. The
kernel's TTY is a development board's serial port, so what a program prints is taken where it
enters the kernel's `putchar`, `puts` or `write`.

Over a ROM's kernel a run also keeps the kernel's log, on stderr, a line each that starts with
`bios: `. The stages of the start come from the POST display (`0x1f802041`), and a line that
goes on with `failed: ` says why the kernel stopped: the numbers given to
`SystemErrorBootOrDiskFailure` in words, the exception nobody handled with its address, or the
program's own exit. The words are in `psx/boot.rs`. The window shows these with the program's
text, and the engine's own lines on request.

`ras run --bios <rom> program.exe` runs a program over a ROM's kernel in place of the answered
one: the run starts at the ROM's reset vector, and where the kernel would enter its shell the
program is loaded and entered in the shell's stead, as the kernel's `Exec` starts one. The
program's `syscall` and `break` are the kernel's exceptions then, and its interrupt handlers the
kernel's to call. Without `--bios` the kernel's functions are answered by the runtime.

`ras info` prints what the ROM says of itself (the shell's version string, the kernel's name and
date). The R3000's coprocessor 0 (`mfc0`, `mtc0`, `rfe`) decodes and lifts for a `psx` image, the
registers a global as the VR4300's are.

**The programs a ROM keeps for RAM.** The ROM holds two more programs, which its start code
copies into RAM and runs there: the kernel and the shell. Each is a second image beside the
ROM's, as a DLL is beside a program's (`Companion`), lifted with it into one module
(`Image::psx_bios_parts`, `ra_asm_lift::Whole`):

- Their places are read from the copies themselves (`Bios::copies`): the ROM's address of the
  bytes, the RAM's and the length, built in the three argument registers within a few
  instructions of each other, of a run of bytes the code then jumps into through a register.
- A part is mapped at its `kseg0` address, and linked for the segment most of the addresses its
  code builds name it through (`Image::link_segment`): the kernel is linked for `kuseg`, so its
  `lui`/`addiu`/`jr` to `0x598` is a jump to its own code at `0x80000598`.
- A `jr` through a register the code built an address of the image in is a jump there; and the
  code of a kernel's vectors, which it keeps as bytes it copies to where the processor enters
  them (`lui r; addiu r, r, lo; jr r`), names its handlers wherever the three words lie.
- A function of a part is the code at its address only while the RAM there holds the bytes it
  was lifted from (`Lifted::resident`, `Memory::watch`): what a game loads over the shell is
  the processor's. An address is folded to the one its code was lifted at, whatever segment or
  mirror names it (`psx_lifted`).
- A lifted `jr` with `rfe` in its slot is the return of an exception's handler
  (`ra_psx_return`), and a lifted function that comes back from a call with another `ra` than
  it was called with left through a jump buffer (`psx_returned`): in both, where the code does
  not go on where it was, the processor goes on from the run's first frame.

The target ROM is `System ROM Version 2.2 12/04/95 A` (kernel `CEX-3000/1001/1002 by K.S.`,
1995-12-04), whose kernel every later console ROM kept: 278 functions of the ROM, 200 of the
kernel and 550 of the shell. What stays the processor's, about two instructions in a hundred to
the menu: the few words of each vector the kernel copies into low RAM, and the rest of a function
the processor went on in the middle of (after an interrupt whose handler left through a jump
buffer, as the shell's do), up to its return. `RA_RUN_STATS=1` says how many and from where;
`RA_PROCESSOR_TRAIL=1` with `RA_PLATFORM_TRACE=1` prints the last crossings between lifted code
and the processor when a reserved instruction's exception is taken.

## The reference tests

`C:\rhipper\ref\pcsx-redux` is a reference emulator's source (GPL: read for what the hardware
does, never copied). Its `src/mips` holds OpenBIOS and 156 hardware test programs, which build
with the MIPS toolchains in WSL (`C:\rhipper\ref\build.sh`, and `toolchain.sh` for the ones in
C++) and run through `ras run` (`C:\rhipper\ref\run-tests.ps1`, a summary line per test). A test
ends itself and prints through the development board's ports at `0x1f802082` and `0x1f802080`,
which the PlayStation runtime answers.

The ps1-tests suite (`var/ps1-tests`, built programs under `bin`, the console's own log and
video memory under `src`) runs over the BIOS (`bios.bin` in the project's root) in
`cargo test --profile suite -p ra-asm-lift --test ps1`; neither is tracked, and the test looks
for both in the workspace and its ancestors, or at `RA_PS1_TESTS` and `RA_PS1_BIOS`. Each program
runs in a process of its own, several at once, until its text has the reference's lines and its
video memory has been still for some frames (or a cap in frames), and its row of
`crates/ra-asm-lift/tests/ps1-board.txt` (lines matching, pixels differing, exact, fault, the
timing tolerance) may only get better; `RA_PS1=write` rewrites it. The pictures compare at 15
bits, five bits a channel; a 24-bit reference is the same picture of the words, its colours laid
three bytes across one and a half words, so it compares the bytes and names them, never as
colours (the mask bit is in no picture). No pixel is skipped: where a reference shows an earlier
build that cleared to another colour, a table in the test (`CLEARED`, with its reason) takes the
console's picture outside the displayed part as the colour this build clears to, and the run's
pixels there are compared with it (`gpu/transparency`: the build clears the video memory black,
the console's picture is white outside the 320 by 240 shown). `exact::<area>_<name>`,
ignored, holds one program to the console and names its first differences; every run leaves its
text, picture and differences under `out/ps1/<area>_<name>/`. The `suite` profile is release
without its link-time optimization, for an interpreter at speed that links in seconds.

## What is open

- The port: its run lifts the image again as it starts (a second, where the tables of the
  functions and of the code in RAM could come with the port); a port is a console ROM's (a
  program over the answered kernel has the machine call its handlers, which a compiled function
  cannot be left for in the middle of); and its speed: the reference ROM's port runs at about
  a hundred frames a second through the intro and fifty at the menu, headless, and where a
  frame's time goes there is not measured. The raised
  C of `ras emit` runs over the stub: the runtime behind `ra_platform`, and the lift naming the
  PlayStation's device accesses as it names the PlayStation 2's, are for the port of a
  program.
- PlayStation's drive: the sound sectors of a data track (XA) and the sound tracks are heard,
  and a CHD image (version 5, its CD codecs LZMA, deflate and FLAC; not zstd, not one with a
  parent) is a disc. The drive reports itself as version C0, so GetQ, VideoCD and the unlocks
  are invalid commands, and the speed of a Forward or Backward search is not documented (it
  takes four sectors more each time it is sent, up to twelve). A program loaded from a disc is
  the processor's, not lifted (a program that patches the kernel in RAM leaves the processor
  only the functions whose own bytes it changed, while they differ): a game runs at about half
  the console's speed.
- PlayStation's display hands the host the whole video memory's frame each vertical blank: an
  interlaced picture is its two fields woven, where the console shows one field a blank and
  keeps the other's lines from the blank before; the two differ only for a program that draws
  each field apart.
- PlayStation: over the answered kernel, a program that writes its own code at the vector
  `0x80000080` takes its interrupts and the processor's exceptions there, but a `break` or an
  overflow of lifted code still stops the run (the lift makes them exceptions over a kernel
  alone). The devices answer at once: the reference tests of the bus's, the GPU's and the
  CD-ROM's timing fail on it. The MDEC takes a command's data whole before it decodes it.
- PlayStation 2, the whole console: games run below full speed in play. The GS copies nothing back
  to memory, a disc of two layers is not read, and the ROM's start-up code, its PS1 mode and its
  logo program stay original in a rebuilt ROM.
- PlayStation 2, a program from `main`: ps2sdk's start routine stops at its first `mfc0`/`di` (the R5900's rows have no
  coprocessor 0), so a program runs from `main`, as the fixture does. The IOP and its modules,
  and so the pads, SPU2 and files, which go through the SIF; the VIFs and the vector units'
  microprograms; the IPU. The GS's local memory is laid out a row after a row, not in the
  hardware's pages and blocks, which shows where a program reads a buffer in another format
  than it wrote it.
- Nintendo 64: the RSP runs no task (one a program starts ends at once, so sound mixed and
  display lists built on it come to nothing) and the RDP draws nothing: a program that draws
  through `rdpq` shows what it cleared its buffer to. The processor's timer interrupt (`Count`
  against `Compare`) is not raised, the cartridge has no save memory, and the 64DD is absent.
  A program that puts no jump at the general vector takes no interrupt.
- PSP: for a program run without a firmware, the graphics engine runs no display list (`sceGeListEnQueue` stops the run, so `sceGu`
  programs do), the media engine and the files beside the standard output are not there, and a
  callback is never called. A function's arguments past the fourth (`t0` and up) do not reach
  the runtime.
- Dreamcast: no carrier runs an SH-4 program (the decoder is there, the lift is not), so the
  runtime is tested at its registers. The tile accelerator and the renderer, the AICA and its
  processor, the GD-ROM drive and the boot ROM's system calls are not there.
- The Xbox (`xbox` images load and lift) has no runtime: its kernel's exports and the NV2A.
- `ras port bios.bin --out DIR --kernel-c` writes the ROM's own code as C (the kernel
  it keeps in RAM in `kernel.c`, what runs in the ROM in `rom.c`, the shell in `shell.c`, all on
  `kernel.h`) and builds the port on it, with a PDB, over the same devices: the
  registers are `cpu->a0`, the memory `lw`/`sw`, and the functions have the names of the
  kernel's tables. `DIR/build.cmd` compiles only that again after an edit (`build.cmd kernel.c`: only the source named), `DIR/debug.cmd`
  starts LLDB at the exception handler, and in it `p *running()`, `p events()[3]`,
  `p handlers(0)[0]` and `p *system_registers()` show the kernel's state. A second `--kernel-c`
  keeps an edited source as `<name>.old.c`. The C comes from the ROM: keep it out of the
  repository.
- `ras decompile IMAGE --out DIR` writes a PlayStation program (an executable, a disc's or a BIOS ROM)
  as ordinary C for the console's own compiler: functions with parameters, a result and locals.
  What cannot be C (system calls, a jump into its own middle, coprocessor work) stays the
  program's own and `functions.txt` says why. `ras refine` gives that C its structures and names
  and puts it into files by subsystem.
- `ras shadow ORIGINAL REBUILT --functions F --places P` runs a program and the same one with
  functions rebuilt on two machines at once and tells where they part: each call, its arguments,
  its result and its stores. `--bios` and `--disc` run a disc's program over a BIOS. `--ram-each FUNCTION` holds all the RAM against
  the other's each round of the main loop and names what stored a word last; with it
  `--watch ADDRESS` tells every store to a word, and `--call ROUND:FUNCTION:ARGUMENT` calls a function in both.
- `ras export PORT.exe --disc DISC --out DIR` writes a port as a folder that runs by itself: the
  program, `ra_asm_port.dll`, and the disc in `data`: its files as
  files, its sound tracks as WAV files, and `disc.map`, by which every sector is the disc's again
  (`ra-asm-platform`'s `extract`). Every sector is held against the disc's before it is done.
  The program keeps the code its runs find in `cache`, which it makes when it is not there.
  `--source` (a disc, a program or a ROM, repeatable) adds `source`: the C of each and `build.py`,
  which builds it back into the original with PSn00bSDK, and what the PC program is built from;
  and `report.html`, how much of each is C, used and not. Both are of the ROM and the game: keep them
  out of the repository.
- `ras disc DISC --program EXE --out IMAGE.bin` writes a copy of a disc with another executable of
  the same size in the place of the one it boots, with its checksums and error correction.
- A port (`ras port`) is a PlayStation's or a PlayStation 2's: the other consoles run in the
  interpreter alone.
- Threads run nested in the thread that started them: a thread that waits for the one below it
  never wakes.
- A function only an address reaches (a handler, a callback) is found on a PS-X EXE by the
  `nm` symbol list beside it (`<name>.map`), or by the address its code builds; one the analysis
  misses runs on the processor, not lifted. A PlayStation 2 program's run still stops there.
