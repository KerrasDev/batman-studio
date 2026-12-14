//! batman-studio — headless renderer CLI (Stage 0).
//!
//! Usage:
//!   batman-studio frame <t> <out.png>        render one frame at time t
//!   batman-studio strip <t0> <t1> <n> <dir>  render n frames evenly
//!   batman-studio project <dir>              write default project.json

mod audio;
mod export;
mod project;
mod renderer;
mod svgscene;
mod timeline;
#[cfg(feature = "gui")]
mod ui;

use crate::audio::lipsync::SpeechSource;
use crate::project::model::default_project;
use crate::renderer::subtitles::FontStore;
use crate::renderer::RenderContext;
use crate::timeline::timing::Timeline;
use crate::timeline::transitions::evaluate;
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let font = match FontStore::from_file(&font_path()) {
        Ok(f) => f,
        Err(e) => { eprintln!("font error: {}", e); std::process::exit(2); }
    };

    let project = default_project();
    let timeline = Timeline::from_scenes(&project.scenes, None);
    let ctx = RenderContext::new(&project, &timeline);
    let speech = SpeechSource::None;

    match args.get(1).map(|s| s.as_str()) {
        Some("frame") => {
            let t: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            let out = args.get(3).cloned().unwrap_or_else(|| "frame.png".into());
            render_to_png(&ctx, &font, &speech, t, Path::new(&out));
            println!("wrote {} (t={})", out, t);
        }
        Some("strip") => {
            let t0: f64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.0);
            let t1: f64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(107.0);
            let n: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(8);
            let dir = args.get(5).cloned().unwrap_or_else(|| "strip".into());
            std::fs::create_dir_all(&dir).expect("create dir");
            for i in 0..n {
                let t = t0 + (t1 - t0) * (i as f64) / ((n - 1).max(1) as f64);
                let out = format!("{:}/f{:02}_t{:.2}.png", dir, i, t);
                render_to_png(&ctx, &font, &speech, t, Path::new(&out));
            }
            println!("wrote {} frames to {}", n, dir);
        }
        Some("project") => {
            let dir = args.get(2).cloned().unwrap_or_else(|| "My-Batman-Video".into());
            match project::manager::ProjectManager::create(Path::new(&dir)) {
                Ok(p) => println!("created project {} ({} scenes)", dir, p.scenes.len()),
                Err(e) => { eprintln!("error: {}", e); std::process::exit(1); }
            }
        }
        #[cfg(feature = "gui")]
        Some("gui") => {
            // gui [project-dir] — open the studio shell (P0).
            // A directory argument is accepted but only displayed for
            // now; opening/saving project.json arrives in P4.
            let dir = args.get(2).map(PathBuf::from);
            let gui_project = match &dir {
                Some(d) => match project::manager::ProjectManager::open(d) {
                    Ok(p) => p,
                    Err(e) => { eprintln!("error opening {}: {}", d.display(), e); std::process::exit(1); }
                },
                None => default_project(),
            };
            if let Err(e) = ui::run(gui_project, dir, font) {
                eprintln!("error: {}", e);
                std::process::exit(1);
            }
        }
        Some("export") => {
            // export <out.mp4> [audio.wav]
            let out = args.get(2).cloned().unwrap_or_else(|| "batman.mp4".into());
            let audio = args.get(3).map(|s| Path::new(s));
            let start = std::time::Instant::now();
            let progress = |done: u64, total: u64| {
                let pct = if total > 0 { done as f64 / total as f64 * 100.0 } else { 0.0 };
                eprint!("\rrendering: {:>5.1}% ({}/{})", pct, done, total);
            };
            match export::pipeline::export_video(&project, &font, audio, Path::new(&out), None, None, &progress) {
                Ok(stats) => {
                    eprintln!();
                    println!(
                        "exported {} ({} frames, {:.1}s timeline) in {:.1}s",
                        stats.output_path, stats.frames_written, stats.duration_secs,
                        start.elapsed().as_secs_f32()
                    );
                }
                Err(e) => { eprintln!("error: {}", e); std::process::exit(1); }
            }
        }
        _ => {
            eprintln!("usage: batman-studio frame <t> <out.png> | strip <t0> <t1> <n> <dir> | project <dir> | export <out.mp4> [audio.wav]{}",
                if cfg!(feature = "gui") { " | gui [project-dir]" } else { "" });
        }
    }
}

fn render_to_png(
    ctx: &RenderContext,
    font: &FontStore,
    speech: &SpeechSource,
    t: f64,
    out: &Path,
) {
    let state = evaluate(t, &ctx.timeline, speech);
    let mut pixmap = tiny_skia::Pixmap::new(720, 1280).expect("pixmap");
    renderer::render_frame(&mut pixmap, ctx, &state, t, font);
    pixmap.save_png(out).expect("save png");
}