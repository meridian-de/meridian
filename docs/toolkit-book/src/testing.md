# Testing

An app's tests run its update, its body and its views together, with no
compositor and no GPU: the toolkit's driver describes the app, lays it out
and reads it the way assistive technologies read it, and presses and types
the way they act on it. A test finds a button by its name, a field by its
row's title, a contact by the text it shows, so a button wired to the wrong
message fails the test, and a test keeps working when the layout changes.

The address book's tests are at the end of `contacts-7.rs`:

```sh
cargo test -p meridian-toolkit-book --bin contacts-7
```

## The tests

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:tests}}
```

- `AppDriver::new` runs the app as `Program::run` would, in a main window
  800 by 600, given what tells it messages. It settles before it returns:
  every message told so far has been taken in and the body described again.
- The address book takes the folder of its file and its preferences as
  arguments, so a test runs it on a folder of its own, made by `tempfile`
  and taken away after.
- `press` presses the one view called by that name that can be pressed:
  New Contact is the button with a plus on it, whose name is its tooltip.
  `type_into` gives a field its text, as typing it would. Each settles
  before it returns.
- `shows` tells whether any view shows the text. `with` reads the app's
  state, for what the window does not show.
- Reading and writing the file run on threads, and the file is watched on
  the loop. `run_until` turns the loop until what the test waits for is
  true, for up to five seconds, so the test waits for what it needs and no
  longer.

A name shared by two views, as a button and a row called the same, makes
`press` fail and say so; `press_as` names the role as well.

## What the driver does not do

It draws nothing: there are no pictures to compare, and text is measured but
never rasterized. It does not route keys or the pointer, so a test of
keyboard navigation or of a drag needs a real session; the toolkit's own
tests run against a headless compositor for that. Most of what an app's
tests check, what pressing and typing do and what the window then shows,
needs neither.

## Where the address book is now

Ten chapters have made a whole app: a list in sections that fits a phone and
a desktop, pages that open beside it or over it, a form kept as a part, a
search, a way back from a removal, a file kept and followed, a preference,
and tests. Nearly all of the program is about contacts. The window's layout
at each width, its buttons and menus, focus, the keyboard and the drawing
are the toolkit's.
