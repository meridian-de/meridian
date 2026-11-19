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
{{#include values.txt:content-most}} at most, at the page's start beside the
sidebar, {{#include values.txt:page-sides}} in from the page's sides. On a
narrow window the column takes the whole width, less
{{#include values.txt:narrow-page-sides}} at each side.

Sections stand {{#include values.txt:section-spacing}} apart, with the same
room at the page's top and bottom; what is inside a section, its title, its
description and its list, stands {{#include values.txt:in-section-spacing}}
apart.

## Forms that fit

A page of settings is a form, laid out by what fits in the window. While
every row fits so, the titles stand in a label column as wide as the longest
of them and {{#include values.txt:label-room}} more, kept between
{{#include values.txt:label-column}}, and each control comes
{{#include values.txt:label-gap}} after it; a row's description sits under
its control. Where one row would not fit, every row goes back to its title at
its start and its control at its end, the description under the title. A
wide control such as a slider fills what is left of the row, up to its own
width.

With room for more, the group headings move into a column of their own,
{{#include values.txt:headings-column}} wide and
{{#include values.txt:headings-gap}} before the groups, once every control
keeps at least {{#include values.txt:controls-least}} beside its title. The
page's column then grows past {{#include values.txt:content-most}} as far as
its widest row asks. The fit is decided once for the whole page, so the
titles of every group line up, and rows are tighter under a pointer than on
touch, so a window used by touch falls to the narrower layout sooner.

Rows that list things rather than set them, such as a list of apps with a
button to remove each, stay as wide as the page.

## Roundness

How round a part is follows from how large it is and what it holds:

{{#include values.txt:radii}}

Corners are continuous: the curve eases into the straight sides rather
than meeting them as a quarter circle does, bending over
{{#include values.txt:corner-span}} the radius along each side, which cuts
about as deep as a round corner of that radius. Where the corners would
bend past half the shorter side, all four shrink together. A part rounded
all the way along its ends, a pill or a circle, keeps round ends.

Buttons, switches, checks and radios, tooltips, toasts, banners, the pill of
actions, avatars and a window's own buttons are round all the way along
their ends. A group holding round things is as round as they are and the
room round them, so the gap between the two edges stays even: a toggle group
round its toggles, a tab bar round its tabs.

## The toolbar

The toolbar over a page is {{#include values.txt:toolbar}} tall, with
{{#include values.txt:toolbar-sides}} at its ends and
{{#include values.txt:toolbar-spacing}} between what is on it. A capsule
holding small buttons, elsewhere than on the toolbar, keeps
{{#include values.txt:capsule-room}} round them.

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
