# meridian-video

GPU pixel-format conversion and video encode/decode helpers using Vulkan Video, V4L2, and optional software codecs loaded dynamically at runtime, behind the default `video` feature. The MP4, Matroska, and NAL parsers build without it. Optional audio playback and decoding live behind the `audio` feature (which adds PipeWire and Opus dependencies). The opt-in `symphonia` feature adds pure-Rust AAC-LC, MP3, FLAC, ALAC, and PCM decoding and `audio::symphonia::AudioFile` for whole audio files and streams; it pulls in `symphonia`, licensed MPL-2.0, so builds that leave it off keep a permissive dependency graph. The `streaming` feature adds `stream::http::HttpReader`, a seekable HTTP(S) reader that fills a bounded cache ahead of playback with `Range` requests, mirror failover, and sequential reading for servers without ranges, and `stream::hls::HlsStream`, which plays unencrypted VOD HLS playlists of MPEG-TS or fragmented MP4 segments with seeking and variant switching. The `subtitles` module parses WebVTT and SubRip cues into plain text and finds the cues showing at a position; with `streaming` it also fetches subtitle files.

## Runtime-loaded shared libraries

Software codec paths are never linked at compile time; each library is probed at runtime through `libloading` and skipped when absent:

| Shared library SONAMEs | Role | Upstream license and patent notes |
| --- | --- | --- |
| `libopenh264.so.8` | CPU H.264 encode and decode fallback | BSD-2-Clause; H.264 is subject to third-party patents, and binary patent grants apply only to distributor-signed builds |
| `libavcodec.so.63` through `libavcodec.so.58` | CPU H.264 high-profile and B-frame decoding; with `audio`, HE-AAC when `libfdk-aac` is missing, AC-3, E-AC-3, and codecs the build has no pure-Rust decoder for | LGPL-2.1-or-later or GPL-2.0-or-later depending on the installed system build; H.264 is subject to third-party patents |
| `libfdk-aac.so.2` (`audio` feature) | AAC decoding (AAC-LC goes to `symphonia` when that feature is on) | Non-free FDK AAC license; AAC is subject to third-party patents |
| `libde265.so.0` | CPU H.265/HEVC decoding | LGPL-3.0-or-later; HEVC is subject to third-party patents |
| `libdav1d.so.7`, `libdav1d.so.6` | CPU AV1 decoding | BSD-2-Clause with AOMedia Patent License 1.0 |
| `libvpx.so.12` through `libvpx.so.7` | CPU VP8 and VP9 encode and decode | BSD-3-Clause |

Part of the [Meridian](https://github.com/meridian-de/meridian) workspace.

## License

Dual-licensed under either the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
