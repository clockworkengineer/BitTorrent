//! Central daemon engine orchestrating session management and persistence (SRP).
//!
//! Bridges `TorrentSessionPool` and `DaemonStateRepository` without entangling
//! HTTP streaming servers or IPC transports.

use std::path::PathBuf;
use std::sync::Arc;

use bittorrent_rs::TorrentSession;
use torrent_client_shared::{SessionState, TorrentStatusInfo};

use crate::repository::{DaemonState, DaemonStateRepository, SavedTorrent, StateRepository};
use crate::session_pool::TorrentSessionPool;

/// Core coordinator managing torrent sessions and persisting daemon state.
pub struct Engine {
    pub download_dir: String,
    pub pool: TorrentSessionPool,
    pub repository: Arc<dyn StateRepository>,
    /// Optional administrator-configured root directory confining `torrent_path` reads
    /// and `download_dir` writes on `add_session_in_dir` (`--allowed-root`).
    pub allowed_root: Option<PathBuf>,
    /// Shared global download bandwidth limiter (`0` = unlimited).
    pub global_download_limiter: Arc<bittorrent_rs::RateLimiter>,
    /// Shared global upload bandwidth limiter (`0` = unlimited).
    pub global_upload_limiter: Arc<bittorrent_rs::RateLimiter>,
    /// Active queue concurrency policy.
    pub queue_policy: torrent_client_shared::QueuePolicy,
    /// Global share-ratio / seed-time stop policy.
    pub seed_limit_policy: torrent_client_shared::SeedLimitPolicy,
}

impl Engine {
    /// Creates a new `Engine` with the given file-backed repository and default download directory.
    pub fn new(repository: DaemonStateRepository, download_dir: String) -> Self {
        Self::with_repository(Arc::new(repository), download_dir)
    }

    /// Creates a new `Engine` with an injected [`StateRepository`] abstraction (DIP).
    pub fn with_repository(repository: Arc<dyn StateRepository>, download_dir: String) -> Self {
        Self {
            download_dir,
            pool: TorrentSessionPool::new(),
            repository,
            allowed_root: None,
            global_download_limiter: Arc::new(bittorrent_rs::RateLimiter::unlimited()),
            global_upload_limiter: Arc::new(bittorrent_rs::RateLimiter::unlimited()),
            queue_policy: torrent_client_shared::QueuePolicy::default(),
            seed_limit_policy: torrent_client_shared::SeedLimitPolicy::default(),
        }
    }

    /// Updates global download and upload rate limits in bytes/sec (`0` = unlimited).
    pub fn set_global_rate_limits(&self, download_bps: u64, upload_bps: u64) {
        self.global_download_limiter.set_limit(download_bps);
        self.global_upload_limiter.set_limit(upload_bps);
    }

    /// Configures an optional root directory that confines all added `.torrent` and download paths.
    pub fn with_allowed_root(mut self, root: PathBuf) -> Self {
        self.allowed_root = Some(root);
        self
    }

    /// Verifies that `target` stays strictly within `self.allowed_root` (when configured).
    fn check_allowed_root(&self, target: &std::path::Path) -> Result<(), String> {
        let Some(ref root) = self.allowed_root else {
            return Ok(());
        };
        let canon_root = std::fs::canonicalize(root)
            .map_err(|e| format!("Allowed root is invalid or inaccessible: {}", e))?;

        // Reject explicit parent-dir traversal segments before canonicalizing
        for comp in target.components() {
            if matches!(comp, std::path::Component::ParentDir) {
                return Err(format!(
                    "Path '{}' contains disallowed '..' traversal segment",
                    target.display()
                ));
            }
        }

        let resolved = if target.exists() {
            std::fs::canonicalize(target)
                .map_err(|e| format!("Cannot canonicalize path '{}': {}", target.display(), e))?
        } else {
            // Walk up to the deepest existing ancestor and canonicalize it
            let mut ancestor = target.to_path_buf();
            let mut tail = Vec::new();
            while !ancestor.exists() {
                let Some(name) = ancestor.file_name() else {
                    return Err(format!(
                        "Path '{}' has no existing ancestor within allowed root",
                        target.display()
                    ));
                };
                tail.push(name.to_os_string());
                if !ancestor.pop() {
                    break;
                }
            }
            let mut base = std::fs::canonicalize(&ancestor).map_err(|e| {
                format!(
                    "Cannot canonicalize ancestor '{}': {}",
                    ancestor.display(),
                    e
                )
            })?;
            for part in tail.into_iter().rev() {
                base.push(part);
            }
            base
        };

        if !resolved.starts_with(&canon_root) {
            return Err(format!(
                "Path '{}' escapes configured --allowed-root '{}'",
                target.display(),
                canon_root.display()
            ));
        }
        Ok(())
    }

