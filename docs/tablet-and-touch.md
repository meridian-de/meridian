# Tablet and touch

Meridian works on a touchscreen as well as with a mouse. A finger on an app
reaches it as a touch, and the edges of the screen answer swipes. The desktop
is the same one either way; on a tablet the screen turns with the device, and
the on-screen keyboard comes up for a text field a finger touched.

## Gestures on the touchscreen

A finger landing on the edge the dock is along waits until it is clear whether
it swipes away from it. If it rests there instead, it reaches what is under
it, so buttons along the edge still work. Away, a hidden dock comes out with it
and stays out a few moments; over a window covering the display, as a game or
a video, the edge is the window's.

| Gesture | What it does |
| --- | --- |
| One finger in from the dock's edge | Brings out a hidden dock for a few moments |
| One finger down from the top edge | Opens the Control Center |
| Three or more fingers up or down | Opens or closes the overview, as on a touchpad |
| Three or more fingers up in the overview, or down on the apps | Brings the apps in, or takes them away |
| Three or more fingers sideways | Moves between workspaces |
| Three fingers spread apart, or pinched together | Makes the window in use fullscreen, or puts it back |

One or two fingers anywhere else reach the app, so pinching to zoom a picture or a
map works as the app has it.

A phone held in one hand cannot make the three-finger swipes, so with One
Finger from the Bottom on, in Settings > Behaviour, one finger from the bottom
edge makes them instead. Up past the dock and held, it opens the overview,
which follows the finger and opens or falls back as three fingers would leave
it. Let go while still moving up, it goes home instead: the windows on the
display are put aside as Show Desktop does, and the overview or an app
opened brings them back. A short swipe still only brings out the dock. Along
the bottom edge it goes between workspaces, in the overview too. It is on by
default on phones; nothing stands in for spreading and pinching, which
Super+F and the window menu do.

On a phone the dock starts along the bottom with only the pinned apps. The
Control Center starts with Wi-Fi, Mobile Data, the player,
Bluetooth, Do Not Disturb, Torch and the sliders on its first page; Torch
lights the camera's flash and is there only on a device that has one.

In the overview, a finger dragged across beside the windows moves the row of
workspaces, which settles on the nearest when let go. A finger on a window
still carries the window.

Three fingers up in the overview bring the apps in under the fingers: the
cards rise a little and fade while Search's card, showing the apps, slides up
from the bottom edge, fading in over the first of its way, both as far as the
fingers have gone. Let go past halfway, or flicked, it opens; let go sooner,
it goes back. Three fingers down on the apps take them away again.

A finger hides the pointer and puts it out of the way: nothing it was over
stays lit up or shows a tooltip for it, and after a finger has worked a
titlebar, the overview or an app that takes no touch, the pointer goes back
to where the mouse left it. It shows again there as soon as the mouse, the
touchpad or a pen is used.

Among the apps, a long press on an icon opens its menu; held and then moved,
the finger picks the icon up to drop it on the dock. Anything an app lets you
drag, a finger drags as well.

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

## The screen going off on phones and tablets

On a phone or a tablet the power button locks and turns the screen off when it
is lit, and lights it to the lock screen when it is dark; held, it opens the
power menu. A few seconds after the screen goes off, by the button or after
being left alone, the device sleeps, unless something plays or a window keeps
it awake, and it sleeps again the same way after waking for the charger or an
alarm. A phone's screen goes off after 30 seconds untouched; on phones and
tablets the lock comes 5 seconds after an idle screen goes off, so touching it
again at once needs no unlocking. Both are on the Power and Privacy & Security
pages.

A finger on the dark screen reaches no app and does not light it. With Double
Tap to Wake on (Settings > Power, on by default), two quick taps close
together light it. Where the touchscreen can tell a double tap itself, while
the device sleeps, it wakes the device the same way; whether it can depends
on its driver. Neither lights the screen while the proximity sensor, where
iio-sensor-proxy tells of one, reads something near it, as in a pocket.

## Vibration

On a device with a vibration motor, keys, long presses, gestures passing the
point where they act and switches give a short tick, and notifications buzz;
each kind and the strength are on the Sound page. The motor is the input
device that does force feedback and has no keys or axes, so a gamepad that
rumbles is never taken for it. Meridian opens it itself through logind.

What it plays follows what the driver can do. Most drivers get short pulses
of a sine, else of a constant force, else of a rumble; a motor that only
rumbles is usually one that spins, so its ticks are at least 30 ms long to
give it time to get going. A driver Meridian has a profile for plays clicks
worked out for its board instead: so far that is `qcom-spmi-haptics`, whose
clicks are a few cycles at the motor's resonance with a brake at the end, at
about 3.6 V for a key, 5 V for a switch or a gesture and 6 V for a long press.
Its buzzes stay at the rated voltage. The kernel caps the voltage and keeps
the motor within its heat budget whatever Meridian asks.

A board tunes its clicks through udev properties on the motor's input
device, which its support package can set in a rule:

```
SUBSYSTEM=="input", KERNEL=="event*", ATTRS{name}=="qcom-spmi-haptics", \
  ENV{MERIDIAN_HAPTICS_SOFT_MV}="3800"
```

`MERIDIAN_HAPTICS_RESONANCE_HZ` is the motor's resonance (165 Hz when
nothing tells it; the board's device tree, where it gives the motor's
period, comes first). `MERIDIAN_HAPTICS_SOFT_MV`, `MERIDIAN_HAPTICS_FIRM_MV`
and `MERIDIAN_HAPTICS_STRONG_MV` are the peak voltages of the key, switch
and long-press clicks, and `MERIDIAN_HAPTICS_BRAKE` is the brake's share of
full drive, from 0 to 1 (0.6 by default). A value that cannot be read is
left out with a warning in the log.

