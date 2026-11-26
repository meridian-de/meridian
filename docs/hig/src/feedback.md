# Feedback

Something that happened is told where it happened, as briefly as it can be,
and for as long as it matters.

## Toasts

A toast tells of something just done: a contact removed, a recording saved,
a setting reset. It is a floating pill {{#include values.txt:toast}} tall, as
a menu is, in the middle of the window's bottom,
{{#include values.txt:toast-bottom}} above it and at least
{{#include values.txt:toast-sides}} from its sides. It goes by itself after a
while, and its close button takes it away sooner: the window's own close
button, as it is in the window's corner.

A toast can carry one action, as a flat button in it: Undo for something
that can be taken back, Open for a file just saved. A toast never asks a
question and never holds the only way to do something, since it goes away
before everyone has read it.

One toast shows at a time; a new one takes the place of the last. Toasts
can be raised imperatively through the app's `Sender` (`sender.toast` and
`sender.toast_action`) from an update or background task without storing
toast state on the app.

## Banners

A banner tells of a state that lasts, such as being offline or a setting
that keeps something from working. It stays above the page's content for as
long as what it tells is so, as a pill
{{#include values.txt:banner}} tall tinted with the accent, and it can carry
a button that does something about it: Connect, Turn On.

## Progress

A task that takes more than a moment shows how far it has got with a
progress bar, where the task was started. A task whose length is not known
shows a spinner instead, and only while it is running.

## Empty pages

A page or a list with nothing to show shows an empty state, described in
[Lists](lists.md): a large dim icon, a title, and how something gets there.

## Notifications

A notification is for something that happened while the app was not being
looked at: a missed call, a message, a download that finished. Pressing it
opens the app at what it tells of, as a missed call opens the call log. A
notification is not sent for what the person just did in the app; a toast
tells of that.
