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

An app is a **component**: a value holding the app's state. Two methods make
it one:

- `update` takes a **message**, something that happened, such as a button
  pressed, and changes the state.
- `view` describes what the app shows for the state it is in: its windows,
  and in them the rows, buttons and text.

`view` is called again after every message, and the toolkit works out what
changed and draws only that. Nothing in the app keeps a button or a label to
change later; the state changes, and the next view shows it.

## What the book builds

The first chapter is a counter, small enough to show the whole model on one
page. The rest of the book grows one app, an address book: a list of
contacts, each with a page of its own, then sections by letter, adding and
editing, searching, removing and saving to a file. Each chapter brings the
parts of the toolkit the address book needs next, so by its end you have used
most of them in an app that fits a phone and a desktop alike.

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
