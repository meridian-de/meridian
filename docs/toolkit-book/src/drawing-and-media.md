# Drawing, motion, and live frames

Most apps build interfaces from standard widgets, theme paints, vector paths, and compositor-driven springs. When an app streams video, camera frames, or GPU textures, `FrameSink` updates pixels in place without rebuilding the view tree.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-drawing.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-drawing
```

## Semantic paints and vector paths

Use constants from `meridian_toolkit::paint` (`paint::CARD`, `paint::CARD_RIM`, `paint::ACCENT`, `paint::ACCENT_SOFT`, `paint::SUCCESS`, `paint::WARNING`, `paint::ERROR`) so custom shapes follow light and dark themes and accent changes automatically. For custom logic, `Paint::styled(|style| ...)` resolves against the active surface style.

`path` draws normalized `0.0..=1.0` coordinates stretched across the widget's bounds; `pixel_path` draws in logical pixels from the widget's top-left corner. Both accept `Segment::{Move, Line, Quad, Cubic, Close}` with `Trace::Fill` or `Trace::Line`, and expose `.fill_rule(...)`, `.cap(...)`, `.join(...)`, `.miter_limit(...)`, and `.dashes(...)` from `meridian_toolkit::canvas`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-drawing.rs:paint_and_paths}}
```

## Springs and transitions

`WidgetMotion` animates layout, color, and visibility changes on the compositor's spring solver using `Spring::QUICK`, `Spring::SWIFT`, or `Spring::SMOOTH` (automatically respecting reduced-motion preferences):

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-drawing.rs:motion}}
```

- `.animate(spring)` glides size, position, and opacity changes.
- `.color_transition(spring)` smoothly blends background and hover fill changes.
- `.fade_transition(spring)` and `.collapse_transition()` animate keyed views entering and leaving a container.
- `.press_scale()` gives tiles and icon buttons subtle press feedback.

## Live frames with `FrameSink`

Create a `FrameSink` once with `sender.frame_sink()`, obtain a `Send + Clone` `FramePusher` via `sink.pusher()`, and embed the sink in your view tree with `frame_sink`, `frame_sink_contain`, or `frame_sink_exact`. Pushing a new frame updates the surface directly without triggering `App::body`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-drawing.rs:frame_sink}}
```

Give the `frame_sink*` view an explicit `.min_size(...)` or `.expand()` so it does not collapse to `0 x 0` before the first frame arrives.

For zero-copy GPU producers, `FramePusher::push_dmabuf` and `push_dmabuf_slot` present `OwnedDmabuf` buffers with optional acquire sync files. When `own-drawing` is active, `Display::shared_vulkan` exposes `meridian_toolkit::vulkan::SharedVulkan` (alongside `vulkan::{Device, Format, vk}`), and `unsafe fn FrameSink::import_shared_texture` imports an existing `vk::Image` and `vk::ImageView` created on that same Vulkan device.

## Optional audio, camera, and video features

Three optional Cargo features layer media pipelines onto `FrameSink` and `Subscription`:

- `audio` enables `meridian_toolkit::audio` (PipeWire capture/call sessions and Opus codecs): `audio::list_devices`, `audio::start_call`, `audio::start_capture`, `OpusEncoder`, and `OpusDecoder`.
- `video` enables `audio` plus `meridian_toolkit::camera` and `meridian_toolkit::video`.
- `camera` provides `camera::list`, `camera::list_on_fd`, `camera::open`, `camera::push_frame`, `camera::encode_frame`, and `camera::pixels_to_argb8888` / `camera::pixels_to_argb8888_with_color` (switching between the Camera portal in sandboxes and direct PipeWire access outside).
- `video` provides `video::VideoPlayer` (`VideoPlayer::open_async`, `play`, `pause`, `stop`, `seek`, `updates() -> Subscription<VideoState>`, `surface()`, `controls(...)`) plus `video::extract_poster` and `video::extract_poster_png`.
