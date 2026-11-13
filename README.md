# Meridian

<img src="data/icons/apps/meridian.svg" width="96" alt="">

A complete Wayland desktop for Linux, written in Rust: a compositor of its own,
drawing with Vulkan, and every program a session needs around it, from the
login screen to the panel, the dock, the lock screen, the keyring and the
settings app, with its own portal backend for screenshots, screen sharing and
remote desktop. The shell, the settings app and the rest are drawn by
Meridian's own toolkit, through the compositor; X11 apps run through Xwayland,
which the compositor starts and manages itself.

## Why another desktop

Many Linux desktops, those built around a standalone compositor above all, are
assembled: a compositor from one project, a bar from another, a lock screen, a
keyring and a portal from wherever they come, each with its own idea of how
things should look and behave. They work, but the seams show: shadows that
disagree, menus that animate three different ways, a password prompt in a style
of its own.

Meridian is made in one piece instead. The compositor draws every window's
shadow and corners, so they match whatever toolkit drew the window. The panel,
the cards, the menus and the compositor's own surfaces share one glass material
and one set of springs, so a menu opens and fades the same way everywhere. The
login screen, the lock screen and the keyring's prompts are Meridian's own, so
the session depends on no other desktop's daemons and nothing has to be pieced
together after installing it.

It is also meant to stay out of the way: no animation holds up what you do,
nothing bounces, an open menu holds the desktop until it closes, and a window
cannot steal the keyboard while you type. And it is meant for games as much as
for work, with frame pacing and variable refresh rate handled in the compositor
rather than left to chance.

## What it does

### The desktop

- A [panel](docs/panel-and-dock.md) in five styles, from full width to floating
  islands, and a dock that stays, dodges windows or hides. Everything on both
  is an applet you can move, remove or place twice, with a layout per display.
