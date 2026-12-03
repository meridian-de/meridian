# Motion

Everything in Meridian moves on springs. A spring carries the speed a thing
already has into where it is sent next, so turning a motion back half way, or
letting go of something being dragged, leaves no jolt. From rest a spring
never goes past its end: nothing bounces or overshoots.

There are four springs. Each is named by how long it seems to take, its
response; it settles within about one and a half of that:

{{#include values.txt:springs}}

The spring follows from what moves: the larger the thing and the more of the
screen it covers, the slower its spring. A button answering a press uses the
quick one, a dialog or a list row the swift one, a page being pushed the smooth one,
and the overview the slow one.

## What moves how

A menu or a popover shows at once and fades away on the quick spring. A card or a group of things
fades in and out as one. A window opens at once and fades as it closes. A
sidebar slides and fades off the window's edge and back, the page widening
and narrowing with it, as told in
[Windows and pages](windows.md#putting-sidebars-away).

Motion follows a finger: what is dragged moves with it, and when it is let
go, it goes on with the finger's speed to wherever it was headed.

## Other timings

A wrong password shakes its field for {{#include values.txt:shake}}. Something
dragged over a place that can open, such as an app's icon over a folder or a
workspace, rests there {{#include values.txt:spring-loading}} before the
place opens to take it.
