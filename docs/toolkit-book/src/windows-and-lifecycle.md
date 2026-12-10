# Multiple windows and lifecycle

Apps that need a secondary inspector, detached viewer, or document window implement `App::windows`. The toolkit manages window chrome, size tracking, and shortcuts for every window in the list.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-windows.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-windows
```

## Secondary windows

Return one `ExtraWindow` per open secondary window from `App::windows(&self)`. Each `ExtraWindow::new` takes a stable hashable key, a title, and a closure that receives that secondary window's own `Context` (with its own width, narrow breakpoint, and scale).

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-windows.rs:extra_window}}
```

By default, an extra window is parented to the main window so auxiliary tool palettes keep their own remembered size. Call `.independent()` on `ExtraWindow` for peer document windows that stand on their own.

## Targeting windows and guarding close

`Sender` provides window-targeted counterparts for toasts, fullscreen toggles, and closing:

- `Sender::toast_on(key, text)` and `Sender::toast_action_on(key, text, label, message)` show a toast on the window matching `key` (or `"main"` for the main window).
- `Sender::fullscreen_window(key, fullscreen)` toggles fullscreen on a specific window.
- `Sender::close_window(key)` closes a secondary window (or the main window when `key` is `"main"`).

Attach `Body::on_close` to intercept close requests from the title bar button, Ctrl+W, Ctrl+Q, or the compositor. The window stays open until your `update` confirms the close with `sender.close()` or removes the extra window from `App::windows()`. Attach `Body::on_window_change` to receive `WindowGeometry` updates whenever a window's logical size, maximized/fullscreen state, or output changes.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-windows.rs:window_controls}}
```

## Keyed subscriptions with `map_with`

When an app runs several identical subscriptions for different items (such as one timer or stream per open tab or channel), calling `Subscription::map` with a capturing closure is rejected at compile time so subscription identity stays deterministic. Use `Subscription::map_with(data, mapper)` to fold the per-item key into the subscription's identity with a non-capturing function or closure:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-windows.rs:subscriptions}}
```

Adding a channel starts only its new subscription; removing one stops only that channel; keeping the same channel id leaves its running stream untouched.

## Sending messages from worker threads

`Sender<M>` is `!Send` because it wakes the single-threaded UI loop directly. When a background thread needs to push progress or completion messages back to your app, call `sender.remote()` once on the main thread to create a `RemoteSender<M>` (`Send + Sync + Clone`):

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-windows.rs:remote}}
```

`RemoteSender::send` queues the message onto the main loop and returns `false` once the app has stopped. For one-shot blocking work, `sender.spawn_blocking` remains the shortest option.
