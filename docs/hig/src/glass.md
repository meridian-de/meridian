# Glass and depth

Glass is a layer for what floats over content: the panel, the dock, menus,
the Control Center, an app's capsules, pills and floating buttons. It blurs
what is behind it, lays a thin tint over that and has a faint rim inside its
edge. Content is never glass: a list, a page or a message is drawn on the
window's own background, and glass floats over it.

Glass can be turned off in Settings. Each part then falls back to a solid
card of the same shape, so an app's look still holds without it.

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

Meridian casts only shadows that fall straight down, blurred, in black:

{{#include values.txt:shadows}}

A window's corners are {{#include values.txt:window-radius}} round. Its
shadow is two blurred copies of its shape, grown and blurred by these, with a
sharp line one pixel wide round it that keeps its edge clear on a light
background:

{{#include values.txt:window-shadow}}
