# Privacy and portals

Sandboxed apps reach the screen, input and secrets only through portals, which
ask you first. Meridian's portal backend, `xdg-desktop-portal-meridian`, answers
these for the Meridian session:

| Portal | What it does here |
| --- | --- |
| Screenshot | A screenshot, through Meridian's screenshot tool, and picking a color |
| ScreenCast | Sharing a display, a window or an area, with a picker to choose |
| RemoteDesktop | Letting an app control the keyboard and pointer, alongside screen sharing |
| InputCapture | Handing the keyboard and pointer to an app once the pointer crosses the edge of the layout, as apps sharing them with another computer do |
| GlobalShortcuts | Shortcuts an app gets whatever window is in front, after you choose the keys |
| Inhibit | Holding off screen blanking, locking and sleep while an app plays media or runs a task |
| Clipboard | The clipboard, for remote desktop sessions |
| Secret | A secret of the app's own, kept in the [keyring](keyring.md) |
| Settings | The color scheme, the accent color and other appearance settings |
| Access | Asking whether an app may do something |
| Wallpaper | Setting the desktop wallpaper after asking for confirmation |

File choosers use a Meridian-compatible file manager portal where one is installed, else GTK's. The portals
Meridian does not answer itself (notifications, opening links and files with
another app, printing) are GTK's backend's, so
sandboxed apps have them wherever `xdg-desktop-portal-gtk` is installed.

A sandboxed app's windows go by its sandbox's app id in the dock, the
overview, the switcher and window rules, whatever id they give themselves, so
one app cannot pass for another there. An id under its own, as that of the
app's second desktop entry, is kept.

## Screen sharing

When an app asks to share the screen, a picker lists the displays and windows.
"Remember this selection" is off each time: turned on, the app may share the
same again later without asking. Remembered choices are listed in Settings >
Privacy & Security, each with Forget; an app's own screen selector
changes what it shares.

While the screen is shared, the panel shows a display among the privacy
indicators. Its menu has Stop, which ends every screen cast and remote
desktop session the portal holds.

## Remote control

While an app controls input through the portal, the panel shows a remote control
icon beside the screen sharing one, with the same Stop.

Emulated input never switches virtual terminals, so a remote session cannot
reach another session's terminal. Devices made with uinput look like real
hardware to Meridian and behave as real keyboards do.

## What captures leave out

Meridian's password prompts (the keyring and polkit) and the lock screen are
black in every capture: screenshots, recordings, screen sharing, and remote
desktop, which then types into them blind. The display itself still shows them.

A window rule's "Hidden from Screen Captures" does the same for any app, as for
a password manager. See [window rules](windows.md#window-rules).

## Microphone and camera

The panel shows a microphone while any app records sound through PipeWire and a
camera while one films through PipeWire. Programs that open `/dev/video*`
directly without PipeWire are not tracked here. While an app records, the
Control Center's sound slider gains a microphone row with mute and the input
volume. Settings > Sound lists the apps recording.

## The clipboard

The clipboard history keeps text only, in memory only, and leaves out what
password managers copy. Besides the shell's own card, only the on-screen
keyboard is told what it holds; other programs asking over D-Bus are refused.
Turned off in Settings > Privacy & Security, the shell
reads nothing that is copied and forgets what it kept; copying and pasting work
as before. Clients that may manage the clipboard for everyone (clipboard
managers) reach it only when unsandboxed.

X11 apps read what Wayland apps copied only while an X11 window is in front, so
that one in the background cannot read the clipboard unseen.

## Wayland globals

The Wayland interfaces that reach beyond an app's own windows, screen capture,
the session lock, input methods, display power, gamma and clipboard managers
among them, are exposed only to unsandboxed clients. A Flatpak app does not see
them at all, and goes through the portals above instead.

Sandboxed Wayland connections are identified through `wp_security_context_v1`,
which requires Flatpak 1.16 or newer; older Flatpak releases do not attach a
security context to Wayland connections.
