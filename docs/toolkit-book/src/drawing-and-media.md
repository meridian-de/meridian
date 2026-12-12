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

## GPU level meters with `levels`

For audio level meters and spectrum bars that animate at display refresh rate, create a `LevelsHandle` once (`LevelsHandle::new(bar_count)`) and embed `levels(&handle)` in your view tree. Calling `handle.set(&heights)` clamps each bar to `0.0..=1.0`, steps peak markers, and wakes the surface's draw pass directly without rebuilding `App::body`. Updates coalesce into a single canvas scene edit per frame callback on both the compositor canvas protocol and client-side Vulkan (`own-drawing`):

```rust,no_run
use meridian_toolkit::{LevelsHandle, View, levels, paint, prelude::*};

fn meter_view(handle: &LevelsHandle) -> View<()> {
    levels(handle)
        .spacing(3.0)
        .radius(2.0)
        .color(paint::ACCENT)
        .peak_markers(true)
        .min_size(180.0, 36.0)
        .into()
}
```

Use `.track_color(...)` or `.no_track()` to style the silent bar background, `.peak_color(...)` for peak-hold caps, and `.min_bar_height(...)` to keep silent bars visible as a baseline.

## Optional audio, camera, and video features

Five optional Cargo features layer media pipelines onto `FrameSink` and `Subscription`:

| Feature | Implies | Purpose |
| --- | --- | --- |
| `audio` | - | PipeWire call/capture sessions (`audio::list_devices`, `start_call`, `start_capture`) and Opus codecs |
| `video` | `audio` | `camera::*` portal/PipeWire capture, `video::VideoPlayer`, poster extraction, subtitle overlays, MPRIS2, sleep inhibition, and live codecs |
| `streaming` | `video` | HTTP(S) range MP4/MKV and unencrypted HLS (`.m3u8`) playback, remote subtitle fetching, mirror failover, and quality switching (stays strictly `MIT OR Apache-2.0`) |
| `symphonia` | - | Opt-in software audio decoding for MP3, FLAC, ALAC, Vorbis, PCM, and additional container codecs (`MPL-2.0` dependency) |

## Video playback, streaming, subtitles, and desktop integration

`video::VideoPlayer` decodes local MP4, MKV, and `WebM` files (`VideoPlayer::open_async`) and, with the `streaming` feature enabled, remote HTTP(S) range streams and unencrypted HLS playlists (`VideoPlayer::open_url`). Pass `StreamOptions` to set `Referer`, `User-Agent`, or custom HTTP headers, list fallback mirror URLs, seek to a saved resume position (`start_at`), or supply explicit quality streams (`QualityOption`):

```rust,no_run
# #[cfg(feature = "streaming")]
# async fn open(sink: meridian_toolkit::FrameSink) -> Result<meridian_toolkit::video::VideoPlayer, meridian_toolkit::video::VideoError> {
use std::time::Duration;
use meridian_toolkit::video::{QualityOption, StreamOptions, VideoPlayer};

let options = StreamOptions::new()
    .user_agent("MyPlayer/1.0")
    .referer("https://media.example/watch")
    .mirrors(["https://mirror.example/video.mp4"])
    .start_at(Duration::from_secs(42))
    .qualities(
        [
            QualityOption::new("720p", "https://cdn.example/720p.mp4").resolution(1280, 720),
            QualityOption::new("1080p", "https://cdn.example/1080p.mp4").resolution(1920, 1080),
        ],
        0,
    );
VideoPlayer::open_url("https://cdn.example/720p.mp4", options, sink).await
# }
```

Both local and streamed playback share the same controls and API:

- `video_player(&player, map)` combines `player.surface()`, timed subtitle cues (`player.subtitle_overlay()`), responsive floating controls (`player.controls(map)`), and non-conflicting shortcuts (`Space` play/pause, `m` mute, `Left`/`Right` seek by 5 s, `Up`/`Down` volume by 5%).
- Volume (`set_volume(0.0..=1.0)`) is independent of mute (`set_muted`). Playback speed (`set_rate`) clamps to `PLAYBACK_RATES` (`0.5x` through `2.0x`).
- Audio track, subtitle track, and quality popovers appear in the controls bar only when selectable options exist. Add in-memory `WebVTT` or `SubRip` subtitles with `add_subtitles`, or fetch remote subtitle URLs under `streaming` with `add_subtitle_url`.
- Switching quality (`select_quality`) works for both adaptive HLS variants and app-supplied `QualityOption` URLs, preserving playback position, play/pause state, volume, rate, and loaded subtitle tracks.
- Sleep and idle inhibition runs automatically while playback is active via `org.freedesktop.portal.Inhibit`, falling back to `org.freedesktop.ScreenSaver`, and releases on pause, stop, end of stream, or drop.
- Opt into session media controls (`org.mpris.MediaPlayer2` and `org.mpris.MediaPlayer2.Player`) with `player.enable_mpris(MprisIdentity::new("Player", "org.example.Player"))` and update track details with `player.set_metadata(VideoMetadata::new().title(...).artist(...))`. Both MPRIS and sleep inhibition degrade quietly when no session bus is reachable.
