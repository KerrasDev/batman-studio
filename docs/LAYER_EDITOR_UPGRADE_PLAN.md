# Architecture Upgrade Plan — Layer-Based, Code-Driven SVG Frame-by-Frame Animation Editor

**Project:** batman-studio · **Status:** approved — implementation in progress (Phase 1 done) · **Basis:** repository analyzed at commit `83f5dc5` (Phase S complete: svgscene core, animation bindings, project integration, CLI front door, packaging/CI/docs)

> **Repository state note (updated at Phase P1).** The checkout lost during planning has been restored: the branch was re-cloned at commit `6585061` (S1) and Phases S2–S5 were re-applied via `git am` from the `download/0001…0004-*.patch` files, then pushed. Phase P1 of this plan is now implemented on top (commit history: S1 → S2 → S3 → S4 → S5 → docs → P1).

---

## 1. Executive summary

The requested upgrade turns batman-studio from a **time-driven video generator** (107 s timeline, procedural renderer, one optional SVG background per scene) into a **frame-based, layer-based SVG animation editor** following the rule:

> Animation Project → Frames → SVG Layers → SVG Source Code.

The good news: roughly **60 % of the required engine already exists** and was hardened in Phases S1–S5. The `svgscene` module already does per-layer SVG parsing, contract validation with `file:line` diagnostics, per-layer time-driven compositing with opacity/transform, template substitution, file watching with ~1 s live reload, and a three-tier resource resolution. What does not exist is the **frame data model**, the **frame compositor** (as opposed to the current per-scene compositor), the **code editor UI**, the **layer manager UI**, the **dual-mode timeline**, and **cross-frame asset reuse**.

This plan maps every requirement of the architecture specification onto concrete existing code, defines the new data model and file layout, gives a file-level implementation plan in 8 phases with functional tests per phase, lists dependencies, and closes with risks and the decisions that need explicit approval before any source file is touched.

**Headline decisions proposed (details in §11):**

| # | Decision | Default | Why it matters |
|---|----------|---------|----------------|
| D1 | Frame storage | `.frames/frame-NNN.json` sidecar files (one per frame) | git-diffable, per-frame recovery, matches EffectCraft's file-per-asset layout |
| D2 | Layer identity | UUID per layer, stable across frames | cross-frame layer tracking (“same logo on frames 12-40”) |
| D3 | Layer source | inline SVG **or** `src` file reference | reuse assets without duplication |
| D4 | Timeline model | dual mode: `time` (legacy 107 s) xor `frames` (N × duration) | no breaking change to existing projects |
| D5 | Compositor | new `svgcompose` crate module alongside `svgscene` | svgscene stays untouched for the legacy pipeline |
| D6 | Editor UI | new `FrameEditor` panel + layer manager, added to the existing egui shell | reuses preview worker, theme, undo stack |

---

## 2. Terminology

| Term | Meaning |
|------|---------|
| **Frame** | one 720×1280 output image; a composition of 1…N ordered layers, displayed for `duration_ms` |
| **Layer** | one SVG document instance inside a frame; has geometry, z-order, effects, timing |
| **Layer source** | either inline `<svg>` XML stored in the frame file, or a path reference to an `.svg` asset file |
| **Composition** | the ordered layer stack of one frame — the EffectCraft “svg crate” equivalent |
| **Scene (legacy)** | the existing `Scene` struct: time-driven background + character + subtitles, unchanged |
| **svgscene** | existing module (Phase S): parses/validates/animates/rasterizes one scene SVG |
| **svgcompose** | new module (this plan): parses/validates/composes **multi-layer frames** |

---

## 3. Current architecture (what exists and is reused)

### 3.1 Module map (relevant parts)

| Module | Role | Reuse in this plan |
|--------|------|--------------------|
| `src/svgscene/mod.rs` | `SvgScene`: usvg parse, `render()` fit-scale rasterize, `render_timed()` per-layer compositing | **reused as-is** — `svgcompose` renders each layer through `SvgScene::render` |
| `src/svgscene/template.rs` | `{{scene}}/{{title}}/{{subtitle}}/{{card}}/{{darkness}}` substitution | **reused with a new param set** (`FrameParams`) |
| `src/svgscene/validate.rs` | viewBox / no-`<text>` / `data-layer` / `data-animate` contract | **reused as-is** (same contract applies per layer) |
| `src/svgscene/animate.rs` | `data-animate` evaluation (fade/slide-up/flash/blink/pulse) | reused for **in-frame** entrance animations; frame-level timing is new |
| `src/svgscene/watch.rs` | polling mtime+len watcher | **reused as-is** for asset live reload |
| `src/svgscene/loader.rs` | project → `SceneMap` registry, 3-tier path resolution | **extended** to a generic `AssetRegistry` (frame layers reference the same resolver) |
| `src/renderer/mod.rs` | `render_frame()`: background → character → subtitles → vignette | unchanged; frame mode **bypasses** it via a new `render_frame_composition()` |
| `src/timeline/transitions.rs` | `FrameState`, smoothstep, blink constants | unchanged (legacy mode only) |
| `src/ui/app.rs` | egui shell: panels, undo, preview worker, theme | **extended** with the new `FrameEditor` panel |
| `src/ui/preview.rs` | `PreviewWorker`, `render_frame_at` shared pipeline | **extended**: `render_composition_at()` for frame mode |
| `src/project/model.rs` | schema v1 `Project` | **extended** with optional `frames` field (schema v2) |
| `src/project/serializer.rs` | JSON load/save, legacy import | **extended** for v2 + `.frames/` sidecars |
| `src/export/pipeline.rs` | ffmpeg rawvideo pipe | **extended**: iterate frames instead of timeline sampling in frame mode |

