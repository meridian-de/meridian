# Colour

Meridian has a light and a dark style, and the person picks an accent
colour. An app is drawn in both styles and in any accent; it names colours by
their part, such as the accent or a card's background, and the style says
what they are.

## The accent

The accent marks what is chosen or most asked for: the suggested button, a
switch that is on, a selected row, the focus ring. A session starts in
{{#include values.txt:accent-default}}, and the person can pick any of these,
or one taken from their wallpaper:

{{#include values.txt:accents}}

Text in the accent uses its standing-alone shade, made lighter or darker from
the accent so that it reads on the window's background in either style.

## Signal colours

Four colours carry a meaning of their own. Each has a fill, for a button or a
badge, and a shade that stands alone, for text and symbols on the window's
background:

{{#include values.txt:signals}}

Destructive marks an action that loses something, such as deleting or
leaving; it is not for errors. Error marks what went wrong, warning what
needs attention soon, and success what was done.

## Surfaces

{{#include values.txt:surfaces}}

A window and its dialogs share a background. Card lists and other cards stand
on it, lighter in the light style and lifted by a lighter fill in the dark one.
A window's sidebar is a shade apart from its page.

## Quieter text

Text that matters less than what is around it, such as a row's subtitle or a
caption, is drawn in {{#include values.txt:dim}} of its colour. What cannot
be used right now is drawn at {{#include values.txt:disabled}}, and does not
answer the pointer.

## Controls

A control is filled with a share of the colour drawn on it, and the share
grows under the pointer and as it is pressed. A control set into glass is
filled more lightly, for the glass to show through; a row of a card list is
not filled at all until the pointer is over it:

{{#include values.txt:control-shades}}

The view with the keyboard's focus has a ring
{{#include values.txt:focus-ring-width}} wide inside its edge, in
{{#include values.txt:focus-ring-accent}} of the accent. Selected text is
drawn over {{#include values.txt:selection-accent}} of the accent.

## Avatars

A person without a picture is shown by their initials on one of
{{#include values.txt:avatar-colours}} colours, each shading down from a
lighter to a deeper tone. The name picks the colour, so the same person has
the same colour in every app.
