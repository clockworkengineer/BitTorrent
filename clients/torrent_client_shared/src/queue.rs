//! Torrent queueing, share-ratio / seed-time limit evaluation, and
//! atomic incomplete-to-complete storage relocation.

use std::path::{Path, PathBuf};

/// Policy governing concurrent active torrent slots.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuePolicy {
    /// Whether active queue limits are enforced.
    pub enabled: bool,
    /// Maximum concurrently downloading torrents (`0` = unlimited).
    pub max_active_downloads: usize,
    /// Maximum concurrently seeding torrents (`0` = unlimited).
    pub max_active_uploads: usize,
    /// Maximum total active (downloading + seeding) torrents (`0` = unlimited).
    pub max_active_total: usize,
    /// If `true`, torrents below `slow_threshold_bps` do not consume an active slot.
    pub dont_count_slow_torrents: bool,
    /// Speed threshold in bytes/sec below which a torrent is considered slow (default: 2 KiB/s).
    pub slow_threshold_bps: u64,
}

impl Default for QueuePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_active_downloads: 5,
            max_active_uploads: 5,
            max_active_total: 8,
            dont_count_slow_torrents: true,
            slow_threshold_bps: 2_048,
        }
    }
}

/// Action to perform when a seeding torrent reaches its share-ratio or seed-time limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
pub enum SeedLimitAction {
    /// Pause the torrent (keep in list and keep files).
    #[default]
    Pause,
    /// Remove the torrent from the session list (keep downloaded files).
    Remove,
    /// Remove the torrent and delete downloaded data from disk.
    RemoveWithData,
}

/// Policy defining global or per-torrent seeding stop thresholds.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Default)]
pub struct SeedLimitPolicy {
    /// Optional target share ratio (`uploaded / downloaded`, e.g. `2.0`).
    pub max_ratio: Option<f32>,
    /// Optional maximum seeding duration in minutes (e.g. `1440` = 24 hours).
    pub max_seeding_minutes: Option<u64>,
    /// Action taken once either threshold is met.
    #[serde(default)]
    pub action: SeedLimitAction,
}

/// Lightweight snapshot of a torrent for deterministic queue & seed-limit evaluation.
#[derive(Debug, Clone)]
pub struct QueueItem {
    pub id: String,
    pub queue_position: usize,
    pub is_downloading: bool,
    pub is_seeding: bool,
    pub is_paused: bool,
    pub is_queued: bool,
    pub force_start: bool,
    pub down_bps: u64,
    pub up_bps: u64,
    pub downloaded_bytes: u64,
    pub uploaded_bytes: u64,
    pub seeding_minutes: u64,
    pub seed_limit_override: Option<SeedLimitPolicy>,
}

/// Scheduling decision emitted by [`evaluate_queue`] or [`evaluate_seed_limits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueAction {
    Start,
    Pause,
    Remove { delete_data: bool },
}

/// Evaluates queue constraints against `items` and returns `(id, QueueAction)` transitions.
pub fn evaluate_queue(policy: &QueuePolicy, items: &[QueueItem]) -> Vec<(String, QueueAction)> {
    if !policy.enabled {
        return Vec::new();
    }

    let mut ordered: Vec<&QueueItem> = items.iter().collect();
    ordered.sort_by_key(|item| item.queue_position);

    let mut actions = Vec::new();
    let mut active_dl = 0usize;
    let mut active_ul = 0usize;
    let mut active_total = 0usize;

    // First pass: count force-started active torrents toward totals
    for item in &ordered {
        if item.force_start && (item.is_downloading || item.is_seeding) {
            if item.is_downloading {
                active_dl += 1;
            } else if item.is_seeding {
                active_ul += 1;
            }
            active_total += 1;
        }
    }

    // Second pass: evaluate non-forced torrents in queue order
    for item in &ordered {
        if item.force_start {
            continue;
        }
        // User-paused (not queued) torrents are never auto-started
        if item.is_paused && !item.is_queued {
            continue;
        }

        let is_slow = policy.dont_count_slow_torrents
            && (item.is_downloading || item.is_seeding)
            && item.down_bps < policy.slow_threshold_bps
            && item.up_bps < policy.slow_threshold_bps;

        let wants_dl = item.is_downloading || (item.is_queued && !item.is_seeding);
        let wants_ul = item.is_seeding;

        let fits_total = policy.max_active_total == 0 || active_total < policy.max_active_total;
        let fits_dl = policy.max_active_downloads == 0 || active_dl < policy.max_active_downloads;
        let fits_ul = policy.max_active_uploads == 0 || active_ul < policy.max_active_uploads;

        if wants_dl {
            if fits_total && fits_dl {
                if item.is_queued {
                    actions.push((item.id.clone(), QueueAction::Start));
                }
                if !is_slow {
                    active_dl += 1;
                    active_total += 1;
                }
            } else if item.is_downloading {
                actions.push((item.id.clone(), QueueAction::Pause));
            }
        } else if wants_ul {
            if fits_total && fits_ul {
                if item.is_queued {
                    actions.push((item.id.clone(), QueueAction::Start));
                }
                if !is_slow {
                    active_ul += 1;
                    active_total += 1;
                }
            } else if item.is_seeding {
                actions.push((item.id.clone(), QueueAction::Pause));
            }
        }
    }

    actions
}

