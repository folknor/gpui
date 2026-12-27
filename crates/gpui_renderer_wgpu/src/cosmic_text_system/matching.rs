use gpui::FontStyle;
use std::ops::RangeInclusive;

/// How well a face matches a request, by CSS Fonts 3, section 5.2, for GPUI's
/// normal-width requests. Smaller ranks win. Keep the first face on ties, as
/// zed-font-kit does.
///
/// `face_weights` is the range of a variable face's weight axis, or twice the
/// weight of a static face. A weight in the range is an exact match, and any
/// other weight is compared with the end of the range closest to it.
pub(super) fn rank(
    style: FontStyle,
    weight: f32,
    face_width: u16,
    face_style: FontStyle,
    face_weights: RangeInclusive<u16>,
) -> (bool, u16, u8, u8, u16) {
    use FontStyle::{Italic, Normal, Oblique};

    // OpenType width class 5 is normal. Try narrower before wider.
    let wider = face_width > 5;
    let width_distance = face_width.abs_diff(5);
    let slope = match (style, face_style) {
        (a, b) if a == b => 0,
        (Normal | Italic, Oblique) | (Oblique, Italic) => 1,
        _ => 2,
    };

    let (lightest, heaviest) = face_weights.into_inner();
    let (group, order) = if weight < f32::from(lightest) {
        // CSS Fonts 3 doesn't say what to do between 400 and 500. font-kit
        // splits the interval at 450. After that special case, search lighter
        // faces first through 500 and heavier faces first above it.
        let group = if (400.0..450.0).contains(&weight) && lightest == 500 {
            1
        } else if weight > 500.0 {
            2
        } else {
            3
        };
        (group, lightest)
    } else if weight > f32::from(heaviest) {
        let group = if (450.0..=500.0).contains(&weight) && heaviest == 400 {
            1
        } else if weight <= 500.0 {
            2
        } else {
            3
        };
        (group, u16::MAX - heaviest)
    } else {
        (0, 0)
    };
    (wider, width_distance, slope, group, order)
}

#[cfg(test)]
mod tests {
    use super::{FontStyle::*, rank};

    #[test]
    fn width_then_slope_then_weight() {
        let key = |width, style, weight| rank(Italic, 700.0, width, style, weight..=weight);
        assert!(key(5, Normal, 400) < key(4, Italic, 700));
        assert!(key(4, Normal, 400) < key(3, Italic, 700));
        assert!(key(1, Normal, 400) < key(6, Italic, 700));
        assert!(key(6, Normal, 400) < key(7, Italic, 700));
        assert!(key(5, Italic, 400) < key(5, Oblique, 700));
        assert!(key(5, Oblique, 400) < key(5, Normal, 700));
        for (style, second, last) in [(Normal, Oblique, Italic), (Oblique, Italic, Normal)] {
            let key = |s| rank(style, 400.0, 5, s, 400..=400);
            assert!(key(style) < key(second) && key(second) < key(last));
        }
    }

    #[test]
    fn weight_preferences() {
        for (requested, first, second) in [
            (350.0, 200, 360),
            (400.0, 400, 500),
            (400.0, 500, 399),
            (449.5, 500, 400),
            (450.0, 400, 500),
            (475.0, 475, 400),
            (500.0, 400, 499),
            (500.0, 300, 501),
            (500.5, 700, 500),
            (650.0, 700, 800),
            (650.0, 600, 500),
        ] {
            let key = |w| rank(Normal, requested, 5, Normal, w..=w);
            assert!(key(first) < key(second), "{requested}");
        }
    }

    #[test]
    fn weight_ranges() {
        for (requested, first, second) in [
            // Any weight in the range is as good as a static face of it.
            (550.0, 400..=700, 600..=600),
            (649.5, 600..=700, 700..=700),
            // Outside the range, its closest end counts.
            (800.0, 900..=900, 400..=700),
            (800.0, 400..=700, 600..=600),
            (300.0, 100..=200, 400..=700),
            (300.0, 400..=700, 500..=500),
            (420.0, 500..=900, 100..=400),
            (480.0, 100..=400, 500..=900),
        ] {
            let key = |weights| rank(Normal, requested, 5, Normal, weights);
            assert!(key(first) < key(second), "{requested}");
        }
        let key = |weights| rank(Normal, 600.0, 5, Normal, weights);
        assert_eq!(key(400..=700), key(600..=600));
    }

    /// Compares every ordered pair of faces with font-kit's choice.
    #[cfg(feature = "font-kit")]
    #[test]
    fn static_faces_match_as_in_font_kit() {
        use font_kit::properties::{Properties, Stretch, Style, Weight};

        let style = |style| match style {
            Normal => Style::Normal,
            Italic => Style::Italic,
            Oblique => Style::Oblique,
        };
        let widths = [
            Stretch::ULTRA_CONDENSED,
            Stretch::EXTRA_CONDENSED,
            Stretch::CONDENSED,
            Stretch::SEMI_CONDENSED,
            Stretch::NORMAL,
            Stretch::SEMI_EXPANDED,
            Stretch::EXPANDED,
            Stretch::EXTRA_EXPANDED,
            Stretch::ULTRA_EXPANDED,
        ];
        let mut faces = Vec::new();
        for (width, stretch) in (1..).zip(widths) {
            for face_style in [Normal, Italic, Oblique] {
                for weight in [100, 399, 400, 449, 450, 499, 500, 501, 700, 900] {
                    let properties = Properties {
                        style: style(face_style),
                        weight: Weight(weight.into()),
                        stretch,
                    };
                    faces.push((width, face_style, weight, properties));
                }
            }
        }
        for requested_style in [Normal, Italic, Oblique] {
            for requested in [1., 400., 449.5, 450., 475., 500., 500.5, 650., 1000.] {
                let query = Properties {
                    style: style(requested_style),
                    weight: Weight(requested),
                    stretch: Stretch::NORMAL,
                };
                let key = |&(width, face_style, weight, _): &(u16, _, u16, Properties)| {
                    rank(
                        requested_style,
                        requested,
                        width,
                        face_style,
                        weight..=weight,
                    )
                };
                for a in &faces {
                    for b in &faces {
                        let ours = usize::from(key(b) < key(a));
                        let theirs = font_kit::matching::find_best_match(&[a.3, b.3], &query);
                        assert_eq!(ours, theirs.unwrap(), "{query:?} between {a:?} and {b:?}");
                    }
                }
            }
        }
    }
}
