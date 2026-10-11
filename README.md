# Meridian

Meridian is a Wayland desktop session: the compositor, and the programs that run in it.
The compositor draws and arranges the windows, with workspaces, an overview, tiling and
glass on the GPU. Around it are a top bar and dock, a lock screen, a login screen that
starts the session, a settings app, an xdg-desktop-portal backend for screenshots,
screen sharing and remote input, a polkit agent, and small daemons for sound,
brightness and how much video memory the focused app keeps. X11 apps run in Xwayland,
which the compositor starts and manages.

The [documentation](docs/README.md) covers installing, using and extending it.

## Building and installing

    just build
    sudo just install                          # prefix /usr
    sudo systemctl enable --force meridian-dm  # the login screen, in place of the one there was

`just build` needs Rust 1.92 or newer, `just`, `blueprint-compiler`, gettext, clang and
the development packages for GTK 4.22, libadwaita 1.9, gtk4-layer-shell, libinput,
libseat, libdrm, GBM, libdisplay-info, PipeWire, Opus, PAM, systemd's libudev, Wayland
and xkbcommon. `just install` only copies what the build left in `target/release`, so the
two can run as different users. `just uninstall` removes what `install` put in place,
with the same prefix. The PAM files and udev rule go under `/etc` whatever the prefix.

Screen recordings are encoded on the GPU through Vulkan Video, in H.265 or H.264, where
the driver can encode either; Fedora's own Mesa leaves those encoders out, RPM Fusion's
`mesa-vulkan-drivers-freeworld` has them. Without them, recordings are encoded in H.264
by openh264, which has to be installed.

The shell, the screen lock, the authentication agent, the keyring, the daemon and the
portal run as systemd user units of the session, and systemd starts each again when it
crashes, stops answering or is killed. A part keeps running the build it started with, so
after an install it takes a new login, or `systemctl --user restart meridian-shell` and
the like, for the new one to run.

The desktop's sounds come from the sound theme picked in Settings. A Meridian session
defaults to the Meridian theme, which is packaged on its own; without it, the freedesktop
theme plays.

Started from a text console, `meridian` runs on the displays directly; inside another
session it opens in a window, which is what `just run` does with a debug build.

## Translations

Translations live in `po/`, one catalogue for every program of the session. `just po`
brings each one up to date with the sources; a new language is a line in `po/LINGUAS`
and its `<lang>.po` file.

## License

Meridian is free software under the GNU General Public License, version 3 or later. See
[LICENSE](LICENSE). The protocol definitions in `protocols/` are under the MIT licence
written in each, so any client or compositor can implement them.