- [Search](docs/getting-around.md#search) for apps, open windows, Settings
  pages, sums and session actions, and an app grid with pages, folders and an
  order of your own.
- A [Control Center](docs/getting-around.md#the-control-center) you rearrange in
  place, with tiles of your own that run commands, and notifications with
  inline replies, clickable links and one-tap copying of codes.
- A calendar with your online accounts' events and world clocks.
- A [screenshot tool](docs/screenshots-and-recording.md) that lets you paint on
  the shot before taking it, screen recording encoded on the GPU, a colour
  picker with a loupe, clipboard history and an emoji picker.
- [Streaming](docs/streaming.md) the whole session to another machine running
  Meridian, for games on a tablet from the PC: H.265 on the GPU at both ends, its
  sound, and every key, finger and gamepad back the other way.
- A [settings app](docs/settings.md) covering displays, Wi-Fi, mobile
  networks, Bluetooth, Tailscale, sound per app, power, input, appearance and
  the rest.
- [Touch](docs/tablet-and-touch.md) on the same desktop: the screen turns
  with the device, and an on-screen keyboard in your own layouts can float or
  split.

### Windows

- Windows that [float or tile](docs/windows.md): edge tiling, snap layouts on
  the maximize button, gaps you choose, and each app's last size remembered.
- An overview and per-display workspaces that come and go as needed, with
  three-finger gestures for both.
- A scratchpad over the current workspace, terminal swallowing,
  picture-in-picture kept in a corner, and window rules by app, title or tag.
- Apps asking for attention get a mark instead of the focus.

### Games and displays

- Xwayland run by the compositor itself, so X11 games get the same frame
  pacing, variable refresh rate and tearing control as native ones.
- [Variable refresh rate](docs/displays.md#variable-refresh-rate) that follows
  only the game in front, a pointer kept in step with the game's frames, and
  direct scanout of fullscreen windows.
- [Drawing on demand](docs/performance.md): with nothing changing, the
  compositor does not wake at all.
- The app in use put first, with more CPU time and its graphics memory kept
  when VRAM runs short.
- Display setups remembered per set of displays, night light, and brightness
  for external monitors over DDC/CI.

### Privacy and security

- Its own [keyring](docs/keyring.md): the Secret Service API, a Secret portal
  for sandboxed apps, and an ssh agent that asks for a key's passphrase only
  when ssh first uses it. The login password unlocks it.
- Password prompts and the lock screen are black in every capture, and any
  app can be kept out of captures the same way.
- Screen sharing is never remembered unless you ask, and the Wayland
  interfaces that reach beyond an app's own windows are hidden from sandboxed
  apps. See [privacy and portals](docs/privacy-and-portals.md).

### Made to extend

- The [`meridian` command](docs/command-line.md) asks the running session
  about windows, workspaces and displays, changes them, and streams events as
  JSON for status bars and scripts.
- [Applets](docs/applets.md) of your own are small programs in any language
  that speak JSON lines. Applets from a git repository run at the commit you
  approved.
- Every setting lives in GSettings, so `gsettings` changes the desktop live.

## Apps made alongside it

Meridian has a family of apps written for it in the same spirit: Rust, GTK 4
and libadwaita, each in its own repository. None of them needs Meridian, so they
run on other desktops too, but in a Meridian session they fit in without any
setup.

| App | |
| --- | --- |
| [Spiral](https://github.com/sachesi/spiral) | The file manager, and the file chooser other apps open and save in |
| [Caret](https://github.com/sachesi/caret) | A terminal that draws its text on the GPU |
| [Blink](https://github.com/sachesi/blink) | A Markdown editor, with source, rendered text or both side by side |
| [Locus](https://github.com/sachesi/locus) | A system monitor, with graphs of the processor, memory, network, disks and graphics cards |
| [Machines](https://github.com/sachesi/machines) | Virtual machines on libvirt, QEMU and KVM |
| [Leyen](https://github.com/sachesi/leyen) | A launcher for Windows games, run with Proton through umu-launcher |
| [Rill](https://github.com/sachesi/rill) | A small BitTorrent client |
| [Mimebind](https://github.com/sachesi/mimebind) | Choosing which app opens which file type and link |

Two themes round it out: the [Meridian sound theme](https://github.com/sachesi/meridian-sound-theme),
synthesized plucks and soft chimes that a Meridian session plays by default, and
[Meridian Cursor](https://github.com/sachesi/meridian-cursor), a chunky, rounded
cursor theme.

## Building

You need Rust 1.92 or newer, [`just`](https://github.com/casey/just), gettext
and clang, with the development packages for GLib 2.80, libinput, libseat,
libdrm, GBM, libdisplay-info, PipeWire, Opus, PAM, libudev, Wayland and
xkbcommon.

    just build
    sudo just install

`just install` only copies what the build produced, so the build can run as
another user, in a container say. [Installing](docs/installing.md) lists the
optional pieces, such as GPU video encoding and the Meridian sound theme.

## Running

To make Meridian's login screen the one your computer starts, replacing the
display manager you had:

    sudo systemctl enable --force meridian-dm

Meridian also shows up as a session in other display managers. To try it without
logging out, `just run` opens it in a window inside your current session.

Each part of the session runs as a systemd user service and comes back on its
own if it crashes; [the session](docs/session.md) explains what runs where and
how to read its logs.

## Status

Meridian is young and changes quickly. It is usable today, but there are no
releases yet. Settings keys, once added, are never renamed, so what you set
survives updates.

## Documentation

Everything above is covered in more depth in the [documentation](docs/README.md),
from installing to writing applets. For working on Meridian itself, see
[CONTRIBUTING.md](CONTRIBUTING.md); report security problems as
[SECURITY.md](SECURITY.md) explains rather than in the
[issue tracker](https://github.com/sachesi/meridian/issues).

## Credits

Meridian began on [Smithay](https://github.com/Smithay/smithay), the Rust
library for writing Wayland compositors: the compositor was first built from its
backends, protocol handling and renderer, which stayed the reference while
Meridian's own took their place, and its maintainers' work made a project like
this possible for one person.

[niri](https://github.com/YaLTeR/niri), a scrollable-tiling compositor also
built on Smithay, showed how many of the same problems are solved with it, and
was a point of comparison for frame pacing and the pointer under variable
refresh rate.

[Umbriel](https://github.com/noctalia-dev/umbriel), a Wayland compositor for
daily use, was a source of ideas and a reference along the way, this README
among them.

[Noctalia](https://github.com/noctalia-dev/noctalia), a desktop shell for
Wayland, was a reference for the panel and for how a shell can take plugins of
its own, which became Meridian's applets.

## License

Meridian is free software under the GNU General Public License, version 3 or
later; see [LICENSE](LICENSE). The toolkit and the crates an app built on it
needs (meridian-toolkit, -canvas, -motion, -style, -accent, -text, -i18n,
-icons, -vulkan and -renderer) are under the Mozilla Public License 2.0, in
each crate's LICENSE, so apps under any licence can use them while changes to
their files stay open. The protocol definitions in
`crates/meridian-protocols/protocols/` are under the MIT licence written in each,
as is that crate, so any client or compositor can implement them.
The word lists in `data/words/` are drawn from
[wordfreq](https://github.com/rspeer/wordfreq) by Robyn Speer and are under
[CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), as its data is.
Meridian keeps the words made of letters, takes their capitals from the hunspell
dictionaries, and leaves out of the Ukrainian list the Russian words its sources
mix in.