    /// Serializes active torrents and persists state and fastresume data to disk.
    pub fn save_state(&self) {
        let torrents = self
            .pool
            .sessions()
            .iter()
            .map(|s| {
                let (bitfield_hex, hash_hex) = if let Ok(ctx) = s.session.context().lock() {
                    let bf = bittorrent_rs::util::to_hex(&ctx.bitfield);
                    let ih = bittorrent_rs::util::info_hash_to_string(&ctx.info_hash);
                    (bf, ih)
                } else {
                    (String::new(), String::new())
                };

                let fast_resume_file = if !hash_hex.is_empty() {
                    let resume_path = self.repository.fast_resume_path_for_hash(&hash_hex);
                    if s.session.save_fast_resume(&resume_path).is_ok() {
                        Some(resume_path.to_string_lossy().to_string())
                    } else {
                        None
                    }
                } else {
                    None
                };

                SavedTorrent {
                    torrent_path: s.torrent_path.clone(),
                    bitfield_hex,
                    fast_resume_file,
                }
            })
            .collect::<Vec<_>>();

        let state = DaemonState {
            download_dir: self.download_dir.clone(),
            torrents,
        };

        let _ = self.repository.save(&state);
    }

    /// Loads persisted torrent states from disk and restarts sessions.
    pub fn load_state(&mut self) {
        if let Ok(state) = self.repository.load() {
            if !state.download_dir.is_empty() {
                self.download_dir = state.download_dir;
            }
            for t in state.torrents {
                let _ = self.add_session(t.torrent_path, Some(t.bitfield_hex), t.fast_resume_file);
            }
        }
    }

    /// Initializes a new torrent session from a file path or magnet URI, starting download.
    pub fn add_session(
        &mut self,
        torrent_path: String,
        bitfield_hex: Option<String>,
        fast_resume_file: Option<String>,
    ) -> Result<(), String> {
        self.add_session_in_dir(torrent_path, None, bitfield_hex, fast_resume_file)
    }

