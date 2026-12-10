# A list of contacts

The address book starts as a list of people. Pressing one opens their page:
beside the list on a wide window, and over it, with a way back, on a narrow
one such as a phone's. The app says what the list and the page are; the
window decides where each goes at the width it has.

<img src="images/contacts-wide-light.png" alt="The address book on a wide window: the list at the side, Emma Nilsson chosen, and her page beside it, in the light style" width="49%">
<img src="images/contacts-wide-dark.png" alt="The same window in the dark style" width="49%">

The program is `crates/meridian-toolkit-book/src/bin/contacts-1.rs`:

```sh
cargo run -p meridian-toolkit-book --bin contacts-1
```

## The contacts

A contact is a name and a phone number for now. Later chapters read them from
a file; here they are written into the program:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:contact}}
```

## Messages and state

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:message}}
```

`Open` tells which contact was pressed, by its place in the list. `Back` is
told when the person goes back from a contact's page to the list, which only
happens on a narrow window, where the page covers the list.

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:state}}
```

`open` is the contact whose page shows, if any. `update` sets it and clears
it:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:update}}
```

## The list

Each contact is a row: their name, their number under it, and their avatar
before them. The rows stand one under another on the window's ground, and
the list scrolls when it is longer than the window:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:list}}
```

- `list_row` takes a title; `subtitle` puts a line under it, `prefix` and
  `suffix` put views before and after it, and `on_press` makes the whole row
  a button telling its message.
- `avatar` takes a name and a size: their initials on a color their name
  picks, so the same person always has the same color, or their picture
  once `picture` is given one.
- `list_item` marks the row whose page is open, so it shows which one that
  is while the page stands beside the list.
- `key` names each row by its contact, for the reason the next section
  gives.
- `card_list` stands the rows one under another as a list, each filled
  under the pointer. Aligned to the top, the list ends after its last row
  instead of filling the panel.
- `scroll` scrolls what it holds along an axis, and `expand` lets it take the
  room it is given. When you only want one axis to stretch, `expand_width` or
  `expand_height` expands along that axis while keeping the cross axis fixed
  (suppressing child expansion along the cross axis).

## Telling views apart

Each body is a new description, and the toolkit matches what it describes
with what it showed before, so that a view keeps what is the toolkit's to
keep: the focus, the place a list is scrolled to, text half typed. It tells
the views among a view's children apart by their key first, then by the
place in the source each was made at, then by their order. So a banner that
comes and goes above a field takes nothing from the field: they are made at
different places in the source.

Rows made in a loop are all made at the same place, so their order is all
that tells them apart. That is enough while they never move, but a list
whose rows come and go or change places needs a key on each, or a row
would take on the state of the one that stood there before. The address
book keys each row by the contact's place in the full list, which a search
or a section later in the book does not change.

## A contact's page

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:details}}
```

`sections` stands the page's parts one under another in a column that grows
to a readable width and no wider, so a wide window does not stretch the
number away from its title, a hairline between each. `section` gives the
phone row a heading and puts it in a list with `rows`. The avatar and the section are widgets of
different kinds, so `View::from` and `into` make each a view, for the two to
stand in one list. `Page::scrolled` makes a page that scrolls its content
under its toolbar, and `title` names it after the contact.

## Where each goes

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/contacts-1.rs:view}}
```

`Body::list` takes the list, the page open from it, and the message for going
back. What it does with them depends on the window's width:

- On a wide window, the list stands in a panel at the window's side and the
  page beside it. With no contact chosen, the page says so, with an empty
  state: an icon, a title and what to do.
- On a narrow window, the list is the window's first page. A contact's page
  is pushed over it, with a back button at its top left. That button,
  Escape and Alt+Left tell `Back`.

`cx.narrow()` tells which of the two the window is laid out as, so the empty
state is only made where it shows.

<img src="images/contacts-narrow-light.png" alt="The address book on a narrow window: the list alone, in the light style" width="24%">
<img src="images/contacts-pushed-light.png" alt="Emma Nilsson's page pushed over the list, with a back button, in the light style" width="24%">
<img src="images/contacts-narrow-dark.png" alt="The list alone in the dark style" width="24%">
<img src="images/contacts-pushed-dark.png" alt="Emma Nilsson's page in the dark style" width="24%">

The window's width is all that decides this. The same program on a phone, in
a narrow window on a desktop, or in a window made wider by hand lays itself
out to fit, and changes over as the window is resized.

## Next

Seven contacts fit on one screen; a real address book does not. The next
chapter puts the contacts in sections by their first letter, with an index
down the side to jump between them.
