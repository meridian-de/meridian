# meridian-toolkit

Wayland GUI toolkit where apps describe views over their state and render through GPU canvases. On Meridian, the compositor renders, animates, and composites windows alongside the desktop. Sandboxed apps and apps running on other Wayland compositors render client-side with the same Vulkan canvas renderer (`own-drawing`, enabled by default).

## Quick start

Add the crate to `Cargo.toml` (plus `features = ["testing"]` in `[dev-dependencies]` for headless tests):

```toml
[dependencies]
meridian-toolkit = "0.1"

[dev-dependencies]
meridian-toolkit = { version = "0.1", features = ["testing"] }
```

A minimal windowed app implements `App` and launches with `Program::run`:

```rust
use meridian_toolkit::prelude::*;

#[derive(Clone)]
enum Message {
    Add,
}

#[derive(Default)]
struct Counter {
    count: u32,
}

impl App for Counter {
    type Message = Message;

    fn update(&mut self, message: Message) {
        match message {
            Message::Add => self.count += 1,
        }
    }

    fn body(&self, _: &Context) -> Body<Message> {
        let content = col![
            label(self.count.to_string()).font(Font::TITLE),
            button("Add One").suggested().on_press(Message::Add),
        ]
        .spacing(24)
        .align(Align::Center, Align::Center);
        Body::page(Page::new(content))
    }
}

fn main() -> std::process::ExitCode {
    Program::new("com.example.Counter")
        .name("Counter")
        .size(360, 320)
        .run(|_| Counter::default())
}
```

`prelude::*` exports the `column()` function and the `col![]` macro (omitting `column!` so glob imports do not collide with `std::column!`).

## Prerequisites

Building and running an app requires:

- Rust 1.92 or newer.
- Development headers for `fontconfig`.
- A Wayland session.
- A Vulkan 1.3 driver (ICD) when `own-drawing` renders client-side.
- The `meridian-picture-loader` helper binary on `PATH`, in `/usr/libexec`, or pointed to by `MERIDIAN_PICTURE_LOADER` whenever the app loads images via `picture`, `picture_bytes`, or `thumbnail` (installable via `cargo install meridian-picture-loader`).
- For opt-in `audio` and `video` features: `libpipewire-0.3`, `libclang`, and `libopus` development libraries at build time. Video and audio codecs (`libopenh264.so`, `libvpx.so`, `libde265.so`, `libdav1d.so`, `libavcodec.so`, `libfdk-aac.so.2`) load dynamically at runtime when installed; no C++ compiler is needed.

## Cargo features

| Feature | Default | Purpose |
| --- | --- | --- |
| `own-drawing` | Yes | Client-side Vulkan canvas renderer for sandboxed apps and other Wayland compositors (`vulkan::*`) |
| `audio` | No | PipeWire `Communication`-role call audio, acoustic echo cancellation, device enumeration, and Opus codecs (`audio::*`) |
| `video` | No | Implies `audio`; adds `VideoPlayer` (with subtitles, MPRIS2, and sleep inhibition), poster extraction, camera portal/PipeWire capture, and realtime video codecs (`video::*`, `camera::*`) |
| `streaming` | No | Implies `video`; adds HTTP(S) range MP4/MKV and unencrypted HLS playback, remote subtitle fetching, mirror failover, and quality switching without pulling `MPL-2.0` codecs |
| `symphonia` | No | Opt-in software audio decoding for MP3, FLAC, ALAC, Vorbis, and PCM (`MPL-2.0` dependency) |
| `testing` | No | Exposes `testing::{AppDriver, Driver}` for headless unit tests with no compositor or GPU |
| `verify-layout` | No | Enables extra debug layout assertions during development |

Disable default features (`default-features = false`) only for components that run exclusively on Meridian's compositor canvas protocol.

## Examples

Run the standalone default-feature examples from the crate directory or workspace:

- `examples/counter.rs`: minimal `App` with buttons, reset, and keyboard shortcuts (`cargo run -p meridian-toolkit --example counter`).
- `examples/master_detail.rs`: adaptive list-detail layout with search, selection, empty states, and conditional modifiers (`cargo run -p meridian-toolkit --example master_detail`).
- `examples/dialogs_and_files.rs`: alerts, form dialogs, menus, portal file chooser (`files::{Asked, Saving}`), and undo toasts (`cargo run -p meridian-toolkit --example dialogs_and_files`).

## Documentation and localization

- Toolkit Book: `docs/toolkit-book/` (step-by-step tutorial plus topic guides for dialogs, desktop services, multi-window apps, tables, custom drawing, and `surface::Component`).
- Human Interface Guidelines: `docs/hig/`.
- Localization: pair `meridian-toolkit` with `meridian-i18n` (`Catalog` and `tr!`) for Fluent message catalogs and POSIX locale lookup.

## License

Dual-licensed under `MIT OR Apache-2.0`.
