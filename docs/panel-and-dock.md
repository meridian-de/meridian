# The panel and the dock

Everything on the panel and in the dock is an applet: added, removed, moved and
set up on the Panel and Dock pages of Settings. An applet can be placed more than
once, each with settings of its own, such as a second clock for another city.

## The panel

### Styles

Settings > Panel has these looks; Floating Bar is the one a panel starts
with:

- Full Bar follows the light or dark style, edge to edge.
- Solid is one color, black to begin with, picked with the color button
  shown while Solid is chosen; its text is white or black, whichever reads.
  It is the one style that never takes glass.
- Floating Islands leaves the bar clear, each lane of applets on an
  island of its own.
- Floating Bar rounds the whole bar and floats it clear of the edges.
- Attached hangs the bar from the top edge, its upper corners curving out
  into the edge.
- Transparent has no bar: the applets sit on whatever is under them,
  their text and icons white over what is dark and near black over what is
  light. Over something about as light as it is dark they stay as they were,
  so they do not flicker.
- App Color fills the bar with the color along the top of the window
  right under it, so that the app's header runs on up to the top of the
  display, its text white or near black by that color. Over the desktop,
  the apps or the overview it is Transparent. Settings shows it only while
  it is set.

Floating Islands, Floating Bar and Attached take a width, from 30% to 100% of
the display, centered. At 100% their sides line up with the edges of tiled
windows. Full Bar, the floating styles and Attached follow the glass setting.

### Laying it out

The Panel page shows the panel's three lanes, left, center and right, each a
list with drag handles. Add Applet opens the list of what can be placed; each
placed applet's menu opens its settings, where it has any, and moves it. Each
display can have a layout of its own: pick the display at the top of the page.
A display with no layout of its own takes the one shared by all.

Reset to Defaults, in the Applets group, puts the default applets back in their
default order, for the display shown, after asking. Applets' own settings stay.

### Applets for the panel

| Applet | What it shows | Settings |
| --- | --- | --- |
| Search | The magnifier that opens Search | |
| Workspace Dots | A dot for each workspace (default) | |
| Workspaces | The shown workspace's apps, with dots for the others | |
| Focused Window | The focused window's icon and name | Icon on or off; the title, the app's name or nothing |
| Clock | The time; opens the calendar | City, for another time zone |
| Privacy Indicators | What records, films or shares the screen | |
| Tray | Apps' status icons | |
| Keyboard Layout | The layout in use, to switch | |
| Control Center | The quick settings and notifications; one only | |
| System Monitor | Processor, memory, graphics, video memory, temperature and network | As numbers or graphs, with or without labels, which readings show |
| Now Playing | The song playing, with its cover and moving bars | The bars, colors from the cover, shown while nothing plays |
| Record | Starts and stops a screen recording | |
| Clipboard | Opens the clipboard history | |
| Keep Awake | Keeps the screen from blanking | |
| On-Screen Keyboard | Brings the on-screen keyboard up and sends it down, shown while it is running | |
| Do Not Disturb | Holds notifications back | |
| Space | Nothing: room kept empty, to keep applets off a camera's hole or a rounded corner | Width, in pixels or percent of the display |

System Monitor's card has more, with graphs, and Now Playing's card has the
controls for the player. Applets that are programs, your own or from a source
you add, are listed too once enabled; see [writing applets](applets.md).

## The dock

### Where it goes

The dock goes along the bottom, the left or the right edge. Settings > Dock
sets it apart for a display wider than tall and for one taller than wide, so a
tablet can keep it along a side held upright and at the bottom once turned. Along a side its icons run down the display, their names and menus
open beside it, and it fits between the panel and the bottom.

### Styles

The dock takes the panel's styles but App Color, set on its own, with its own
color for Solid. Floating Islands is the dock's default. Full Bar and Solid run
along the whole edge; the floating styles and
Attached can too, with Along the Whole Edge, and otherwise are as long as what
is on them, in the middle of the edge. Along the whole edge, the floating
styles end as far in from the display's ends, and from the panel, as tiled
windows do.

### When it shows

Settings > Dock has three modes:

- Always: shown, and windows keep clear of it.
- Dodge: hidden while the window in use, or a tiled window, covers it.
- Autohide: hidden until the pointer reaches its edge.

It never shows over an app in fullscreen. While the apps are open it always
shows, beside their card.

The same page sets the icon size, whether the dock shows only the apps with
windows on the workspace shown, whether minimized windows keep drawing in their
pictures, whether Downloads is among the folders, and magnification: off by
default, icons grow under the pointer when it is on (1.75 times unless set
otherwise).

### Applets for the dock

Out of the box the dock holds Show Apps, Apps, a separator, Minimized Windows,
another separator, Now Playing, another separator, Folders, Drives and Trash.

The Dock page lists its applets in three parts, Start, Center and End, as the
panel's lanes are, with the same menu to move one to another part. A dock
along its whole edge puts the start's applets at its start, the end's at its
end and the center's in the middle, so the apps can sit at one end and Show
Apps at the other; a shorter dock runs the three together.

| Applet | What it shows |
| --- | --- |
| Show Apps | Opens the apps on Search's card; its icon can be changed in its settings |
| Apps | The pinned apps, then the running ones; with Show Running Apps off in its settings, only the pinned ones |
| Separator | A line between applets; place as many as you like |
| Space | Room kept empty, its width in pixels or percent of the display |
| Minimized Windows | A live picture of each minimized window |
| Folders | Downloads and folders of your choice, each opening to what is newest in it |
| Drives | The drives plugged in, ejected from their menu |
| Trash | What was thrown away, to open or empty; files dropped on it go there |
| System Monitor | Its readings in place of an icon |
| Now Playing | The song playing, as a pill |

A separator is not drawn at either end of the dock, next to another one, or
next to an applet that shows nothing.

Inside Apps, drag icons to reorder pinned apps, drag an app from the apps
onto the dock to pin it, and drag a pinned app off the dock to unpin it.
Right-click an icon for its menu. Applets themselves are moved only in
Settings.

Without Minimized Windows placed, a window minimizes into its app's icon. Its
settings decide whether an app that cannot open another window leaves the dock
while all its windows are minimized.

Without Apps placed, windows minimize toward Minimized Windows or the middle of
the dock, and an app dropped on the dock is refused.
