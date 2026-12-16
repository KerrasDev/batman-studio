//! batman-studio — headless renderer CLI (Stage 0) + SVG scene front
//! door (Phase S4 of docs/SVG_EDITING_PLAN.md).
//!
//! Usage:
//!   batman-studio frame <t> <out.png> [--project p.json|dir]
//!   batman-studio strip <t0> <t1> <n> <dir> [--project p.json|dir]
//!   batman-studio project <dir>              write default project.json
//!   batman-studio export <out.mp4> [audio.wav] [--project p.json|dir]
//!   batman-studio svg check <file…> [--scene id] [--title s] [--subtitle s]
//!                                   [--card s] [--darkness d]
//!   batman-studio svg render <scene.svg> <t> -o out.png [--span secs]
//!                                   [--scene id] [--title s] [--subtitle s]
//!                                   [--card s] [--darkness d]
//!   batman-studio gui [project-dir]          (gui feature)
//!
//! Exit codes: 0 success, 1 operation failed (validation/export/render),
//! 2 usage or font error.
//!
//! The `svg` subcommands are the "edit by code" front door: they drive
//! the exact same `svgscene` API the GUI and the renderer use
//! (substitute → validate → parse → rasterize), so CLI diagnostics are
//! authoritative — no duplicated logic (EffectCraft: all frontends drive
//! the same Session).

mod audio;
mod export;
mod project;
mod renderer;
mod svgcompose;
mod svgscene;
mod timeline;
#[cfg(feature = "gui")]
mod ui;

use crate::audio::lipsync::SpeechSource;
use crate::project::model::{default_project, Project};
use crate::renderer::subtitles::FontStore;
use crate::renderer::RenderContext;
use crate::svgscene::loader;
use crate::svgscene::template::SceneParams;
use crate::timeline::timing::Timeline;
use crate::timeline::transitions::evaluate;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

fn font_path() -> PathBuf {
    // Resolve the bundled font relative to the crate root / cwd.
    let cwd = std::env::current_dir().expect("cwd");
    let exe = std::env::current_exe().ok();
    let mut candidates = vec![
        cwd.join("assets/fonts/NotoNaskhArabic.ttf"),
        cwd.join("batman-studio/assets/fonts/NotoNaskhArabic.ttf"),
        // System install (.deb): fonts under /usr/share/batman-studio
        // (see packaging/), resolved absolutely and relative to the
        // binary so /usr/local installs work too.
        PathBuf::from("/usr/share/batman-studio/assets/fonts/NotoNaskhArabic.ttf"),
    ];
    if let Some(e) = exe.as_ref().and_then(|p| p.parent()) {
        candidates.push(e.join("../assets/fonts/NotoNaskhArabic.ttf"));
        candidates.push(e.join("../share/batman-studio/assets/fonts/NotoNaskhArabic.ttf"));
    }
    for c in &candidates {
        if c.exists() { return c.clone(); }
    }
    candidates[0].clone()
}

/// Load the bundled Arabic font, reporting failure as exit code 2.
fn load_font(err: &mut impl Write) -> Result<FontStore, i32> {
    FontStore::from_file(&font_path()).map_err(|e| {
        let _ = writeln!(err, "font error: {}", e);
        2
    })
}

/// Split subcommand arguments into positionals and `--key value` flags
/// (`-o` is an alias for `--out`). A flag consumes the next token as
/// its value unless that token is itself a flag; a trailing or
/// flag-adjacent `--key` is boolean (empty value).
fn split_flags(args: &[String]) -> (Vec<String>, HashMap<String, String>) {
    let mut positional = Vec::new();
    let mut flags = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let name = if a == "-o" {
            Some("out".to_string())
        } else {
            a.strip_prefix("--").map(str::to_string)
        };
        match name {
            Some(name) => match args.get(i + 1).filter(|v| !v.starts_with('-')) {
                Some(v) => {
                    flags.insert(name, v.clone());
                    i += 2;
                }
                None => {
                    flags.insert(name, String::new());
                    i += 1;
                }
            },
            None => {
                positional.push(a.clone());
                i += 1;
            }
        }
    }
    (positional, flags)
}

/// SceneParams from the `--scene/--title/--subtitle/--card/--darkness`
/// flags; `fallback_scene` (the file stem) applies when --scene is not
/// given. Unspecified text fields stay empty — a scene referencing
/// `{{card}}` then fails validation unless `--card` is passed, which is
/// exactly the CI signal you want.
fn scene_params_from_flags(flags: &HashMap<String, String>, fallback_scene: &str) -> SceneParams {
    SceneParams {
        scene_id: flags.get("scene").cloned().unwrap_or_else(|| fallback_scene.to_string()),
        title: flags.get("title").cloned().unwrap_or_default(),
        subtitle: flags.get("subtitle").cloned().unwrap_or_default(),
        card: flags.get("card").cloned().unwrap_or_default(),
        darkness: flags.get("darkness").and_then(|d| d.parse().ok()).unwrap_or(0.35),
    }
}

