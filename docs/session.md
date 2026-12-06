# The session

A Meridian session is the compositor, `meridian --session`, and a handful of
programs it starts as systemd user units. Each runs as its own process, so a
crash in one never takes the others down, and systemd brings it back.

## From the login screen to the desktop

1. mdm, the display manager, runs as a system service. It starts a
   compositor of its own for the login screen, `meridian --greeter`, which
   runs no shortcuts and no X11, and shows `meridian-greeter` on every
   display.
2. You log in. mdm checks the password through PAM (the `meridian-login`
   service), opens a logind session, and starts the desktop chosen on the
   login screen, Meridian unless you picked another.
3. The compositor starts on the displays. It names the session in the
   environment (`XDG_CURRENT_DESKTOP=meridian`, `WAYLAND_DISPLAY`,
   `MERIDIAN_SOCKET`, `SSH_AUTH_SOCK` and a few more), hands that environment
   to D-Bus and systemd so that apps they start can find the session, and
   starts `meridian-session.target`.
4. The target binds `graphical-session.target` and brings up the parts
   below. The displays start black and the desktop comes out from under that
   curtain, so one session never cuts straight to the next.
5. Autostart: the desktop entries in `~/.config/autostart` and the
   system's autostart folders that are meant for this desktop start, each in
   a systemd scope of its own. An entry in your folder with the same name as
   a system one stands in for it, which is how a system entry is turned off;
   Settings > Autostart does this for you.

## The parts

| Unit | What it is |
| --- | --- |
| `meridian-shell` | The panel, the dock, the Control Center, Search and the apps, notifications, the screenshot tool and the pickers |
| `meridian-lock` | The lock screen, ready before it is needed |
| `meridian-polkit-agent` | The password dialog polkit asks for, and the keyring's prompts |
| `meridian-keyboard` | The on-screen keyboard, which the compositor slides up for a text field touched |
| `meridian-keyring` | The secret store and ssh agent; started by its sockets |
| `meridian-daemon` | Sound, the desktop's sounds and display brightness, over D-Bus; started when first asked |
| `meridian-portal` | `xdg-desktop-portal-meridian`, the portal backend; started when first asked |
| `meridian-stream` | Remote desktop streaming server; started when enabled in Settings > Streaming |

`meridian-dmem` is a system service outside the user session: it is
root's half of keeping graphics memory, CPU clamps, and runtime memory and OOM
protection for the graphical session and the app in use (see
[performance](performance.md)). Two socket-activated system helpers handle
privileged hardware access: `meridian-ddc` changes external monitor brightness
over DDC/CI, and `meridian-uinput` creates virtual gamepads for streaming
sessions.

Every part follows one policy, set in a drop-in shared by all of them:
systemd is told when the part is ready, watches it while it runs (a part that
stops answering for 30 seconds is restarted), and starts it again a second
after it ends, however it ended. `meridian-keyring` is the one exception to the
watchdog (`WatchdogSec=0`): restarting it on a transient memory or disk stall
would lock every unlocked secret mid-session, while crashes still restart it.
A part ending with status 1 is the exception to restarts:
that is how a part ends when the compositor has gone, and it comes back with
the next session. When memory pressure makes systemd-oomd kill among the
user's services, apps go before any part, and Meridian's graphical login scope
is marked to avoid OOM kills as well.

The compositor does not watch the parts itself. systemd already has the
watchdog, the restart limits, a journal for each part and
`systemctl --user restart`, all of which a compositor-made watcher would have
to repeat.

## Logs

Each part logs to the journal under its own unit:

    journalctl --user -u meridian-shell -b
    journalctl --user -u meridian-keyring -f

Started by mdm, the compositor writes to mdm's own log, along with the login
screen:

    journalctl -b -u meridian-dm

Every program reads `RUST_LOG` for how much it says, as in
`RUST_LOG=debug` or `RUST_LOG=meridian::render=trace`. For a part, set it in a
drop-in made with `systemctl --user edit meridian-shell`.

## Restarting a part

    systemctl --user restart meridian-shell

restarts a part with whichever build is installed. The keyring is the one to
leave alone: restarting it locks every keyring until something unlocks it
again. The lock screen can be restarted while unlocked.

## How apps are started

Apps started from the dock, Search and the apps, shortcuts, autostart, and
`meridian spawn` each start inside a systemd scope of their own under
`app.slice` (`app-meridian-<app id>-<pid>-<n>.scope`, via
`systemd-run --user --scope` pre-exec when user systemd is running), as the
freedesktop conventions name them. That keeps wrapper children inside the app's
scope and lets Meridian give the app in use more CPU time and graphics
memory than the apps next to it, and lets `systemctl --user` show and stop
apps one by one. Screen recordings (`meridian-recorder`) run in their own scope
under `background.slice`, stream clients (`meridian-stream connect`) run in
`app.slice`, and `Xwayland` runs through the spawner in a `session.slice` scope
with clean resource limits. Before `meridian` executes the privileged
`libexec/meridian-compositor` binary on a TTY, it starts the unprivileged
spawner process with the full user environment so apps never inherit the
compositor's realtime limits or restricted execution environment.

## X11 apps

Meridian runs Xwayland itself and is its window manager. The session holds an
X11 display from the start, named in `DISPLAY`, but Xwayland only starts when
an X11 app first connects, and ends again ten seconds after the last one has
quit; a session with no X11 apps never runs it. Xwayland draws at the largest
scale of the displays; Meridian shows its
buffers pixel for pixel, so X11 apps and games are sharp and at native
resolution. An X11 app that reads neither `Xft.dpi` nor `GDK_SCALE` looks small
on a scaled display. See [windows](windows.md#x11-apps) for how X11 windows are
framed.

The display lets in only X11 apps holding its cookie, so that another account,
or a sandboxed app that can reach the display's sockets, cannot see or type
into the session's X11 windows. The cookie is made anew for each session and
kept in `$XDG_RUNTIME_DIR/meridian/Xauthority-<number>`, readable by the user
alone, and `XAUTHORITY` names it for everything the session starts. A program
started without the session's environment, from another console, by a service
that started before the session, or through `sudo` that drops `XAUTHORITY`, is
refused by the display. When `/tmp/.X11-unix` is a link, belongs to an account
other than root and the user, or can be written by others without the sticky
bit, the session runs without an X11 display and names none in `DISPLAY`; the
log says why, in a line starting with "no X11 apps".

## Ending the session

Log Out in the Control Center or in Search, or `meridian quit`, ends it. The desktop goes under its curtain,
the logout sound plays, and the parts stop with `graphical-session.target`.
