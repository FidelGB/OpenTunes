//! Safe, read-only discovery of audio files under a configured music root.
//!
//! A scan is only authoritative when `ScanOutcome::is_complete` is true.
//! Callers must never infer removals from an incomplete outcome.

mod media;
mod metadata_scan;

pub use media::{AudioMetadata, MetadataError, probe_file};
pub use metadata_scan::{MetadataScanOutcome, ScannedAudioFile, scan_with_metadata};

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};
use thiserror::Error;

/// Audio formats currently recognized by the source-library scanner.
const AUDIO_EXTENSIONS: &[&str] = &[
    "aac", "aif", "aiff", "alac", "flac", "m4a", "mp3", "ogg", "opus", "wav", "wma",
];

#[derive(Debug, Error)]
pub enum ScanError {
    #[error("music root does not exist or cannot be accessed: {path}: {source}")]
    OpenRoot {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("music root is not a directory: {0}")]
    RootNotDirectory(PathBuf),
    #[error("music root must not be a symbolic link: {0}")]
    RootIsSymlink(PathBuf),
}

/// A source audio file observed during a scan. Paths are relative to the
/// canonical scan root and are never used as permanent track identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredFile {
    pub relative_path: PathBuf,
    pub size_bytes: u64,
    pub modified_at: Option<SystemTime>,
}

/// A non-fatal traversal problem. Any issue makes the scan incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanIssue {
    pub path: PathBuf,
    pub message: String,
}

/// Result of one traversal. An incomplete result may contain useful
/// observations, but must not be promoted as a complete library snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOutcome {
    pub root: PathBuf,
    pub files: Vec<DiscoveredFile>,
    pub issues: Vec<ScanIssue>,
}

impl ScanOutcome {
    /// Whether every directory and entry in the traversed tree was inspected.
    pub fn is_complete(&self) -> bool {
        self.issues.is_empty()
    }
}

/// Traverse a music root without modifying it or following symbolic links.
///
/// Unsupported file types are ignored. Symlinks are intentionally skipped:
/// following them could escape the configured root or create traversal loops.
/// Errors below the root are collected and make the outcome incomplete;
/// callers must not treat missing observations from such a scan as deletions.
pub fn scan(root: impl AsRef<Path>) -> Result<ScanOutcome, ScanError> {
    let requested_root = root.as_ref();

    let root_metadata =
        fs::symlink_metadata(requested_root).map_err(|source| ScanError::OpenRoot {
            path: requested_root.to_path_buf(),
            source,
        })?;

    if root_metadata.file_type().is_symlink() {
        return Err(ScanError::RootIsSymlink(requested_root.to_path_buf()));
    }
    if !root_metadata.is_dir() {
        return Err(ScanError::RootNotDirectory(requested_root.to_path_buf()));
    }

    let canonical_root =
        fs::canonicalize(requested_root).map_err(|source| ScanError::OpenRoot {
            path: requested_root.to_path_buf(),
            source,
        })?;

    let mut pending_directories = vec![canonical_root.clone()];
    let mut files = Vec::new();
    let mut issues = Vec::new();

    while let Some(directory) = pending_directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) => {
                issues.push(ScanIssue {
                    path: relative_or_root(&canonical_root, &directory),
                    message: error.to_string(),
                });
                continue;
            }
        };

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    issues.push(ScanIssue {
                        path: relative_or_root(&canonical_root, &directory),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            let path = entry.path();

            // symlink_metadata is deliberate: metadata() follows symlinks.
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    issues.push(ScanIssue {
                        path: relative_or_root(&canonical_root, &path),
                        message: error.to_string(),
                    });
                    continue;
                }
            };

            if metadata.file_type().is_symlink() {
                continue;
            }

            if metadata.is_dir() {
                pending_directories.push(path);
                continue;
            }

            if !metadata.is_file() || !is_supported_audio(&path) {
                continue;
            }

            let relative_path = match path.strip_prefix(&canonical_root) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => {
                    issues.push(ScanIssue {
                        path,
                        message: "discovered path escaped the configured root".to_owned(),
                    });
                    continue;
                }
            };

            files.push(DiscoveredFile {
                relative_path,
                size_bytes: metadata.len(),
                modified_at: metadata.modified().ok(),
            });
        }
    }

    files.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    issues.sort_by(|left, right| left.path.cmp(&right.path));

    Ok(ScanOutcome {
        root: canonical_root,
        files,
        issues,
    })
}

fn relative_or_root(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File},
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("opentunes-scanner-{}-{id}", std::process::id()));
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

    fn write_file(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent directory");
        }
        let mut file = File::create(path).expect("create fixture");
        file.write_all(contents).expect("write fixture");
    }

    #[test]
    fn discovers_supported_audio_recursively_and_sorts_paths() {
        let root = TestDir::new();
        write_file(&root.path().join("Zeta/02.FLAC"), b"flac");
        write_file(&root.path().join("Alpha/01.mp3"), b"mp3");
        write_file(&root.path().join("notes.txt"), b"not audio");

        let outcome = scan(root.path()).expect("scan should start");

        assert!(outcome.is_complete(), "issues: {:?}", outcome.issues);
        let paths: Vec<_> = outcome
            .files
            .iter()
            .map(|file| file.relative_path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(paths, ["Alpha/01.mp3", "Zeta/02.FLAC"]);
        assert_eq!(outcome.files[0].size_bytes, 3);
        assert_eq!(outcome.files[1].size_bytes, 4);
    }

    #[test]
    fn empty_library_is_a_complete_scan() {
        let root = TestDir::new();

        let outcome = scan(root.path()).expect("scan should start");

        assert!(outcome.is_complete());
        assert!(outcome.files.is_empty());
        assert!(outcome.issues.is_empty());
    }

    #[test]
    fn missing_root_is_an_error_not_an_empty_library() {
        let root = TestDir::new();
        let missing = root.path().join("does-not-exist");

        let error = scan(&missing).expect_err("missing root must fail");

        assert!(matches!(error, ScanError::OpenRoot { .. }));
    }

    #[test]
    fn regular_file_cannot_be_used_as_music_root() {
        let root = TestDir::new();
        let file = root.path().join("not-a-directory");
        write_file(&file, b"content");

        let error = scan(&file).expect_err("file root must fail");

        assert!(matches!(error, ScanError::RootNotDirectory(_)));
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_not_followed_or_counted_as_audio() {
        use std::os::unix::fs::symlink;

        let root = TestDir::new();
        let outside = root.path().with_file_name(format!(
            "{}-outside.mp3",
            root.path().file_name().unwrap().to_string_lossy()
        ));
        write_file(&outside, b"outside");
        symlink(&outside, root.path().join("linked.mp3")).expect("create file symlink");

        let outcome = scan(root.path()).expect("scan should start");

        assert!(outcome.is_complete());
        assert!(outcome.files.is_empty());
        let _ = fs::remove_file(outside);
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_link_root_is_rejected() {
        use std::os::unix::fs::symlink;

        let root = TestDir::new();
        let target = root.path().join("target");
        fs::create_dir(&target).expect("create target");
        let link = root.path().join("root-link");
        symlink(&target, &link).expect("create root symlink");

        let error = scan(&link).expect_err("symlink root must fail");

        assert!(matches!(error, ScanError::RootIsSymlink(_)));
    }
}
