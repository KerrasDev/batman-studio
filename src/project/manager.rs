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

    pub fn save(dir: &Path, project: &Project) -> Result<(), String> {
        serializer::save_project_json(project, &dir.join("project.json"))
    }

    /// Copy an external asset into the project, refusing to overwrite.
    /// Returns the project-relative path of the stored copy.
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
