//! SQLite-backed durable state. Migrations are applied transactionally.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{path::Path, time::UNIX_EPOCH};
use thiserror::Error;
use uuid::Uuid;

use library_scanner::MetadataScanOutcome;

pub const SCHEMA_VERSION: u32 = 3;
const INITIAL_MIGRATION: &str = include_str!("../migrations/0001_initial.sql");
const SCAN_GENERATIONS_MIGRATION: &str =
    include_str!("../migrations/0002_transactional_scan_generations.sql");
const CATALOG_RECONCILIATION_MIGRATION: &str =
    include_str!("../migrations/0003_catalog_reconciliation.sql");

mod reconcile;
pub use reconcile::ReconciliationSummary;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("database schema version {found} is newer than supported version {supported}")]
    NewerSchema { found: u32, supported: u32 },
    #[error(
        "scan generation {generation_id} is not the completed active generation for root {root_key}"
    )]
    GenerationNotActive {
        generation_id: String,
        root_key: String,
    },
}

pub struct StateStore {
    connection: Connection,
}

impl StateStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let mut connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
        )?;
        Self::configure(&connection, true)?;
        Self::migrate(&mut connection)?;
        Ok(Self { connection })
    }

    pub fn in_memory() -> Result<Self, StoreError> {
        let mut connection = Connection::open_in_memory()?;
        Self::configure(&connection, false)?;
        Self::migrate(&mut connection)?;
        Ok(Self { connection })
    }

    fn configure(connection: &Connection, wal: bool) -> Result<(), StoreError> {
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        if wal {
            connection.pragma_update(None, "journal_mode", "WAL")?;
            connection.pragma_update(None, "synchronous", "NORMAL")?;
        }
        Ok(())
    }

    fn migrate(connection: &mut Connection) -> Result<(), StoreError> {
        let found: u32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if found > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema {
                found,
                supported: SCHEMA_VERSION,
            });
        }

        if found == 0 {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(INITIAL_MIGRATION)?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        }

        if found < 2 {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(SCAN_GENERATIONS_MIGRATION)?;
            tx.pragma_update(None, "user_version", 2)?;
            tx.commit()?;
        }

        if found < 3 {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(CATALOG_RECONCILIATION_MIGRATION)?;
            tx.pragma_update(None, "user_version", 3)?;
            tx.commit()?;
        }

        Ok(())
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .connection
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    pub fn table_exists(&self, name: &str) -> Result<bool, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                [name],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    pub fn foreign_keys_enabled(&self) -> Result<bool, StoreError> {
        Ok(self
            .connection
            .pragma_query_value(None, "foreign_keys", |row| row.get::<_, bool>(0))?)
    }

    /// Persist a scan's observations and diagnostics as one durable generation.
    ///
    /// A complete generation atomically becomes the active snapshot for
    /// `root_key`. An incomplete generation is retained with status `failed`
    /// but cannot replace the previous active generation. No catalog entities
    /// or source files are modified by this operation.
    pub fn persist_scan_generation(
        &mut self,
        root_key: &str,
        started_at: &str,
        completed_at: &str,
        outcome: &MetadataScanOutcome,
    ) -> Result<String, StoreError> {
        let generation_id = Uuid::new_v4().to_string();
        let complete = outcome.is_complete();
        let failure = if complete {
            None
        } else {
            Some(
                outcome
                    .issues
                    .iter()
                    .map(|issue| format!("{}: {}", issue.path.display(), issue.message))
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        };

        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        tx.execute(
            "INSERT INTO scan_generations (id, root_key, status, started_at) VALUES (?1, ?2, 'started', ?3)",
            params![generation_id, root_key, started_at],
        )?;

        {
            let mut insert_file = tx.prepare(
                "INSERT INTO scan_generation_files (
                    generation_id, relative_path, size_bytes, modified_at_unix_ms,
                    title, track_artist, album_artist, album_title, track_number,
                    disc_number, duration_ms, audio_fingerprint_sha256
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12
                 )",
            )?;

            for file in &outcome.files {
                let modified_at_unix_ms = file
                    .discovered
                    .modified_at
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .and_then(|duration| i64::try_from(duration.as_millis()).ok());

                insert_file.execute(params![
                    generation_id,
                    file.discovered.relative_path.to_string_lossy(),
                    i64::try_from(file.discovered.size_bytes).unwrap_or(i64::MAX),
                    modified_at_unix_ms,
                    file.metadata.title,
                    file.metadata.artist,
                    file.metadata.album_artist,
                    file.metadata.album,
                    file.metadata.track_number,
                    file.metadata.disc_number,
                    file.metadata
                        .duration_ms
                        .and_then(|value| i64::try_from(value).ok()),
                    file.metadata.audio_fingerprint_sha256,
                ])?;
            }
        }

        {
            let mut insert_issue = tx.prepare(
                "INSERT INTO scan_generation_issues (generation_id, sequence, relative_path, message)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (sequence, issue) in outcome.issues.iter().enumerate() {
                insert_issue.execute(params![
                    generation_id,
                    i64::try_from(sequence).unwrap_or(i64::MAX),
                    issue.path.to_string_lossy(),
                    issue.message,
                ])?;
            }
        }

        if complete {
            tx.execute(
                "UPDATE scan_generations SET status='completed', completed_at=?2, error=NULL WHERE id=?1 AND status='started'",
                params![generation_id, completed_at],
            )?;
        } else {
            tx.execute(
                "UPDATE scan_generations SET status='failed', completed_at=?2, error=?3 WHERE id=?1 AND status='started'",
                params![generation_id, completed_at, failure],
            )?;
        }

        tx.execute(
            "INSERT INTO library_roots (root_key, active_generation_id, last_attempt_generation_id, updated_at)
             VALUES (?1, NULL, ?2, ?3)
             ON CONFLICT(root_key) DO UPDATE SET
                last_attempt_generation_id=excluded.last_attempt_generation_id,
                updated_at=excluded.updated_at",
            params![root_key, generation_id, completed_at],
        )?;

        if complete {
            tx.execute(
                "UPDATE library_roots SET active_generation_id=?2, updated_at=?3 WHERE root_key=?1",
                params![root_key, generation_id, completed_at],
            )?;
        }

        tx.commit()?;
        Ok(generation_id)
    }

    pub fn active_generation_id(&self, root_key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT active_generation_id FROM library_roots WHERE root_key=?1",
                [root_key],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn generation_status(&self, generation_id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT status FROM scan_generations WHERE id=?1",
                [generation_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn generation_file_count(&self, generation_id: &str) -> Result<u64, StoreError> {
        let count: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM scan_generation_files WHERE generation_id=?1",
            [generation_id],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    pub fn generation_issue_count(&self, generation_id: &str) -> Result<u64, StoreError> {
        let count: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM scan_generation_issues WHERE generation_id=?1",
            [generation_id],
            |row| row.get(0),
        )?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_scanner::{AudioMetadata, ScanIssue, ScannedAudioFile};
    use std::path::PathBuf;

    fn outcome(file_names: &[&str], issues: Vec<ScanIssue>) -> MetadataScanOutcome {
        MetadataScanOutcome {
            root: PathBuf::from("/music"),
            files: file_names
                .iter()
                .map(|name| ScannedAudioFile {
                    discovered: library_scanner::DiscoveredFile {
                        relative_path: PathBuf::from(name),
                        size_bytes: 123,
                        modified_at: None,
                    },
                    metadata: AudioMetadata {
                        title: Some((*name).to_owned()),
                        artist: Some("Track Artist".to_owned()),
                        album_artist: Some("Album Artist".to_owned()),
                        album: Some("Album".to_owned()),
                        track_number: Some(1),
                        disc_number: Some(1),
                        duration_ms: Some(42_000),
                        audio_fingerprint_sha256: "a".repeat(64),
                    },
                })
                .collect(),
            issues,
        }
    }

    #[test]
    fn initial_and_scan_generation_migrations_create_required_tables() {
        let store = StateStore::in_memory().expect("store should open");
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        for table in [
            "artists",
            "albums",
            "tracks",
            "playlists",
            "devices",
            "device_entity_map",
            "sync_jobs",
            "sync_operations",
            "library_roots",
            "scan_generation_files",
            "scan_generation_issues",
        ] {
            assert!(store.table_exists(table).unwrap(), "missing {table}");
        }
        assert!(store.foreign_keys_enabled().unwrap());
    }

    #[test]
    fn version_one_database_is_upgraded_transactionally() {
        let mut connection = Connection::open_in_memory().unwrap();
        StateStore::configure(&connection, false).unwrap();
        {
            let tx = connection.transaction().unwrap();
            tx.execute_batch(INITIAL_MIGRATION).unwrap();
            tx.pragma_update(None, "user_version", 1).unwrap();
            tx.commit().unwrap();
        }

        StateStore::migrate(&mut connection).unwrap();

        let version: u32 = connection
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let exists: bool = connection
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_roots'",
                [],
                |_| Ok(true),
            )
            .optional()
            .unwrap()
            .unwrap_or(false);
        assert!(exists);
    }

    #[test]
    fn only_a_complete_generation_becomes_the_active_snapshot() {
        let mut store = StateStore::in_memory().unwrap();
        let complete = outcome(&["album/track.flac"], vec![]);
        let first = store
            .persist_scan_generation("/music", "start-1", "finish-1", &complete)
            .unwrap();

        assert_eq!(
            store.generation_status(&first).unwrap().as_deref(),
            Some("completed")
        );
        assert_eq!(
            store.active_generation_id("/music").unwrap().as_deref(),
            Some(first.as_str())
        );
        assert_eq!(store.generation_file_count(&first).unwrap(), 1);
        assert_eq!(store.generation_issue_count(&first).unwrap(), 0);
    }

    #[test]
    fn incomplete_generation_is_retained_without_replacing_active_snapshot() {
        let mut store = StateStore::in_memory().unwrap();
        let first = store
            .persist_scan_generation(
                "/music",
                "start-1",
                "finish-1",
                &outcome(&["keep.flac"], vec![]),
            )
            .unwrap();

        let partial = outcome(
            &["observed.mp3"],
            vec![ScanIssue {
                path: PathBuf::from("unreadable"),
                message: "permission denied".to_owned(),
            }],
        );
        let failed = store
            .persist_scan_generation("/music", "start-2", "finish-2", &partial)
            .unwrap();

        assert_eq!(
            store.generation_status(&failed).unwrap().as_deref(),
            Some("failed")
        );
        assert_eq!(store.generation_file_count(&failed).unwrap(), 1);
        assert_eq!(store.generation_issue_count(&failed).unwrap(), 1);
        assert_eq!(
            store.active_generation_id("/music").unwrap().as_deref(),
            Some(first.as_str())
        );
    }

    #[test]
    fn complete_empty_generation_is_a_valid_empty_snapshot() {
        let mut store = StateStore::in_memory().unwrap();
        let empty = outcome(&[], vec![]);
        let generation = store
            .persist_scan_generation("/empty", "start", "finish", &empty)
            .unwrap();

        assert_eq!(
            store.generation_status(&generation).unwrap().as_deref(),
            Some("completed")
        );
        assert_eq!(
            store.active_generation_id("/empty").unwrap().as_deref(),
            Some(generation.as_str())
        );
        assert_eq!(store.generation_file_count(&generation).unwrap(), 0);
    }
}
