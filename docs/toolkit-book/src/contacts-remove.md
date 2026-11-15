# Removing, with a way back

A contact's page gets a Remove button. Pressing it removes the contact at
once, without a question first, and a toast along the bottom of the window
says so, with Undo to bring the contact back. After five seconds the toast
goes, and so does the way back.

Asking "Remove this contact?" before every removal would slow down each one
to guard against the rare mistake. A way back guards against the mistake
without slowing anyone down. A question is for what cannot be taken back,
as the [guidelines](../hig/dialogs.html) put it.

<img src="images/removed-light.png" alt="Ana Lima removed: the list without her, and a toast saying Ana Lima was removed with Undo, in the light style" width="49%">
<img src="images/removed-dark.png" alt="The same in the dark style" width="49%">

The program is `crates/meridian-toolkit-book/src/bin/contacts-5.rs`:

```sh
cargo run -p meridian-toolkit-book --bin contacts-5
```

## State

The state gains three fields: `removed`, the contact last removed, kept until
the way back is gone; `undo_timer`, which ends it; and `sender`, kept from
`new` this time, since a timer is made from it. The messages gain `Remove`,
`Undo` and `Forget`.

## Removing and bringing back

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-5.rs:remove}}
```

- `remove` takes the open contact out of the list and keeps them in
  `removed`. `sender.after` makes a `Timer` that tells `Forget` once the time
  is up.
- A `Timer` runs for as long as it is kept. Dropping it stops it, which is
  why `undo` and `Forget` set `undo_timer` to `None`, and why a second removal
  before the first is forgotten simply replaces the timer.
- `undo` puts the contact back and sorts the list again, as saving does,
  since contacts may have been added since. Their page opens again.

`Forget` drops what was kept:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-5.rs:update}}
```

## The toast

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-5.rs:toast}}
```

`toast` takes its text and the message its close button tells; `action`
adds a button with the message it tells. `over` stands it over the whole window, above the
list and the page. The Remove button itself is on the contact's page,
filled in the destructive red because it loses something, though only for
five seconds:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-5.rs:details}}
```

## Next

Everything the address book holds is lost when it closes. The last chapter
keeps the contacts in a file.
