# Sections and the letter index

With two dozen contacts the list no longer fits on a phone's screen, and
scrolling through all of it to reach a name near the end is slow. This
chapter sorts the contacts, puts them in sections by their first letter, and
adds an index of letters down the side of the list: pressing a letter, or
sliding a finger along them, jumps to its section.

<img src="images/sections-light.png" alt="The list in sections A, B, C and D, with letters from A to Z down its right side, in the light style" width="24%">
<img src="images/jumped-light.png" alt="The list jumped to section M, in the light style" width="24%">
<img src="images/sections-dark.png" alt="The list in sections, in the dark style" width="24%">
<img src="images/jumped-dark.png" alt="The list jumped to section M, in the dark style" width="24%">

The program is `crates/meridian-toolkit-book/src/bin/contacts-2.rs`, the last
chapter's with more contacts and the changes below:

```sh
cargo run -p meridian-toolkit-book --bin contacts-2
```

## Sorting

The contacts are sorted by name once, as they are read, ignoring case:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-2.rs:sort}}
```

A contact's section is the first letter of their name, in capitals. A name
that starts with something other than a letter goes under `#`:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-2.rs:initial}}
```

## Jumping

A jump is a message carrying the letter jumped to:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-2.rs:message}}
```

The state keeps the last letter jumped to and how many jumps there were.
The count matters: pressing the same letter twice, with some scrolling in
between, has to jump again, and the count is what tells the second jump from
the first.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-2.rs:update}}
```

## The list in sections

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-2.rs:list}}
```

Going through it:

- The rows are made as before. Walking the sorted contacts, a new section
  starts each time the letter changes.
- Each section is a `preferences_group` titled with its letter, holding a
  boxed list of its rows, and keyed by the letter.
- `reveals` takes a key and a count. Each time the count changes, the scroll
  view the list is in moves to show the view with that key from its top: the
  section jumped to. The first view has no section keyed with an empty
  letter, so nothing moves until a letter is pressed.
- The groups keep `INDEX_ROOM` clear at their right, where the index stands,
  so the index never covers a row.
- `index_bar` takes the marks to show and what to tell for the one pressed,
  by its place among them. Only letters that have a section are marks.
- `overlay!` stands the index over the scrolling list, and `align` puts it
  at the list's right, in the middle of its height.

Nothing else changes: the window still lays the list out beside a contact's
page or under it, and the rows still open the page they did.

## Next

Every contact so far is written into the program. The next chapter adds a
button for a new contact and a form to fill in, and lets a contact's page be
edited.
