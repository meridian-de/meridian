# Dialogs and menus

## Dialogs

A dialog asks for something the page cannot hold: a few fields to fill in,
a choice that needs room, a set of preferences. It is a sheet in the
window's own colour, {{#include values.txt:sheet-radius}} round, over the
window shaded under it. The shade takes presses meant for what is under it,
so nothing behind a dialog is changed by accident.

A dialog's header is {{#include values.txt:dialog-header}} tall, with its
title in its middle. Dragging the header where nothing in it is pressed
moves the window, as the toolbar does. How the dialog is left depends on what it asks:

- A dialog that shows or changes things at once has a close button at the
  end of its header. Changes made in it are kept as they are made, so there
  is nothing to confirm.
- A dialog asking for something to be filled in, such as a new connection
  or a contact, has its answers at its end, under what it asks: Cancel,
  then its confirming action, a suggested button named for what it does:
  Add, Save, Connect. The confirming button cannot be pressed until what
  is needed is filled in. Cancel and Escape close it, so it has no close
  button.
- A busy dialog holds a spinner and a brief status while an operation that
  blocks the window runs, with an optional Cancel button.

Dialogs and alerts bundle their own scrim over the window under them and
cap tall content inside a scroll view when a maximum height is set.

A dialog of preferences is {{#include values.txt:preferences-width}} wide.
With more than one page, a view switcher over it chooses among them
without requiring app state for the active tab, and optional search
filters its sections and rows in place. The dialog is as large as its
largest page whichever one is shown: switching pages never resizes it, so
the switcher and the close button stay where the pointer left them.

A window narrower than a dialog, with {{#include values.txt:dialog-room}}
to spare on each side, has no room for it in the middle. There the dialog
lies along the window's bottom instead,
{{#include values.txt:bottom-inset}} from the window's sides and bottom and
{{#include values.txt:bottom-radius}} round at the default corner size
(scaling with the window's corner inset and staying concentric with the
window's corners), where a thumb reaches it. It keeps its header and
everything in it, and takes the window's width.

## Alerts

An alert asks one question that has to be answered before going on, or tells
of something that cannot wait. It is a card
{{#include values.txt:alert-width}} wide and
{{#include values.txt:alert-radius}} round: a heading, a sentence or two
under it, and its answers side by side under those, large and of equal
width, {{#include values.txt:answer-spacing}} apart. Its words keep
{{#include values.txt:alert-sides}} from its sides, and its heading
{{#include values.txt:alert-top}} from its top. The first answer has the
focus.

<img src="images/alert-light.png" alt="An alert asking to discard changes, with Cancel and a red Discard, in the light style" width="49%">
<img src="images/alert-dark.png" alt="An alert asking to discard changes, with Cancel and a red Discard, in the dark style" width="49%">

- The heading asks the question or names what happened: "Remove Ana
  Lima?", "Delete All Recordings?".
- The answers say what they do. Cancel stands first; the answer that loses
  something is destructive, the one most asked for is suggested. An alert
  never answers Yes or No.
- In a window too narrow for it, an alert lies along the bottom as a dialog
  does, its answers one over another, each
  {{#include values.txt:bottom-answer}} tall and as wide as the alert,
  {{#include values.txt:bottom-answer-spacing}} apart. The
  answer that loses something is in red letters there, the others filled.
- An alert is for what cannot be taken back. Something that can be undone is
  done at once and reported with an Undo toast.

## Menus

A menu holds actions on what it opened from, as a window menu, an icon's menu
on the dock, or the menu of a file opened at the pointer. It floats as the
toolbar's pills do ([Colour](colour.md)),
{{#include values.txt:menu-radius}} round with
{{#include values.txt:menu-room}} round its items, each
{{#include values.txt:menu-item}} tall, their labels
{{#include values.txt:menu-item-sides}} inside their ends.

- Items are grouped in sections, a line between each, and a section with
  nothing in it is left out.
- An item can carry a check, for something that is on or off; when one is
  checked, every item leaves room for it so the labels line up. Items can
  also carry a leading colour dot before their label, use the destructive
  colour for actions that remove or discard data, or sit in a compact
  horizontal strip for quick icon or emoji picks.
- An item can open a submenu. On a desktop, a submenu opens as a cascading
  popup beside its item (to the right, flipping to the left near the screen
  edge, with its first item lined up with the trigger row). Hovering the item
  opens the submenu after a short delay and keeps it open while the pointer
  travels diagonally toward it; clicking or pressing Right opens it at once,
  Left or Escape closes that level alone, and picking an item closes the whole
  chain. In-place submenu switching (replacing the menu's items with a back
  row at the top) remains available and is used automatically under touch or
  on narrow screens where side-by-side popups would cover their parent.
- Menus stay inside the display's usable area with a small margin from the
  screen edge, flipping away from the pointer on either axis instead of
  sliding under it.
- A label too long for the menu is cut short; a menu does not grow past its
  width for one item.

The first item has the focus as a menu opens, and it shows once the keyboard
is used, so arrow keys move through the items at once and wrap between the
first and last item. A letter moves the focus to the next item starting
with it. A menu opened at the pointer goes when something outside it is
clicked or Escape is struck.

A finger held still on something opens the menu a click of the secondary
button opens there, at the finger, as soon as it has been held long
enough. Lifting the finger leaves the menu open; moving it on instead
carries what it holds, where that can be dragged, and the menu goes. An
app can put what only touch needs in a menu opened this way, as a file
manager's Select, which starts choosing several files by tapping them.

The choices a combo row or a button opens are on a card shaped as a menu
is, {{#include values.txt:popover-radius}} round and at least
{{#include values.txt:popover-least}} wide, beside what opened it. It keeps
{{#include values.txt:popover-room}} round its choices, each
{{#include values.txt:popover-item}} tall with its words
{{#include values.txt:popover-item-sides}} inside its ends. An item and a
choice bend their corners over as far as the card's less that room.
