//! SQLite-backed durable state. Migrations are applied transactionally.
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::Path;
use thiserror::Error;

pub const SCHEMA_VERSION: u32 = 1;
const INITIAL_MIGRATION: &str = include_str!("../migrations/0001_initial.sql");

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("database schema version {found} is newer than supported version {supported}")]
    NewerSchema { found: u32, supported: u32 },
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
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_migration_creates_catalog_and_sync_tables() {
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
        ] {
            assert!(store.table_exists(table).unwrap(), "missing {table}");
        }
        assert!(store.foreign_keys_enabled().unwrap());
    }
}
