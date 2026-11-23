# Glass and depth

Glass belongs to the shell: the panel, the dock, the Control Center, Search,
notifications and the shell's menus. It blurs what is behind it, lays a thin
tint over that and has a faint rim inside its edge. Apps are not glass: a
window, its menus and its dialogs are opaque and told apart by shade
([Colour](colour.md)). On a page the blur showed little but the page's own
colour, and each piece of glass was one more blur to draw again every frame
it changed.

A question asked on an app's behalf, such as whether it may use the camera
or share the screen, belongs to that app and is opaque as its dialogs are.
The password asked for a system task is the shell's own and stays on glass
over the dimmed desktop.

Glass can be turned off in Settings. Each part of the shell then falls back
to a solid card of the same shape.

## Tiers

A piece of glass is one of five tiers. The tier sets how far what is behind
is blurred (its frost: how many times what is behind is halved, each time
about doubling the blur's reach) and how strongly it is tinted:

{{#include values.txt:glass-tiers}}

A dialog's glass is tinted strongly enough for body text to read over
anything behind it. The others stay clear, as their words are short and sit
on controls of their own.

The rim inside an edge is {{#include values.txt:glass-rim-light}} on light
glass and {{#include values.txt:glass-rim-dark}} on dark glass; white on
light glass reads as a glare, not an edge.

## What is on

A chosen control set into glass is tinted with
{{#include values.txt:glass-chosen}} of the accent, so the glass still shows
through it. A tile that is on, as in the Control Center, is tinted with
{{#include values.txt:tile-on-light}} of the accent in the light style and
{{#include values.txt:tile-on-dark}} in the dark one. A round symbol lit on
glass takes {{#include values.txt:lit}} of the accent, enough to read over
any backdrop.

## Shadows

Meridian casts only shadows that fall straight down, blurred, in black. In
an app, overlays and what floats over a page cast them: a dialog the
dialogs' shadow, a menu or a toast the menus', a pill or bar over a page the
bars', and a sidebar floating over a narrow window the cards'. A sidebar
docked beside the page is part of the window's layout and casts none. The
shell's glass casts the rest:

{{#include values.txt:shadows}}

A window's corners are {{#include values.txt:window-radius}} round. Its
shadow is two blurred copies of its shape, grown and blurred by these, with a
sharp line one pixel wide round it that keeps its edge clear on a light
background:

{{#include values.txt:window-shadow}}
