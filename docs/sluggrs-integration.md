# sluggrs: a glyph-level API for GPUI

## Why

GPUI paints text one glyph at a time:

```rust
window.paint_glyph(origin, font_id, glyph_id, font_size, color)
```

Shaping happens in a platform text system (CoreText, DirectWrite, or
cosmic-text on Linux and web). Its cosmic-text types never leave that crate.
GPUI never has a `cosmic_text::Buffer`, `LayoutGlyph` or `fontdb::ID`, so the
current cryoglyph-shaped API (`TextRenderer::prepare(&mut FontSystem,
TextArea…)`) can't be called from GPUI.

What GPUI does have for every glyph:

- `FontId`, an opaque `usize` newtype that identifies one resolved face
  (family, weight and style are already chosen);
- `GlyphId`, a `u32` glyph index in that face;
- the face's bytes and collection index, from
  `PlatformTextSystem::font_data(font_id) -> Option<FontData { data: Arc<dyn AsRef<[u8]>>, index: u32 }>`,
  where the text system exposes them (the fork ports this from upstream
  GPUI after v0.3.0, implemented for cosmic-text);
- a baseline origin, a font size in device pixels, a linear RGBA color and a
  clip rect (the content mask), all in device pixels.

## What already fits

The extraction layer is already independent of cosmic-text:
`outline::extract_outline(font_data, face_index, glyph_id, location)`,
`extract_color_info` and the band and atlas upload code all take raw bytes
plus a face index through skrifa. The coupling is the layer above them:

- `GlyphKey` (`glyph_cache.rs`) is made of `fontdb::ID` and `CacheKeyFlags`;
- `TextAtlas::resolve_glyph` (`text_atlas.rs`) gets its bytes from
  `FontSystem::get_font`;
- `TextRenderer::prepare` walks `cosmic_text::Buffer` layout runs.

## Requested API

The names below are suggestions; the shape is what matters. Keep the
cryoglyph API for iced and reimplement it on top of this layer.

### 1. Caller-owned font keys

```rust
/// Opaque, caller-chosen face identity. GPUI passes its FontId.
pub struct FontKey(pub u64);

impl TextAtlas {
    /// Registers a face. Idempotent per key. The bytes stay shared, not copied.
    pub fn register_font(&mut self, key: FontKey, data: Arc<dyn AsRef<[u8]> + Send + Sync>, face_index: u32);
}
```

sluggrs reads `units_per_em` and COLR presence from the bytes itself, as
`CachedFont` already does.

### 2. A glyph key with no cosmic-text types

```rust
pub struct OutlineKey {
    pub font: FontKey,
    pub glyph_id: u16,
    /// Variation coordinates, e.g. wght. Empty for static faces.
    pub variations: VariationKey,   // hashable, e.g. a small sorted vec of (Tag, fixed-point value)
    pub synthetic_italic: bool,     // GPUI may also want synthetic bold later
}
```

`GlyphKey` can become a cosmic-text-to-`OutlineKey` conversion in the
cryoglyph adapter.

### 3. Resolve and emit instances without a renderer-owned pass

GPUI records its own render pass and interleaves primitive kinds by z-order
(quads, shadows, sprites, paths…). sluggrs must not own the pass or the draw
order. GPUI needs:

```rust
impl TextAtlas {
    /// Uploads on a miss. Returns where the glyph lives now, or that it has no
    /// vector outline (bitmap or emoji), in which case GPUI keeps its own raster path.
    pub fn resolve(&mut self, queue: &wgpu::Queue, key: &OutlineKey) -> Result<Resolved, PrepareError>;

    /// Call once per frame, after all `resolve`s and before drawing.
    pub fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue);
    pub fn bind_group(&self) -> &wgpu::BindGroup;
    pub fn bind_group_layout(&self) -> &wgpu::BindGroupLayout;
}

pub enum Resolved {
    Vector(GlyphEntry),
    ColorVector(/* COLR v0/v1 layers */),
    NotVector,
}

/// Builds the instance for one glyph. No GPU access.
pub fn glyph_instance(entry: &GlyphEntry, baseline_origin: [f32; 2], ppem: f32, color: [f32; 4], clip: [f32; 4]) -> GlyphInstance;
```

Plus the pieces GPUI needs to draw instances it has written into its own
instance buffer:

- the WGSL source and entry points (already public as
  `SIMPLE_SHADER_WGSL`), or a `fn create_pipeline(device, format, …)`
  helper;
- the vertex layout for `GlyphInstance`;
- the viewport uniform layout (group 0), or permission for the host to
  supply its own uniform with the same layout.

### 4. Per-instance clipping

GPUI clips every glyph to an axis-aligned content mask in device pixels.
Scissoring each glyph would break batching. Requested:

- add `clip_rect: [f32; 4]` (min x, min y, max x, max y) to `GlyphInstance`;
- the fragment shader discards outside it, or the vertex shader clamps the
  quad and adjusts em coordinates so coverage stays correct at the edge.

`GlyphInstance` grows from 48 to 64 bytes. Keep the ABI test.

### 5. Offsets that hosts don't have to hold

GPUI replays primitives recorded in earlier frames (cached views) without
painting them again. Today `trim()` compacts the atlas and every
`glyph_offset` moves; `render` catches this with `RemovedFromAtlas`. GPUI
will therefore store an `OutlineKey` in its scene primitives and call
`resolve` at draw time every frame, so it only needs two guarantees:

- `resolve` on a resident key is cheap (a hash lookup, no upload);
- offsets returned in frame N stay valid until that frame has been drawn;
  compaction only happens between frames, in an explicit `trim()` the host
  calls.

The atlas's frame-based LRU (`next_frame`, `in_use_count`) should be
driven by the host: GPUI would call `atlas.next_frame()` once per frame.

### 6. Color space and blending

GPUI's wgpu renderer works in linear color with premultiplied-alpha blending.
Please document which convention the fill shader outputs, or make it
selectable when the pipeline is created.

## Out of scope for sluggrs

These stay on the GPUI side: shaping, fallback fonts, subpixel (LCD)
rendering and GPUI's contrast dilation (they don't apply on this path), emoji
and bitmap glyphs (GPUI keeps them on its sprite atlas when
`Resolved::NotVector`), and Metal and DirectX (only the wgpu backend uses
sluggrs at first).

## Acceptance check

A minimal example in sluggrs that renders text without cosmic-text:
register a font from bytes, map chars to glyphs with `char_to_glyph_id`,
place them with advances read through skrifa, `resolve` each glyph, write the
instances into a buffer the example owns, and draw them in a pass the example
owns with two different clip rects.
