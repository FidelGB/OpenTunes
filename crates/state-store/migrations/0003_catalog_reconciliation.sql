-- Root-scoped file ownership and catalog availability for reconciled snapshots.
ALTER TABLE tracks ADD COLUMN availability TEXT NOT NULL DEFAULT 'available'
    CHECK (availability IN ('available', 'missing'));

CREATE TABLE track_files_rebuilt (
    id TEXT PRIMARY KEY NOT NULL,
    track_id TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    root_key TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK(size_bytes >= 0),
    modified_at TEXT,
    content_hash TEXT,
    audio_fingerprint TEXT,
    observed_at TEXT NOT NULL,
    scan_generation_id TEXT NOT NULL REFERENCES scan_generations(id),
    UNIQUE(root_key, relative_path),
    UNIQUE(scan_generation_id, relative_path)
);
INSERT INTO track_files_rebuilt (
    id, track_id, root_key, relative_path, size_bytes, modified_at,
    content_hash, audio_fingerprint, observed_at, scan_generation_id
)
SELECT tf.id, tf.track_id, sg.root_key, tf.relative_path, tf.size_bytes,
       tf.modified_at, tf.content_hash, tf.audio_fingerprint, tf.observed_at,
       tf.scan_generation_id
FROM track_files tf JOIN scan_generations sg ON sg.id = tf.scan_generation_id;
DROP TABLE track_files;
ALTER TABLE track_files_rebuilt RENAME TO track_files;
CREATE INDEX track_files_track ON track_files(track_id);
CREATE INDEX track_files_fingerprint ON track_files(audio_fingerprint);
CREATE INDEX track_files_root_path ON track_files(root_key, relative_path);
