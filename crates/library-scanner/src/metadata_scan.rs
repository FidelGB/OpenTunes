//! Complete library scans enriched with metadata and decoded-audio fingerprints.
//!
//! Metadata extraction failures are scan issues. A caller may only promote an
//! outcome when every directory traversal and every media probe succeeded.

use std::path::{Path, PathBuf};

use crate::{AudioMetadata, DiscoveredFile, MetadataError, ScanError, ScanIssue, scan};

/// One discovered source file together with its extracted media metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedAudioFile {
    pub discovered: DiscoveredFile,
    pub metadata: AudioMetadata,
}

/// A metadata-enriched scan. Any traversal or probe issue makes it incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataScanOutcome {
    pub root: PathBuf,
    pub files: Vec<ScannedAudioFile>,
    pub issues: Vec<ScanIssue>,
}

impl MetadataScanOutcome {
    /// True only when traversal and metadata extraction both completed fully.
    pub fn is_complete(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Traverse a library and extract metadata plus decoded-audio fingerprints.
///
/// Requires `ffprobe` and `ffmpeg` on PATH. This function is read-only.
/// Partial observations are returned for diagnostics, but must never be
/// treated as an authoritative snapshot or used to infer deletions.
pub fn scan_with_metadata(root: impl AsRef<Path>) -> Result<MetadataScanOutcome, ScanError> {
    scan_with_probe(root.as_ref(), |path| crate::probe_file(path))
}

fn scan_with_probe(
    root: &Path,
    mut probe: impl FnMut(&Path) -> Result<AudioMetadata, MetadataError>,
) -> Result<MetadataScanOutcome, ScanError> {
    let traversal = scan(root)?;
    let mut files = Vec::with_capacity(traversal.files.len());
    let mut issues = traversal.issues;

    for discovered in traversal.files {
        let absolute_path = traversal.root.join(&discovered.relative_path);
        match probe(&absolute_path) {
            Ok(metadata) => files.push(ScannedAudioFile {
                discovered,
                metadata,
            }),
            Err(error) => issues.push(ScanIssue {
                path: discovered.relative_path,
                message: format!("metadata extraction failed: {error}"),
            }),
        }
    }

    issues.sort_by(|left, right| left.path.cmp(&right.path));

    Ok(MetadataScanOutcome {
        root: traversal.root,
        files,
        issues,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::Path,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "opentunes-metadata-scan-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn metadata() -> AudioMetadata {
        AudioMetadata {
            title: Some("Track".to_owned()),
            artist: Some("Track Artist".to_owned()),
            album_artist: Some("Album Artist".to_owned()),
            album: Some("Album".to_owned()),
            track_number: Some(1),
            disc_number: Some(1),
            duration_ms: Some(42_000),
            audio_fingerprint_sha256: "a".repeat(64),
        }
    }

    #[test]
    fn enriches_every_discovered_file_when_probes_succeed() {
        let root = TestDir::new();
        fs::write(root.path().join("one.mp3"), b"audio").unwrap();
        fs::write(root.path().join("two.flac"), b"audio").unwrap();

        let outcome = scan_with_probe(root.path(), |_| Ok(metadata())).unwrap();

        assert!(outcome.is_complete(), "issues: {:?}", outcome.issues);
        assert_eq!(outcome.files.len(), 2);
        assert_eq!(
            outcome.files[0].metadata.artist.as_deref(),
            Some("Track Artist")
        );
        assert_eq!(
            outcome.files[1].metadata.album_artist.as_deref(),
            Some("Album Artist")
        );
    }

    #[test]
    fn any_metadata_failure_makes_the_entire_scan_incomplete() {
        let root = TestDir::new();
        fs::write(root.path().join("good.mp3"), b"audio").unwrap();
        fs::write(root.path().join("broken.flac"), b"not valid media").unwrap();

        let outcome = scan_with_probe(root.path(), |path| {
            if path.file_name().is_some_and(|name| name == "broken.flac") {
                Err(MetadataError::CommandFailed {
                    program: "ffmpeg".to_owned(),
                    stderr: "invalid media".to_owned(),
                })
            } else {
                Ok(metadata())
            }
        })
        .unwrap();

        assert!(!outcome.is_complete());
        assert_eq!(outcome.files.len(), 1);
        assert_eq!(outcome.issues.len(), 1);
        assert_eq!(outcome.issues[0].path, PathBuf::from("broken.flac"));
        assert!(outcome.issues[0].message.contains("invalid media"));
    }

    #[test]
    fn empty_library_is_a_complete_metadata_scan() {
        let root = TestDir::new();

        let outcome = scan_with_probe(root.path(), |_| unreachable!("no files to probe")).unwrap();

        assert!(outcome.is_complete());
        assert!(outcome.files.is_empty());
    }
}
