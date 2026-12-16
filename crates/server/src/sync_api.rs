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
use tokio::{runtime::Builder, task::spawn_blocking};
use uuid::Uuid;

#[derive(Debug, Deserialize)]
pub(crate) struct DeviceReadinessRequest {
    device_id: String,
    /// Transient USB identifier used only to verify the paired device.
    udid: String,
}

/// Read-only inspection of the phone's current Music sync readiness.
/// This never invokes rustunes recovery or sends a device mutation.
pub(crate) async fn inspect_device_readiness(
    State(state): State<AppState>,
    Json(request): Json<DeviceReadinessRequest>,
) -> Result<Json<Value>, ApiError> {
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
            "The device must complete verified USB pairing before readiness inspection.",
        ));
    }

    let data_dir = env::var_os("OPENTUNES_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data"));
    fs::create_dir_all(&data_dir).map_err(internal_error)?;
    let canonical_data_dir = fs::canonicalize(&data_dir).map_err(internal_error)?;
    let sync_root = create_private_dir(&canonical_data_dir.join("sync"), &canonical_data_dir)?;
    let canonical_device_state =
        create_private_dir(&sync_root.join(&device.id), &canonical_data_dir)?;
    let locks_dir = create_private_dir(
        &canonical_data_dir.join("device-locks"),
        &canonical_data_dir,
    )?;
    let readiness_root =
        create_private_dir(&canonical_data_dir.join("readiness"), &canonical_data_dir)?;
    let device_trace_root =
        create_private_dir(&readiness_root.join(&device.id), &canonical_data_dir)?;
    // rustunes creates this directory itself and requires it not to exist yet.
    let trace_path = device_trace_root.join(Uuid::new_v4().to_string());

    let adapter = RustunesAdapter::new(AdapterConfig {
        device_identifier: Some(udid),
        usbmuxd_socket: env::var_os("OPENTUNES_USBMUXD_SOCKET"),
        transport: Transport::Usb,
        remembered_devices_dir: env::var_os("OPENTUNES_REMEMBERED_DEVICES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/var/lib/lockdown")),
        device_locks_dir: locks_dir,
    })
    .map_err(|error| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "sync_engine_unavailable",
            error.to_string(),
        )
    })?;

    let readiness = spawn_blocking(move || {
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)?;
        runtime.block_on(sync_engine::inspect_device_readiness(
            &adapter,
            &canonical_device_state,
            &trace_path,
        ))
    })
    .await
    .map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "readiness_worker_failed",
            error.to_string(),
        )
    })?
    .map_err(|error| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "device_readiness_failed",
            format!("{error:#}"),
        )
    })?;

    Ok(Json(json!({
        "device_id": device.id,
        "readiness": readiness,
        "read_only": true
    })))
}

#[derive(Debug, Deserialize)]
pub(crate) struct SyncPreviewRequest {
    device_id: String,
    /// Transient transport identifier used only to verify the paired device.
    /// It is never persisted or included in API responses.
    udid: String,
    idempotency_key: String,
}

#[axum::debug_handler]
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
    let sync_root = create_private_dir(&canonical_data_dir.join("sync"), &canonical_data_dir)?;
    let canonical_device_state =
        create_private_dir(&sync_root.join(&device.id), &canonical_data_dir)?;
    let canonical_device_locks = create_private_dir(
        &canonical_data_dir.join("device-locks"),
        &canonical_data_dir,
    )?;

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

    // rustunes::Engine::sync retains a !Send future because its validated
    // plan may own a rusqlite Connection. Run the entire coordinator on a
    // dedicated current-thread runtime inside spawn_blocking: Axum's handler
    // remains Send, while rustunes is never polled on a multi-thread runtime.
    let store = state.store.clone();
    let device_id = device.id.clone();
    let root_key_for_job = root_key.clone();
    let catalog_revision_for_job = catalog_revision.clone();
    let idempotency_key = request.idempotency_key.clone();
    let tracked = spawn_blocking(move || {
        let mut adapter = adapter;
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)?;
        runtime.block_on(async move {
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

            sync_engine::synchronize(
                &store,
                &mut adapter,
                sync_request,
                sync_engine::SyncJobContext {
                    device_id: &device_id,
                    root_key: &root_key_for_job,
                    catalog_revision: &catalog_revision_for_job,
                    idempotency_key: &idempotency_key,
                },
            )
            .await
        })
    })
    .await
    .map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "sync_worker_failed",
            error.to_string(),
        )
    })?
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

fn create_private_dir(path: &Path, allowed_root: &Path) -> Result<PathBuf, ApiError> {
    fs::create_dir_all(path).map_err(internal_error)?;
    let canonical = fs::canonicalize(path).map_err(internal_error)?;
    if !canonical.starts_with(allowed_root) {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "unsafe_state_path",
            "A per-device sync path escapes OPENTUNES_DATA_DIR.",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&canonical, fs::Permissions::from_mode(0o700))
            .map_err(internal_error)?;
    }
    Ok(canonical)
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
