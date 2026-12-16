//! Polling file watcher for SVG scene sources (Phase S3 of
//! docs/SVG_EDITING_PLAN.md).
//!
//! The GUI re-renders the preview when an SVG scene file changes on
//! disk (the "scene is code" loop: save in the editor → studio
//! updates). A dependency-free mtime+size poll is used instead of an
//! inotify/kqueue crate: the tracked set is tiny (≤ scene count), the
//! GUI already repaints at display rate so polling costs ~14 stat()
//! calls per frame, and a poller is deterministic and headless-testable
//! — no event-thread races in the unit test.
//!
//! Detection granularity: a change is (mtime, len) differing from the
//! last poll. Same-size, same-timestamp writes within the filesystem
//! timestamp granularity would be missed — acceptable for an editor
//! workflow (saves produce new mtimes; CI tests force mtimes).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Stamp {
    mtime: Option<SystemTime>,
    len: u64,
}

fn stamp(path: &Path) -> Option<Stamp> {
    std::fs::metadata(path).ok().map(|m| Stamp {
        mtime: m.modified().ok(),
        len: m.len(),
    })
}

/// Tracks the set of SVG scene files between polls. `track` resets the
/// set (the loader calls it after every registry rebuild); `poll`
/// returns every tracked path that changed (or vanished) since the
/// previous poll and re-arms.
#[derive(Debug, Default)]
pub struct SceneWatcher {
    tracked: HashMap<PathBuf, Stamp>,
}

impl SceneWatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the tracked set with `paths`, seeding stamps from the
    /// current state. Files that do not exist yet are tracked as
    /// missing, so creating them later counts as a change.
    pub fn track(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        self.tracked = paths
            .into_iter()
            .map(|p| {
                let s = stamp(&p).unwrap_or(Stamp { mtime: None, len: 0 });
                (p, s)
            })
            .collect();
    }

    /// Number of currently tracked paths.
    pub fn len(&self) -> usize {
        self.tracked.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracked.is_empty()
    }

    /// Report and re-arm. Each changed path is reported exactly once
    /// per change; an unchanged file never accumulates reports.
    pub fn poll(&mut self) -> Vec<PathBuf> {
        let mut changed = Vec::new();
        for (path, seen) in self.tracked.iter_mut() {
            let now = stamp(path).unwrap_or(Stamp { mtime: None, len: 0 });
            if now != *seen {
                changed.push(path.clone());
                *seen = now;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("batman_watch_{}_{}", name, std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn watcher_detects_writes_and_removals() {
        let dir = tempdir("writes");
        let path = dir.join("scene.svg");
        std::fs::write(&path, "<svg viewBox=\"0 0 720 1280\"></svg>").unwrap();

        let mut w = SceneWatcher::new();
        w.track([path.clone()]);
        assert_eq!(w.len(), 1);
        assert!(w.poll().is_empty(), "no change right after track");

        // Rewrite with a different length: detected even if the
        // filesystem mtime granularity is coarse (len is compared too).
        std::fs::write(&path, "<svg viewBox=\"0 0 720 1280\"><g/></svg>").unwrap();
        assert_eq!(w.poll(), vec![path.clone()], "rewrite must be detected");
        assert!(w.poll().is_empty(), "each change reported exactly once");

        // Same length but a bumped mtime: still detected (the editor
        // save path; File::set_modified makes the test deterministic).
        std::fs::write(&path, "<svg viewBox=\"0 0 720 1281\"></svg>").unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(w.poll(), vec![path.clone()], "mtime-only change must be detected");
        assert!(w.poll().is_empty());

        // Removal: reported once.
        std::fs::remove_file(&path).unwrap();
        assert_eq!(w.poll(), vec![path.clone()], "removal must be detected");
        assert!(w.poll().is_empty(), "removal not repeated");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn track_replaces_the_set() {
        let dir = tempdir("retrack");
        let a = dir.join("a.svg");
        let b = dir.join("b.svg");
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "y").unwrap();
        let mut w = SceneWatcher::new();
        w.track([a.clone()]);
        assert_eq!(w.len(), 1);
        w.track([b.clone()]);
        assert_eq!(w.len(), 1);
        // `a` is no longer watched: editing it must not report.
        std::fs::write(&a, "longer content").unwrap();
        assert!(w.poll().is_empty(), "untracked file must be ignored");
        std::fs::write(&b, "z-length-9").unwrap();
        assert_eq!(w.poll(), vec![b.clone()]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_files_are_tracked_until_created() {
        let dir = tempdir("missing");
        let path = dir.join("later.svg");
        let mut w = SceneWatcher::new();
        w.track([path.clone()]);
        assert!(w.poll().is_empty(), "missing file is armed, not pending");
        std::fs::write(&path, "<svg/>").unwrap();
        assert_eq!(w.poll(), vec![path.clone()], "creation must be detected");
        assert!(w.poll().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
