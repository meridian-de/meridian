# Phones

A phone runs the same shell as any other machine, laid out for one hand:
home under the apps, the app switcher, and gestures from the bottom edge. A
tablet, a laptop and a desktop keep the desktop layout.

## Home

Home is every installed app's icon on pages over the wallpaper, in cells of
{{#include shell-values.txt:home-grid}} by default, held upright. Icons keep
the cells they are put in, with empty cells between them; one dropped on a
taken cell moves the other to the nearest free cell. A name is one line
under its icon, as wide as its cell, cut short only past that.

The dock at the bottom of home holds up to
{{#include shell-values.txt:home-dock}} apps of its own, and stays still as
the pages turn. Under it, a search field opens Search over home with the
field above the keys and what it finds above the field, under the thumb.

Home, the Control Center, Search, the lock and the login screen stay
upright when the phone turns; apps turn with it.

## The bottom edge

One finger from the bottom edge does what the three-finger gestures do on a
desktop. The edge is the lowest {{#include shell-values.txt:edge-band}} of
the screen, and nothing marks it; apps reach down to the edge, and home's
dock and search field keep above it.

- A quick swipe up goes home: the app shrinks under the finger and flies
  back into its icon.
- A swipe that pauses opens the app switcher, the app becoming its card
  under the finger.
- A swipe along the edge goes to the app used before, or back.

Over a fullscreen app, the first swipe goes to the app and leaves the edge
to the next for a few seconds.

There is no back gesture from the side edges: apps have no back request to
answer, so a page's back button and Escape go back.

## The app switcher

The app switcher is one row of large cards, newest at the end, each with its
app's icon and name under it and the next card showing at the side. A card
dragged up and let go ends its app; an app with an icon in the tray is asked
to close instead, so it goes on running there. Close All, past the oldest
card, ends them all. With no app running, the switcher says so.

## Motion

On a phone, things move with the finger and grow out of where they came
from. An app opens on the tap: its icon grows into a card of the app's
colour with the icon in its middle, and the app fades in over it once it has
drawn. Leaving for home, it shrinks back into its icon. Going between apps
slides the row across. The Control Center comes in fading and settling from
a little small, and Search slides up from the bottom.
