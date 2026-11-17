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
# The PAM files, the udev rule and the module to load go under /etc whatever
# the prefix, as nothing reads them from /usr/local.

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
# Where PAM looks for modules: lib64/security on Fedora, lib/security elsewhere.
pamdir := destdir + env("PAM_MODULE_DIR", "/usr/lib64/security")
release := "target/release"
check_dir := "target/check"
programs := "mdm meridian meridian-greeter meridian-lock meridian-recorder meridian-settings meridian-shell meridian-stream"
pam_module := "libpam_meridian_keyring.so"
helpers := "meridian-daemon meridian-dmem meridian-keyboard meridian-keyring meridian-phone meridian-picture-loader meridian-polkit-agent meridian-records xdg-desktop-portal-meridian"
# Cursor themes beside Meridian's icon theme, which holds the graphite cursors.
cursor_themes := "Meridian-Light Meridian-Classic Meridian-Colour"
# Fills in where the programs are installed, for the files that start them.
paths := "sed -e 's|@bindir@|" + prefix + "/bin|g' -e 's|@libexecdir@|" + libexec + "|g'"
# A desktop entry with the translations of po/ merged in, on standard output.
translated := "msgfmt --desktop -d po -o - --template"
# The toolkit's catalogue, packaged with it.
toolkit_po := "crates/meridian-toolkit/po"
version := `sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1`
issues := "https://github.com/sachesi/meridian/issues"

default:
    @just --list

# Release build of every program, looking for its translations under the install prefix.
build:
    LOCALEDIR={{prefix}}/share/locale LIBEXECDIR={{libexec}} cargo build --release --locked
    {{release}}/meridian-cursor-theme data/cursors {{release}}/icons
    {{release}}/meridian-sound-theme data/sounds/sounds.toml {{release}}/sounds

# Debug build.
build-debug:
    cargo build --locked

# Run the compositor's debug build uninstalled, in a window of the session it is started from.
run *args:
    cargo run --locked -p meridian -- {{args}}

# Run the toolkit's demo uninstalled, in the session it is started from: every widget and pattern on a page of its kind.
demo:
    cargo run --locked -p meridian-toolkit-demo

# Formatting, clippy and the settings app's desktop entry.
check:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    mkdir -p {{check_dir}}
    {{paths}} data/org.meridian.Settings.desktop.in > {{check_dir}}/org.meridian.Settings.desktop
    desktop-file-validate {{check_dir}}/org.meridian.Settings.desktop
    for lang in $(cat po/LINGUAS); do msgfmt --check -o /dev/null po/$lang.po; done
    for lang in $(cat {{toolkit_po}}/LINGUAS); do msgfmt --check -o /dev/null {{toolkit_po}}/$lang.po; done

# Every crate's tests, each in a process of its own (cargo-nextest, settings in
# .config/nextest.toml). They run a headless compositor on the GPU's render node.
test:
    cargo nextest run --workspace --locked
    cargo test --workspace --doc --locked

# The tests inside the crates, no compositor started. With MERIDIAN_TESTS_WITHOUT_GPU=1
# on a machine without a GPU they draw in software, leaving out what only a GPU does.
unit-test:
    cargo test --workspace --lib --bins --locked

# Advisories, licenses and sources of the dependencies.
deny:
    cargo deny check

