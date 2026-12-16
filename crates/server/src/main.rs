//! HTTP API for library scanning, device registration, USB pairing, and playlist import.
//!
//! The API binds to loopback by default. Exposing it beyond the host requires
//! an authenticated reverse proxy; pairing endpoints must not be published
//! directly to an untrusted network.

use anyhow::{Context, Result as AnyResult, anyhow};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use device_manager::{
    DeviceIdentity, DeviceManager, UsbPairingConfig, UsbPairingError, pair_usb_device,
};
use library_scanner::scan_with_metadata;
use serde::Deserialize;
use serde_json::{Value, json};
use state_store::{DeviceRecord, StateStore};
use std::{
    env,
    fs::{self, OpenOptions},
    io::{ErrorKind, Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, sync::Mutex, task::spawn_blocking};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

mod playlist_api;
mod playlist_mutation_api;
mod playlist_read_api;
mod sync_api;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) store: Arc<Mutex<StateStore>>,
    pairing: UsbPairingConfig,
    pub(crate) music_root: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
struct PairDeviceRequest {
    udid: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response()
    }
}

#[tokio::main]
async fn main() -> AnyResult<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let data_dir = env::var_os("OPENTUNES_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("./data"));
    fs::create_dir_all(&data_dir)
        .with_context(|| format!("creating data directory {}", data_dir.display()))?;

    let host_id = load_or_create_host_id(&data_dir)?;
    let database_path = data_dir.join("opentunes.sqlite3");
    let store = StateStore::open(&database_path)
        .with_context(|| format!("opening database {}", database_path.display()))?;

    let bind: SocketAddr = env::var("OPENTUNES_BIND")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()
        .context("OPENTUNES_BIND must be a socket address")?;

    let music_root = env::var_os("OPENTUNES_MUSIC_DIR").map(PathBuf::from);
    let state = AppState {
        store: Arc::new(Mutex::new(store)),
        pairing: UsbPairingConfig {
            host_id,
            host_name: Some("OpenTunes".to_owned()),
        },
        music_root,
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/api/devices", get(list_devices))
        .route(
            "/api/devices/readiness",
            post(sync_api::inspect_device_readiness),
        )
        .route("/api/devices/pair", post(pair_device))
        .route("/api/library", get(library_status))
        .route("/api/library/scan", post(scan_library))
        .route("/api/sync/preview", post(sync_api::preview_sync))
        .route("/api/playlists/import", post(playlist_api::import_playlist))
        .route(
            "/api/playlists",
            get(playlist_read_api::list_playlists)
                .post(playlist_mutation_api::create_native_playlist),
        )
        .route(
            "/api/playlists/{playlist_id}",
            get(playlist_read_api::get_playlist)
                .patch(playlist_mutation_api::update_native_playlist)
                .delete(playlist_mutation_api::delete_native_playlist),
        )
        .with_state(state);

    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding HTTP API to {bind}"))?;
    tracing::info!(address = %bind, "OpenTunes API listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("serving HTTP API")?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "service": "opentunes" }))
}

async fn list_devices(State(state): State<AppState>) -> std::result::Result<Json<Value>, ApiError> {
    let store = state.store.lock().await;
    let devices = store.list_devices().map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            error.to_string(),
        )
    })?;
    let devices: Vec<Value> = devices.iter().map(device_json).collect();
    Ok(Json(json!({ "devices": devices })))
}

async fn library_status(
    State(state): State<AppState>,
) -> std::result::Result<Json<Value>, ApiError> {
    let Some(root) = state.music_root.as_ref() else {
        return Ok(Json(json!({
            "configured": false,
            "status": "unconfigured",
            "message": "Set OPENTUNES_MUSIC_DIR to the read-only source music directory."
        })));
    };

    let canonical_root = match fs::canonicalize(root) {
        Ok(path) if path.is_dir() => path,
        Ok(_) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "music_root_unavailable",
                "The configured music root is not a directory.",
            ));
        }
        Err(error) => {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "music_root_unavailable",
                error.to_string(),
            ));
        }
    };
    let root_key = canonical_root.to_string_lossy().into_owned();
    let store = state.store.lock().await;
    let active_generation_id = store.active_generation_id(&root_key).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            error.to_string(),
        )
    })?;
    let (active_status, file_count, issue_count) = if let Some(id) = active_generation_id.as_deref()
    {
        let status = store.generation_status(id).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?;
        let files = store.generation_file_count(id).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?;
        let issues = store.generation_issue_count(id).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?;
        (status, files, issues)
    } else {
        (None, 0, 0)
    };

    Ok(Json(json!({
        "configured": true,
        "status": if active_generation_id.is_some() { "ready" } else { "not_scanned" },
        "root": root_key,
        "active_generation_id": active_generation_id,
        "active_generation_status": active_status,
        "file_count": file_count,
        "issue_count": issue_count
    })))
}

