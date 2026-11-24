# Icons

Meridian has two kinds of icon. A symbolic icon is a drawing in one colour,
the colour of the text beside it: it sits on a button, in a row, in a menu or
in the panel, and changes colour with the text when the style or the state
changes. A full-colour icon stands for a thing of its own, such as an app, a
folder, a file or a device, in the dock, among the apps and in the file
manager.

An icon on a control is symbolic. An icon for something the person opens,
keeps or plugs in is in colour wherever that thing is shown as itself, in a
list of files as much as among the apps.

## Symbolic icons

A symbolic icon is drawn on a grid of
{{#include icon-values.txt:symbolic-grid}}, in strokes
{{#include icon-values.txt:symbolic-stroke}} wide with round ends and round
joins; a dot or another small part is filled, and a rounded shape has the
continuous corners windows have. From
{{#include icon-values.txt:symbolic-large-grid}} on the layout the same
drawing stands on a grid of that side, its strokes as wide in that grid's
units, so that a larger icon gets finer rather than heavier: a 32 px icon
has 2 px lines, not 3. The drawing keeps
{{#include icon-values.txt:symbolic-margin}} clear of the grid's edges and
its separate parts a unit apart, so that they stay apart at small sizes. Every
symbolic icon has the same weight: one that looks small is drawn larger on
the grid, never with thicker strokes.

A drawing reads as what it stands for and as nothing else. Two dots over a
curve read as a face, whatever they were drawn for, and a line rising into an
open ring reads as the power button.

A state that is turned off, such as a muted microphone or Wi-Fi switched
off, is the icon at full strength with a slash across it and a gap a unit
wide cut round the slash. A faint icon would read as one that cannot be
used.

An icon that shows a level, such as Wi-Fi strength, a battery's charge or
the volume, is one drawing whatever the level: the parts the level does not
reach are drawn at 30% of the ink, so the icon keeps its outline and nothing
jumps as the level changes.

## Full-colour icons

Full-colour icons are drawn on a grid of
{{#include icon-values.txt:colour-grid}}. They are flat, in two tones of
one hue, the back a step darker than the front, with no gradient, rim or
shadow. No tone is near white or near black, so one drawing keeps its edge
in the light style and the dark without being outlined. Folders, and the
places of the file manager, are in the accent and follow it when it
changes, their emblem a pale tint of it on the front. Devices are drawn
from the front in a mid graphite, the body darker than the face, their
screens in the accent. A file is a page tinted by its type, the fold a
darker tint and the type's mark in a deep tone of the same hue.

A drawing fills the guide for its shape, about the middle of the grid:

- a square, {{#include icon-values.txt:guide-square}}
- a round shape, {{#include icon-values.txt:guide-circle}}
- an upright shape, such as a page or a phone,
  {{#include icon-values.txt:guide-portrait}}
- a wide shape, such as a folder or a laptop,
  {{#include icon-values.txt:guide-landscape}}

A square is drawn smaller than a circle because it covers more of its box,
and the two then look the same size side by side.

Full-colour icons are drawn again for two small sizes, as the large drawing
turns into a block of colour when it is shrunk that far. At
{{#include icon-values.txt:middle-size}} the drawing is simpler and a
folder's emblem or a file type's mark is set pixel by pixel, as a shrunk
one blurs into a blot.
At {{#include icon-values.txt:small-size}} a folder or a place shows its
symbolic drawing in the accent, a device its own in a mid grey, and a file a
small page in its type's colour with the mark on whole pixels. The large
drawing is shown from {{#include icon-values.txt:colour-from}} up. The sizes
are those of the layout, whatever the display's scale: on a display at twice
the scale an icon at the small size keeps its own drawing, drawn twice as
large, so that it looks as it does at the first scale.

## Emblems and marks

A folder's emblem and a file type's mark are drawn alike, so that a thing
looks the same on either. Their masses are solid. A detail inside one, the
door of a house or the play sign in a frame, is cut out of it, the cut
{{#include icon-values.txt:emblem-cut}} wide and showing the ground through
it. A part that is a line, a stem or a handle, is
{{#include icon-values.txt:emblem-line}} wide with round ends. Nothing is
finer than a cut: a thin outline in a pale tone on the accent fades at 32
and 48 px, where a solid shape still reads.

An emblem fills a guide for its shape about the middle of the folder's
front, the icons' own guides made smaller:

- a square, {{#include icon-values.txt:emblem-square}}
- a round shape, {{#include icon-values.txt:emblem-circle}}
- an upright shape, {{#include icon-values.txt:emblem-portrait}}
- a wide shape, {{#include icon-values.txt:emblem-landscape}}

A file type's mark is the same drawing
{{#include icon-values.txt:mark-scale}} times as large, about the middle of
the page below its fold.

One meaning has one picture. A place and a file type that mean the same
thing share theirs: an archive is a box with its lid, as a folder or as a
file, and a picture is a frame with a hill and the sun. The pixel drawing at
{{#include icon-values.txt:middle-size}}, the drawing at
{{#include icon-values.txt:small-size}} and the symbolic icon show the same
picture each in its own way, so that a folder does not change what it
shows as it grows.

Devices keep their two tones of graphite, and their details keep to the
same sizes: a line drawn on a body is as wide as an emblem's lines, and a
groove or a seam as wide as a cut.

## App icons

An app's icon is a silhouette of its own, flat in two tones as the theme's
icons are and without a tile behind it, so that it keeps to the shape
guides and stands on light and dark alike. Each app installs its icon under
its app ID into the hicolor theme from its own source; Meridian's icon theme holds no app icons, so an
app's icon is the same whichever theme is picked. An app also installs a
symbolic icon, its app ID followed by `-symbolic`, for the places that show
apps in one colour.
