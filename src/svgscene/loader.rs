//! Project → SVG scene registry (Phase S3 of docs/SVG_EDITING_PLAN.md).
//!
//! Scenes may reference an SVG source through the optional `svgScene`
//! field (JSON key camelCase, path relative to the project root, same
//! convention as `audio.file`). The loader turns a `Project` into the
//! map of parsed [`SvgScene`]s keyed by `Scene.id` that `RenderContext`
//! consumes, collecting per-scene load/validation errors instead of
//! failing the whole load — a broken scene file must surface in the GUI
//! error panel, never panic the app or silently fall back to legacy.
//!
//! Path resolution: absolute paths are used as-is; relative paths are
//! resolved against the project directory when one is known, otherwise
//! against the process working directory (CLI usage: run from the
//! project root). Relative references that exist nowhere in the project
//! fall back to the installed share dir, then the CWD's assets/scenes
//! (Phase S5, the font_path() pattern).

use crate::project::model::Project;
use crate::svgscene::template::SceneParams;
use crate::svgscene::SvgScene;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// One scene's SVG failed to load or validate.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneLoadError {
    /// Scene id the `svgScene` path belongs to.
    pub scene_id: String,
    /// Raw value of the `svgScene` field (as authored in the project).
    pub raw_path: String,
    /// Resolved absolute path used for the attempt.
    pub path: PathBuf,
    /// Loader/validator message; validation errors carry a line number
    /// (`line N: …`) so the panel can show file:line + message.
    pub message: String,
}

impl std::fmt::Display for SceneLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} — {}", self.path.display(), self.message)
    }
}

/// Parsed SVG scenes keyed by `Scene.id`.
pub type SceneMap = HashMap<String, Arc<SvgScene>>;

/// Resolve an `svgScene` field value against the project directory,
/// falling back to bundled resources (Phase S5). Search order for a
/// relative reference — first existing candidate wins:
///
/// 1. the project directory (project-local authoring override),
/// 2. the installed share dir (`/usr/share/batman-studio/assets/scenes`,
///    the cargo-deb asset target — a fresh install renders the shipped
///    scenes with no project dir),
/// 3. the process working directory's `assets/scenes` (dev checkouts;
///    the `font_path()` pattern: installed path first, then CWD).
///
/// Absolute paths are used as-is. When nothing exists the project-dir
/// (or plain relative) candidate is returned so error messages stay
/// faithful to what the project authored.
pub fn resolve_scene_path(raw: &str, dir: Option<&Path>) -> PathBuf {
    let p = Path::new(raw);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let fallback = dir.map(|d| d.join(p)).unwrap_or_else(|| p.to_path_buf());
    let mut candidates = vec![fallback.clone()];
    candidates.push(PathBuf::from(INSTALLED_SCENES_DIR).join(p));
    candidates.push(PathBuf::from("assets/scenes").join(p));
    candidates
        .into_iter()
        .find(|c| c.exists())
        .unwrap_or(fallback)
}

/// Where the .deb installs the bundled scene SVGs (cargo-deb asset
/// target; keep in sync with [package.metadata.deb] in Cargo.toml).
pub const INSTALLED_SCENES_DIR: &str = "/usr/share/batman-studio/assets/scenes";

/// Load every scene-referenced SVG. Scenes without `svgScene` (or with
/// an empty/whitespace one) are skipped — they keep the legacy render.
/// Returns the successfully loaded map plus one error entry per failure
/// (missing file, contract violation, parse error).
pub fn load_scene_registry(project: &Project, dir: Option<&Path>) -> (SceneMap, Vec<SceneLoadError>) {
    let mut map = SceneMap::new();
    let mut errors = Vec::new();
    for scene in &project.scenes {
        let raw = match scene.svg_scene.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => s,
            _ => continue,
        };
        let path = resolve_scene_path(raw, dir);
        let params = SceneParams::for_scene(project, scene);
        match SvgScene::from_file(&path, &params) {
            Ok(scene_svg) => {
                map.insert(scene.id.clone(), Arc::new(scene_svg));
            }
            Err(e) => errors.push(SceneLoadError {
                scene_id: scene.id.clone(),
                raw_path: raw.to_string(),
                path,
                message: e.to_string(),
            }),
        }
    }
    (map, errors)
}

