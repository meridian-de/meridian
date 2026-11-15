# Keeping the contacts in a file

The address book now keeps its contacts in a file, read as it starts and
written after every change, so they are there the next time it opens. The
contacts written into the program are gone: a new address book is empty, and
says so.

Reading and writing a file can take a moment, and the main loop draws the
window, so neither runs on it. Both run on a thread of their own, and tell
the component a message when they are done.

<img src="images/empty-light.png" alt="An empty address book saying No Contacts, Contacts you add show here, in the light style" width="24%">
<img src="images/unreadable-light.png" alt="A banner saying The contacts cannot be read over the empty list, in the light style" width="24%">
<img src="images/empty-dark.png" alt="The empty address book in the dark style" width="24%">
<img src="images/unreadable-dark.png" alt="The banner in the dark style" width="24%">

The program is `crates/meridian-toolkit-book/src/bin/contacts-6.rs`:

```sh
cargo run -p meridian-toolkit-book --bin contacts-6
```

## The file

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:file}}
```

- The file lives in the app's own folder in the user's data folder, named
  after the app id: `~/.local/share/com.example.AddressBook/contacts.tsv` on
  most systems.
- Each contact is a line: the name, a tab, the number. A tab or a line break
  typed into either becomes a space as it is written, so no contact can
  break the file apart.
- No file yet is no error: it is an address book with nothing in it.
- A write goes to a new file first, which then takes the old one's place. A
  write cut off half way, by a full disk or a crash, leaves the old file
  whole.

## Telling the component

The state gains what it takes to follow the file:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:stored}}
```

Reading starts in `new`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:reading}}
```

`spawn_blocking` runs a closure on a thread of a pool, and tells the
component the message it returns. It gives back a `Task`, which is kept for
as long as the result is wanted: a dropped task's message is never told. The
message has to cross threads, so `Message` must be `Send`, which it is.

## Writing, one at a time

Every change ends with a call to `store`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:store}}
```

- Nothing is written before the file was read. A file that cannot be read
  may still hold contacts, and writing over it would lose them.
- Two writes running at once could finish in either order, and the older
  could land last. So a change made while a write runs only marks the
  contacts unwritten, and they are written again once that write is done.
- The contacts are turned into lines before the write starts. The thread
  writes that text and never touches the component's state.

## When the file fails

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:heard}}
```

A file that cannot be read or written is a state that lasts, so it is told
in a banner over the list for as long as it holds, not in a toast that
passes. A write that works takes the banner away. While the file cannot be
read, contacts can still be added, but they last only until the app closes.

The list shows nothing while the file is being read, then the contacts, or
an empty state saying there are none:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-6.rs:search}}
```

## Where the address book is now

Six chapters have made a whole app: a list in sections that fits a phone and
a desktop, pages that open beside it or over it, a form, a search, a way
back from a removal, and a file that keeps it all. The program is a little
over five hundred lines, nearly all of them about contacts. The window's
layout at each width, its buttons and menus, focus, the keyboard and the
drawing are the toolkit's.
