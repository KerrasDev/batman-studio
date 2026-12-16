# Batman Studio — SVG Code-Driven Scene Editing Plan

**Status:** Draft v1 (2026-12-13)
**Reference project analyzed:** [storytold/effectcraft](https://github.com/storytold/effectcraft)
**Target project:** [KerrasDev/batman-studio](https://github.com/KerrasDev/batman-studio)
**Branch:** `chore/warnings-tests-packaging` → PR #1 (base `main`)

---

## 1. Why EffectCraft, and what we took from it

EffectCraft is a pure-Rust motion-graphics / compositing engine (After-Effects-like) built on **egui** — the same UI framework batman-studio already uses. Its architecture is directly reusable as a design reference, scaled down to batman-studio's size.

### 1.1 What EffectCraft actually is

| Aspect | EffectCraft |
|---|---|
| Language / stack | Rust 95.9%, egui desktop UI, WGSL GPU layer, pure-Rust codecs (no FFmpeg) |
| Core model | Compositions → layers → properties, animated by keyframes (linear / Bezier / hold / auto) and JS expressions (boa) |
| Interchange | Lottie JSON / dotLottie import+export, PSD, PDF/AI/EPS, 32-bit EXR, versioned JSON project (`.ecproj`) |
| **SVG support** | Dedicated `svg` crate (Layer 2): SVG 1.1/2 **static subset** import — shapes, paths, transforms, `use`, CSS, gradients — rasterized at any scale |
| **Code-driven editing** | *Everything is a command*: a single `Session` + command registry in the `engine` crate drives the egui UI, the CLI (`effectcraft-cli`), a JSON control channel (`effectcraft --control`) and an MCP server (`effectcraft-cli mcp`) |
| Architecture discipline | 6 strict crate layers, dependencies point only downward, enforced by `cargo xtask layers`; engine knows nothing about the UI |

### 1.2 The two ideas worth porting

1. **SVG as a first-class scene format, rasterized at render time.**
   EffectCraft keeps visuals in declarative, text-editable formats (SVG subset, Lottie JSON) that the engine parses, validates with warnings, and rasterizes at any resolution. This is exactly the "edit by code" experience: the scene *is* code, diffable in git, editable in any editor, renderable headless.

2. **One command registry, many frontends.**
   EffectCraft's engine exposes every edit as a command; UI, CLI, JSON channel and MCP are thin clients over the same `Session`. For batman-studio this means: the SVG scenes, timeline edits and render invocations should be drivable from the command line and (later) from scripts, without touching the egui code.

### 1.3 What we deliberately do NOT port

- The 6-crate workspace split (`time`/`geom`/`raster`/`render`/`engine`/...). Batman-studio is a single-crate, single-purpose tool; a module split inside the crate is enough.
- JS expression engine (boa), 308 effects, GPU compositor, puppet tools, SAM2 — out of scope, massively oversized.
- Pure-Rust codecs — batman-studio already exports via the FFmpeg pipe, which works and is the deb's declared dependency.

---

## 2. Current state of batman-studio (baseline)

Facts verified against the branch tree (`src/`, `Cargo.toml`):

| Area | Today |
|---|---|
| Rendering | `src/renderer/mod.rs` composes each frame with **hardcoded tiny-skia draw calls**: `background::draw_background()` (skyline `TOWERS` + `raindrops()`), `character::draw_character()` (400×360 cell, camera-transformed), vignette, `subtitles::draw_subtitles()` (Arabic shaping via rustybuzz), optional safe-zone guide |
| Timeline | `src/timeline/` — `SceneSpan { scene, start, end, dur }`, 107 s total, 8 scenes (scene 8 starts at 54.0 s), transitions with 20 % smoothstep crossfade, blink wave, WAV-envelope lipsync — all locked by tests |
| Project | JSON with **frozen camelCase contract** (`audioFile`, `totalTime`) — must not be renamed |
| Dependencies | `tiny-skia`, `svgtypes 0.16.2` (parser only — **no rasterizer yet**), `rustybuzz`, `symphonia`, `image`, optional `eframe`/`egui`/`rfd` under `gui` |
| Export | FFmpeg stdin pipe → MP4 |
| Packaging / CI | `cargo-deb` metadata done; `.github/workflows/ci.yml` on ubuntu-24.04; PR #1 open |

**The gap:** every visual is buried in Rust code. Changing the skyline, adding a prop, or tweaking the title card requires recompiling. There is no text-editable scene representation — which is precisely what "edit by code SVG" should provide.

---

## 3. Design goals

1. **Scenes become SVG files** under `assets/scenes/*.svg`, referenced by the project JSON and shipped in the `.deb`.
2. **SVG is source, not output**: parsed once per scene, rasterized per frame at 720×1280, animated by the existing timeline (time-driven, not SMIL/CSS-time-driven).
3. **Everything existing keeps working**: the hardcoded background/character/subtitle modules stay as the *fallback* when a scene has no SVG; the 107 s timing contract and camelCase JSON fields are untouched.
4. **Editable headless**: `batman-studio svg check` and `batman-studio svg render <scene> <frame>` CLI commands validate and snapshot SVG scenes without opening the GUI.
5. **Layered like EffectCraft (in miniature)**: the SVG scene module must not depend on `gui`; `ui` and CLI both consume the same engine API.

---

## 4. Proposed architecture

```
src/
  svgscene/
    mod.rs        — public API: SvgScene::load(path) -> SvgScene; SvgScene::render(&mut Pixmap, t_seconds, &SceneParams)
    template.rs   — {{var}} substitution before parsing ({{subtitle}}, {{scene}}, {{darkness}}, …)
    animate.rs    — data-* attribute → animated property evaluation at time t
    validate.rs   — parse diagnostics with file:line, contract checks (viewBox, ids)
  renderer/
    mod.rs        — render_frame(): new step between background and character:
                    if scene SVG present → svgscene::render(...) else legacy draw calls
assets/scenes/
  scene01.svg … scene08.svg   — the 8 scenes, hand-editable, git-diffable
```

**Rasterizer choice:** add `usvg` + `resvg` (the standard Rust SVG stack; resvg renders through tiny-skia, the same pixel engine already in the tree). Alternative considered — hand-rolling path rendering on top of `svgtypes` — rejected: gradients, strokes, `use`, CSS inheritance and text-to-path would take weeks and stay incomplete. Cost of resvg: one extra dependency family, no new system libraries.

**Why not Lottie (like EffectCraft)?** Lottie adds a second authoring format and an export path we don't need yet. Plain SVG is simpler to hand-edit and the natural "code" format the user asked for. Lottie import is listed as a *future* option (§8) since EffectCraft proves it slots in cleanly as a separate module.

### 4.1 SVG authoring contract (`assets/scenes/*.svg`)

```xml
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
  <g data-layer="background" data-span="scene">
    <rect width="720" height="1280" fill="#0b0d16"/>
    <!-- skyline, rain, moon … free-form SVG -->
  </g>
  <g id="title" data-animate="slide-up" data-in="0.5" data-out="6.0" data-ease="smoothstep">
    <text x="360" y="220" text-anchor="middle" fill="#e8dcc0">BATMAN</text>
  </g>
  <g id="fx-flash" data-animate="flash" data-in="53.5" data-duration="0.4"/>
</svg>
```

| Attribute | Meaning | Notes |
|---|---|---|
| `viewBox="0 0 720 1280"` | mandatory | validate.rs rejects anything else |
| `data-layer` | stacking slot: `background` \| `mid` \| `fx` | decides where in `render_frame()` the layer composites |
| `data-span="scene"` | visible for the whole `SceneSpan`; else `data-in`/`data-out` absolute seconds | aligns with `timeline::timing` constants |
| `data-animate` | `fade` \| `slide-up` \| `flash` \| `blink` \| `pulse` \| `none` | evaluated per frame by `animate.rs`, reusing the smoothstep easing already in `transitions.rs` |
| `{{subtitle}}` … | template vars replaced before parse | subtitles stay rendered by the legacy module by default; SVG may *add* decorative Arabic text via the same shaped-path pipeline later |

Versioning: project JSON gains an optional per-scene field (e.g. `svgScene: "assets/scenes/scene03.svg"`). Absent field ⇒ legacy hardcoded rendering ⇒ **zero breakage of existing projects**, mirroring how EffectCraft versions `.ecproj`.

---

## 5. Implementation plan — 5 phases

### Phase S1 — SVG scene layer (core) — ~3–4 days
- Add `usvg` + `resvg` to `[dependencies]`; keep `svgtypes` (used by validate/template tooling).
- `src/svgscene/{mod,template}.rs`: load → substitute vars → `usvg::Tree` → cache per scene; `render(pixmap, t)` rasterizes at camera scale 1.0 (SVG layer is *inside* the camera transform, so existing zoom keeps working).
- Wire into `render_frame()`: `data-layer="background"` replaces `draw_background()` for that scene; character + subtitles unchanged.
- New example `assets/scenes/scene01.svg` reproducing the current skyline look.
- **Tests:** contract validation (bad viewBox rejected), template substitution, render-to-pixmap non-blank + pixel sample checks, load-cache reuse.

### Phase S2 — Time-driven animation bindings — ~2–3 days
- `src/svgscene/animate.rs`: evaluate `data-animate`/`data-in`/`data-out` against `SceneSpan` boundaries; opacity/translate applied as a pre-transform on the usvg node group.
- Reuse the existing smoothstep easing and blink timing constants from `transitions.rs` so SVG animations stay in sync with the legacy blink wave / lipsync windows.
- Convert scenes 01–03 fully to SVG as the reference set; scenes 04–08 keep legacy rendering.
- **Tests:** opacity at t=start/mid/end equals 0/1/0; span clamping; animation constants match `timing.rs` (107 s, scene-8 @ 54.0).

### Phase S3 — Project integration + live reload — ~2 days
- Extend the (versioned) project model with optional `svgScene` per scene; round-trip tests alongside the camelCase legacy fields.
- GUI (`gui` feature only): file-watch the loaded SVGs; on change, re-parse + re-render the preview frame; validation errors surface in a small panel (file:line + message) instead of panicking.
- **Tests:** open/save/import regression on projects with and without `svgScene`; watcher unit test via tempdir write.

### Phase S4 — Code editing from CLI (the "edit by code" front door) — ~2–3 days
- Arg parsing for subcommands (tiny hand-rolled or `clap` — decide at implementation):
  - `batman-studio svg check <file…>` — validate + print diagnostics, exit code = pass/fail (CI-ready).
  - `batman-studio svg render <scene> <frame> -o out.png` — deterministic snapshot, headless.
  - `batman-studio render --project p.json` — existing headless export, now SVG-aware.
- This mirrors EffectCraft's "all frontends drive the same Session": the CLI shares the exact `svgscene` API the GUI uses; no duplicated logic.
- **Tests:** CLI golden tests (check on good/bad fixture, render matches in-engine pixmap).

### Phase S5 — Packaging, CI, docs — ~1–2 days
- `Cargo.toml [package.metadata.deb].assets`: ship `assets/scenes/*.svg` to `/usr/share/batman-studio/assets/scenes/` — and add that directory to `font_path()`-style resource resolution (installed path first, then CWD), same pattern as the existing font fix.
- CI: add `cargo run -- svg check assets/scenes/*.svg` step + one `svg render` snapshot job; upload PNG as artifact next to the deb.
- Docs: `docs/svg-scenes.md` (authoring contract from §4.1) + README section.
- **Acceptance:** `cargo deb` installs and the app renders scene 01 from the installed SVG; CI green.

### Future (backlog, explicitly out of this plan)
- EffectCraft-style **command registry + JSON control channel** (batch edits from a script; e.g. `set-attr #title fill #ff0000`).
- **MCP server** (`batman-studio mcp`) so AI agents can drive scene edits — EffectCraft ships exactly this pattern and it is cheap once a command registry exists.
- **Lottie import** (effectcraft proves the module boundary; `lottie` as `src/svgscene/lottie.rs` or sibling).
- SVG text-to-path with rustybuzz so decorative Arabic SVG text uses the same shaping as subtitles.

---

## 6. Risk register

| Risk | Mitigation |
|---|---|
| resvg adds build time / binary size | It links only tiny-skia-family crates already present; measure in Phase S1; `svg` could become a default-on feature with legacy fallback |
| SVG scenes drift from the 107 s timing contract | `validate.rs` cross-checks `data-in/out` against `timing.rs` constants; CI `svg check` gates it |
| Arabic text in SVG without shaping | Keep subtitles in the legacy shaped pipeline; forbid raw `<text>` for Arabic in validate.rs until text-to-path lands |
| Template vars leaking into output | Substitution happens before parse; test asserts no `{{` survives |
| Breaking old projects | `svgScene` is optional; old JSON round-trip tests already lock the contract |

---

## 7. Effort & sequencing summary

| Phase | Scope | Est. | Depends on |
|---|---|---|---|
| S1 | svgscene core + renderer wiring + scene01 | 3–4 d | — |
| S2 | animation bindings, scenes 01–03 | 2–3 d | S1 |
| S3 | project JSON + GUI live reload | 2 d | S1 |
| S4 | CLI `svg check` / `svg render` | 2–3 d | S1 |
| S5 | deb assets + CI + docs | 1–2 d | S1–S4 |

S3 and S4 can run in parallel after S1; S2 before S5's scene conversion. Total ≈ 8–12 working days for a fully code-editable SVG scene pipeline, with every phase independently testable and mergeable.

---

## 8. Acceptance criteria (definition of done)

1. `assets/scenes/scene01.svg` renders pixel-correct into the 720×1280 frame inside the existing camera transform; scenes without SVG fall back to legacy drawing.
2. A user can open any scene SVG in a text editor, change a color/shape, and see it in the GUI preview within ~1 s (live reload).
3. `batman-studio svg check` catches: wrong viewBox, unknown `data-animate`, out-of-timeline `data-in/out`, unshaped Arabic `<text>`, leftover `{{vars}}` — each with file:line.
4. `batman-studio svg render 1 0 -o f0.png` is deterministic (byte-identical across runs).
5. The `.deb` ships the scene SVGs and a fresh install renders them from `/usr/share/batman-studio/`.
6. CI runs check + snapshot render on every push; PR #1's test suite still passes untouched.
