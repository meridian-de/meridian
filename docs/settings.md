# Settings

The Settings app, `meridian-settings`, has a sidebar of pages in five sections.
`meridian-settings PAGE` opens one directly, by the name given after each page
below, as in `meridian-settings window-rules`. Search finds the pages too.

## Devices

| Page | Argument | Summary |
| --- | --- | --- |
| Displays | `displays` | Resolution, refresh rate, scale, orientation, arrangement, VRR, night light, and brightness. See [displays](displays.md). |
| Wi-Fi | `wifi` | The switch, networks in reach, known networks, Other Network to join a hidden one, and per-network details (address, router, DNS, signal, band, auto-join, metered, private address, password, and a QR code to join from a phone). |
| Mobile Network | `mobile-network` | Listed while ModemManager reports a mobile modem. Mobile Data and Data While Roaming (off until switched on); network type (the newest of 5G, LTE, 3G, and 2G the modem uses, with older fallbacks); operator (automatic or picked from a scan); access points from `mobile-broadband-provider-info` or added by hand; SIM slot picker on dual-SIM modems; SIM PIN lock, PIN changes, and PIN or PUK unlock; plus phone number, operator, signal, and IMEI. |
| Network | `network` | Airplane Mode (switches Wi-Fi, Bluetooth, and mobile modems off together and restores those that were on); wired connections, tethered phones, and VPNs with details; Tailscale status, exit node, tailnet address, and online peers; and read-only libvirt virtual networks. Meridian keeps no proxy setting: apps read `http_proxy`, `https_proxy`, and `no_proxy`. |
| Bluetooth | `bluetooth` | Devices (with battery levels when reported), pairing, and per-device rename, connect, trust, and forget. Renames this computer's Bluetooth alias and keeps it discoverable while the page is open. Pairing requests are answered by the shell. |
| Sound | `sound` | Output and input devices with volume, live levels while open, balance, Test Speakers per channel, device profiles (such as HDMI, analog, A2DP, or HFP), and Louder Than 100%. Under Alerts: desktop sounds, sound theme, volume, and app bells; under Volume Keys: step size. The Apps row opens per-app volume, mute, and output device overrides, remembered per app. |
| Power | `power` | Power mode, battery percentage in the panel, screen blanking (dimming to a quarter brightness for the last sixth of that time until any input), Automatic Sleep (15 minutes on battery by default, never while plugged in, paused while media plays), and power button action (Sleep by default, or Power Off). When sleep is refused, displays go dark and lock if Automatic Screen Lock is on. On a tablet, the power button toggles the screen and Double Tap to Wake replaces that row. |
| Keyboard | `keyboard` | Input source layouts in switching order, key repeat, and on-screen keyboard controls (landscape and portrait layout modes, number row, glide typing, suggestions, autocorrect, and saved words). |
| Keyboard Shortcuts | `shortcuts` | Built-in, custom, and app-requested shortcuts. See [shortcuts](shortcuts.md). |
| Mouse & Touchpad | `mouse` | Pointer hiding while typing or idle; mouse primary button, speed, acceleration, and natural scrolling; touchpad disable while typing, speed, tap to click, natural scrolling, scrolling, and secondary click. |

## Look

| Page | Argument | Summary |
| --- | --- | --- |
| Appearance | `appearance` | Light or dark style and schedule, accent color, glass, desktop surfaces, wallpaper, window borders, and motion. See [appearance](appearance.md). |
| Themes | `themes` | GTK 3, icon, and cursor themes and cursor size. See [appearance](appearance.md). |
| Fonts | `fonts` | Interface, document, monospace, and title fonts, hinting, antialiasing, and text scaling. See [appearance](appearance.md). |

## Desktop

