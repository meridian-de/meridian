# Settings

The Settings app, `meridian-settings`, has a sidebar of pages in five sections.
`meridian-settings PAGE` opens one directly, by the name given after each page
below, as in `meridian-settings window-rules`. Search finds the pages too.

## Devices

- **Displays** (`displays`): resolution, refresh rate, scale, orientation,
  arrangement, VRR, night light and brightness. See [displays](displays.md).
- **Wi-Fi** (`wifi`): the switch, networks in reach, known networks, Other
  Network to join a hidden one, and for each network its details: address,
  router, DNS, signal, band, auto-join, metered, private address, the password
  and a QR code to join from a phone.
- **Mobile Network** (`mobile-network`): listed while ModemManager tells of a
  mobile modem. Mobile Data and Data While Roaming, which is off until it is
  switched on; the network type (the newest of 5G, LTE, 3G and 2G the modem
  uses, with the older ones under it to fall back to); the operator, left to
  the modem or picked from the networks a scan finds; and the access point,
  picked from those the operator database (mobile-broadband-provider-info)
  has for the SIM's operator or added by hand. A modem with more than one SIM
  slot has a SIM row to pick the one in use. The SIM's PIN lock is switched
  and the PIN changed here, a SIM that waits for its PIN or PUK is unlocked,
  and the phone number, operator, signal and IMEI are shown.
- **Network** (`network`): Airplane Mode, which switches Wi-Fi, Bluetooth and
  mobile modems off together and brings back those that were on; wired
  connections, phones sharing their connection and VPNs, each with its
  details; Tailscale (status, exit node, this machine's address on the
  tailnet, peers online); and the virtual networks of libvirt, read only.
  Meridian keeps no proxy setting: apps take theirs from the usual
  `http_proxy`, `https_proxy` and `no_proxy` environment variables.
- **Bluetooth** (`bluetooth`): devices, with their battery where they report
  it, pairing, and for each device rename, connect, trust and forget. The
  computer's own Bluetooth name can be changed, and it is visible to others
  while the page is open. Pairing requests are answered by the shell, so they
  show whoever started the pairing.
- **Sound** (`sound`): output and input devices with their volume, a live
  level inside each slider while the page is shown, balance, Test Speakers
  for each channel, the device profile (as HDMI or analog, A2DP or HFP), and
  Louder Than 100%. Under Alerts: the desktop's sounds, the sound theme, their
  volume and apps' bells; under Volume Keys, how far each press goes. The Apps row
  opens a dialog of the apps playing and recording, each with its volume,
  mute and the device it plays on, remembered for that app.
- **Power** (`power`): the power mode, the battery percentage in the panel,
  when the screen blanks (dimming to a quarter of its brightness for the last
  sixth of that time, until any input), when the computer suspends (on battery
  after 15 minutes by default, never while plugged in; not while something
  plays), and whether the power button suspends, as it does by default, or
  powers off. When the system refuses, the displays only go dark, locked if
  Automatic Screen Lock is on, as they would have been for sleep. On a phone
  or a tablet the power button turns the screen off and on instead, and the
  page has Double Tap to Wake in place of its row.
- **Keyboard** (`keyboard`): layouts, in the order the layout shortcut goes
  through them, and key repeat.
- **Keyboard Shortcuts** (`shortcuts`): every shortcut, your own and those
  apps asked for. See [shortcuts](shortcuts.md).
- **Mouse & Touchpad** (`mouse`): whether the pointer hides while you type
  or when it lies still; the primary button, pointer speed, acceleration and
  natural scrolling for the mouse; for the touchpad, disable while typing, tap
  to click, scrolling and the secondary click.

## Look

- **Appearance** (`appearance`), **Themes** (`themes`) and **Fonts** (`fonts`):
  see [appearance](appearance.md).

## Desktop

- **Panel** (`panel`) and **Dock** (`dock`): their styles and applets. See
  [the panel and the dock](panel-and-dock.md).
- **Control Center** (`control-center`): tiles of your own, each a button
  that runs a command or a toggle with an on command, an off command and a
  command that tells whether it is on (on while it exits with 0; the first
  line it prints shows under the title). The card itself is arranged in the
  Control Center.
- **Notifications** (`notifications`): Do Not Disturb, by hand and on a
  schedule, notifications on the lock screen, and what each app may do.
