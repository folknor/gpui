//! Conversion between the platform's logical pixels and those of a zoomed window.

use crate::{
    Bounds, FileDropEvent, Pixels, PlatformInput, Point, ScrollDelta, Size, WindowBounds,
    WindowInsets, WindowKind, px,
};

/// A window's zoom: how many of the platform's logical pixels one of the window's covers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Zoom(f32);

impl Default for Zoom {
    fn default() -> Self {
        Self(1.)
    }
}

impl Zoom {
    /// Returns `None` unless `zoom` is a positive, normal number.
    pub(super) fn new(zoom: f32) -> Option<Self> {
        (zoom.is_normal() && zoom.is_sign_positive()).then_some(Self(zoom))
    }

    pub(super) fn get(self) -> f32 {
        self.0
    }

    /// The scale from the window's pixels to device pixels.
    pub(super) fn scale_factor(self, platform_scale_factor: f32) -> f32 {
        platform_scale_factor * self.0
    }

    pub(super) fn pixels_in(self, value: Pixels) -> Pixels {
        value / self.0
    }

    pub(super) fn point_in(self, point: Point<Pixels>) -> Point<Pixels> {
        point.map(|value| self.pixels_in(value))
    }

    pub(super) fn size_in(self, size: Size<Pixels>) -> Size<Pixels> {
        size.map(|value| self.pixels_in(value))
    }

    pub(super) fn bounds_in(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        bounds.map(|value| self.pixels_in(value))
    }

    pub(super) fn window_bounds_in(self, bounds: WindowBounds) -> WindowBounds {
        map_window_bounds(bounds, |bounds| self.bounds_in(bounds))
    }

    pub(super) fn insets_in(self, insets: WindowInsets) -> WindowInsets {
        let WindowInsets {
            safe_area,
            ime,
            corner_radii,
        } = insets;
        WindowInsets {
            safe_area: safe_area.map(|value| self.pixels_in(*value)),
            ime: ime.map(|value| self.pixels_in(*value)),
            corner_radii: corner_radii.map(|value| self.pixels_in(*value)),
        }
    }

    /// Converts the positions and pixel deltas of an event.
    pub(super) fn input_in(self, mut input: PlatformInput) -> PlatformInput {
        let convert = |position: &mut Point<Pixels>| *position = self.point_in(*position);
        match &mut input {
            PlatformInput::KeyDown(_)
            | PlatformInput::KeyUp(_)
            | PlatformInput::ModifiersChanged(_)
            | PlatformInput::FileDrop(FileDropEvent::Exited | FileDropEvent::Ended) => {}
            PlatformInput::MouseDown(event) => convert(&mut event.position),
            PlatformInput::MouseUp(event) => convert(&mut event.position),
            PlatformInput::MousePressure(event) => convert(&mut event.position),
            PlatformInput::MouseMove(event) => convert(&mut event.position),
            PlatformInput::MouseExited(event) => convert(&mut event.position),
            PlatformInput::Scroll(event) => {
                convert(&mut event.position);
                match &mut event.delta {
                    ScrollDelta::Pixels(delta) => convert(delta),
                    ScrollDelta::Lines(_) | ScrollDelta::Pages(_) => {}
                }
            }
            PlatformInput::Pinch(event) => convert(&mut event.position),
            PlatformInput::LongPress(event) => {
                convert(&mut event.start_position);
                convert(&mut event.position);
            }
            PlatformInput::TouchDrag(event) => {
                convert(&mut event.start_position);
                convert(&mut event.position);
            }
            PlatformInput::BackGesture(event) => convert(&mut event.start_position),
            PlatformInput::FileDrop(
                FileDropEvent::Entered { position, paths: _ }
                | FileDropEvent::Pending { position }
                | FileDropEvent::Submit { position },
            ) => convert(position),
            PlatformInput::Touch(event) => {
                convert(&mut event.position);
                if let Some(position) = &mut event.predicted_position {
                    convert(position);
                }
            }
        }
        input
    }

    pub(super) fn pixels_out(self, value: Pixels) -> Pixels {
        /// Larger than the rounding error of dividing by the zoom and multiplying again.
        const TOLERANCE: f32 = 0.01;

        if self.0 == 1. {
            return value;
        }
        // Backends truncate to whole pixels, so 999.9999 must not stand in for 1000.
        let value = f32::from(value) * self.0;
        let rounded = value.round();
        px(if (value - rounded).abs() < TOLERANCE {
            rounded
        } else {
            value
        })
    }

    pub(super) fn point_out(self, point: Point<Pixels>) -> Point<Pixels> {
        point.map(|value| self.pixels_out(value))
    }

