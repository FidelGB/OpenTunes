//! Read-only HTTP API for imported playlist snapshots.
use crate::AppState;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use state_store::{PlaylistRecord, PlaylistTrackRecord};
use std::fmt::Display;

#[derive(Debug)]
pub(crate) struct PlaylistReadApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl PlaylistReadApiError {
    fn store(error: impl Display) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "store_error",
            message: error.to_string(),
        }
    }
}

impl IntoResponse for PlaylistReadApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response()
    }
}

pub(crate) async fn list_playlists(
    State(state): State<AppState>,
) -> Result<Json<Value>, PlaylistReadApiError> {
    let store = state.store.lock().await;
    let playlists = store
        .list_playlists()
        .map_err(PlaylistReadApiError::store)?;
    let playlists: Vec<Value> = playlists.iter().map(playlist_json).collect();
    Ok(Json(json!({ "playlists": playlists })))
}

pub(crate) async fn get_playlist(
    State(state): State<AppState>,
    Path(playlist_id): Path<String>,
) -> Result<Json<Value>, PlaylistReadApiError> {
    let store = state.store.lock().await;
    let detail = store
        .get_playlist(&playlist_id)
        .map_err(PlaylistReadApiError::store)?
        .ok_or_else(|| PlaylistReadApiError {
            status: StatusCode::NOT_FOUND,
            code: "playlist_not_found",
            message: format!("Playlist {playlist_id} was not found."),
        })?;

    let entries: Vec<Value> = detail.entries.iter().map(entry_json).collect();
    Ok(Json(json!({
        "playlist": playlist_json(&detail.playlist),
        "entries": entries
    })))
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