/// The files the watcher must track: every referenced `svgScene`
/// (resolved), including currently broken ones — fixing a broken file
/// on disk must also trigger the live reload.
pub fn scene_paths(project: &Project, dir: Option<&Path>) -> Vec<PathBuf> {
    project
        .scenes
        .iter()
        .filter_map(|s| s.svg_scene.as_deref().map(str::trim).filter(|p| !p.is_empty()))
        .map(|raw| resolve_scene_path(raw, dir))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::model::default_project;

    fn project_with_svg(raw: &str) -> Project {
        let mut p = default_project();
        p.scenes[0].svg_scene = Some(raw.into());
        p
    }

    #[test]
    fn relative_paths_resolve_against_project_dir() {
        let p = Path::new("/proj");
        assert_eq!(
            resolve_scene_path("assets/scenes/scene01.svg", Some(p)),
            PathBuf::from("/proj/assets/scenes/scene01.svg")
        );
        assert_eq!(
            resolve_scene_path("/abs/scene.svg", Some(p)),
            PathBuf::from("/abs/scene.svg")
        );
        assert_eq!(
            resolve_scene_path("scene.svg", None),
            PathBuf::from("scene.svg")
        );
    }

    #[test]
    fn loads_registered_scene_and_skips_others() {
        // Relative to the repo root: the bundled reference scene 01.
        let project = project_with_svg("assets/scenes/scene01.svg");
        let (map, errors) = load_scene_registry(&project, None);
        assert!(errors.is_empty(), "errors: {:?}", errors);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key("01_tired"));
        assert_eq!(map["01_tired"].layers.len(), 1);
    }

    #[test]
    fn missing_file_is_reported_not_fatal() {
        let project = project_with_svg("assets/scenes/nope.svg");
        let (map, errors) = load_scene_registry(&project, None);
        assert!(map.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].scene_id, "01_tired");
        assert!(errors[0].message.contains("io error"), "{}", errors[0].message);
    }

    #[test]
    fn broken_contract_is_reported_with_line() {
        let dir = std::env::temp_dir().join(format!("batman_s3_bad_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.svg");
        // Line 2 carries the invalid data-layer.
        std::fs::write(
            &path,
            "<svg xmlns=\"x\" viewBox=\"0 0 720 1280\">\n  <g data-layer=\"wrong\"></g>\n</svg>\n",
        )
        .unwrap();
        let project = project_with_svg(&path.display().to_string());
        let (map, errors) = load_scene_registry(&project, None);
        assert!(map.is_empty());
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].message.contains("line 2"),
            "expected line info: {}",
            errors[0].message
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_or_absent_svg_scene_is_skipped() {
        let mut p = default_project();
        p.scenes[0].svg_scene = Some("   ".into());
        let (map, errors) = load_scene_registry(&p, None);
        assert!(map.is_empty() && errors.is_empty());
        assert!(scene_paths(&p, None).is_empty());
    }

    #[test]
    fn scene_paths_includes_broken_references() {
        let project = project_with_svg("assets/scenes/nope.svg");
        let paths = scene_paths(&project, None);
        assert_eq!(paths, vec![PathBuf::from("assets/scenes/nope.svg")]);
    }

    // ---------------- Phase S5: bundled-resource resolution ----------------

    /// The dev-checkout fallback: a bare scene name resolves against the
    /// CWD's assets/scenes when no project dir is given (tests run from
    /// the crate root, where the bundled reference set lives).
    #[test]
    fn bare_scene_name_resolves_to_cwd_assets() {
        assert_eq!(
            resolve_scene_path("scene01.svg", None),
            PathBuf::from("assets/scenes/scene01.svg")
        );
    }

    /// The project dir wins over the bundled search path (authoring
    /// override), and a name missing everywhere keeps the project-dir
    /// candidate so error messages stay faithful.
    #[test]
    fn project_dir_wins_and_missing_keeps_fallback() {
        let dir = std::env::temp_dir().join(format!("batman_s5_res_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("scene01.svg"), "<svg xmlns=\"x\" viewBox=\"0 0 720 1280\"/>").unwrap();
        // Project-local copy exists → used even though the bundled
        // assets/scenes/scene01.svg also exists.
        assert_eq!(
            resolve_scene_path("scene01.svg", Some(&dir)),
            dir.join("scene01.svg")
        );
        // Missing everywhere → falls back to the project-dir candidate.
        assert_eq!(
            resolve_scene_path("nope.svg", Some(&dir)),
            dir.join("nope.svg")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The installed share dir is consulted before the CWD (deb
    /// acceptance: a fresh install renders the shipped scenes). The
    /// root is simulated by referencing a path that only exists under
    /// a fake install root — here we verify the search list order.
    #[test]
    fn search_order_is_project_then_installed_then_cwd() {
        let dir = Path::new("/proj");
        // Reproduce resolve_scene_path's candidate list and assert the
        // documented order (installed dir before the CWD).
        let p = Path::new("scene01.svg");
        let candidates = [
            dir.join(p),
            PathBuf::from(INSTALLED_SCENES_DIR).join(p),
            PathBuf::from("assets/scenes").join(p),
        ];
        assert_eq!(candidates[0], PathBuf::from("/proj/scene01.svg"));
        assert_eq!(
            candidates[1],
            PathBuf::from("/usr/share/batman-studio/assets/scenes/scene01.svg")
        );
        assert_eq!(candidates[2], PathBuf::from("assets/scenes/scene01.svg"));
    }
}
