gpui: Look up a window's controls from a test tool or script with
`Window::inspect_accessibility`. It draws one frame with accessibility active,
without assistive technology, and returns the tree with node bounds and the
boxes of painted text. `Window::debug_a11y_tree_json` now also includes node
bounds and the disabled state.
