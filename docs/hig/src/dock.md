# The dock

The dock holds the apps kept at hand and the running ones, and applets of
its own: Show Apps, the minimized windows, folders, drives and the Trash.
Everything on it is an applet, added and moved on the Dock page in
Settings; on the dock itself, apps are dragged to reorder, pin and remove
them.

## Where it is and when it shows

The dock runs along the bottom, left or right edge, chosen apart for a
display held wide and one held upright; it starts along the bottom. It shows
always, hides while tiled windows take its room, or hides until the pointer or a
finger brings it, as set. It never shows over a fullscreen app, and goes
while the Control Center's card reaches down to it.

## Look

The dock has the panel's styles, all but App Color. Its default is Floating Bar: a plate the
size of its icons, {{#include shell-values.txt:dock-radius}} round. In any
style it can span its whole edge, its applets set at its start, middle or
end.

Its icons are {{#include shell-values.txt:dock-icons}}. When they do not fit
along the display, they shrink, and growing near the pointer is limited so
the icons at rest stay large enough to hit.

An icon taken up keeps its place while the pointer stays near, so the dock
does not close up and open again as a drag starts.

## The app grid

Show Apps opens the app grid over the display: every installed app, its icon
{{#include shell-values.txt:grid-icons}} across, on pages, with folders. The
dock shows over the grid however it hides otherwise, and an app dragged from
the grid onto the dock is pinned there.