### 3.2 What the existing svgscene already guarantees (leveraged, not rebuilt)

- **Contract validation** with `file:line` diagnostics (S3, `validate.rs`): every layer file is checked before parse, so the frame compositor never sees malformed SVG.
- **Per-layer compositing** (S2, `render_timed`): opacity/translate per top-level `<g>` via `resvg::render_node`; a static layer takes the pixel-identical whole-tree fast path.
- **Deterministic rasterization** (S1, `render()`): fit-scale to any canvas, verified pixel-identical across runs.
- **Live reload** (S3, `watch.rs`): mtime+len polling with exactly-once change reporting.
- **Three-tier resource resolution** (S5, `loader.rs`): project dir → installed share dir → CWD assets; absolute paths as-is.

---

## 4. Target architecture

### 4.1 Data model (schema v2)

```jsonc
// project.json (v2) — additive; v1 files parse unchanged (frames = null)
{
  "schemaVersion": 2,
  "meta": { "title": "…", "created": "…", "app": "batman-studio" },
  "video": { "width": 720, "height": 1280, "fps": 30 },
  "audio": null,
  "background": { "mode": "procedural", "darkness": 0.35, "rain": true, "desk": false },
  "scenes": [ … legacy, untouched … ],
  "timeline": {                 // NEW — dual mode (D4)
    "mode": "frames",           // "time" = legacy 107 s pipeline
    "frameDurationMs": 1000,    // per-frame display time in frames mode
  },
  "frames": null                // inline frames (rare); normally the sidecar dir is used
}
```

```jsonc
// .frames/frame-007.json — one sidecar per frame (D1)
{
  "schemaVersion": 2,
  "index": 7,
  "durationMs": 1000,
  "layers": [
    {
      "id": "0f8a…",                 // UUID (D2)
      "name": "background",
      "z": 0,
      "source": { "kind": "asset", "path": "assets/layers/night-city.svg" },  // D3
      "geometry": { "x": 0, "y": 0, "scale": 1.0, "rotation": 0.0, "opacity": 1.0 },
      "effects": { "blur": 0.0, "brightness": 1.0 },
      "timing": { "inMs": 0, "outMs": null },   // null = visible for the whole frame
      "animate": null                  // legacy data-animate string or null
    },
    {
      "id": "9c21…",
      "name": "title",
      "z": 1,
      "source": { "kind": "inline", "svg": "<svg …>…</svg>" },
      "geometry": { "x": 60, "y": 140, "scale": 1.0, "rotation": 0.0, "opacity": 1.0 },
      "effects": null,
      "timing": { "inMs": 200, "outMs": 800 },
      "animate": "slide-up"
    }
  ]
}
```

**Rust structs** (new file `src/project/frames.rs`):

```rust
pub struct FrameTimeline { pub mode: TimelineMode, pub frame_duration_ms: u32 }
pub enum TimelineMode { Time, Frames }
pub struct Frame { pub index: usize, pub duration_ms: u32, pub layers: Vec<Layer> }
pub struct Layer {
    pub id: String,            // uuid v4 (simple inline generator, no dep)
    pub name: String,
    pub z: i32,                // explicit z-order; render sorts by (z, id)
    pub source: LayerSource,   // Asset { path } | Inline { svg }
    pub geometry: Geometry,    // x, y, scale, rotation, opacity
    pub effects: Option<Effects>,
    pub timing: Option<LayerTiming>, // in/out ms within the frame
    pub animate: Option<String>,     // validated against KNOWN_ANIMATIONS
}
```

Serde rules (same philosophy as `svgScene` in Phase S3):
- `frames` / `timeline` fields: `#[serde(default, skip_serializing_if = "Option::is_none")]` — v1 files round-trip byte-identically.
- camelCase JSON keys (`frameDurationMs`, `durationMs`, `inMs`) mirroring the existing `svgScene`/`audioFile` convention.

