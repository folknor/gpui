# Vector glyphs (sluggrs) in GPUI

GPUI can draw glyphs from their outlines on the GPU with the `sluggrs` core
crate, instead of rasterizing them into the sprite atlas. This note describes
how that fits into GPUI. The sluggrs side is in sluggrs's
`notes/core-api-design.md`; what GPUI asked of it is in
[sluggrs-integration.md](sluggrs-integration.md).

## Status

| Step | Needs from sluggrs | State |
|---|---|---|
| Switch, atlas, scene primitive, painting, per-frame lookup | core-2 | Done |
| wgpu pipeline, atlas upload, instances | core-4 (64-byte instance with clip) | Not started |
| Color glyphs in text runs | core-5 (unified COLR) | Not started |

No real window offers a vector glyph atlas yet, so applications draw sprites
whatever they ask for. Renderer-less test windows offer one, so the painting
and scene logic is tested.

## Scope

- Only the wgpu renderer (Linux and the web on WebGPU). Metal and DirectX
  keep sprites.
- Monochrome glyphs painted through `Window::paint_glyph`. Emoji painted
  through `paint_emoji` stay on polychrome sprites. sluggrs resolves COLR
  glyphs to color entries, which GPUI rasterizes until it can draw them.
- Grayscale and unhinted. Subpixel (LCD) rendering and hinting are sprite
  features.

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

A wgpu window should return `Some` when the adapter can read storage buffers
in the vertex and fragment stages. GPUI already computes the negation as
`WgpuContext::uses_texture_instance_data`: a GL backend without
`VERTEX_STORAGE | FRAGMENT_STORAGE`, which covers WebGL.

Glyphs are keyed by GPUI's `FontId` and glyph id, at the face's default
variation (GPUI's cosmic-text backend draws variable fonts at their default
instance, so this matches the sprites). Glyph ids wider than 16 bits are
painted as sprites. The atlas registers a font the first time it sees it,
with the bytes from `PlatformTextSystem::font_data`. A font whose bytes are
unavailable is painted as sprites.

`font_data` and `FontData` are ported from upstream GPUI after v0.3.0 (#571)
with the same signature. Only the cosmic-text backend implements it; the
others return `None`.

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
without one (no outline, a color glyph, an unavailable font, a full atlas)
is painted as a sprite, as before.

### Lowering

Cached views replay `VectorGlyph` primitives without painting them again, so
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
- Replay clones the primitive from `paint_operations` like every other kind.
  Nothing records ranges into `vector_glyphs`.
- Metal and DirectX have `unreachable!()` arms for vector glyph batches,
  since their windows offer no atlas. So does wgpu until it can draw them.

## Drawing (step 2)

The slug pipeline is created next to the sprite pipelines from sluggrs's WGSL
and documented ABI:

- triangle strip, 4 vertices, one `GlyphInstance` per glyph, built from
  `outline_bounds`, `color`, `ppem`, `location` and the content mask as the
  clip rect;
- group 0: sluggrs's `Params` uniform; group 1: the atlas storage buffer,
  uploaded per sluggrs's allocation rules (track the allocation's layout
  revision and uploaded prefix, reallocate on a revision change or growth,
  otherwise upload only past the prefix), with a byte budget of
  `min(max_buffer_size, max_storage_buffer_binding_size)`;
- premultiplied blending, `PREMULTIPLIED_ALPHA_BLENDING`, whatever the
  surface alpha mode. GPUI's own pipelines switch to straight alpha for
  non-premultiplied surfaces; sluggrs always outputs premultiplied color.
  Transparent windows on a straight-alpha compositor may darken glyph edges
  slightly;
- the sprite pipelines' depth state: `Greater`, no writes. Every non-quad
  batch takes its depth from the viewport range the batch loop sets.

Colors go in as GPUI's sprite shader computes them (sRGB working space,
`DECODE_PALETTE` off). When sluggrs core-4 adds the optional coverage
correction, the renderer fills it from the `RenderingParameters` that feed
`GammaParams`, so vector and sprite text get the same contrast and gamma
treatment.

## Dependency

The sluggrs core is a path dependency of `gpui` (`../sluggrs/crates/sluggrs`),
without a cargo feature: it is pure Rust on top of skrifa, and a cfg-gated
enum variant would need cfg'd arms in every renderer's exhaustive match.
