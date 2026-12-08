# LEGO Star Wars 1 (GameCube) autosplitter

Two supported autosplitters for LEGO Star Wars: The Video Game on GameCube under Dolphin, kept in sync:

- `dolphin.asl` — the original LiveSplit ASL script, for desktop LiveSplit.
- `src/lib.rs` — the LiveSplit One port (WebAssembly), for the OBS LiveSplit One plugin on Linux.

Both read the same memory addresses and make the same split decisions, so a run splits identically either way. Split
logic changes go into both.

## Install

Open the [GitHub releases page](https://github.com/ellierocks767/autosplitters/releases) and choose the newest
`lsw1-v*` release. Under **Assets**, download the file for your LiveSplit version.

- **Desktop LiveSplit** uses `dolphin.asl`. Add it as a Scriptable Auto Splitter. It reads memory through LiveSplit directly
  and supports the bundled Podrace emulators on Windows.
- **LiveSplit One and the OBS plugin** use `lsw1_wasm.wasm`. Load it in the custom autosplitter setting. You can also
  [build it from source](#build).

## Settings

| Setting | Default | Meaning |
| --- | --- | --- |
| Start on New Game | on | Start the timer on the frame A is pressed on New Game on the title menu, as runners time it (not on loading a save or returning to the Diner). Works with Nocuts Noships, which clears the game's own new-game flag |
| End on Darth Maul Outro (Any%) | on | Final split when the end scene starts in Maul's last room (entered by `door_8`) |
| Split on every room (Any%) | off | Split on each room of the Any% route, once per level visit. Laid out for Any% only: other routes and categories, or going back a room, can split at the wrong time. Doors only count in their own level; rooms reached by several doors or wrong warps (Chancellor rooms 3–7, Ruin room 3, Maul room 4) and Vader's doorless rooms split when the room loads. Podrace splits on laps 2 and 3 |
| End on Darth Vader Outro (All Minikits) | off | Final split when the end scene starts in Vader's fight room (entered by `door_fight`) |
| End on A New Hope Outro (100% NSR) | off | Final split when the end scene starts in A New Hope's last room (entered by `door_from_room2`) |
| NG+: reset on New Game instead of the title screen | off | For NG+, which quits to the title screen mid-run: don't reset there; choosing New Game resets and starts the next run at once (also after a finished run in the wasm; desktop LiveSplit needs a manual reset after a finished run) |
| Split on Ruin wrong warps (NG+: to the Episode I and II Endings) | off | For NG+: splits when the door goes from `door_to_archive` straight to nothing, which only the Ruin wrong warps to the Episode I and II endings do. The warp that ends the run is the final split (timing ends when movement is taken away) |

### How it splits

Every rule comes from the game's code (the [lsw1 decomp](https://github.com/ellierocks767/lsw1-decomp)), and works
the same in stock Dolphin and Podrace, with or without Nocuts Noships.

- **Chapters** split when their last level ends: the moment the game asks for the chapter's status screen, or the
  outro level that leads to it. That is once per chapter visit, in Story and Free Play.
- **Nocuts Noships** (3.5 and later) skips Story's status screens and vehicle chapters without loading them. The
  splitter spots its hook and splits for each chapter it completes, including the podrace after Escape, Gunship
  Cavalry after Jedi Battle and Battle over Coruscant from the Diner's Episode III door.
- **Final splits** (the three End options) come when a cutscene with its own music starts in the final boss room,
  read from the game's cutscene system. Nocuts Noships still starts that scene, for a frame. If that split is missed,
  the chapter's split ends the run when its level ends.
- **Resets** come when the title screen is requested, unless NG+ is on.

Until 2026 the splitter watched a sound-set byte that only rose when a status screen loaded, and a music stream byte
for the final splits. Nocuts Noships never loads those screens and cuts scene music, so neither worked with it.

## Build

Requires Rust with the `wasm32-unknown-unknown` target:

```
rustup target add wasm32-unknown-unknown
cargo build --release -p lsw1_wasm
```

From the repo root, the output is `target/wasm32-unknown-unknown/release/lsw1_wasm.wasm`.

## Linux: allow OBS to read Dolphin's memory

The splitter reads Dolphin's emulated RAM from another process. With the default `kernel.yama.ptrace_scope=1`, only a process's ancestors can do that, so the splitter will sit waiting to attach, with no error, while the settings still show.

The plugin is a shared library loaded into OBS, so the permission has to go on the OBS binary. Capabilities on the plugin `.so` do nothing.

Option 1: give OBS the capability (narrowest):

```
sudo setcap cap_sys_ptrace=ep /usr/bin/obs
```

Restart OBS afterwards. A package update to `obs-studio` removes the capability, so run the command again after updating. To undo it:

```
sudo setcap -r /usr/bin/obs
```

Option 2: relax ptrace for all your processes. This is system-wide and weaker security-wise:

```
sudo sysctl kernel.yama.ptrace_scope=0
```

This lasts until reboot. To keep it, put `kernel.yama.ptrace_scope = 0` in a file under `/etc/sysctl.d/`.

These steps assume a native OBS install. A Flatpak sandbox needs a different approach.

## How it finds the game

The WebAssembly autosplitter checks stock Dolphin and the bundled Podrace emulators (`podrace-emu` and
`podrace-dolphin`, with `.exe` on Windows). It attaches when it finds a 32 MiB read/write mapping whose bytes at
offset 0x1C hold the GameCube magic `0xC2339F3D`. Game addresses are offsets into that mapping, minus `0x80000000`.

## Status

Attaching, auto start and the first split are confirmed working. The chapter, Nocuts Noships and final split rules
are checked against the decomp and unit tests, and need a live run to confirm. Reset and room splits are untested.
