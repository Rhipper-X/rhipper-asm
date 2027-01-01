# The PlayStation 2, from BIOS and disc to source

## Gambits

- g1 ‹gambit› The original is the referee: a rebuilt ROM or disc is right when it does on the machine what the original does, and a fault is found by putting the original's parts back one by one, not by chasing timing. {w5} [active]
    focus: rebuild shadow swap original ROM disc
- g2 ‹gambit› No ROM, no disc and no C made from one is in the repository, and no game is named anywhere: a test that needs one reads its path from `RA_PS2_BIOS` or `RA_PS2_DISC` and skips with a message without it, as it does without the console's compilers in WSL. {w5} [active]
    focus: test fixture ROM disc skip compiler
- g3 ‹gambit› Nothing gets around the console's checks: the ROM's check of a disc, the controller's vouching for a memory card and the logo are done as the original does them, in C or in its own machine code. {w4} [active]
    focus: disc check key card logo packed
- g4 ‹gambit› A card runs its own tests and nothing wider, and no test measures time locally: the whole suites run once in a milestone's check card. {w4} [active]
    focus: test cargo suite timing speed

- 2000 ‹project› The PlayStation 2, from BIOS and disc to source {c5} [in_progress]
    objective: The console's boot ROM and a disc's programs become C and go back: `ras decompile` writes the C of the main processor's programs and of the I/O processor's modules, the console's compilers build it, `ras rebuild` puts it into a copy of the ROM or the disc, and the copy runs on the engine's own machine (`crates/ra-asm-platform/src/ps2`) as the original does. The end is a ROM from C that could be flashed to a console, and a disc's program as C. Today the ROM from C boots with the original's pictures and a disc's program plays from its own C; what is missing is the proof held in tests, the tool that swaps the original in, the programs still left as they were, and the machine's gaps.
    acceptance: The milestone checks are accepted.
  - 2001 ‹milestone› The rebuilt ROM is held to the original {c4} [defined]
      objective: The way to C and back is tested without a ROM on the repository's own fixtures and with one where `RA_PS2_BIOS` names it; one command tells where a rebuilt ROM parts from the original, and one option puts the original's parts back; the menu and the test mode get the room their C needs, and every program of the ROM is either taken or listed with its reason.
      acceptance: Its check card is accepted.
    - 2010 ‹task› A lone program of the main processor goes to C and back {c3} [defined]
        objective: `ras decompile` takes a ROM or a disc (`main.rs`, the arm that calls `ps2_c::decompile`), so nothing in the repository can go the whole way. An ELF of the R5900 linked for its place (the test `of_disc` makes of a disc's files: bytes 16..20 are `2, 0, 8, 0`) becomes one more origin: `ps2_c::decompile` writes it as one program of `Form::Elf` with `programs.txt`, and `ps2_c::rebuild` with that ELF as the original writes the new ELF that `build` made, grown as a disc's is. The new test file runs both over `testdata/ps2/hello.elf` and then runs the result from `main` as `ps2_hello_runs_interpreted` in `crates/ra-asm-lift/tests/interp.rs` does. It needs python and ps2dev's compiler in WSL (`distribution()` finds it) and skips with a message without either.
        acceptance: `cargo test -q -p ras --test ps2_c a_program_comes_back_from_its_c` passes: the rebuilt ELF prints the text of `testdata/ps2/hello.txt` and `c/report.json` says at least one function is from C; without the compiler it prints `skipped` and passes.
        files: apps/ras/src/ps2_c.rs apps/ras/src/main.rs +apps/ras/tests/ps2_c.rs
    - 2011 ‹task› A lone module of the I/O processor goes to C and back {c3} [defined]
        objective: `module.py take` reads modules out of a ROM only. It gets a second form, `take FILE.irx DIR`, which writes that one module as `<name>.irx`, `<name>.a.exe` and `<name>.b.exe` at `BASE` and `BASE + APART` as `take` does for each of a ROM's; `ps2_c::decompile` of a file that `is_module` accepts goes through `modules`, and `ps2_c::rebuild` with the module as the original copies `<name>.new` to `--out`. The test runs it over `testdata/ps2/hello.irx` and needs python and PSn00bSDK's compiler in WSL, skipping with a message without either.
        acceptance: `cargo test -q -p ras --test ps2_c a_module_comes_back_from_its_c` passes: the rebuilt module parses as `ra_asm_pe` parses the original, with the same exports and imports, and `report.json` names at least one function as C; without the compiler it prints `skipped` and passes.
        files: apps/ras/src/ps2_c.rs apps/ras/src/source/module.py +apps/ras/tests/ps2_c.rs
        waits-on: 2010
    - 2012 ‹task› The module builder's linking and its ROM are tested {c2} [defined]
        objective: `module.py` has no test. As `with_builder` does for `ee.py` in `ps2_c.rs`, a helper writes `module.py` to a folder and runs a script against it, skipping without python. Three tests with made-up bytes: `link` puts a function of the C that fits where the old one was and leaves one that wants a symbol the module has not with the reason `it wants <symbol>`; `rom` with a module that is longer than its room below `CLOSE` (0x80000) moves it up to the gap before the last file and the directory it writes reads back with every file's bytes; `rom` with a NAME given takes only that module's `.new`.
        acceptance: `cargo test -q -p ras ps2_c::tests::the_module_builder` passes with three tests, or each prints `skipped, there is no python`.
        files: apps/ras/src/ps2_c.rs apps/ras/src/source/module.py
    - 2013 ‹task› The program builder's reading of the compiler's output is tested {c2} [defined]
        objective: The tests of `ee.py` in `ps2_c.rs` cover what it reads off the original (`names_of`, `Texts`, `keeps_gp`, `called`, `stored`, `relies`, `asks`, `begins`, `givers`, `upper_halves`). What it makes of the compiler's side has none: `frames` and `frame` (a function's frame in the assembly, and what is refused), `own_frame`, `quadwords` and `extended` (a line of C with a 128-bit value), `volatile` and `waits` (device accesses kept access for access), `effects` and `liveness`. One test each through `with_builder`, with a few lines of assembly or C given as text.
        acceptance: `cargo test -q -p ras ps2_c::tests::the_program_builder` passes with at least five tests, or each prints `skipped, there is no python`.
        files: apps/ras/src/ps2_c.rs apps/ras/src/source/ee.py
    - 2014 ‹task› `ras rebuild --only FILE` puts the original's parts back {c2} [defined]
        objective: A fault in a rebuilt ROM or disc is found by leaving the original in for all but a part. `Command::Rebuild` gets `--only FILE`, a line each: `<folder>` (a program of `programs.txt`, all of it from C), `<folder>:<function>` (that function alone), `modules:<NAME>` (that module). What no line names stays the original's bytes. `ee.py build` takes its ONLY file already (`build(folder, grow, only)`), and `module.py rom` its NAMEs; `rebuild_rom` and `rebuild` pass them on, and a line that names nothing in `programs.txt` is an error that says so.
        acceptance: `cargo test -q -p ras ps2_c::tests::only` passes: the lines are read into programs, functions and modules, a program no line names is left out of the build, and an unknown folder is refused by name.
        files: apps/ras/src/ps2_c.rs apps/ras/src/main.rs
    - 2015 ‹task› `ras shadow` of two ROMs tells the first picture where they part {c3} [defined]
        objective: `ras shadow` holds two PlayStation programs against each other call by call; a ROM from C differs from its original in every address and cycle, so for this console the two are held by what they show. With two PlayStation 2 ROMs (`ps2::rom` accepts both) `--functions` and `--places` are not asked for: two `ps2::machine::Machine`s run `--frames` frames each, interpreted, with `--disc` in both trays and `--pad` held in both. A picture that stays the same for 30 frames is a settled one; the run of settled pictures of each is compared in order, whatever frame each came at, and the first that differs is written as two PNG files into `--out` with the text each processor printed since the one before. The exit code is 0 when the runs are the same.
        acceptance: `cargo test -q -p ras ps2::tests::settled` passes: of made-up frames the settled pictures are found, two runs with the same pictures at other frames are the same, and a run with one other picture names its place.
        files: apps/ras/src/ps2.rs apps/ras/src/main.rs apps/ras/src/shadow.rs
    - 2016 ‹task› The ROM from C boots with the original's pictures, in a test {c2} [defined]
        objective: The proof the plan kept by hand becomes a test: with `RA_PS2_BIOS` set to a boot ROM it runs `ras decompile`, `ras rebuild` and the comparison of card 2015 over 1,700 frames with no disc, and fails on the first settled picture that differs. Without the variable, python or either compiler it skips with a message that names what is missing. It is `#[ignore]`d with that reason, as the PlayStation's suite is, so a plain `cargo test` does not run it.
        acceptance: `cargo test -q -p ras --test ps2_c the_rom_from_c_boots_as_the_original -- --ignored` passes: with a ROM the two runs show the same settled pictures, without one it prints `skipped` and passes.
        files: +apps/ras/tests/ps2_c.rs
        waits-on: 2010 2015
    - 2017 ‹task› A file of the ROM takes the ROM's free room {c2} [defined]
        objective: `Ps2Rom::replace` lets a file grow into the blank after it and no further (`a_file_grows_into_the_blank_after_it_and_no_further`), while `module.py rom` already moves the files past 0x80000 up to the one gap before the last file. `Ps2Rom` gets the same in Rust: `free()` gives the bytes of that gap, and `replace` of a file past 0x80000 that is longer than its room moves every file after it up by the difference and writes the directory's sizes anew, failing only when the gap is used up. Files below 0x80000 keep their places.
        acceptance: `cargo test -q -p ra-asm-pe ps2_rom::` passes with two tests more: a file past 0x80000 made longer moves the ones after it and each reads back whole, and one longer than the gap is refused.
        files: crates/ra-asm-pe/src/ps2_rom.rs
    - 2018 ‹task› A packed program of the ROM may be longer than it was {c3} [defined]
        objective: The menu and the test mode are a third C because `build_packed` compiles with no growth (`build(folder, 0, ..)`) and drops functions until the packed bytes fit the old ones' room. With card 2017 the room is the file's own plus `Ps2Rom::free()`: `build_packed` takes the room as an argument, builds with `EE_GROW` so that moved functions go after the program's end, and drops functions only while the packed result is larger than that room; `rebuild_rom` no longer asks that a packed program's file keeps its size. The small program that holds the packed one is told the new lengths where it keeps them, read from its own unpacking code. The kernel and the loader are raw and stay as long as they were.
        acceptance: `cargo test -q -p ras ps2_c::tests::packed` passes: a made-up packed program whose new form is longer is placed when the room given is enough and dropped from when it is not, and the file that comes out expands (`ps2_pack::expand`) to the new program.
        files: apps/ras/src/ps2_c.rs crates/ra-asm-pe/src/ps2_pack.rs
        waits-on: 2017
    - 2019 ‹task› Every program of the ROM is taken or listed with its reason {c2} [defined]
        objective: `of_rom` leaves out without a word what is neither `KERNEL` nor `EELOAD` nor a packed program whose start `layout` can read. It returns for every file of `Kind::Main` either the program or why not, and `decompile` writes those as `kept.txt`, a line each: the name, the size, the reason (its packing is not read, it is start-up code that runs before there is memory for a stack, it is code of another processor). A test builds a ROM of made-up files as the tests of `ps2_rom.rs` do.
        acceptance: `cargo test -q -p ras ps2_c::tests::of_a_rom` passes: of a made-up ROM the raw program and the packed one are taken, and the third is listed with its reason.
        files: apps/ras/src/ps2_c.rs
    - 2020 ‹task› The logo program goes to C and back {c3} [defined]
        objective: The program that shows the logo of a disc is packed another way than the menu is, so `packed` does not find it and it stays the original's. Its form is read from the ROM's own code that unpacks it, and `Form` gets it with both directions, tested on made-up bytes as `ps2_pack.rs` tests its own. The program reads the disc's logo as the original does: what it checks it checks in C too, and a function the C cannot say stays machine code with its reason.
        acceptance: `cargo test -q -p ras ps2_c::tests::the_logo_program` passes: made-up bytes in that form expand and pack to themselves, and `of_rom` takes such a file as a program.
        files: apps/ras/src/ps2_c.rs crates/ra-asm-pe/src/ps2_pack.rs
        waits-on: 2019
    - 2021 ‹task› The PlayStation mode's program goes to C and back {c3} [defined]
        objective: The ROM's program that runs a PlayStation disc is left as it was. `of_rom` takes it in the form it has (raw, packed, or an ELF of its own in the file), with its layout read off its start as `layout` reads a raw program's; what of it builds PlayStation code as it runs stays machine code where the C cannot say it. `kept.txt` of card 2019 loses its line.
        acceptance: `cargo test -q -p ras ps2_c::tests::the_playstation_mode` passes: a made-up file in that program's form is taken by `of_rom` with its base, its code's end and its `$gp`.
        files: apps/ras/src/ps2_c.rs
        waits-on: 2019
    - 2029 ‹task› Milestone check: the rebuilt ROM is held to the original {c3} [defined]
        objective: The cards of this milestone landed on their own tests alone. Run the whole suites once over what they came to. A small regression is fixed here; a larger one becomes a card under the next milestone. Bring the lines of docs/platform.md up to what is true now: `ras shadow` and `ras rebuild --only` for this console, what of the ROM is C, and the line that says the GS's memory is laid out a row after a row for a program from `main` (it is the same `gs::Chip` with `layout.rs` in both).
        acceptance: `cargo test -q` passes, and `cargo test -q -p ras --test ps2_c -- --include-ignored` passes with a ROM at `RA_PS2_BIOS`: the ROM from C shows the original's boot pictures.
        files: docs/platform.md
        waits-on: 2010 2011 2012 2013 2014 2015 2016 2017 2018 2019 2020 2021
  - 2002 ‹milestone› A disc's program runs and goes to C and back {c4} [defined]
      objective: A disc made from its programs' C is tested on a disc the tests make themselves and, where `RA_PS2_DISC` names one, on a real one held to the original; the modules a disc carries go to C as the ROM's do; the functions a played run found reach the C; and the C gets its structures and names.
      acceptance: Its check card is accepted.
    - 2030 ‹task› A disc the tests make goes to C and back {c3} [defined]
        objective: `disc_with` and `of_disc` are run only by hand on real discs. The test file gets a helper that writes a small ISO 9660 image: a volume descriptor at sector 16, a root directory, `SYSTEM.CNF` with a `BOOT2` line, and `testdata/ps2/hello.elf` under the name that line gives. `ras decompile` of it finds the one program, `ras rebuild` writes a new image, and the test reads the program back out with `ra_asm_platform::iso::Iso` and runs it from `main`. A second case gives `disc_with` a program longer than the original's sectors and checks that it went to the end of the disc and the directory and the volume's size say so. The first case needs python and the compiler in WSL and skips without them; the second needs neither.
        acceptance: `cargo test -q -p ras --test ps2_c a_disc` passes with two tests: the program off the rebuilt image prints the text of `testdata/ps2/hello.txt`, and a longer program is found whole at the disc's end.
        files: +apps/ras/tests/ps2_c.rs apps/ras/src/ps2_c.rs
        waits-on: 2010
    - 2031 ‹task› A disc from C shows the original's pictures, in a test {c2} [defined]
        objective: With `RA_PS2_BIOS` and `RA_PS2_DISC` set, the test decompiles the disc, rebuilds it and runs the comparison of card 2015 with the original ROM under both discs, for the frames of `RA_PS2_FRAMES` (2,000 without it) and the buttons of `RA_PS2_PRESS`. Ignored by default and skipping with a message without the files, python or the compiler. The disc's check by the ROM is the ROM's own and is not changed: a copy that the original ROM does not start is reported as that.
        acceptance: `cargo test -q -p ras --test ps2_c a_disc_from_c_plays_as_the_original -- --ignored` passes: with the files the two runs show the same settled pictures, without them it prints `skipped` and passes.
        files: +apps/ras/tests/ps2_c.rs
        waits-on: 2015 2030
    - 2032 ‹task› The modules a disc carries go to C and back {c3} [defined]
        objective: `of_disc` takes the disc's executables only (an ELF of type 2); the I/O processor's modules a disc brings with it are ELF files of the module type and are skipped. `ps2_c::decompile` of a disc takes each file that `module.py`'s `is_module` accepts through `take FILE.irx` of card 2011 into `modules/`, and `rebuild` puts each `<name>.new` into the image with `disc_with`, longer ones at the disc's end. A module the disc holds inside an archive of its own is not looked for.
        acceptance: `cargo test -q -p ras --test ps2_c a_discs_module` passes: a made disc with `testdata/ps2/hello.irx` on it comes back with a module that parses with the same exports; without PSn00bSDK's compiler it prints `skipped` and passes.
        files: apps/ras/src/ps2_c.rs +apps/ras/tests/ps2_c.rs
        waits-on: 2011 2030
    - 2033 ‹task› The functions a played run found reach the C {c2} [defined]
        objective: A function only an address reaches is not in the C unless the analysis finds it. `ras port ROM --with DISC` writes `<name>.entries` into `--out`: every address of the main processor at which `gather` in `ee/whole.rs` made a function, a line each in hexadecimal, the form `ras emit --entries` reads. `ps2_c::decompile` takes the `entries` that `Command::Decompile` already has and `main.rs` drops for this console, and hands the file to each program's `ras emit`.
        acceptance: `cargo test -q -p ra-asm-port ee::whole::tests::entries` passes: the entries of two made-up regions are written sorted and once each; and `cargo test -q -p ras ps2_c::tests::entries` passes: the command `decompile` builds for a program carries `--entries` with the file.
        files: crates/ra-asm-port/src/ee/whole.rs apps/ras/src/ps2.rs apps/ras/src/ps2_c.rs apps/ras/src/main.rs
    - 2034 ‹task› `ras refine` takes the C of a main-processor program {c3} [defined]
        objective: `ras refine` reads a directory with `bios.h` and `functions.txt`, which is what the PlayStation's decompile writes. The C of a PlayStation 2 program is `ras emit`'s (`program.h`, `functions.json`, sources with `RA_ENTER`). `refine::Options` gets the header's name and the list's form from what the directory holds, and the passes of `refine/passes.rs` that do not depend on the PlayStation's kernel (values where they are used, conditions joined, names from a `--known` file) run over it; 128-bit values and the float registers pass through untouched. What `ee.py build` reads must still build: the function heads keep the form `HEAD` matches.
        acceptance: `cargo test -q -p ras refine::tests::an_emitted_program` passes: a small directory in `ras emit`'s form is refined, a name of the known file is used, and every function head still matches the builder's pattern.
        files: apps/ras/src/refine/mod.rs apps/ras/src/refine/passes.rs apps/ras/src/source/ee.py
    - 2049 ‹task› Milestone check: a disc's program runs and goes to C and back {c3} [defined]
        objective: The cards of this milestone landed on their own tests alone. Run the whole suites once over what they came to. A small regression is fixed here; a larger one becomes a card under the next milestone. Bring the lines of docs/platform.md up to what is true now: a disc's modules, the entries of a port's run, `ras refine` for this console.
        acceptance: `cargo test -q` passes, and `cargo test -q -p ras --test ps2_c -- --include-ignored` passes with `RA_PS2_BIOS` and `RA_PS2_DISC` set: the disc from C shows the original's pictures.
        files: docs/platform.md
        waits-on: 2030 2031 2032 2033 2034
  - 2003 ‹milestone› What the machine still lacks {c4} [defined]
      objective: The graphics synthesizer gives pictures back to memory, a disc of two layers is read, a ROM runs without a window on any host, and a program built with an SDK runs from its own start with no ROM: the lifted R5900 has its coprocessor 0, the SIF has something at its other end, and the vector unit draws.
      acceptance: Its check card is accepted.
    - 2050 ‹task› The graphics synthesizer reads a rectangle of its memory out {c3} [defined]
        objective: `Chip::start_transfer` in `gs.rs` does direction 0 (from the host) and 2 (within the memory) and drops direction 1. With `TRXDIR` 1 the rectangle of `BITBLTBUF`'s source at `TRXPOS`'s source corner, `TRXREG` wide and high, is read in the order a transfer from the host fills it, through `layout::row` for its format, and packed as such a transfer's data is (32, 24, 16 bits and the 8- and 4-bit indexed formats). `Chip` keeps the words and hands them out in quadwords (`take_out`), after `settle`ing the pages when the host's graphics processor draws.
        acceptance: `cargo test -q -p ra-asm-platform ps2::gs::tests::a_rectangle_is_read_out` passes: what a transfer from the host wrote comes back word for word in 32, 16 and 8 bits, and a rectangle that starts inside a block comes back right.
        files: crates/ra-asm-platform/src/ps2/gs.rs
    - 2051 ‹task› A picture read out reaches memory over the first vector interface's channel {c2} [defined]
        objective: A program gets the words of card 2050 by turning the bus round (`BUSDIR`, the privileged register at 0x1200_1040) and starting DMA channel 1 towards memory; the interface's status says its FIFO holds data from the synthesizer while words are left. `machine.rs` moves `Chip::take_out`'s quadwords to the channel's address for its count, ends the transfer with its interrupt, and leaves the channel as it was when the bus points the usual way.
        acceptance: `cargo test -q -p ra-asm-platform ps2::machine::tests::a_picture_is_read_back_to_memory` passes: after a transfer to the host the memory at the channel's address holds the rectangle and the channel's interrupt is raised.
        files: crates/ra-asm-platform/src/ps2/machine.rs crates/ra-asm-platform/src/ps2/vif.rs
        waits-on: 2050
    - 2052 ‹task› A disc of two layers is read {c3} [defined]
        objective: `Cdvd::contents` in `cdvd.rs` reports a DVD's one layer, and a sector past the first layer is past the end. A disc whose image is longer than one layer holds and has a second volume descriptor where the second layer starts is one of two layers: `insert` finds where the second starts from the image itself, `contents` and the controller's command that asks for the layers report it as the drive does (written from the drive's public documentation), `sector` reads across the break, and `way` and `time` count a move between the layers.
        acceptance: `cargo test -q -p ra-asm-platform ps2::cdvd::tests::two_layers` passes: a made-up image with a second volume reports two layers and where the second starts, and a read across the break hands over each sector.
        files: crates/ra-asm-platform/src/ps2/cdvd.rs crates/ra-asm-platform/src/disc.rs
    - 2053 ‹task› A ROM runs without a window on any host {c2} [defined]
        objective: `ps2::run` outside Windows stops with `the PlayStation 2's machine runs on Windows only`, because it goes through the port's `ee::whole::run_rom`; the machine itself (`ps2::machine::Machine`) is the same everywhere. With `--frames` or `--headless`, on any host, `ps2::run` drives a `Machine` interpreted: the disc in the tray, the pads of `--pad`, a PNG a frame into `--frame-dir`, and what both processors print on the standard output. A window and compiled code stay Windows'.
        acceptance: `cargo test -q -p ras ps2::tests::a_rom_runs_headless` passes on every host: a made-up ROM whose reset code writes a line to the main processor's serial port and loops prints that line in a run of two frames.
        files: apps/ras/src/ps2.rs
    - 2054 ‹task› The lifted R5900 has its coprocessor 0 {c3} [defined]
        objective: In `mips.rs` the arm `16 if self.vr4300 || self.r3000` gives coprocessor 0 to two processors only, so an SDK's start routine stops a run at its first `mfc0` or `di`. The R5900 gets it: `mfc0` and `mtc0` on a global of its 32 registers, `di` and `ei` (they clear and set the status register's `EIE` bit only when the processor is in kernel mode or `EDI` is set), `eret`, and the `Count` register read as a value that goes up. The cache and TLB instructions stay a trap. The whole machine's interpreter (`ps2/ee.rs`) is not touched.
        acceptance: `cargo test -q -p ra-asm-lift --test r5900 coprocessor_0` passes: a program of `mtc0`, `mfc0`, `di` and `ei` leaves the status register's bits as the manual says, with and without `EDI`.
        files: crates/ra-asm-lift/src/mips.rs crates/ra-asm-lift/src/state.rs crates/ra-asm-lift/tests/r5900.rs
    - 2055 ‹task› The SIF has something at its other end for a lone program {c3} [defined]
        objective: Over the answered kernel `SifSetDma` says a transfer is over and nothing answers, so the C library's start waits for the other processor for ever (`kernel.rs`, the arm of the SIF's calls). A stand-in reads each packet `SifSetDma` sends from memory: the command packets that set up the remote calls are answered as the I/O processor's side answers them, a bind to a server gets a reply, and a call to the file server's write on the standard output prints its bytes on the host and replies with the count. The reply is a packet written into the buffer the program registered, and the SIF's interrupt handler is called as a delivery. Any other server's bind is answered as not there. Written from the public documentation of the protocol, nothing copied from an SDK.
        acceptance: `cargo test -q -p ra-asm-platform ps2::kernel::tests::the_sif` passes with three tests: the start-up packets are answered, a bind to the file server replies, and a write to the standard output prints and replies with its length.
        files: crates/ra-asm-platform/src/ps2/kernel.rs crates/ra-asm-platform/src/ps2/mod.rs
    - 2056 ‹task› The fixture runs from its own start {c2} [defined]
        objective: `ps2_hello_runs_interpreted` sets the entry to `main` because the start routine did not run. With cards 2054 and 2055 a second test runs `testdata/ps2/hello.elf` from the ELF's entry: the start routine sets up its stack and heap through the kernel's calls, the C library starts, `main` prints, and the exit call ends the run with 0. What still stops it is fixed here if it is a call's answer, and named in the check card if it is more.
        acceptance: `cargo test -q -p ra-asm-lift --test interp ps2_hello_runs_from_its_start` passes: the output is the text of `testdata/ps2/hello.txt` and the exit code 0.
        files: crates/ra-asm-lift/tests/interp.rs crates/ra-asm-platform/src/ps2/kernel.rs
        waits-on: 2054 2055
    - 2057 ‹task› A lone program's vector unit draws {c3} [defined]
        objective: On the `Ps2` platform of `ps2/mod.rs` the vector interfaces and the units' memories keep what is written and nothing runs. Its DMA channel 1 feeds `vif.rs` as the whole machine's does: the interface unpacks into the second unit's memories, a program's start runs `vu.rs` interpreted to its end, and what the unit sends out of its first path goes to `gs::Chip` as `gif` packets. The first unit's macro instructions of the main processor stay the lift's.
        acceptance: `cargo test -q -p ra-asm-platform ps2::tests::a_vector_program_draws` passes: a chain on channel 1 that loads a small program and its data and starts it leaves a sprite in the synthesizer's memory.
        files: crates/ra-asm-platform/src/ps2/mod.rs crates/ra-asm-platform/src/ps2/vif.rs crates/ra-asm-platform/src/ps2/vu.rs
    - 2069 ‹task› Milestone check: what the machine still lacks {c3} [defined]
        objective: The cards of this milestone landed on their own tests alone. Run the whole suites once over what they came to. A small regression is fixed here; a larger one becomes a card under a new milestone. Bring the lines of docs/platform.md up to what is true now: under "What is open" the two PlayStation 2 entries lose what these cards did (copies back from the GS, a disc of two layers, the start routine, the vector unit and the SIF for a program run alone) and keep what is left, the speed in play among it.
        acceptance: `cargo test -q` passes, and `cargo test -q -p ra-asm-lift --test interp ps2_hello` passes with both tests: the fixture prints its text from `main` and from its own start.
        files: docs/platform.md
        waits-on: 2050 2051 2052 2053 2054 2055 2056 2057
