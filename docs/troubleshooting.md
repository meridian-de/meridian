# Troubleshooting

Start with the journal of the part that misbehaves; see [the session](session.md)
for which part does what.

    journalctl --user -u meridian-shell -b       # the panel, dock, cards
    journalctl --user -u meridian-keyring -b     # secrets and ssh
    journalctl -b -u meridian-dm                 # the login screen and the compositor

## A change did not take effect after installing

The parts keep running the build they started with. Restart them, or log out
and in:

    systemctl --user restart meridian-shell

The compositor only changes with a new session. `meridian version` warns when
the command and the running compositor differ.

## The panel or dock is gone

The shell crashed or hangs. systemd starts it again within a few seconds; if it
does not come back, look at its journal, then:

    systemctl --user restart meridian-shell

A part that keeps crashing at start may have hit systemd's restart limit;
`systemctl --user reset-failed meridian-shell` clears it.

## Recording fails or uses the CPU

Recordings are encoded on the GPU through Vulkan Video where the driver has an
encoder. Fedora's own Mesa leaves the encoders out; install RPM Fusion's
`mesa-vulkan-drivers-freeworld` for GPU encoding, or `openh264` for the CPU
fallback. With neither, nothing can encode.

## Brightness does nothing on an external display

External displays are set over DDC/CI, which needs:

- the `i2c-dev` module (`just install` adds it to `modules-load.d`) and the
  udev rule giving the session's user its buses;
- a display that supports DDC/CI, often a setting in the display's own menu.

Some displays misbehave over DDC/CI; Settings > Displays can leave them alone.

## Apps keep asking for the keyring password

The login keyring opens with the login password. If the password was changed
outside Meridian, the first prompt asks for the previous one, then re-wraps the
keyring so it opens at login again; "Start over" keeps the old file aside and
makes a new keyring. After a login without a password, such as autologin, the
first app that wants a secret asks once. See [keyring](keyring.md).

## ssh does not find my keys

`echo $SSH_AUTH_SOCK` should name `…/meridian/keyring/ssh`. Keys are offered
from `~/.ssh/*.pub`; a key without its `.pub` beside it is not offered.

## Graphics memory is not prioritized

That needs the kernel's dmem cgroup controller and a driver that counts VRAM
there: amdgpu from Linux 6.15, Intel's xe, or NVIDIA's open kernel modules from
driver 615. `/sys/fs/cgroup/dmem.capacity` lists what is counted. Without it
`meridian-dmem` does not start, which `systemctl status meridian-dmem` shows;
the CPU priority still works.

## Games judder under VRR

Check that VRR is on for the display and that the game is fullscreen and in
front; with the default setting nothing else is followed. The performance
overlay (Super+Shift+F12) shows how far apart frames come. Uneven frames under a
frame cap often come from the GPU clocking down between frames: on amdgpu,
forcing high clocks evens them out.

## Something draws wrong

The performance overlay (Super+Shift+F12) names the renderer at its foot.
Setting `MERIDIAN_RENDERER=gles` in the session's environment draws with
OpenGL ES instead of Vulkan; if that draws right, the difference is a bug worth
reporting with what was on screen.

## X11 apps look small

On a scaled display, X11 apps draw at the largest scale themselves. One that
reads neither `Xft.dpi` nor `GDK_SCALE` stays small; set its own scaling option.

## An applet shows an error icon

Its program ended three times in a minute. The tooltip shows the last line it
wrote to standard error. Fix the program, then disable and enable it in
Settings > Panel, or restart the shell. See [writing applets](applets.md).

## Starting over with a setting

Any setting can be put back to its default from a terminal:

    gsettings reset org.meridian.panel layouts
    gsettings reset-recursively org.meridian.dock

The Panel, Dock and Control Center have Reset to Defaults buttons of their own
for their layouts.