### 4.2 Frame compositor (`src/svgcompose/`)

```rust
// src/svgcompose/mod.rs
pub struct Composition { layers: Vec<ResolvedLayer> }   // z-sorted
pub struct FrameCanvas { pixmap: Pixmap }               // 720×1280

impl Composition {
    pub fn from_frame(frame: &Frame, assets: &AssetRegistry) -> Result<Composition, ComposeError>;
    pub fn render_at(&self, canvas: &mut Pixmap, t_ms: u32);   // per-layer opacity/transform
}
```

Layer rendering reuses `SvgScene::render` (fit-scale into a transform);
`render_at` composites in z-order with per-layer `opacity`/`translate` —
the same `resvg::render_node` + `PixmapPaint::opacity` pattern proven in
`svgscene::render_timed`. Inline sources are parsed once and cached by
`AssetRegistry` (content-hash keyed), so N frames referencing one asset
parse it once.

### 4.3 UI (`src/ui/frames.rs`)

New panel added to the existing shell (behind `timeline.mode == Frames`):

- **Frame strip** (bottom): one thumbnail per frame (rendered off-thread
  by the existing preview worker, cached by revision), click to select,
  drag to reorder, + / − / duplicate buttons.
- **Layer manager** (right, replaces Inspector in frames mode): ordered
  layer list (z drag), per-layer geometry/effect fields, source picker
  (inline ↔ asset path), timing fields, visibility toggle.
- **Code editor** (center, replaces stage on toggle): read-only in P2,
  editable textarea in P4 — writes back to the layer source with
  live validation (`svg check` on every keystroke debounce).
- **Preview**: `render_composition_at()` through the same worker; the
  stage shows the composed frame; the code editor highlights the
  selected layer's source.

### 4.4 Export (`export/pipeline.rs`)

Frame mode: iterate `frames[]` (or the sidecar dir in index order),
render each composition for `ceil(duration_ms / 1000 * fps)` frames,
pipe to the existing ffmpeg pipeline. No new ffmpeg logic.

---

## 5. File-level implementation plan (8 phases)

Each phase ships with functional tests; no phase breaks the legacy
`cargo test` suite (which must stay green at every commit).

| Phase | Files | Deliverable | Key tests |
|-------|--------|-------------|-----------|
| **P1 — data model** | `project/frames.rs` (new), `project/frames_store.rs` (new: load/save/reorder sidecar dir), `project/model.rs` (+`frames`, +`timeline` fields), `project/serializer.rs` (v2 round-trip), `project/mod.rs` | schema v2 structs, sidecar I/O, v1 ⇄ v2 conversion | v1 file parses with `frames=None`; v2 round-trips; sidecar dir round-trips; UUID uniqueness; invalid frame JSON → clear error |
| **P2 — compositor** | `svgcompose/mod.rs`, `svgcompose/sanitize.rs`, `svgcompose/thumbs.rs` (thumbnail cache) | frame → composition → 720×1280 pixmap | z-order respected; opacity/transform applied; inline+asset mix; missing asset → `ComposeError` naming path; sanitize rejects `<script>`/external refs |
| **P3 — UI panel** | `ui/frames.rs` (new), `ui/app.rs` (mode switch), `ui/mod.rs` | frame strip + layer manager + preview | adding/removing/reordering frames; layer add/remove/reorder; geometry edits reflect preview; undo covers frame edits |
| **P4 — code editor** | `ui/frames.rs` (editor pane), `svgcompose` (validation hook) | editable inline/asset SVG with live check | edit → validation error shown with line; valid edit updates preview ≤ 1 s |
| **P5 — timeline mode** | `timeline/frames.rs` (new), `ui/app.rs` | dual-mode playhead: frames mode = frame index + progress | mode switch preserves state; playback steps frames at `frameDurationMs`; legacy mode untouched |
| **P6 — export mode** | `export/pipeline.rs` | frames-mode MP4 export | 3-frame project exports 3 × duration frames; ffprobe duration matches |
| **P7 — asset reuse** | `svgscene/loader.rs` → `AssetRegistry`, `svgcompose` cache | cross-frame asset caching + missing-asset recovery | same asset in 50 frames parses once (parse counter); deleted file → placeholder layer + error panel |
| **P8 — docs + cleanup** | `docs/frames.md`, README section | user-facing docs | docs build; examples validate with `svg check` |

**Dependency order:** P1 → P2 → (P3 → P4 → P5) → P6 → P7 → P8. P3-P5
share the UI thread and must land in order; P6/P7 are independent of
each other.

---

## 6. The 60 % we already have (mapping spec → existing code)

