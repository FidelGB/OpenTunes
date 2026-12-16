//! Reconcile one complete scan generation into the normalized catalog.
use crate::{StateStore, StoreError};
use rusqlite::{OptionalExtension, Transaction, params};
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconciliationSummary {
    pub files_seen: usize,
    pub artists_created: usize,
    pub albums_created: usize,
    pub tracks_created: usize,
    pub tracks_reused: usize,
    pub files_removed: usize,
    pub tracks_marked_missing: usize,
}

#[derive(Debug)]
struct ObservedFile {
    relative_path: String,
    size_bytes: i64,
    modified_at_unix_ms: Option<i64>,
    title: Option<String>,
    track_artist: Option<String>,
    album_artist: Option<String>,
    album_title: Option<String>,
    track_number: Option<i64>,
    disc_number: Option<i64>,
    duration_ms: Option<i64>,
    fingerprint: String,
}

impl StateStore {
    /// Atomically reconcile a completed generation that is still active for root_key.
    /// Incomplete, superseded, or foreign-root generations are rejected.
    /// A complete empty generation is authoritative and removes only this root's file observations.
    pub fn reconcile_active_generation(
        &mut self,
        root_key: &str,
        generation_id: &str,
        observed_at: &str,
    ) -> Result<ReconciliationSummary, StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

