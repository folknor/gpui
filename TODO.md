# TODO

Fork-specific work: vector glyphs drawn with sluggrs. Design and current
state are in [docs/vector-glyphs.md](docs/vector-glyphs.md).

## Vector glyphs

### Test by hand

Nothing enables vector glyphs by default. An app opts in with
`cx.set_glyph_rendering(gpui::GlyphRendering::Vector)`.

- [ ] Real X11 and Wayland windows. Everything so far ran through the
      headless wgpu renderer.
- [ ] Small text (under 16px), compared with sprites: it takes sluggrs's
      supersampled path, which the 32px comparison didn't cover.
- [ ] Window resize and surface reconfiguration (the pipeline is rebuilt).
- [ ] Long scrolling lists and long sessions: cached-view replay and atlas
      compaction between frames.
- [ ] Transparent windows on a straight-alpha compositor: sluggrs outputs
      premultiplied color, so glyph edges may darken slightly.
- [ ] A COLR font in an ordinary text run.

Consider adding a key-bound Sprites/Vector toggle to
`crates/gpui/examples/text.rs` for side-by-side comparison.

### Known gaps

- [ ] Web: the wasm build type-checks (`brokkr clippy --sweep wasm`) but
      hasn't been linked or run since these changes, and web text stays on
      sprites, because the Canvas text system has no `font_data`.
- [ ] Emoji painted through `paint_emoji` stay sprites.
- [ ] After device recovery onto an adapter that can't draw vector glyphs,
      the window keeps painting them and they go missing (logged once).
- [ ] `font_data` is implemented only for cosmic-text. Metal and DirectX keep
      sprites regardless.

## Upstream

- [ ] `brokkr.toml` builds with the host's nightly (`disable_toolchain`)
      because the pinned stable toolchain rejects the user-wide `-Zthreads`
      rustflag.
