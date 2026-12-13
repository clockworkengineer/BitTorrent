//! Persistent torrent Categories, Tags, and Watch Folder configuration models.

use std::collections::{BTreeMap, BTreeSet};

/// A user-defined torrent category with an optional dedicated save path.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Category {
    pub name: String,
    pub save_path: String,
    #[serde(default)]
    pub auto_move: bool,
}

/// Per-torrent organizational metadata (category, tags, lifecycle timestamps).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TorrentMeta {
    pub category: Option<String>,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    #[serde(default)]
    pub added_at_epoch: u64,
    #[serde(default)]
    pub completed_at_epoch: Option<u64>,
}

/// Action to take on a `.torrent` file after a Watch Folder ingests it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum WatchPostIngest {
    #[default]
    MoveToProcessed,
    Delete,
    Keep,
}

/// Configuration for a monitored directory that auto-adds `.torrent` and `.magnet` files.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WatchFolderConfig {
    pub watch_dir: String,
    pub download_dir: Option<String>,
    pub category: Option<String>,
    #[serde(default)]
    pub tags: BTreeSet<String>,
    #[serde(default)]
    pub start_paused: bool,
    #[serde(default)]
    pub post_ingest: WatchPostIngest,
}

/// Scans a single watch folder once and returns newly discovered `.torrent` / `.magnet` sources.
pub fn scan_watch_folder(cfg: &WatchFolderConfig) -> Result<Vec<String>, String> {
    let dir = std::path::Path::new(&cfg.watch_dir);
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("Failed to read watch dir '{}': {}", dir.display(), e))?;
    let mut discovered = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if ext == "torrent" {
            let final_source = match cfg.post_ingest {
                WatchPostIngest::MoveToProcessed => {
                    let proc_dir = dir.join("processed");
                    let _ = std::fs::create_dir_all(&proc_dir);
                    if let Some(fname) = path.file_name() {
                        let dst = proc_dir.join(fname);
                        if std::fs::rename(&path, &dst).is_ok() {
                            dst.to_string_lossy().to_string()
                        } else {
                            path.to_string_lossy().to_string()
                        }
                    } else {
                        path.to_string_lossy().to_string()
                    }
                }
                WatchPostIngest::Delete | WatchPostIngest::Keep => {
                    path.to_string_lossy().to_string()
                }
            };
            discovered.push(final_source);
        } else if ext == "magnet"
            && let Ok(content) = std::fs::read_to_string(&path)
        {
            let uri = content.trim().to_string();
            if uri.starts_with("magnet:?") {
                discovered.push(uri);
                match cfg.post_ingest {
                    WatchPostIngest::Delete => {
                        let _ = std::fs::remove_file(&path);
                    }
                    WatchPostIngest::MoveToProcessed => {
                        let proc_dir = dir.join("processed");
                        let _ = std::fs::create_dir_all(&proc_dir);
                        if let Some(fname) = path.file_name() {
                            let _ = std::fs::rename(&path, proc_dir.join(fname));
                        }
                    }
                    WatchPostIngest::Keep => {}
                }
            }
        }
    }
    Ok(discovered)
}

/// In-memory & JSON-serializable store for Categories, per-torrent metadata, and Watch Folders.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct MetadataStore {
    pub categories: BTreeMap<String, Category>,
    pub torrents: BTreeMap<String, TorrentMeta>,
    #[serde(default)]
    pub watch_folders: Vec<WatchFolderConfig>,
}

impl MetadataStore {
    pub fn upsert_category(&mut self, cat: Category) {
        self.categories.insert(cat.name.clone(), cat);
    }

    pub fn remove_category(&mut self, name: &str) -> bool {
        let removed = self.categories.remove(name).is_some();
        if removed {
            for meta in self.torrents.values_mut() {
                if meta.category.as_deref() == Some(name) {
                    meta.category = None;
                }
            }
        }
        removed
    }

    pub fn set_torrent_category(&mut self, info_hash: &str, category: Option<String>) {
        self.torrents
            .entry(info_hash.to_lowercase())
            .or_default()
            .category = category;
    }

    pub fn add_torrent_tag(&mut self, info_hash: &str, tag: impl Into<String>) {
        let tag = tag.into().trim().to_string();
        if !tag.is_empty() {
            self.torrents
                .entry(info_hash.to_lowercase())
                .or_default()
                .tags
                .insert(tag);
        }
    }

    pub fn remove_torrent_tag(&mut self, info_hash: &str, tag: &str) {
        if let Some(meta) = self.torrents.get_mut(&info_hash.to_lowercase()) {
            meta.tags.remove(tag);
        }
    }

    pub fn all_tags(&self) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for meta in self.torrents.values() {
            for t in &meta.tags {
                out.insert(t.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_categories_and_tags_lifecycle() {
        let mut store = MetadataStore::default();
        store.upsert_category(Category {
            name: "Linux".into(),
            save_path: "/downloads/linux".into(),
            auto_move: true,
        });
        store.set_torrent_category("AABB", Some("Linux".into()));
        store.add_torrent_tag("aabb", "iso");
        store.add_torrent_tag("aabb", "verified");

        assert_eq!(store.torrents["aabb"].category.as_deref(), Some("Linux"));
        assert_eq!(store.all_tags().len(), 2);

        assert!(store.remove_category("Linux"));
        assert_eq!(store.torrents["aabb"].category, None);
    }

    #[test]
    fn test_watch_folder_scan_moves_processed() {
        let dir = std::env::temp_dir().join("bt_watch_folder_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("test.magnet"),
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567",
        )
        .unwrap();

        let cfg = WatchFolderConfig {
            watch_dir: dir.to_string_lossy().to_string(),
            download_dir: None,
            category: Some("Auto".into()),
            tags: BTreeSet::new(),
            start_paused: false,
            post_ingest: WatchPostIngest::MoveToProcessed,
        };
        let found = scan_watch_folder(&cfg).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with("magnet:?"));
        assert!(dir.join("processed/test.magnet").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
