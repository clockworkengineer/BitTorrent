//! File allocation and directory hierarchy management (Single Responsibility Principle).
//!
//! Handles creating directory trees and pre-allocating sparse/sized files on disk
//! independently of block read/write operations or bitfield hashing.

use crate::error::BitTorrentError;
use crate::metainfo::FileDetails;
use std::fs::{File, create_dir_all};
use std::path::Path;

/// Responsible exclusively for filesystem directory tree creation and file pre-allocation.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileAllocationManager;

impl FileAllocationManager {
    /// Verifies that `target` does not traverse symlinks and remains confined inside `root`.
    pub fn ensure_confined_non_symlink(root: &Path, target: &Path) -> Result<(), BitTorrentError> {
        use std::path::Component;
        for comp in target.components() {
            if matches!(comp, Component::ParentDir) {
                return Err(BitTorrentError::Parse(
                    "Path traversal ('..') rejected during file allocation".into(),
                ));
            }
        }

        // Check existing path components between `target` and `root` for symlinks
        let mut cursor = Some(target);
        while let Some(p) = cursor {
            if let Ok(meta) = std::fs::symlink_metadata(p) {
                if meta.file_type().is_symlink() {
                    return Err(BitTorrentError::Parse(format!(
                        "Refusing to follow symlink in torrent download path: {}",
                        p.display()
                    )));
                }
            }
            if p == root {
                break;
            }
            cursor = p.parent();
        }

        // If root exists, verify the nearest existing ancestor of `target` canonicalizes inside `root`
        if root.exists() {
            let canon_root = root
                .canonicalize()
                .map_err(|e| BitTorrentError::Parse(e.to_string()))?;
            let mut ancestor = Some(target);
            while let Some(p) = ancestor {
                if p.exists() {
                    let canon_p = p
                        .canonicalize()
                        .map_err(|e| BitTorrentError::Parse(e.to_string()))?;
                    if !canon_p.starts_with(&canon_root) {
                        return Err(BitTorrentError::Parse(format!(
                            "Target path '{}' escapes download root '{}'",
                            target.display(),
                            root.display()
                        )));
                    }
                    break;
                }
                ancestor = p.parent();
            }
        }

        Ok(())
    }

    /// Pre-creates the files and directories on disk for the torrent, pre-allocating the correct file sizes.
    pub fn allocate_torrent_structure(
        download_path: &Path,
        files: &[FileDetails],
    ) -> Result<(), BitTorrentError> {
        create_dir_all(download_path)?;
        for file in files {
            let path = Path::new(&file.name);
            Self::ensure_confined_non_symlink(download_path, path)?;
            if let Some(dir) = path.parent() {
                create_dir_all(dir)?;
            }
            Self::ensure_confined_non_symlink(download_path, path)?;
            if !path.exists() {
                let handle = File::create(path)?;
                handle.set_len(file.length)?;
            }
        }
        Ok(())
    }

    /// Verifies whether all files in the torrent structure exist on disk with expected sizes.
    pub fn verify_files_exist(files: &[FileDetails]) -> bool {
        files.iter().all(|file| {
            let path = Path::new(&file.name);
            match path.metadata() {
                Ok(meta) => meta.is_file() && meta.len() >= file.length,
                Err(_) => false,
            }
        })
    }

    /// Pre-allocates a single file with the specified length.
    pub fn preallocate_file(path: &Path, length: u64) -> Result<(), BitTorrentError> {
        if let Some(dir) = path.parent() {
            create_dir_all(dir)?;
        }
        let handle = File::create(path)?;
        handle.set_len(length)?;
        Ok(())
    }
}
