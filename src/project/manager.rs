//! Project directory management: open/save/create with portable
//! relative-asset semantics (assessment §10). Import copies files in
//! and never overwrites an existing file.

use super::model::*;
use super::serializer;
use std::path::{Path, PathBuf};

pub struct ProjectManager;

impl ProjectManager {
    /// Create a new project directory with the default script
    /// (the verified 14-scene Arabic "تذكير من غوثام" script).
    pub fn create(dir: &Path) -> Result<Project, String> {
        if dir.exists() && std::fs::read_dir(dir).map(|mut d| d.next().is_some()).unwrap_or(false) {
            return Err(format!("directory {} is not empty; refusing to overwrite", dir.display()));
        }
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        for sub in ["audio", "backgrounds", "assets", "exports", "previews"] {
            std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
        }
        let project = default_project();
        serializer::save_project_json(&project, &dir.join("project.json"))?;
        Ok(project)
    }

    pub fn open(dir: &Path) -> Result<Project, String> {
        serializer::open_project(&dir.join("project.json"))
    }

    /// Save the project into a directory as <dir>/project.json. Used
    /// by tests and reserved for the GUI auto-save / asset library
    /// stages (the current GUI writes through serializer directly).
    #[allow(dead_code)]
    pub fn save(dir: &Path, project: &Project) -> Result<(), String> {
        serializer::save_project_json(project, &dir.join("project.json"))
    }

    /// Copy an external asset into the project, refusing to overwrite.
    /// Returns the project-relative path of the stored copy. Reserved
    /// for the S4 asset library.
    #[allow(dead_code)]
    pub fn import_asset(dir: &Path, source: &Path, subfolder: &str) -> Result<String, String> {
        let target_dir = dir.join(subfolder);
        std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        let name = source.file_name().ok_or("source has no file name")?
            .to_string_lossy().to_string();
        let target = target_dir.join(&name);
        if target.exists() {
            return Err(format!("refusing to overwrite existing {}", target.display()));
        }
        std::fs::copy(source, &target).map_err(|e| e.to_string())?;
        Ok(format!("{}/{}", subfolder, name))
    }
}

/// Resolve a project-relative asset path; clear error if missing.
pub fn resolve_asset(project_dir: &Path, relative: &str) -> Result<PathBuf, String> {
    let p = project_dir.join(relative);
    if p.exists() {
        Ok(p)
    } else {
        Err(format!("missing project asset: {} (looked at {})", relative, p.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("batman-mgr-{}-{}", tag, std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Create → refuse-non-empty → save → open round-trip.
    #[test]
    fn create_save_open_roundtrip() {
        let dir = tmp("roundtrip");
        let p = ProjectManager::create(&dir).expect("create");
        assert_eq!(p.scenes.len(), 14);
        for sub in ["audio", "backgrounds", "assets", "exports", "previews"] {
            assert!(dir.join(sub).is_dir(), "missing subdir {}", sub);
        }
        // Creating again in the now-non-empty directory must fail.
        assert!(ProjectManager::create(&dir).is_err());

        // save → open round-trip through ProjectManager.
        let mut edited = p.clone();
        edited.scenes[0].duration = 6.5;
        ProjectManager::save(&dir, &edited).expect("save");
        let reopened = ProjectManager::open(&dir).expect("open");
        assert!((reopened.scenes[0].duration - 6.5).abs() < 1e-9);
        assert_eq!(reopened.meta.title, p.meta.title);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// import_asset copies into the subfolder, returns the relative
    /// path and refuses to overwrite an existing file.
    #[test]
    fn import_asset_copies_and_refuses_overwrite() {
        let dir = tmp("import");
        ProjectManager::create(&dir).unwrap();
        let src = dir.join("_src.wav");
        std::fs::write(&src, b"RIFF-test-bytes").unwrap();
        let rel = ProjectManager::import_asset(&dir, &src, "audio").expect("import");
        assert_eq!(rel, "audio/_src.wav");
        assert!(dir.join("audio/_src.wav").exists());
        assert!(ProjectManager::import_asset(&dir, &src, "audio").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
