# Windows

## Where a window opens

A new window opens in the middle of its display. On the Behavior page it can
cascade instead, down and across from the window in use; a cascaded window that
would cross the display's edge opens in the middle after all.

Meridian remembers each app's last window size, and whether it was maximized,
across openings and restarts; windows that set an `xdg-toplevel-tag` keep their
own size and maximized state separately from untagged windows and other tags of
the same app. A window opens at that size, and maximized when the last one
matching it was and no other matching window is open. Where it was is never
kept. Dialogs, picture-in-picture windows and X11 windows keep nothing, and a
kept size never goes past what the window allows.

A [window rule](#window-rules) can give an app a size and a place of its own,
which win over all of this.

## Moving and resizing

Drag a window by its titlebar, or anywhere with Super held. A window can go past
every edge of its display, the top included, under the panel; Super and a drag
on its content brings it back from there.

Resize from any edge or corner, just outside the window, where Meridian keeps
an invisible border. Super and the right button resize from anywhere in the
window, by the corner of the quarter the pointer is in, and Super and the middle
button open the window menu. A switch on the Behavior page swaps the two
buttons.

A right-click on the titlebar also opens the window menu.

## Maximizing, tiling and fullscreen

- Maximize with the titlebar's button, a double-click on the titlebar,
  Super+Up or Alt+F10. Super+Down or Alt+F5 puts it back.
- Tile a window by dropping it at a side of the display to cover half of
  it, at a corner for a quarter, or at the top to maximize it; or with
  Super+Left and Super+Right. Edge tiling can be turned off on the Behavior
  page.
- Snap layouts: rest the pointer on a window's maximize button and the
  ways it can lie on its display show under it, halves, thirds and quarters.
  Click a part to put the window there.
- Fullscreen with Super+F, three fingers spread apart on a touchpad or
  a touchscreen, or as the app asks. Three fingers pinched together, or
  Super+F again, put it back.
- Minimize with the titlebar's button or Super+H. Windows pour into the dock
  with the magic lamp effect by default, or shrink into it when Scale is chosen
  in Settings > Appearance.

Tiled windows keep room between them and around them, 8 pixels each by default,
set on the Behavior page. A maximized window keeps that room too, with its
corners and shadow, while tiles keep room around them; with no room, it touches
the edges, square. A window maximized from a tile goes back to that tile when
put back; dragged away, it floats at its own size again.

Maximizing, tiling, picture-in-picture and fullscreen all reshape a window the
same way: once its app has drawn at the new size, it grows or shrinks from
where it was into its new shape, and its old picture, stretched along, fades out
over it.

## Showing the desktop

Super+D moves every window of the shown workspaces aside, off the nearest edge
of its display. Super+D again, opening a window or focusing one brings them
back.

## Picture-in-picture

The small video windows browsers open, known by their titles, stay above the
other windows on every workspace, in a corner of the display. Let go anywhere,
one goes to the nearest corner.

## The scratchpad

The scratchpad is a hidden workspace shown over the current one, on the display
with the pointer, with glass behind it. Super+` calls it up and sends it away;
Super+Shift+` sends the focused window into it, or back out. It holds any
number of windows, floating.

While it is up the rest of the desktop is out of reach: the panel and the dock
stay under its glass, and Search, workspaces and the overview do
not answer. A click on its glass sends it away. What types into its windows
(emoji, clipboard history), the volume and brightness keys, screenshots and
locking still work. An empty scratchpad does not come up.

## Terminal swallowing

Off by default; a switch on the Behavior page turns it on. A window opened by
a program started from a terminal then takes the terminal's place, its tile or
its floating frame, and gives it back when it closes.

## Asking for attention

An app asking to come to the front without you having just used it, such as a
chat app with a new message, is not raised and never takes the keyboard.
Instead its icon in the dock, its workspace in the overview and the panel's
workspace dots are marked until you go to it. A request that comes from
something you just did in the window with the focus raises the window as it
asks.

## Shadows, corners and titlebars

Meridian draws every window's shadow and rounds every window's corners at one
radius. Apps are told their windows are tiled on all sides, so those that
honor it (GTK, libadwaita, web browsers and other apps) draw
square, with no shadow of their own. What an app still draws outside its window
is cut away. Maximized, fullscreen and tiled windows without room around them
are square.

Apps that ask for a server-side titlebar get Meridian's own header bar, drawn
as the toolbar of Meridian's own apps: in the window color of the style, with
the same small round buttons, dimmer while the window is not in use, and the
title at its start. Its buttons show only Close at the right by default; their set and side are
chosen in Settings > Appearance.

## Window rules

Rules on the Window Rules page of Settings act on windows as they open. A rule
matches by:

- app ID, the whole ID in any case, as `org.example.Chat`;
- title, found anywhere in the window's title;
- tag, the name an app gives a window that stays as its title changes;

each left empty to match anything, and does whatever it has of:

- send the window to a workspace;
- open it at a size, at a place, or maximized;
- keep it above other windows, or on every workspace;
- make it partly transparent (never below 10%);
- give it Meridian's titlebar or none, whatever the app asks;
- give it shadow and corners or none, for launchers with ornate edges;
- keep it out of screenshots, recordings and screen sharing, as for a
  password manager.

The rule form can pick an open window to fill in its app, title and tag.
`meridian rule` lists the rules and which windows each matches.

The rules are kept in `~/.config/meridian/window-rules.toml`, in the order
they apply, a later rule winning where two matching a window both say:

```toml
# ~/.config/meridian/window-rules.toml
[[rules]]
app-id = "org.example.Chat"
workspace = 2
width = 800
height = 600
above = true

[[rules]]
title = "Picture-in-Picture"
sticky = true
opacity = 0.9
titlebar = false
```

A rule takes `app-id`, `title` and `tag` to match by, and `workspace` (from
one), `width` and `height`, `x` and `y` (from the top left of what the
display leaves windows), `maximized`, `above`, `sticky`, `opacity` (below
one), `titlebar`, `shadow` and `hidden-from-captures` for what it does.

## X11 apps

X11 apps run in Xwayland, which Meridian starts and manages itself, so games
get the same frame pacing, variable refresh rate and tearing control as Wayland
apps. Their windows get the shadow and corners every window gets; a launcher
with clear edges can be left bare with a rule. Xwayland draws at the largest
display scale and Meridian shows its buffers pixel for pixel, so X11 apps are
sharp; one that reads neither `Xft.dpi` nor `GDK_SCALE` looks small on a scaled
display.
