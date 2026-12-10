# meridian-picture

Decodes raster, SVG, HEIC, and AVIF images out of process by delegating untrusted bytes to the `meridian-picture-loader` helper binary.

## Runtime requirement

Install `meridian-picture-loader` on `PATH`, beside the calling executable, in `LIBEXECDIR`, or point `MERIDIAN_PICTURE_LOADER` at it directly.

Part of the [Meridian](https://github.com/meridian-de/meridian) workspace.

## License

Dual-licensed under either the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