- **Behaviour** (`behaviour`): how windows answer the pointer (edge tiling,
  snap layouts, cascading, the Super button bindings, tile gaps), terminal
  swallowing, the hot corner and what the overview shows, one finger from the
  bottom edge for the three-finger swipes, Num Lock at start, the performance
  overlay, putting the focused app first, where and how screenshots and
  recordings are saved.

The kind of machine, told by the system, sets the defaults that differ
between a phone, a tablet, a laptop and a desktop: the panel's and the
dock's, the bottom edge's gestures, the power button, how soon the screen
blanks and how soon it locks after. A setting changed
by hand keeps its value whatever the kind. A phone's own screen is laid out
as a phone's (the Mobile layout), every other screen as a desktop. Where the
system tells the kind wrong, `meridian settings set device device-type
phone` (or `tablet`, `laptop`, `desktop`) names it.
- **Multitasking** (`multitasking`): workspaces as many as are used, or a
  fixed number.
- **Window Rules** (`window-rules`): see [windows](windows.md#window-rules).

## Apps

- **Search** (`search`): whether Search works out sums, finds windows, and
  finds pages of Settings.
- **Default Apps** (`default-apps`): the app for links, mail, events, music,
  videos, pictures, folders and text, and the terminal.
- **Autostart** (`autostart`): what starts at login. Add your own from the
  installed apps; turning off a system entry hides it for you alone.

## System

- **Date & Time** (`date-time`): the clock, set from the network or by hand,
  the time zone, and the world clocks the calendar shows.
- **Screen Time** (`screen-time`): off by default. Once on, how long the screen
  is in use each day and how long each app is in front, for the last seven
  days. It counts only while a display is lit and the session unlocked, keeps
  four weeks, and forgets everything when turned off.
- **Privacy & Security** (`privacy`): Screen Lock (automatic lock, its delay,
  and Lock When Switching Away), Clipboard History, the screen sharing and
  remote control apps may start again without asking, each to be forgotten,
  the keyrings, saved passwords and ssh keys. See [keyring](keyring.md).
- **Users** (`users`): your picture, name and password, and the PIN that
  unlocks the screen in place of the password; changing the password or the
  PIN takes the password. Administrators also add and remove other accounts
  and make them administrators or not. See
  [lock and login](lock-and-login.md).

## Underneath: settings files

Meridian keeps its settings in files of its own, a group of settings to
each, in `~/.config/meridian`. A file holds only what differs
from the defaults, so a missing one means every key is at its default:

    # ~/.config/meridian/workspaces.toml
    dynamic = false
    count = 6

The files can be edited by hand, and the session follows at once. The
`meridian settings` command reads and writes them as Settings does:

    meridian settings list workspaces
    meridian settings set workspaces count 6
    meridian settings reset workspaces count

`meridian settings diff` lists only what differs from Meridian's own defaults
on this kind of device, set by hand or by an administrator, group by group;
it is what to attach to a bug report about a setting.
`meridian settings describe GROUP [KEY]` tells what each key holds, how far
it goes, its default on this device and what it sets:

    $ meridian settings describe motion speed
    speed: a number, from 0.25 to 4; default 1.0
        A multiple of the animations' usual speed, from 0.25 to 4.

A value past its key's range, or a word not among its choices, is refused
when set, and in a file it reads as not understood.
`meridian settings check` tells what in a file was not understood and left at
its default. Before each change, the file as it was is kept in
`~/.local/state/meridian/settings`, and `meridian settings restore GROUP` puts
it back. A file that does not parse at all is never written over: the next
change moves it aside as `GROUP.toml.damaged`. A file can be a link into a
folder of dotfiles: changes are written to the file it links to, the link
stays, and an edit there is followed too. A link is only written through by
the user who made it, so a command run as root with your home refuses to
write a file you linked elsewhere. An administrator can give
other defaults in `/etc/meridian/GROUP.toml` and fix values for everyone in
`/etc/meridian/locked/GROUP.toml`.

The groups in files so far are `app-folders` (the folders on a Mobile display's home, the
apps each holds and the categories it takes in), `appearance` (the light or dark style and
its schedule, the accent, the shell kept dark), `control-center` (the tiles and their
sizes, rows a page, tiles of one's own), `device` (the kind of device,
double tap to wake, the bottom edge's gestures, Num Lock at start),
`displays` (the setup kept for
each set of displays, VRR, HDR peaks, night light and brightness), `dock`
(the pinned apps, how it hides and looks, its applets), `fonts` (the interface, document, monospace and title
fonts, hinting, antialiasing and how much larger all text is), `glass`
(whether the shell is glass, how clear, and its tint with the accent),
`keyboard`
(the layouts and their xkb options, key repeat, and the on-screen
keyboard: how it is set out in landscape and portrait, gliding, suggestions, autocorrect and the words added), `mobile`
(the bar, home and the dock on a display in the Mobile layout),
`mobile-network` (access points added by hand), `motion` (whether
animations play, how fast, how windows minimize, and less motion),
`mouse` (when the pointer
hides, and the mouse's and the touchpad's speed, acceleration, scrolling and
clicks), `notifications` (the Do
Not Disturb schedule, notifications on the lock screen, and what each app's
may do: show at all, as banners, with a sound, on the lock screen, with a
dot, vibrating), `panel` (the bar's style
and size, the applets on it and where they come from, what each is set to,
tray icons kept behind the chevron, the clock's format and what it tells,
the battery's percentage, world clocks and week numbers in the calendar),
`performance` (the
frame rate overlay, and the CPU and VRAM kept for the app in use), `power`
(how long without input before the screen blanks, and before suspending
on battery and plugged in, the low and critical battery levels, Power Saver
on a low battery, what the power button does), `privacy` (the automatic
screen lock and its delay, locking when switching away, screen time and the
clipboard history), `records` (how many days
of mail are kept whole), `screenshots` (where screenshots and
recordings are saved, how they are compressed and how good recordings
look, and whether they take in the pointer, the computer's sound and the
microphone), `search` (sums, open windows and Settings pages
found besides the apps), `shortcuts` (each action's shortcuts where they
differ from those in [shortcuts](shortcuts.md), commands of one's own on
shortcuts, and the shortcuts apps were allowed), `sound` (the volume keys' step and slider, louder
than 100%, the sound theme, whether alerts and apps' bells are heard, how
loud the desktop's sounds are, vibration), `stream` (asking
before each stream, live previews, the PC streamed from last), `themes`
(the theme of GTK 3 apps, the icons, the cursor of each style and its
size), `wallpaper` (each style's picture, how it is laid, and the colours around
it), `window-borders` (whether windows get a border, how wide, and its
colours), `window-rules` (see [windows](windows.md#window-rules)), `windows`
(how windows are moved, tiled and opened, the room kept between and around
them, snap layouts, the hot corner, what the overview hides and the
titlebar buttons) and
`workspaces` (dynamic workspaces and their number).
A key not set follows the kind of device: a phone's Control Center starts
with fewer tiles than a computer's.

The rotation lock, the on-screen keyboard's pin, Do Not Disturb and Airplane
Mode, with the radios it switches back on, are flipped often and are no
preference, so they are kept apart in `~/.local/state/meridian/toggles.toml`.
Beside them are the emoji picked last, in `emoji.toml`, and the apps that
sent a notification, in `notifying-apps.toml`, the accents taken from the
wallpaper, in `wallpaper-accent.toml`, and what the session arranges or
learns as it is used: the order a Mobile display's home first lays its
icons in, in `app-grid.toml`, a Mobile display's home and dock in `mobile-home.toml`, and how much brighter or
dimmer automatic brightness keeps the screen since it was last set by hand,
in `learned-brightness.toml`. A settings file then changes only when a
preference does, and its earlier version is that change. No administrator's defaults or
locks apply to them, and `meridian settings` leaves them out.

Apps are told these settings through the Settings portal: the style and
the accent, the fonts, the icon, cursor and GTK themes, whether animations
play, the titlebar buttons, the sound theme and whether alerts and bells are
heard. Toolkits that ask it for the desktop's interface keys
(`org.gnome.desktop.interface` and others) get them from Meridian's
settings; keys Meridian has no setting for are not told, and toolkits take
their own defaults for them. The session sets `GTK_USE_PORTAL=1`, which has
GTK 3 apps read the portal as GTK 4 apps do by themselves. X11 apps are told
the same look over XSETTINGS.

The portal also tells some groups whole, each under `org.meridian.GROUP`
with its keys named as in its file: `appearance`, `fonts`, `glass`,
`motion`, `themes` and `wallpaper-accent`, and of `panel` only the clock's
keys. Apps built on Meridian's toolkit read the desktop's settings there
when they run in a sandbox, whose settings folder is the app's own, or
where `~/.config/meridian` is not there. Read so, they cannot be changed.
No other group is told, and the panel's applets keep their settings to
themselves.
