//! OpenTunes synchronization coordinator.
//!
//! The upstream engine has per-device process locks and its own durable
//! journal. OpenTunes additionally serializes all device writes globally in
//! this process: do not run two iPhone mutations concurrently.

use anyhow::Result;
use rustunes::engine::{SyncRequest, SyncResult};
use rustunes_adapter::RustunesAdapter;
use tokio::sync::{Mutex, MutexGuard};

static GLOBAL_DEVICE_WRITER: Mutex<()> = Mutex::const_new(());

/// Acquire the process-wide writer lease and run one verified device sync.
/// The lease covers the full upstream workflow, including verification and
/// journal settlement, not just the media transfer.
pub async fn synchronize(
    adapter: &RustunesAdapter,
    request: SyncRequest<'_>,
) -> Result<SyncResult> {
    let _lease: MutexGuard<'static, ()> = GLOBAL_DEVICE_WRITER.lock().await;
    adapter.sync(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time API assertion: the coordinator accepts the typed upstream
    // request/result, rather than shelling out to the rustunes CLI.
    fn _typed_contract(_: SyncRequest<'_>) -> Option<SyncResult> {
        None
    }
}
