# Development and validation

## Toolchain

OpenTunes targets Rust 1.89 or newer (edition 2024), matching the pinned upstream rustunes release. Check the toolchain before building:

```sh
rustc --version
cargo --version
```

On Ubuntu/Debian, install the native build and device tools:

```sh
sudo apt update
sudo apt install -y build-essential pkg-config ffmpeg usbmuxd libimobiledevice-utils
```

Install/update stable Rust with rustup if the distribution package is older than 1.89.

## First build on x86_64

```sh
git clone https://github.com/FidelGB/OpenTunes.git
cd OpenTunes

cargo check --workspace
umask 077
cargo test -p opentunes-core -p state-store -p rustunes-adapter -p sync-engine
```

The first check resolves and builds the pinned upstream rustunes Git dependency and creates `Cargo.lock`. Commit the generated lockfile so future builds use the same dependency graph.

The tests above are offline with respect to an iPhone: adapter construction must not probe USB or Wi-Fi. No phone transfer is attempted by these tests.

## Native ARM64 validation

Run the same commands natively on the Raspberry Pi 4 (Debian arm64). Do not treat an x86_64 cross-build as proof of runtime support. Record:

- `rustc --version` and `cargo --version`;
- whether `cargo check --workspace` succeeds;
- test results;
- any native dependency or linker failures.

ARM64 remains experimental until the complete dependency graph builds and the device transport is validated on the target host.

## Before a real iPhone test

Do not run a destructive or mirror sync yet. First confirm:

1. USB pairing and device readiness;
2. a successful read-only device check;
3. a dry-run plan against a small test library;
4. one additive transfer with a generated test audio file;
5. read-back verification and interruption recovery.

Use a disposable/test library first. The production music volume should remain mounted read-only by OpenTunes.
