# Getting around

The desktop has a panel along the top of each display, a dock along the bottom,
and the windows in between, on as many workspaces as they need. Everything else
opens from one of those, or from a shortcut.

## The panel

Out of the box the panel holds, from left to right: the Search magnifier, the
workspaces, the focused window's name; the clock and the privacy indicators in
the middle; the tray, the keyboard layout and the Control Center at the right.
Each of these is an applet that can be moved, removed, placed more than once or
joined by others; see [the panel and the dock](panel-and-dock.md).

- **Workspaces** shows a dot for each workspace of the display, the one shown
  lit. A workspace with a window asking for attention is marked.
- **The clock** opens the calendar.
- **Privacy** shows a microphone while an app records sound, a camera while
  one films, a display while the screen is shared and a remote control icon
  while an app controls input. Its menu stops screen sharing and remote
  control, and a button stops a screen recording being made.
- **The tray** holds the status icons apps put there. Icons can be kept
  behind a chevron in Settings > Panel.

With a menu of the panel open, a click on another item opens that item's menu
straight away, rather than only closing the first.

## Search

Super+X, or the magnifier at the left of the panel, opens Search: a field,
one row tall until something is typed, growing downward as results come.

It finds apps, open windows by their titles, pages of Settings, the answer to
a sum typed in, and the session's actions: Lock, Log Out, Restart, Power Off
and Sleep. The first result is highlighted; Enter opens it, Up and Down move.
Right-click an app for its menu: Open, New Window, the app's own actions, and
Pin to Dock or Unpin. Which kinds of results show is set on the Search page of
Settings.

Typing in the overview opens Search over it. Enter opens the result and leaves
the overview; Escape, emptying the field or a click beside the card brings
the overview's windows back, and a second Escape leaves it.

## The apps

Super+A, or Show Apps on the dock, opens Search's card with every installed
app on it, seven to a row, in sections: Web & Social, Media, Creativity,
Productivity, Games, Development, Utilities and Other. Each app goes under
the first section that takes one of the categories its desktop entry gives,
and Other takes the rest; a section with no app is left out. Opened this
way the card is three quarters as tall as it is wide, in the middle of the
display, its field where Search has it.

- The chips under the field show one section alone; the same chip again,
  or All, shows every section.
- The arrow keys move a highlight across the sections, Up and Down keeping
  the column; Enter starts the app highlighted. Typing searches, the results
  taking the sections' place.
- Right-click a tile, or press it long, for Open, New Window, the app's
  actions, Pin to Dock or Unpin, and App Details.
- The dock shows beside the card; an app dragged onto it is pinned.
- Sandboxed (Flatpak) apps carry a small mark on their icon.
- The power button at the right of the field holds Lock, Sleep, Log Out,
  Restart and Power Off.

## The overview

Super+S, the top left corner of the display, or three fingers swiped up on a
touchpad or a touchscreen opens the overview: every window of the workspace laid out side by
side, and a strip of the display's workspaces. Click a window to go to it, drag
it onto another workspace to move it there, or start typing to search. Three
fingers down, Super+S again or Escape leaves it.

A window dragged down shrinks as it goes, and near the bottom of the display
its border turns red: let go there, or flick it down from anywhere, and it is
closed as its close button would. An app that asks first, to save something,
keeps it, and the window goes back to its place.

Settings > Behaviour decides whether the overview hides the panel or the dock,
and whether the hot corner opens it.

## Workspaces

Workspaces come and go with windows by default, as many as are in use; on
the Multitasking page they can be a fixed number instead. Each display has its
own row of workspaces, and going to a workspace on one display leaves the
others as they are.

- Super+Page Up and Super+Page Down, Super+Alt+Left and Right, or
  Ctrl+Alt+Left and Right go to the previous and next workspace. Add Shift to
  take the focused window along.
- Super+Home and Super+End go to the first and the last; with Shift, they
  move the window there.
- Three fingers swiped sideways on a touchpad drag the whole row of
  workspaces, following the fingers and settling on the nearest one. In the
  overview, dragging across beside the windows does the same.

## Switching windows

