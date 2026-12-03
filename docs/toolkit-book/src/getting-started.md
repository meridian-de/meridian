# Getting started

## What you need

- Rust 1.92 or newer, with Cargo.
- The development files of fontconfig.
  Most distributions name their packages after the library, with `-devel` or
  `-dev` at the end.
- A Wayland session to run the app in. Where the app draws its windows
  itself (sandboxed, or on another compositor), it draws them on the GPU
  through Vulkan, so it needs a Vulkan driver there.

## A new app

The toolkit is not published on crates.io yet. Until it is, an app takes it
from Meridian's repository:

```toml
[package]
name = "counter"
version = "0.1.0"
edition = "2024"

[dependencies]
meridian-toolkit = { git = "https://github.com/sachesi/meridian" }
```

The toolkit brings the main loop it runs on. An app that keeps preferences
or files of its own adds `serde` for its preferences' types, as the address
book does later in the book.

Three Cargo features control optional dependency boundaries:

- `own-drawing` (enabled by default): builds the Vulkan canvas renderer used
  when an app runs sandboxed or on another Wayland compositor. Apps that only
  render through Meridian's compositor canvas protocol can disable default
  features (`default-features = false`).
- `audio` (opt-in): enables low-latency PipeWire call audio, acoustic echo
  cancellation, audio device enumeration (`meridian_toolkit::audio`), and Opus
  encode/decode.
- `video` (opt-in, implies `audio`): enables MP4 and WebM/MKV playback
  (`VideoPlayer`, `video_player`, `extract_poster`, `extract_poster_png`),
  camera portal and PipeWire capture (`meridian_toolkit::camera`), and realtime
  video codecs (`LiveVideoEncoder`, `LiveVideoDecoder`) backed by
  `meridian-video` and PipeWire.

## An app id

Every app has an id, a reversed domain name such as `com.example.Counter`.
The session knows the app by it: it names the app's desktop entry and its
icon, and a second start of the app hands what it was started
with to the one already running, instead of opening another copy. The
programs in this book use ids under `com.example`; an app of your own takes
one under a domain you hold, or under `io.github.` and your account's name.