/// Load a `--project` value: a project.json file or a directory
/// containing one (the ProjectManager/GUI convention). Returns the
/// project, its directory (for svgScene-relative paths) and the parsed
/// SVG scene registry; broken scenes warn on stderr and fall back to
/// the legacy render for that scene — same philosophy as the GUI.
fn open_cli_project(
    path: &Path,
    err: &mut impl Write,
) -> Result<(Project, Option<PathBuf>, loader::SceneMap), String> {
    let (project, dir) = if path.is_dir() {
        (
            crate::project::serializer::open_project(&path.join("project.json"))?,
            Some(path.to_path_buf()),
        )
    } else {
        (
            crate::project::serializer::open_project(path)?,
            path.parent().map(|p| p.to_path_buf()),
        )
    };
    let (map, errors) = loader::load_scene_registry(&project, dir.as_deref());
    for e in &errors {
        let _ = writeln!(err, "warning: svg scene: {e}");
    }
    Ok((project, dir, map))
}

/// CLI entry point, testable: all output goes through the writers and
/// the process exit code is returned instead of exiting in place.
pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    match args.get(1).map(|s| s.as_str()) {
        Some("svg") => run_svg(args.get(2..).unwrap_or(&[]), out, err),
        Some("frames") => run_frames(args.get(2..).unwrap_or(&[]), out, err),
        Some("frame") => run_frame(args.get(2..).unwrap_or(&[]), out, err),
        Some("strip") => run_strip(args.get(2..).unwrap_or(&[]), out, err),
        Some("export") => run_export(args.get(2..).unwrap_or(&[]), out, err),
        Some("project") => {
            let dir = args.get(2).cloned().unwrap_or_else(|| "My-Batman-Video".into());
            match project::manager::ProjectManager::create(Path::new(&dir)) {
                Ok(p) => {
                    let _ = writeln!(out, "created project {} ({} scenes)", dir, p.scenes.len());
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "error: {}", e);
                    1
                }
            }
        }
        #[cfg(feature = "gui")]
        Some("gui") => {
            // gui [project-dir] — open the studio shell (P0).
            let dir = args.get(2).map(PathBuf::from);
            let font = match load_font(err) { Ok(f) => f, Err(code) => return code };
            let gui_project = match &dir {
                Some(d) => match project::manager::ProjectManager::open(d) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = writeln!(err, "error opening {}: {}", d.display(), e);
                        return 1;
                    }
                },
                None => default_project(),
            };
            match ui::run(gui_project, dir, font) {
                Ok(()) => 0,
                Err(e) => {
                    let _ = writeln!(err, "error: {}", e);
                    1
                }
            }
        }
        Some(_) => {
            let _ = writeln!(err, "unknown command: {}", sub_name(args));
            usage(err);
            2
        }
        None => {
            usage(out);
            0
        }
    }
}

/// First non-flag token after the program name (for error messages).
fn sub_name(args: &[String]) -> String {
    args.get(1).cloned().unwrap_or_default()
}

fn usage(w: &mut impl Write) {
    let _ = writeln!(
        w,
        "usage: batman-studio frame <t> <out.png> [--project p.json|dir] | strip <t0> <t1> <n> <dir> [--project p.json|dir] | project <dir> | export <out.mp4> [audio.wav] [--project p.json|dir] | svg check <file…> | svg render <scene.svg> <t> -o out.png | frames create|list|add-layer|set-layer --project <dir>{}",
        if cfg!(feature = "gui") { " | gui [project-dir]" } else { "" }
    );
}

// ---------------- SVG scene subcommands (S4) ----------------

/// `svg check <file…>` — substitute + validate each file; print per-file
/// diagnostics. Exit 0 only when every file passes (CI-ready).
fn run_svg_check(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (files, flags) = split_flags(args);
    if files.is_empty() {
        let _ = writeln!(
            err,
            "usage: batman-studio svg check <file…> [--scene id] [--card s] [--darkness d]"
        );
        return 2;
    }
    let mut failed = 0usize;
    for f in &files {
        // Bare scene names ("scene01.svg") resolve against the bundled
        // search path (installed share dir, then CWD assets/scenes).
        let path = loader::resolve_scene_path(f, None);
        let fallback_scene = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "scene".into());
        let params = scene_params_from_flags(&flags, &fallback_scene);
        let src = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                failed += 1;
                let _ = writeln!(err, "FAIL {f}\n  io error: {e}");
                continue;
            }
        };
        // Same pipeline as the renderer: substitution, then validation.
        let substituted = crate::svgscene::template::apply(&src, &params);
        match crate::svgscene::validate::validate(&substituted) {
            Ok(()) => {
                let _ = writeln!(out, "ok   {f}");
            }
            Err(e) => {
                failed += 1;
                let _ = writeln!(err, "FAIL {f}");
                for line in e.to_string().lines() {
                    let _ = writeln!(err, "  {line}");
                }
            }
        }
    }
    if failed > 0 {
        let _ = writeln!(err, "{failed} file(s) failed contract validation");
        1
    } else {
        0
    }
}

