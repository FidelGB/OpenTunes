//! Durable synchronization coordinator around rustunes' verified engine.
//!
//! OpenTunes records intent and catalog provenance. rustunes remains the
//! authority for device-side planning, ownership, journaling, verification,
//! and recovery. Never implement a second iPhone mutation protocol here.

use anyhow::{Context, Result, ensure};
use rustunes_adapter::{RustunesAdapter, SyncOutcome, SyncRequest, SyncResult};
use state_store::{StateStore, SyncJobDisposition};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{Mutex, MutexGuard};

static GLOBAL_DEVICE_WRITER: Mutex<()> = Mutex::const_new(());

/// Identifies the immutable catalog generation and target device for one job.
/// The idempotency key is unique per logical request; duplicate keys are rejected.
#[derive(Debug, Clone, Copy)]
pub struct SyncJobContext<'a> {
    pub device_id: &'a str,
    pub root_key: &'a str,
    pub catalog_revision: &'a str,
    pub idempotency_key: &'a str,
}

/// Result of one durable, serialized synchronization attempt.
pub struct TrackedSyncResult {
    pub job_id: String,
    pub operation_id: String,
    /// False means the catalog advanced while the device run was in progress.
    pub catalog_revision_current: bool,
    pub sync: SyncResult,
}

/// Validate that the request cannot accidentally sync a different directory
/// from the one represented by the active OpenTunes catalog generation.
fn validate_source_root(source: &Path, root_key: &str) -> Result<()> {
    let root = Path::new(root_key);
    ensure!(source.is_absolute(), "sync source root must be absolute");
    ensure!(root.is_absolute(), "catalog root key must be absolute");
    ensure!(
        source == root,
        "sync source root differs from the catalog root key"
    );
    Ok(())
}

/// Run one sync under the process-wide writer lease and durable OpenTunes job
/// ledger. The database mutex is held only while committing ledger transitions;
/// it is released while rustunes communicates with the device.
///
/// The job and its Prepared operation are committed before rustunes is called;
/// Started is committed before any device mutation can begin. A failed call is
/// recorded as failed in OpenTunes. rustunes' own journal is retained and is
/// the source of truth for settling an interrupted device session on retry.
pub async fn synchronize(
    store: &Mutex<StateStore>,
    adapter: &mut RustunesAdapter,
    request: SyncRequest<'_>,
    context: SyncJobContext<'_>,
) -> Result<TrackedSyncResult> {
    let _lease: MutexGuard<'static, ()> = GLOBAL_DEVICE_WRITER.lock().await;

    validate_source_root(request.source, context.root_key)?;
    let handle = {
        let mut store = store.lock().await;
        let active = store.active_generation_id(context.root_key)?;
        ensure!(
            active.as_deref() == Some(context.catalog_revision),
            "catalog revision is not the active complete generation for this library root"
        );
        let created_at = timestamp();
        let handle = store.create_sync_job(
            context.device_id,
            context.root_key,
            context.catalog_revision,
            context.idempotency_key,
            &created_at,
            !request.add_only,
        )?;
        store.start_sync_job(&handle, &timestamp())?;
        handle
    };

    let sync = match adapter.sync(request).await {
        Ok(result) => result,
        Err(error) => {
            // Keep transport identifiers and other upstream details out of the
            // durable ledger. The caller still receives the original error.
            let message = "rustunes sync failed; journal recovery may be required";
            let evidence = serde_json::json!({
                "authority": "rustunes",
                "state": "failed",
                "journal_recovery_required": true,
                "error": message,
            });
            let mut store = store.lock().await;
            store
                .finish_sync_job(
                    &handle,
                    SyncJobDisposition::Failed,
                    &timestamp(),
                    &evidence.to_string(),
                    Some(&message),
                )
                .context("recording failed synchronization")?;
            return Err(error);
        }
    };

    let (catalog_revision_current, catalog_revision_check_error) = {
        let store = store.lock().await;
        match store.active_generation_id(context.root_key) {
            Ok(active) => (active.as_deref() == Some(context.catalog_revision), None),
            Err(error) => (false, Some(error.to_string())),
        }
    };

    let (disposition, outcome) = match sync.outcome {
        SyncOutcome::Completed => (SyncJobDisposition::Completed, "completed"),
        SyncOutcome::Preflight => (SyncJobDisposition::Previewed, "preflight"),
        SyncOutcome::Blocked => (SyncJobDisposition::Blocked, "blocked"),
    };
    let evidence = serde_json::json!({
        "authority": "rustunes",
        "outcome": outcome,
        "catalog_revision": context.catalog_revision,
        "catalog_revision_current": catalog_revision_current,
        "catalog_revision_check_error": catalog_revision_check_error,
        "run": sync.run.display().to_string(),
        "plan": sync.plan.display().to_string(),
        "journal": sync.journal.display().to_string(),
        "managed_covers_verified": sync.managed_covers_verified,
        "metadata_updates_verified": sync.metadata_updates_verified,
        "covers_left_out": sync.covers_left_out,
        "removed": sync.removed,
        "skipped": sync.skipped,
    });
    {
        let mut store = store.lock().await;
        store.finish_sync_job(
            &handle,
            disposition,
            &timestamp(),
            &evidence.to_string(),
            None,
        )?;
    }

    Ok(TrackedSyncResult {
        job_id: handle.job_id,
        operation_id: handle.operation_id,
        catalog_revision_current,
        sync,
    })
}

/// Inspect device readiness under the same process-wide writer lease as sync.
/// This prevents a diagnostic capture from racing a device mutation.
pub async fn inspect_device_readiness(
    adapter: &RustunesAdapter,
    state: &Path,
    trace: &Path,
) -> Result<serde_json::Value> {
    let _lease: MutexGuard<'static, ()> = GLOBAL_DEVICE_WRITER.lock().await;
    adapter.check_device(state, trace).await
}

fn timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_must_match_catalog_root_exactly() {
        assert!(validate_source_root(Path::new("/music"), "/music").is_ok());
        assert!(validate_source_root(Path::new("/other"), "/music").is_err());
        assert!(validate_source_root(Path::new("music"), "/music").is_err());
        assert!(validate_source_root(Path::new("/music"), "music").is_err());
    }

    // Compile-time assertion that the coordinator uses the adapter's typed
    // rustunes request and result rather than a CLI subprocess.
    fn _typed_contract(_: SyncRequest<'_>) -> Option<SyncResult> {
        None
    }
}
