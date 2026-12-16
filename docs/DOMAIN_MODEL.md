# OpenTunes domain model

**Status:** logical design; not yet an applied database migration.

## First-class entities

Artists, albums, tracks, and playlists are first-class catalog entities. They must not exist only as denormalized strings on tracks.

### Artist roles

A **track artist** is credited on an individual recording. An **album artist** is the artist identity used to group and attribute an album. These are distinct ordered relationships; a compilation may have many track artists and a separate album artist such as “Various Artists”. Never collapse both roles into one `artist_id`.

### Albums and tracks

Albums have stable internal UUIDs. Deluxe editions, remasters, and reissues can be separate releases. MusicBrainz Release IDs and other external IDs enrich identity but are optional.

Tracks have stable internal UUIDs independent of title and path. File moves/renames should preserve identity only when a sufficiently strong fingerprint match exists. Replaced audio must be distinguished from tag-only changes.

### Playlists

Playlists are first-class entities with ordered entries. Track order and duplicate entries are meaningful. Track unresolved entries, source path, encoding, parse status, and last successful import. A playlist with unresolved references is not eligible for exact mirror application.

## Identity

- Internal entity IDs: UUIDs, stable across rescans.
- External IDs: namespaced and optional (for example MusicBrainz).
- Device-native IDs: scoped to a device; never shared across iPhones.
- Source-file identity: path plus observed metadata and content fingerprints; path alone is not identity.
- Artwork: content-addressed by hash and linked to albums and/or tracks.

## Logical tables

| Table | Purpose |
|---|---|
| `artists` | Canonical artist identity |
| `artist_aliases` | Alternate and normalized names |
| `artist_external_ids` | Namespaced external IDs |
| `albums` | Album/release identity |
| `album_artists` | Ordered album-artist credits and roles |
| `tracks` | Track metadata and canonical identity |
| `track_artists` | Ordered track-artist credits and roles |
| `track_files` | Source paths, sizes, fingerprints, scan generation |
| `playlists` | M3U/M3U8 source and import state |
| `playlist_tracks` | Ordered playlist entries |
| `artworks` | Artwork hashes and storage metadata |
| `album_artworks`, `track_artworks` | Artwork associations |
| `devices` | Independent device records |
| `device_entity_map` | Per-device internal-to-native ID mapping |
| `sync_jobs`, `sync_operations` | Durable queue and recovery journal |

## Initial SQLite sketch

This is illustrative, not a migration. Scan generations, jobs, journal operations, and conflict records still need to be added.

```sql
CREATE TABLE artists (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, sort_name TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE artist_aliases (
  artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
  alias TEXT NOT NULL, normalized_alias TEXT NOT NULL,
  PRIMARY KEY (artist_id, normalized_alias)
);
CREATE TABLE artist_external_ids (
  artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
  namespace TEXT NOT NULL, external_id TEXT NOT NULL,
  PRIMARY KEY (namespace, external_id)
);
CREATE TABLE albums (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, release_date TEXT,
  release_type TEXT, edition TEXT, musicbrainz_release_id TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE album_artists (
  album_id TEXT NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
  artist_id TEXT NOT NULL REFERENCES artists(id), position INTEGER NOT NULL,
  credit_name TEXT, role TEXT NOT NULL DEFAULT 'primary',
  PRIMARY KEY (album_id, position)
);
CREATE TABLE tracks (
  id TEXT PRIMARY KEY, album_id TEXT REFERENCES albums(id) ON DELETE SET NULL,
  title TEXT NOT NULL, disc_number INTEGER, track_number INTEGER,
  duration_ms INTEGER, audio_fingerprint TEXT, metadata_hash TEXT,
  created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE track_artists (
  track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
  artist_id TEXT NOT NULL REFERENCES artists(id), position INTEGER NOT NULL,
  credit_name TEXT, role TEXT NOT NULL DEFAULT 'primary',
  PRIMARY KEY (track_id, position)
);
CREATE TABLE track_files (
  id TEXT PRIMARY KEY, track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
  relative_path TEXT NOT NULL UNIQUE, size_bytes INTEGER NOT NULL,
  modified_at TEXT, content_hash TEXT, observed_at TEXT NOT NULL,
  scan_generation TEXT NOT NULL
);
CREATE TABLE playlists (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, source_relative_path TEXT UNIQUE,
  source_format TEXT NOT NULL, managed INTEGER NOT NULL DEFAULT 1,
  source_hash TEXT, parse_status TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE playlist_tracks (
  playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
  position INTEGER NOT NULL, track_id TEXT REFERENCES tracks(id),
  source_entry TEXT NOT NULL, resolution_status TEXT NOT NULL,
  PRIMARY KEY (playlist_id, position)
);
CREATE TABLE artworks (
  hash TEXT PRIMARY KEY, media_type TEXT NOT NULL, width INTEGER, height INTEGER,
  byte_length INTEGER NOT NULL, storage_key TEXT NOT NULL UNIQUE
);
CREATE TABLE album_artworks (
  album_id TEXT NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
  artwork_hash TEXT NOT NULL REFERENCES artworks(hash), role TEXT NOT NULL DEFAULT 'front',
  PRIMARY KEY (album_id, artwork_hash, role)
);
CREATE TABLE track_artworks (
  track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
  artwork_hash TEXT NOT NULL REFERENCES artworks(hash), role TEXT NOT NULL DEFAULT 'primary',
  PRIMARY KEY (track_id, artwork_hash, role)
);
CREATE TABLE devices (
  id TEXT PRIMARY KEY, display_name TEXT,
  hardware_identifier_hash TEXT NOT NULL UNIQUE, pairing_state TEXT NOT NULL,
  last_seen_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE device_entity_map (
  device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
  entity_kind TEXT NOT NULL, entity_id TEXT NOT NULL, native_persistent_id TEXT NOT NULL,
  last_confirmed_at TEXT NOT NULL,
  PRIMARY KEY (device_id, entity_kind, entity_id),
  UNIQUE (device_id, entity_kind, native_persistent_id)
);
```

## Invariants

1. Album-artist and track-artist credits are separate ordered relationships.
2. Playlist order and duplicate references are preserved.
3. Invalid playlist imports are not partially mirrored.
4. Removing an M3U source deletes only a playlist previously registered as managed.
5. Native IDs are unique only within the relevant device and entity kind.
6. Catalog deletion does not imply device deletion without ownership and prior-sync evidence.
7. Changing album-artist credits is a potentially broad regrouping operation and must be explicit in the sync plan.

Future entities such as composers, genres, labels, and collections should be additive; they are not required for the first milestone.
