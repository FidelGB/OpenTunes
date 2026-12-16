//! HTTP endpoint for safe, read-only import of local M3U/M3U8 files.
use crate::AppState;
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use playlist_engine::{PlaylistFormat, parse_playlist};
use serde::Deserialize;
use serde_json::{Value, json};
use state_store::PlaylistImportEntry;
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[derive(Debug, Deserialize)]
pub(crate) struct ImportPlaylistRequest {
    relative_path: String,
}

#[derive(Debug)]
pub(crate) struct PlaylistApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl PlaylistApiError {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl IntoResponse for PlaylistApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({ "error": { "code": self.code, "message": self.message } })),
        )
            .into_response()
    }
}

pub(crate) async fn import_playlist(
    State(state): State<AppState>,
    Json(request): Json<ImportPlaylistRequest>,
) -> Result<(StatusCode, Json<Value>), PlaylistApiError> {
    let root = state.music_root.as_ref().ok_or_else(|| {
        PlaylistApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_not_configured",
            "Set OPENTUNES_MUSIC_DIR to the read-only source music directory.",
        )
    })?;
    let relative = PathBuf::from(request.relative_path.trim());
    if !is_safe_relative_path(&relative) {
        return Err(PlaylistApiError::new(
            StatusCode::BAD_REQUEST,
            "invalid_playlist_path",
            "relative_path must be a normalized path inside the configured music root.",
        ));
    }

    let format = match relative
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("m3u") => PlaylistFormat::M3u,
        Some("m3u8") => PlaylistFormat::M3u8,
        _ => {
            return Err(PlaylistApiError::new(
                StatusCode::BAD_REQUEST,
                "unsupported_playlist_format",
                "Only .m3u and .m3u8 playlists are supported.",
            ));
        }
    };

    let canonical_root = fs::canonicalize(root).map_err(|error| {
        PlaylistApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_unavailable",
            error.to_string(),
        )
    })?;
    if !canonical_root.is_dir() {
        return Err(PlaylistApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "music_root_unavailable",
            "The configured music root is not a directory.",
        ));
    }

    let source_path = fs::canonicalize(canonical_root.join(&relative)).map_err(|error| {
        PlaylistApiError::new(
            StatusCode::NOT_FOUND,
            "playlist_not_found",
            error.to_string(),
        )
    })?;
    if !source_path.starts_with(&canonical_root) {
        return Err(PlaylistApiError::new(
            StatusCode::FORBIDDEN,
            "playlist_outside_music_root",
            "The playlist resolves outside the configured music root.",
        ));
    }
    if !source_path.is_file() {
        return Err(PlaylistApiError::new(
            StatusCode::BAD_REQUEST,
            "playlist_not_a_file",
            "The requested playlist path is not a file.",
        ));
    }

    let relative_text = relative
        .to_str()
        .ok_or_else(|| {
            PlaylistApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_playlist_path",
                "Playlist path must be valid UTF-8.",
            )
        })?
        .replace('\\', "/");
    let bytes = fs::read(&source_path).map_err(|error| {
        PlaylistApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "playlist_read_failed",
            error.to_string(),
        )
    })?;
    let parsed = parse_playlist(&bytes, format, &relative).map_err(|error| {
        PlaylistApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_playlist",
            error.to_string(),
        )
    })?;

    let entries: Vec<PlaylistImportEntry> = parsed
        .entries
        .into_iter()
        .map(|entry| PlaylistImportEntry {
            source_entry: entry.source_entry,
            relative_path: entry.relative_path.to_string_lossy().replace('\\', "/"),
            display_title: entry.title,
            duration_seconds: entry.duration_seconds,
        })
        .collect();

    let name = relative
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Playlist");
    let source_hash = source_fingerprint(&bytes);
    let format_name = match format {
        PlaylistFormat::M3u => "m3u",
        PlaylistFormat::M3u8 => "m3u8",
    };
    let mut store = state.store.lock().await;
    let summary = store
        .import_playlist(
            &canonical_root.to_string_lossy(),
            name,
            &relative_text,
            format_name,
            &source_hash,
            &entries,
            &timestamp(),
        )
        .map_err(|error| {
            PlaylistApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "store_error",
                error.to_string(),
            )
        })?;

    Ok((
        StatusCode::OK,
        Json(json!({
            "playlist": {
                "id": summary.id,
                "name": summary.name,
                "source_relative_path": summary.source_relative_path,
                "entry_count": summary.entry_count,
                "resolved_count": summary.resolved_count,
                "missing_count": summary.missing_count,
                "parse_status": "valid",
                "source_hash": source_hash
            }
        })),
    ))
}

fn is_safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.is_absolute()
        && !path.to_string_lossy().contains('\\')
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn source_fingerprint(bytes: &[u8]) -> String {
    // Stable FNV-1a fingerprint for change detection, not a security digest.
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("fnv1a64:{hash:016x}")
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
    fn rejects_absolute_and_parent_relative_playlist_paths() {
        assert!(!is_safe_relative_path(Path::new("/music/list.m3u")));
        assert!(!is_safe_relative_path(Path::new("../list.m3u")));
        assert!(!is_safe_relative_path(Path::new("folder/../list.m3u")));
        assert!(is_safe_relative_path(Path::new("Playlists/list.m3u")));
    }

    #[test]
    fn source_fingerprint_is_stable_and_content_sensitive() {
        assert_eq!(
            source_fingerprint(b"playlist"),
            source_fingerprint(b"playlist")
        );
        assert_ne!(
            source_fingerprint(b"playlist"),
            source_fingerprint(b"other")
        );
    }
}
