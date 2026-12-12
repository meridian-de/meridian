# Files, clipboard, and desktop services

Toolkit apps talk to the desktop session through async helpers and `Sender` commands, so D-Bus calls and disk I/O never stall the main loop.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-services.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-services
```

## Opening and saving files

`meridian_toolkit::files` opens the desktop file chooser over the app's active window. Build an owned `Asked` or `Saving` request, then await `files::open` or `files::save` inside `sender.spawn`.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:files}}
```

Both functions return `Result<_, PortalError>`. An empty `Vec` from `files::open` or `None` from `files::save` means the person closed the chooser without picking a path.

## Clipboard

`Sender` reads and writes the session clipboard directly without holding a `Display` reference.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:clipboard}}
```

- `Sender::copy_text` copies plain UTF-8 text.
- `Sender::copy_files` copies file URIs and takes a `cut` flag indicating whether the files are marked for moving.
- `Sender::read_clipboard_text`, `read_clipboard_image`, and `read_clipboard_files` deliver `Option<_>` to the callback once the current clipboard owner replies.

## Desktop notifications

`notifications::Notifier` picks `org.freedesktop.portal.Notification` inside a sandbox and `org.freedesktop.Notifications` otherwise. Reuse the same string id on `Notification::new` to replace an existing notification in place, or call `Notifier::withdraw` to remove it.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:notifications}}
```

Subscribe to `notifier.actions()` in `App::subscriptions` to receive `NotificationAction` events when the person clicks the notification body, presses a button, or submits an inline reply. Pass `action.activation_token` to `sender.activate(token)` so the compositor brings the window forward.

## Secrets

`secrets::SecretStore` stores app-scoped secrets in the desktop keyring. Inside a sandbox, `retrieve_app_secret` fetches a per-app master secret over `org.freedesktop.portal.Secret`; outside a sandbox, `store`, `lookup`, and `delete` also manage named keys on `org.freedesktop.secrets`.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:secrets}}
```

Returned buffers live in `SecretBytes`, which wipes its memory on drop and prints `<redacted, N bytes>` in `Debug` output.

## App settings

Define a typed settings group deriving `Serialize`, `Deserialize`, and `Keys`, then implement `Group` with its file stem.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:settings_group}}
```

`Settings::change` queues writes onto a background writer thread in order and logs failures. When the UI needs confirmation or error reporting, await `Settings::try_change`, which returns `Result<G, SettingsError>`.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:settings_write}}
```

Follow external edits and notification actions together in `App::subscriptions`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:subscriptions}}
```

## Launching URIs and files

For fire-and-forget launches that show a toast if nothing handles the URI, call `sender.open(uri)`, `sender.open_in(app_id, uri)`, or `sender.open_file(path)`. To inspect `LaunchError` (`LaunchError::NoApp` or `LaunchError::Failed`), start with `Program::run_on` and await `display.open_uri(uri)`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-services.rs:launch}}
```

## Appearance on another compositor

Toolkit apps read light/dark style and accent color through the Settings portal (`org.freedesktop.appearance`). Inside a Meridian session, the portal also exposes `org.meridian.appearance`, `org.meridian.glass`, `org.meridian.motion`, and `org.meridian.surfaces`.

When an app runs under another compositor whose portal does not serve `org.meridian.appearance`, it keeps the portal's color scheme and accent color while using standalone corner defaults: `corners = "default"` (15 px window corners) and `simple-corners = true` (circular arcs). It does not read Meridian's `appearance.toml`, so dual-session machines keep independent corner settings. Users can override standalone corners by creating `$XDG_CONFIG_HOME/meridian/standalone-appearance.toml` (or `~/.config/meridian/standalone-appearance.toml`):

```toml
# ~/.config/meridian/standalone-appearance.toml
corners = "large"
simple-corners = false
```

The toolkit watches the file for changes and falls back to the standalone defaults with a warning if the file cannot be parsed.
