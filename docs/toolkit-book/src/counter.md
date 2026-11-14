# A counter

The first program is a window with a number and a button. Each press of the
button adds one to the number. It is small, and it has every part an app on
the toolkit has: messages, state, an `update`, a `view` and a `main`.

<img src="images/counter-light.png" alt="The counter's window, showing 3 over a blue Add One button, in the light style" width="49%">
<img src="images/counter-dark.png" alt="The counter's window, showing 3 over a blue Add One button, in the dark style" width="49%">

The whole program is `crates/meridian-toolkit-book/src/bin/counter.rs`:

```sh
cargo run -p meridian-toolkit-book --bin counter
```

## Messages

A message says what happened. The counter has three:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:message}}
```

`Add` is what the button tells when it is pressed. The other two belong to
the window itself: `Window` carries what the window is told by the session,
such as its new size or which of its buttons to show, and `Close` is told
when someone closes the window. Messages are cloned as they are handed
around, so the type derives `Clone`.

## State

The component is a struct holding everything the app shows:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:state}}
```

`count` is the number. `window` is an `AppWindow`, the main window every app
has, which keeps what the toolkit needs to lay it out: its size, the
session's window buttons, its main menu. It is made with the app's `About`,
which the About item of the main menu shows; fields left out take their
defaults. `closed` turns true once the window is closed.

`new` takes a `Sender`, which tells the component messages from outside its
views (timers, files, the network), and the `Display`, the connection to the
compositor. The counter only passes them on to its window.

## Update

`update` takes each message and changes the state:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:update}}
```

It changes nothing on screen by itself. Once it returns, the toolkit asks for
a new view.

## View

`view` describes the app's surfaces as they are for the state. The counter
has one, its window:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:view}}
```

Going through it from the top:

- A closed counter shows nothing. A program runs for as long as its
  component shows something, so returning no surfaces ends it.
- `column!` puts views one under another. In it, `label` shows the count in
  the title font, and `button` makes a button: `suggested` fills it with the
  accent, as the one thing the window asks for, and `on_press` names the
  message it tells.
- `spacing` and `align` are methods every widget has. They come from the
  `Widget` trait, which `meridian_toolkit::prelude` brings in.
- `WindowOptions` gives the window's title, the app's id and the size it
  opens at; the rest keep their defaults.
- `Body::page` makes the window show one page, and `Page::new` makes that
  page of the column. A page that is all an app shows has no title of its
  own.
- `window` turns the body into the window's surface: its key, which tells it
  apart from other surfaces of the app, its options, its body, and the
  messages for what the window is told and for its closing.

## Main

`main` starts the program:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:main}}
```

`Program::new` takes the app id; `run` connects to the compositor, makes the
component and runs the main loop until the component shows nothing. Started
a second time while it runs, the program hands its start to the first and
ends.

## The whole program

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:all}}
```

Try changing it: a second button that takes one away, or a label that says
"No Presses Yet" while the count is 0. Each is a message, a line in `update`
and a view in `view`.
