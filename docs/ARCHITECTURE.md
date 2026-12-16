# OpenTunes architecture

**Status:** initial design; details remain subject to upstream validation and real-device testing.

## Runtime

OpenTunes is one asynchronous Rust process, not a set of microservices. Logical modules:

- `opentunes-core`: domain types, invariants, identifiers, sync plans.
- `library-scanner`: safe traversal, metadata extraction, file identity, reconciliation.
- `playlist-engine`: M3U/M3U8 parsing, validation, ordered mirror plans.
- `state-store`: SQLite schema, migrations, transactions, durable journal.
- `rustunes-adapter`: narrow boundary around `rustunes` and `music-protocol`.
- `device-manager`: pairing, discovery, inventory, per-device state.
- `sync-engine`: planning, serialized execution, checkpoints, recovery.
- `server`: Axum API and health endpoints.

Dependencies should point toward the core. The domain core must not depend on Axum, SQLite, filesystem watchers, or a concrete device library.

## Data flow

1. Verify the configured music root is mounted and readable.
2. Scan into a staging snapshot; do not mutate the active catalog during an incomplete traversal.
3. Promote a completed snapshot and reconcile it transactionally.
4. Convert catalog changes into explicit events.
5. Parse playlists and resolve entries against canonical track identities.
6. Produce a dry-run plan for each device from the catalog and that device's last confirmed state.
7. Queue device mutations in one global serialized writer.
8. Journal each operation and checkpoint; update device inventory only after confirmed success.

Watcher events are hints, not truth. Debounce bursts and run periodic full scans to recover from missed events.

## Device isolation

Every iPhone has independent pairing identity, native persistent IDs, inventory, history, and recovery journal. Never reuse native IDs between devices.

The initial design uses one global write queue because the underlying sync tooling may assume a single writer per host. A disconnected device keeps pending work. OpenTunes cannot promise to wake a sleeping iPhone; work resumes when it becomes reachable.

## Device integration

Reuse `rustunes` and `music-protocol` behind an OpenTunes-owned adapter. Do not couple the product domain to CLI arguments. The adapter must expose typed operations and capability checks.

Playlist protocol messages do not prove that a complete high-level workflow is implemented or reliable on current iOS. Validate create, update, reorder, and delete on real hardware before claiming support.

USB pairing is expected to use host services such as `usbmuxd`. Prefer access to the host Unix socket, with pairing records treated as sensitive state. Discover and document actual socket and lockdown paths for supported distributions rather than hard-coding assumptions. Bonjour/mDNS may require host networking on Linux.

## Storage

SQLite is the durable source for canonical entities, source observations, device mappings, jobs, and operation journals. Use migrations from the beginning and transactions for reconciliation. Keep source media read-only. Store artwork content-addressed and keep secrets out of logs.

## Safe scanning

A scan has explicit started, completed, failed, or aborted states. Only a completed scan of a verified root can establish that an observed path is absent. Missing mounts, permission errors, and interrupted traversal must never create deletion events.

Use staging snapshots. Infer moves only from strong fingerprints; surface ambiguous matches as conflicts. A title or path alone is not a stable identity.

## Planning and recovery

Planning is separate from execution. A plan records target device, catalog revision, inserts/updates/removals, ownership evidence for destructive operations, conflicts, capabilities, and an idempotency key.

Journal before mutation and record outcome afterward. On restart, reconcile incomplete operations against device state before retrying. Never blindly replay a non-idempotent operation.

## Deployment

Target Docker-first deployment with read-only `/music`, persistent `/data`, optional host usbmuxd access, and `linux/amd64` plus `linux/arm64` images. ARM64 is a release criterion, not an assumption: build and run natively on ARM64 before declaring support.

## Validation gates

Unit tests cover domain invariants, scanning, and playlist parsing. Integration tests cover SQLite and reconciliation. Adapter contract tests pin upstream versions. Real-device tests cover pairing, transfer, metadata, artwork, playlists, and recovery. A dashboard is deferred until the core catalog and one-device path work.