| Spec requirement | Existing implementation | Gap |
|------------------|-------------------------|-----|
| SVG layer parsing + validation | `svgscene::validate` + `SvgScene::from_file` | none — reused per layer |
| Per-layer compositing | `render_timed` (opacity/translate per `<g>`) | frame-level z-order + geometry (new, but same primitives) |
| `viewBox="0 0 720 1280"` contract | validator + all bundled scenes | none |
| Template variables | `template.rs` | add frame-scoped params (`{{frame}}`, `{{layer}}`) |
| Live reload | `watch.rs` | point it at `.frames/` + asset dir |
| Path resolution | `loader.rs` 3-tier | none — extended to assets |
| Undo/redo | `ui/app.rs` stack (whole-project snapshots) | works for frames too (snapshots include v2 data) |
| Preview worker | `ui/preview.rs` | add `render_composition_at` |
| Export | `export/pipeline.rs` | frames-mode iteration loop |
| Animation primitives | `animate.rs` (fade/slide/flash/blink/pulse) | reused for layer entrance; cross-frame interpolation is new (P5+) |

---

## 7. Non-goals (explicit)

- No rewrite of the legacy time-driven pipeline: `scenes`/`svgscene`/
  `renderer` stay untouched and remain the default for v1 projects.
- No vector-editor UI (node editing, path tools) — the editor manipulates
  SVG **source text** and layer properties, not curves.
- No keyframe interpolation between frames in v1 of the plan (frames are
  discrete; a per-layer `animate` covers in-frame motion). Cross-frame
  tweening is a possible follow-up (§11 open question 3).
- No new heavy dependencies: uuid generated inline; thumbnails via the
  existing tiny-skia/resvg stack.

---

## 8. Risk register

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| Large inline SVGs bloat `project.json` when frames are inlined | medium | medium | default to sidecar files (D1); inline only for tiny layers; cap inline source at 64 KB with a lint warning |
| Frame count explosion (100+ frames) slows the UI strip | medium | medium | thumbnail cache (P2 `thumbs.rs`) rendered off-thread, LRU-capped at 2× viewport |
| z-order ambiguities across duplicated layers | low | low | stable sort by `(z, id)`; duplicates get fresh UUIDs (D2) |
| Legacy/v2 schema drift | medium | high | both round-trip tests run in CI; v1 files must produce byte-identical saves (property test in P1) |
| ffmpeg export frame/time mismatch in frames mode | low | medium | unit-test the frame→duration mapping; ffprobe verification in P6 tests |
| UUID collision | very low | low | uuid v4 from OS entropy; uniqueness asserted in P1 tests |
| Sanitizer gaps allow external references (`<image href="http…">`) | medium | high | deny by default in `sanitize.rs`: only data: URIs and same-project paths; deny-list test suite |

---

## 9. Testing strategy

- **Unit**: every phase's table above; legacy suite must stay green.
- **Golden frames**: render frame N of the demo project to PNG,
  hash-compare across commits (determinism guard, extends the S2
  snapshot approach).
- **Property tests**: v1 ⇄ v2 JSON round-trip identity; sidecar dir
  save/load identity.
- **GUI tests**: headless `StudioApp`-style tests (pattern proven in
  `ui/app.rs`) driving the frame editor state machine without a display.
- **Manual acceptance**: the §4.2 example project (background + title
  layer + fx layer over 3 frames) edited end-to-end in the GUI and
  exported to MP4.

---

## 10. Milestone demos

1. **M1 (after P2)**: headless CLI `frames render .frames/ out.png --frame 7`
   produces the composed frame.
2. **M2 (after P4)**: edit a layer's SVG source in the GUI; the preview
   updates within ~1 s; a syntax error shows `file:line`.
3. **M3 (after P6)**: 3-frame project exports an MP4 whose duration equals
   `Σ durationMs`.
4. **M4 (after P8)**: the demo project ships in the repo and its docs
   examples pass `svg check` in CI.

---

## 11. Decisions requiring explicit approval

1. **D1 sidecar layout** — `.frames/` directory per project. Alternative:
   all frames inside `project.json` (rejected: multi-MB single file,
   merge-hostile). *Default stands unless you object.*
2. **D4 dual timeline** — `timeline.mode` switch. Alternative: separate
   project kinds (rejected: two UIs). *Default stands.*
3. **Open question — cross-frame tweening**: out of scope for v1?
   *Assumed yes; say the word to add it to P5.*
4. **Open question — inline SVG size cap** (64 KB proposed). Adjust if
   your typical layers are bigger.
5. **Open question — P3 editor defaults**: when a project has both
   `scenes` and `frames`, which mode opens by default? *Assumed: the
   mode saved in the project; new projects open in time mode.*

---

## 12. Immediate next steps

1. Approve/adjust the §11 defaults.
2. **P1 lands first** (data model + sidecar I/O + round-trip tests) —
   already implemented and pushed as the P1 commit on this branch.
3. P2 (compositor) follows; everything else waits for P1+P2 review.
