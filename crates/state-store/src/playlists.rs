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

/// Public read model for an imported playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistRecord {
    pub id: String,
    pub name: String,
    pub source_relative_path: Option<String>,
    pub source_format: String,
    pub parse_status: String,
    pub updated_at: String,
    pub entry_count: u64,
    pub resolved_count: u64,
    pub missing_count: u64,
}

/// One ordered playlist entry with catalog metadata when it resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistTrackRecord {
    pub position: u64,
    pub track_id: Option<String>,
    pub source_entry: String,
    pub resolution_status: String,
    pub display_title: Option<String>,
    pub duration_seconds: Option<u64>,
    pub track_title: Option<String>,
    pub album_title: Option<String>,
    pub disc_number: Option<u64>,
    pub track_number: Option<u64>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistDetail {
    pub playlist: PlaylistRecord,
    pub entries: Vec<PlaylistTrackRecord>,
}

fn playlist_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlaylistRecord> {
    Ok(PlaylistRecord {
        id: row.get(0)?,
        name: row.get(1)?,
        source_relative_path: row.get(2)?,
        source_format: row.get(3)?,
        parse_status: row.get(4)?,
        updated_at: row.get(5)?,
        entry_count: row.get::<_, i64>(6)?.max(0) as u64,
        resolved_count: row.get::<_, i64>(7)?.max(0) as u64,
        missing_count: row.get::<_, i64>(8)?.max(0) as u64,
    })
}

const PLAYLIST_SELECT: &str = "
    SELECT p.id, p.name, p.source_relative_path, p.source_format,
           p.parse_status, p.updated_at,
           COUNT(pt.position),
           COALESCE(SUM(CASE WHEN pt.resolution_status='resolved' THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN pt.resolution_status='missing' THEN 1 ELSE 0 END), 0)
    FROM playlists p
    LEFT JOIN playlist_tracks pt ON pt.playlist_id = p.id
";

impl StateStore {
    /// List imported playlists with persisted resolution counters.
    pub fn list_playlists(&self) -> Result<Vec<PlaylistRecord>, StoreError> {
        let sql = format!("{PLAYLIST_SELECT} GROUP BY p.id ORDER BY p.name COLLATE NOCASE, p.id");
        let mut statement = self.connection.prepare(&sql)?;
        let rows = statement.query_map([], playlist_from_row)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// Read one playlist and its entries in source order. Missing catalog
    /// entries remain visible and are never guessed from their text metadata.
    pub fn get_playlist(&self, playlist_id: &str) -> Result<Option<PlaylistDetail>, StoreError> {
        let sql = format!("{PLAYLIST_SELECT} WHERE p.id = ?1 GROUP BY p.id");
        let playlist = self
            .connection
            .query_row(&sql, [playlist_id], playlist_from_row)
            .optional()?;
        let Some(playlist) = playlist else {
            return Ok(None);
        };

        let mut statement = self.connection.prepare(
            "SELECT pt.position, pt.track_id, pt.source_entry, pt.resolution_status,
                    pt.display_title, pt.duration_seconds, t.title, a.title,
                    t.disc_number, t.track_number, t.duration_ms
             FROM playlist_tracks pt
             LEFT JOIN tracks t ON t.id = pt.track_id
             LEFT JOIN albums a ON a.id = t.album_id
             WHERE pt.playlist_id = ?1
             ORDER BY pt.position",
        )?;
        let rows = statement.query_map([playlist_id], |row| {
            let duration_seconds: Option<i64> = row.get(5)?;
            let disc_number: Option<i64> = row.get(8)?;
            let track_number: Option<i64> = row.get(9)?;
            let duration_ms: Option<i64> = row.get(10)?;
            Ok(PlaylistTrackRecord {
                position: row.get::<_, i64>(0)?.max(0) as u64,
                track_id: row.get(1)?,
                source_entry: row.get(2)?,
                resolution_status: row.get(3)?,
                display_title: row.get(4)?,
                duration_seconds: duration_seconds.and_then(|value| u64::try_from(value).ok()),
                track_title: row.get(6)?,
                album_title: row.get(7)?,
                disc_number: disc_number.and_then(|value| u64::try_from(value).ok()),
                track_number: track_number.and_then(|value| u64::try_from(value).ok()),
                duration_ms: duration_ms.and_then(|value| u64::try_from(value).ok()),
            })
        })?;
        let entries = rows.collect::<Result<Vec<_>, _>>()?;
        Ok(Some(PlaylistDetail { playlist, entries }))
    }
}

/// Insert catalog-backed entries for a native playlist. Duplicate track IDs
/// are intentional and preserve playlist order.
fn insert_native_playlist_entries(
    tx: &rusqlite::Transaction<'_>,
    playlist_id: &str,
    track_ids: &[String],
) -> Result<(), StoreError> {
    let mut insert = tx.prepare(
        "INSERT INTO playlist_tracks (
            playlist_id, position, track_id, source_entry, resolution_status
         ) VALUES (?1, ?2, ?3, ?4, 'resolved')",
    )?;

