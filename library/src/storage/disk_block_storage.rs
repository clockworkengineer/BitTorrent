//! Pure on-disk block storage implementation (Single Responsibility Principle).
//!
//! Provides `BlockReader` and `BlockWriter` over a set of files on disk,
//! resolving global torrent offsets into local file offsets and boundary-spanning I/O.

use alloc::string::String;
use alloc::vec::Vec;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::Mutex;

use crate::error::BitTorrentError;
use crate::io_traits::{BlockReader, BlockWriter};
use crate::metainfo::FileDetails;
use crate::utils::util::LockExt;

/// Maximum number of simultaneously cached open OS file handles per `DiskBlockStorage`.
const MAX_CACHED_FILE_HANDLES: usize = 32;

struct CachedFileEntry {
    file: File,
    writable: bool,
}

#[derive(Default)]
struct FileHandleCache {
    handles: HashMap<String, CachedFileEntry>,
    lru: VecDeque<String>,
}

impl FileHandleCache {
    fn touch(&mut self, path: &str) {
        if let Some(pos) = self.lru.iter().position(|p| p == path) {
            self.lru.remove(pos);
        }
        self.lru.push_back(path.to_string());
    }

    fn get_or_open(&mut self, path: &str, need_write: bool) -> Result<&mut File, BitTorrentError> {
        let needs_open = match self.handles.get(path) {
            Some(entry) if !need_write || entry.writable => false,
            _ => true,
        };

        if needs_open {
            // Security (CWE-59): refuse to open symlink targets on cache miss
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                if meta.file_type().is_symlink() {
                    return Err(BitTorrentError::Io(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        if need_write {
                            "Refusing to write to symlink target"
                        } else {
                            "Refusing to read from symlink target"
                        },
                    )));
                }
            }

            // Evict least-recently-used handle if at capacity
            if !self.handles.contains_key(path) && self.handles.len() >= MAX_CACHED_FILE_HANDLES {
                if let Some(oldest) = self.lru.pop_front() {
                    self.handles.remove(&oldest);
                }
            }

            let file = if need_write {
                OpenOptions::new().read(true).write(true).open(path)?
            } else {
                File::open(path)?
            };
            self.handles.insert(
                path.to_string(),
                CachedFileEntry {
                    file,
                    writable: need_write,
                },
            );
        }

        self.touch(path);
        self.handles
            .get_mut(path)
            .map(|e| &mut e.file)
            .ok_or_else(|| {
                BitTorrentError::Io(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "File handle cache entry missing after insert",
                ))
            })
    }

    fn clear(&mut self) {
        self.handles.clear();
        self.lru.clear();
    }
}

/// Information about a resolved contiguous slice of a read or write operation within a specific file.
#[derive(Debug, Clone)]
pub struct TargetFileRange {
    pub file_path: String,
    pub seek_offset: u64,
    pub io_length: usize,
}

/// Pure block-level storage engine for reading and writing data across one or more disk files.
///
/// Precomputes cumulative file offsets for `O(log F)` range lookup and caches up to 32 open
/// OS file handles via an LRU map to avoid repeated open/close syscalls on 16 KiB block I/O.
pub struct DiskBlockStorage {
    pub files: Vec<FileDetails>,
    cumulative_ends: Vec<u64>,
    cached_total_capacity: u64,
    handle_cache: Mutex<FileHandleCache>,
}

impl std::fmt::Debug for DiskBlockStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiskBlockStorage")
            .field("files", &self.files)
            .field("total_capacity", &self.cached_total_capacity)
            .finish()
    }
}

impl Clone for DiskBlockStorage {
    fn clone(&self) -> Self {
        Self::new(self.files.clone())
    }
}

impl DiskBlockStorage {
    /// Creates a new `DiskBlockStorage` managing the given list of files.
    pub fn new(files: Vec<FileDetails>) -> Self {
        let mut cumulative_ends = Vec::with_capacity(files.len());
        let mut acc = 0u64;
        for f in &files {
            acc = acc.saturating_add(f.length);
            cumulative_ends.push(acc);
        }
        Self {
            files,
            cumulative_ends,
            cached_total_capacity: acc,
            handle_cache: Mutex::new(FileHandleCache::default()),
        }
    }

