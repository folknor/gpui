//! Glyphs drawn from their outlines on the GPU with sluggrs, instead of
//! rasterized into the sprite atlas. See `docs/vector-glyphs.md`.

use crate::{FontData, FontId, GlyphId};
use gpui_util::collections::FxHashMap;
use parking_lot::Mutex;
use sluggrs::{Atlas, FontKey, OutlineKey, Resolved, SealedFrame, VariationKey};

/// How windows draw the glyphs of text.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GlyphRendering {
    /// Rasterize glyphs into the sprite atlas.
    #[default]
    Sprites,
    /// Draw glyphs from their outlines, color glyphs included, in windows
    /// whose renderer can. Other windows keep sprites, and so does any glyph
    /// without a vector outline, such as a bitmap glyph or a color glyph
    /// sluggrs can't represent, or one the atlas has no room for. Emoji
    /// painted with [`crate::Window::paint_emoji`] stay sprites.
    ///
    /// Vector glyphs are always grayscale and unhinted.
    Vector,
}

/// The outlines of the glyphs a window draws as vectors.
///
/// The window looks glyphs up while it paints, which adds outlines it hasn't
/// seen to the atlas. The renderer uploads the atlas when it draws the frame.
pub struct VectorGlyphAtlas {
    state: Mutex<AtlasState>,
}

struct AtlasState {
    atlas: Atlas,
    frame: AtlasFrame,
    fonts: FxHashMap<FontId, FontRegistration>,
}

/// Whether the window may still look glyphs up for the frame it is drawing.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum AtlasFrame {
    Open,
    Sealed,
}

#[derive(Copy, Clone, Debug)]
enum FontRegistration {
    Registered,
    /// The platform doesn't expose the font file, or sluggrs can't read it.
    Unavailable,
}

/// Where a glyph's outline lives in the atlas, which is only valid for the
/// frame that looked it up.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct VectorGlyphLocation {
    /// The texel offset of the outline's header, as the sluggrs shader reads it.
    pub glyph_offset: u32,
    /// The size of a color glyph's command program in packed atlas texels, or
    /// zero for a monochrome glyph.
    pub cmd_texels: u32,
}

/// A glyph the atlas holds an outline for.
#[derive(Copy, Clone, Debug)]
pub(crate) struct VectorGlyphOutline {
    pub(crate) location: VectorGlyphLocation,
    /// The outline's bounding box in font units, with y up from the baseline:
    /// minimum x, minimum y, maximum x, maximum y.
    pub(crate) bounds: [f32; 4],
    pub(crate) units_per_em: f32,
}

pub(crate) enum GlyphLookup {
    Vector(VectorGlyphOutline),
    /// Rasterize the glyph into the sprite atlas instead.
    Raster,
}

impl VectorGlyphAtlas {
    /// An atlas that grows to at most `max_bytes`, which a renderer derives
    /// from the largest storage buffer it can bind.
    pub fn new(max_bytes: u64) -> Self {
        Self {
            state: Mutex::new(AtlasState {
                atlas: Atlas::new(max_bytes),
                frame: AtlasFrame::Sealed,
                fonts: FxHashMap::default(),
            }),
        }
    }

    /// Opens the atlas for the frame the window is about to draw.
    ///
    /// Space taken by glyphs the last frame didn't draw is reclaimed here, not
    /// when the renderer draws, because a scene can be presented again without
    /// being redrawn and must still find its glyphs where it left them.
    pub(crate) fn start_frame(&self) {
        let state = &mut *self.state.lock();
        match state.frame {
            // The renderer never drew the last frame. It will upload what that
            // frame added along with this one's.
            AtlasFrame::Open => {
                state.atlas.seal();
            }
            AtlasFrame::Sealed => {}
        }
        state.atlas.compact_if_needed();
        state.atlas.begin_frame();
        state.frame = AtlasFrame::Open;
    }

