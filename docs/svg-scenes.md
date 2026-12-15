# SVG scenes — authoring guide

Every scene's background can be an editable SVG file instead of the
hardcoded procedural renderer. This is Phase S of
[SVG_EDITING_PLAN.md](SVG_EDITING_PLAN.md): open a scene file in any
text editor, change a color or shape, and see it in the GUI preview
(live reload, ~1 s) or the exported video — no recompilation.

The bundled reference set lives in `assets/scenes/`:

| File | Scene id | Notes |
| --- | --- | --- |
| `scene01.svg` | `01_tired` | Gotham night — port of the legacy procedural background |
| `scene02.svg` | `02_world_against` | animated skyline, signal beacon |
| `scene03.svg` | `03_listen` | span 14–19 s, darkness 0.18 |

A `.deb` install ships these under
`/usr/share/batman-studio/assets/scenes/`; projects may also carry
their own copies (see *Path resolution* below).

## The authoring contract

The whole contract is validated by `batman-studio svg check` (CI runs
it on every push), with `file:line` diagnostics:

```xml
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 720 1280">
  <g data-layer="background" data-span="scene">
    <rect width="720" height="1280" fill="#0b0d16"/>
    <!-- skyline, rain, moon … free-form SVG -->
  </g>
  <g id="title" data-animate="slide-up" data-in="0.5" data-out="6.0">
    <!-- decorative lettering must be paths: <text> is rejected -->
    <path d="…" fill="#e8dcc0"/>
  </g>
  <g id="fx-flash" data-animate="flash" data-in="53.5" data-duration="0.4"/>
</svg>
```

| Attribute | Meaning | Notes |
| --- | --- | --- |
| `viewBox="0 0 720 1280"` | mandatory | anything else is rejected |
| `data-layer` | stacking slot: `background` \| `mid` \| `fx` | decides where in `render_frame()` the layer composites |
| `data-span="scene"` | visible for the whole scene span | omit to use absolute `data-in` / `data-out` seconds instead |
| `data-animate` | `fade` \| `slide-up` \| `flash` \| `blink` \| `pulse` \| `none` | evaluated per frame, reusing the smoothstep easing from `timeline::transitions` |
| `data-in` / `data-out` | absolute seconds, non-negative | parsed and clamped by the span evaluator |

Additional rules enforced by the validator:

- Every top-level element must be `<g data-layer=…>` (or inside
  `<defs>`) — layers composite one by one, so the metadata must map
  1:1 onto the parsed tree.
- No `<text>` at all for now: all copy is rendered by the shaped
  legacy subtitle pipeline (SVG text-to-path is on the backlog — the
  plan's risk register). Decorative lettering should be pre-converted
  to paths.
- No unresolved `{{…}}` template variables may survive substitution.
- Everything inside a layer group is free-form SVG: shapes, gradients,
  filters, clip paths, transforms.

## Template variables

Before parsing, the following placeholders are substituted from the
project (same values the GUI shows):

| Variable | Source |
| --- | --- |
| `{{scene}}` | scene id, e.g. `01_tired` |
| `{{title}}` | project title |
| `{{subtitle}}` | scene subtitle text |
| `{{card}}` | scene card headline |
| `{{darkness}}` | scene darkness, formatted `0.35` |

Substitution runs **before** validation, so a scene can never smuggle
an unresolved variable into the XML. A known-but-unspecified variable
(e.g. no card headline in the project) substitutes the empty string —
that is a legitimate state, matching the project model's defaults.

## Editing workflow

```bash
# validate one or more files (CI-ready exit code; --card/--scene mirror
# the project substitution):
batman-studio svg check assets/scenes/*.svg
batman-studio svg check my-scene.svg --scene 01_tired --card "لست وحدك"

# deterministic snapshot of a scene at time t (animation window
# [0, span]; default span 5 s):
batman-studio svg render assets/scenes/scene01.svg 2.5 -o snap.png --span 10

# headless export of a whole project, SVG-aware:
batman-studio export out.mp4 --project My-Batman-Video/
```

With the GUI (`cargo run --release --features gui -- gui My-Batman-Video`),
saved changes to a referenced SVG re-parse and re-render the preview
within about a second; validation failures appear in the error panel
with `file:line` instead of crashing or silently falling back.

## Path resolution

An `svgScene` field value (`"scene01.svg"` or
`"assets/scenes/scene01.svg"`, camelCase JSON key `svgScene`) is
resolved in this order — first existing candidate wins:

1. **the project directory** — project-local authoring always wins;
2. **`/usr/share/batman-studio/assets/scenes/`** — the installed
   reference set (`.deb` packages ship it);
3. **`assets/scenes/` under the working directory** — dev checkouts.

Absolute paths are used as-is. Scenes whose SVG is missing or invalid
keep the legacy procedural render and report a warning — existing
projects without `svgScene` are untouched.

## Renderer integration

`data-layer="background"` replaces the procedural `draw_background()`
for that scene; the character, hands, card and subtitles render
unchanged on top, inside the same camera transform (zoom keeps
working). Layers composite at their evaluated opacity/transform
per frame (`src/svgscene/animate.rs`); a scene without animated layers
takes a pixel-identical fast path.
