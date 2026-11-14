# Lists

Settings, a contact's details and most forms are rows in boxed lists. A
boxed list holds its rows together on one card
{{#include values.txt:list-radius}} round, with a line between each. On a
part with glass, the list is set into that glass instead of being a card of
its own.

<img src="images/phone-light.png" alt="Two boxed lists on a narrow window: plain rows, then rows holding a switch, a combo, a number and an expander, in the light style" width="49%">
<img src="images/phone-dark.png" alt="Two boxed lists on a narrow window: plain rows, then rows holding a switch, a combo, a number and an expander, in the dark style" width="49%">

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
| Action row | what the app puts before and after the title, such as an icon or an arrow | does what the app gives it, such as opening a page |
| Switch row | a switch | flips the switch |
| Combo row | the chosen one of several, with an arrow | opens the choices |
| Entry row | a field, its title over it | takes the focus |
| Spin row | a number with a button down and a button up | steps the number with its buttons, or takes one typed |
| Expander row | an arrow | shows or hides the rows under it |

An expander row can carry a switch as well: then it shows whether what is
under it applies at all, and it does not open while the switch is off.

Each kind is described with its control in [Controls](controls.md).

## Groups

Rows are gathered in groups, each a boxed list under a title and, where
needed, a description. Something that acts on the whole group, such as an
Add button, goes at the end of its title. Groups stand
{{#include values.txt:group-spacing}} apart, and a group's title, description
and list {{#include values.txt:in-group-spacing}} apart.

A page of groups stands in one column that grows to
{{#include values.txt:content-most}} and no wider, so a wide window does not
stretch a row's title away from its switch.

## Long lists

A long list sorted by name, as contacts, can have an index down its side:
short marks such as the first letters of its sections. Pressing a mark, or
sliding a finger along them, jumps to its section.

A list that has nothing in it yet shows a status page in its place: an icon
{{#include values.txt:status-icon}} across, large and dim, a title, and what
to do about it, in lines no wider than
{{#include values.txt:status-width}}. The words say what will show there and
how it gets there: "Calls made and taken show here."