/// `svg render <scene.svg> <t> -o out.png [--span secs]` — deterministic
/// headless snapshot of one scene at time `t` (animation window
/// [0, span], default 5 s), rendered through the in-engine pipeline.
fn run_svg_render(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let Some(scene_path) = pos.first() else {
        let _ = writeln!(
            err,
            "usage: batman-studio svg render <scene.svg> <t> -o out.png [--span secs] [--scene id] [--card s] [--darkness d]"
        );
        return 2;
    };
    let Some(out_png) = flags.get("out").filter(|s| !s.is_empty()) else {
        let _ = writeln!(err, "error: svg render needs -o out.png");
        return 2;
    };
    let t: f64 = pos.get(1).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let span: f64 = flags.get("span").and_then(|s| s.parse().ok()).unwrap_or(5.0);
    let fallback_scene = Path::new(scene_path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "scene".into());
    let params = scene_params_from_flags(&flags, &fallback_scene);

    let resolved = loader::resolve_scene_path(scene_path, None);
    let scene = match crate::svgscene::SvgScene::from_file(&resolved, &params) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "FAIL {scene_path}");
            for line in e.to_string().lines() {
                let _ = writeln!(err, "  {line}");
            }
            return 1;
        }
    };
    let mut pixmap = tiny_skia::Pixmap::new(720, 1280).expect("scene pixmap");
    scene.render_timed(&mut pixmap, t, 0.0, span);
    match pixmap.save_png(out_png) {
        Ok(()) => {
            let _ = writeln!(out, "wrote {out_png} (t={t}, span={span})");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "error: cannot write {out_png}: {e}");
            1
        }
    }
}

fn run_svg(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("check") => run_svg_check(&args[1..], out, err),
        Some("render") => run_svg_render(&args[1..], out, err),
        _ => {
            let _ = writeln!(
                err,
                "usage: batman-studio svg check <file…> | svg render <scene.svg> <t> -o out.png"
            );
            2
        }
    }
}

// ---------------- frame-mode subcommands (Phase P1) ----------------
//
// `frames create|list|add-layer|set-layer` — the headless driving
// surface for the new frame data model (same philosophy as S4's
// `svg …`: the CLI calls the exact library functions the GUI will use,
// so CLI behaviour is authoritative and CI-testable).

/// Open a frame-mode project directory; a path to project.json opens
/// its parent. Warnings go to stderr (missing layer files etc.).
fn open_frames_project(
    path: &Path,
    err: &mut impl Write,
) -> Result<(PathBuf, project::model::Project), i32> {
    let root = if path.is_dir() { path.to_path_buf() } else {
        match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(p) => p.to_path_buf(),
            None => PathBuf::from("."),
        }
    };
    match project::frames_store::open_frame_project(&root) {
        Ok(opened) => {
            for w in &opened.warnings {
                let _ = writeln!(err, "{w}");
            }
            Ok((root, opened.project))
        }
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            Err(1)
        }
    }
}

fn run_frames_create(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let Some(dir) = pos.first() else {
        let _ = writeln!(err, "usage: batman-studio frames create <dir> [--title s]");
        return 2;
    };
    let title = flags.get("title").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| "New Frame Animation".into());
    match project::frames_store::create_frame_project(Path::new(dir), &title) {
        Ok(p) => {
            let _ = writeln!(
                out,
                "created frame project {} ({} frame(s), canvas {}x{} @ {} fps)",
                dir, p.frames.len(), p.video.width, p.video.height, p.video.fps
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "error: {e}");
            1
        }
    }
}

fn layer_source_label(source: &project::frames::LayerSource) -> String {
    use project::frames::LayerSource::*;
    match source {
        File { rel_path } => format!("file {rel_path}"),
        Asset { rel_path, overrides } if overrides.is_empty() => format!("asset {rel_path}"),
        Asset { rel_path, .. } => format!("asset {rel_path} (with overrides)"),
    }
}