    pub(super) fn size_out(self, size: Size<Pixels>) -> Size<Pixels> {
        size.map(|value| self.pixels_out(value))
    }

    pub(super) fn bounds_out(self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        bounds.map(|value| self.pixels_out(value))
    }

    pub(super) fn window_bounds_out(self, bounds: WindowBounds) -> WindowBounds {
        map_window_bounds(bounds, |bounds| self.bounds_out(bounds))
    }

    /// Converts a layer-shell exclusive zone, whose negative values are not distances.
    #[cfg(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland"))]
    pub(super) fn exclusive_zone_out(self, zone: Pixels) -> Pixels {
        if zone < Pixels::ZERO {
            zone
        } else {
            self.pixels_out(zone)
        }
    }

    /// Converts the placement in a window's kind. An anchored popup is placed in the
    /// coordinates of its parent, so `parent_zoom` applies to it.
    pub(super) fn kind_out(self, mut kind: WindowKind, parent_zoom: Zoom) -> WindowKind {
        match &mut kind {
            WindowKind::AnchoredPopup(popup) => {
                popup.anchor_rect = parent_zoom.bounds_out(popup.anchor_rect);
                popup.offset = parent_zoom.point_out(popup.offset);
            }
            #[cfg(all(any(target_os = "linux", target_os = "freebsd"), feature = "wayland"))]
            WindowKind::LayerShell(layer) => {
                layer.exclusive_zone = layer
                    .exclusive_zone
                    .map(|zone| self.exclusive_zone_out(zone));
                layer.margin = layer.margin.map(|(top, right, bottom, left)| {
                    (
                        self.pixels_out(top),
                        self.pixels_out(right),
                        self.pixels_out(bottom),
                        self.pixels_out(left),
                    )
                });
            }
            WindowKind::Normal | WindowKind::PopUp | WindowKind::Floating | WindowKind::Dialog => {}
        }
        kind
    }
}

fn map_window_bounds(
    bounds: WindowBounds,
    f: impl FnOnce(Bounds<Pixels>) -> Bounds<Pixels>,
) -> WindowBounds {
    match bounds {
        WindowBounds::Windowed(bounds) => WindowBounds::Windowed(f(bounds)),
        WindowBounds::Maximized(bounds) => WindowBounds::Maximized(f(bounds)),
        WindowBounds::Fullscreen(bounds) => WindowBounds::Fullscreen(f(bounds)),
    }
}

#[cfg(test)]
mod tests {
    use super::Zoom;
    use crate::{
        self as gpui, AppContext as _, Bounds, Empty, Modifiers, MouseButton, MouseDownEvent,
        ParentElement as _, Pixels, PlatformWindow as _, ScrollDelta, ScrollEvent, Styled as _,
        TestAppContext, VisualTestContext, WindowBounds, WindowOptions, canvas, div, point, px,
        size,
    };
    use std::{cell::Cell, cell::RefCell, rc::Rc};