/// Evaluates global and per-torrent share-ratio and seed-time limits.
pub fn evaluate_seed_limits(
    global_policy: &SeedLimitPolicy,
    items: &[QueueItem],
) -> Vec<(String, QueueAction)> {
    let mut actions = Vec::new();
    for item in items {
        if !item.is_seeding {
            continue;
        }
        let policy = item.seed_limit_override.as_ref().unwrap_or(global_policy);
        let ratio_reached = policy.max_ratio.is_some_and(|max_r| {
            max_r > 0.0
                && item.downloaded_bytes > 0
                && (item.uploaded_bytes as f64 / item.downloaded_bytes as f64) >= max_r as f64
        });
        let time_reached = policy
            .max_seeding_minutes
            .is_some_and(|max_m| max_m > 0 && item.seeding_minutes >= max_m);

        if ratio_reached || time_reached {
            let act = match policy.action {
                SeedLimitAction::Pause => QueueAction::Pause,
                SeedLimitAction::Remove => QueueAction::Remove { delete_data: false },
                SeedLimitAction::RemoveWithData => QueueAction::Remove { delete_data: true },
            };
            actions.push((item.id.clone(), act));
        }
    }
    actions
}

/// Moves completed torrent files from `src_dir` to `dst_dir` using atomic `rename`,
/// falling back to `copy + remove_file` across filesystem boundaries.
pub fn move_completed_files(
    src_dir: &Path,
    dst_dir: &Path,
    relative_paths: &[String],
) -> Result<Vec<PathBuf>, String> {
    if src_dir == dst_dir {
        return Ok(Vec::new());
    }
    std::fs::create_dir_all(dst_dir)
        .map_err(|e| format!("Failed to create destination directory: {}", e))?;

    let mut moved = Vec::with_capacity(relative_paths.len());
    for rel in relative_paths {
        // Guard against traversal segments
        let rel_path = Path::new(rel);
        if rel_path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        }) {
            return Err(format!("Refusing unsafe relative file path '{}'", rel));
        }

        let src = src_dir.join(rel_path);
        let dst = dst_dir.join(rel_path);
        if !src.exists() {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!("Failed to create parent dir '{}': {}", parent.display(), e)
            })?;
        }
        if std::fs::rename(&src, &dst).is_err() {
            std::fs::copy(&src, &dst).map_err(|e| {
                format!(
                    "Failed to copy '{}' -> '{}': {}",
                    src.display(),
                    dst.display(),
                    e
                )
            })?;
            std::fs::remove_file(&src)
                .map_err(|e| format!("Failed to remove source '{}': {}", src.display(), e))?;
        }
        moved.push(dst);
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(id: &str, pos: usize, dl: bool, ul: bool, queued: bool) -> QueueItem {
        QueueItem {
            id: id.to_string(),
            queue_position: pos,
            is_downloading: dl,
            is_seeding: ul,
            is_paused: queued,
            is_queued: queued,
            force_start: false,
            down_bps: 50_000,
            up_bps: 20_000,
            downloaded_bytes: 1_000,
            uploaded_bytes: 0,
            seeding_minutes: 0,
            seed_limit_override: None,
        }
    }

    #[test]
    fn test_queue_promotes_and_throttles() {
        let policy = QueuePolicy {
            enabled: true,
            max_active_downloads: 2,
            max_active_uploads: 2,
            max_active_total: 3,
            dont_count_slow_torrents: false,
            slow_threshold_bps: 2_048,
        };
        let items = vec![
            mk_item("a", 0, true, false, false),
            mk_item("b", 1, false, false, true),
            mk_item("c", 2, true, false, false),
        ];
        let acts = evaluate_queue(&policy, &items);
        // "b" should start (fills slot 2), "c" should pause (exceeds max_active_downloads=2)
        assert_eq!(
            acts,
            vec![
                ("b".to_string(), QueueAction::Start),
                ("c".to_string(), QueueAction::Pause),
            ]
        );
    }

    #[test]
    fn test_seed_limit_ratio_and_time() {
        let global = SeedLimitPolicy {
            max_ratio: Some(2.0),
            max_seeding_minutes: Some(60),
            action: SeedLimitAction::Pause,
        };
        let mut a = mk_item("ratio_hit", 0, false, true, false);
        a.downloaded_bytes = 1_000;
        a.uploaded_bytes = 2_000;

        let mut b = mk_item("time_hit", 1, false, true, false);
        b.seeding_minutes = 60;
        b.seed_limit_override = Some(SeedLimitPolicy {
            max_ratio: None,
            max_seeding_minutes: Some(60),
            action: SeedLimitAction::Remove,
        });

        let c = mk_item("still_seeding", 2, false, true, false);

        let acts = evaluate_seed_limits(&global, &[a, b, c]);
        assert_eq!(
            acts,
            vec![
                ("ratio_hit".to_string(), QueueAction::Pause),
                (
                    "time_hit".to_string(),
                    QueueAction::Remove { delete_data: false }
                ),
            ]
        );
    }

    #[test]
    fn test_move_completed_files_and_reject_traversal() {
        let base = std::env::temp_dir().join("bt_queue_move_test");
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("incomplete");
        let dst = base.join("complete");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/file.bin"), b"hello").unwrap();

        assert!(move_completed_files(&src, &dst, &["../escape.bin".to_string()]).is_err());

        let moved = move_completed_files(&src, &dst, &["sub/file.bin".to_string()]).unwrap();
        assert_eq!(moved.len(), 1);
        assert!(dst.join("sub/file.bin").exists());
        assert!(!src.join("sub/file.bin").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
