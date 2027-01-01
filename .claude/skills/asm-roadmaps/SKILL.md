---
name: asm-roadmaps
description: Work with Rhipper Asm's per-workstream roadmaps: see which is live, switch the agent to another, add or move cards, write a milestone, keep the worker context current. Use before starting or stopping a walk in this repository, when asked to add, split, prune or regenerate cards, when work found in one workstream belongs to another, or when a worker's run shows the context is wrong.
---

# The roadmaps of Rhipper Asm

The single old roadmap was split on 2026-12-31. Each workstream has its own under
`roadmaps/<name>/` and the Rhipper Agent walks one at a time. `roadmaps/README.md` has the table
of them with their id ranges. Load the `rhipper-pair` skill for the walk itself (run, review,
accept, commit); this one is what is particular to this repository.

## Which is live, and changing it

```
.\scripts\roadmap.ps1            # which is live, and whether the root copy has changes to save
.\scripts\roadmap.ps1 list       # every roadmap with its cards by state
.\scripts\roadmap.ps1 save       # the root copy back into its folder
.\scripts\roadmap.ps1 use psp    # save, then make another live
```

- The agent reads `rhipper.md`, `rhipper.context.md` and `rhipper.toml` in the root. `use`
  writes all three: the roadmap, the shared `roadmaps/context.md` followed by the workstream's
  `context.md`, and the workstream's `rhipper.toml` if it keeps one, else `roadmaps/rhipper.toml`.
- Stop the walk first: `rc walk --stop`, then wait for the card's end line. A walk keeps writing
  to `rhipper.md`, and a switch under it loses its cards' states.
- After a switch or any edit: `rc check` must say the roadmap is clean.
- The agent rewrites the live `rhipper.md` as cards move. `save` before a commit so the folder
  and the root agree; both are tracked.
- Edit a roadmap that is not live in its folder. Edit the live one in the root (or with `rc
  add`, `rc edit`), never in its folder: `save` would write over it.
- Another session may be working in the main checkout with its own live roadmap. Check before a
  switch there: `rc pair` for a running card, and the other sessions.

## A card

```
    - 4012 ‹task› A statement of what is true after {c2} [defined]
        objective: What to do and why, with the functions, files and numbers a worker needs.
        acceptance: `cargo test -q -p <crate> <filter>` passes: what the test shows.
        files: crates/x/src/a.rs +crates/x/tests/new.rs
        waits-on: 4010 4011
```

- One line a field. Two spaces of indent a level. `{c1}` to `{c3}` is one run; split anything
  larger. A new file has a leading `+`; every other path must exist or `rc check` faults it.
- The acceptance's backticked command is the check, and it runs that card's own tests only.
- Every milestone ends in a check card that waits on all its cards and runs the whole suites
  once. Nothing else does, but a push.
- Ids stay inside the roadmap's range. A card that moves to another roadmap takes a new id there
  and leaves nothing behind.
- Before writing a card, look at the code: a card for what is already done wastes a run. After a
  milestone's check is accepted, prune its accepted cards into `rhipper.done.md`.

## What belongs where

- A console's machine, its BIOS or firmware and its programs to C and back: that console's
  roadmap.
- The pass every console shares (`real_c.rs`, the lift, the raise, the interpreter, the proof):
  `engine`, unless the change only makes sense for one console.
- The assembler, linker, packagers, the SDK crates, the back ends, the Windows runtime on a
  console, and the lines of `check-env.ps1`: `toolchain`.
- A processor with no console roadmap yet: `machines`.
- The PE port and the workbench are parked in `engine`. Do not walk them without being asked.

## The context workers read

`roadmaps/context.md` is what every worker reads; keep it to what is true for all of them, and
short: a run pays for it on every turn. A fact only one workstream needs goes in that
workstream's `context.md`. When a worker's look-back says it lost turns to something the context
got wrong or left out, fix the file that owns the fact, then `use` the live roadmap again to
write the root copy.

## Standing rules

- No name of a commercial game in a card, a comment, a test or a commit.
- Nothing gets around signing, encryption or copy protection; state it where it bounds a card.
- SDK and toolchain cards are written from public documentation and the engine's behaviour.
- Never touch `../rhipper-agent`; an observation about the agent is a note or a card there,
  through its own session.
