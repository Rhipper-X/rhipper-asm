# The roadmaps

The work is split into workstreams, and each has a roadmap of its own here, in the Rhipper
Agent's card format. The agent walks one at a time: the one that is live is copied to
`rhipper.md` in the root, with `rhipper.context.md` made of `context.md` here and the
workstream's own `context.md`.

| Roadmap | Ids | What it is |
|---|---|---|
| `playstation` | 1000s | The PlayStation: its devices whole, a disc through the recompiled BIOS, the port at the console's speed |
| `ps2` | 2000s | The PlayStation 2: the rebuilt BIOS, a disc's program to C and back, the machine's gaps |
| `psp` | 3000s | The PSP: each firmware from its C, the VFPU, a program's graphics, the port |
| `n64-dreamcast` | 4000s | The Nintendo 64 and the Dreamcast to C and back, and their machines' gaps |
| `retro` | 5000s | The 8- and 16-bit consoles: the exact round trip, their machines, their assembler |
| `machines` | 6000s | The consoles after these: SuperH, PowerPC, the x86 and 64-bit ones; the embedded targets |
| `toolchain` | 7000s | Our own assembler, linker, packagers, SDKs and back ends, and the Windows runtime on a console |
| `engine` | old ids, 8000s | What every workstream leans on (the lift's and the C's proof), and the parked PE port |

`archive/README.md` says where the old single roadmap's cards went. Accepted cards are pruned
into `rhipper.done.md`.

## Changing the live one

```
.\scripts\roadmap.ps1            # which is live, and whether its copy has changes to save
.\scripts\roadmap.ps1 list       # every roadmap with its cards by state
.\scripts\roadmap.ps1 save       # the root copy back into its folder
.\scripts\roadmap.ps1 use psp    # save, then make another live
```

Stop the walk first (`rc walk --stop`, then wait for its end line), and run `rc check` after:
it must say the roadmap is clean. The root copies are tracked with the folders, so a commit
after `save` records both.

## Rules every roadmap keeps

- A card's acceptance runs that card's own tests. Whole suites run in a milestone's check card,
  which waits on every card of its milestone, and before a push.
- A card a worker cannot finish in one run is split. A card for what the code already does is
  removed, not left defined.
- A card belongs to one roadmap. Work one workstream finds for another becomes a card there,
  in that roadmap's id range.
- A workstream that keeps settings of its own (the PlayStation's suite runs on one worker) has a
  `rhipper.toml` in its folder; the others use the root's.
