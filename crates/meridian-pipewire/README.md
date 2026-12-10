# meridian-pipewire

Shared PipeWire card metadata model, SPA pod helpers, camera frame capture, and `F32LE` audio stream utilities.

## Build prerequisites

Building this crate requires native `libpipewire-0.3` and `libspa-0.2` development headers visible to `pkg-config`, plus `clang`/`libclang` for `bindgen`. Because those headers are absent from the default `docs.rs` Linux container, generate API documentation locally with `cargo doc -p meridian-pipewire --no-deps --open`.

Part of the [Meridian](https://github.com/meridian-de/meridian) workspace.

## License

Dual-licensed under either the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
