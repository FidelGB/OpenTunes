//! Metadata extraction and decoded-audio fingerprinting via FFmpeg tools.
//!
//! ffprobe supplies container metadata; ffmpeg decodes the first audio stream
//! to a SHA-256 hash. This is an exact decoded-PCM fingerprint, not a perceptual
//! fingerprint. Neither command modifies the source file.

use std::{path::Path, process::Command};

use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioMetadata {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album_artist: Option<String>,
    pub album: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub duration_ms: Option<u64>,
    pub audio_fingerprint_sha256: String,
}

#[derive(Debug, Error)]
pub enum MetadataError {
    #[error("failed to execute {program}: {source}")]
    Execute {
        program: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{program} exited unsuccessfully: {stderr}")]
    CommandFailed { program: String, stderr: String },
    #[error("ffprobe returned invalid JSON: {0}")]
    InvalidProbeJson(#[from] serde_json::Error),
    #[error("ffmpeg returned an invalid SHA-256 fingerprint: {0}")]
    InvalidFingerprint(String),
}

/// Extract common tags and calculate a SHA-256 fingerprint of decoded audio.
///
/// Requires ffprobe and ffmpeg on PATH. The source media is opened read-only.
/// Multi-stream files currently use the first audio stream.
pub fn probe_file(path: impl AsRef<Path>) -> Result<AudioMetadata, MetadataError> {
    probe_file_with_tools(path.as_ref(), "ffprobe", "ffmpeg")
}

fn probe_file_with_tools(
    path: &Path,
    ffprobe: &str,
    ffmpeg: &str,
) -> Result<AudioMetadata, MetadataError> {
    let probe = Command::new(ffprobe)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration:format_tags=title,artist,album_artist,album,track,disc",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .map_err(|source| MetadataError::Execute {
            program: ffprobe.to_owned(),
            source,
        })?;

    if !probe.status.success() {
        return Err(MetadataError::CommandFailed {
            program: ffprobe.to_owned(),
            stderr: String::from_utf8_lossy(&probe.stderr).trim().to_owned(),
        });
    }

    let document: Value = serde_json::from_slice(&probe.stdout)?;
    let format = document.get("format").unwrap_or(&Value::Null);
    let tags = format.get("tags").unwrap_or(&Value::Null);
    let duration_ms = format
        .get("duration")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(|seconds| (seconds * 1000.0).round() as u64);

    let fingerprint = Command::new(ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-f", "hash", "-hash", "sha256", "-"])
        .output()
        .map_err(|source| MetadataError::Execute {
            program: ffmpeg.to_owned(),
            source,
        })?;

    if !fingerprint.status.success() {
        return Err(MetadataError::CommandFailed {
            program: ffmpeg.to_owned(),
            stderr: String::from_utf8_lossy(&fingerprint.stderr)
                .trim()
                .to_owned(),
        });
    }

    let fingerprint_text = String::from_utf8_lossy(&fingerprint.stdout);
    let hash = fingerprint_text
        .trim()
        .strip_prefix("SHA256=")
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| MetadataError::InvalidFingerprint(fingerprint_text.trim().to_owned()))?
        .to_ascii_lowercase();

    Ok(AudioMetadata {
        title: tag(tags, "title"),
        artist: tag(tags, "artist"),
        album_artist: tag(tags, "album_artist").or_else(|| tag(tags, "albumartist")),
        album: tag(tags, "album"),
        track_number: tag(tags, "track").as_deref().and_then(parse_index),
        disc_number: tag(tags, "disc").as_deref().and_then(parse_index),
        duration_ms,
        audio_fingerprint_sha256: hash,
    })
}

fn tag(tags: &Value, wanted: &str) -> Option<String> {
    let object = tags.as_object()?;
    object
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
        .and_then(|(_, value)| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_index(value: &str) -> Option<u32> {
    value
        .split('/')
        .next()
        .and_then(|number| number.trim().parse::<u32>().ok())
        .filter(|number| *number > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_common_tags_case_insensitively() {
        let tags = serde_json::json!({
            "TITLE": "Song",
            "Artist": "Track Artist",
            "ALBUM_ARTIST": "Album Artist",
            "album": "Record",
            "track": "3/12",
            "DISC": "2/2"
        });

        assert_eq!(tag(&tags, "title").as_deref(), Some("Song"));
        assert_eq!(tag(&tags, "artist").as_deref(), Some("Track Artist"));
        assert_eq!(tag(&tags, "album_artist").as_deref(), Some("Album Artist"));
        assert_eq!(tag(&tags, "album").as_deref(), Some("Record"));
        assert_eq!(parse_index("3/12"), Some(3));
        assert_eq!(parse_index("2"), Some(2));
        assert_eq!(parse_index("0/12"), None);
        assert_eq!(parse_index("unknown"), None);
    }

    #[test]
    fn parses_duration_without_accepting_invalid_values() {
        let parse = |value: &str| {
            value
                .parse::<f64>()
                .ok()
                .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
                .map(|seconds| (seconds * 1000.0).round() as u64)
        };

        assert_eq!(parse("123.456"), Some(123_456));
        assert_eq!(parse("-1"), None);
        assert_eq!(parse("nan"), None);
    }
}
