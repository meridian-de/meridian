# A counter

The first program is a window with a number and a button. Each press of the
button adds one to the number. It is small, and it has every part an app on
the toolkit has: messages, state, an `update`, a `body` and a `main`.

<img src="images/counter-light.png" alt="The counter's window, showing 3 over a blue Add One button, in the light style" width="49%">
<img src="images/counter-dark.png" alt="The counter's window, showing 3 over a blue Add One button, in the dark style" width="49%">

The whole program is `crates/meridian-toolkit-book/src/bin/counter.rs`:

```sh
cargo run -p meridian-toolkit-book --bin counter
```

## Messages

A message says what happened. The counter has one:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:message}}
```

`Add` is what the button tells when it is pressed. Messages are cloned as
they are handed around, so the type derives `Clone`. In larger apps, box
heavy variants (`Box<...>`) so `Message` stays compact on the stack across
deep view trees.

## State

The app is a struct holding everything it shows:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:state}}
```

`count` is the number. It starts at 0, which `Default` gives.

## Update

`update` takes each message and changes the state:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:update}}
```

It changes nothing on screen by itself. Once it returns, the toolkit asks for
a new body.

## Body

`body` describes what the window shows for the state:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:view}}
```

Going through it from the top:

- `col!` puts views one under another. In it, `label` shows the count in
  the title font, and `button` makes a button: `suggested` fills it with the
  accent, as the one thing the window asks for, and `on_press` names the
  message it tells. `meridian_toolkit::prelude::*` brings in `col!` and the
  `column()` function while omitting `column!` so it never collides with
  Rust's built-in `std::column!`.
- `spacing` is a method on stack containers (`Column`, `Row`, and `Grid`),
  putting space between their children. `align` comes from `WidgetLayout`, one
  of the widget traits that `meridian_toolkit::prelude::*` brings in for every
  widget.
- `Body::page` makes the window show one page, and `Page::new` makes that
  page of the column. A page that is all an app shows has no title of its
  own.

The second argument, a `Context`, tells the style the window is drawn in
and how the window is: whether it is narrow, on a phone's screen, how big,
whether it is active, maximized, fullscreen, or suspended, and whether its
sidebars are open or floating. Apps that persist window geometry can attach
`Body::on_window_change` to receive `WindowGeometry` updates whenever the
size or maximized/fullscreen state changes. The counter needs none of it;
the address book uses it in the next chapter.

The window itself is not in the body. Its buttons, its main menu with
Keyboard Shortcuts and About, and the keys that close it are the toolkit's,
and so is closing it: the close button, Ctrl+W and Ctrl+Q end the program.

## Main

`main` starts the program:

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:main}}
```

`Program::new` takes the app id. `name` is the window's title and the name
the About dialog shows, and `size` is how big the window opens. `run` makes
the app with what it is given, connects to the compositor and runs until the
window closes. The closure is given a `Sender`, which tells the app messages
from outside its views (timers, files, the network) and can also create a
`FrameSink` (`Sender::frame_sink`, with a `Send` `FramePusher` for
background video frames without rebuilding the view tree). Programs that
stay resident after closing their window (`Program::keeps_running`) can
also publish a status-bar icon and menu via `meridian_toolkit::tray`; the
counter has no use for those. Started a second time while it runs, the
program hands its start to the first and ends.

## The whole program

```rust,ignore
{{#include ../../../crates/meridian-toolkit-book/src/bin/counter.rs:all}}
```

Try changing it: a second button that takes one away, or a label that says
"No Presses Yet" while the count is 0. Each is a message, a line in `update`
and a view in `body`.