fn run_frames_list(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let Some(p) = flags.get("project").or_else(|| pos.first()) else {
        let _ = writeln!(err, "usage: batman-studio frames list --project <dir>");
        return 2;
    };
    let (root, project) = match open_frames_project(Path::new(p), err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let _ = writeln!(
        out,
        "frame project {} ({} frame(s), canvas {}x{} @ {} fps):",
        root.display(),
        project.frames.len(),
        project.video.width,
        project.video.height,
        project.video.fps
    );
    for (fi, frame) in project.frames.iter().enumerate() {
        let _ = writeln!(
            out,
            "  [{}] {}  hold={}  layers={} (bottom→top)",
            fi, frame.id, frame.duration, frame.layers.len()
        );
        for (li, entry) in frame.layers.iter().enumerate() {
            let _ = writeln!(
                out,
                "    {}. {} \"{}\" {} visible={} locked={} opacity={:.2} blend={:?}",
                li,
                entry.id,
                entry.name,
                layer_source_label(&entry.source),
                entry.visible,
                entry.locked,
                entry.opacity,
                entry.blend
            );
        }
    }
    0
}

fn parse_f32_flag(flags: &HashMap<String, String>, key: &str) -> Result<Option<f32>, String> {
    match flags.get(key).filter(|s| !s.is_empty()) {
        Some(v) => v.parse::<f32>().map(Some).map_err(|_| format!("--{key} expects a number, got \"{v}\"")),
        None => Ok(None),
    }
}

fn run_frames_add_layer(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let (Some(frame_id), Some(layer_id)) = (pos.first(), pos.get(1)) else {
        let _ = writeln!(
            err,
            "usage: batman-studio frames add-layer <frame-id> <layer-id> [--name s] [--opacity f] [--blend m] [--visible 0|1] [--locked 0|1] [--from-file layer.svg] [--project dir]"
        );
        return 2;
    };
    let Some(p) = flags.get("project") else {
        let _ = writeln!(err, "error: frames add-layer needs --project <dir>");
        return 2;
    };
    let (root, mut project) = match open_frames_project(Path::new(p), err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(frame_index) = project.frames.iter().position(|f| f.id == *frame_id) else {
        let _ = writeln!(err, "error: no frame \"{frame_id}\" in project");
        return 1;
    };

    let name = flags.get("name").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| layer_id.clone());
    let opacity = match parse_f32_flag(&flags, "opacity") {
        Ok(v) => v.unwrap_or(1.0),
        Err(e) => { let _ = writeln!(err, "error: {e}"); return 2; }
    };
    let blend = match flags.get("blend").filter(|s| !s.is_empty()) {
        Some(m) => match project::frames::BlendMode::parse(m) {
            Ok(b) => b,
            Err(e) => { let _ = writeln!(err, "error: {e}"); return 2; }
        },
        None => project::frames::BlendMode::Normal,
    };
    let visible = flags.get("visible").map(|v| v != "0").unwrap_or(true);
    let locked = flags.get("locked").map(|v| v == "1").unwrap_or(false);

    // Layer document: copy an external file (--from-file) or write a
    // starter document bound to the project canvas.
    let rel = format!(
        "frames/{frame_id}/layers/{layer_id}.svg"
    );
    if flags.contains_key("from-file") && !flags.get("from-file").map(|s| s.is_empty()).unwrap_or(true) {
        let src = flags.get("from-file").unwrap();
        match std::fs::read_to_string(src) {
            Ok(svg) => {
                if let Err(e) = project::frames_store::write_layer(&root, frame_id, layer_id, &svg, false) {
                    let _ = writeln!(err, "error: {e}");
                    return 1;
                }
            }
            Err(e) => {
                let _ = writeln!(err, "error: cannot read {src}: {e}");
                return 1;
            }
        }
    } else if !root.join(&rel).exists() {
        let svg = project::frames_store::starter_svg(layer_id, project.video.width, project.video.height);
        if let Err(e) = project::frames_store::write_layer(&root, frame_id, layer_id, &svg, false) {
            let _ = writeln!(err, "error: {e}");
            return 1;
        }
    }

    let entry = project::frames::LayerEntry::file_layer(layer_id, &name, &rel)
        .with_opacity(opacity)
        .with_blend(blend);
    let mut entry = entry;
    entry.visible = visible;
    entry.locked = locked;

    if let Err(e) = project::frames::insert_layer(&mut project.frames, frame_index, usize::MAX, entry.clone()) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }
    if let Err(e) = project::frames_store::save_frame_project(&root, &project) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }
    let _ = writeln!(
        out,
        "added layer {} to {} ({}): {} opacity={:.2} blend={:?}",
        layer_id, frame_id, name, rel, entry.opacity, entry.blend
    );
    0
}

