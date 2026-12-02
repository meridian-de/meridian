# Controls

<img src="images/controls-light.png" alt="A switch row, checks, radios, a toggle group and a slider, in the light style" width="49%">
<img src="images/controls-dark.png" alt="A switch row, checks, radios, a toggle group and a slider, in the dark style" width="49%">

## Buttons

A button says what it does in a word or two, or shows a symbol. Its fill
tells what kind of button it is:

- A plain button is filled faintly. It is the default.
- A flat button is filled only under the pointer and while pressed. It suits
  a button among others in a bar or beside a field, where a row of filled
  shapes would be heavy.
- A suggested button is filled in the accent. It is the one action a view
  most asks for, such as Save in a form, and a view has at most one.
- A destructive button is filled in the destructive red. It is for an action
  that loses something, such as deleting a contact or ending a call, and is
  never the default answer.

Buttons come in three heights:

{{#include values.txt:buttons}}

Their corners use the continuous curve in the table and scale with the
configured corner size: square at None, tighter at Small, the table values
at Default, and full squircle span at Large and Largest (reaching full
circular ends under Simple Corners). Semantic circles (radios, window
buttons, tiny indicator dots, and spinners) stay circular at every corner
size. Words keep {{#include values.txt:button-sides}} clear at each side,
and a symbol is {{#include values.txt:button-symbol}} across.

On a toolbar, buttons are small, and a plain one is flat; a suggested or
destructive one keeps its fill. A button set into a part of the shell's
glass, such as the Control Center, takes its fill from that glass.

A button showing only a symbol has a name. The name is read out by assistive
technologies and shown as the button's tooltip, so a symbol nobody
recognises can still be learned.

Return and Space press the button, or the row, with the keyboard's focus.
Held with Alt or Super, and with Ctrl outside a field, they are left to the
window's shortcuts instead, so Alt+Return can open the properties of the
file with the focus. In a field of several lines, Ctrl+Enter still sends
what is typed.

## Switches

A switch turns one thing on or off, at once, with no Save to press after. Its
track is {{#include values.txt:switch}}. Off, the track is clear inside a
ring {{#include values.txt:switch-ring}} wide, and a small dim knob,
{{#include values.txt:switch-knob-off}} across, sits at its start. On, the
track fills with the accent and the knob turns white and grows to
{{#include values.txt:switch-knob-on}}, nearly the track's height, as it
slides to the end on the swift spring. The knob casts no shadow.

A switch nearly always sits at the end of a row whose title names what it
turns on. Pressing anywhere on the row flips it, so the whole row is the
target.

## Checks and radios

A check is one of a few things that may each be chosen; a radio is one choice
among others, of which only one can be chosen. Both are
{{#include values.txt:check}} across: a faint outline
{{#include values.txt:check-ring}} wide while not chosen, and filled in the
accent with a tick or a dot in it while chosen. Checks use continuous
corners that follow the configured corner size, while radios stay circular.

Use a switch for one setting that takes effect at once, checks for a list of
things to include, and radios for a choice of two to five that are all worth
seeing at once. A longer choice goes into a combo row.

## Sliders

A slider sets something along a range: a volume, a brightness, a size. It is
a faint track {{#include values.txt:slider-track}} thick with a knob
on it, {{#include values.txt:slider-knob}} across and ringed so that it
shows on a light page, in a slider {{#include values.txt:slider}} tall. The
accent fills the track from its start to the knob, whose edge reaches the
slider's ends at either end of the range. The knob grows
{{#include values.txt:slider-held}} while it is held and follows the finger
or the pointer at once, so it never trails behind its fill. A finger or the
pointer landing anywhere on the slider sets it there, and moving slides it.

Three sliders are made for their purpose:

- A balance slider sets something between two ends, as sound between left
  and right. Its track is not filled, its middle is marked, and slid near
  the middle it rests there. The names of its ends go under the track's
  ends, so that it lines up with the sliders above and below it.
- A volume slider can go past the normal top. What is past it is filled in
  the destructive colour, as a warning that sound is louder than it was made
  to be, and a light along the track shows how loud the sound playing is.
  Its mute button stands before it.
- A level slider is the shell's, as in the Control Center. The whole bar is
  the slider, as tall and as round as the tile it stands for,
  {{#include values.txt:level-slider-radius}}. The accent's soft tint fills
  it from its start, none of it at 0; where the fill ends is the value. Its symbol and name are inside it at its
  start and its value in percent at its end; a button among them, as a mute
  button, takes its own presses. Louder than normal, the fill takes the
  destructive colour. What a
  volume or brightness key sets shows over the dock as the same level in a
  pill, its symbol and value inside, which clicks go through.

## Progress and levels

A progress bar shows how far a task has got, as a fraction of the whole. It
is a faint pill {{#include values.txt:progress}} tall filled from its start,
in the accent, or in a signal's colour when the task has run into trouble.

A level shows how full something is, as a battery or a disk. It is a pill
{{#include values.txt:level}} tall filled in the colour of the text round
it; where the level can go past full, as a sound louder than normal, what is past it
is filled in the destructive colour. A level that changes glides to where it
changes to. Inside a card list, a progress row pairs a title, optional
subtitle and tabular value label over a full-width progress or level bar.

## Fields

A field takes text from the keyboard, the on-screen keyboard or an input
method. It keeps its edits to be undone, and its width comes from what it
asks for, never from what is typed in it.

- A field for a number asks for digits, so the on-screen keyboard shows a
  number pad.
- A field for a password shows a dot for each character. What it holds is
  wiped from memory as it goes and is never copied out or handed to an input
  method, even while it is shown as it is.
- A field of several lines uses the rounded list container, clips scrolled
  text cleanly to its corners while keeping its focus ring outside the
  border, breaks where its text reaches its width and where Enter is
  struck, and sends with Ctrl+Enter. Single-line and multi-line fields can
  carry styled spans for syntax highlighting, inline formatting, or search
  matches without changing the underlying text.

Secondary bars and inline disclosures slide open and collapse smoothly with
a revealer instead of jumping in and out of the layout.

In a list, a field is an entry row: the row's title, and the field at the
row's end as a pill, as wide as a slider. Field-level trailing actions
(such as reveal, clear, copy, or browse) sit inside the right end of that
pill as up to two concentric 28 px flat icon buttons inset 3 px from the
pill's rim, so the field's outer edges still line up with plain entries
and sliders above and below it. Row-level actions that act on the row
itself, such as deleting a row, sit outside the pill at the row's end.
Inline validation errors show beneath the row in the error colour. Where
the form is too narrow for the pill beside the title, the field goes under
its title and takes the row's width.

A search field has a magnifier before it, a dimmed placeholder, a built-in
clear button inside its right end while text is present, and optional
trailing controls such as match counters or next/previous buttons. Call
`.autofocus()` when opening a dedicated search bar or popover so typing
starts at once without stealing focus on ordinary pages. A password field
can enable a built-in reveal toggle inside its right end without keeping
reveal state in the app.

Read-only text that a person may want to copy (such as an address, an
identifier, or a log line) can be made selectable, allowing pointer drag,
double-click word selection, Shift+Arrow, Ctrl+A and Ctrl+C while ignoring
edits and input methods and preserving links, styled spans, ellipsization,
and line limits.

## Badges

A badge is a compact pill showing a status or a count in neutral, accent,
success, warning or error tones. A level bar can colour its fill using
warning and danger thresholds as a resource nears capacity.

A number with steps, such as a count of minutes, is a spin row: a field
{{#include values.txt:spin-field}} wide with a button down and a button up
after it, {{#include values.txt:spin-button}} across, each
{{#include values.txt:spin-spacing}} from the next. What is typed is read when
Enter is struck or the field is left, and kept within its steps.

## Combo rows

A combo row is a choice of several, shown as the chosen one at the row's end
with an arrow. Pressing the row opens the choices on a card under it, the
chosen one ticked and focused, so the arrow keys move on from it. For a
compact choice inside a toolbar or filter bar, a dropdown button uses the
same popover menu in a pill control. The card
is {{#include values.txt:popover-radius}} round and its choices
{{#include values.txt:popover-item}} tall; at large corner sizes the card
caps its outer radius to stay concentric with its rows so items never clip
at the corners.

A long choice, such as the app that opens a kind of file, takes a combo row
with a search: each choice has its icon, and a field over the list keeps
only those named with what is typed. With one choice or none, the row shows
that one and opens nothing.

## Toggle groups

A toggle group is a few choices side by side in a faint pill, the
chosen one raised on a card, as the light or the dark style. Each toggle is at least
{{#include values.txt:toggle}} wide and tall; the group is
{{#include values.txt:toggle-radius}} round and keeps
{{#include values.txt:toggle-room}} round its toggles. A toggle showing a
symbol has a tooltip naming it.

## Avatars

An avatar stands for a person. It shows their picture when there is one,
otherwise their initials, or a figure when there are none, on a colour
their name picks, so the same person always has the same colour:

{{#include values.txt:avatar-colours}}

## Tooltips

A tooltip names what a control does, in a few words on a floating pill
{{#include values.txt:tooltip}} tall, the words
{{#include values.txt:tooltip-sides}} inside its ends. It shows once the pointer has rested on
the control for {{#include values.txt:tooltip-wait}}, and goes when the
control is pressed. Only the pointer rests on a control, so a finger never
sees a tooltip, and nothing is said only there.