    fn open(cx: &mut TestAppContext, zoom: f32, bounds: Bounds<Pixels>) -> VisualTestContext {
        let window = cx
            .application_handle()
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(100.), px(50.))),
                    zoom,
                    ..Default::default()
                },
                |_, cx| cx.new(|_| Empty),
            )
            .expect("open a test window");
        VisualTestContext::from_window(window.into(), cx)
    }

    #[test]
    fn sizes_survive_a_round_trip() {
        for zoom in [0.5, 0.67, 0.9, 1., 1.1, 1.25, 1.3, 1.7, 3.] {
            let zoom = Zoom::new(zoom).expect("a valid zoom");
            for value in 0..4000 {
                let value = px(value as f32);
                assert_eq!(zoom.pixels_out(zoom.pixels_in(value)), value, "{zoom:?}");
            }
        }
    }

    #[test]
    fn rejects_unusable_zooms() {
        for zoom in [0., -1., f32::NAN, f32::INFINITY] {
            assert_eq!(Zoom::new(zoom), None);
        }
    }

    #[gpui::test]
    fn a_window_opens_zoomed(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(10.), px(20.)), size(px(400.), px(300.)));
        let mut cx = open(cx, 1.5, bounds);
        let platform = cx.platform_window();
        assert_eq!(platform.bounds(), bounds.map(|value| value * 1.5));
        assert_eq!(platform.min_size(), Some(size(px(150.), px(75.))));
        cx.update(|window, _| {
            assert_eq!(window.zoom(), 1.5);
            assert_eq!(window.scale_factor(), 3.);
            assert_eq!(window.viewport_size(), bounds.size);
            assert_eq!(window.bounds(), bounds);
            assert_eq!(window.window_bounds(), WindowBounds::Windowed(bounds));
        });
    }

    #[gpui::test]
    fn zooming_keeps_the_window_and_notifies_bounds_observers(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.)));
        let mut cx = open(cx, 1., bounds);
        let platform = cx.platform_window();
        let notified = Rc::new(Cell::new(0));
        let _subscription = cx.update(|window, _| {
            window.set_client_inset(px(10.));
            window.bounds_observers.insert(Box::new({
                let notified = notified.clone();
                move |_, _| {
                    notified.set(notified.get() + 1);
                    true
                }
            }))
        });

        cx.simulate_mouse_move(point(px(80.), px(40.)), None, Modifiers::none());
        cx.update(|window, cx| {
            window.set_zoom(2., cx);
            assert_eq!(window.zoom(), 2.);
            assert_eq!(window.scale_factor(), 4.);
            assert_eq!(window.viewport_size(), size(px(200.), px(150.)));
            assert_eq!(window.mouse_position(), point(px(40.), px(20.)));
            // Setting the same zoom again, or an unusable one, changes nothing.
            window.set_zoom(2., cx);
            window.set_zoom(0., cx);
            assert_eq!(window.zoom(), 2.);
        });
        assert_eq!(notified.get(), 1);
        assert_eq!(platform.bounds(), bounds);
        assert_eq!(platform.client_inset(), Some(px(20.)));
        assert_eq!(platform.min_size(), Some(size(px(200.), px(100.))));

        // The minimum must not make the window grow.
        cx.update(|window, cx| window.set_zoom(5., cx));
        assert_eq!(platform.min_size(), Some(size(px(400.), px(250.))));

        // The display's scale still counts.
        cx.simulate_scale_factor_change(1.);
        assert_eq!(cx.update(|window, _| window.scale_factor()), 5.);
    }

    #[gpui::test]
    fn a_zoom_set_while_drawing_applies_afterwards(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(400.), px(300.)));
        let mut cx = open(cx, 1., bounds);
        cx.draw(point(px(0.), px(0.)), size(px(10.), px(10.)), |_, _| {
            div().size_full().child(canvas(
                |_, window, cx| {
                    window.set_zoom(2., cx);
                    assert_eq!(window.scale_factor(), 2.);
                },
                |_, _, _, _| {},
            ))
        });
        cx.update(|window, _| assert_eq!(window.scale_factor(), 4.));
    }

    #[gpui::test]
    fn input_and_requests_are_converted(cx: &mut TestAppContext) {
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(100.)));
        let mut cx = open(cx, 2., bounds);
        let platform = cx.platform_window();

        let events = Rc::new(RefCell::new(Vec::new()));
        cx.draw(point(px(0.), px(0.)), size(px(200.), px(100.)), {
            let events = events.clone();
            move |_, _| {
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        window.on_mouse_event({
                            let events = events.clone();
                            move |event: &MouseDownEvent, _, _, _| {
                                events.borrow_mut().push(event.position);
                            }
                        });
                        window.on_mouse_event(move |event: &ScrollEvent, _, _, _| {
                            let ScrollDelta::Pixels(delta) = event.delta else {
                                panic!("expected a pixel delta");
                            };
                            events.borrow_mut().extend([event.position, delta]);
                        });
                    },
                )
                .size_full()
            }
        });
        platform.simulate_input(crate::PlatformInput::MouseDown(MouseDownEvent {
            position: point(px(60.), px(30.)),
            button: MouseButton::Left,
            ..Default::default()
        }));
        platform.simulate_input(crate::PlatformInput::Scroll(ScrollEvent {
            position: point(px(80.), px(40.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-24.))),
            ..Default::default()
        }));
        let events = events.borrow();
        assert_eq!(events.first(), Some(&point(px(30.), px(15.))));
        assert!(events.contains(&point(px(40.), px(20.))));
        assert!(events.contains(&point(px(0.), px(-12.))));

        let region = Bounds::new(point(px(1.), px(2.)), size(px(3.), px(4.)));
        cx.update(|window, _| {
            window.show_window_menu(point(px(5.), px(6.)));
            window.set_input_region(Some(&[region]));
            window.resize(size(px(300.), px(150.)));
        });
        cx.run_until_parked();
        assert_eq!(
            platform.window_menu_position(),
            Some(point(px(10.), px(12.)))
        );
        assert_eq!(
            platform.input_region(),
            Some(vec![region.map(|value| value * 2.)])
        );
        assert_eq!(platform.bounds().size, size(px(600.), px(300.)));
        cx.update(|window, _| {
            assert_eq!(window.viewport_size(), size(px(300.), px(150.)));
        });
    }
}
