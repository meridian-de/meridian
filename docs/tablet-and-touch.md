# Tablet and touch

Meridian works on a touchscreen as well as with a mouse. A finger on an app
reaches it as a touch, and the edges of the screen answer swipes. On a
tablet, or a convertible folded back, tablet mode turns the desktop into one
made for fingers: every window fills the screen, the screen turns with the
device, and the on-screen keyboard comes up for any text field.

## Tablet mode

Left to follow the device, tablet mode turns on when a convertible's hinge
says it is folded back, or when a tablet or a detachable has a touchscreen and
no keyboard with letter keys attached. A laptop or a desktop never turns to it
on its own, since a security key or a remote announces itself as a keyboard
too. The Tablet Mode tile in the Control Center holds it on or off; clicked
again where the device would have it anyway, it goes back to following the
device. The setting underneath is `tablet-mode` in `org.meridian.behaviour`:
`auto`, `on` or `off`.

In tablet mode:

- Every app window is maximized, and put back as it was when tablet mode ends.
  Dialogs, pictures in picture and windows of a single size keep their size.
- Going home moves the windows aside to show the desktop, and they come back
  when tablet mode ends.
- The built-in display turns with the device, unless the rotation lock holds
  it (see below).
- The on-screen keyboard comes up for every text field that comes into use,
  however it was focused.

## Gestures on the touchscreen

A finger landing on an edge of the screen waits until it is clear whether it
swipes in. If it rests there instead, it reaches what is under it, so buttons
along the edges still work.

A finger up from the bottom takes the window in front with it, smaller the
higher it goes, so what letting go will do shows on the way: just above the
edge a hidden dock rises with the finger and comes out as it lets go, further
up the window goes home, and held still up there the overview opens around
it. Over a window that covers the display, as a game or a video does, the
first finger up is the window's and only shows a handle at the bottom; one
up from there while the handle shows, within three seconds, does the above.

| Gesture | What it does |
| --- | --- |
| One finger down from the top | Opens the Control Center |
| One finger up from the bottom, a little | Brings out the dock |
| One finger up from the bottom, further, and let go | Goes home |
| One finger up from the bottom, further, and held still a moment | Opens the overview |
| One finger in from the left or right, in tablet mode | Goes back: Escape for a menu or a dialog, otherwise the back button over the window |
| Two fingers up from the bottom | Brings out a hidden dock for a while |
| Three or more fingers up or down | Opens or closes the overview, as on a touchpad |
| Three or more fingers sideways | Moves between workspaces |
| Three fingers spread apart, or pinched together | Makes the window in use fullscreen, or puts it back |

Two fingers anywhere else reach the app, so pinching to zoom a picture or a
map works as the app has it.

In the app grid, a long press on an icon opens its menu; held and then moved,
the finger picks the icon up to put it elsewhere, while a quick swipe turns the
page. Anything an app lets you drag, a finger drags as well.

### Selecting text

While a finger moves the caret or a selection's handle in a text field, or
drags out a selection after a long press, a loupe shows the text under it
larger in a small glass pill just above the line. It slides along with the
finger, keeps to the line, and fades away as the finger lifts; a finger
scrolling the text shows none. It works in any app that tells where its text
cursor is, and in GTK 4 apps, whose own loupe the shell hides with a marked
block it adds to `~/.config/gtk-4.0/gtk.css` so the two never show at once.
The rest of that file is left alone; taking the block out brings GTK's loupe
back until the shell next starts.

## The on-screen keyboard

`meridian-keyboard` shows the keys on a plate along the bottom of the built-in
screen (or the first one, with none built in), which slides up when a text field comes into use after a finger touched the
screen, and for any text field in tablet mode. A key pressed on a hardware
keyboard sends it down, as does the text field going out of use, the button
with the arrow down, or a swipe down across the keys. It also shows over the lock
screen, to type the password with.

As it comes up, the window in use glides up with it, without being resized,
until the text cursor is above the keys. Once the keys are up, a window that
fills the screen is fitted into the room above them, staying where it glided
to until the app has drawn it at the new size, and then changing in one frame. Going down, the room is
given back and a floating window glides back where it was.

### Typing

