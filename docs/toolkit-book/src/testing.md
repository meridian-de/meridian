# Testing

An app's tests run its update, its body and its views together, with no
compositor and no GPU: the toolkit's driver describes the app, lays it out
and reads it the way assistive technologies read it, and presses and types
the way they act on it. A test finds a button by its name, a field by its
row's title, a contact by the text it shows, so a button wired to the wrong
message fails the test, and a test keeps working when the layout changes.

Enable the `testing` feature in `[dev-dependencies]` to pull in
`meridian_toolkit::testing`:

```toml
[dev-dependencies]
meridian-toolkit = { version = "0.1", features = ["testing"] }
```

The address book's tests are at the end of `contacts-7.rs`:

```sh
cargo test -p meridian-toolkit-book --bin contacts-7
```

## The tests

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:tests}}
```

- `AppDriver::new` runs the app as `Program::run` would, in a main window
  800 by 600, given what tells it messages. `AppDriver::with_size` opens at a
  given width and height instead (for example, to start narrow). Both settle
  before returning: every message told so far has been taken in and the body
  described again.
- The address book takes the folder of its file and its preferences as
  arguments, so a test runs it on a folder of its own, made by `tempfile`
  and taken away after.
- `press` presses the one view called by that name that can be pressed:
  New Contact is the button with a plus on it, whose name is its tooltip, and
  `press("Window Menu")` followed by `press("Show Numbers")` exercises the
  main menu directly. `type_into` gives a field its text, as typing it would.
  Each settles before it returns.
- `shows` tells whether any view shows the text, `texts` lists all visible
  labels in order, `value_of` reads a field's or row's value, and `with` reads
  the app's state directly for what the window does not show.
- `send` delivers a message directly to `update` and settles, useful when a
  test exercises a message that has no visible control.
- Reading and writing the file run on threads, and the file is watched on
  the loop. `run_until` turns the loop until what the test waits for is
  true, for up to five seconds, so the test waits for what it needs and no
  longer.

When two views share a name, `press` and `type_into` panic and list the
matching views with their roles, values, and disabled state. Tell them apart
with `press_as(role, name)`, by position with `press_nth(name, index)` or
`type_into_nth(name, index, text)`, or by widget key with `press_key(key)` or
`type_into_key(key, text)`.

## More the driver can test

Beyond pressing buttons and typing into fields, `AppDriver` drives the rest
of an app's window headlessly:

- Layout and scrolling: `resize(width, height)` resizes the window (for
  example to check narrow vs wide layouts), `set_window_state(state)` updates
  compositor flags, and `scroll(by)` or `scroll_in(name, by)` scrolls views.
- Focus and keyboard shortcuts: `focus(name)` moves keyboard focus, `focused()`
  reports which view holds it, and `shortcut(accelerator)` dispatches a window
  shortcut such as `"<Control>n"`.
- Sliders, spin buttons, and context menus: `set_value(name, value)`,
  `increment(name)`, `decrement(name)`, and `numeric_value_of(name)` drive
  range controls, while `open_context_menu(name)` opens a view's context menu
  so its items can be pressed.
- Drops, clipboard, links, and window lifecycle: `drop_files(name, uris)` and
  `drop_text(name, text, within)` test drop targets directly (panicking if no
  target handles or accepts the drop); `clipboard_text` and
  `set_clipboard_{text, image, files}` inspect and seed the test clipboard;
  `opened`, `opened_in`, and `open_nothing` verify external link and file
  launches; and `fullscreen_asked`, `quit_requested`, `window_count`,
  `window_title`, and `closed` check window state.

## What the driver does not do

It draws nothing: there are no pictures to compare, and text is measured
without being rasterized. It does not simulate pointer-driven drag initiation
or real compositor window management; the toolkit's own integration tests run
against a headless compositor for those. Most of what an app's tests check,
including clicks, typing, shortcuts, menus, scrolling, drops, files, and
preferences, needs neither a GPU nor a compositor.

## Where the address book is now

Ten chapters have made a whole app: a list in sections that fits a phone and
a desktop, pages that open beside it or over it, a form kept as a part, a
search, a way back from a removal, a file kept and followed, a preference,
and tests. Nearly all of the program is about contacts. The window's layout
at each width, its buttons and menus, focus, the keyboard and the drawing
are the toolkit's. The chapters that follow cover dialogs, desktop services,
multiple windows, tables and trees, custom drawing and media, and desktop
surfaces with `surface::Component`.