    /// Finds the outline of a glyph for the frame being drawn, adding it to the
    /// atlas if needed. `font_data` is asked for the font file the first time
    /// the atlas sees `font_id`.
    pub(crate) fn lookup(
        &self,
        key: &OutlineKey,
        font_id: FontId,
        font_data: impl FnOnce() -> Option<FontData>,
    ) -> GlyphLookup {
        let state = &mut *self.state.lock();
        debug_assert_eq!(
            state.frame,
            AtlasFrame::Open,
            "glyphs are looked up while drawing a frame"
        );
        let atlas = &mut state.atlas;
        let registration = *state
            .fonts
            .entry(font_id)
            .or_insert_with(|| register_font(atlas, font_id, font_data()));
        match registration {
            FontRegistration::Registered => {}
            FontRegistration::Unavailable => return GlyphLookup::Raster,
        }
        match state.atlas.resolve(key) {
            Resolved::Mono(entry) => GlyphLookup::Vector(VectorGlyphOutline {
                location: VectorGlyphLocation {
                    glyph_offset: entry.glyph_offset,
                    cmd_texels: 0,
                },
                bounds: entry.bounds,
                units_per_em: entry.units_per_em,
            }),
            // COLRv0 and COLRv1 glyphs alike, drawn by one command program.
            Resolved::Color(entry) => GlyphLookup::Vector(VectorGlyphOutline {
                location: VectorGlyphLocation {
                    glyph_offset: entry.glyph_offset,
                    cmd_texels: entry.cmd_texels,
                },
                bounds: entry.bounds,
                units_per_em: entry.units_per_em,
            }),
            Resolved::NotVector => GlyphLookup::Raster,
            // The atlas is full this frame. Compaction between frames may
            // make room, so the next fresh paint tries again.
            Resolved::Overflow => GlyphLookup::Raster,
        }
    }

