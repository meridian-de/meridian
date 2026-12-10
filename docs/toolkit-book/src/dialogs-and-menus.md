# Dialogs, menus, and banners

Part I used a toast for reversible actions. When an action cannot be undone, needs structured input, or blocks the window while work finishes, the toolkit provides modal sheets, context menus, and inline banners.

The complete program for this chapter is `crates/meridian-toolkit-book/src/bin/guide-dialogs.rs`:

```sh
cargo run -p meridian-toolkit-book --bin guide-dialogs
```

## Alerts, forms, and busy sheets

An app keeps its active modal in state and attaches the rendered sheet to its page with `Page::dialog`. Each dialog brings a backdrop scrim, Escape handling, and narrow-window bottom-sheet adaptation automatically.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-dialogs.rs:dialogs}}
```

- `alert` asks a focused question. Use `Answer::Plain` for canceling, `Answer::Suggested` for the primary choice, and `Answer::Destructive` for actions that lose data. Pressing Escape triggers the first plain answer unless overridden with `Alert::escape`.
- `form_dialog` wraps form rows with Cancel and Confirm buttons. Passing `Option<Message>` to `confirm` disables the confirm button automatically while input is invalid. `EntryRow::subtitle` adds context below a field, and `ComboRow`, `SearchComboRow`, `SpinRow`, and `TextArea` also provide `.error(...)` for inline validation feedback.
- `busy_dialog` shows a spinner and status text that stays open until the task ends. Clicking the scrim does not dismiss it; add `.cancel(...)` only when the operation can stop safely.

## Settings dialogs

Apps with more than a few preferences can show a tabbed `SettingsDialog` with `settings_dialog`. Tab switching works without state in your app unless you attach `.shown(...)`, and `.search(...)` filters across every section's title, description, and row labels.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-dialogs.rs:settings}}
```

Because `SettingsDialog` implements `Widget`, you can attach `.key(...)` or `.whole_window()` directly on it.

## Menus and context menus

`menu` builds a menu card from sections of `MenuItem` values. Attach a menu to any widget with `.context_menu(...)`, which opens on secondary click, touch long-press, or `Shift+F10` / `Menu` while focused. The closure runs only when the menu opens, keeping `body` cheap.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-dialogs.rs:menus}}
```

- `MenuItem::shortcut` renders a dimmed accelerator hint at the trailing end of the item (such as `"<Control>r"`). Wire the actual shortcut on `Body::shortcut` or `Body::shortcut_in`.
- `MenuItem::map` translates a reusable sub-component's menu items into the parent's message type, including any nested submenus and icon strips.

## Banners

A banner stays pinned above page content with `Page::pinned` while a condition holds, such as an offline state or a sync warning.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/guide-dialogs.rs:banner}}
```

The default tone uses the accent color; call `.success()`, `.warning()`, or `.error()` to pick a status tint. Add `.action(...)` for one recovery button and `.on_dismiss(...)` for a close button when the banner is optional.
