-- OpenTunes initial catalog and synchronization state.
-- Applied transactionally by state-store; source media is never modified.
CREATE TABLE artists (
 id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, sort_name TEXT,
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE artist_aliases (
 artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
 alias TEXT NOT NULL, normalized_alias TEXT NOT NULL,
 PRIMARY KEY (artist_id, normalized_alias)
);
CREATE INDEX artist_aliases_lookup ON artist_aliases(normalized_alias);
CREATE TABLE artist_external_ids (
 artist_id TEXT NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
 namespace TEXT NOT NULL, external_id TEXT NOT NULL,
 PRIMARY KEY (namespace, external_id)
);
CREATE TABLE albums (
 id TEXT PRIMARY KEY NOT NULL, title TEXT NOT NULL, release_date TEXT,
 release_type TEXT, edition TEXT, musicbrainz_release_id TEXT,
 metadata_json TEXT NOT NULL DEFAULT '{}',
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE UNIQUE INDEX albums_musicbrainz_release ON albums(musicbrainz_release_id)
 WHERE musicbrainz_release_id IS NOT NULL;
CREATE TABLE album_artists (
 album_id TEXT NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
 artist_id TEXT NOT NULL REFERENCES artists(id),
 position INTEGER NOT NULL CHECK(position >= 0), credit_name TEXT,
 role TEXT NOT NULL DEFAULT 'primary', PRIMARY KEY(album_id, position)
);
CREATE INDEX album_artists_artist ON album_artists(artist_id);
CREATE TABLE tracks (
 id TEXT PRIMARY KEY NOT NULL, album_id TEXT REFERENCES albums(id) ON DELETE SET NULL,
 title TEXT NOT NULL, disc_number INTEGER CHECK(disc_number IS NULL OR disc_number > 0),
 track_number INTEGER CHECK(track_number IS NULL OR track_number > 0),
 duration_ms INTEGER CHECK(duration_ms IS NULL OR duration_ms >= 0),
 audio_fingerprint TEXT, metadata_hash TEXT, metadata_json TEXT NOT NULL DEFAULT '{}',
 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE INDEX tracks_album ON tracks(album_id);
CREATE INDEX tracks_audio_fingerprint ON tracks(audio_fingerprint);
CREATE TABLE track_artists (
 track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
 artist_id TEXT NOT NULL REFERENCES artists(id),
 position INTEGER NOT NULL CHECK(position >= 0), credit_name TEXT,
 role TEXT NOT NULL DEFAULT 'primary', PRIMARY KEY(track_id, position)
);
CREATE INDEX track_artists_artist ON track_artists(artist_id);
CREATE TABLE scan_generations (
 id TEXT PRIMARY KEY NOT NULL, root_key TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('started','completed','failed','aborted')),
 started_at TEXT NOT NULL, completed_at TEXT, error TEXT,
 CHECK((status='completed' AND completed_at IS NOT NULL AND error IS NULL) OR status!='completed')
);
CREATE INDEX scan_generations_root_status ON scan_generations(root_key,status);
CREATE TABLE track_files (
 id TEXT PRIMARY KEY NOT NULL,
 track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
 relative_path TEXT NOT NULL UNIQUE, size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
 modified_at TEXT, content_hash TEXT, audio_fingerprint TEXT,
 observed_at TEXT NOT NULL,
 scan_generation_id TEXT NOT NULL REFERENCES scan_generations(id),
 UNIQUE(scan_generation_id, relative_path)
);
CREATE INDEX track_files_track ON track_files(track_id);
CREATE INDEX track_files_fingerprint ON track_files(audio_fingerprint);
CREATE TABLE playlists (
 id TEXT PRIMARY KEY NOT NULL, name TEXT NOT NULL, source_relative_path TEXT UNIQUE,
 source_format TEXT NOT NULL CHECK(source_format IN ('m3u','m3u8')),
 managed INTEGER NOT NULL DEFAULT 1 CHECK(managed IN (0,1)),
 source_hash TEXT,
 parse_status TEXT NOT NULL CHECK(parse_status IN ('pending','valid','invalid','missing')),
 parse_error TEXT, updated_at TEXT NOT NULL
);
CREATE TABLE playlist_tracks (
 playlist_id TEXT NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
 position INTEGER NOT NULL CHECK(position >= 0),
 track_id TEXT REFERENCES tracks(id) ON DELETE SET NULL,
 source_entry TEXT NOT NULL,
 resolution_status TEXT NOT NULL CHECK(resolution_status IN ('resolved','missing','ambiguous','invalid')),
 PRIMARY KEY(playlist_id, position)
);
CREATE INDEX playlist_tracks_track ON playlist_tracks(track_id);
CREATE TABLE artworks (
 hash TEXT PRIMARY KEY NOT NULL, media_type TEXT NOT NULL,
 width INTEGER CHECK(width IS NULL OR width > 0),
 height INTEGER CHECK(height IS NULL OR height > 0),
 byte_length INTEGER NOT NULL CHECK(byte_length >= 0),
 storage_key TEXT NOT NULL UNIQUE
);
CREATE TABLE album_artworks (
 album_id TEXT NOT NULL REFERENCES albums(id) ON DELETE CASCADE,
 artwork_hash TEXT NOT NULL REFERENCES artworks(hash),
 role TEXT NOT NULL DEFAULT 'front', PRIMARY KEY(album_id,artwork_hash,role)
);
CREATE TABLE track_artworks (
 track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
 artwork_hash TEXT NOT NULL REFERENCES artworks(hash),
 role TEXT NOT NULL DEFAULT 'primary', PRIMARY KEY(track_id,artwork_hash,role)
);
CREATE TABLE devices (
 id TEXT PRIMARY KEY NOT NULL, display_name TEXT,
 hardware_identifier_hash TEXT NOT NULL UNIQUE,
 pairing_state TEXT NOT NULL CHECK(pairing_state IN ('unknown','paired','unpaired','error')),
 last_seen_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
);
CREATE TABLE device_entity_map (
 device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
 entity_kind TEXT NOT NULL CHECK(entity_kind IN ('artist','album','track','playlist')),
 entity_id TEXT NOT NULL, native_persistent_id TEXT NOT NULL,
 last_confirmed_at TEXT NOT NULL,
 PRIMARY KEY(device_id,entity_kind,entity_id),
 UNIQUE(device_id,entity_kind,native_persistent_id)
);
CREATE TABLE sync_jobs (
 id TEXT PRIMARY KEY NOT NULL, device_id TEXT NOT NULL REFERENCES devices(id),
 catalog_revision TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('queued','planning','running','completed','blocked','failed','cancelled')),
 idempotency_key TEXT NOT NULL UNIQUE,
 created_at TEXT NOT NULL, started_at TEXT, completed_at TEXT, error TEXT
);
CREATE INDEX sync_jobs_device_status ON sync_jobs(device_id,status,created_at);
CREATE TABLE sync_operations (
 id TEXT PRIMARY KEY NOT NULL, job_id TEXT NOT NULL REFERENCES sync_jobs(id) ON DELETE CASCADE,
 sequence INTEGER NOT NULL CHECK(sequence >= 0), operation_kind TEXT NOT NULL,
 entity_kind TEXT, entity_id TEXT,
 destructive INTEGER NOT NULL DEFAULT 0 CHECK(destructive IN (0,1)),
 ownership_evidence TEXT,
 status TEXT NOT NULL CHECK(status IN ('prepared','started','verified','failed','reconciled','skipped')),
 started_at TEXT, completed_at TEXT, error TEXT,
 UNIQUE(job_id,sequence)
);
CREATE INDEX sync_operations_status ON sync_operations(status);
