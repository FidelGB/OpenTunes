//! SQLite-backed durable state. Migrations are applied transactionally.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{path::Path, time::UNIX_EPOCH};
use thiserror::Error;
use uuid::Uuid;

use library_scanner::MetadataScanOutcome;

pub const SCHEMA_VERSION: u32 = 4;
const INITIAL_MIGRATION: &str = include_str!("../migrations/0001_initial.sql");
const SCAN_GENERATIONS_MIGRATION: &str =
    include_str!("../migrations/0002_transactional_scan_generations.sql");
const CATALOG_RECONCILIATION_MIGRATION: &str =
    include_str!("../migrations/0003_catalog_reconciliation.sql");
const PLAYLIST_IMPORT_MIGRATION: &str = include_str!("../migrations/0004_playlist_import.sql");

mod playlists;
mod reconcile;
pub use playlists::{
    PlaylistDetail, PlaylistImportEntry, PlaylistImportSummary, PlaylistRecord, PlaylistTrackRecord,
};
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
    #[error("catalog revision {generation_id} is not active for root {root_key}")]
    CatalogRevisionNotActive {
        generation_id: String,
        root_key: String,
    },
    #[error("invalid synchronization job transition for job {job_id}")]
    InvalidSyncJobTransition { job_id: String },
    #[error("device {device_id} was not found")]
    DeviceNotFound { device_id: String },
    #[error("playlist {playlist_id} was not found")]
    PlaylistNotFound { playlist_id: String },
    #[error("playlist {playlist_id} is backed by a source file and is read-only")]
    PlaylistReadOnly { playlist_id: String },
    #[error("track {track_id} is not available in the scanned catalog")]
    PlaylistTrackNotAvailable { track_id: String },
    #[error(
        "invalid pairing-state transition for device {device_id}: expected {expected}, found {found}"
    )]
    InvalidDevicePairingTransition {
        device_id: String,
        expected: String,
        found: String,
    },
}

pub struct StateStore {
    connection: Connection,
}

fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: row.get(0)?,
        display_name: row.get(1)?,
        hardware_identifier_hash: row.get(2)?,
        pairing_state: row.get(3)?,
        last_seen_at: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncJobHandle {
    pub job_id: String,
    pub operation_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: String,
    pub display_name: Option<String>,
    pub hardware_identifier_hash: String,
    pub pairing_state: String,
    pub last_seen_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncJobDisposition {
    Completed,
    Previewed,
    Blocked,
    Failed,
    Cancelled,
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

        if found < 4 {
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(PLAYLIST_IMPORT_MIGRATION)?;
            tx.pragma_update(None, "user_version", 4)?;
            tx.commit()?;
        }

        Ok(())
    }

    /// Register a device by its one-way hardware-identifier digest.
    /// Re-registering the same digest preserves its identity and pairing state.
    pub fn register_device(
        &mut self,
        hardware_identifier_hash: &str,
        display_name: Option<&str>,
        now: &str,
    ) -> Result<DeviceRecord, StoreError> {
        let id = Uuid::new_v4().to_string();
        self.connection.execute(
            "INSERT INTO devices (id, display_name, hardware_identifier_hash, pairing_state,
                                 last_seen_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'unknown', ?4, ?4, ?4)
             ON CONFLICT(hardware_identifier_hash) DO UPDATE SET
                display_name=COALESCE(excluded.display_name, devices.display_name),
                last_seen_at=excluded.last_seen_at, updated_at=excluded.updated_at",
            params![id, display_name, hardware_identifier_hash, now],
        )?;
        self.device_by_hardware_hash(hardware_identifier_hash)?
            .ok_or_else(|| StoreError::DeviceNotFound {
                device_id: hardware_identifier_hash.to_owned(),
            })
    }

    /// Return registered devices in stable creation order without exposing transport identifiers.
    pub fn list_devices(&self) -> Result<Vec<DeviceRecord>, StoreError> {
        let mut statement = self.connection.prepare(
            "SELECT id, display_name, hardware_identifier_hash, pairing_state,
                    last_seen_at, created_at, updated_at
             FROM devices ORDER BY created_at, id",
        )?;
        let rows = statement.query_map([], device_from_row)?;
        let mut devices = Vec::new();
        for row in rows {
            devices.push(row?);
        }
        Ok(devices)
    }

    pub fn device_by_id(&self, device_id: &str) -> Result<Option<DeviceRecord>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, display_name, hardware_identifier_hash, pairing_state,
                        last_seen_at, created_at, updated_at
                 FROM devices WHERE id=?1",
                [device_id],
                device_from_row,
            )
            .optional()?)
    }

    pub fn device_by_hardware_hash(&self, hash: &str) -> Result<Option<DeviceRecord>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT id, display_name, hardware_identifier_hash, pairing_state,
                        last_seen_at, created_at, updated_at
                 FROM devices WHERE hardware_identifier_hash=?1",
                [hash],
                device_from_row,
            )
            .optional()?)
    }

    /// Compare-and-set prevents stale pairing attempts from overwriting newer state.
    pub fn transition_device_pairing(
        &mut self,
        device_id: &str,
        expected_state: &str,
        next_state: &str,
        updated_at: &str,
    ) -> Result<(), StoreError> {
        let changed = self.connection.execute(
            "UPDATE devices SET pairing_state=?3, updated_at=?4
             WHERE id=?1 AND pairing_state=?2",
            params![device_id, expected_state, next_state, updated_at],
        )?;
        if changed == 1 {
            return Ok(());
        }
        let found: Option<String> = self
            .connection
            .query_row(
                "SELECT pairing_state FROM devices WHERE id=?1",
                [device_id],
                |row| row.get(0),
            )
            .optional()?;
        match found {
            None => Err(StoreError::DeviceNotFound {
                device_id: device_id.to_owned(),
            }),
            Some(found) => Err(StoreError::InvalidDevicePairingTransition {
                device_id: device_id.to_owned(),
                expected: expected_state.to_owned(),
                found,
            }),
        }
    }

    pub fn map_device_entity(
        &mut self,
        device_id: &str,
        entity_kind: &str,
        entity_id: &str,
        native_persistent_id: &str,
        confirmed_at: &str,
    ) -> Result<(), StoreError> {
        self.connection.execute(
            "INSERT INTO device_entity_map (
                device_id, entity_kind, entity_id, native_persistent_id, last_confirmed_at
             ) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(device_id, entity_kind, entity_id) DO UPDATE SET
                native_persistent_id=excluded.native_persistent_id,
                last_confirmed_at=excluded.last_confirmed_at",
            params![
                device_id,
                entity_kind,
                entity_id,
                native_persistent_id,
                confirmed_at
            ],
        )?;
        Ok(())
    }

    pub fn device_native_id(
        &self,
        device_id: &str,
        entity_kind: &str,
        entity_id: &str,
    ) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT native_persistent_id FROM device_entity_map
                 WHERE device_id=?1 AND entity_kind=?2 AND entity_id=?3",
                params![device_id, entity_kind, entity_id],
                |row| row.get(0),
            )
            .optional()?)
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

    /// Create a durable job and its aggregate operation before any device access.
    /// The requested catalog revision must still be the active complete snapshot.
    pub fn create_sync_job(
        &mut self,
        device_id: &str,
        root_key: &str,
        catalog_revision: &str,
        idempotency_key: &str,
        created_at: &str,
        destructive: bool,
    ) -> Result<SyncJobHandle, StoreError> {
        let job_id = Uuid::new_v4().to_string();
        let operation_id = Uuid::new_v4().to_string();
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active: Option<String> = tx
            .query_row(
                "SELECT active_generation_id FROM library_roots WHERE root_key=?1",
                [root_key],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        if active.as_deref() != Some(catalog_revision) {
            return Err(StoreError::CatalogRevisionNotActive {
                generation_id: catalog_revision.to_owned(),
                root_key: root_key.to_owned(),
            });
        }
        tx.execute(
            "INSERT INTO sync_jobs (id, device_id, catalog_revision, status, idempotency_key, created_at)
             VALUES (?1, ?2, ?3, 'planning', ?4, ?5)",
            params![job_id, device_id, catalog_revision, idempotency_key, created_at],
        )?;
        tx.execute(
            "INSERT INTO sync_operations (
                id, job_id, sequence, operation_kind, entity_kind, entity_id,
                destructive, ownership_evidence, status
             ) VALUES (?1, ?2, 0, 'rustunes_sync', 'library_root', ?3, ?4,
                       '{\"authority\":\"rustunes_journal\"}', 'prepared')",
            params![operation_id, job_id, root_key, destructive],
        )?;
        tx.commit()?;
        Ok(SyncJobHandle {
            job_id,
            operation_id,
        })
    }

    /// Mark the durable intent Started before delegating any phone mutation.
    pub fn start_sync_job(
        &mut self,
        handle: &SyncJobHandle,
        started_at: &str,
    ) -> Result<(), StoreError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job_changed = tx.execute(
            "UPDATE sync_jobs SET status='running', started_at=?2
             WHERE id=?1 AND status='planning'",
            params![handle.job_id, started_at],
        )?;
        let operation_changed = tx.execute(
            "UPDATE sync_operations SET status='started', started_at=?2
             WHERE id=?1 AND job_id=?3 AND status='prepared'",
            params![handle.operation_id, started_at, handle.job_id],
        )?;
        if job_changed != 1 || operation_changed != 1 {
            return Err(StoreError::InvalidSyncJobTransition {
                job_id: handle.job_id.clone(),
            });
        }
        tx.commit()?;
        Ok(())
    }

    /// Settle the OpenTunes ledger after rustunes has returned its verified result.
    /// rustunes remains the authority for device-side journal recovery and verification.
    pub fn finish_sync_job(
        &mut self,
        handle: &SyncJobHandle,
        disposition: SyncJobDisposition,
        completed_at: &str,
        evidence_json: &str,
        error: Option<&str>,
    ) -> Result<(), StoreError> {
        let (job_status, operation_status) = match disposition {
            SyncJobDisposition::Completed => ("completed", "verified"),
            SyncJobDisposition::Previewed => ("completed", "skipped"),
            SyncJobDisposition::Blocked => ("blocked", "skipped"),
            SyncJobDisposition::Failed => ("failed", "failed"),
            SyncJobDisposition::Cancelled => ("cancelled", "failed"),
        };
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let job_changed = tx.execute(
            "UPDATE sync_jobs SET status=?2, completed_at=?3, error=?4
             WHERE id=?1 AND status='running'",
            params![handle.job_id, job_status, completed_at, error],
        )?;
        let operation_changed = tx.execute(
            "UPDATE sync_operations
             SET status=?2, completed_at=?3, error=?4, ownership_evidence=?5
             WHERE id=?1 AND job_id=?6 AND status='started'",
            params![
                handle.operation_id,
                operation_status,
                completed_at,
                error,
                evidence_json,
                handle.job_id
            ],
        )?;
        if job_changed != 1 || operation_changed != 1 {
            return Err(StoreError::InvalidSyncJobTransition {
                job_id: handle.job_id.clone(),
            });
        }
        tx.commit()?;
        Ok(())
    }

    pub fn sync_job_status(&self, job_id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT status FROM sync_jobs WHERE id=?1",
                [job_id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn sync_operation_status(&self, operation_id: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .connection
            .query_row(
                "SELECT status FROM sync_operations WHERE id=?1",
                [operation_id],
                |row| row.get(0),
            )
            .optional()?)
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

    fn count(store: &StateStore, sql: &str) -> i64 {
        store
            .connection
            .query_row(sql, [], |row| row.get(0))
            .unwrap()
    }

    fn insert_test_device(store: &StateStore) {
        store
            .connection
            .execute(
                "INSERT INTO devices (
                id, hardware_identifier_hash, pairing_state, created_at, updated_at
             ) VALUES ('device-1', 'sha256-device-1', 'paired', 'now', 'now')",
                [],
            )
            .unwrap();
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

    #[test]
    fn sync_job_requires_the_current_active_catalog_revision() {
        let mut store = StateStore::in_memory().unwrap();
        insert_test_device(&store);
        let generation = store
            .persist_scan_generation(
                "/music",
                "start",
                "finish",
                &outcome(&["song.flac"], vec![]),
            )
            .unwrap();
        let result = store.create_sync_job(
            "device-1",
            "/music",
            "stale-generation",
            "sync-1",
            "created",
            true,
        );
        assert!(matches!(
            result,
            Err(StoreError::CatalogRevisionNotActive { .. })
        ));
        assert_eq!(count(&store, "SELECT COUNT(*) FROM sync_jobs"), 0);
        assert_eq!(
            store.active_generation_id("/music").unwrap().as_deref(),
            Some(generation.as_str())
        );
    }

    #[test]
    fn sync_job_and_operation_follow_durable_lifecycle() {
        let mut store = StateStore::in_memory().unwrap();
        insert_test_device(&store);
        let generation = store
            .persist_scan_generation(
                "/music",
                "start",
                "finish",
                &outcome(&["song.flac"], vec![]),
            )
            .unwrap();
        let handle = store
            .create_sync_job(
                "device-1",
                "/music",
                &generation,
                "sync-idempotency-1",
                "created",
                true,
            )
            .unwrap();

        assert_eq!(
            store.sync_job_status(&handle.job_id).unwrap().as_deref(),
            Some("planning")
        );
        assert_eq!(
            store
                .sync_operation_status(&handle.operation_id)
                .unwrap()
                .as_deref(),
            Some("prepared")
        );
        store.start_sync_job(&handle, "started").unwrap();
        assert_eq!(
            store.sync_job_status(&handle.job_id).unwrap().as_deref(),
            Some("running")
        );
        assert_eq!(
            store
                .sync_operation_status(&handle.operation_id)
                .unwrap()
                .as_deref(),
            Some("started")
        );

        store
            .finish_sync_job(
                &handle,
                SyncJobDisposition::Completed,
                "completed",
                r#"{"authority":"rustunes","verified":true}"#,
                None,
            )
            .unwrap();
        assert_eq!(
            store.sync_job_status(&handle.job_id).unwrap().as_deref(),
            Some("completed")
        );
        assert_eq!(
            store
                .sync_operation_status(&handle.operation_id)
                .unwrap()
                .as_deref(),
            Some("verified")
        );
    }

    #[test]
    fn list_devices_returns_registered_devices_in_stable_order() {
        let mut store = StateStore::in_memory().unwrap();
        store
            .register_device("hash-a", Some("iPhone A"), "t1")
            .unwrap();
        store
            .register_device("hash-b", Some("iPhone B"), "t2")
            .unwrap();

        let devices = store.list_devices().unwrap();
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].display_name.as_deref(), Some("iPhone A"));
        assert_eq!(devices[1].display_name.as_deref(), Some("iPhone B"));
    }

    #[test]
    fn duplicate_sync_idempotency_key_is_rejected() {
        let mut store = StateStore::in_memory().unwrap();
        insert_test_device(&store);
        let generation = store
            .persist_scan_generation(
                "/music",
                "start",
                "finish",
                &outcome(&["song.flac"], vec![]),
            )
            .unwrap();
        store
            .create_sync_job(
                "device-1",
                "/music",
                &generation,
                "same-key",
                "created",
                false,
            )
            .unwrap();
        assert!(
            store
                .create_sync_job(
                    "device-1",
                    "/music",
                    &generation,
                    "same-key",
                    "created",
                    false
                )
                .is_err()
        );
        assert_eq!(count(&store, "SELECT COUNT(*) FROM sync_jobs"), 1);
    }
}
