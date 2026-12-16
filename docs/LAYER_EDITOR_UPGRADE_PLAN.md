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

1. Each layer is stored as a **complete, standalone SVG document** (not a fragment) — this makes acceptance criterion 14 ("layers remain editable outside the application") true by construction and lets the existing validator run unchanged.
2. The frame model is added **alongside** the existing time-based model (`editorMode: "frames" | "timeline"`); nothing about existing projects changes — zero breakage, the same policy that made `svgScene` safe in Phase S3.
3. The compositor reuses the per-layer compositing pattern already proven in `SvgScene::render_timed`, factored into a shared helper, with a **parsed-tree cache keyed by content hash** so editing one layer never re-parses the others.
4. The integrated code editor is built on `egui_code_editor` (syntect-based highlighting) with a validation overlay wired to the existing `svgscene::validate` pipeline.
5. Canvas size becomes a project setting (default stays 720×1280 to keep the export pipeline intact; the spec's 800×600 example is fully supported as just another viewBox).

---

## 2. Current architecture (as-is)

### 2.1 Module map

| Module | Lines* | Role today | Relevance to the upgrade |
| --- | --- | --- | --- |
| `src/project/model.rs` | core | `Project`, `Scene`, video config; serde camelCase round-trip | **Extend** with `Frame`/`SvgLayer` types |
| `src/project/serializer.rs` | core | project.json read/write, portable project dirs | **Extend** with `frames/` section (§9 layout) |
| `src/project/manager.rs` | core | create/open portable dirs | **Extend** for frame-mode projects |
| `src/timeline/timing.rs` | core | `Timeline::from_scenes`, `SceneSpan`, 107 s constants | Kept as-is (timeline mode) |
| `src/timeline/transitions.rs` | core | smoothstep easing, blink/breath constants | Reused by frame interpolation later |
| `src/audio/*` | core | WAV decode, RMS envelope, lipsync | Unchanged; optional in frame mode |
| `src/renderer/mod.rs` | core | `render_frame()`: background → character → hands → card → subtitles | Stage **composition reference**; frame mode gets its own render path but reuses rasterization helpers |
| `src/svgscene/mod.rs` | ~430 | `SvgScene`: template → validate → usvg `Tree`; `render()` + `render_timed()` per-layer composite | **Core reuse**: `build()`, per-layer compositing, `reference_scene()` |
| `src/svgscene/template.rs` | small | `{{scene}} {{title}} {{subtitle}} {{card}} {{darkness}}` substitution | Reused for asset instances with overrides (§7 of spec) |
| `src/svgscene/validate.rs` | ~250 | 8 contract rules, `line N:` diagnostics | **Core reuse**: code-editor validation + `layer check` CLI |
| `src/svgscene/animate.rs` | ~200 | `data-animate`/`data-in`/`data-out` → opacity/translate per t | Reused for optional per-layer animation inside frames |
| `src/svgscene/loader.rs` | ~250 | project → `SceneMap`, 3-tier path resolution, error collection | Pattern reused by frame/asset loader |
| `src/svgscene/watch.rs` | small | notify-based file watcher, ~1 s live reload | **Direct reuse** for frame layers + assets |
| `src/export/pipeline.rs` | ~260 | rawvideo pipe → ffmpeg libx264(+AAC), progress, error capture | **Direct reuse**: frame mode feeds pixmaps per frame instead of timeline sampling |
| `src/ui/app.rs` + `src/ui/preview.rs` | GUI | egui shell, panels, preview render loop | **Extend**: new panels (§6 layout) |
| `src/main.rs` | ~700 | CLI `run(args)` (testable), `frame/strip/project/export/svg check/svg render` | **Extend**: frame/layer subcommands |
| `Cargo.toml`, `.github/workflows/ci.yml`, `packaging/` | — | cargo-deb, CI check gate + snapshot + deb job | **Extend**: assets, CI gates |

\* Approximate, as of `83f5dc5`. Total suite: 94 headless + 114 with `--features gui`, all green.

### 2.2 Current data flow

```text
project.json (scenes[] with optional svgScene)
        │
        ▼
svgscene::loader (3-tier path resolve → SvgScene per Scene.id)
        │
        ▼
RenderContext { project, timeline, svg_scenes }
        │
        ▼
timeline::transitions::evaluate(t)  ──►  renderer::render_frame(pixmap, ctx, state, t, font)
        │                                        │  background: SVG (ctx.svg_scenes) or procedural
        │                                        │  character / hands / card / subtitles (legacy modules)
        ▼                                        ▼
GUI preview (egui texture)  ◄────────── tiny_skia Pixmap  ──►  export::pipeline (ffmpeg → MP4)
```

### 2.3 What the S-phase work already proved

- **Per-layer SVG compositing works in-engine**: `SvgScene::render_timed` walks top-level `<g>` elements, evaluates each layer's opacity/transform, and composites layer by layer — the exact pattern the frame compositor needs (it is already pixel-tested against golden fixtures).
- **Contract validation with line numbers** (`validate.rs`) is production-grade and is already exercised by CI and the CLI; the code editor's error panel can consume the same `file:line + message` format.
- **Live reload** (`watch.rs`) re-parses changed files within ~1 s and already drives the GUI error panel instead of panicking — the same UX the spec requires for layer editing.
- **A code-editing front door exists** (`svg check`, `svg render`, `--project`): CLI golden tests prove render determinism (SHA-256 byte-identical across runs) and check-based CI gating. Frame/layer subcommands follow this established pattern.
- **Resource resolution and packaging**: 3-tier path resolution (project dir → `/usr/share/batman-studio/...` → CWD) and cargo-deb asset shipping are in place; frame/layer assets will slot into the same mechanism.

---

## 3. Gap analysis (spec requirement → current state)

| Spec § | Requirement | Current state | Work |
| --- | --- | --- | --- |
| §2 | Project → Frames → Layers hierarchy | Scenes (time-based) only; no Frame/Layer entities | New data model + storage (Phase 1) |
| §3 | Layer = independent editable SVG doc; normalized composed structure | `svgScene` gives **one** SVG per scene (multi-layer inside one document, not per-layer documents) | Layer documents + compositor (Phases 1–2) |
| §4 | Layer manager panel (13 operations) | Nothing GUI-side beyond scene list | New `layers_panel.rs` (Phase 2) |
| §5 | Per-layer code editor + bidirectional sync | No code editor; live reload exists file→GUI only | New `code_editor.rs` + sync bus (Phases 3–4) |
| §6 | Dual-mode timeline (frame strip / layer tracks) | Timeline widget shows time-based scenes only | New `frame_timeline.rs` + `layer_timeline.rs` (Phase 5) |
| §7 | Asset library; copy / linked / instance-with-overrides | `reference_scene()` builtin registry + template vars | Frame asset store + reuse strategies (Phase 6) |
| §8 | Cross-frame layer ops, diff, onion skin | Nothing | Frame ops + `diff.rs` + onion overlay (Phases 5, 7) |
| §9 | `frames/frame_XXX/layers/*.svg` storage | Portable project dirs exist; layout differs | New store format, preserving readability (Phase 1) |
| §10 | Composition engine, never flatten originals | `render_timed` composites one document's layers | Frame compositor across **separate** documents (Phase 2) |
| §11 | Layer/frame/animation export | MP4 (timeline), PNG per frame, PNG per layer via CLI — no GIF/SVG-sequence/layer-export UX | Extend export (Phase 8) |
| §12 | Lazy loading, caches, autosave, sanitize | Tree caching per scene; no autosave; no sanitizer | Performance + reliability work (Phases 1–8) |
| §13 | 8 incremental phases with tests | — | This plan §7 |
| §14 | 14 acceptance criteria | 3 partially met (2, 10, 13 via svgscene) | Mapped in §9 |

---

## 4. Reuse inventory (do not rewrite what exists)

1. **`SvgScene::build` / `render` / `render_timed`** — parse and rasterize at any scale; the frame compositor will reuse the tree-construction path and the per-layer transform/opacity compositing (factored into a shared `compose_layers` helper so scene mode and frame mode cannot drift).
2. **`validate::validate` + `layer_specs`** — the editor's syntax-validation and error-reporting backend, unchanged.
3. **`template::apply` / `SceneParams`** — becomes the override mechanism for "instance with overrides" reuse (§7): per-instance params replace `{{…}}` in the asset source without touching the asset.
4. **`watch.rs`** — live reload for layer files and asset files, unchanged.
5. **`loader::resolve_scene_path`** — the same 3-tier resolution serves `assets/` and `frames/` directories after install.
6. **`export::pipeline`** — the rawvideo→libx264 pipe; frame mode supplies pixmaps from the compositor; GIF/sequence exports reuse the same frame provider.
7. **`main.rs run(args)` testable CLI** — new frame/layer subcommands with the same exit-code contract and golden-test style.
8. **CI gates** — `svg check` on bundled fixtures extends naturally to `layer check`/`frame check`; snapshot job extends to a composed-frame snapshot.

---

## 5. Target architecture

### 5.1 Conceptual model

```text
ProjectFrameMode
├── settings: canvas (w×h), fps, background default, naming scheme
├── assets/            ← shared, standalone SVG documents + asset.json index
└── frames[]           ← ordered, each independently editable
    ├── frame.json     ← id, order, duration (in frames), layer list + order + state
    └── layers/
        └── <layer>.svg  ← complete, standalone SVG document (the editable truth)
```

A **layer's SVG file is the single source of truth** for its geometry. Everything else (visibility, lock, opacity, z-order, name, asset link) is *frame metadata* in `frame.json` — exactly the split the spec makes in §9. A layer file missing but referenced ⇒ warning + skipped, never a crash (same philosophy as the S3 loader).

### 5.2 New data types (in `src/project/frames.rs`)

```rust
pub struct Frame {
    pub id: String,            // "frame_001"
    pub duration: u32,         // in playback frames (default 1); supports holds
    pub layers: Vec<LayerEntry>, // z-order = Vec order (index 0 = bottom)
}

pub struct LayerEntry {
    pub id: String,            // unique per frame, e.g. "layer_body_02"
    pub name: String,          // "Body"
    pub source: LayerSource,   // where the SVG comes from
    pub visible: bool,
    pub locked: bool,
    pub opacity: f32,          // 0.0..1.0
    pub blend: BlendMode,      // Normal | Multiply | Screen (resvg-supported set)
}

pub enum LayerSource {
    /// Full SVG text stored in the frame's layers/ dir (the normal case).
    File { rel_path: String },
    /// Shared asset: referenced, never silently copied.
    Asset { rel_path: String, overrides: TemplateOverrides },
    /// Independent copy taken from an asset at creation time (already a File).
}
```

Design notes:

- **z-order is the Vec order**, not a numeric field — reordering is a `Vec::swap/remove/insert`, which makes drag-and-drop and undo trivially serializable.
- **`LayerSource::Asset`** implements the spec's three reuse strategies: `File` after copy = *independent copy*; `Asset` = *linked asset*; `Asset` + `overrides` = *instance with overrides* (overrides feed `template::apply`). Asset updates propagate **only** to linked/instance entries — the update rules of spec §7 are enforced by the type system, not by convention.
- The undo system records **inverse ops on this model** (and file content for layer edits) — one document history covering model + code, satisfying "integrated with the document history system".

### 5.3 Composition engine (`src/svgcompose/`)

```text
frame (Frame + layer files)
   │  1. load layer docs (cached by content hash)
   │  2. sanitize (strip <script>, event attrs, external refs)
   │  3. validate each doc (svgscene::validate, canvas viewBox override)
   │  4. per layer: parse → usvg::Tree (cached), apply opacity/blend/transform
   │  5. composite in Vec order → Pixmap  (shared helper with render_timed)
   │  6. optionally serialize composed SVG (for SVG export / debugging)
   ▼
ComposedFrame { pixmap, svg_string, per_layer_diagnostics, thumbnails }
```

Key properties (spec §10, §12):

- **Never flattens originals** — step 6 regenerates from sources on demand.
- **Incremental**: `LayerTreeCache` is keyed by `(layer_id, content_hash)`; editing one layer re-parses only that layer. The composed SVG string is rebuilt by concatenating cached per-layer subtrees (cheap string build, no re-parse).
- **Invalid layer ⇒ last valid preview**: a failed parse keeps the previous cached `Tree` for that layer and surfaces the diagnostic; the composition proceeds without it. This reuses the S3 GUI error-panel behavior.
- **Deterministic** — same inputs, same bytes (verified by the same golden test style used for `svg render`).

### 5.4 GUI layout (spec §6) in egui

```text
TopPanel   : File | Edit | View | Animation | Layers | Export   (menu bar, exists)
SidePanel R: LAYER MANAGER      (new layers_panel.rs)
CenterPanel: SVG STAGE          (preview.rs → renders via svgcompose)
BottomPanel: SVG CODE EDITOR    (new code_editor.rs, resizable)
BottomPanel: FRAME TIMELINE     (new frame_timeline.rs; ⇄ layer_timeline.rs toggle)
BottomPanel: Playback | FPS | frame counter                                     (exists, adapted)
```

Panels are separate modules behind the existing `gui` feature; `app.rs` keeps ownership of `FrameProject` state and routes events (selection, edits, reload) through a small `EditorEvent` enum — one state, five views, per the spec's final principle.

### 5.5 Bidirectional synchronization (spec §5)

```text
code_editor (debounced 200 ms)                stage / layers_panel
        │ LayerEdited{id, new_source}                │ LayerTransformed{id, ops}
        ▼                                            ▼
   ┌────────────────── FrameProject (single source of truth) ─────────────────┐
   │  • save layer file (atomic tmp+rename)                                   │
   │  • invalidate cache entry → recompose on next frame tick                 │
   │  • visual→code: write transforms back into the layer's SVG source        │
   └──────────────────────────────────────────────────────────────────────────┘
        │ DiagnosticsReport {file:line}               │
        ▼                                             ▼
   code editor error markers                    stage renders last valid frame
```

- **Code → preview**: debounced write → watcher/cache invalidation → recompose (reuses watch.rs machinery, but the editor path calls the compositor directly to avoid file-event latency).
- **Visual → code**: stage interactions (move/resize/rotate/recolor) are represented as `TransformOps`; a small **source rewriter** (`svgcompose/rewrite.rs`) applies them to the layer document with `svgwrite`-style precision: it edits only the referenced element's attributes (e.g. `transform="translate(...) rotate(...)"` on the layer root `<g>`, or `cx/cy/r/fill` for primitives) and leaves every other byte of the file untouched. Selection is by element id (`data-el` auto-assigned where missing).
- **Last valid preview**: on parse failure the cache retains the last good tree; the editor shows the diagnostic inline.

### 5.6 Storage layout (spec §9, adapted)

```text
My-Frame-Animation/
├── project.json            ← { "version": 3, "editorMode": "frames", settings, frames[] metadata }
├── assets/
│   ├── asset.json          ← id → {file, kind: character|component|background, notes}
│   └── *.svg               ← standalone documents
├── frames/
│   ├── frame_001/
│   │   ├── frame.json      ← layer entries: order, visibility, lock, opacity, source refs
│   │   └── layers/
│   │       ├── background.svg
│   │       ├── body.svg
│   │       └── eyes.svg
│   └── frame_002/…
├── thumbnails/             ← cached PNGs, regenerated lazily (frame hash keyed)
└── metadata/               ← autosave journal + recovery index
```

- Everything is plain text/JSON/SVG — no proprietary binary (spec §9).
- `project.json` keeps only frame/layer **metadata**; the SVGs stay in their own files so git diffs stay meaningful and external editors keep working.
- Saving is **atomic** (write temp + rename, per file) and journaled for autosave/recovery (Phase 8).

### 5.7 Relationship to the existing time-based engine

`editorMode` in project.json selects the model:

| Mode | Model | Playback | Export |
| --- | --- | --- | --- |
| `timeline` (default) | existing `Project`/scenes | unchanged | unchanged |
| `frames` | new `Frame` list | frame stepping at FPS | compositor pixmaps → same ffmpeg pipe; also GIF / PNG seq / SVG seq |

Both modes live in the same binary and share fonts, rasterization, export plumbing, CLI, and packaging. A future bridge ("render this frame project into a timeline scene") is deliberately **not** in scope — it would couple the two models before the editor is proven.

---

## 6. Dependency list

| Crate | Purpose | Note |
| --- | --- | --- |
| `egui_code_editor` (+ `syntect`) | code editor widget: highlighting, line numbers, folding | only **new** GUI dependency; MIT/Apache; pulls syntect (pure Rust) |
| `similar` (optional) | layer diff text view for cross-frame compare (§8) | small, pure Rust |
| existing: `usvg/resvg/svgtypes/roxmltree`, `tiny_skia`, `image`, `notify`, `serde`, `ffmpeg` (system) | everything else | **no new engine dependencies** — deliberately avoided: full syntax-highlighting editors like `egui_code_editor` alternatives (e.g. embedding Monaco via webview) would break the lightweight-UI rule |

`BlendMode` support follows what resvg/tiny-skia provide natively (Normal, Multiply, Screen, …); unsupported modes are rejected at validation with a clear message rather than silently ignored.

---

## 7. File-level implementation plan (8 phases)

Legend: **[new]** new file · **[mod]** existing file modified · each phase ends with the listed functional tests green before the next begins.

### Phase 1 — Frame data model + independent SVG storage (~2 d)
- **[new] `src/project/frames.rs`** — `Frame`, `LayerEntry`, `LayerSource`, `BlendMode`; ops: insert/delete/duplicate/reorder layer, insert/duplicate/delete/reorder frame, "new frame from previous" (§8); undo op enum. Unit tests: ops preserve invariants (unique ids, order == z-order), serde camelCase round-trip, "from previous" deep-copies layer entries but **not** file contents (files are copied on save).
- **[new] `src/project/frames_store.rs`** — read/write the §5.6 layout; atomic save; layer file write; frame rename/reorder on disk; thumbnails dir. Tests: tempdir project round-trip; missing layer file ⇒ warning not error; concurrent-safe save (no partial writes).
- **[mod] `src/project/model.rs`** — `editorMode` + frames section in the versioned JSON (v3).
- **[mod] `src/project/serializer.rs`, `src/project/manager.rs`** — open/save frame-mode projects.
- **[mod] `src/main.rs`** — CLI: `frames create|list|add-layer|set-layer` minimal surface so the model is drivable headless (S4 pattern).
- **Tests:** round-trip golden of a 3-frame/5-layer fixture project; old projects (no `frames` key) open unchanged.

### Phase 2 — Compositor + layer manager (~3 d)
- **[new] `src/svgcompose/mod.rs`** — engine per §5.3; `LayerTreeCache`; composed-SVG serializer.
- **[new] `src/svgcompose/sanitize.rs`** — strip `<script>`, `on*` attributes, external `href`/`url(#http…)`; tests with malicious fixtures (script payload, `foreignObject`, external image ref).
- **[new] `src/svgcompose/thumbs.rs`** — thumbnail render + PNG cache keyed by content hash.
- **[new] `src/ui/layers_panel.rs`** — all 13 operations of spec §4; drag-and-drop reorder; per-layer thumbnails; selection highlight.
- **[mod] `src/ui/app.rs`** — right side panel + `EditorEvent` routing; **[mod] `src/ui/preview.rs`** — stage renders `ComposedFrame`.
- **[mod] `src/svgscene/mod.rs`** — factor `compose_layers` helper shared with `render_timed` (no behavior change; existing 114 tests must stay green untouched).
- **Tests:** compositor golden — composed pixmap == manual expected layering; incremental test — editing layer N does not re-parse N±1 (assert via parse-count counter); layer ops through the panel update the composed stage; invalid layer keeps last valid preview; sanitize tests.

### Phase 3 — Per-layer SVG code editor (~2 d)
- **[new] `src/ui/code_editor.rs`** — `egui_code_editor` based; per-selected-layer buffer; debounced apply; `svgscene::validate` diagnostics → inline gutter markers; search/replace; format (pretty-print via `svgcleaner`-style local rules or minimal indenter — **no new dependency unless approved**).
- **[mod] `src/ui/app.rs`** — bottom panel wiring, focus rules (locked layers are read-only).
- **Tests (gui):** type invalid SVG → error shown, preview unchanged, no panic; fix → preview updates; switch layers preserves unsaved-edit prompt.

### Phase 4 — Bidirectional code ⇄ visual sync (~2–3 d)
- **[new] `src/svgcompose/rewrite.rs`** — `TransformOps` → minimal source edits (element-precise, preserves formatting elsewhere); auto `data-el` id assignment.
- **[mod] `src/ui/preview.rs`** — stage hit-testing against per-layer trees; move/resize/rotate/recolor gestures → ops.
- **Tests:** golden source-rewriting — moving a circle changes exactly the expected attribute bytes; rotate on a group writes `transform` on that group only; code⇄visual round-trip converges (no drift after N edits); undo/redo covers both directions.

### Phase 5 — Frame timeline + layer timeline (~2 d)
- **[new] `src/ui/frame_timeline.rs`** — thumbnail strip, create/duplicate/delete/reorder frames, duration holds.
- **[new] `src/ui/layer_timeline.rs`** — layer tracks across frames (Mode B), same `FrameProject` state; changed/added/deleted indicators via `diff.rs`.
- **[new] `src/svgcompose/diff.rs`** — per-layer diff across frames (content hash + metadata compare). Optional `similar` dep for the text diff view.
- **Tests:** timeline ⇄ layer view stay consistent on every op; reorder frame updates z-order everywhere; "copy layer to frame" appears in both views.

### Phase 6 — Asset library + reuse strategies (~2 d)
- **[new] `src/ui/assets_panel.rs`** — asset browsing/import; the three reuse strategies of §7 as explicit actions.
- **[mod] `src/project/frames.rs`** — asset link resolution + update rules: asset change ⇒ linked/instance entries re-resolve; independent copies untouched (type-enforced, tested).
- **[mod] `src/svgscene/template.rs`** — overrides application (already exists for scene params; generalized).
- **Tests:** linked asset edit propagates to every frame using it; independent copy does NOT; instance override survives asset change; import sanitization.

### Phase 7 — Playback + onion skinning (~1–2 d)
- **[mod] `src/ui/preview.rs`** — frame-stepped playback at project FPS; holds respected.
- **[new] `src/ui/onion.rs`** — optional layer-level onion skin (previous/next frame ghost of the **selected layer** or whole frame, opacity-scaled, behind stage).
- **Tests:** playback order/duration matches frame list; onion rendering does not affect export; performance smoke (100 frames × 5 layers cached, playback ≥ 30 fps in debug-tolerant CI proxy).

### Phase 8 — Export, persistence hardening, performance (~2–3 d)
- **[new] `src/export/frames.rs`** — frame provider → GIF (ffmpeg palettegen), MP4 (existing pipe), PNG sequence, SVG frame sequence; per-layer SVG/PNG export.
- **[mod] `src/export/pipeline.rs`** — accept a frame provider alongside the timeline sampler.
- **[mod] `src/project/frames_store.rs`** — autosave journal + recovery on open; lazy frame loading (only active frame's files read eagerly).
- **[mod] `src/main.rs`** — CLI: `frames render <frame> -o`, `frames export --project`, `layer check <file…>` (validator front door for CI).
- **[mod] `.github/workflows/ci.yml`, `Cargo.toml`** — CI: `layer check` gate on bundled fixtures + composed-frame snapshot artifact; deb ships bundled frame-mode example project.
- **[new] `docs/frame-editor.md`, [mod] `README.md`** — authoring/storage contract, mirroring the svg-scenes doc.
- **Tests:** export golden — MP4 frame N == compositor pixmap N; GIF/sequence smoke; kill -9 during save ⇒ recovery restores last consistent state; lazy-load benchmark.

**Estimated total: ~16–20 working days**, phase-gated, each phase independently mergeable (the S-phase plan's proven sequencing style).

---

## 8. Explicitly out of scope (backlog, as in spec spirit)

- Command registry + JSON control channel / MCP server for scriptable editing (noted in the repo's existing backlog; the CLI surface of Phase 1/8 is the foundation).
- SVG text-to-path with rustybuzz (shared with the existing backlog item).
- Timeline⇄frames bridge conversion.
- Layer interpolation/auto-tweening between frames (spec §8 describes manual frame differences; tweening is a natural follow-up once `similar`-based diff exists).

---

## 9. Acceptance criteria mapping (spec §14)

| # | Criterion | Where |
| --- | --- | --- |
| 1 | Frames with multiple independent SVG layers | Phase 1 model + Phase 2 compositor |
| 2 | Every layer has editable SVG source | Phase 1 storage (standalone docs) |
| 3 | Direct in-app editing per layer | Phase 3 code editor |
| 4 | Layer change updates composed scene | Phase 2 incremental recompose |
| 5 | Visual edits update the correct layer's source | Phase 4 `rewrite.rs` |
| 6 | Hide/lock/reorder/duplicate/delete per layer | Phase 2 layers panel |
| 7 | Frames with different layer collections | Phase 1 model (per-frame Vec) + Phase 5 timeline |
| 8 | Copy/reuse layers across frames | Phases 5–6 |
| 9 | Layer timeline ⇄ frame timeline synchronized | Phase 5 (same state object) |
| 10 | Playback renders correct composition per frame | Phase 7 |
| 11 | Save/reopen preserves all layers + sources | Phase 1 round-trip goldens + Phase 8 recovery |
| 12 | Export preserves composition/ordering | Phase 8 export goldens |
| 13 | Invalid SVG never crashes/corrupts | Phases 2–3 (last-valid-preview + atomic saves) |
| 14 | Layers editable outside the app | By construction (standalone SVG files) |

---

## 10. Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| egui lacks first-class code editing | `egui_code_editor` covers 80 %; wrap it so a future replacement is a one-file change (`code_editor.rs` is the only consumer) |
| Visual⇄code rewriting corrupts hand-formatted SVG | `rewrite.rs` edits only targeted attributes; golden tests assert byte-level minimality; undo covers every rewrite |
| Performance with many frames | lazy frame loading, content-hash caches, thumbnail cache, no full-SVG string duplication (compositor builds the composed string from cached subtrees) |
| Two rendering paths drift (scene mode vs frame mode) | shared `compose_layers` helper factored in Phase 2; the existing 114-test suite must stay green untouched |
| Blend-mode gaps in resvg | validate rejects unsupported modes with a clear message instead of silent wrong output |
| Data loss during editing | atomic per-file writes + autosave journal + kill -9 recovery test (Phase 8) |
| Sanitization gaps on import | dedicated `sanitize.rs` with adversarial fixture tests; usvg never executes scripts, but scripts/external refs are stripped at the source level too |

---

## 11. Decisions requiring approval before implementation

Per the spec's development rules ("do not modify application source files before explicit approval"):

1. **Standalone-document layers** (D1/D2): every layer file is a complete SVG document with the project viewBox — confirm (alternative: bare fragments, smaller files but external editors lose context and the validator needs a wrapper).
2. **`editorMode` coexistence** (D7): frame mode added beside the time-based engine, no migration forced — confirm.
3. **Canvas default**: keep 720×1280 (existing pipeline) with arbitrary viewBox support; spec's 800×600 is a project setting — confirm.
4. **New dependency `egui_code_editor`** (+ optional `similar`) — confirm.
5. **CLI naming**: `frames …` / `layer check …` following the existing `svg …` convention — confirm or rename.
6. **Repository restore**: implementation cannot start until the base checkout (commit `6585061` or later) is available locally again — patches `0001–0004` restore Phase S work on top of it via `git am`.

Once these are approved, Phase 1 can begin immediately.