| Page | Argument | Summary |
| --- | --- | --- |
| Panel | `panel` | Panel style, size, clock options, and applets. See [the panel and the dock](panel-and-dock.md). |
| Dock | `dock` | Dock position, style, auto-hide, icon size, magnification, pinned apps, and applets. See [the panel and the dock](panel-and-dock.md). |
| Control Center | `control-center` | Card layout options and Custom Tiles (buttons running a command, or toggles with on, off, and status commands where exit status 0 marks the tile active and the first output line shows under the title). Arrange tiles directly in the Control Center with Edit Controls. |
| Notifications | `notifications` | Do Not Disturb (manual and scheduled), lock screen visibility, and per-app notification controls. |
| Behavior | `behaviour` | Pointer interactions (edge tiling, snap layouts, cascading, Super button bindings, tile gaps), terminal swallowing, hot corner and overview visibility, single-finger bottom-edge gestures, Num Lock at start, Performance Overlay, focused-app CPU/VRAM priority, and screenshot/recording folders and encoding options. |
| Multitasking | `multitasking` | Dynamic workspaces as needed, or a fixed count. |
| Window Rules | `window-rules` | Per-app, per-title, and per-tag window rules. See [windows](windows.md#window-rules). |

The kind of machine reported by the system picks defaults that differ between a
tablet, a laptop, and a desktop: panel height, Double Tap to Wake, the power
button, and lock delay after screen blanking. A handset counts as a tablet. Any
setting changed by hand keeps its value regardless of device kind. When the
system reports the wrong kind, `meridian settings set device device-type tablet`
(or `laptop`, `desktop`) overrides it.

## Apps

| Page | Argument | Summary |
| --- | --- | --- |
| Search | `search` | Toggles Calculator, open windows, and Settings pages in Search results. |
| Default Apps | `default-apps` | Default apps for links, mail, events, music, videos, pictures, folders, text, and the terminal. |
| Autostart | `autostart` | Entries started at login. Add installed apps; disabling a system entry hides it only for your account. |

## System

| Page | Argument | Summary |
| --- | --- | --- |
| Streaming | `streaming` | Enable incoming remote streaming, pair client devices, connect to paired computers, and toggle live overview previews. See [streaming](streaming.md). |
| Date & Time | `date-time` | Automatic or manual clock, time zone, and world clocks shown in the calendar. |
| Screen Time | `screen-time` | Off by default. Tracks daily screen-on time and per-app foreground time over the Last 7 Days while a display is lit and unlocked, keeping four weeks and deleting all recorded data when turned off. |
| Privacy & Security | `privacy` | Screen Lock (automatic lock, delay, and Lock When Switching Away), Clipboard History, Remembered Permissions (screen sharing, remote control, and shortcut-inhibition grants that can each be forgotten), keyrings, saved passwords, and SSH keys. See [keyring](keyring.md). |
| Users | `users` | Account picture, name, password, and lock-screen PIN (changing either requires your password). Administrators also add or remove accounts and toggle administrator privileges. See [lock and login](lock-and-login.md). |
| About | `about` | Device name, hardware details, OS and kernel versions, and Meridian version information. |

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

The groups in files so far are `appearance` (the light or dark style and
its schedule, the accent, the shell kept dark), `control-center` (the tiles and their
sizes, rows a page, custom tiles), `device` (the kind of device,
double tap to wake, the bottom edge's gestures, Num Lock at start),
`displays` (the setup kept for
each set of displays, VRR, HDR peaks, night light and brightness), `dock`
(the pinned apps, how it hides and looks, its applets), `fonts` (the interface, document, monospace and title
fonts, hinting, antialiasing and how much larger all text is), `glass`
(whether the shell is glass, how clear, and its tint with the accent),
`keyboard`
(the layouts and their xkb options, key repeat, and the on-screen
keyboard: how it is set out in landscape and portrait, gliding, suggestions, autocorrect and the words added),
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
on a low battery, what the power button does, and opt-in idle
refresh-rate step-down), `privacy` (the automatic
screen lock and its delay, locking when switching away, screen time and the
clipboard history), `screenshots` (where screenshots and
recordings are saved, how they are compressed and how good recordings
look, and whether they take in the pointer, the computer's sound and the
microphone), `search` (calculator, open windows and Settings pages
found besides the apps), `shortcuts` (each action's shortcuts where they
differ from those in [shortcuts](shortcuts.md), commands of one's own on
shortcuts, and the shortcuts apps were allowed), `sound` (the volume keys' step and slider, louder
than 100%, the sound theme, whether alerts and apps' bells are heard, how
loud the desktop's sounds are, vibration), `standalone-appearance` (corner
size and simple corners for toolkit apps running under another compositor),
`stream` (asking
before each stream, live previews, the computer streamed from last), `surfaces`
(accent tint on opaque surfaces, tint strength, and soft shadows), `themes`
(the theme of GTK 3 apps, the icons, the cursor of each style and its
size), `wallpaper` (each style's picture, how it is laid, and the colors around
it), `window-borders` (whether windows get a border, how wide, and its
colors), `window-rules` (see [windows](windows.md#window-rules)), `windows`
(how windows are moved, tiled and opened, the room kept between and around
them, snap layouts, the hot corner, what the overview hides and the
titlebar buttons) and
`workspaces` (dynamic workspaces and their number).
A key not set follows the kind of device: a tablet's bar is taller than a
computer's.

The rotation lock, the on-screen keyboard's pin, Do Not Disturb and Airplane
Mode, with the radios it switches back on, are flipped often and are no
preference, so they are kept apart in `~/.local/state/meridian/toggles.toml`.
Beside them are the emoji picked last, in `emoji.toml`, and the apps that
sent a notification, in `notifying-apps.toml`, the accents taken from the
wallpaper, in `wallpaper-accent.toml`, and what the session
learns as it is used: how much brighter or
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
`motion`, `surfaces`, `themes` and `wallpaper-accent`, and of `panel` only the
clock's keys. Apps built on Meridian's toolkit read the desktop's settings
there when they run in a sandbox, whose settings folder is the app's own, or
where `~/.config/meridian` is not there. Read so, they cannot be changed.
No other group is told, and the panel's applets keep their settings to
themselves.

### Standalone appearance on another compositor

When a toolkit app runs under another compositor whose Settings portal does
not serve `org.meridian.appearance`, color scheme and accent color still
follow the portal's `org.freedesktop.appearance` keys. Corner shape does not
read `appearance.toml`, so machines running more than one session keep
independent settings. Without a file of its own, corners default to
`default` (15 px window corners) with circular arcs (`simple-corners = true`).
Create `~/.config/meridian/standalone-appearance.toml` (honoring
`$XDG_CONFIG_HOME/meridian/standalone-appearance.toml`) to override them:

```toml
# ~/.config/meridian/standalone-appearance.toml
corners = "large"
simple-corners = false
```

Invalid syntax or values log a warning and fall back to the standalone
defaults (`corners = "default"`, `simple-corners = true`).
