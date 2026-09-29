# Meridian build and install tasks.
#
# `build` needs cargo; `install` only copies what is already in target/release,
# so the two can run as different users sharing this directory: build in the
# container, install on the host.
#
#   just build
#   sudo just install              (prefix /usr)
#   sudo just prefix=/usr/local install
#   sudo just uninstall
#   sudo systemctl enable --force meridian-dm   (the login screen, in place of
#                                                the display manager there was)
#
# The autostart entries, the PAM files, the udev rule and the module to load
# go under /etc whatever the prefix, as nothing reads them from /usr/local.

set shell := ["bash", "-euo", "pipefail", "-c"]

prefix := env("PREFIX", "/usr")
destdir := env("DESTDIR", "")
# Distributions without /usr/libexec pass their own, e.g. libexec=/usr/lib/meridian.
libexec := prefix + "/libexec"
bindir := destdir + prefix + "/bin"
libexecdir := destdir + libexec
datadir := destdir + prefix + "/share"
userunitdir := destdir + prefix + "/lib/systemd/user"
systemunitdir := destdir + prefix + "/lib/systemd/system"
sysusersdir := destdir + prefix + "/lib/sysusers.d"
tmpfilesdir := destdir + prefix + "/lib/tmpfiles.d"
sysconfdir := destdir + "/etc"
release := "target/release"
programs := "mdm meridian meridian-lock meridian-settings meridian-shell"
helpers := "meridian-daemon meridian-dmem meridian-polkit-agent xdg-desktop-portal-meridian"
# Fills in where the programs are installed, for the files that start them.
paths := "sed -e 's|@bindir@|" + prefix + "/bin|g' -e 's|@libexecdir@|" + libexec + "|g'"

default:
    @just --list

# Release build of every program.
build:
    cargo build --release --locked

# Debug build.
build-debug:
    cargo build

test:
    cargo test --workspace

# Lints: rustfmt, clippy and the schemas.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    glib-compile-schemas --strict --dry-run data

