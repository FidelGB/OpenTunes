//! Safe parsing of local M3U/M3U8 playlist files.
//!
//! Parsing preserves entry order and duplicates. It never opens referenced
//! media files and never resolves a path outside the configured library root.

use std::path::{Component, Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistFormat {
    M3u,
    M3u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistEntry {
    /// Original path text from the playlist, retained for diagnostics/round trips.
    pub source_entry: String,
    /// Path relative to the configured music root when safely resolvable.
    pub relative_path: PathBuf,
    /// Optional EXTINF duration in seconds; -1 is represented as None.
    pub duration_seconds: Option<u64>,
    /// Optional display title from EXTINF.
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPlaylist {
    pub format: PlaylistFormat,
    pub entries: Vec<PlaylistEntry>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PlaylistParseError {
    #[error("playlist is not valid UTF-8")]
    InvalidUtf8,
    #[error("playlist path must be relative to the music root")]
    InvalidPlaylistPath,
    #[error("unsupported HLS playlist tag on line {line}")]
    UnsupportedHls { line: usize },
    #[error("invalid EXTINF duration on line {line}")]
    InvalidDuration { line: usize },
    #[error("EXTINF metadata on line {line} has no following entry")]
    DanglingExtinf { line: usize },
    #[error("entry on line {line} is not a safe relative local path")]
    UnsafeEntry { line: usize },
}

/// Parse UTF-8 M3U or M3U8 bytes. Both formats are decoded strictly as UTF-8;
/// legacy code pages are deliberately not guessed. Relative entries are
/// resolved against the playlist's directory, then normalized beneath root.
pub fn parse_playlist(
    bytes: &[u8],
    format: PlaylistFormat,
    playlist_relative_path: &Path,
) -> Result<ParsedPlaylist, PlaylistParseError> {
    let text = std::str::from_utf8(bytes).map_err(|_| PlaylistParseError::InvalidUtf8)?;
    let playlist_components = safe_relative_components(playlist_relative_path)
        .filter(|components| !components.is_empty())
        .ok_or(PlaylistParseError::InvalidPlaylistPath)?;
    let playlist_dir = &playlist_components[..playlist_components.len() - 1];
    let mut entries = Vec::new();
    let mut pending_extinf: Option<(usize, Option<u64>, Option<String>)> = None;

    for (index, raw_line) in text.lines().enumerate() {
        let line_number = index + 1;
        let mut line = raw_line.trim();
        if index == 0 {
            line = line.trim_start_matches('\u{feff}');
        }
        line = line.trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with("#EXT-X-") {
            return Err(PlaylistParseError::UnsupportedHls { line: line_number });
        }
        if let Some(value) = line.strip_prefix("#EXTINF:") {
            if let Some((previous_line, _, _)) = pending_extinf.take() {
                return Err(PlaylistParseError::DanglingExtinf {
                    line: previous_line,
                });
            }
            let (duration, title) = value
                .split_once(',')
                .map_or((value, None), |(duration, title)| {
                    (duration, Some(title.trim().to_owned()))
                });
            let parsed_duration = duration
                .trim()
                .parse::<i64>()
                .map_err(|_| PlaylistParseError::InvalidDuration { line: line_number })?;
            if parsed_duration < -1 {
                return Err(PlaylistParseError::InvalidDuration { line: line_number });
            }
            pending_extinf = Some((
                line_number,
                (parsed_duration >= 0).then_some(parsed_duration as u64),
                title.filter(|title| !title.is_empty()),
            ));
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        let relative_path = resolve_entry(playlist_dir, line)
            .ok_or(PlaylistParseError::UnsafeEntry { line: line_number })?;
        let (_, duration_seconds, title) =
            pending_extinf.take().unwrap_or((line_number, None, None));
        entries.push(PlaylistEntry {
            source_entry: line.to_owned(),
            relative_path,
            duration_seconds,
            title,
        });
    }

    if let Some((line, _, _)) = pending_extinf {
        return Err(PlaylistParseError::DanglingExtinf { line });
    }

    Ok(ParsedPlaylist { format, entries })
}

fn safe_relative_components(path: &Path) -> Option<Vec<String>> {
    if path.as_os_str().is_empty() || path.is_absolute() {
        return None;
    }
    let mut components = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(value) => {
                let value = value.to_str()?;
                if value.is_empty() {
                    return None;
                }
                components.push(value.to_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(components)
}

fn resolve_entry(playlist_dir: &[String], entry: &str) -> Option<PathBuf> {
    // URI schemes, absolute paths, Windows drive paths, and UNC paths are not
    // local library-relative references and must never escape the root.
    if entry.is_empty()
        || entry.starts_with('/')
        || entry.starts_with('\\')
        || entry.contains('\\')
        || entry.contains(':')
        || entry.chars().any(char::is_control)
    {
        return None;
    }

    let mut components = playlist_dir.to_vec();
    for part in entry.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                components.pop()?;
            }
            value => components.push(value.to_owned()),
        }
    }
    if components.is_empty() {
        return None;
    }
    Some(components.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_utf8_m3u8_with_bom_extinf_and_crlf() {
        let input = "\u{feff}#EXTM3U\r\n#EXTINF:213,Artist - Canción\r\nAlbum/01 canción.flac\r\n";
        let parsed = parse_playlist(
            input.as_bytes(),
            PlaylistFormat::M3u8,
            Path::new("Playlists/Favorites.m3u8"),
        )
        .unwrap();

        assert_eq!(parsed.entries.len(), 1);
        assert_eq!(parsed.entries[0].source_entry, "Album/01 canción.flac");
        assert_eq!(
            parsed.entries[0].relative_path,
            PathBuf::from("Playlists/Album/01 canción.flac")
        );
        assert_eq!(parsed.entries[0].duration_seconds, Some(213));
        assert_eq!(parsed.entries[0].title.as_deref(), Some("Artist - Canción"));
    }

    #[test]
    fn resolves_entries_from_a_root_level_playlist() {
        let parsed = parse_playlist(
            b"Music/track.mp3\n",
            PlaylistFormat::M3u,
            Path::new("mix.m3u"),
        )
        .unwrap();
        assert_eq!(
            parsed.entries[0].relative_path,
            PathBuf::from("Music/track.mp3")
        );
    }

    #[test]
    fn preserves_order_and_duplicate_entries() {
        let input = "#EXTM3U\n../01.mp3\n../02.mp3\n../01.mp3\n";
        let parsed = parse_playlist(
            input.as_bytes(),
            PlaylistFormat::M3u,
            Path::new("lists/mix.m3u"),
        )
        .unwrap();

        let paths: Vec<_> = parsed
            .entries
            .iter()
            .map(|entry| &entry.relative_path)
            .collect();
        assert_eq!(
            paths,
            [
                &PathBuf::from("01.mp3"),
                &PathBuf::from("02.mp3"),
                &PathBuf::from("01.mp3")
            ]
        );
    }

    #[test]
    fn rejects_paths_that_escape_the_music_root() {
        let input = "../../../etc/passwd\n";
        let error = parse_playlist(
            input.as_bytes(),
            PlaylistFormat::M3u,
            Path::new("lists/mix.m3u"),
        )
        .unwrap_err();

        assert_eq!(error, PlaylistParseError::UnsafeEntry { line: 1 });
    }

    #[test]
    fn rejects_absolute_and_remote_uri_entries() {
        for entry in [
            "/etc/passwd",
            "file:///music/song.mp3",
            "https://example.test/a.mp3",
            "C:/Music/a.mp3",
        ] {
            let error = parse_playlist(
                format!("{entry}\n").as_bytes(),
                PlaylistFormat::M3u,
                Path::new("mix.m3u"),
            )
            .unwrap_err();
            assert_eq!(error, PlaylistParseError::UnsafeEntry { line: 1 });
        }
    }

    #[test]
    fn rejects_hls_instead_of_treating_segments_as_music_tracks() {
        let error = parse_playlist(
            b"#EXTM3U\n#EXT-X-TARGETDURATION:10\nsegment.ts\n",
            PlaylistFormat::M3u8,
            Path::new("mix.m3u8"),
        )
        .unwrap_err();

        assert_eq!(error, PlaylistParseError::UnsupportedHls { line: 2 });
    }

    #[test]
    fn rejects_invalid_utf8_and_malformed_extinf() {
        assert_eq!(
            parse_playlist(&[0xff, 0xfe], PlaylistFormat::M3u8, Path::new("mix.m3u8")),
            Err(PlaylistParseError::InvalidUtf8)
        );
        assert_eq!(
            parse_playlist(
                b"#EXTINF:many,Title\nsong.mp3\n",
                PlaylistFormat::M3u,
                Path::new("mix.m3u")
            ),
            Err(PlaylistParseError::InvalidDuration { line: 1 })
        );
    }

    #[test]
    fn extinf_minus_one_means_unknown_duration() {
        let parsed = parse_playlist(
            b"#EXTINF:-1,Unknown length\nsong.mp3\n",
            PlaylistFormat::M3u,
            Path::new("mix.m3u"),
        )
        .unwrap();

        assert_eq!(parsed.entries[0].duration_seconds, None);
        assert_eq!(parsed.entries[0].title.as_deref(), Some("Unknown length"));
    }

    #[test]
    fn rejects_playlist_paths_outside_the_root() {
        assert_eq!(
            parse_playlist(b"song.mp3\n", PlaylistFormat::M3u, Path::new("../mix.m3u")),
            Err(PlaylistParseError::InvalidPlaylistPath)
        );
    }

    #[test]
    fn empty_playlist_is_valid() {
        let parsed = parse_playlist(
            b"#EXTM3U\n# generated by OpenTunes\n",
            PlaylistFormat::M3u,
            Path::new("mix.m3u"),
        )
        .unwrap();
        assert!(parsed.entries.is_empty());
    }
}