async fn scan_library(State(state): State<AppState>) -> std::result::Result<Json<Value>, ApiError> {
    let root = state.music_root.clone().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_not_configured",
            "Set OPENTUNES_MUSIC_DIR to the read-only source music directory.",
        )
    })?;

    // Metadata probing invokes ffprobe/ffmpeg and can be expensive. Keep it off
    // the async executor, and never hold the database mutex during traversal.
    let outcome = spawn_blocking(move || scan_with_metadata(&root))
        .await
        .map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "scan_task_failed",
                error.to_string(),
            )
        })?
        .map_err(|error| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "music_root_unavailable",
                error.to_string(),
            )
        })?;

    let root_key = outcome.root.to_string_lossy().into_owned();
    let complete = outcome.is_complete();
    let file_count = outcome.files.len();
    let issue_count = outcome.issues.len();
    let issues: Vec<Value> = outcome
        .issues
        .iter()
        .map(|issue| {
            json!({
                "path": issue.path.to_string_lossy(),
                "message": issue.message
            })
        })
        .collect();
    let started_at = timestamp();
    let completed_at = timestamp();

    let mut store = state.store.lock().await;
    let generation_id = store
        .persist_scan_generation(&root_key, &started_at, &completed_at, &outcome)
        .map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?;
    // Only a complete, active generation may change the normalized catalog.
    // Reconciliation is transactional and preserves stable entity identities.
    let reconciliation = if complete {
        let summary = store
            .reconcile_active_generation(&root_key, &generation_id, &timestamp())
            .map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "catalog_reconciliation_failed",
                    error.to_string(),
                )
            })?;
        Some(json!({
            "files_seen": summary.files_seen,
            "artists_created": summary.artists_created,
            "albums_created": summary.albums_created,
            "tracks_created": summary.tracks_created,
            "tracks_reused": summary.tracks_reused,
            "files_removed": summary.files_removed,
            "tracks_marked_missing": summary.tracks_marked_missing
        }))
    } else {
        None
    };
    let active_generation_id = store.active_generation_id(&root_key).map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            error.to_string(),
        )
    })?;

    Ok(Json(json!({
        "generation_id": generation_id,
        "root": root_key,
        "complete": complete,
        "status": if complete { "completed" } else { "failed" },
        "file_count": file_count,
        "issue_count": issue_count,
        "issues": issues,
        "active_generation_id": active_generation_id,
        "promoted": complete,
        "reconciliation": reconciliation
    })))
}

async fn pair_device(
    State(state): State<AppState>,
    Json(request): Json<PairDeviceRequest>,
) -> std::result::Result<(StatusCode, Json<Value>), ApiError> {
    let udid = request.udid.trim();
    if udid.is_empty() || udid.len() > 512 || udid.chars().any(char::is_control) {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_udid",
            "udid must contain 1..=512 non-control characters",
        ));
    }

    // The USB handshake runs without holding the SQLite mutex. No durable
    // device record is created until the transport has verified and saved
    // the pairing record through usbmuxd.
    let paired = pair_usb_device(udid, &state.pairing)
        .await
        .map_err(pairing_api_error)?;

    let identity = DeviceIdentity::from_transport_identifier(&paired.udid).map_err(|error| {
        ApiError::new(
            StatusCode::BAD_GATEWAY,
            "device_identity_error",
            error.to_string(),
        )
    })?;
    let mut store = state.store.lock().await;
    let device = DeviceManager::register(
        &mut store,
        &identity,
        paired.device_name.as_deref(),
        &timestamp(),
    )
    .map_err(|error| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "store_error",
            error.to_string(),
        )
    })?;

    if device.pairing_state != "paired" {
        DeviceManager::confirm_paired(&mut store, &device.id, &timestamp()).map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "pairing_state_error",
                error.to_string(),
            )
        })?;
    }

    let device = store
        .device_by_id(&device.id)
        .map_err(|error| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "device_missing",
                "paired device disappeared from the state store",
            )
        })?;

    Ok((
        StatusCode::OK,
        Json(
            json!({ "device": device_json(&device), "pairing": { "transport": "usb", "verified": true } }),
        ),
    ))
}

