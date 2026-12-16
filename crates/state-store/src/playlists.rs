//! Durable import of parsed local playlists.
use crate::{StateStore, StoreError};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

/// One safely parsed source entry before catalog resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistImportEntry {
    pub source_entry: String,
    pub relative_path: String,
    pub display_title: Option<String>,
    pub duration_seconds: Option<u64>,
}

/// Result of atomically replacing one playlist's imported snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistImportSummary {
    pub id: String,
    pub name: String,
    pub source_relative_path: String,
    pub entry_count: usize,
    pub resolved_count: usize,
    pub missing_count: usize,
}

impl StateStore {
    /// Persist a fully parsed playlist and resolve entries only by exact,
    /// root-scoped source path. Order and duplicate entries are retained.
    /// Parsing must succeed before this method is called.
    pub fn import_playlist(
        &mut self,
        root_key: &str,
        name: &str,
        source_relative_path: &str,
        source_format: &str,
        source_hash: &str,
        entries: &[PlaylistImportEntry],
        updated_at: &str,
    ) -> Result<PlaylistImportSummary, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing_id: Option<String> = tx
            .query_row(
                "SELECT id FROM playlists WHERE source_relative_path = ?1",
                [source_relative_path],
                |row| row.get(0),
            )
            .optional()?;
        let playlist_id = existing_id.unwrap_or_else(|| Uuid::new_v4().to_string());

        tx.execute(
            "INSERT INTO playlists (
                id, name, source_relative_path, source_format, managed,
                source_hash, parse_status, parse_error, updated_at
             ) VALUES (?1, ?2, ?3, ?4, 1, ?5, 'valid', NULL, ?6)
             ON CONFLICT(source_relative_path) DO UPDATE SET
                name=excluded.name,
                source_format=excluded.source_format,
                managed=1,
                source_hash=excluded.source_hash,
                parse_status='valid',
                parse_error=NULL,
                updated_at=excluded.updated_at",
            params![
                playlist_id,
                name,
                source_relative_path,
                source_format,
                source_hash,
                updated_at
            ],
        )?;

        let persisted_id: String = tx.query_row(
            "SELECT id FROM playlists WHERE source_relative_path = ?1",
            [source_relative_path],
            |row| row.get(0),
        )?;

        tx.execute(
            "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
            [&persisted_id],
        )?;

        let mut resolved_count = 0usize;
        let mut insert_entry = tx.prepare(
            "INSERT INTO playlist_tracks (
                playlist_id, position, track_id, source_entry,
                resolution_status, display_title, duration_seconds
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;

        for (position, entry) in entries.iter().enumerate() {
            let track_id: Option<String> = tx
                .query_row(
                    "SELECT track_id FROM track_files
                     WHERE root_key = ?1 AND relative_path = ?2",
                    params![root_key, entry.relative_path],
                    |row| row.get(0),
                )
                .optional()?;

            let resolution_status = if track_id.is_some() {
                resolved_count += 1;
                "resolved"
            } else {
                "missing"
            };

            insert_entry.execute(params![
                persisted_id,
                i64::try_from(position).unwrap_or(i64::MAX),
                track_id,
                entry.source_entry,
                resolution_status,
                entry.display_title,
                entry
                    .duration_seconds
                    .and_then(|value| i64::try_from(value).ok())
            ])?;
        }
        drop(insert_entry);
        tx.commit()?;

        Ok(PlaylistImportSummary {
            id: persisted_id,
            name: name.to_owned(),
            source_relative_path: source_relative_path.to_owned(),
            entry_count: entries.len(),
            resolved_count,
            missing_count: entries.len().saturating_sub(resolved_count),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seeded_store() -> StateStore {
        let store = StateStore::in_memory().unwrap();
        store
            .connection
            .execute(
                "INSERT INTO scan_generations (id, root_key, status, started_at, completed_at)
             VALUES ('generation-1', '/music', 'completed', '1', '2')",
                [],
            )
            .unwrap();
        store
            .connection
            .execute(
                "INSERT INTO tracks (id, title, created_at, updated_at)
             VALUES ('track-1', 'Song', '1', '1')",
                [],
            )
            .unwrap();
        store
            .connection
            .execute(
                "INSERT INTO track_files (
                id, track_id, root_key, relative_path, size_bytes,
                observed_at, scan_generation_id
             ) VALUES ('file-1', 'track-1', '/music', 'Album/song.flac', 100, '2', 'generation-1')",
                [],
            )
            .unwrap();
        store
    }

    #[test]
    fn import_preserves_order_duplicates_metadata_and_missing_entries() {
        let mut store = seeded_store();
        let entries = vec![
            PlaylistImportEntry {
                source_entry: "Album/song.flac".into(),
                relative_path: "Album/song.flac".into(),
                display_title: Some("First title".into()),
                duration_seconds: Some(123),
            },
            PlaylistImportEntry {
                source_entry: "not-indexed.flac".into(),
                relative_path: "not-indexed.flac".into(),
                display_title: None,
                duration_seconds: None,
            },
            PlaylistImportEntry {
                source_entry: "Album/song.flac".into(),
                relative_path: "Album/song.flac".into(),
                display_title: Some("Duplicate".into()),
                duration_seconds: None,
            },
        ];

        let summary = store
            .import_playlist(
                "/music",
                "Favorites",
                "Favorites.m3u",
                "m3u",
                "fnv1a64:1234",
                &entries,
                "3",
            )
            .unwrap();

        assert_eq!(summary.entry_count, 3);
        assert_eq!(summary.resolved_count, 2);
        assert_eq!(summary.missing_count, 1);
        let rows: Vec<(i64, Option<String>, String, Option<String>, Option<i64>)> =
            {
                let mut statement = store.connection.prepare(
                "SELECT position, track_id, resolution_status, display_title, duration_seconds
                 FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position",
            ).unwrap();
                statement
                    .query_map([summary.id.as_str()], |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                        ))
                    })
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap()
            };
        assert_eq!(
            rows,
            vec![
                (
                    0,
                    Some("track-1".into()),
                    "resolved".into(),
                    Some("First title".into()),
                    Some(123)
                ),
                (1, None, "missing".into(), None, None),
                (
                    2,
                    Some("track-1".into()),
                    "resolved".into(),
                    Some("Duplicate".into()),
                    None
                ),
            ]
        );
    }

    #[test]
    fn reimport_reuses_playlist_identity_and_replaces_snapshot_atomically() {
        let mut store = seeded_store();
        let first = store
            .import_playlist(
                "/music",
                "Favorites",
                "Favorites.m3u",
                "m3u",
                "hash-1",
                &[PlaylistImportEntry {
                    source_entry: "Album/song.flac".into(),
                    relative_path: "Album/song.flac".into(),
                    display_title: None,
                    duration_seconds: None,
                }],
                "3",
            )
            .unwrap();
        let second = store
            .import_playlist(
                "/music",
                "Favorites Updated",
                "Favorites.m3u",
                "m3u",
                "hash-2",
                &[],
                "4",
            )
            .unwrap();

        assert_eq!(first.id, second.id);
        assert_eq!(second.entry_count, 0);
        let count: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM playlist_tracks WHERE playlist_id = ?1",
                [first.id.as_str()],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(count, 0);
    }
}