# Install the release build. Does not build: run `just build` first.
install:
    @for program in {{programs}} {{helpers}}; do test -x {{release}}/$program || { echo "error: {{release}}/$program missing; run 'just build' first" >&2; exit 1; }; done
    for program in {{programs}}; do install -Dm755 {{release}}/$program {{bindir}}/$program; done
    for program in {{helpers}}; do install -Dm755 {{release}}/$program {{libexecdir}}/$program; done
    install -Dm644 -t {{datadir}}/glib-2.0/schemas data/*.gschema.xml
    install -Dm644 data/meridian.portal {{datadir}}/xdg-desktop-portal/portals/meridian.portal
    install -Dm644 data/meridian-portals.conf {{datadir}}/xdg-desktop-portal/meridian-portals.conf
    # Spiral opens folders in a Meridian session, below whatever the user chose.
    install -Dm644 data/meridian-mimeapps.list {{datadir}}/applications/meridian-mimeapps.list
    install -Dm644 data/meridian-lock.pam {{sysconfdir}}/pam.d/meridian-lock
    # The display manager: its service, its PAM services and the login screen's user.
    install -Dm644 data/meridian-login.pam {{sysconfdir}}/pam.d/meridian-login
    install -Dm644 data/meridian-greeter.pam {{sysconfdir}}/pam.d/meridian-greeter
    install -Dm644 data/meridian-dm.sysusers {{sysusersdir}}/meridian-dm.conf
    install -Dm644 data/meridian-dm.tmpfiles {{tmpfilesdir}}/meridian-dm.conf
    mkdir -p {{systemunitdir}}
    {{paths}} data/meridian-dm.service.in > {{systemunitdir}}/meridian-dm.service
    # Root's part of prioritizing VRAM for the focused app.
    {{paths}} data/meridian-dmem.service.in > {{systemunitdir}}/meridian-dmem.service
    # Brightness over DDC/CI: the displays' I²C buses, for the session's user.
    install -Dm644 data/60-meridian-i2c.rules {{sysconfdir}}/udev/rules.d/60-meridian-i2c.rules
    install -Dm644 data/meridian-i2c.conf {{sysconfdir}}/modules-load.d/meridian-i2c.conf
    mkdir -p {{datadir}}/wayland-sessions {{datadir}}/applications {{datadir}}/dbus-1/services {{sysconfdir}}/xdg/autostart
    # Started with the session, binding graphical-session.target.
    install -Dm644 data/meridian-session.target {{userunitdir}}/meridian-session.target
    # Display managers list the sessions they can start from wayland-sessions.
    {{paths}} data/meridian.desktop.in > {{datadir}}/wayland-sessions/meridian.desktop
    {{paths}} data/org.meridian.Settings.desktop.in > {{datadir}}/applications/org.meridian.Settings.desktop
    # Glass' colours, for apps that draw glass here as the shell does.
    install -Dm644 data/glass.css {{datadir}}/meridian/glass.css
    # Spiral's desktop menu offers these two beside its own entries.
    mkdir -p {{datadir}}/spiral/desktop-menu
    for entry in meridian-background meridian-displays; do {{paths}} data/desktop-menu/$entry.desktop.in > {{datadir}}/spiral/desktop-menu/$entry.desktop; done
    # The top bar's sound and the volume keys go through the daemon over D-Bus,
    # which starts it when first asked.
    {{paths}} data/org.meridian.Daemon.service.in > {{datadir}}/dbus-1/services/org.meridian.Daemon.service
    {{paths}} data/org.freedesktop.impl.portal.desktop.meridian.service.in > {{datadir}}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service
    # Nothing D-Bus activates the shell, the locker or the agent; the session starts them.
    for entry in meridian-shell meridian-lock meridian-polkit-agent; do {{paths}} data/$entry.desktop.in > {{sysconfdir}}/xdg/autostart/$entry.desktop; done
    # A staged install (DESTDIR) leaves the caches to the package manager's triggers.
    [ -n "{{destdir}}" ] || glib-compile-schemas {{datadir}}/glib-2.0/schemas
    [ -n "{{destdir}}" ] || update-desktop-database -q {{datadir}}/applications || true
    [ -n "{{destdir}}" ] || { systemd-sysusers meridian-dm.conf && systemd-tmpfiles --create meridian-dm.conf && systemctl daemon-reload; } || true
    # Root's part of prioritizing VRAM for the focused app, restarted onto the
    # build just installed; on a kernel without the dmem controller it is
    # enabled but does not start.
    [ -n "{{destdir}}" ] || { systemctl enable meridian-dmem.service && systemctl restart meridian-dmem.service; } || true
    [ -n "{{destdir}}" ] || { modprobe i2c-dev && udevadm control --reload && udevadm trigger --subsystem-match=i2c-dev; } || true
    @echo "installed to {{prefix}}"

uninstall:
    systemctl disable --now meridian-dmem.service || true
    for program in {{programs}}; do rm -f {{bindir}}/$program; done
    for program in {{helpers}}; do rm -f {{libexecdir}}/$program; done
    rm -f {{datadir}}/glib-2.0/schemas/org.meridian.*.gschema.xml
    rm -f {{datadir}}/xdg-desktop-portal/portals/meridian.portal {{datadir}}/xdg-desktop-portal/meridian-portals.conf
    rm -f {{sysconfdir}}/pam.d/meridian-lock {{sysconfdir}}/pam.d/meridian-login {{sysconfdir}}/pam.d/meridian-greeter
    rm -f {{sysusersdir}}/meridian-dm.conf {{tmpfilesdir}}/meridian-dm.conf {{systemunitdir}}/meridian-dm.service {{systemunitdir}}/meridian-dmem.service
    rm -f {{sysconfdir}}/udev/rules.d/60-meridian-i2c.rules {{sysconfdir}}/modules-load.d/meridian-i2c.conf
    rm -f {{datadir}}/wayland-sessions/meridian.desktop {{datadir}}/applications/org.meridian.Settings.desktop {{datadir}}/applications/meridian-mimeapps.list
    rm -f {{datadir}}/spiral/desktop-menu/meridian-background.desktop {{datadir}}/spiral/desktop-menu/meridian-displays.desktop
    rm -f {{datadir}}/meridian/glass.css
    rm -f {{userunitdir}}/meridian-session.target
    rm -f {{datadir}}/dbus-1/services/org.meridian.Daemon.service {{datadir}}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service
    rm -f {{sysconfdir}}/xdg/autostart/meridian-shell.desktop {{sysconfdir}}/xdg/autostart/meridian-lock.desktop {{sysconfdir}}/xdg/autostart/meridian-polkit-agent.desktop
    glib-compile-schemas {{datadir}}/glib-2.0/schemas || true
    update-desktop-database -q {{datadir}}/applications || true