        let generation: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT g.status, r.active_generation_id
             FROM scan_generations g JOIN library_roots r ON r.root_key = g.root_key
             WHERE g.id = ?1 AND g.root_key = ?2",
                params![generation_id, root_key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        match generation {
            Some((status, Some(active_id)))
                if status == "completed" && active_id == generation_id => {}
            _ => {
                return Err(StoreError::GenerationNotActive {
                    generation_id: generation_id.to_owned(),
                    root_key: root_key.to_owned(),
                });
            }
        }

        let files = {
            let mut stmt = tx.prepare(
                "SELECT relative_path, size_bytes, modified_at_unix_ms, title,
                        track_artist, album_artist, album_title, track_number,
                        disc_number, duration_ms, audio_fingerprint_sha256
                 FROM scan_generation_files WHERE generation_id = ?1
                 ORDER BY relative_path",
            )?;
            let rows = stmt.query_map([generation_id], |row| {
                Ok(ObservedFile {
                    relative_path: row.get(0)?,
                    size_bytes: row.get(1)?,
                    modified_at_unix_ms: row.get(2)?,
                    title: row.get(3)?,
                    track_artist: row.get(4)?,
                    album_artist: row.get(5)?,
                    album_title: row.get(6)?,
                    track_number: row.get(7)?,
                    disc_number: row.get(8)?,
                    duration_ms: row.get(9)?,
                    fingerprint: row.get(10)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let previous_track_ids = {
            let mut stmt =
                tx.prepare("SELECT DISTINCT track_id FROM track_files WHERE root_key = ?1")?;
            let rows = stmt.query_map([root_key], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let mut summary = ReconciliationSummary {
            files_seen: files.len(),
            ..ReconciliationSummary::default()
        };

        for file in &files {
            let album_artist_id = if let Some(name) = clean_optional(file.album_artist.as_deref()) {
                let (id, created) = find_or_create_artist(&tx, name, observed_at)?;
                if created {
                    summary.artists_created += 1;
                }
                Some(id)
            } else {
                None
            };

            let album_id = if let Some(title) = clean_optional(file.album_title.as_deref()) {
                let (id, created) =
                    find_or_create_album(&tx, title, album_artist_id.as_deref(), observed_at)?;
                if created {
                    summary.albums_created += 1;
                }
                Some(id)
            } else {
                None
            };

            let track_artist_id = if let Some(name) = clean_optional(file.track_artist.as_deref()) {
                let (id, created) = find_or_create_artist(&tx, name, observed_at)?;
                if created {
                    summary.artists_created += 1;
                }
                Some(id)
            } else {
                None
            };

            let same_path: Option<(String, String)> = tx
                .query_row(
                    "SELECT track_id, COALESCE(audio_fingerprint, '')
                 FROM track_files WHERE root_key = ?1 AND relative_path = ?2",
                    params![root_key, file.relative_path],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;

            let track_id = if let Some((id, _)) =
                same_path.filter(|(_, old_hash)| old_hash == &file.fingerprint)
            {
                summary.tracks_reused += 1;
                id
            } else if let Some(id) =
                unique_track_for_fingerprint(&tx, &file.fingerprint, album_id.as_deref())?
            {
                summary.tracks_reused += 1;
                id
            } else {
                summary.tracks_created += 1;
                Uuid::new_v4().to_string()
            };

            let title = clean_optional(file.title.as_deref())
                .map(ToOwned::to_owned)
                .or_else(|| {
                    Path::new(&file.relative_path)
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "Unknown Track".to_owned());

            tx.execute(
                "INSERT INTO tracks (
                    id, album_id, title, disc_number, track_number, duration_ms,
                    audio_fingerprint, metadata_hash, metadata_json, created_at,
                    updated_at, availability
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, '{}', ?8, ?8, 'available')
                 ON CONFLICT(id) DO UPDATE SET
                    album_id=excluded.album_id, title=excluded.title,
                    disc_number=excluded.disc_number, track_number=excluded.track_number,
                    duration_ms=excluded.duration_ms,
                    audio_fingerprint=excluded.audio_fingerprint,
                    updated_at=excluded.updated_at, availability='available'",
                params![
                    track_id,
                    album_id,
                    title,
                    file.disc_number,
                    file.track_number,
                    file.duration_ms,
                    file.fingerprint,
                    observed_at
                ],
            )?;

            tx.execute("DELETE FROM track_artists WHERE track_id = ?1", [&track_id])?;
            if let Some(artist_id) = track_artist_id {
                tx.execute(
                    "INSERT INTO track_artists (track_id, artist_id, position, credit_name, role)
                     VALUES (?1, ?2, 0, ?3, 'primary')",
                    params![track_id, artist_id, file.track_artist],
                )?;
            }

            tx.execute(
                "INSERT INTO track_files (
                    id, track_id, root_key, relative_path, size_bytes, modified_at,
                    content_hash, audio_fingerprint, observed_at, scan_generation_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, ?7, ?8, ?9)
                 ON CONFLICT(root_key, relative_path) DO UPDATE SET
                    track_id=excluded.track_id, size_bytes=excluded.size_bytes,
                    modified_at=excluded.modified_at,
                    audio_fingerprint=excluded.audio_fingerprint,
                    observed_at=excluded.observed_at,
                    scan_generation_id=excluded.scan_generation_id",
                params![
                    Uuid::new_v4().to_string(),
                    track_id,
                    root_key,
                    file.relative_path,
                    file.size_bytes,
                    file.modified_at_unix_ms.map(|value| value.to_string()),
                    file.fingerprint,
                    observed_at,
                    generation_id
                ],
            )?;
        }

        tx.execute(
            "DELETE FROM track_files
             WHERE root_key = ?1 AND NOT EXISTS (
                 SELECT 1 FROM scan_generation_files observed
                 WHERE observed.generation_id = ?2
                   AND observed.relative_path = track_files.relative_path
             )",
            params![root_key, generation_id],
        )?;
        summary.files_removed = usize::try_from(tx.changes()).unwrap_or(0);

        for track_id in previous_track_ids {
            tx.execute(
                "UPDATE tracks SET availability = CASE
                   WHEN EXISTS (SELECT 1 FROM track_files WHERE track_files.track_id = tracks.id)
                   THEN 'available' ELSE 'missing' END
                 WHERE id = ?1 AND availability != CASE
                   WHEN EXISTS (SELECT 1 FROM track_files WHERE track_files.track_id = tracks.id)
                   THEN 'available' ELSE 'missing' END",
                [&track_id],
            )?;
            let missing: bool = tx.query_row(
                "SELECT availability = 'missing' FROM tracks WHERE id = ?1",
                [&track_id],
                |row| row.get(0),
            )?;
            if missing && tx.changes() > 0 {
                summary.tracks_marked_missing += 1;
            }
        }

        tx.commit()?;
        Ok(summary)
    }
}

fn clean_optional(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn normalized(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn find_or_create_artist(
    tx: &Transaction<'_>,
    name: &str,
    now: &str,
) -> Result<(String, bool), StoreError> {
    let wanted = normalized(name);
    {
        let mut stmt = tx.prepare("SELECT id, name FROM artists")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, existing) = row?;
            if normalized(&existing) == wanted {
                return Ok((id, false));
            }
        }
    }
    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO artists (id, name, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
        params![id, name, now],
    )?;
    Ok((id, true))
}

fn find_or_create_album(
    tx: &Transaction<'_>,
    title: &str,
    artist_id: Option<&str>,
    now: &str,
) -> Result<(String, bool), StoreError> {
    let wanted = normalized(title);
    let candidates = {
        let mut stmt = tx.prepare("SELECT id, title FROM albums")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    for (id, existing_title) in candidates {
        if normalized(&existing_title) != wanted {
            continue;
        }
        let credits = {
            let mut stmt = tx.prepare(
                "SELECT artist_id FROM album_artists WHERE album_id = ?1 ORDER BY position",
            )?;
            let rows = stmt.query_map([&id], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let expected: Vec<String> = artist_id.map(str::to_owned).into_iter().collect();
        if credits == expected {
            return Ok((id, false));
        }
    }

    let id = Uuid::new_v4().to_string();
    tx.execute(
        "INSERT INTO albums (id, title, metadata_json, created_at, updated_at)
         VALUES (?1, ?2, '{}', ?3, ?3)",
        params![id, title, now],
    )?;
    if let Some(artist_id) = artist_id {
        let credit_name: String = tx.query_row(
            "SELECT name FROM artists WHERE id = ?1",
            [artist_id],
            |row| row.get(0),
        )?;
        tx.execute(
            "INSERT INTO album_artists (album_id, artist_id, position, credit_name, role)
             VALUES (?1, ?2, 0, ?3, 'primary')",
            params![id, artist_id, credit_name],
        )?;
    }
    Ok((id, true))
}

/// Reuse a track for a moved file only when its exact decoded-audio fingerprint
/// and album identify one unambiguous existing track.
fn unique_track_for_fingerprint(
    tx: &Transaction<'_>,
    fingerprint: &str,
    album_id: Option<&str>,
) -> Result<Option<String>, StoreError> {
    let mut stmt = tx.prepare(
        "SELECT DISTINCT t.id FROM tracks t
         JOIN track_files tf ON tf.track_id = t.id
         WHERE tf.audio_fingerprint = ?1 AND t.album_id IS ?2
         ORDER BY t.id LIMIT 2",
    )?;
    let rows = stmt.query_map(params![fingerprint, album_id], |row| row.get(0))?;
    let found = rows.collect::<Result<Vec<String>, _>>()?;
    Ok((found.len() == 1).then(|| found[0].clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_scanner::{
        AudioMetadata, DiscoveredFile, MetadataScanOutcome, ScanIssue, ScannedAudioFile,
    };
    use std::path::PathBuf;

    fn outcome(root: &str, entries: &[(&str, &str, &str, &str)]) -> MetadataScanOutcome {
        MetadataScanOutcome {
            root: PathBuf::from(root),
            files: entries
                .iter()
                .map(
                    |(path, hash, track_artist, album_artist)| ScannedAudioFile {
                        discovered: DiscoveredFile {
                            relative_path: PathBuf::from(path),
                            size_bytes: 128,
                            modified_at: None,
                        },
                        metadata: AudioMetadata {
                            title: Some("Song".into()),
                            artist: Some((*track_artist).into()),
                            album_artist: Some((*album_artist).into()),
                            album: Some("Record".into()),
                            track_number: Some(1),
                            disc_number: Some(1),
                            duration_ms: Some(42_000),
                            audio_fingerprint_sha256: (*hash).into(),
                        },
                    },
                )
                .collect(),
            issues: vec![],
        }
    }

    fn persist(
        store: &mut StateStore,
        root: &str,
        entries: &[(&str, &str, &str, &str)],
        issues: Vec<ScanIssue>,
        suffix: &str,
    ) -> String {
        let mut scan = outcome(root, entries);
        scan.issues = issues;
        store
            .persist_scan_generation(
                root,
                &format!("start-{suffix}"),
                &format!("end-{suffix}"),
                &scan,
            )
            .unwrap()
    }

    fn count(store: &StateStore, sql: &str) -> i64 {
        store
            .connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    #[test]
    fn stores_track_and_album_artist_as_distinct_credits() {
        let mut store = StateStore::in_memory().unwrap();
        let generation = persist(
            &mut store,
            "/music",
            &[(
                "album/song.flac",
                &"a".repeat(64),
                "Track Artist",
                "Album Artist",
            )],
            vec![],
            "one",
        );
        let result = store
            .reconcile_active_generation("/music", &generation, "observed")
            .unwrap();
        assert_eq!(result.artists_created, 2);
        assert_eq!(result.albums_created, 1);
        assert_eq!(result.tracks_created, 1);
        let track_artist: String = store
            .connection
            .query_row(
                "SELECT a.name FROM track_artists x JOIN artists a ON a.id=x.artist_id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let album_artist: String = store
            .connection
            .query_row(
                "SELECT a.name FROM album_artists x JOIN artists a ON a.id=x.artist_id",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(track_artist, "Track Artist");
        assert_eq!(album_artist, "Album Artist");
    }

    #[test]
    fn incomplete_generation_cannot_reconcile_or_remove_files() {
        let mut store = StateStore::in_memory().unwrap();
        let good = persist(
            &mut store,
            "/music",
            &[("keep.flac", &"a".repeat(64), "Artist", "Artist")],
            vec![],
            "good",
        );
        store
            .reconcile_active_generation("/music", &good, "observed-good")
            .unwrap();
        let failed = persist(
            &mut store,
            "/music",
            &[],
            vec![ScanIssue {
                path: PathBuf::from("unreadable"),
                message: "permission denied".into(),
            }],
            "failed",
        );
        assert!(matches!(
            store.reconcile_active_generation("/music", &failed, "observed-failed"),
            Err(StoreError::GenerationNotActive { .. })
        ));
        assert_eq!(count(&store, "SELECT COUNT(*) FROM track_files"), 1);
        assert_eq!(
            store.active_generation_id("/music").unwrap().as_deref(),
            Some(good.as_str())
        );
    }

    #[test]
    fn complete_snapshot_marks_removed_tracks_missing_but_keeps_identity() {
        let mut store = StateStore::in_memory().unwrap();
        let first = persist(
            &mut store,
            "/music",
            &[
                ("one.flac", &"a".repeat(64), "Artist", "Artist"),
                ("two.flac", &"b".repeat(64), "Artist", "Artist"),
            ],
            vec![],
            "first",
        );
        store
            .reconcile_active_generation("/music", &first, "first-observed")
            .unwrap();
        let second = persist(
            &mut store,
            "/music",
            &[("one.flac", &"a".repeat(64), "Artist", "Artist")],
            vec![],
            "second",
        );
        let result = store
            .reconcile_active_generation("/music", &second, "second-observed")
            .unwrap();
        assert_eq!(count(&store, "SELECT COUNT(*) FROM track_files"), 1);
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM tracks WHERE availability='available'"
            ),
            1
        );
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM tracks WHERE availability='missing'"
            ),
            1
        );
        assert_eq!(result.files_removed, 1);
    }

    #[test]
    fn unique_fingerprint_preserves_identity_after_a_move() {
        let mut store = StateStore::in_memory().unwrap();
        let first = persist(
            &mut store,
            "/music",
            &[("old/name.flac", &"c".repeat(64), "Artist", "Artist")],
            vec![],
            "move-one",
        );
        store
            .reconcile_active_generation("/music", &first, "first-observed")
            .unwrap();
        let before: String = store
            .connection
            .query_row("SELECT id FROM tracks LIMIT 1", [], |row| row.get(0))
            .unwrap();
        let second = persist(
            &mut store,
            "/music",
            &[("new/name.flac", &"c".repeat(64), "Artist", "Artist")],
            vec![],
            "move-two",
        );
        let result = store
            .reconcile_active_generation("/music", &second, "second-observed")
            .unwrap();
        let after: String = store
            .connection
            .query_row("SELECT id FROM tracks LIMIT 1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(before, after);
        assert_eq!(result.tracks_reused, 1);
        assert_eq!(count(&store, "SELECT COUNT(*) FROM track_files"), 1);
    }

    #[test]
    fn same_relative_path_can_exist_in_two_roots() {
        let mut store = StateStore::in_memory().unwrap();
        let first = persist(
            &mut store,
            "/music-a",
            &[("album/song.flac", &"d".repeat(64), "Artist A", "Artist A")],
            vec![],
            "root-a",
        );
        let second = persist(
            &mut store,
            "/music-b",
            &[("album/song.flac", &"e".repeat(64), "Artist B", "Artist B")],
            vec![],
            "root-b",
        );
        store
            .reconcile_active_generation("/music-a", &first, "a")
            .unwrap();
        store
            .reconcile_active_generation("/music-b", &second, "b")
            .unwrap();
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM track_files WHERE relative_path='album/song.flac'"
            ),
            2
        );
    }
}