# Regenerate po/meridian.pot from the sources, desktop entries and schemas,
# and the toolkit's own template from its sources.
pot:
    xgettext --force-po --from-code=UTF-8 --package-name=meridian --package-version={{version}} \
        --msgid-bugs-address={{issues}} --add-comments=Translators --sort-by-file \
        --keyword=gettext_f --keyword=ngettext_f:1,2 --keyword=gettext_noop -o po/meridian.pot \
        $(git ls-files 'crates/*/src/*.rs' 'crates/*/src/**/*.rs' | grep -v '^crates/meridian-toolkit/' | sort)
    xgettext --force-po --from-code=UTF-8 --package-name=meridian-toolkit --package-version={{version}} \
        --msgid-bugs-address={{issues}} --add-comments=Translators --sort-by-file \
        -o {{toolkit_po}}/meridian-toolkit.pot \
        $(git ls-files 'crates/meridian-toolkit/src/*.rs' | sort)
    xgettext --join-existing --from-code=UTF-8 --language=Desktop --sort-by-file -o po/meridian.pot \
        data/*.desktop.in data/item-menu/*.desktop.in

# Merge the templates into every po/<lang>.po listed in po/LINGUAS, and the
# toolkit's into its own.
po: pot
    for lang in $(cat po/LINGUAS); do msgmerge --update --backup=none --quiet po/$lang.po po/meridian.pot; done
    for lang in $(cat po/LINGUAS); do msgfmt --statistics -o /dev/null po/$lang.po; done
    for lang in $(cat {{toolkit_po}}/LINGUAS); do msgmerge --update --backup=none --quiet {{toolkit_po}}/$lang.po {{toolkit_po}}/meridian-toolkit.pot; done

# Regenerate data/locale-data.postcard, the dates and times of every CLDR
# locale, from the latest CLDR (icu4x-datagen 2.3 from crates.io).
locale-data:
    icu4x-datagen --format blob --locales full --overwrite --out data/locale-data.postcard --markers \
        CalendarJapaneseModernV1 CalendarPreferredV1 CalendarWeekV1 DatetimeNamesDayperiodV1 \
        DatetimeNamesMonthBuddhistV1 DatetimeNamesMonthChineseV1 DatetimeNamesMonthCopticV1 DatetimeNamesMonthDangiV1 \
        DatetimeNamesMonthEthiopianV1 DatetimeNamesMonthGregorianV1 DatetimeNamesMonthHebrewV1 DatetimeNamesMonthHijriV1 \
        DatetimeNamesMonthIndianV1 DatetimeNamesMonthJapaneseV1 DatetimeNamesMonthPersianV1 DatetimeNamesMonthRocV1 \
        DatetimeNamesWeekdayV1 DatetimeNamesYearBuddhistV1 DatetimeNamesYearChineseV1 DatetimeNamesYearCopticV1 \
        DatetimeNamesYearDangiV1 DatetimeNamesYearEthiopianV1 DatetimeNamesYearGregorianV1 DatetimeNamesYearHebrewV1 \
        DatetimeNamesYearHijriV1 DatetimeNamesYearIndianV1 DatetimeNamesYearJapaneseV1 DatetimeNamesYearPersianV1 \
        DatetimeNamesYearRocV1 DatetimePatternsDateBuddhistV1 DatetimePatternsDateChineseV1 DatetimePatternsDateCopticV1 \
        DatetimePatternsDateDangiV1 DatetimePatternsDateEthiopianV1 DatetimePatternsDateGregorianV1 DatetimePatternsDateHebrewV1 \
        DatetimePatternsDateHijriV1 DatetimePatternsDateIndianV1 DatetimePatternsDateJapaneseV1 DatetimePatternsDatePersianV1 \
        DatetimePatternsDateRocV1 DatetimePatternsGlueV1 DatetimePatternsTimeV1 DecimalDigitsV1 \
        DecimalSymbolsV1 LocaleLikelySubtagsLanguageV1 LocaleParentsV1

# Install the release build. Does not build: run `just build` first.
install:
    @for program in {{programs}} {{helpers}} {{pam_module}}; do test -x {{release}}/$program || { echo "error: {{release}}/$program missing; run 'just build' first" >&2; exit 1; }; done
    for program in {{programs}}; do install -Dm755 {{release}}/$program {{bindir}}/$program; done
    for program in {{helpers}}; do install -Dm755 {{release}}/$program {{libexecdir}}/$program; done
    # Shell completions, which ask meridian itself what to offer as they go.
    install -d {{datadir}}/bash-completion/completions {{datadir}}/zsh/site-functions {{datadir}}/fish/vendor_completions.d
    {{release}}/meridian completions bash > {{datadir}}/bash-completion/completions/meridian
    {{release}}/meridian completions zsh > {{datadir}}/zsh/site-functions/_meridian
    {{release}}/meridian completions fish > {{datadir}}/fish/vendor_completions.d/meridian.fish
    install -Dm644 data/meridian.portal {{datadir}}/xdg-desktop-portal/portals/meridian.portal
    install -Dm644 data/meridian-portals.conf {{datadir}}/xdg-desktop-portal/meridian-portals.conf
    install -Dm644 -t {{datadir}}/meridian/words data/words/*.tsv
    install -Dm644 data/locale-data.postcard {{datadir}}/meridian/locale-data.postcard
    # Spiral opens folders in a Meridian session, below whatever the user chose.
    install -Dm644 data/meridian-mimeapps.list {{datadir}}/applications/meridian-mimeapps.list
    install -Dm644 data/meridian-lock.pam {{sysconfdir}}/pam.d/meridian-lock
    install -Dm644 data/meridian-stream.pam {{sysconfdir}}/pam.d/meridian-stream
    # The display manager: its service, its PAM services and the login screen's user.
    install -Dm644 data/meridian-login.pam {{sysconfdir}}/pam.d/meridian-login
    install -Dm644 data/meridian-greeter.pam {{sysconfdir}}/pam.d/meridian-greeter
    # The password asked for before a PIN is set or removed.
    install -Dm644 data/meridian-pin.pam {{sysconfdir}}/pam.d/meridian-pin
    # Their keyring module, which hands the login password to the keyring.
    install -Dm755 {{release}}/{{pam_module}} {{pamdir}}/pam_meridian_keyring.so
    install -Dm644 data/meridian-dm.sysusers {{sysusersdir}}/meridian-dm.conf
    install -Dm644 data/meridian-dm.tmpfiles {{tmpfilesdir}}/meridian-dm.conf
    mkdir -p {{systemunitdir}}
    {{paths}} data/meridian-dm.service.in > {{systemunitdir}}/meridian-dm.service
    # Root's part of prioritizing VRAM for the focused app.
    {{paths}} data/meridian-dmem.service.in > {{systemunitdir}}/meridian-dmem.service
    # Brightness over DDC/CI: the displays' I²C buses, for the session's user.
    install -Dm644 data/60-meridian-i2c.rules {{sysconfdir}}/udev/rules.d/60-meridian-i2c.rules
    install -Dm644 data/meridian-i2c.conf {{sysconfdir}}/modules-load.d/meridian-i2c.conf
    # A gamepad on a device showing this PC, made here for games to find.
    install -Dm644 data/60-meridian-uinput.rules {{sysconfdir}}/udev/rules.d/60-meridian-uinput.rules
    mkdir -p {{datadir}}/wayland-sessions {{datadir}}/applications {{datadir}}/dbus-1/services
    # Started with the session, binding graphical-session.target, and with it
    # the shell, the locker, the agent and the phone; the daemon and the
    # portal when D-Bus first asks for them. systemd watches every part and starts it again.
    install -Dm644 data/meridian-session.target {{userunitdir}}/meridian-session.target
    install -Dm644 data/meridian-.service.d/part.conf {{userunitdir}}/meridian-.service.d/part.conf
    install -Dm644 'data/session-meridian\x2dapplets.slice' '{{userunitdir}}/session-meridian\x2dapplets.slice'
    for part in meridian-shell meridian-lock meridian-polkit-agent meridian-keyboard meridian-daemon meridian-records meridian-phone meridian-portal meridian-stream; do {{paths}} data/$part.service.in > {{userunitdir}}/$part.service; done
    # Autostart entries an earlier install left would start them twice.
    rm -f {{sysconfdir}}/xdg/autostart/meridian-shell.desktop {{sysconfdir}}/xdg/autostart/meridian-lock.desktop {{sysconfdir}}/xdg/autostart/meridian-polkit-agent.desktop
    # The keyring, started by the session, by the login handing it the
    # password, or by ssh, over sockets every user's systemd listens on.
    {{paths}} data/meridian-keyring.service.in > {{userunitdir}}/meridian-keyring.service
    install -d {{userunitdir}}/sockets.target.wants
    for socket in meridian-keyring meridian-keyring-ssh; do install -Dm644 data/$socket.socket {{userunitdir}}/$socket.socket; ln -sf ../$socket.socket {{userunitdir}}/sockets.target.wants/$socket.socket; done
    # Display managers list the sessions they can start from wayland-sessions.
    {{translated}} data/meridian.desktop.in | {{paths}} > {{datadir}}/wayland-sessions/meridian.desktop
    {{translated}} data/org.meridian.Settings.desktop.in | {{paths}} > {{datadir}}/applications/org.meridian.Settings.desktop
    # A stream from a PC is started from the Control Center or Settings; the
    # entry an earlier install left runs a command that is no longer there.
    rm -f {{datadir}}/applications/org.meridian.Stream.desktop
    # Search shows Screen Time's icon as an app's.
    install -Dm644 data/icons/screen-time-symbolic.svg {{datadir}}/icons/hicolor/scalable/apps/screen-time-symbolic.svg
    # The desktop's own icons, found by name as the compositor draws its
    # components' views.
    for icon in data/icons/*.svg; do install -Dm644 $icon {{datadir}}/icons/hicolor/scalable/actions/$(basename $icon); done
    # Meridian's mark and Settings' icon, as apps install theirs.
    for icon in data/icons/apps/*.svg; do case $icon in *-symbolic.svg) kind=symbolic ;; *) kind=scalable ;; esac; install -Dm644 $icon {{datadir}}/icons/hicolor/$kind/apps/$(basename $icon); done
    # Meridian's icon theme, the session's default.
    (cd data/icons/Meridian && find . -type f -o -type l) | while read -r file; do install -Dm644 data/icons/Meridian/$file {{datadir}}/icons/Meridian/$file; done
    # Its cursors and the cursor themes beside it; a cursor's other names link to it.
    for theme in Meridian {{cursor_themes}}; do rm -rf {{datadir}}/icons/$theme/cursors; done
    cp -R {{release}}/icons/. {{datadir}}/icons/
    # Meridian's sound theme, the session's default.
    rm -rf {{datadir}}/sounds/Meridian
    mkdir -p {{datadir}}/sounds
    cp -R {{release}}/sounds/. {{datadir}}/sounds/
    for theme in Meridian {{cursor_themes}}; do chmod -R u=rwX,go=rX {{datadir}}/icons/$theme; done
    chmod -R u=rwX,go=rX {{datadir}}/sounds/Meridian
    # Spiral's menu of a picture offers to set it as the wallpaper.
    mkdir -p {{datadir}}/spiral/item-menu
    {{translated}} data/item-menu/meridian-wallpaper.desktop.in | {{paths}} > {{datadir}}/spiral/item-menu/meridian-wallpaper.desktop
    # The top bar's sound, the volume keys and the desktop's sounds go through
    # the daemon over D-Bus, which starts it when first asked.
    {{paths}} data/org.meridian.Daemon.service.in > {{datadir}}/dbus-1/services/org.meridian.Daemon.service
    # Contacts, calls and messages go through the book, which D-Bus starts
    # when first asked.
    {{paths}} data/org.meridian.Records.service.in > {{datadir}}/dbus-1/services/org.meridian.Records.service
    {{paths}} data/org.meridian.Phone.service.in > {{datadir}}/dbus-1/services/org.meridian.Phone.service
    {{paths}} data/org.freedesktop.impl.portal.desktop.meridian.service.in > {{datadir}}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service
    for lang in $(cat po/LINGUAS); do install -d {{datadir}}/locale/$lang/LC_MESSAGES; msgfmt -o {{datadir}}/locale/$lang/LC_MESSAGES/meridian.mo po/$lang.po; done
    for lang in $(cat {{toolkit_po}}/LINGUAS); do install -d {{datadir}}/locale/$lang/LC_MESSAGES; msgfmt -o {{datadir}}/locale/$lang/LC_MESSAGES/meridian-toolkit.mo {{toolkit_po}}/$lang.po; done
    # A staged install (DESTDIR) leaves the caches to the package manager's triggers.
    [ -n "{{destdir}}" ] || update-desktop-database -q {{datadir}}/applications || true
    [ -n "{{destdir}}" ] || gtk-update-icon-cache -qtf {{datadir}}/icons/hicolor || true
    [ -n "{{destdir}}" ] || gtk-update-icon-cache -qtf {{datadir}}/icons/Meridian || true
    [ -n "{{destdir}}" ] || { systemd-sysusers meridian-dm.conf && systemd-tmpfiles --create meridian-dm.conf && systemctl daemon-reload; } || true
    # Root's part of prioritizing VRAM for the focused app, restarted onto the
    # build just installed; on a kernel without the dmem controller it is
    # enabled but does not start.
    [ -n "{{destdir}}" ] || { systemctl enable meridian-dmem.service && systemctl restart meridian-dmem.service; } || true
    [ -n "{{destdir}}" ] || { modprobe i2c-dev && udevadm control --reload && udevadm trigger --subsystem-match=i2c-dev; } || true
    @echo "installed to {{prefix}}"

# Remove what `install` put in place, with the same prefix.
uninstall:
    systemctl disable --now meridian-dmem.service || true
    for program in {{programs}}; do rm -f {{bindir}}/$program; done
    for program in {{helpers}}; do rm -f {{libexecdir}}/$program; done
    rm -f {{datadir}}/bash-completion/completions/meridian {{datadir}}/zsh/site-functions/_meridian {{datadir}}/fish/vendor_completions.d/meridian.fish
    rm -f {{datadir}}/glib-2.0/schemas/org.meridian.*.gschema.xml
    rm -f {{datadir}}/xdg-desktop-portal/portals/meridian.portal {{datadir}}/xdg-desktop-portal/meridian-portals.conf
    rm -f {{sysconfdir}}/pam.d/meridian-lock {{sysconfdir}}/pam.d/meridian-stream {{sysconfdir}}/pam.d/meridian-login {{sysconfdir}}/pam.d/meridian-greeter {{sysconfdir}}/pam.d/meridian-pin
    rm -f {{pamdir}}/pam_meridian_keyring.so
    rm -f {{sysusersdir}}/meridian-dm.conf {{tmpfilesdir}}/meridian-dm.conf {{systemunitdir}}/meridian-dm.service {{systemunitdir}}/meridian-dmem.service
    rm -f {{sysconfdir}}/udev/rules.d/60-meridian-i2c.rules {{sysconfdir}}/modules-load.d/meridian-i2c.conf
    rm -f {{sysconfdir}}/udev/rules.d/60-meridian-uinput.rules
    rm -f {{datadir}}/wayland-sessions/meridian.desktop {{datadir}}/applications/org.meridian.Settings.desktop {{datadir}}/applications/org.meridian.Stream.desktop {{datadir}}/applications/meridian-mimeapps.list
    rm -f {{datadir}}/spiral/item-menu/meridian-wallpaper.desktop
    rm -f {{datadir}}/meridian/locale-data.postcard
    rm -f {{datadir}}/icons/hicolor/scalable/apps/screen-time-symbolic.svg
    for icon in data/icons/*.svg; do rm -f {{datadir}}/icons/hicolor/scalable/actions/$(basename $icon); done
    rm -f {{datadir}}/icons/hicolor/scalable/apps/meridian.svg {{datadir}}/icons/hicolor/scalable/apps/meridian-light.svg {{datadir}}/icons/hicolor/symbolic/apps/meridian-symbolic.svg
    rm -f {{datadir}}/icons/hicolor/scalable/apps/org.meridian.Settings.svg {{datadir}}/icons/hicolor/symbolic/apps/org.meridian.Settings-symbolic.svg
    rm -rf {{datadir}}/icons/Meridian
    for theme in {{cursor_themes}}; do rm -rf {{datadir}}/icons/$theme; done
    rm -rf {{datadir}}/sounds/Meridian
    rm -f {{userunitdir}}/meridian-session.target {{userunitdir}}/meridian-.service.d/part.conf
    rm -f '{{userunitdir}}/session-meridian\x2dapplets.slice'
    for part in meridian-shell meridian-lock meridian-polkit-agent meridian-keyboard meridian-daemon meridian-records meridian-phone meridian-portal meridian-stream; do rm -f {{userunitdir}}/$part.service; done
    rm -f {{userunitdir}}/meridian-keyring.service
    for socket in meridian-keyring meridian-keyring-ssh; do rm -f {{userunitdir}}/$socket.socket {{userunitdir}}/sockets.target.wants/$socket.socket; done
    rm -f {{datadir}}/dbus-1/services/org.meridian.Daemon.service {{datadir}}/dbus-1/services/org.meridian.Records.service {{datadir}}/dbus-1/services/org.meridian.Phone.service {{datadir}}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service
    for lang in $(cat po/LINGUAS); do rm -f {{datadir}}/locale/$lang/LC_MESSAGES/meridian.mo; done
    for lang in $(cat {{toolkit_po}}/LINGUAS); do rm -f {{datadir}}/locale/$lang/LC_MESSAGES/meridian-toolkit.mo; done
    glib-compile-schemas {{datadir}}/glib-2.0/schemas || true
    update-desktop-database -q {{datadir}}/applications || true
    gtk-update-icon-cache -qtf {{datadir}}/icons/hicolor || true
