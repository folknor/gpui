gpui: Take a picture of a window in a production build with
`Window::readback`. The `FrameReadback` it returns waits for the GPU, so it can
run off the main thread. It supports X11 and Wayland; other platforms return an
error. Backends can implement `PlatformWindow::readback`.