Alt+Tab or Super+Tab switches between the windows of the workspace shown, most
recently used first. A quick press switches at once; held, a row of live
pictures shows until the keys are let go. Alt+` switches between the windows of
the app in use. Add Shift to go backward.

## The Control Center

The Control Center, at the right of the panel, holds the quick settings on a
grid of four columns: the network and Bluetooth, the media playing, Do Not
Disturb, Night Light, Dark Style, Keep the Screen On, Power Mode, and sliders
for the displays' brightness and the sound. A row along the top takes a
screenshot, shows the battery, and opens Settings, the lock and the power menu.
Under the grid are the notifications.

- A click on a small tile toggles it; a long press or a right-click on a
  built-in control opens its page in Settings.
- The pencil in the top row edits the card in place: drag controls to move
  them, resize them, remove them, add more with Add Controls (Glass, Mute
  Microphone, Animations, Performance Overlay and Rotation Lock
  among them), or Reset to the default layout. Reset asks for a second click within three seconds.
- Tiles of your own, buttons and toggles that run commands, are made on the
  Control Center page of Settings and then placed like the others.
- While an app records sound, the Sound slider gains a microphone row: mute,
  input volume, and the choice of input.
- With a mobile modem in the machine, a Mobile Data tile and an Airplane
  Mode tile are put on the card the first time the modem is seen. Mobile Data
  switches data alone and shows the operator and the network; its page has
  Data While Roaming. Airplane Mode switches Wi-Fi, Bluetooth and the modem
  off together, and Wi-Fi or Bluetooth can be switched back on while it stays
  on. On a machine without a modem, Airplane Mode is among Add Controls.

## Mobile networks

While a modem with a SIM is on, the panel shows its signal as bars beside the
Wi-Fi icon, with the network in small letters before them while mobile data is
on: G, E, 3G, H, H+, LTE or 5G, and R on another operator's network. Empty
bars pulse while the modem looks for a network. In Airplane Mode an airplane
stands in place of the radios' icons.

A SIM seen for the first time is set up by itself when the operator database
has its operator: mobile data on, roaming off. For an operator the database
lacks, a notification leads to Settings, where an access point is added.

A SIM locked with a PIN asks for it on a card once the session starts, with
the tries left, and for the PUK and a new PIN after too many wrong ones. The
PIN is kept in memory until the session ends, so a modem that starts again is
unlocked without asking; it is never written to disk. The lock screen does
not ask. A card that was dismissed leaves the offer to unlock on the Mobile
Data tile's page and in Settings > Mobile Network.

## Notifications

Notifications come in as banners at the top right and are kept in the Control
Center.

- A banner under the pointer waits. Drag a banner sideways to send it to the
  list; drag a listed one sideways to dismiss it.
- Links in a notification are clickable, and offered as an Open Link button.
- A notification with a one-time code gets a button that copies it.
- Apps that offer it get a reply field in the banner.
- Do Not Disturb holds banners back, by hand or on a schedule set in
  Settings > Notifications, where each app's notifications can also be
  limited or turned off.

## The calendar

The clock opens the calendar: the day and date over the month, with a way back
to today and week numbers when the date settings ask for them. Days with events
have a dot, and today's events, or those of the day clicked, are listed under
the month. Events come from the calendars your online accounts feed into the
calendar data service; with none, the calendar shows the month alone. World
clocks kept on the Date & Time page of Settings are listed with their time and
offset.

## Clipboard history and emoji

- Super+V opens the clipboard history at the pointer: the text copied since
  the shell started, newest first, kept in memory only and without what
  password managers copy. Enter or a click puts an entry back on the
  clipboard, Delete forgets it. Entries that are a colour show it. Settings >
  Privacy & Security turns the history off.
- Super+. opens the emoji picker at the pointer. A click or Enter types the
  emoji into the window in use.

## What holds the desktop

While Search, the Control Center, the calendar or any menu is
open, it holds the desktop: other shortcuts, the hot corner and touchpad
gestures wait until it closes. Its own shortcut, Escape or a click outside
closes it, and that click does nothing else. The volume and brightness keys,
screenshots and locking still work.
