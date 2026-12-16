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

## Native playlist management API

OpenTunes-native playlists are stored in SQLite and are distinct from file-backed imports. They have no `source_relative_path`. Imported playlists remain read-only through these endpoints so a later re-import cannot silently overwrite user edits.

Create a native playlist with an ordered list of catalog track IDs:

```http
POST /api/playlists
Content-Type: application/json

{ "name": "Road Trip", "track_ids": ["track-id-1", "track-id-2", "track-id-1"] }
```

The `track_ids` array may be omitted or empty. Repeated IDs are preserved as repeated playlist entries. Every supplied track must exist in the catalog, be marked available, and have at least one indexed source file.

Rename a native playlist, replace its ordered entries, or do both:

```http
PATCH /api/playlists/{playlist_id}
Content-Type: application/json

{ "name": "Commute", "track_ids": ["track-id-2", "track-id-1"] }
```

Omit a field to leave it unchanged. An empty `track_ids` array intentionally clears the playlist. Validation and replacement run in one SQLite transaction; if any track is unavailable, the previous name and entries remain unchanged.

Delete a native playlist:

```http
DELETE /api/playlists/{playlist_id}
```

Deletion removes only the playlist row and its cascading entry rows. It never deletes catalog tracks, indexed file records, or source media. Attempting to edit or delete a file-backed import returns `409 playlist_read_only`. Unknown IDs return `404 playlist_not_found`; unavailable track IDs return `422 track_not_available`.

These endpoints only manage the local OpenTunes catalog. They do not write M3U/M3U8 files, alter source music, or synchronize anything to an iPhone. Device-side playlist sync remains a separate, unimplemented workflow.

