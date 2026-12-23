# Examples

Open source programs to port, each a folder with one file: `example.toml`. It names the program's
source at a pinned commit, the libraries and the free data it needs, how its 32-bit reference
binary is built, and the project `ras` ports it from. Everything else is fetched or built into the
folder, and git ignores it.

| Example | Program | Data |
|---|---|---|
| `chocolate-doom` | Chocolate Doom 3.1.1 | Freedoom, fetched |
| `chocolate-quake` | Chocolate Quake 2.1.0 | LibreQuake, fetched |
| `dhewm3` | dhewm3 1.5.5, a Doom 3 source port | the Doom 3 demo, fetched |

`chocolate-quake` runs without its music (`-nocdaudio`): `ras` has no prototypes yet for the FLAC
and Vorbis calls that play it, and the port crashes in them.

The port of `dhewm3` starts and loads the demo, then crashes with an access violation within a minute.

From the root of the repository:

```powershell
cargo run --release -p ras -- bootstrap examples/chocolate-doom
cargo run --release -p ras -- pipeline --project examples/chocolate-doom/port
```

The first command leaves:

| Folder | What is in it |
|---|---|
| `src`, `libs` | the sources, at their commits |
| `data` | the data |
| `dlls` | the 64-bit libraries the port loads |
| `reference` | the build of the reference |
| `port` | the project: `rhipper.json`, and after the pipeline the translation and its build |

It can be run again at any time: what is there is not done twice, and a `port/rhipper.json` that
exists is kept. `--fetch` stops after the sources and the data. The examples share one vcpkg, in
`examples/.vcpkg`.

It needs Visual Studio's C++ tools, CMake and git, and the pipeline needs LLVM and Ninja;
`check-env.ps1` checks for them. The programs keep their own licences.

To add one, write a folder with an `example.toml`; `ras bootstrap` documents the format in
`apps/ras/src/bootstrap.rs`.
