# The floating look

An app's window has no bars across it. The content fills the window from edge
to edge, and the controls sit on separate pieces of glass that float over it:
a capsule of actions at the top, tabs on a pill or a search field at the
bottom, a back button in a corner. Glass is for these pieces only; content
itself is never made of glass.

## A page

A page that the app opens on, a root page, starts with a large title at its
top, in the large title font ({{#include values.txt:large-title}} tall). As
the page scrolls, the title moves onto the toolbar in the title font and the
large row scrolls away with the content.

The toolbar is {{#include values.txt:toolbar}} tall. It is not a bar: what is
on it floats. The page's actions sit in a glass capsule at its end, together
with the main menu, and a pushed page has its back button at its start.
Content scrolling under the toolbar fades out over
{{#include values.txt:toolbar-fade}}, so no words sit unreadably under the
glass, and it does the same at the bottom edge under the bottom controls.

A page the person went to from another one, a pushed page, has a back button
at its top left. Where the page is about one thing, such as a contact, a
capsule in the middle of the top shows what it is about: an avatar and a name.

## The bottom of the screen

The bottom holds what the thumb presses most. A page with several views shows
them as tabs on a floating pill there. A list shows its search field there,
with the main action, such as writing a new message, beside it. A
conversation's composer floats at the bottom too: an attach button beside a
field that holds the send button.

## Turned and wide

When a phone is turned on its side, a list and the page opened from it stand
side by side, the title takes one line, and each pane keeps its own bottom
controls at its own bottom.

In a window on a desktop, a list or a sidebar is a panel at the window's
side: inset from the window's edges, as round as the window, with the
window's own buttons as small circles in its top row. The page opened from it
keeps a readable width in the middle of the room that is left. [Sizes and
layout](layout.md) gives the widths.

## Corners

Floating pieces keep clear of the window's corners. In a window on a desktop,
what floats in a corner, such as a back button or the window's own buttons,
stands {{#include values.txt:corner-room}} from it, and the side panel, inset
{{#include values.txt:panel-inset}} from the window's edges, is
{{#include values.txt:panel-radius}} round to match a window's
{{#include values.txt:window-radius}} corners.