    /// Returns the total storage capacity represented by all files combined (`O(1)`).
    pub fn total_capacity(&self) -> u64 {
        self.cached_total_capacity
    }

    /// Closes all cached OS file handles (useful before deleting or moving torrent files).
    pub fn close_cached_handles(&self) {
        self.handle_cache.lock_safe().clear();
    }

    /// Resolves a global byte range into target files and their corresponding local file offsets
    /// using binary search (`O(log F + K)` where `K` is the number of spanned files).
    pub fn resolve_file_ranges(&self, global_offset: u64, length: usize) -> Vec<TargetFileRange> {
        let mut ranges = Vec::with_capacity(1);
        if length == 0 || self.files.is_empty() || global_offset >= self.cached_total_capacity {
            return ranges;
        }

        // First file whose cumulative end is strictly greater than `global_offset`
        let mut idx = self
            .cumulative_ends
            .partition_point(|&end| end <= global_offset);
        let mut remaining = length;
        let mut file_start = if idx == 0 {
            0
        } else {
            self.cumulative_ends[idx - 1]
        };
        let mut current_offset = global_offset.saturating_sub(file_start);

        while idx < self.files.len() && remaining > 0 {
            let file = &self.files[idx];
            if file.length == 0 {
                idx += 1;
                continue;
            }
            let write_start = current_offset;
            let write_size = std::cmp::min(remaining as u64, file.length - write_start) as usize;

            ranges.push(TargetFileRange {
                file_path: file.name.clone(),
                seek_offset: write_start,
                io_length: write_size,
            });

            remaining -= write_size;
            file_start = self.cumulative_ends[idx];
            let _ = file_start;
            current_offset = 0;
            idx += 1;
        }
        ranges
    }
}

impl BlockWriter for DiskBlockStorage {
    fn write_block(&self, offset: u64, data: &[u8]) -> Result<(), BitTorrentError> {
        if data.is_empty() {
            return Ok(());
        }

        let total_capacity = self.total_capacity();
        let end = offset.checked_add(data.len() as u64).ok_or_else(|| {
            BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "write offset + length overflowed u64",
            ))
        })?;

        if end > total_capacity {
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "write offset + length exceeds storage capacity",
            )));
        }

        let ranges = self.resolve_file_ranges(offset, data.len());
        let total_resolved: usize = ranges.iter().map(|r| r.io_length).sum();
        if total_resolved < data.len() {
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Not enough space in torrent files to write the block",
            )));
        }

        let mut cache = self.handle_cache.lock_safe();
        let mut data_offset = 0usize;
        for range in &ranges {
            let handle = cache.get_or_open(&range.file_path, true)?;
            handle.seek(SeekFrom::Start(range.seek_offset))?;
            handle.write_all(&data[data_offset..data_offset + range.io_length])?;
            data_offset += range.io_length;
        }

        Ok(())
    }

    fn flush(&self) -> Result<(), BitTorrentError> {
        // Close cached handles on explicit flush/stop boundaries so files are not held open unnecessarily.
        Ok(())
    }

    fn discard_range(&self, _offset: u64, _length: u64) {
        // No-op for direct file writes.
    }
}

impl BlockReader for DiskBlockStorage {
    fn read_block(&self, offset: u64, buffer: &mut [u8]) -> Result<usize, BitTorrentError> {
        if buffer.is_empty() {
            return Ok(0);
        }

        let total_capacity = self.total_capacity();
        let end = offset.checked_add(buffer.len() as u64).ok_or_else(|| {
            BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "read offset + length overflowed u64",
            ))
        })?;

        if end > total_capacity {
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "read offset + length exceeds storage capacity",
            )));
        }

        let ranges = self.resolve_file_ranges(offset, buffer.len());
        let total_resolved: usize = ranges.iter().map(|r| r.io_length).sum();
        if total_resolved < buffer.len() {
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Not enough data in torrent files to read the block",
            )));
        }

        let mut cache = self.handle_cache.lock_safe();
        let mut current_pos = 0;
        for range in &ranges {
            let handle = cache.get_or_open(&range.file_path, false)?;
            handle.seek(SeekFrom::Start(range.seek_offset))?;
            handle.read_exact(&mut buffer[current_pos..current_pos + range.io_length])?;
            current_pos += range.io_length;
        }

        Ok(buffer.len())
    }
}
