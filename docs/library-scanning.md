# Library scanning API

The server accepts a single configured source root through `OPENTUNES_MUSIC_DIR`. It does not accept an arbitrary path in an HTTP request: this keeps callers from asking the service to scan unrelated host directories.

## Configuration

```sh
OPENTUNES_DATA_DIR=/var/lib/opentunes
OPENTUNES_MUSIC_DIR=/music
```

Mount `/music` read-only. The scanner requires `ffprobe` and `ffmpeg` on `PATH` for metadata extraction and decoded-audio fingerprints.

## Read current catalog state

`GET /api/library` returns whether a root is configured, its canonical root key, and the currently active complete generation with its file and issue counts. A configured root that is missing or is not a directory returns `503 music_root_unavailable`.

## Request a scan

`POST /api/library/scan` has no request body. The server:

1. Scans recursively without following symlinks or modifying source files.
2. Extracts metadata and decoded-audio fingerprints off the async executor.
3. Persists observations and diagnostics as one SQLite generation.
4. Promotes the generation only if traversal and every media probe completed successfully.
5. Reconciles a promoted generation into the normalized artists, albums, tracks, and source-file catalog in one transaction.

A successful response includes `generation_id`, `complete`, `file_count`, `issue_count`, diagnostics, `active_generation_id`, and `promoted`.

An incomplete scan is retained with status `failed` for diagnosis. It does not replace the prior active generation and never reaches catalog reconciliation. An unavailable root returns an error before any generation is persisted. An empty but accessible directory is a valid complete snapshot and reconciles to an empty source-file inventory. The response includes a `reconciliation` summary (`files_seen`, entity creation/reuse counts, removed file observations, and tracks marked missing).

## Safety boundary

This endpoint creates source-library scan generations and projects complete generations into the normalized OpenTunes catalog. It does not create or delete iPhone content, does not claim a device-side preflight plan, and does not start synchronization. Device-specific planning must consume an active complete generation and be validated independently before any write endpoint is exposed.
