# OpenTunes

**Self-hosted music library synchronization for the native iPhone Music app.**

OpenTunes is an early-stage, Docker-first project designed to synchronize a Linux-hosted music library with one or more iPhones. It prioritizes safe reconciliation, stable catalog identity, and independent per-device state.

> **Status: early implementation.** Library scanning, durable scan generations, normalized catalog reconciliation, device identity, USB pairing, and the first HTTP API are implemented. End-to-end synchronization is not yet validated on a physical iPhone. Do not use this project to manage a production music library yet.

## Goals

- Pair an iPhone over USB once, then support subsequent synchronization over Wi-Fi.
- Reconcile additions, removals, moves, renames, metadata, and artwork changes.
- Treat **artists, albums, tracks, and playlists** as first-class catalog entities.
- Import `.m3u` and `.m3u8` playlists, preserving order and supporting explicit mirror mode.
- Keep pairing, native identifiers, inventory, history, and recovery state independent per iPhone.
- Run as one asynchronous service; target Docker images for `linux/amd64` and `linux/arm64`.
- Mount source music read-only. Never modify the iPhone's private Music database directly.

## Safety principles

1. An incomplete scan, missing mount, or filesystem error must never be interpreted as mass deletion.
2. Delete only content OpenTunes can prove it manages.
3. Plan changes before applying them; journal operations for recovery.
4. Serialize device write operations; do not run concurrent sync writers.
5. Keep internal UUIDs separate from Apple/device-native persistent IDs.
6. Treat uncertain file identity and invalid playlist references as conflicts, not guesses.

## Architecture

Rust, Tokio, Axum, and SQLite form the service foundation. The design reuses `rustunes` / `music-protocol` behind an OpenTunes-owned adapter rather than reimplementing Apple's device protocol.

- [Architecture](docs/ARCHITECTURE.md)
- [Domain model](docs/DOMAIN_MODEL.md)
- [Upstream integration](docs/UPSTREAM_INTEGRATION.md)
- [Development and validation](docs/DEVELOPMENT.md)
- [Library scanning API](docs/library-scanning.md)

## Development status

| Area | Status |
|---|---|
| Product goals and safety requirements | Documented |
| Domain model | Initial design |
| Rust workspace | Implemented |
| SQLite migrations, scan generations, and normalized catalog reconciliation | Implemented |
| Read-only recursive scanner and metadata fingerprints | Implemented |
| HTTP health, device listing, USB pairing, library status and scan endpoints | Implemented; hardware pairing not validated |
| Catalog entities and full reconciliation | In progress |
| rustunes integration | v0.4.0 pinned; typed adapter and durable coordinator scaffolded |
| End-to-end USB/Wi-Fi sync | Not validated |
| M3U/M3U8 parsing and local import into SQLite | Implemented; device synchronization not implemented |
| Multi-device recovery | Not validated |
| Docker images / ARM64 | Not validated |

## Milestones

1. Validate upstream integration, x86_64/ARM64 builds, and a real iPhone transfer.
2. Complete catalog reconciliation, entity relationships, playlist parsing, and source-change planning.
3. Connect the HTTP API to safe catalog scans and device-specific preflight plans.
4. Implement and validate per-device USB pairing, Wi-Fi discovery, serialized sync, and recovery.
5. Validate M3U/M3U8 playlist create/update/reorder/delete on hardware.
6. Add scheduler, observability, dashboard, and reproducible multi-architecture Docker images.

## Operational caveat

Do not mix OpenTunes with Finder, Apple Devices, or another computer-based sync authority until the behavior of the underlying implementation is understood. Such workflows may overwrite or remove synchronized content. Verified limitations must be documented before a workflow is declared supported.

## Contributing

The project is in early implementation. Focused contributions, design discussions, and reproducible device tests are welcome.

## License

No license has been selected. Until one is added, normal copyright restrictions apply.

## Local server API

Start the service with a persistent data directory and a read-only music mount:

```sh
OPENTUNES_DATA_DIR=./data \
OPENTUNES_MUSIC_DIR=/path/to/music \
cargo run -p opentunes-server
```

It listens on `127.0.0.1:8787` by default.

- `GET /health`: process health.
- `GET /api/devices`: registered devices.
- `POST /api/devices/pair`: pair one explicitly selected USB-connected iPhone; JSON body `{"udid":"<device-udid>"}`.
- `GET /api/library`: configured root and active complete scan generation.
- `POST /api/library/scan`: scan the configured library, extract metadata/fingerprints, persist a scan generation, and reconcile complete generations into artists, albums, tracks, and file observations.
- `POST /api/playlists/import`: import one `.m3u` or `.m3u8` file by its path relative to the configured music root; entries are resolved only against the catalog and unresolved entries remain explicit.

The scanner requires `ffprobe` and `ffmpeg` on `PATH`. A complete scan is promoted and reconciled transactionally. An incomplete scan is retained for diagnostics but never replaces the active generation or changes the normalized catalog. A missing or unavailable root returns an error and cannot create a deletion snapshot.

Keep the data directory persistent: it contains SQLite state and the installation-wide host UUID. Mount source music read-only. Do not expose the API directly to an untrusted network; use an authenticated reverse proxy before changing `OPENTUNES_BIND` to a non-loopback address. USB pairing also requires access to the host usbmuxd socket and approval on the iPhone.
