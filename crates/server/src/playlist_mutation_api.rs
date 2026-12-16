//! Mutation API for OpenTunes-owned, catalog-backed playlists.
//!
//! File-backed M3U/M3U8 imports remain read-only here. These endpoints mutate
//! only playlist rows and ordered references in SQLite; they never write
//! source media, playlist files, or connected devices.
use crate::AppState;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use state_store::{PlaylistDetail, PlaylistRecord, PlaylistTrackRecord, StoreError};
use std::fmt::Display;

#[derive(Debug, Deserialize)]
pub(crate) struct CreateNativePlaylistRequest {
    name: String,
    #[serde(default)]
    track_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct UpdateNativePlaylistRequest {
    name: Option<String>,
    track_ids: Option<Vec<String>>,
}

#[derive(Debug)]
pub(crate) struct PlaylistMutationApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl PlaylistMutationApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn store(error: StoreError) -> Self {
        match error {
            StoreError::PlaylistNotFound { playlist_id } => Self::new(
                StatusCode::NOT_FOUND,
                "playlist_not_found",
                format!("Playlist {playlist_id} was not found."),
            ),
            StoreError::PlaylistReadOnly { playlist_id } => Self::new(
                StatusCode::CONFLICT,
                "playlist_read_only",
                format!(
                    "Playlist {playlist_id} is imported from a source file and cannot be edited here."
                ),
            ),
            StoreError::PlaylistTrackNotAvailable { track_id } => Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "track_not_available",
                format!("Track {track_id} is not available in the scanned catalog."),
            ),
            other => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                other.to_string(),
            ),
        }
    }
}

impl IntoResponse for PlaylistMutationApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response()
    }
}

pub(crate) async fn create_native_playlist(
    State(state): State<AppState>,
    Json(request): Json<CreateNativePlaylistRequest>,
) -> Result<(StatusCode, Json<Value>), PlaylistMutationApiError> {
    let name = validate_name(&request.name)?;
    let mut store = state.store.lock().await;
    let detail = store
        .create_native_playlist(&name, &request.track_ids, &timestamp())
        .map_err(PlaylistMutationApiError::store)?;
    Ok((
        StatusCode::CREATED,
        Json(detail_json(&detail)),
    ))
}

pub(crate) async fn update_native_playlist(
    State(state): State<AppState>,
    Path(playlist_id): Path<String>,
    Json(request): Json<UpdateNativePlaylistRequest>,
) -> Result<Json<Value>, PlaylistMutationApiError> {
    if request.name.is_none() && request.track_ids.is_none() {
        return Err(PlaylistMutationApiError::new(
            StatusCode::BAD_REQUEST,
            "empty_playlist_update",
            "Provide name, track_ids, or both.",
        ));
    }
    let name = request.name.as_deref().map(validate_name).transpose()?;
    let mut store = state.store.lock().await;
    let detail = store
        .update_native_playlist(
            &playlist_id,
            name.as_deref(),
            request.track_ids.as_deref(),
            &timestamp(),
        )
        .map_err(PlaylistMutationApiError::store)?;
    Ok(Json(detail_json(&detail)))
}

pub(crate) async fn delete_native_playlist(
    State(state): State<AppState>,
    Path(playlist_id): Path<String>,
) -> Result<StatusCode, PlaylistMutationApiError> {
    let mut store = state.store.lock().await;
    store
        .delete_native_playlist(&playlist_id)
        .map_err(PlaylistMutationApiError::store)?;
    Ok(StatusCode::NO_CONTENT)
}

fn validate_name(name: &str) -> Result<String, PlaylistMutationApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 200 || name.chars().any(char::is_control) {
        return Err(PlaylistMutationApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_playlist_name",
            "Playlist name must contain 1 to 200 non-control characters.",
        ));
    }
    Ok(name.to_owned())
}

fn detail_json(detail: &PlaylistDetail) -> Value {
    let entries: Vec<Value> = detail.entries.iter().map(entry_json).collect();
    json!({
        "playlist": playlist_json(&detail.playlist),
        "entries": entries
    })
}

fn playlist_json(playlist: &PlaylistRecord) -> Value {
    json!({
        "id": playlist.id,
        "name": playlist.name,
        "source_relative_path": playlist.source_relative_path,
        "source_format": playlist.source_format,
        "parse_status": playlist.parse_status,
        "updated_at": playlist.updated_at,
        "entry_count": playlist.entry_count,
        "resolved_count": playlist.resolved_count,
        "missing_count": playlist.missing_count
    })
}

fn entry_json(entry: &PlaylistTrackRecord) -> Value {
    json!({
        "position": entry.position,
        "track_id": entry.track_id,
        "source_entry": entry.source_entry,
        "resolution_status": entry.resolution_status,
        "display_title": entry.display_title,
        "duration_seconds": entry.duration_seconds,
        "track": if entry.track_id.is_some() {
            Some(json!({
                "id": entry.track_id,
                "title": entry.track_title,
                "album": entry.album_title,
                "disc_number": entry.disc_number,
                "track_number": entry.track_number,
                "duration_ms": entry.duration_ms
            }))
        } else {
            None
        }
    })
}

fn timestamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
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
    fn playlist_names_are_trimmed_and_bounded() {
        assert_eq!(validate_name("  Favorites  ").unwrap(), "Favorites");
        assert!(validate_name("  ").is_err());
        assert!(validate_name(&"x".repeat(201)).is_err());
        assert!(validate_name("bad\\nname").is_err());
    }
}
