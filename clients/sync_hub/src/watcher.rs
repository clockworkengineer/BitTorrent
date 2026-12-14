//! Cross-platform recursive directory watcher for `sync_hub` (`notify`-backed).
//!
//! Canonicalizes watched root paths so symlinked directories (such as macOS
//! `/var` → `/private/var`) emit consistent relative [`FsEvent`] notifications.

use notify::{Config, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

#[allow(dead_code)]
#[derive(Debug)]
pub enum FsEvent {
    Updated(PathBuf),
    Deleted(PathBuf),
}

pub struct DirectoryWatcher {
    _watcher: RecommendedWatcher,
    #[allow(dead_code)]
    rx: Receiver<FsEvent>,
}

impl DirectoryWatcher {
    pub fn watch(path: impl AsRef<Path>) -> Result<Self, notify::Error> {
        let (tx, rx) = channel();
        let raw_path = path.as_ref().to_path_buf();
        let path_to_watch = std::fs::canonicalize(&raw_path).unwrap_or_else(|_| raw_path.clone());
        let path_to_watch_clone = path_to_watch.clone();
        let raw_path_clone = raw_path.clone();

        let strip_root = move |p: &Path| -> Option<PathBuf> {
            p.strip_prefix(&path_to_watch_clone)
                .or_else(|_| p.strip_prefix(&raw_path_clone))
                .ok()
                .map(|rel| rel.to_path_buf())
        };

        let mut watcher = RecommendedWatcher::new(
            move |res: Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    match event.kind {
                        EventKind::Create(_) | EventKind::Modify(_) => {
                            for p in event.paths {
                                if p.exists() {
                                    // Make path relative to watched root if possible
                                    if let Some(rel) = strip_root(&p) {
                                        let _ = tx.send(FsEvent::Updated(rel));
                                    }
                                } else if let Some(rel) = strip_root(&p) {
                                    // On macOS FSEvents, removals may arrive as Modify(Name(_))
                                    let _ = tx.send(FsEvent::Deleted(rel));
                                }
                            }
                        }
                        EventKind::Remove(_) => {
                            for p in event.paths {
                                if let Some(rel) = strip_root(&p) {
                                    let _ = tx.send(FsEvent::Deleted(rel));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            },
            Config::default().with_poll_interval(Duration::from_millis(200)),
        )?;

        watcher.watch(&path_to_watch, RecursiveMode::Recursive)?;

        Ok(DirectoryWatcher {
            _watcher: watcher,
            rx,
        })
    }

    #[allow(dead_code)]
    pub fn receiver(&self) -> &Receiver<FsEvent> {
        &self.rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_directory_watcher_detects_create_and_delete() {
        let dir = std::env::temp_dir().join(format!("sync_hub_watch_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let watcher = DirectoryWatcher::watch(&dir).unwrap();
        // Allow OS watcher backends (notably macOS FSEvents) to finish arming.
        std::thread::sleep(Duration::from_millis(200));
        let file = dir.join("hello.txt");
        std::fs::write(&file, b"hello").unwrap();

        let mut saw_update = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = watcher.receiver().recv_timeout(Duration::from_millis(200)) {
                if matches!(ev, FsEvent::Updated(_)) {
                    saw_update = true;
                    break;
                }
            }
        }
        assert!(
            saw_update,
            "DirectoryWatcher should emit FsEvent::Updated on file creation"
        );

        std::fs::remove_file(&file).unwrap();
        let mut saw_delete = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = watcher.receiver().recv_timeout(Duration::from_millis(200)) {
                if matches!(ev, FsEvent::Deleted(_)) {
                    saw_delete = true;
                    break;
                }
            }
        }
        assert!(
            saw_delete,
            "DirectoryWatcher should emit FsEvent::Deleted on file removal"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