    for (position, track_id) in track_ids.iter().enumerate() {
        let available: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM tracks t
                WHERE t.id = ?1 AND t.availability = 'available'
                  AND EXISTS (SELECT 1 FROM track_files tf WHERE tf.track_id = t.id)
             )",
            [track_id],
            |row| row.get(0),
        )?;
        if !available {
            return Err(StoreError::PlaylistTrackNotAvailable {
                track_id: track_id.clone(),
            });
        }
        insert.execute(params![
            playlist_id,
            i64::try_from(position).unwrap_or(i64::MAX),
            track_id,
            format!("catalog:{track_id}")
        ])?;
    }
    Ok(())
}

impl StateStore {
    /// Create an OpenTunes-owned playlist. This does not create or modify an
    /// M3U file; its entries reference existing, available catalog tracks.
    pub fn create_native_playlist(
        &mut self,
        name: &str,
        track_ids: &[String],
        now: &str,
    ) -> Result<PlaylistDetail, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let playlist_id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO playlists (
                id, name, source_relative_path, source_format, managed,
                source_hash, parse_status, parse_error, updated_at
             ) VALUES (?1, ?2, NULL, 'm3u8', 1, NULL, 'valid', NULL, ?3)",
            params![playlist_id, name, now],
        )?;
        insert_native_playlist_entries(&tx, &playlist_id, track_ids)?;
        tx.commit()?;
        self.get_playlist(&playlist_id)?
            .ok_or_else(|| StoreError::PlaylistNotFound { playlist_id })
    }

    /// Update a native playlist's name and/or ordered track list. Imported
    /// file-backed playlists are deliberately immutable through this API.
    pub fn update_native_playlist(
        &mut self,
        playlist_id: &str,
        name: Option<&str>,
        track_ids: Option<&[String]>,
        now: &str,
    ) -> Result<PlaylistDetail, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (source_path, managed): (Option<String>, i64) = tx
            .query_row(
                "SELECT source_relative_path, managed FROM playlists WHERE id = ?1",
                [playlist_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::PlaylistNotFound {
                playlist_id: playlist_id.to_owned(),
            })?;
        if source_path.is_some() || managed != 1 {
            return Err(StoreError::PlaylistReadOnly {
                playlist_id: playlist_id.to_owned(),
            });
        }

        if let Some(name) = name {
            tx.execute(
                "UPDATE playlists SET name = ?2, updated_at = ?3 WHERE id = ?1",
                params![playlist_id, name, now],
            )?;
        } else {
            tx.execute(
                "UPDATE playlists SET updated_at = ?2 WHERE id = ?1",
                params![playlist_id, now],
            )?;
        }

        if let Some(track_ids) = track_ids {
            // Validate and insert within the same transaction. Any invalid
            // track rolls back the attempted replacement in full.
            tx.execute(
                "DELETE FROM playlist_tracks WHERE playlist_id = ?1",
                [playlist_id],
            )?;
            insert_native_playlist_entries(&tx, playlist_id, track_ids)?;
        }
        tx.commit()?;
        self.get_playlist(playlist_id)?
            .ok_or_else(|| StoreError::PlaylistNotFound {
                playlist_id: playlist_id.to_owned(),
            })
    }

    /// Delete only an OpenTunes-owned playlist row and its cascading entries.
    /// Catalog tracks and source media are never deleted.
    pub fn delete_native_playlist(&mut self, playlist_id: &str) -> Result<(), StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (source_path, managed): (Option<String>, i64) = tx
            .query_row(
                "SELECT source_relative_path, managed FROM playlists WHERE id = ?1",
                [playlist_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::PlaylistNotFound {
                playlist_id: playlist_id.to_owned(),
            })?;
        if source_path.is_some() || managed != 1 {
            return Err(StoreError::PlaylistReadOnly {
                playlist_id: playlist_id.to_owned(),
            });
        }
        tx.execute("DELETE FROM playlists WHERE id = ?1", [playlist_id])?;
        tx.commit()?;
        Ok(())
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

    #[test]
    fn playlist_read_models_return_counts_and_ordered_catalog_metadata() {
        let mut store = seeded_store();
        let summary = store
            .import_playlist(
                "/music",
                "Favorites",
                "Playlists/Favorites.m3u8",
                "m3u8",
                "fnv1a64:test",
                &[
                    PlaylistImportEntry {
                        source_entry: "Album/song.flac".into(),
                        relative_path: "Album/song.flac".into(),
                        display_title: Some("EXTINF title".into()),
                        duration_seconds: Some(240),
                    },
                    PlaylistImportEntry {
                        source_entry: "not-found.flac".into(),
                        relative_path: "not-found.flac".into(),
                        display_title: None,
                        duration_seconds: None,
                    },
                    PlaylistImportEntry {
                        source_entry: "Album/song.flac".into(),
                        relative_path: "Album/song.flac".into(),
                        display_title: None,
                        duration_seconds: None,
                    },
                ],
                "5",
            )
            .unwrap();

        let playlists = store.list_playlists().unwrap();
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].id, summary.id);
        assert_eq!(playlists[0].entry_count, 3);
        assert_eq!(playlists[0].resolved_count, 2);
        assert_eq!(playlists[0].missing_count, 1);

        let detail = store.get_playlist(&summary.id).unwrap().unwrap();
        assert_eq!(detail.playlist.name, "Favorites");
        assert_eq!(detail.entries.len(), 3);
        assert_eq!(detail.entries[0].position, 0);
        assert_eq!(detail.entries[0].track_id.as_deref(), Some("track-1"));
        assert_eq!(detail.entries[0].track_title.as_deref(), Some("Song"));
        assert_eq!(
            detail.entries[0].display_title.as_deref(),
            Some("EXTINF title")
        );
        assert_eq!(detail.entries[0].duration_seconds, Some(240));
        assert_eq!(detail.entries[1].resolution_status, "missing");
        assert_eq!(detail.entries[1].track_id, None);
        assert_eq!(detail.entries[2].track_id.as_deref(), Some("track-1"));
    }

    #[test]
    fn get_playlist_returns_none_for_unknown_id() {
        let store = seeded_store();
        assert!(store.get_playlist("does-not-exist").unwrap().is_none());
    }

    #[test]
    fn native_playlist_create_update_and_delete_are_catalog_only() {
        let mut store = seeded_store();
        let created = store
            .create_native_playlist(
                "Road Trip",
                &["track-1".to_owned(), "track-1".to_owned()],
                "10",
            )
            .unwrap();
        assert_eq!(created.playlist.name, "Road Trip");
        assert_eq!(created.playlist.source_relative_path, None);
        assert_eq!(created.entries.len(), 2);
        assert_eq!(created.entries[0].track_id.as_deref(), Some("track-1"));
        assert_eq!(created.entries[1].position, 1);

        let updated = store
            .update_native_playlist(&created.playlist.id, Some("Commute"), Some(&[]), "11")
            .unwrap();
        assert_eq!(updated.playlist.name, "Commute");
        assert!(updated.entries.is_empty());

        store.delete_native_playlist(&created.playlist.id).unwrap();
        assert!(store.get_playlist(&created.playlist.id).unwrap().is_none());
        let track_count: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM tracks WHERE id='track-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let file_count: i64 = store
            .connection
            .query_row(
                "SELECT COUNT(*) FROM track_files WHERE id='file-1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(track_count, 1);
        assert_eq!(file_count, 1);
    }

    #[test]
    fn invalid_native_playlist_update_rolls_back_name_and_entries() {
        let mut store = seeded_store();
        let created = store
            .create_native_playlist("Original", &["track-1".to_owned()], "10")
            .unwrap();
        let result = store.update_native_playlist(
            &created.playlist.id,
            Some("Must not persist"),
            Some(&["missing-track".to_owned()]),
            "11",
        );
        assert!(matches!(
            result,
            Err(StoreError::PlaylistTrackNotAvailable { .. })
        ));
        let after = store.get_playlist(&created.playlist.id).unwrap().unwrap();
        assert_eq!(after.playlist.name, "Original");
        assert_eq!(after.entries.len(), 1);
        assert_eq!(after.entries[0].track_id.as_deref(), Some("track-1"));
    }

    #[test]
    fn imported_playlists_cannot_be_mutated_or_deleted_by_native_api() {
        let mut store = seeded_store();
        let imported = store
            .import_playlist(
                "/music",
                "Imported",
                "Playlists/Imported.m3u8",
                "m3u8",
                "fnv1a64:test",
                &[],
                "10",
            )
            .unwrap();
        assert!(matches!(
            store.update_native_playlist(&imported.id, Some("Changed"), None, "11"),
            Err(StoreError::PlaylistReadOnly { .. })
        ));
        assert!(matches!(
            store.delete_native_playlist(&imported.id),
            Err(StoreError::PlaylistReadOnly { .. })
        ));
        assert!(store.get_playlist(&imported.id).unwrap().is_some());
    }
}
