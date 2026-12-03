# autosplitters

## Commands

Build the wasm modules with `cargo build --release --locked --workspace`. Check formatting with `cargo fmt --all --check`.
Run the LSW1 parity test on the host with `cargo test --locked --target x86_64-unknown-linux-gnu -p lsw1_wasm rooms_match_dolphin_asl`.
The splitter entry points are `lsw1/src/lib.rs`, `lsw1-pc/src/lib.rs` and `sadx/src/lib.rs`. See [development](docs/development.md#commands-what-ci-runs-from-the-repo-root) for both Clippy targets.

Cargo workspace of WebAssembly autosplitters for LiveSplit One in OBS on Linux.

## Domain safeguards

- Keep lsw1's supported ASL and Rust split logic in sync; update parity expectations
  deliberately and document intentional differences.
- GameCube memory is big-endian: read through `FromEndian`.
- On Linux, attaching needs ptrace permission on OBS; see the
  [lsw1 setup](lsw1/README.md#linux-allow-obs-to-read-dolphins-memory) for “Waiting to attach”.
- Live split validation needs Dolphin, the game and OBS; ask the user to test live.
- sadx imports WASI `clock_time_get` directly: asr's `Instant` exists only on WASI,
  while this workspace targets `wasm32-unknown-unknown`. LiveSplit One links WASI
  for modules importing it.

## Checks

Run the [CI commands](docs/development.md#commands-what-ci-runs-from-the-repo-root)
from the repo root.

`.cargo/config.toml` defaults to wasm; tests require the explicit
`--target x86_64-unknown-linux-gnu`. The no_std libraries only link for wasm, so
host clippy needs `--tests`.
