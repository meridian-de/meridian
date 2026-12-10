# Introduction

The Meridian toolkit is the library Meridian's own parts are written with:
the panel, the dock, Settings, the on-screen keyboard. Apps can be written
with it too. On Meridian, the compositor draws an app's windows along with
the rest of the desktop. A sandboxed app, and an app on any other Wayland
compositor, draws them itself with the same renderer, so it looks and
behaves the same everywhere.

This book is for Rust programmers who are new to the toolkit. It assumes you
know Rust; it does not assume you have written a desktop app before.

## How an app is written

An app is a value holding its state, with two main methods:

- `update` takes a **message**, something that happened, such as a button
  pressed, and changes the state.
- `body` describes what the app's window shows for the state it is in: its
  pages, and on them the rows, buttons and text. Apps that open secondary
  windows can also implement `windows` on `App` while keeping the same
  window chrome, shortcuts, and file-opening behavior.

`body` is called again after every message, and the toolkit works out what
changed and draws only that. Nothing in the app keeps a button or a label to
change later; the state changes, and the next body shows it. The window
around the body, with its buttons, sidebars, main menu and the keys that
close it, is the toolkit's.

The parts of the desktop are written the same way, as **components**: a
component's `view` describes surfaces of its own, such as a panel along the
screen's edge or a dock, where an app's `body` describes one window.

## What the book builds

The first chapter is a counter, small enough to show the whole model on one
page. The rest of the book grows one app, an address book: a list of
contacts, each with a page of its own, then sections by letter, adding and
editing, searching, removing and saving to a file. After that, its form
becomes a part with messages of its own, it follows its file as other
programs change it, keeps a preference, and gets tests. Each chapter brings
the parts of the toolkit the address book needs next, so by its end you have
used most of them in an app that fits a phone and a desktop alike. The second
part of the book covers focused topics beyond the address book: dialogs and
menus, desktop services, secondary windows, tables and trees, custom drawing
and media, and desktop surfaces built with `surface::Component`.

How those parts should look and behave is the subject of a book of its own,
the [Human Interface Guidelines](../hig/introduction.html).

## The listings

Every listing in the book is a whole program, kept in Meridian's source tree
in the `meridian-toolkit-book` crate and built with the rest of it, so none of
them can fall behind the toolkit. Each chapter names its program, and you can
run it from the tree:

```sh
cargo run -p meridian-toolkit-book --bin counter
```
