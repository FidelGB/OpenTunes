-- Preserve EXTINF metadata for each imported playlist entry.
ALTER TABLE playlist_tracks ADD COLUMN display_title TEXT;
ALTER TABLE playlist_tracks ADD COLUMN duration_seconds INTEGER
    CHECK (duration_seconds IS NULL OR duration_seconds >= 0);
