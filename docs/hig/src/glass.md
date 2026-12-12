# Glass and depth

Glass belongs to the shell: the panel, the dock, the Control Center, Search,
notifications and the shell's menus. It blurs what is behind it, lays a thin
tint over that and has a faint rim inside its edge. Apps are not glass: a
window, its menus and its dialogs are opaque and told apart by shade
([Color](color.md)). On a page the blur showed little but the page's own
color, and each piece of glass was one more blur to draw again every frame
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

Every free edge of glass carries an optical rim drawn by the glass shader: a
delicate outer grazing edge and a thin directional specular highlight brightest
along the top edge with a softer bounce opposite. Edges that meet the edge of
the display, a flare or a fade omit the rim.

## Clarity, refraction and tint

Settings sets three more things about all glass. Clarity, from frosted to
clear, blurs what is behind less and lets more of its brightness through;
white text over clear dark glass still reads at 4.5:1, and dark text over
light glass at 6:1.

Refraction bends what is behind along the edges of glass, each color bent
a little apart from the others. By default the edge shows what lies further
in, drawn out across a band a quarter of the glass's shorter side deep,
from 4 to 20 pixels; at full refraction its outermost pixel shows what lies
nearly half the band's depth in, and what the band shows stays in order
from the edge inward. With Bend Outward the edge shows what lies just
outside the glass instead, compressed into a band a fifth of the shorter
side deep, from 4 to 14 pixels, reaching about one and a half times the
band's depth past the edge at full refraction. At no refraction, glass is
seen straight through. An edge that meets the edge of the display, a flare
or a fade runs on into it and bends nothing, and neither does a region an
app asks to have blurred.

Tint with Accent (on by default at 50% strength) lays a little of the accent
over the glass's tint, slight even at full strength. Over dark glass the accent
is darkened, and over light glass lightened, as far as the glass keeps what is
behind it, so text reads on tinted glass as it does on plain glass. Rims and
text stay neutral.

## What is on

A chosen control set into glass is tinted with
{{#include values.txt:glass-chosen}} of the accent, so the glass still shows
through it. A tile that is on, as in the Control Center, is tinted with
{{#include values.txt:tile-on-light}} of the accent in the light style and
{{#include values.txt:tile-on-dark}} in the dark one. A round symbol lit on
glass takes {{#include values.txt:lit}} of the accent, enough to read over
any backdrop.

## Shadows

Meridian casts only shadows that fall straight down, blurred, in black. Surface
shadows are off by default and can be enabled in Settings. When enabled in an
app, overlays and what floats over a page cast them: a dialog the dialogs'
shadow; a menu, a popover, a tooltip, a toast, a pill or bar over a page and a
sidebar docked beside it the bars'; and a sidebar floating over a narrow window
the cards'. The shell's glass casts the rest:

{{#include values.txt:shadows}}

A window's corners are {{#include values.txt:window-radius}} round. Its
shadow is two blurred copies of its shape, grown and blurred by these, with a
sharp line one pixel wide round it that keeps its edge clear on a light
background:

{{#include values.txt:window-shadow}}