    /// Initializes a new torrent session with an optional per-session download directory override.
    pub fn add_session_in_dir(
        &mut self,
        torrent_path: String,
        download_dir_override: Option<String>,
        bitfield_hex: Option<String>,
        fast_resume_file: Option<String>,
    ) -> Result<(), String> {
        let trimmed_source = torrent_path.trim().trim_matches('"');
        let torrent_path =
            if trimmed_source.len() >= 8 && trimmed_source[..8].eq_ignore_ascii_case("magnet:?") {
                format!("magnet:?{}", &trimmed_source[8..])
            } else {
                trimmed_source.to_string()
            };
        let torrent_path_buf = PathBuf::from(&torrent_path);
        let raw_dir = download_dir_override
            .as_deref()
            .map(|d| d.trim().trim_matches('"'))
            .filter(|d| !d.is_empty())
            .unwrap_or(&self.download_dir);
        let download_dir_buf = {
            let p = PathBuf::from(raw_dir);
            if p.is_absolute() || self.allowed_root.is_some() {
                p
            } else {
                let default_dl = dirs::download_dir()
                    .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
                    .unwrap_or_else(|| PathBuf::from("."));
                if raw_dir.eq_ignore_ascii_case("downloads") || raw_dir == "." {
                    default_dl
                } else {
                    default_dl.join(raw_dir)
                }
            }
        };

        self.check_allowed_root(&download_dir_buf)?;
        if !torrent_path.starts_with("magnet:?") {
            self.check_allowed_root(&torrent_path_buf)?;
            let meta = std::fs::symlink_metadata(&torrent_path_buf)
                .map_err(|_| "Torrent file does not exist or is inaccessible".to_string())?;
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("Torrent path must reference a regular file".to_string());
            }
            let is_torrent_ext = torrent_path_buf
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("torrent"))
                .unwrap_or(false);
            if !is_torrent_ext {
                return Err("Torrent path must have a .torrent extension".to_string());
            }
        }

        if self.pool.contains_path(&torrent_path) {
            return Err("Torrent is already added".to_string());
        }

        let mut config = bittorrent_rs::session::SessionConfig::default();
        config.global_download_limiter = Some(self.global_download_limiter.clone());
        config.global_upload_limiter = Some(self.global_upload_limiter.clone());
        if bitfield_hex.is_some() && fast_resume_file.is_none() {
            config.skip_hash_check = true;
        }

        let session_res = if torrent_path.starts_with("magnet:?") {
            TorrentSession::from_magnet(&torrent_path, &download_dir_buf)
                .config(config)
                .selector(Arc::new(bittorrent_rs::RarestFirstSelector))
                .build()
        } else {
            let mut builder = TorrentSession::builder(&torrent_path_buf, &download_dir_buf)
                .config(config)
                .selector(Arc::new(bittorrent_rs::RarestFirstSelector));
            if let Some(ref fr_path) = fast_resume_file {
                builder = builder.fast_resume_file(fr_path);
            }
            builder.build()
        };

        let mut session = match session_res {
            Ok(s) => s,
            Err(e) => return Err(format!("Failed to create session: {}", e)),
        };

        // Restore bitfield
        if let Some(ref hex_str) = bitfield_hex
            && let Ok(mut ctx) = session.context.lock()
        {
            if let Ok(bytes) = bittorrent_rs::util::from_hex(hex_str)
                && bytes.len() == ctx.bitfield.len()
            {
                ctx.bitfield = bytes.clone();
                let mut downloaded = 0u64;
                let mut missing_count = 0;
                let number_of_pieces = ctx.number_of_pieces;
                for piece_num in 0..number_of_pieces {
                    let (byte_idx, mask) =
                        bittorrent_rs::util::get_bitfield_index_and_mask(piece_num as u32);
                    let local = (bytes[byte_idx] & mask) != 0;
                    ctx.mark_piece_missing(piece_num as u32, !local);
                    if local {
                        downloaded += ctx.get_piece_length(piece_num as u32) as u64;
                    } else {
                        missing_count += 1;
                    }
                }
                ctx.total_bytes_downloaded
                    .store(downloaded, std::sync::atomic::Ordering::Relaxed);
                ctx.missing_pieces_count = missing_count;
                ctx.initial_bytes_downloaded = downloaded;
            }
        }

        if let Err(e) = session.start_download() {
            return Err(format!("Failed to start download: {}", e));
        }

        let state = SessionState::new(session, torrent_path);
        self.pool.add(state);
        self.save_state();
        Ok(())
    }

    /// Pauses an active session by info-hash.
    pub fn pause_session(&mut self, target_hash: &str) -> Result<(), String> {
        self.pool.pause(target_hash)?;
        self.save_state();
        Ok(())
    }

    /// Resumes a paused session by info-hash.
    pub fn resume_session(&mut self, target_hash: &str) -> Result<(), String> {
        self.pool.resume(target_hash)?;
        self.save_state();
        Ok(())
    }

    /// Removes a session from the pool by info-hash, optionally deleting files.
    pub fn remove_session(&mut self, target_hash: &str, delete_data: bool) -> Result<(), String> {
        self.pool.remove(target_hash, delete_data)?;
        self.save_state();
        Ok(())
    }

    /// Retrieves status snapshots for all sessions in the pool.
    pub fn get_status_info(&mut self) -> Vec<TorrentStatusInfo> {
        self.pool.get_status_info()
    }

    /// Stops and terminates all sessions in the pool.
    pub fn stop_all(&mut self) {
        self.pool.stop_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::InMemoryStateRepository;

    #[test]
    fn test_hardening_allowed_root_blocks_escaping_paths() {
        let base = std::env::temp_dir().join(format!("bt_daemon_root_test_{}", std::process::id()));
        let allowed = base.join("allowed");
        let outside = base.join("outside");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let outside_torrent = outside.join("evil.torrent");
        std::fs::write(&outside_torrent, b"d4:infod4:name1:aee").unwrap();

        let repo = Arc::new(InMemoryStateRepository::new(allowed.join("resume")));
        let mut engine = Engine::with_repository(repo, allowed.to_string_lossy().to_string())
            .with_allowed_root(allowed.clone());

        // 1. Escaping download_dir override must be rejected
        let err1 = engine
            .add_session_in_dir(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into(),
                Some(outside.to_string_lossy().to_string()),
                None,
                None,
            )
            .expect_err("download_dir outside --allowed-root must be rejected");
        assert!(err1.contains("escapes"));

        // 2. Parent-dir traversal in download_dir must be rejected
        let traversal = format!("{}/../outside", allowed.display());
        let err2 = engine
            .add_session_in_dir(
                "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567".into(),
                Some(traversal),
                None,
                None,
            )
            .expect_err(".. traversal in download_dir must be rejected");
        assert!(err2.contains(".."));

        // 3. Escaping .torrent file path must be rejected
        let err3 = engine
            .add_session_in_dir(
                outside_torrent.to_string_lossy().to_string(),
                None,
                None,
                None,
            )
            .expect_err(".torrent path outside --allowed-root must be rejected");
        assert!(err3.contains("escapes"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
