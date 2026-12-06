# Meridian documentation

Meridian is a Wayland desktop session: a compositor of its own, and the
programs that run around it, from the login screen to the panel, the dock, the
lock screen, the keyring and the settings app. These pages explain how to build
and install it, how to use it, how its parts fit together, and how to extend it.

## Getting it running

- [Installing](installing.md): what the build needs, building, installing, and
  making the login screen the one the computer starts.
- [The session](session.md): what starts when you log in, how each part is
  watched and restarted, and where their logs go.
- [Troubleshooting](troubleshooting.md): what to look at when something does
  not work.

## Using it

- [Getting around](getting-around.md): the panel, Search and the apps, the
  overview, workspaces, the Control Center, notifications and the calendar.
- [Windows](windows.md): where windows open, moving, resizing, tiling, snap
  layouts, the scratchpad, window rules and X11 apps.
- [Tablet and touch](tablet-and-touch.md): gestures on the touchscreen, the
  on-screen keyboard and turning the screen.
- [The panel and the dock](panel-and-dock.md): their styles and the applets
  placed on them.
- [Keyboard shortcuts](shortcuts.md): every shortcut the session starts with.
- [Streaming](streaming.md): showing the session on another machine, pairing
  it, and what happens on the computer meanwhile.
- [Screenshots and recording](screenshots-and-recording.md): the screenshot
  tool, painting on a shot, recording the screen, and the color picker.
- [Displays](displays.md): arrangement, scale, refresh rates, night light and
  brightness.
- [Appearance](appearance.md): the light and dark styles, the accent color,
  glass, wallpapers, cursors, fonts and animations.
- [Lock screen and login screen](lock-and-login.md): logging in, locking, and
  what each screen allows.
- [Keyring](keyring.md): passwords apps keep, the ssh agent, and how the
  keyring is unlocked and protected.
- [Settings](settings.md): the Settings app page by page, and the settings
  keys underneath it.
- [Privacy and portals](privacy-and-portals.md): screen sharing, remote
  control, what captures show, and the portals sandboxed apps use.

## Going further

- [The meridian command](command-line.md): asking the running compositor
  about windows, workspaces and displays, changing them, and following
  events from scripts.
- [Writing applets](applets.md): adding your own items to the panel and the
  dock as small programs in any language.
- [Performance](performance.md): how Meridian paces frames, follows variable
  refresh rates and puts the app in use first.
- [Development](development.md): the source tree, the tests and how they
  run, translations, and Meridian's own Wayland protocols.
- [Human interface guidelines](hig/src/introduction.md): how Meridian's own
  parts and the apps written on its toolkit look and behave, with the values
  they are drawn with. They are an mdBook site; `mdbook build docs/hig` writes
  it to `target/hig`.
- [The toolkit book](toolkit-book/src/introduction.md): writing an app on
  Meridian's toolkit, from a counter to an address book. It is an mdBook site
  beside the guidelines; `mdbook build docs/toolkit-book` writes it to
  `target/toolkit-book`.