    /// Closes the frame the window drew and hands `upload` the atlas contents,
    /// which include everything previous frames added. Returns `None` without
    /// calling `upload` when the frame was already sealed, which happens when
    /// a scene is presented again without being redrawn: nothing was added
    /// since, so the last upload still holds.
    pub fn seal_for_upload<R>(&self, upload: impl FnOnce(SealedFrame<'_>) -> R) -> Option<R> {
        let state = &mut *self.state.lock();
        match state.frame {
            AtlasFrame::Open => {
                state.frame = AtlasFrame::Sealed;
                Some(upload(state.atlas.seal()))
            }
            AtlasFrame::Sealed => None,
        }
    }
}

fn register_font(
    atlas: &mut Atlas,
    font_id: FontId,
    font_data: Option<FontData>,
) -> FontRegistration {
    let Some(FontData { data, index }) = font_data else {
        return FontRegistration::Unavailable;
    };
    match atlas.register_font(font_key(font_id), data, index) {
        Ok(()) => FontRegistration::Registered,
        Err(error) => {
            log::warn!("can't draw glyphs of {font_id:?} as vectors: {error:?}");
            FontRegistration::Unavailable
        }
    }
}

fn font_key(font_id: FontId) -> FontKey {
    FontKey(font_id.0 as u64)
}

/// The atlas key of a glyph, drawn at `weight` on its face's weight axis if
/// it has one, and at the defaults of its other axes. `None` for glyph ids
/// wider than sluggrs stores, which go to the sprite atlas.
pub(crate) fn outline_key(
    font_id: FontId,
    glyph_id: GlyphId,
    weight: Option<f32>,
) -> Option<OutlineKey> {
    let variations = match weight {
        Some(weight) => VariationKey::new(&[("wght".parse().ok()?, weight)]).ok()?,
        None => VariationKey::default(),
    };
    OutlineKey::new(font_key(font_id), glyph_id.0, variations, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, sync::Arc};

    const IBM_PLEX: &[u8] =
        include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf");

    fn ibm_plex() -> Option<FontData> {
        Some(FontData {
            data: Arc::new(IBM_PLEX),
            index: 0,
        })
    }

    fn glyph(ch: char) -> GlyphId {
        GlyphId(
            sluggrs::outline::char_to_glyph_id(IBM_PLEX, 0, ch)
                .unwrap()
                .into(),
        )
    }

    fn key(glyph_id: GlyphId) -> OutlineKey {
        outline_key(FontId(0), glyph_id, None).unwrap()
    }

    #[test]
    fn a_glyph_with_an_outline_is_drawn_as_a_vector() {
        let atlas = VectorGlyphAtlas::new(64 << 20);
        atlas.start_frame();
        let GlyphLookup::Vector(outline) = atlas.lookup(&key(glyph('A')), FontId(0), ibm_plex)
        else {
            panic!("'A' has an outline");
        };
        let [min_x, min_y, max_x, max_y] = outline.bounds;
        assert!(min_x < max_x && min_y < max_y);
        assert_eq!(outline.units_per_em, 1000.0);
    }

    #[test]
    fn a_color_glyph_is_drawn_as_a_vector_command_program() {
        const COLOR_FONT: &[u8] = include_bytes!("../test_fonts/GpuiTestColor.ttf");
        let color_font = || {
            Some(FontData {
                data: Arc::new(COLOR_FONT),
                index: 0,
            })
        };
        let glyph_id = GlyphId(
            sluggrs::outline::char_to_glyph_id(COLOR_FONT, 0, 'A')
                .unwrap()
                .into(),
        );
        let atlas = VectorGlyphAtlas::new(64 << 20);
        atlas.start_frame();
        let GlyphLookup::Vector(outline) = atlas.lookup(
            &outline_key(FontId(0), glyph_id, None).unwrap(),
            FontId(0),
            color_font,
        ) else {
            panic!("the COLRv0 'A' has a vector command program");
        };
        assert!(outline.location.cmd_texels > 0);

        let mono_key = outline_key(FontId(1), glyph('A'), None).unwrap();
        let GlyphLookup::Vector(mono) = atlas.lookup(&mono_key, FontId(1), ibm_plex) else {
            panic!("'A' has an outline");
        };
        assert_eq!(mono.location.cmd_texels, 0);
    }

    #[test]
    fn glyphs_without_outlines_or_fonts_are_rasterized() {
        let atlas = VectorGlyphAtlas::new(64 << 20);
        atlas.start_frame();
        assert!(matches!(
            atlas.lookup(&key(glyph(' ')), FontId(0), ibm_plex),
            GlyphLookup::Raster
        ));

        let asked = Cell::new(0);
        let unavailable = || {
            asked.set(asked.get() + 1);
            None
        };
        for _ in 0..2 {
            assert!(matches!(
                atlas.lookup(
                    &outline_key(FontId(1), glyph('A'), None).unwrap(),
                    FontId(1),
                    unavailable
                ),
                GlyphLookup::Raster
            ));
        }
        assert_eq!(asked.get(), 1, "a missing font file is asked for once");
    }

    #[test]
    fn glyph_ids_wider_than_sixteen_bits_have_no_outline_key() {
        assert!(outline_key(FontId(0), GlyphId(u32::from(u16::MAX)), None).is_some());
        assert!(outline_key(FontId(0), GlyphId(u32::from(u16::MAX) + 1), None).is_none());
    }

    #[test]
    fn a_full_atlas_rasterizes_what_does_not_fit() {
        let atlas = VectorGlyphAtlas::new(64);
        atlas.start_frame();
        assert!(matches!(
            atlas.lookup(&key(glyph('A')), FontId(0), ibm_plex),
            GlyphLookup::Raster
        ));
    }

    #[test]
    fn each_drawn_frame_is_uploaded_once() {
        let atlas = VectorGlyphAtlas::new(64 << 20);
        assert_eq!(atlas.seal_for_upload(|_| ()), None, "no frame drawn yet");

        atlas.start_frame();
        atlas.lookup(&key(glyph('A')), FontId(0), ibm_plex);
        let used_bytes = atlas.seal_for_upload(|frame| frame.used_bytes).unwrap();
        assert!(used_bytes > 0);
        assert_eq!(atlas.seal_for_upload(|_| ()), None, "presented again");

        // A frame the renderer skipped is uploaded with the next one.
        atlas.start_frame();
        atlas.lookup(&key(glyph('B')), FontId(0), ibm_plex);
        atlas.start_frame();
        atlas.lookup(&key(glyph('B')), FontId(0), ibm_plex);
        let after_skip = atlas.seal_for_upload(|frame| frame.used_bytes).unwrap();
        assert!(after_skip > used_bytes);
    }
}
