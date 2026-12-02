# Sizes and layout

Sizes on these pages are logical pixels. A display's scale turns them into
the screen's own pixels, so a button is as large to the finger on a phone at
scale 2.5 as it is to the pointer on a desktop at scale 1.

## Narrow and wide

A window narrower than {{#include values.txt:split-width}} is laid out as a
phone: one page at a time, a list's page pushed over the list. From that
width on, the list or the sidebar stands beside the page as a panel at the
window's side. The panel takes a share of the window's width within bounds,
wider for a list than for a sidebar:

{{#include values.txt:panel-widths}}

A page keeps at least {{#include values.txt:page-least}} beside an info
sidebar at the window's other end; narrower, the info sidebar floats over the
page instead of standing beside it.

## A page's column

On a wide window, a page's content does not stretch across it: sections of
settings, a form or a contact's details stand in a column that grows to
{{#include values.txt:content-most}} at most, in the middle of the page,
{{#include values.txt:page-sides}} in from its sides. On a narrow window the
column takes the whole width, less
{{#include values.txt:narrow-page-sides}} at each side.

Sections stand {{#include values.txt:section-spacing}} apart, with the same
room at the page's top and bottom; what is inside a section, its title, its
description and its list, stands {{#include values.txt:in-section-spacing}}
apart. A section's title is always over what it holds.

## Forms

A page of settings is a form, and it is laid out the same way at every width,
so that a page looks the same however wide its window is. Each row's title
is at its start, its description under the title, and its control at the
row's end. A switch, a menu or a button takes the width it needs. A
control that stretches, a slider or a field, is
{{#include values.txt:control-width}} wide on every page, so sliders and
fields line up from row to row and from page to page; what belongs to it,
as a mute button before a volume, stands before it. Pictures, buttons and
cards in a section line up with the rows' titles. Pictures with varied
aspect ratios keep their natural proportions inside a maximum width and
height, reading PNG, JPEG (including EXIF orientation),
WebP, and GIF dimensions directly from the header before decoding finishes.

Only where a window is too narrow for a slider or a field beside its title
do the sliders and fields of the whole page go under their titles, each
{{#include values.txt:stacked-gap}} under it and as wide as the row.
Switches and menus stay at their rows' ends.

## Roundness

How round a part is follows from how large it is and what it holds:

{{#include values.txt:radii}}

Corners are continuous: the curve eases into the straight sides rather
than meeting them as a quarter circle does, bending over
{{#include values.txt:corner-span}} the radius along each side, which cuts
about as deep as a round corner of that radius. Where the corners would
bend past half the shorter side, all four shrink together. Controls,
buttons, fields, switches, checks, slider knobs, tooltips, toasts, banners,
avatars, swatches, and floating panels all use continuous squircle corners
scaled by the configured corner size, capping at full squircle span rather
than snapping to circular ends (Simple Corners reaches circular ends at
Largest). Only semantic circles (radios, a window's own buttons, and small
indicator dots) stay circular at every corner size. A group holding rounded
parts keeps its corners concentric with them so the gap between the two
edges stays even: a toggle group round its toggles, a capsule round its
buttons, a switch track round its thumb.

## The toolbar

The toolbar over a page is {{#include values.txt:toolbar}} tall at the default
corner size, growing and shrinking with the configured corner inset so its
pills align with the side panel at every corner size. Its pills are
{{#include values.txt:capsule}} tall, {{#include values.txt:toolbar-sides}} in
from the window's edges at the default corner size, and
{{#include values.txt:toolbar-spacing}} apart. A capsule, on the toolbar or
elsewhere, keeps {{#include values.txt:capsule-room}} round its small buttons
and between them, so a button lit under the pointer stays clear of a chosen
one beside it.

## Touch

Buttons come in three heights:

{{#include values.txt:buttons}}

Regular buttons are the default. Large ones are a dialog's answers and a
page's main action, and small ones are for toolbars and capsules, where they
sit beside the window's own buttons. Rows are at least
{{#include values.txt:row}} tall under a pointer.

An app follows the input it was last used by. Once a finger touches it,
its rows grow to 56 px in all, its menu items to 44 px, its switches to
46 by 28 px and its sliders' knobs to 24 px, and they go back to their
pointer sizes as soon as the pointer is used again.
