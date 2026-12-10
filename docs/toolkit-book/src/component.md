# Desktop surfaces with Component

Regular apps implement `App`, which manages window chrome, sidebars, toasts, About, and Shortcuts dialogs automatically. Desktop panels, dock overlays, lock screens, and custom-framed utilities step down to `meridian_toolkit::surface::Component`, which describes every Wayland surface explicitly.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-component.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-component
```

## Stay on `App` when you can

Stay on `App` whenever your program shows standard application windows (including multiple windows via `App::windows` or background apps with `Program::keeps_running` and `meridian_toolkit::tray`). Move to `surface::Component` only when you need:

- `wlr-layer-shell` overlays, bars, or panels via `surface::layer`.
- `ext-session-lock-v1` lock screens via `surface::lock_surface`.
- Off-screen surface snapshots via `surface::copy`.
- Custom chrome or glass shell materials via `surface::WidgetMaterial` (application windows are flat and opaque).

## Building surfaces with `Component`

`Component::view` returns a `Vec<Surface<Self::Message>>`. Each surface carries a stable hashable key; describing a surface opens it, and omitting it closes it cleanly (after any `.fading(...)` exit animation finishes).

Configure surfaces with the `LayerOptions::new()` and `WindowOptions::new()` fluent builders from `meridian_toolkit::surface`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-component.rs:component}}
```

- `surface::layer` anchors a surface to screen edges with `Anchor`, places it on a `Layer` (`Background`, `Bottom`, `Top`, `Overlay`), reserves space with `.exclusive_zone(...)`, and configures focus with `KeyboardInteractivity`.
- `surface::window` creates an `xdg_toplevel` without `App`'s automatic toolbar, menus, or dialogs. Attach `.on_close(...)` to clear the window from your state when the compositor requests a close.
- `surface::lock_surface(&lock, output_name, root)` attaches a lock-screen view to a `surface::SessionLock` acquired from `Display::lock`.
- `surface::WidgetMaterial::part(Tier::Bar)` applies shell tier materials (and glass blur where enabled) to non-window desktop surfaces.

## Running a component

Start a `Component` through `Program::run_component` so it still gets single-instance D-Bus activation, argument forwarding, and clean loop shutdown when its last surface closes:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-component.rs:main}}
```

If a component starts with no surfaces visible and stays resident waiting for signals or D-Bus actions, call `.keeps_running()` on `Program`.
