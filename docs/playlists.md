# Playlist parsing

OpenTunes parses local .m3u and .m3u8 files as UTF-8. The parser is deliberately read-only and independent of SQLite and the iPhone protocol.

## Current parser contract

- Preserves source order and duplicate entries.
- Parses #EXTINF duration and display title; -1 means unknown duration.
- Resolves relative entries against the playlist's directory within the configured music root.
- Normalizes . and .. components and rejects any entry that escapes the root.
- Rejects absolute paths, Windows/UNC paths, URI schemes, control characters, and HLS #EXT-X-* playlists.
- Ignores ordinary M3U comments and accepts an empty playlist.
- Decodes both formats strictly as UTF-8. It does not guess legacy code pages.

The parser returns normalized root-relative paths; it does not check whether a path exists or resolve it to a catalog track. The server import endpoint persists a successfully parsed snapshot in SQLite and resolves entries only by exact root-scoped catalog path. Unresolved entries are retained with `missing` status. An invalid parse never replaces the last successful snapshot. A playlist with unresolved entries is not eligible for exact mirror application; device-side playlist operations remain unimplemented and require separate validation.

## Library API

The playlist-engine crate exposes parse_playlist(bytes, format, playlist_relative_path). The playlist path itself must be relative to the configured music root. The parser never opens referenced paths or modifies source files.


## Import API

Send `POST /api/playlists/import` with JSON body:

```json
{ "relative_path": "Playlists/Favorites.m3u8" }
```

The path must be relative to `OPENTUNES_MUSIC_DIR`, use only normal path components, and resolve to a file within the configured root (symlinks escaping the root are rejected). The server reads the source file without modifying it, parses it completely, and then atomically replaces that playlist's persisted entries. Existing playlist identity is retained on re-import.

The response reports total, resolved, and missing entry counts. Resolution is exact by root-relative path against the latest reconciled catalog; it does not guess by title or metadata. Duplicate entries and EXTINF title/duration metadata are preserved. The source fingerprint is a stable FNV-1a value used only for change detection, not cryptographic verification.

Invalid files and parse errors return an error without changing the previous successful import. Importing a playlist does not write to an iPhone or make it eligible for mirror application.


## Playlist read API

List persisted imports with their entry-resolution counters:

```http
GET /api/playlists
```

Fetch one playlist and its entries in source order:

```http
GET /api/playlists/{playlist_id}
```

The detail response includes each entry's original source text, position, resolution status, and any M3U EXTINF title/duration. Resolved entries also include catalog track metadata (track ID/title, album title, disc/track number, and catalog duration). Missing entries remain in the response with a null `track_id` and null `track`; the API does not attempt title-based matching.

An unknown playlist ID returns `404` with error code `playlist_not_found`. Both endpoints are read-only and do not contact or modify a connected iPhone.
