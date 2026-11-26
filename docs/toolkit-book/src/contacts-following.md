# Following the file

The contacts file is plain text, and other programs can change it: a person
editing it, a script, a sync tool, the address book open in another session.
The address book reads it again each time it is written.

## Subscriptions

Work that keeps running for as long as the app is in some state is a
**subscription**: a clock while a call lasts, a file watched, a stream of
signals from a service. `subscriptions(&self, cx: &Context)` receives the
window's `Context` (including `cx.suspended()`), so polling subscriptions
can pause cleanly while the window is hidden or suspended. The app lists
the ones it wants for the state it is in, and after each update the toolkit
starts those new to the list, keeps running those still on it and stops
those gone from it:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:subscriptions}}
```

- `subscription::files` watches the paths it is given and tells which of
  them changed each time some did. `map` makes that the address book's
  message, `Changed`; the paths do not matter here, there being one.
- The file is followed only once it has been read. Before that there is
  nothing to compare it with, and a write the address book makes waits for
  the first read anyway.
- The first subscription follows the preferences, which the chapter after
  this one is about.

A subscription is told from the others by what it is made of: the file's
path, and the function that starts it. While `self.read` stays true, each
new list holds the same subscription, and the toolkit keeps the watch it
started running. A list made with another path would be another
subscription, and the old watch would stop as the new one starts. Nothing in
the state holds the watch, so no update can forget to start or stop it.

The closure given to `map` captures nothing, and the toolkit makes sure of
it: what a subscription depends on is in what it is made of, never hidden in
a closure where the toolkit cannot see it change.

## Reading again

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-7.rs:changed}}
```

A change is read the way the file was read at the start, on a thread, and
told as `Read`. While the address book is writing the file itself, or still
reading it, the change is its own or will be read anyway, so it is let go.

Work that runs once and ends, as reading or writing the file does, stays on
the `Sender`: `spawn_blocking` for work that blocks, `spawn` for a future,
`after` for a message told later.

## Next

The next chapter keeps a preference: whether the list shows each contact's
number.
