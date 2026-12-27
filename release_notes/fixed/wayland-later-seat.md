gpui_platform_linux: Wayland apps keep their keyboard, pointer and clipboard
when the compositor adds another seat, such as one for a virtual input device.
A new seat takes over only after the first one is removed.
