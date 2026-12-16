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

The parser returns normalized root-relative paths; it does not check whether a path exists or resolve it to a catalog track. That is a separate import/reconciliation step. A parsed playlist is not yet eligible for mirror application: persistence, catalog resolution, unresolved-entry conflicts, and device-side playlist operations remain unimplemented and require separate validation.

## Library API

The playlist-engine crate exposes parse_playlist(bytes, format, playlist_relative_path). The playlist path itself must be relative to the configured music root. The parser never opens referenced paths or modifies source files.
