# Vector glyphs (sluggrs) in GPUI

GPUI can draw glyphs from their outlines on the GPU with the `sluggrs` core
crate, instead of rasterizing them into the sprite atlas. This note describes
how that fits into GPUI. The sluggrs side is in sluggrs's
`notes/core-api-design.md`; what GPUI asked of it is in
[sluggrs-integration.md](sluggrs-integration.md).

## Scope

- The wgpu renderer: X11, Wayland and the web on WebGPU, plus the headless
  renderer tests use. Metal and DirectX keep sprites.
- Glyphs painted through `Window::paint_glyph`, monochrome and COLR color
  glyphs alike. Emoji painted through `paint_emoji` stay on polychrome
  sprites.
- Grayscale and unhinted. Subpixel (LCD) rendering and hinting are sprite
  features.
- Only text systems that implement `font_data` (cosmic-text) produce vector
  glyphs; the web's Canvas text system doesn't, so web text stays sprites.

## The switch

`App::set_glyph_rendering(GlyphRendering::Sprites | GlyphRendering::Vector)`,
sprites by default. It is shared with every window like the text rendering
mode, and changing it refreshes every window, so no cached view replays
glyphs painted the other way.

`Vector` takes effect only in windows whose platform offers a vector glyph
atlas, and only for glyphs the atlas holds an outline for. Everything else
is painted as a sprite, exactly as before.

## Capability and ownership

```rust
// PlatformWindow
fn vector_glyph_atlas(&self) -> Option<Arc<VectorGlyphAtlas>> { None }
```

The window asks once, at creation. `VectorGlyphAtlas` lives in GPUI core
(the sluggrs core has no wgpu) and wraps a `sluggrs::Atlas` in a mutex, so
the window and the renderer can share it. Paint and draw run in turn on the
foreground thread, so the lock is never contended.

