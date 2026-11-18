# The Control Center

The Control Center holds the settings changed often: connections, sound and
brightness, the dark style, Do Not Disturb, power, and the notifications
under them. It opens from its button on the panel, from a click or a tap on
the panel where there is no applet, or from a finger swiping down from the
top edge. On a desktop it is a card
{{#include shell-values.txt:card-width}} wide and
{{#include shell-values.txt:card-radius}} round, opening at once; on a phone
it takes the whole screen under the panel.

## Tiles

The controls are tiles on a grid of {{#include shell-values.txt:card-columns}}
columns. A tile is small (one column, its icon alone), medium (two columns,
icon, title and subtitle), large (two columns by two rows) or wide (every
column). Tiles go in the order kept, each into the first room it fits, so a
control whose service is missing leaves no hole.

On the card a tile is {{#include shell-values.txt:card-tile}} tall and
{{#include shell-values.txt:tile-radius}} round, its corners bending over as
far as the card's less the room around the tiles, with a round icon
{{#include shell-values.txt:card-circle}} across; over a phone's
whole screen it is {{#include shell-values.txt:whole-tile}} tall, for a
thumb. A name too long for its tile is cut short; names are kept short
instead of the card growing to fit them.

- A tile that is on is tinted and its circle lit with the accent. A small
  tile is a pill across its column, lit whole while on.
- Pressing the circle switches the control. Pressing the rest of a tile
  with a title opens its page in place, with a way back.
- A long press or a right-click on a tile opens its page in Settings.
- Brightness and volume are the only sliders, each a level slider: the tile
  is the bar, the name of what it sets inside it. The volume's symbol mutes
  it, and an arrow at its end opens the outputs and each app's volume.

The tiles show on pages of {{#include shell-values.txt:card-rows}} rows,
turned by a sideways swipe, the wheel or a touchpad. The card always opens
on its first page.

## Editing

The pencil along the card's top turns editing on, and Done turns it off.
While editing, tiles are dragged to new places, the others gliding out of
their way; a badge at a tile's corner takes it off, another changes its
size, and Add Controls brings back those taken off. Held at the card's side,
a tile turns the page.

Reset, beside Add Controls, puts back the default tiles. Its first press
arms it, turning it red, and a second press within
{{#include shell-values.txt:reset-armed}} resets; otherwise it goes back as
it was.

Tiles that run commands are made in Settings, since the card does not take
typed text.

## Along the top

The battery and its level stand at the start of the card's top row, then the
screenshot, edit, Settings, Lock and power buttons. Notifications follow the
tiles as rows under a heading with Clear All.
