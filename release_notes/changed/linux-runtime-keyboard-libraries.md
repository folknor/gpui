gpui_platform_linux: Load libxcb, libxkbcommon and libxkbcommon-x11 when an app
connects to a display instead of linking them. Building no longer needs their
development packages, and a missing library is reported by name. Declare the
libraries as dependencies of your app's package yourself, since packaging tools
no longer find them in the binary.
