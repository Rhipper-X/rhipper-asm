---
name: console-fixture
description: Add or rebuild a test program (fixture) for a console or foreign processor in Rhipper Asm, built in WSL and committed beside its source. Use when a card needs a new program under testdata, when a fixture must be rebuilt after its source changed, or when CI fails on the manifest or the scoreboard after a fixture changed.
---

# A fixture for a console

A fixture is a small program of our own: its source, the binary built from it, and the output it
must give, all committed. Tests never build it; they read the committed binary. Nothing from a
commercial program or the user's own ROMs is ever a fixture.

## Build it

The compilers are in WSL Ubuntu 24.04, not on Windows. Never pass a script inline: the quotes
are lost. Write it with the Write tool and run it:

```
wsl -d Ubuntu-24.04 -- bash var/<name>.sh
```

- First line `. /etc/profile.d/consoles.sh`: it puts every SDK on the path. The Xbox 360's
  script sets `export PATH=/usr/bin:/bin:/usr/local/xenon/bin` instead, because that file puts
  another SDK's `as` first.
- The repository is `/mnt/c/Users/tyler/Documents/code/rhipper-asm` there; a worktree is under
  it at the same relative path.
- Where a folder has a `Makefile` or `build.sh` (`testdata/n64`, `testdata/dc`,
  `testdata/src/psx`), use it and change it, so the next build is the same.
- From Git Bash a one-line call needs `MSYS_NO_PATHCONV=1` before `wsl`, and Windows paths as
  `/mnt/c/...`.

Which compiler: PlayStation `mipsel-none-elf-gcc` (`/opt/psn00bsdk`); PlayStation 2
`mips64r5900el-ps2-elf-gcc` (`$PS2DEV`); PSP `psp-gcc` (`$PSPDEV`); Nintendo 64
`/opt/libdragon/bin/mips64-elf-gcc`; Dreamcast `sh-elf-gcc` (`/opt/toolchains/dc`); other
processors `clang --target=...` with `lld`. These are the referee's toolchains: as our own chain
(`ra-asm-as`, `ra-asm-link`, `ra-asm-pack`) takes a console over, its fixtures are built both
ways and a difference between the two builds is a finding.

## What goes in with it

1. The source and the build script or Makefile line.
2. The binary, and for a cartridge the ELF it was made from under the same stem (`draw.z64`,
   `draw.elf`): `ras` names the functions from it.
3. The expected output, from the program's source and the console's documented behaviour, or
   from the engine's run once that is proven against the original. `MANIFEST.toml` says which
   (`evidence`).
4. A row in `testdata/README.md` and the entry in `testdata/MANIFEST.toml`: the hash, the
   command, the tools.
5. For a program under `testdata/bin`, or when a `PENDING.txt` changes: `ras score --write` in
   the same commit, or CI fails on the scoreboard.

## The two CI traps

- **The manifest hashes the committed bytes.** Git stores text with LF; this checkout has CRLF.
  Hash what git has (`git show :path | sha256sum` after `git add`), not the file on disk. The
  local manifest test passes either way; Linux CI does not.
- **A new fixture without the scoreboard** passes locally and fails on CI.

Check with `cargo test -q -p ra-asm-testing --test manifest` and the test that reads the new
fixture. No timing test runs locally.
