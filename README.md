# OpenTunes

**Self-hosted music library synchronization for the native iPhone Music app.**

OpenTunes is an early-stage, Docker-first project designed to synchronize a Linux-hosted music library with one or more iPhones. It prioritizes safe reconciliation, stable catalog identity, and independent per-device state.

> **Status: architecture and bootstrap.** Synchronization is not yet implemented or validated on a physical iPhone. Do not use this project to manage a production music library yet.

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

## Development status

| Area | Status |
|---|---|
| Product goals and safety requirements | Documented |
| Domain model | Initial design |
| Rust workspace | Bootstrap |
| SQLite migrations | Initial schema and transactional migration |
| Scanner and watcher | Not implemented |
| rustunes integration | v0.4.0 pinned; typed adapter scaffolded, build/device test pending |
| USB pairing and Wi-Fi sync | Not validated |
| M3U/M3U8 synchronization | Not implemented |
| Multi-device recovery | Not implemented |
| Docker images / ARM64 | Not validated |

## Milestones

1. Validate upstream integration, x86_64/ARM64 builds, and a real iPhone transfer.
2. Implement catalog scanner, fingerprints, SQLite, watcher, and entity relationships.
3. Implement per-device pairing/state, Wi-Fi discovery, serialized sync, and recovery.
4. Implement M3U/M3U8 parsing and validate playlist create/update/reorder/delete on hardware.
5. Add Axum API, scheduler, observability, and dashboard.
6. Publish reproducible multi-architecture Docker images.

## Operational caveat

Do not mix OpenTunes with Finder, Apple Devices, or another computer-based sync authority until the behavior of the underlying implementation is understood. Such workflows may overwrite or remove synchronized content. Verified limitations must be documented before a workflow is declared supported.

## Contributing

The project is in bootstrap. Focused contributions, design discussions, and reproducible device tests are welcome.

## License

No license has been selected. Until one is added, normal copyright restrictions apply.


## Local server API

The initial server API can be started with:

```sh
OPENTUNES_DATA_DIR=./data cargo run -p opentunes-server
```

It listens on `127.0.0.1:8787` by default. Check `GET /health`, list
registered devices with `GET /api/devices`, and pair one explicitly selected
USB-connected iPhone with `POST /api/devices/pair` and JSON body
`{"udid":"<device-udid>"}`.

Keep the data directory persistent: it contains both the SQLite state and the
installation-wide host UUID. Do not expose the API directly to an untrusted
network; use an authenticated reverse proxy before changing `OPENTUNES_BIND`
to a non-loopback address. USB pairing also requires access to the host
usbmuxd socket and approval on the iPhone.