fn pairing_api_error(error: UsbPairingError) -> ApiError {
    match error {
        UsbPairingError::TrustRequired => ApiError::new(
            StatusCode::CONFLICT,
            "trust_required",
            "Unlock the iPhone, accept the Trust This Computer prompt, then retry.",
        ),
        UsbPairingError::UserDenied => ApiError::new(
            StatusCode::FORBIDDEN,
            "pairing_denied",
            "Pairing was denied on the iPhone.",
        ),
        UsbPairingError::PasscodeRequired => ApiError::new(
            StatusCode::LOCKED,
            "passcode_required",
            "Unlock the iPhone with its passcode, then retry pairing.",
        ),
        other => ApiError::new(
            StatusCode::BAD_GATEWAY,
            "usb_pairing_failed",
            other.to_string(),
        ),
    }
}

fn device_json(device: &DeviceRecord) -> Value {
    json!({
        "id": device.id,
        "display_name": device.display_name,
        "pairing_state": device.pairing_state,
        "last_seen_at": device.last_seen_at,
        "created_at": device.created_at,
        "updated_at": device.updated_at
    })
}

fn load_or_create_host_id(data_dir: &Path) -> AnyResult<String> {
    let path = data_dir.join("host-id");
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            let host_id = Uuid::new_v4().hyphenated().to_string().to_uppercase();
            file.write_all(host_id.as_bytes())
                .with_context(|| format!("writing host identity {}", path.display()))?;
            file.sync_all()
                .with_context(|| format!("syncing host identity {}", path.display()))?;
            Ok(host_id)
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            let mut file = OpenOptions::new()
                .read(true)
                .open(&path)
                .with_context(|| format!("reading host identity {}", path.display()))?;
            let mut host_id = String::new();
            file.read_to_string(&mut host_id)
                .with_context(|| format!("reading host identity {}", path.display()))?;
            let parsed = Uuid::parse_str(host_id.trim())
                .map_err(|_| anyhow!("{} does not contain a valid UUID", path.display()))?;
            Ok(parsed.hyphenated().to_string().to_uppercase())
        }
        Err(error) => {
            Err(error).with_context(|| format!("creating host identity {}", path.display()))
        }
    }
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
    fn host_identity_is_created_once_and_reused() {
        let dir = env::temp_dir().join(format!("opentunes-host-id-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let first = load_or_create_host_id(&dir).unwrap();
        let second = load_or_create_host_id(&dir).unwrap();

        assert_eq!(first, second);
        assert_eq!(
            Uuid::parse_str(&first)
                .unwrap()
                .hyphenated()
                .to_string()
                .to_uppercase(),
            first
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn invalid_persisted_host_identity_fails_closed() {
        let dir = env::temp_dir().join(format!("opentunes-invalid-host-id-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("host-id"), "not-a-uuid").unwrap();

        assert!(load_or_create_host_id(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn scan_endpoint_requires_an_explicit_music_root() {
        let state = AppState {
            store: Arc::new(Mutex::new(StateStore::in_memory().unwrap())),
            pairing: UsbPairingConfig {
                host_id: "00000000-0000-0000-0000-000000000001".to_owned(),
                host_name: Some("OpenTunes".to_owned()),
            },
            music_root: None,
        };

        let error = scan_library(State(state)).await.unwrap_err();

        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.code, "music_root_not_configured");
    }

    #[tokio::test]
    async fn complete_empty_scan_is_promoted_as_active_generation() {
        let root = env::temp_dir().join(format!("opentunes-empty-library-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let state = AppState {
            store: Arc::new(Mutex::new(StateStore::in_memory().unwrap())),
            pairing: UsbPairingConfig {
                host_id: "00000000-0000-0000-0000-000000000001".to_owned(),
                host_name: Some("OpenTunes".to_owned()),
            },
            music_root: Some(root.clone()),
        };

        let response = scan_library(State(state.clone())).await.unwrap();
        assert_eq!(response.0["complete"], true);
        assert_eq!(response.0["file_count"], 0);
        assert_eq!(response.0["promoted"], true);
        assert_eq!(response.0["reconciliation"]["files_seen"], 0);
        assert_eq!(response.0["reconciliation"]["tracks_created"], 0);

        let root_key = fs::canonicalize(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let active = state
            .store
            .lock()
            .await
            .active_generation_id(&root_key)
            .unwrap();
        assert_eq!(active.as_deref(), response.0["generation_id"].as_str());
        fs::remove_dir_all(root).unwrap();
    }
}
