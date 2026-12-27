gpui_platform_linux: Messages from libwayland and the Wayland client library,
such as protocol errors, now go to stderr instead of the `log` crate. Building
the `wayland` feature no longer compiles C code.
