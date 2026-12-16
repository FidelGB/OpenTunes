-- Durable scan observations are isolated from the active catalog snapshot.
-- Only a fully successful generation may become active for a library root.
CREATE TABLE library_roots (
    root_key TEXT PRIMARY KEY NOT NULL,
    active_generation_id TEXT REFERENCES scan_generations(id),
    last_attempt_generation_id TEXT NOT NULL REFERENCES scan_generations(id),
    updated_at TEXT NOT NULL
);

CREATE TABLE scan_generation_files (
    generation_id TEXT NOT NULL REFERENCES scan_generations(id) ON DELETE CASCADE,
    relative_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
    modified_at_unix_ms INTEGER,
    title TEXT,
    track_artist TEXT,
    album_artist TEXT,
    album_title TEXT,
    track_number INTEGER CHECK(track_number IS NULL OR track_number > 0),
    disc_number INTEGER CHECK(disc_number IS NULL OR disc_number > 0),
    duration_ms INTEGER CHECK(duration_ms IS NULL OR duration_ms >= 0),
    audio_fingerprint_sha256 TEXT NOT NULL CHECK(length(audio_fingerprint_sha256) = 64),
    PRIMARY KEY(generation_id, relative_path)
);
CREATE INDEX scan_generation_files_fingerprint
    ON scan_generation_files(audio_fingerprint_sha256);

CREATE TABLE scan_generation_issues (
    generation_id TEXT NOT NULL REFERENCES scan_generations(id) ON DELETE CASCADE,
    sequence INTEGER NOT NULL CHECK(sequence >= 0),
    relative_path TEXT NOT NULL,
    message TEXT NOT NULL,
    PRIMARY KEY(generation_id, sequence)
);