## The on-screen keyboard

`meridian-keyboard` shows the keys on a plate along the bottom of the built-in
screen (or the first one, with none built in), which is there at once when a
text field comes into use after a finger touched its app. A key pressed on
a hardware keyboard sends it down, fading out, as does the text field going
out of use, the button with the arrow down, or a finger slid down the row of
buttons over the keys. The pin beside that button keeps it up: pinned, only
that button, the swipe or the bar's toggle send it down, and it stays pinned the next time it comes up. It also shows over the lock screen, to
type the password with.

As it comes up, a window that fills the screen is fitted into the room above
the keys, and a floating window in use moves up just far enough to keep its
text cursor above them. Docked along the bottom, the keys take the dock's
place, which is gone while they are up, and keep the same room from the
screen's sides and bottom as windows do while they tile, so their sides line
up with a window above them. Going down, the room is given back,
the window goes back where it was and the dock comes back with it.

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

A key types as the finger lifts, the one it came down on even if it slid a
little meanwhile, and a letter shows larger above the finger while it is
pressed. A finger moving on from a letter across the others glides a word
(below); from any other key it still types that key as it lifts. A second finger coming down types the first finger's key at once, so
typing fast with two thumbs keeps the letters in order.

### Glide typing and words

A finger drawn across the letters without lifting types the word it traced,
the likeliest of the words of the layout's language that start and end where
the finger did. Meridian ships word lists for English and Ukrainian; a layout
whose language has none glides nothing. A fading line in the accent colour
follows the finger as it glides.

Spaces and capitals come by themselves: a glided word gets a space after it,
and one before it after a word that was tapped out or after punctuation.
Shift on, or the start of a sentence in a field that asks for capitals, gives
the word its capital. Backspace right after a glide deletes all of the word,
and a full stop, comma or other punctuation right after it takes the place of
its space.

After a glide the row of buttons over the keys turns into three words: the
one typed in the middle, in bold, and the next likeliest beside it. Tapping
one types it in place of the glided word, and the buttons come back with the
next key.

Words tapped out letter by letter get the same row while they are typed: the
word so far in the middle and words it may become or may have been meant as
beside it. A word the lists do not have is corrected as space is tapped, to
the word shown in bold; Backspace right after puts back what was typed.
Tapping the word in the middle types a space and keeps it as it is, and a
long press on it keeps it among your own words, which are glided, suggested
and never corrected from then on. Words are not offered or corrected in
password fields, terminals, or fields for numbers, web addresses or email,
nor where an app does not tell the keyboard the text of its field.

Settings, under Keyboard, has switches for glide typing, its trail, word
suggestions and autocorrect, and lists the words you kept, to remove.

### The row of buttons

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
| A finger moved across the letters | Glides a word |
| A finger slid left from Backspace | Deletes the word before the cursor, and one more for each key further |
| A finger slid down the row of buttons | Sends the keyboard down |
| A finger slid along the space bar | Moves the text cursor a character at a time |

### Modes and size

The keyboard button at the left of the row opens a menu of the ways to set
the keys out:

- **Docked**: along the bottom of the screen, as wide as it.
- **Centred**: along the bottom, narrower than the screen, in its middle.
- **Floating**: a small keyboard over the windows that takes no room from
  them. The handle under its keys drags it anywhere on the screen.
- **Split**: along the bottom in two halves at the sides, for the thumbs.
- **One-handed**: along the bottom, the keys narrowed to one side. Beside them,
  one button makes them full width again and the arrow moves them to the other
  side.

A phone turned on its side starts with its keys floating.

The resize button puts a frame with handles around the keys, and nothing types
while it is there. Along the bottom, a finger dragged up or down anywhere on
the frame makes the keys taller or shorter. Floating, a finger near a corner
or a side makes the keyboard wider, narrower, taller or shorter there, and one
further in moves it. Reset puts the size back as it
was at first, and Done keeps it. Windows fitted above the keys follow once the
size stops changing, rather than at every step.

The mode, the sizes and where the floating keyboard was are kept in
`~/.config/meridian/keyboard.toml`, separately for landscape and portrait, so
a tablet turned round comes back to how its keyboard was that way.

From scripts or a shortcut, `meridian on-screen-keyboard on`, `off` or
`toggle` brings the keyboard up or sends it down.

With **Open Automatically** turned off, under On-Screen Keyboard on the
Keyboard page of Settings, a text field touched leaves the keyboard down, and
it comes up only when asked for: from a script, or from the On-Screen Keyboard
applet, which can be added to the bar. The applet shows while the keyboard is
running, and is lit while the keys are up. The setting is `opens` in the
`keyboard` group (`meridian settings set keyboard opens false`).

## Turning the screen

The built-in display follows the device's orientation as the accelerometer
tells it, through iio-sensor-proxy on the system bus. With no
built-in display, the only display turns instead. The picture from before
stays where it was while the apps lay themselves out for the new orientation,
then fades into it. Fingers on the touchscreen, and a pen drawing on the
screen itself, turn with the display, and the keyboard lays out its keys for
it. The accelerometer is only read while it can
turn the display.

The Rotation Lock tile in the Control Center holds the screen as it is, turned
or not; it is kept as `rotation-locked` in `~/.local/state/meridian/toggles.toml`.
The login screen turns the same way.
