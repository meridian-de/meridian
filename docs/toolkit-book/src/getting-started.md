# Getting started

## What you need

- Rust 1.92 or newer, with Cargo.
- The development files of GLib, fontconfig, Little CMS 2 and libseccomp.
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
glib = "0.22"
meridian-toolkit = { git = "https://github.com/sachesi/meridian" }
```

`glib` is there for the main loop the toolkit runs on, and for the exit code
an app's `main` returns.

## An app id

Every app has an id, a reversed domain name such as `com.example.Counter`.
The session knows the app by it: it names the app's desktop entry and its
icon, and a second start of the app hands what it was started
with to the one already running, instead of opening another copy. The
programs in this book use ids under `com.example`; an app of your own takes
one under a domain you hold, or under `io.github.` and your account's name.
