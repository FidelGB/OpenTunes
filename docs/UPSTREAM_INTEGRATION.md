# Upstream rustunes integration

## Pinned dependency

OpenTunes integrates the typed Rust library from [fbiba/rustunes](https://github.com/fbiba/rustunes), pinned to release commit:

- Release: `v0.4.0`
- Commit: `1cfb4db3e598515e43d101891d53c71943461d89`
- Upstream package: `rustunes = 0.4.0`
- Required Rust version: 1.89+
- Upstream license: MIT

The dependency is pinned by Git revision in `crates/rustunes-adapter/Cargo.toml`. Do not use an unpinned branch or silently update the revision. Review upstream release notes, API changes, license and device tests before changing it.

The upstream repository is MIT-licensed; this does not select a license for OpenTunes. OpenTunes remains unlicensed until its maintainers choose one.

## Why the Rust API

The upstream package exposes a library module, `rustunes::engine`, independently of its CLI. The adapter uses:

- `DeviceConfig` for explicit USB/Wi-Fi device configuration;
- `Engine` and `Engine::sync` for the verified sync workflow;
- typed `SyncRequest` / `SyncResult` structures;
- upstream cancellation and per-device process locking.

OpenTunes must not parse CLI output or spawn a rustunes subprocess for the core sync path. The CLI remains useful for manual diagnostics and comparison during development.

## Responsibility boundary

**Upstream rustunes owns:** Apple Music protocol sessions, USB/Wi-Fi transport, native catalogue handling, track transfer, metadata/artwork verification, its journal, and recovery semantics.

**OpenTunes owns:** canonical artists/albums/tracks/playlists, source scanning, M3U/M3U8 interpretation, per-device catalog mappings, job scheduling, global write serialization, product-level ownership policy, API, and deployment.

The adapter intentionally exposes the upstream typed sync request rather than duplicating low-level protocol logic. A later version may introduce a narrower OpenTunes request type after the required fields and policy are stable.

## Device transport and Linux deployment

The inspected v0.4.0 source defines Linux pairing records at `/var/lib/lockdown`. For a containerized Wi-Fi workflow, that directory must be made available read-only or with the minimum required access, and its contents must be protected as private keys. Do not copy pairing records into logs, images, or the music volume.

The USB transport uses `usbmuxd`; the adapter accepts an explicit Unix socket path. The actual host socket path must be discovered on the target distribution. Do not assume that every Linux host uses the same path.

Wi-Fi discovery uses Bonjour/mDNS and the phone's pairing record. On Linux, host networking may be required for discovery. A sleeping or unreachable phone cannot be guaranteed to wake successfully; queued OpenTunes work remains pending.

## Locking and concurrency

The upstream device configuration supports a per-device process lock. OpenTunes configures that lock directory as an additional safeguard against two OpenTunes/rustunes processes writing to the same phone.

OpenTunes also holds a process-wide async mutex for the complete sync workflow. This is intentionally stricter than per-device locking: no two phone write workflows run concurrently in the initial product, even when two iPhones are connected.

## State and recovery

Every sync request must provide private persistent paths for upstream state, snapshot, and journal according to the v0.4.0 request contract. These paths must be per-device where the upstream layout requires it. OpenTunes must not delete or rewrite upstream journal data behind the adapter.

After cancellation, disconnection, or process restart, reconcile the upstream journal/device state before allowing a new write. Do not blindly replay an interrupted operation.

## Platform validation

Upstream documents Linux x86_64 as tested. ARM64 is not claimed as supported by upstream. OpenTunes must separately validate:

1. native dependency build on ARM64;
2. usbmuxd and libimobiledevice/idevice transport behavior;
3. SQLite bundled build and FFmpeg availability;
4. real iPhone pairing and transfer over USB;
5. real Wi-Fi discovery, reconnect, and interrupted-transfer recovery.

Until these pass, Raspberry Pi 4 / Debian ARM64 remains experimental.

## Playlist capability

Do not infer full playlist support from low-level protocol types or the existence of protocol operations. OpenTunes must test create, rename, reorder, update, and delete on a physical iPhone with the target iOS version, including behavior when iCloud Music Library is enabled. Upstream track synchronization remains the first integration milestone.