fn run_frames_set_layer(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let (Some(frame_id), Some(layer_id)) = (pos.first(), pos.get(1)) else {
        let _ = writeln!(
            err,
            "usage: batman-studio frames set-layer <frame-id> <layer-id> [--name s] [--opacity f] [--blend m] [--visible 0|1] [--locked 0|1] [--project dir]"
        );
        return 2;
    };
    let Some(p) = flags.get("project") else {
        let _ = writeln!(err, "error: frames set-layer needs --project <dir>");
        return 2;
    };
    let (root, mut project) = match open_frames_project(Path::new(p), err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let Some(frame_index) = project.frames.iter().position(|f| f.id == *frame_id) else {
        let _ = writeln!(err, "error: no frame \"{frame_id}\" in project");
        return 1;
    };
    let Some(layer_index) = project.frames[frame_index].layers.iter().position(|l| l.id == *layer_id) else {
        let _ = writeln!(err, "error: no layer \"{layer_id}\" in frame \"{frame_id}\"");
        return 1;
    };

    let mut entry = project.frames[frame_index].layers[layer_index].clone();
    let mut changed = String::new();
    if let Some(n) = flags.get("name").filter(|s| !s.is_empty()) {
        entry.name = n.clone();
        changed.push_str(" name");
    }
    if let Some(v) = flags.get("visible").filter(|s| !s.is_empty()) {
        entry.visible = v != "0";
        changed.push_str(" visible");
    }
    if let Some(v) = flags.get("locked").filter(|s| !s.is_empty()) {
        entry.locked = v == "1";
        changed.push_str(" locked");
    }
    match parse_f32_flag(&flags, "opacity") {
        Ok(Some(o)) => { entry.opacity = project::frames::clamp_opacity(o); changed.push_str(" opacity"); }
        Ok(None) => {}
        Err(e) => { let _ = writeln!(err, "error: {e}"); return 2; }
    }
    if let Some(m) = flags.get("blend").filter(|s| !s.is_empty()) {
        match project::frames::BlendMode::parse(m) {
            Ok(b) => { entry.blend = b; changed.push_str(" blend"); }
            Err(e) => { let _ = writeln!(err, "error: {e}"); return 2; }
        }
    }
    if changed.is_empty() {
        let _ = writeln!(err, "error: nothing to set (use --name/--visible/--locked/--opacity/--blend)");
        return 2;
    }

    let new_entry = entry.clone();
    let _old = project::frames::set_layer(&mut project.frames, frame_index, layer_index, entry.clone());
    if let Err(e) = project::frames_store::save_frame_project(&root, &project) {
        let _ = writeln!(err, "error: {e}");
        return 1;
    }
    let _ = writeln!(
        out,
        "updated layer {} in frame {} ({}): opacity={:.2} blend={:?} visible={} locked={}",
        layer_id, frame_id, changed.trim(),
        new_entry.opacity, new_entry.blend, new_entry.visible, new_entry.locked
    );
    0
}

fn run_frames(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    match args.first().map(|s| s.as_str()) {
        Some("create") => run_frames_create(&args[1..], out, err),
        Some("list") => run_frames_list(&args[1..], out, err),
        Some("add-layer") => run_frames_add_layer(&args[1..], out, err),
        Some("set-layer") => run_frames_set_layer(&args[1..], out, err),
        _ => {
            let _ = writeln!(
                err,
                "usage: batman-studio frames create <dir> [--title s] | frames list --project <dir> | frames add-layer <frame> <layer> [--project dir] | frames set-layer <frame> <layer> [--project dir]"
            );
            2
        }
    }
}

// ---------------- timeline subcommands, now --project aware ----------------

fn run_frame(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let font = match load_font(err) { Ok(f) => f, Err(code) => return code };
    let (project, map) = match flags.get("project") {
        Some(p) => match open_cli_project(Path::new(p), err) {
            Ok((proj, _dir, map)) => (proj, map),
            Err(e) => {
                let _ = writeln!(err, "error: {}", e);
                return 1;
            }
        },
        None => (default_project(), loader::SceneMap::new()),
    };
    let timeline = Timeline::from_scenes(&project.scenes, None);
    let mut ctx = RenderContext::new(&project, &timeline);
    ctx.svg_scenes.extend(map);
    let t: f64 = pos.first().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let out_png = pos.get(1).cloned().unwrap_or_else(|| "frame.png".into());
    let state = evaluate(t, &ctx.timeline, &SpeechSource::None);
    let mut pixmap =
        tiny_skia::Pixmap::new(project.video.width, project.video.height).expect("pixmap");
    renderer::render_frame(&mut pixmap, &ctx, &state, t, &font);
    match pixmap.save_png(&out_png) {
        Ok(()) => {
            let _ = writeln!(out, "wrote {out_png} (t={t})");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "error: cannot write {out_png}: {e}");
            1
        }
    }
}

fn run_strip(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let font = match load_font(err) { Ok(f) => f, Err(code) => return code };
    let (project, map) = match flags.get("project") {
        Some(p) => match open_cli_project(Path::new(p), err) {
            Ok((proj, _dir, map)) => (proj, map),
            Err(e) => {
                let _ = writeln!(err, "error: {}", e);
                return 1;
            }
        },
        None => (default_project(), loader::SceneMap::new()),
    };
    let timeline = Timeline::from_scenes(&project.scenes, None);
    let mut ctx = RenderContext::new(&project, &timeline);
    ctx.svg_scenes.extend(map);
    let t0: f64 = pos.first().and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let t1: f64 = pos
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| timeline.total_duration);
    let n: usize = pos.get(2).and_then(|s| s.parse().ok()).unwrap_or(8);
    let dir = pos.get(3).cloned().unwrap_or_else(|| "strip".into());
    if std::fs::create_dir_all(&dir).is_err() {
        let _ = writeln!(err, "error: cannot create dir {dir}");
        return 1;
    }
    let speech = SpeechSource::None;
    for i in 0..n {
        let t = t0 + (t1 - t0) * (i as f64) / ((n - 1).max(1) as f64);
        let out_png = format!("{}/f{:02}_t{:.2}.png", dir, i, t);
        let state = evaluate(t, &ctx.timeline, &speech);
        let mut pixmap =
            tiny_skia::Pixmap::new(project.video.width, project.video.height).expect("pixmap");
        renderer::render_frame(&mut pixmap, &ctx, &state, t, &font);
        if let Err(e) = pixmap.save_png(&out_png) {
            let _ = writeln!(err, "error: cannot write {out_png}: {e}");
            return 1;
        }
    }
    let _ = writeln!(out, "wrote {} frames to {}", n, dir);
    0
}

