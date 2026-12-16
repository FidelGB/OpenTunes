//! HTTP API for device registration and USB pairing.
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
use tokio::{net::TcpListener, sync::Mutex};
use tracing_subscriber::EnvFilter;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    store: Arc<Mutex<StateStore>>,
    pairing: UsbPairingConfig,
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

    let state = AppState {
        store: Arc::new(Mutex::new(store)),
        pairing: UsbPairingConfig {
            host_id,
            host_name: Some("OpenTunes".to_owned()),
        },
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/api/devices", get(list_devices))
        .route("/api/devices/pair", post(pair_device))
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
}
