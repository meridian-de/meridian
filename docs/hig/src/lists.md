# Lists

Settings, a contact's details and most forms group their rows into rounded
blocks on the window's ground: a subtle tonal fill softly tinted with the
session accent (in the same shade family as the sidebar, slightly softer in
the light style), a 1 px hairline rim, {{#include values.txt:list-radius}}
continuous corners, full-bleed 1 px dividers between rows, and a soft drop
shadow when shadows are enabled.
Only the first and last rows round the block's outer corners, and a row
that does something fills under the pointer inside that shape. Boxed blocks
are the default everywhere, including inside dialogs; an unboxed list is
reserved for specific surfaces such as a list placed directly on a sidebar
panel. On a part of the shell's glass, a list is set into that glass, with
a line between each row.

<img src="images/phone-light.png" alt="Two groups of rows on a narrow window: plain rows, then rows holding a switch, a combo, a number and an expander, in the light style" width="49%">
<img src="images/phone-dark.png" alt="Two groups of rows on a narrow window: plain rows, then rows holding a switch, a combo, a number and an expander, in the dark style" width="49%">

## Rows

A row is at least {{#include values.txt:row}} tall, with
{{#include values.txt:row-sides}} at its sides and
{{#include values.txt:row-spacing}} between what is side by side in it. Its
title says what it is, in title case; a subtitle under it, dimmed, says more
in a sentence, and is left out when there is nothing to add. Titles and
subtitles are shown as written, never read as markup.

A row that does something is filled under the pointer and while pressed. The
whole row is the target, so a switch at its end flips wherever the row is
pressed.

Rows come in kinds by what is at their end:

| Row | Shows | Pressed, it |
| --- | --- | --- |
| List row | what the app puts before and after the title, such as an icon | does what the app gives it, such as opening a page |
| Switch row | a switch | flips the switch |
| Combo row | the chosen one of several, with an arrow | opens the choices |
| Entry row | a field beside its title | takes the focus |
| Spin row | a number with a button down and a button up | steps the number with its buttons, or takes one typed |
| Expander row | a disclosure chevron and its subtitle, telling what is under it | shows or hides the rows under it |
| Progress row | a title, optional value label, and a progress or level bar beneath | shows a task's progress or a resource's fullness |

The rows an expander row opens show under it inside the same group, set in
from it. By default the expander keeps its open state in the retained tree;
an app can control it when another part of the window depends on it. An
expander row can carry a switch as well: then it shows whether what is
under it applies at all, and it does not open while the switch is off.

Each kind is described with its control in [Controls](controls.md).

## Sections

Rows are gathered in sections, each a grouped block under a title and,
where needed, a description, the title set apart by its weight and lined
up with the rows' titles. Something that acts on the whole section, such
as an Add button, goes at the end of its title. Sections stand
{{#include values.txt:section-spacing}} apart without a rule between them,
since each block's rim separates its group, and a section's title,
description and block stand {{#include values.txt:in-section-spacing}}
apart.

A page of sections stands in one column that grows to
{{#include values.txt:content-most}} and no wider, so a wide window does not
stretch a row's title away from its switch.

## Reordering rows

Rows that a person can reorder carry a leading grip handle
(`list-drag-handle-symbolic`) at the start of the row, leaving the rest of
the row free for clicks and touch scrolling. The handle shows a grab cursor
at rest and a grabbing cursor while dragging.

Grabbing the handle lifts the real row into an elevated card scaled
slightly above the list (1.015) with a card shadow when shadows are
enabled. While the row is dragged, neighbours slide smoothly on the swift
spring to open a clean recessed slot at the landing position without
duplicate dividers, and dragging near the top or bottom of a scrolling page
scrolls the list along with the pointer. Where rows can be dropped into a
container row such as a group, hovering over the middle band of that
container washes it in the accent's soft tint instead of opening a slot.
Releasing outside any valid group or pressing Escape returns the row to its
starting place.

Every reorderable row also moves with Alt+Up and Alt+Down on the keyboard
so reordering never requires a pointer.

## Choosing rows

Rows can be chosen to act on several at once, as contacts to share or
delete. While rows are being chosen, each shows a check at its start and a
chosen row is tinted in the accent; pressing a row chooses it or lets it go
instead of opening it. The page's title counts what is chosen, as
"3 Selected", and its toolbar holds Select All and Done.

What can be done with the rows chosen floats at the bottom of the page, on
a pill {{#include values.txt:pill}} tall,
{{#include values.txt:pill-bottom}} above the window's bottom and
{{#include values.txt:pill-sides}} from its sides, up to
{{#include values.txt:pill-most}} wide. Each action is a symbol
{{#include values.txt:pill-symbol}} across over its name, spread evenly
along it {{#include values.txt:pill-room}} inside its ends; one that loses what is chosen is red, and one
that does not apply to what is chosen, as merging a single contact, is dim
and cannot be pressed. The end of the page scrolls out from under the pill.

## Long lists

A long list sorted by name, as contacts, can have an index down its side:
short marks such as the first letters of its sections, in a column
{{#include values.txt:index-width}} wide. Pressing a mark, or sliding a
finger along them, jumps to its section.

A list of choices in a dialog that can run long, as the apps that can open
a file, keeps a set height and scrolls inside its card, its rows cut at the
card's round corners as they go by.

The heading of the section at the top stays there as the list scrolls,
under the toolbar, on the window's colour so the rows going by are hidden
under it. The next section's heading pushes it up and out as it comes.

A list that has nothing in it yet shows an empty state in its place: an
icon {{#include values.txt:empty-state-icon}} across, large and dim, a
title, and what to do about it, {{#include values.txt:empty-state-spacing}}
apart, in lines no wider than {{#include values.txt:empty-state-width}}. The
words say what will show there and how it gets there: "Calls made and taken show here."

## Tables

Things with several properties to compare, as files with their sizes and
kinds, can be shown as a table: a row each, a column each property, under
the columns' titles. Rows and titles are
{{#include values.txt:table-row}} tall, and each cell keeps
{{#include values.txt:table-cell-sides}} at its sides. Each column has the
width its app gives it, and one given none takes what the others leave.

Pressing a column's title sorts the rows by it, and pressing it again sorts
them the other way; an arrow beside the title shows which way. Numeric
columns align both their header and their cells at the end and can sort
descending on the first click. A table can also show a tree in its first
column, indenting child rows under a disclosure chevron that opens and
closes by pointer or with the Left and Right keys, and cells that carry a
heat tint or inline bar can run full bleed across the cell without margin.
A row is filled under the pointer, and pressing it chooses it: the row
chosen is tinted in the accent.

## Views of many items

A view of many items of one kind, as the files of a folder in a grid or a
table, shows what is chosen washed in the accent's soft tint, its text and
icons keeping their colours, so a band of chosen files still reads as
files and not as one block of colour. Under the pointer an item is washed
in {{#include values.txt:item-hover}} of that tint, and a chosen one in
{{#include values.txt:item-chosen-hover}}. Ctrl and the wheel zoom such a view through its sizes, and the view
does not scroll while Ctrl is held. Two fingers pinching on a touchpad or
on the screen zoom it too, a size for each quarter farther apart or
nearer.

In a grid, each item's name is under its icon on up to two centred lines.
A longer name is cut in its middle on the last line, so its start stays on
the first and its end, such as a file's extension, on the last.

Items dragged out of such a view go where they are let go of: moved when
they are dropped within the same app, copied when they come from another.
Ctrl held while dragging copies, Shift moves, and both together ask, with a
menu of Copy Here, Move Here and Link Here once they are let go of, Move
Here left out where they cannot be moved; an app can ask every time, as a
setting of its own. A folder the drag rests
on opens to take them, as anything that opens does.
