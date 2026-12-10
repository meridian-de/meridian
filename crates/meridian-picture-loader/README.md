# meridian-picture-loader

Sandboxed single-image decoder helper executed by `meridian-picture`. It closes inherited descriptors, installs a `seccomp` system-call filter, applies Landlock as defense in depth, and communicates only over its assigned pipes.

## Platform support

Linux with `seccomp` system-call filtering is required (`x86_64`, `aarch64`, and `riscv64`). The binary refuses to decode on architectures where the `seccomp` filter is unavailable.

Part of the [Meridian](https://github.com/meridian-de/meridian) workspace.

## License

Dual-licensed under either the [MIT license](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option.