The letters are those of the keyboard layout in use, read from the session's
layouts, so switching layout switches the keys too; with more than one layout,
a key beside ?123 switches between them. Text goes into apps through the
input method where the text field takes one, and as key presses everywhere
else, such as in a terminal.

- **Shift** gives one capital; tapped twice quickly it stays on. A field that
  asks for it starts each sentence with a capital.
- **A long press** on a letter offers its accented forms, ö or ñ or ł, above
  it; slide the finger onto one and lift to type it, or lift where it is and
  tap one. On the top row of letters the digit in the key's corner comes
  first, and lifting types it.
- **Backspace** held goes on deleting.
- **?123** turns to the numbers and the common symbols, and from there to more
  symbols and to a page of keys with no text: F1 to F12, Escape, Tab, Home,
  End, Page Up and Down, Delete, the arrows, and Shift, Ctrl, Alt and Super.
  A field for numbers or a PIN opens on the numbers.

Shift, Ctrl, Alt and Super work alike. Tapped, one holds for the next key, so
Ctrl and then C copies, and Shift and then an arrow selects. Tapped twice
quickly, it stays on, ringed, until tapped again. Held down with one finger,
it holds for every key the other fingers type meanwhile.

The Number Row switch in Settings, under Keyboard, puts a row of digits over
the letters, and the long press on the top row then offers only accents.

A key types as the finger lifts, the one it came down on even if it slid onto
another meanwhile, and a letter shows larger above the finger while it is
pressed. A second finger coming down types the first finger's key at once, so
typing fast with two thumbs keeps the letters in order.

Along the top of the keys is a row of buttons: the keyboard's mode (below), a
button to resize it, the smiley, the clipboard, the terminal and the arrow
down.

- **The smiley** turns to a page of emoji, the ones picked last first, with a
  button for each group along the bottom. The emoji picked are kept alike with
  the shell's emoji picker.
- **The clipboard** turns to a page of what was copied, the shell's clipboard
  history, newest first: an entry tapped is typed, and Clear All forgets them.
  While the session is locked the page stays empty.
- **The terminal** shows or hides a row of extra keys over every page but the
  one of keys with no text: Escape, Tab, Ctrl, Alt, the arrows, and a key
  turning to that page. It stays as it was left.

### Swipes on the keys

| On the keys | What it does |
| --- | --- |
| A swipe left across them | Deletes the word before the cursor |
| A swipe down | Sends the keyboard down |
| A finger slid along the space bar | Moves the text cursor a character at a time |

### Modes and size

The keyboard button at the left of the row opens a menu of four ways to set
the keys out:

- **Docked**: along the bottom of the screen, as wide as it.
- **Floating**: a small keyboard over the windows that takes no room from
  them. The handle under its keys drags it anywhere on the screen.
- **Split**: along the bottom in two halves at the sides, for the thumbs.
- **One-handed**: along the bottom, the keys narrowed to one side. Beside them,
  one button makes them full width again and the arrow moves them to the other
  side.

The resize button puts a frame with handles around the keys, and nothing types
while it is there. Along the bottom, a finger dragged up or down anywhere on
the frame makes the keys taller or shorter. Floating, a finger near a corner
or a side makes the keyboard wider, narrower, taller or shorter there, and one
further in moves it. Reset puts the size back as it
was at first, and Done keeps it. Windows fitted above the keys follow once the
size stops changing, rather than at every step.

The mode, the sizes and where the floating keyboard was are kept, in the
`org.meridian.keyboard` settings, separately for landscape and portrait, so a
tablet turned round comes back to how its keyboard was that way.

From scripts or a shortcut, `meridian on-screen-keyboard on`, `off` or
`toggle` brings the keyboard up or sends it down.

## Turning the screen

In tablet mode the built-in display follows the device's orientation as the
accelerometer tells it, through iio-sensor-proxy on the system bus. With no
built-in display, the only display turns instead. The picture from before
stays where it was while the apps lay themselves out for the new orientation,
then fades into it. Fingers on the touchscreen, and a pen drawing on the
screen itself, turn with the display, and the keyboard lays out its keys for
it. The accelerometer is only read while it can
turn the display.

The Rotation Lock tile in the Control Center holds the screen as it is, turned
or not; its setting is `rotation-locked` in `org.meridian.behaviour`. Leaving
tablet mode turns the display back to how it was before.
