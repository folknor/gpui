gpui: Add `Window::set_zoom`, `Window::zoom` and `WindowOptions::zoom` to scale a
window's content without resizing the window. `Window::scale_factor` includes
the zoom, so text and other content are drawn at full resolution.
