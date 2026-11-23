# The panel

The panel runs along the top of each display. It holds applets: the
clock, the workspaces, the window in front, the tray, Search, the Control
Center and anything else placed there. Each display has a layout of its own,
in three lanes, start, middle and end, arranged on the Panel page in
Settings, by dragging or from each applet's menu, so it can be arranged by
keyboard as well.

## Styles

The panel takes one of these looks, Floating Bar unless another is chosen:

- Bar: a bar across the display in the window colour of the light
  or dark style.
- Solid: a bar in one colour of its own, black to begin with, its text
  white or black by contrast. Solid is never glass.
- Floating Bar: a bar that floats clear of the display's edges.
- Floating Islands: an island for each lane.
- Attached: a bar hanging from the top edge, its top corners curving out
  into it.
- Transparent: no plate at all; its text and icons are white over what
  is dark under them and near black over what is light.
- App Color: over an app the colour of the app's top rows under it, and
  Transparent over the wallpaper. It is a phone's style, and its default
  there; elsewhere it is not offered. The dock has every style but this one.

Whatever its look, a press on the panel where no applet is opens the
Control Center.

Bar, Floating Bar, Floating Islands and Attached are glass while glass
is on, and the window colour of the style in use while it is off.

## Size

The panel is {{#include shell-values.txt:panel-height}} tall. A taller
panel is easier to hit with a finger; its icons and text keep their size, and
its buttons take the whole height, so a press anywhere in that height hits
them.

A floating or attached panel is {{#include shell-values.txt:panel-width}}
wide, centred. At the full width its sides line up with the edges of tiled
windows. It never cuts its applets off: narrower than they need, it widens
just enough.

## Short of room

When the applets do not fit even across the whole display, those nearest
the middle of each lane leave for a button with three dots at the lane's
inner end, whose card holds them as the panel would. Search, the Control
Center, the privacy indicators and the workspaces always stay, and so does
Record while a recording runs. Nothing on the panel becomes unreachable.

## What is on

Keep Awake, Do Not Disturb and the on-screen keyboard sit on a pill filled
in the accent while they are on, and say so to screen readers, since an
icon tinted alone is hard to tell on glass. Something recording or sharing
the screen is always shown: by the privacy applet, or by the Control
Center's button where that applet is not placed, and over a fullscreen app
by a small chip of its own.

## Space

An empty applet, Space, keeps the others off a camera hole or a screen's
rounded corner. Its width is set in pixels or as a share of the display.