`WgpuRenderer` creates the atlas when `WgpuContext::vector_glyph_atlas_bytes`
returns a budget: the adapter has `VERTEX_STORAGE | FRAGMENT_STORAGE`
(WebGL and some GL drivers don't), the device allows a storage buffer in each
stage, and the budget is `min(max_buffer_size,
max_storage_buffer_binding_size)`, capped at 128 MiB. The renderer keeps the
atlas across device recovery, because the window holds it for its lifetime.
X11, Wayland and web windows forward it, and so do test windows with a
headless renderer (`PlatformHeadlessRenderer::vector_glyph_atlas`).

Glyphs are keyed by GPUI's `FontId`, glyph id and, for a variable font, the
weight that `PlatformTextSystem::font_weight_variation` reports, so the
outline is drawn at the same weight as the sprite. Glyph ids wider than 16 bits are
painted as sprites. The atlas registers a font the first time it sees it,
with the bytes from `PlatformTextSystem::font_data`. A font whose bytes are
unavailable is painted as sprites.

## Frame protocol

| Step | Where | What |
|---|---|---|
| 1 | `Window::draw`, before painting | `VectorGlyphAtlas::start_frame`: seal a frame the renderer never drew, compact if needed, begin the frame |
| 2 | `Window::paint_glyph` | look the glyph up, paint a `VectorGlyph` or fall back to a sprite |
| 3 | `Window::draw`, after painting | `Window::lower_vector_glyphs`: look every vector glyph up again |
| 4 | the renderer, when it draws | `VectorGlyphAtlas::seal_for_upload`, upload, draw |

Compaction moves outlines, so it happens at the start of the next draw and
not after the renderer submits. A scene can be presented again without being
redrawn (sprite animations do this), and must still find its outlines where
it left them. The scene that compaction invalidates is the one the same draw
replaces, and nothing presents in between.

`seal_for_upload` returns `None` when the frame is already sealed: the
scene is being presented again and nothing was added since the last upload.
A frame the renderer skipped is uploaded with the next one, because the atlas
image is cumulative.

### Painting

`paint_glyph` looks the glyph up immediately, because the scene orders and
culls a primitive by its bounds when it is inserted. A glyph with an outline
becomes a `VectorGlyph` whose `outline_bounds` are the outline's bounding box
at the glyph's size, placed at the unquantized baseline origin, and whose
`bounds` are those grown by a device pixel for the antialiased edge. A glyph
without one (no outline, a COLR graph sluggrs can't represent, an
unavailable font, a full atlas)
is painted as a sprite, as before.

### Lowering

The scene is rebuilt each frame from the window's frame records. A reused
view's record adds its `VectorGlyph` primitives without painting them again, so
after painting, `Window::draw` looks each one up again. Resident outlines are
a hash lookup, and the lookup marks the outline used for this frame, which is
what keeps it through compaction. A glyph the atlas no longer holds is drawn
as a monochrome sprite at the same draw order, from the grayscale raster
parameters the primitive carries.

## Scene

- `Primitive::VectorGlyph`, `PrimitiveKind::VectorGlyph`,
  `Scene::vector_glyphs` and `PrimitiveBatch::VectorGlyphs(Range<usize>)`.
- `PrimitiveKind::VectorGlyph` sits right after `MonochromeSprite`, and
  shares draw orders as a monochrome sprite would (`max_shared_kind` is
  `Underline`). So no primitive that overlaps a glyph shares its order,
  which is what makes drawing a vector glyph as a sprite at the same order
  correct. At equal order, sprites draw before vector glyphs; they never
  overlap there, so that tie order is unobservable.
- Frame records hold the primitive as a paint operation like every other kind.
- Metal and DirectX have `unreachable!()` arms for vector glyph batches,
  since their windows offer no atlas.

## Drawing

`crates/gpui_renderer_wgpu/src/vector_glyphs.rs` implements sluggrs's GPU
ABI (`reference/core-api.md` in sluggrs):

- triangle strip, 4 vertices, one `GlyphInstance` per glyph in a vertex
  buffer, built from `outline_bounds`, `color`, `ppem`, `location` and the
  content mask as the clip rect;
- group 0: sluggrs's `Params` uniform; group 1: the atlas storage buffer,
  uploaded per sluggrs's allocation rules: the renderer tracks the
  allocation's atlas id, layout revision and uploaded prefix, reallocates on
  a new revision or growth, and otherwise uploads only past the prefix. After
  a vector glyph batch the renderer binds GPUI's globals to group 0 again;
- premultiplied blending, `PREMULTIPLIED_ALPHA_BLENDING`, whatever the
  surface alpha mode. GPUI's own pipelines switch to straight alpha for
  non-premultiplied surfaces; sluggrs always outputs premultiplied color.
  Transparent windows on a straight-alpha compositor may darken glyph edges
  slightly;
- the sprite pipelines' depth state: `Greater`, no writes. Every non-quad
  batch takes its depth from the viewport range the batch loop sets, so
  instances carry depth 0.

Colors go in as GPUI's sprite shader computes them (`Rgba::from(Hsla)`, sRGB
working space, `DECODE_PALETTE` off). `Params` sets `SMALL_SIZE_AA` and
`COVERAGE_CONTRAST_GAMMA`, filled from the `RenderingParameters` that feed
`GammaParams`, so vector and sprite text get the same contrast and gamma
treatment.

If a scene is presented after device recovery before the window draws again,
the atlas has no GPU copy yet. The renderer skips the vector glyphs and asks
for a redraw, which uploads the atlas. An offscreen readback of such a scene
fails instead. `Window::readback` draws the window first, without reusing
views, so its picture has the text again.

## Tests

- `gpui`: the atlas (outlines, color programs, fallbacks, overflow, frame
  sealing), the scene (draw orders, lowering to sprites), and windows
  (painting, reused views, outlines the atlas moves, switching).
- `gpui_renderer_wgpu`: an app drawing text through the headless renderer,
  compared with sprites (ink box and amount), and clipped red text (no paint
  past the clip, every pixel a tint of red), a variable font's weight, and
  readbacks after device recovery.

## Dependency

The sluggrs core is a git dependency of `gpui`, pinned in the workspace
manifest, without a cargo feature: it is pure Rust on top of skrifa, and a cfg-gated
enum variant would need cfg'd arms in every renderer's exhaustive match.
