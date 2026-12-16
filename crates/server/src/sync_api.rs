//! Read-only synchronization preflight API.
//!
//! The preview always uses rustunes dry-run + add-only mode. Device mutations
//! require a separate, explicit workflow and are intentionally not exposed here.

use crate::{ApiError, AppState};
use axum::{Json, extract::State, http::StatusCode};
use device_manager::DeviceIdentity;
use rustunes_adapter::{AdapterConfig, RustunesAdapter, SelectionOptions, SyncRequest, Transport};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Deserialize)]
pub(crate) struct SyncPreviewRequest {
    device_id: String,
    /// Transient transport identifier used only to verify the paired device.
    /// It is never persisted or included in API responses.
    udid: String,
    idempotency_key: String,
}

pub(crate) async fn preview_sync(
    State(state): State<AppState>,
    Json(request): Json<SyncPreviewRequest>,
) -> Result<Json<Value>, ApiError> {
    if !valid_idempotency_key(&request.idempotency_key) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_idempotency_key",
            "idempotency_key must contain 1..=128 non-control characters",
        ));
    }

    let udid = request.udid.trim().to_owned();
    let identity = DeviceIdentity::from_transport_identifier(&udid).map_err(|_| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_device_identifier",
            "The supplied device identifier is invalid.",
        )
    })?;

    let device = {
        let store = state.store.lock().await;
        store
            .device_by_hardware_hash(identity.digest())
            .map_err(store_error)?
            .filter(|device| device.id == request.device_id)
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::NOT_FOUND,
                    "device_not_found",
                    "The supplied identifier does not match the registered device.",
                )
            })?
    };
    if device.pairing_state != "paired" {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "device_not_paired",
            "The device must complete verified USB pairing before preview.",
        ));
    }

    let root = state.music_root.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_not_configured",
            "Set OPENTUNES_MUSIC_DIR to the read-only source music directory.",
        )
    })?;
    let canonical_root = fs::canonicalize(root).map_err(|error| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_unavailable",
            error.to_string(),
        )
    })?;
    if !canonical_root.is_dir() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_unavailable",
            "The configured music root is not a directory.",
        ));
    }
    let root_key = canonical_root.to_string_lossy().into_owned();
    let catalog_revision = {
        let store = state.store.lock().await;
        store
            .active_generation_id(&root_key)
            .map_err(store_error)?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "library_not_scanned",
                    "A complete library scan is required before sync preview.",
                )
            })?
    };

    let data_dir = env::var_os("OPENTUNES_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data"));
    fs::create_dir_all(&data_dir).map_err(internal_error)?;
    let canonical_data_dir = fs::canonicalize(&data_dir).map_err(internal_error)?;
    let sync_root = canonical_data_dir.join("sync");
    let device_state_dir = sync_root.join(&device.id);
    let device_locks_dir = canonical_data_dir.join("device-locks");
    create_private_dir(&sync_root)?;
    create_private_dir(&device_state_dir)?;
    create_private_dir(&device_locks_dir)?;
    let canonical_device_locks = fs::canonicalize(&device_locks_dir).map_err(internal_error)?;
    if !canonical_device_locks.starts_with(&canonical_data_dir) {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unsafe_lock_path",
            "The device lock path escapes OPENTUNES_DATA_DIR.",
        ));
    }

    // Refuse a pre-existing path that escapes the private OpenTunes data root.
    let canonical_device_state = fs::canonicalize(&device_state_dir).map_err(internal_error)?;
    if !canonical_device_state.starts_with(&canonical_data_dir) {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unsafe_state_path",
            "The per-device sync state path escapes OPENTUNES_DATA_DIR.",
        ));
    }

    let adapter = RustunesAdapter::new(AdapterConfig {
        device_identifier: Some(udid),
        usbmuxd_socket: env::var_os("OPENTUNES_USBMUXD_SOCKET"),
        transport: Transport::Usb,
        remembered_devices_dir: env::var_os("OPENTUNES_REMEMBERED_DEVICES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/var/lib/lockdown")),
        device_locks_dir: canonical_device_locks,
    })
    .map_err(|error| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "sync_engine_unavailable",
            error.to_string(),
        )
    })?;

    let selection = SelectionOptions::default();
    let sync_request = SyncRequest {
        source: &canonical_root,
        state: &canonical_device_state,
        snapshot: None,
        journal: None,
        selection: &selection,
        host_name: "OpenTunes",
        dry_run: true,
        seconds: 120,
        add_only: true,
        flac_to_alac: false,
        batch_size: 100,
        pinned: None,
        library: None,
        removals: &[],
        leftover_files: None,
    };

    let tracked = sync_engine::synchronize(
        &state.store,
        &adapter,
        sync_request,
        sync_engine::SyncJobContext {
            device_id: &device.id,
            root_key: &root_key,
            catalog_revision: &catalog_revision,
            idempotency_key: &request.idempotency_key,
        },
    )
    .await
    .map_err(|error| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "sync_preview_failed",
            format!("{error:#}"),
        )
    })?;

    let outcome = match tracked.sync.outcome {
        rustunes_adapter::SyncOutcome::Preflight => "preflight",
        rustunes_adapter::SyncOutcome::Blocked => "blocked",
        rustunes_adapter::SyncOutcome::Completed => "completed",
    };
    let skipped = serde_json::to_value(&tracked.sync.skipped).unwrap_or(Value::Null);

    Ok(Json(json!({
        "job_id": tracked.job_id,
        "operation_id": tracked.operation_id,
        "device_id": device.id,
        "catalog_revision": catalog_revision,
        "catalog_revision_current": tracked.catalog_revision_current,
        "outcome": outcome,
        "dry_run": true,
        "add_only": true,
        "removed": 0,
        "skipped": skipped,
        "managed_covers_verified": tracked.sync.managed_covers_verified,
        "metadata_updates_verified": tracked.sync.metadata_updates_verified,
        "covers_left_out": tracked.sync.covers_left_out
    })))
}

fn valid_idempotency_key(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

fn store_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "store_error",
        error.to_string(),
    )
}

fn internal_error(error: std::io::Error) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "sync_state_unavailable",
        error.to_string(),
    )
}

fn create_private_dir(path: &Path) -> Result<(), ApiError> {
    fs::create_dir_all(path).map_err(internal_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).map_err(internal_error)?;
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idempotency_key_is_bounded_and_rejects_controls() {
        assert!(valid_idempotency_key("preview-001"));
        assert!(!valid_idempotency_key(""));
        assert!(!valid_idempotency_key("   "));
        assert!(!valid_idempotency_key("bad\nkey"));
        assert!(!valid_idempotency_key(&"x".repeat(129)));
    }
}