fn run_export(args: &[String], out: &mut impl Write, err: &mut impl Write) -> i32 {
    let (pos, flags) = split_flags(args);
    let font = match load_font(err) { Ok(f) => f, Err(code) => return code };
    let out_mp4 = pos.first().cloned().unwrap_or_else(|| "batman.mp4".into());
    let audio = pos.get(1).map(PathBuf::from);
    let (project, project_dir) = match flags.get("project") {
        Some(p) => match open_cli_project(Path::new(p), err) {
            Ok((proj, dir, _map)) => (proj, dir), // the pipeline loads the registry itself
            Err(e) => {
                let _ = writeln!(err, "error: {}", e);
                return 1;
            }
        },
        None => (default_project(), None),
    };
    let start = std::time::Instant::now();
    let mut progress = |done: u64, total: u64| {
        let pct = if total > 0 { done as f64 / total as f64 * 100.0 } else { 0.0 };
        let _ = write!(err, "\rrendering: {:>5.1}% ({}/{})", pct, done, total);
        let _ = err.flush();
    };
    match export::pipeline::export_video(
        &project,
        &font,
        audio.as_deref(),
        Path::new(&out_mp4),
        None,
        project_dir.as_deref(),
        &mut progress,
    ) {
        Ok(stats) => {
            let _ = writeln!(err);
            let _ = writeln!(
                out,
                "exported {} ({} frames, {:.1}s timeline) in {:.1}s",
                stats.output_path,
                stats.frames_written,
                stats.duration_secs,
                start.elapsed().as_secs_f32()
            );
            0
        }
        Err(e) => {
            let _ = writeln!(err, "\nerror: {}", e);
            1
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let code = run(&args, &mut std::io::stdout(), &mut std::io::stderr());
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_capture(args: &[&str]) -> (i32, String, String) {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut o = Vec::new();
        let mut e = Vec::new();
        let code = run(&args, &mut o, &mut e);
        (
            code,
            String::from_utf8_lossy(&o).into_owned(),
            String::from_utf8_lossy(&e).into_owned(),
        )
    }

    fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("batman_s4_{}_{tag}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const SCENE_BODY: &str =
        "<g data-layer=\"background\"><rect width=\"720\" height=\"1280\" fill=\"#ff00ff\"/></g>";

    // ---------------- svg check (S4 golden tests) ----------------

    /// Good fixture: the bundled reference scenes must all pass.
    #[test]
    fn svg_check_passes_bundled_reference_scenes() {
        let (code, o, e) = run_capture(&[
            "batman-studio",
            "svg",
            "check",
            "assets/scenes/scene01.svg",
            "assets/scenes/scene02.svg",
            "assets/scenes/scene03.svg",
        ]);
        assert_eq!(code, 0, "stderr: {e}");
        assert_eq!(o.lines().filter(|l| l.starts_with("ok ")).count(), 3, "stdout: {o}");
        assert!(e.is_empty(), "stderr: {e}");
    }

    /// Bad fixture: contract violation reports file + line + message and
    /// a non-zero exit code.
    #[test]
    fn svg_check_reports_bad_fixture_with_exit_code() {
        let dir = tempdir("bad");
        let path = dir.join("bad.svg");
        std::fs::write(
            &path,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n<g data-layer=\"wrong\"></g>\n</svg>\n",
        )
        .unwrap();
        let p = path.display().to_string();
        let (code, o, e) = run_capture(&["batman-studio", "svg", "check", &p]);
        assert_eq!(code, 1);
        assert!(o.is_empty());
        assert!(e.contains("FAIL"), "stderr: {e}");
        assert!(e.contains("line 2: unknown data-layer \"wrong\""), "stderr: {e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Template passthrough (documented semantics): known vars always
    /// substitute (an unspecified text param becomes the empty string —
    /// the model's `card: ""` default is a legitimate project state),
    /// while unknown vars fail validation. `--card` overrides the value.
    #[test]
    fn svg_check_flag_params_drive_substitution() {
        let dir = tempdir("params");
        let with_card = dir.join("with_card.svg");
        std::fs::write(
            &with_card,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n<g data-layer=\"mid\" data-card=\"{{card}}\"><rect width=\"10\" height=\"10\"/></g>\n</svg>\n",
        )
        .unwrap();
        let p = with_card.display().to_string();
        // Known-but-unspecified {{card}}: substitutes empty, still valid.
        let (code, o, e) = run_capture(&["batman-studio", "svg", "check", &p]);
        assert_eq!(code, 0, "stdout: {o} stderr: {e}");
        // --card overrides; --scene sets the {{scene}} var too.
        let (code, o, _) = run_capture(&[
            "batman-studio", "svg", "check", &p, "--card", "لست وحدك", "--scene", "01_tired",
        ]);
        assert_eq!(code, 0, "with --card must pass");
        assert!(o.contains("ok"), "stdout: {o}");

        // Unknown variables must fail regardless of flags.
        let unknown = dir.join("unknown_var.svg");
        std::fs::write(
            &unknown,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n<g data-layer=\"mid\" data-card=\"{{nobody}}\"><rect width=\"10\" height=\"10\"/></g>\n</svg>\n",
        )
        .unwrap();
        let (code, _, e) = run_capture(&["batman-studio", "svg", "check", &unknown.display().to_string()]);
        assert_eq!(code, 1);
        assert!(e.contains("unresolved template variable {{nobody}}"), "stderr: {e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- svg render (S4 golden test) ----------------

    /// Golden: CLI render must be pixel-identical to the in-engine
    /// pipeline (same substitute→validate→parse→render_timed path).
    #[test]
    fn svg_render_matches_in_engine_pixmap() {
        let dir = tempdir("golden");
        let out_png = dir.join("golden.png");
        let p = out_png.display().to_string();
        let (code, o, e) = run_capture(&[
            "batman-studio", "svg", "render", "assets/scenes/scene01.svg", "2.5",
            "-o", &p, "--span", "10",
        ]);
        assert_eq!(code, 0, "stderr: {e}");
        assert!(o.contains("wrote"), "stdout: {o}");

        // In-engine reference: identical inputs, identical pipeline.
        let params = SceneParams {
            scene_id: "scene01".into(),
            title: String::new(),
            subtitle: String::new(),
            card: String::new(),
            darkness: 0.35,
        };
        let scene = crate::svgscene::SvgScene::from_file(
            Path::new("assets/scenes/scene01.svg"),
            &params,
        )
        .unwrap();
        let mut reference = tiny_skia::Pixmap::new(720, 1280).unwrap();
        scene.render_timed(&mut reference, 2.5, 0.0, 10.0);

        // Decode the written PNG and compare straight-alpha pixels.
        let decoded = image::open(&out_png).expect("decode png").to_rgba8();
        assert_eq!(
            (decoded.width(), decoded.height()),
            (reference.width() as u32, reference.height() as u32)
        );
        for (i, prem) in reference.pixels().iter().enumerate() {
            let d = prem.demultiply();
            let px = decoded.get_pixel((i as u32) % 720, (i as u32) / 720);
            assert_eq!(
                [px[0], px[1], px[2], px[3]],
                [d.red(), d.green(), d.blue(), d.alpha()],
                "pixel {i} differs"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- --project flag (SVG-aware headless pipeline) ----------------

    fn svg_project_dir(tag: &str) -> PathBuf {
        let dir = tempdir(tag);
        std::fs::write(
            dir.join("scene01.svg"),
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 720 1280\">\n{SCENE_BODY}\n</svg>\n"
            ),
        )
        .unwrap();
        let mut project = default_project();
        project.scenes[0].svg_scene = Some("scene01.svg".into());
        crate::project::serializer::save_project_json(&project, &dir.join("project.json"))
            .unwrap();
        dir
    }

    #[test]
    fn frame_project_flag_renders_svg_scene() {
        let dir = svg_project_dir("frame");
        let out_png = dir.join("f.png");
        let p = out_png.display().to_string();
        let d = dir.display().to_string();
        let (code, _, e) = run_capture(&["batman-studio", "frame", "1.0", &p, "--project", &d]);
        assert_eq!(code, 0, "stderr: {e}");
        let decoded = image::open(&out_png).expect("decode png").to_rgba8();
        // Magenta scene background survives the 0.65 vignette.
        let px = decoded.get_pixel(360, 100);
        assert!(px[0] > 50 && px[1] < 10, "svg background expected: {:?}", px);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn strip_project_flag_renders_svg_scene() {
        let dir = svg_project_dir("strip");
        let strip_dir = dir.join("strip");
        let sd = strip_dir.display().to_string();
        let d = dir.display().to_string();
        let (code, o, e) = run_capture(&[
            "batman-studio", "strip", "0.0", "1.0", "3", &sd, "--project", &d,
        ]);
        assert_eq!(code, 0, "stderr: {e}");
        assert!(o.contains("wrote 3 frames"), "stdout: {o}");
        let decoded =
            image::open(strip_dir.join("f00_t0.00.png")).expect("decode").to_rgba8();
        let px = decoded.get_pixel(360, 100);
        assert!(px[0] > 50 && px[1] < 10, "svg background expected: {:?}", px);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The "existing headless export, now SVG-aware" front door.
    /// ffmpeg-gated like the pipeline tests.
    #[test]
    fn export_project_flag_exports_svg_project() {
        if which::which("ffmpeg").is_err() {
            eprintln!("skipping: ffmpeg not found");
            return;
        }
        let dir = svg_project_dir("export");
        // Trim the timeline so the run stays fast.
        let mut project = default_project();
        project.scenes.truncate(1);
        project.scenes[0].duration = 0.4;
        project.video.fps = 10;
        crate::project::serializer::save_project_json(&project, &dir.join("project.json"))
            .unwrap();
        let out_mp4 = dir.join("out.mp4");
        let m = out_mp4.display().to_string();
        let d = dir.display().to_string();
        let (code, o, e) = run_capture(&["batman-studio", "export", &m, "--project", &d]);
        assert_eq!(code, 0, "stdout: {o} stderr: {e}");
        assert!(out_mp4.exists());
        assert!(std::fs::metadata(&out_mp4).unwrap().len() > 1000);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- frame-mode CLI (Phase P1 golden tests) ----------------

    #[test]
    fn frames_cli_create_list_add_set_roundtrip() {
        let dir = tempdir("frames-cli");
        let d = dir.display().to_string();

        // create
        let (code, o, e) = run_capture(&["batman-studio", "frames", "create", &d, "--title", "اختبار"]);
        assert_eq!(code, 0, "stderr: {e}");
        assert!(o.contains("1 frame(s)"), "stdout: {o}");
        // skeleton on disk
        for sub in ["assets", "frames", "thumbnails", "metadata", "exports"] {
            assert!(dir.join(sub).is_dir(), "missing subdir {sub}");
        }
        assert!(dir.join("frames/frame_001/layers/background.svg").exists());

        // add-layer (starter document is written for a new layer)
        let (code, o, e) = run_capture(&[
            "batman-studio", "frames", "add-layer", "frame_001", "eyes",
            "--name", "Eyes", "--opacity", "0.5", "--blend", "multiply", "--project", &d,
        ]);
        assert_eq!(code, 0, "stderr: {e}");
        assert!(o.contains("frames/frame_001/layers/eyes.svg"), "stdout: {o}");
        assert!(dir.join("frames/frame_001/layers/eyes.svg").exists());

        // set-layer
        let (code, _o, e) = run_capture(&[
            "batman-studio", "frames", "set-layer", "frame_001", "eyes",
            "--visible", "0", "--locked", "1", "--project", &d,
        ]);
        assert_eq!(code, 0, "stderr: {e}");

        // list reflects everything; reopening produced no warnings
        let (code, o, e) = run_capture(&["batman-studio", "frames", "list", "--project", &d]);
        assert_eq!(code, 0, "stderr: {e}");
        assert!(o.contains("eyes \"Eyes\" file frames/frame_001/layers/eyes.svg"), "stdout: {o}");
        assert!(o.contains("visible=false locked=true opacity=0.50 blend=Multiply"), "stdout: {o}");
        assert!(e.is_empty(), "stderr should be warning-free: {e}");

        // project.json carries frame metadata without layers; frame.json has them
        let pj = std::fs::read_to_string(dir.join("project.json")).unwrap();
        assert!(pj.contains("\"editorMode\": \"frames\""), "{pj}");
        assert!(!pj.contains("\"layers\""), "project.json must not duplicate layer entries: {pj}");
        let fj = std::fs::read_to_string(dir.join("frames/frame_001/frame.json")).unwrap();
        assert!(fj.contains("\"relPath\""), "{fj}");
        assert!(fj.contains("\"blend\": \"multiply\""), "{fj}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn frames_cli_error_contract() {
        let dir = tempdir("frames-cli-err");
        let d = dir.display().to_string();
        run_capture(&["batman-studio", "frames", "create", &d]);

        // unknown frame id -> exit 1
        let (code, _, e) = run_capture(&[
            "batman-studio", "frames", "add-layer", "nope", "x", "--project", &d,
        ]);
        assert_eq!(code, 1);
        assert!(e.contains("no frame \"nope\""), "stderr: {e}");

        // duplicate layer id -> exit 1
        let (code, _, e) = run_capture(&[
            "batman-studio", "frames", "add-layer", "frame_001", "background", "--project", &d,
        ]);
        assert_eq!(code, 1);
        assert!(e.contains("already exists"), "stderr: {e}");

        // unknown frames subcommand -> usage, exit 2
        let (code, _, e) = run_capture(&["batman-studio", "frames", "frobnicate"]);
        assert_eq!(code, 2);
        assert!(e.contains("usage:"), "stderr: {e}");

        // timeline project rejected with a clear error
        let tl = tempdir("frames-cli-tl");
        let tld = tl.display().to_string();
        let _ = crate::project::manager::ProjectManager::create(Path::new(&tl));
        let (code, _, e) = run_capture(&["batman-studio", "frames", "list", "--project", &tld]);
        assert_eq!(code, 1);
        assert!(e.contains("editorMode"), "stderr: {e}");
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&tl).ok();
    }

    #[test]
    fn timeline_project_json_stays_free_of_frame_keys() {
        // Old-mode projects must not gain the new keys on save.
        let p = crate::project::model::default_project();
        let dir = tempdir("frames-cli-compat");
        crate::project::serializer::save_project_json(&p, &dir.join("project.json")).unwrap();
        let text = std::fs::read_to_string(dir.join("project.json")).unwrap();
        assert!(!text.contains("editorMode"), "{text}");
        assert!(!text.contains("\"frames\""), "{text}");
        assert!(text.contains("\"scenes\""), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---------------- exit code contract ----------------

    #[test]
    fn unknown_command_exits_2_and_no_args_prints_usage() {
        let (code, _, e) = run_capture(&["batman-studio", "frobnicate"]);
        assert_eq!(code, 2);
        assert!(e.contains("unknown command"), "stderr: {e}");
        let (code, o, _) = run_capture(&["batman-studio"]);
        assert_eq!(code, 0);
        assert!(o.contains("usage:"), "stdout: {o}");
    }

    #[test]
    fn missing_project_file_exits_1() {
        let (code, _, e) = run_capture(&[
            "batman-studio", "frame", "1.0", "x.png", "--project", "/nonexistent/p.json",
        ]);
        assert_eq!(code, 1);
        assert!(e.contains("error:"), "stderr: {e}");
    }
}
