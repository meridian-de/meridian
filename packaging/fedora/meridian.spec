# Link against Fedora's shared libopus by dropping opusic-sys's bundled default.
%bcond system_opus 1
# Install per-subpackage systemd presets directly for standalone repositories;
# pass --without bundled_presets when distribution presets carry these entries.
%bcond bundled_presets 1

# Filter the PAM module from automatic shared-library Provides.
%global __provides_exclude_from ^%{_libdir}/security/.*\\.so$

Name:           meridian
Version:        0.1.2
Release:        1%{?dist}
Summary:        Wayland desktop environment and compositor

# Own crates: GPL-3.0-or-later and (Apache-2.0 OR MIT).
# Statically linked dependency breakdown is installed in LICENSE.dependencies.
License:        (0BSD OR Apache-2.0 OR MIT) AND Apache-2.0 AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND BSD-2-Clause AND BSD-3-Clause AND GPL-3.0-or-later AND ISC AND MIT AND (MIT OR Unlicense) AND Unicode-3.0 AND Zlib
URL:            https://github.com/meridian-de/meridian
Source0:        %{url}/archive/refs/tags/v%{version}.tar.gz#/%{name}-%{version}.tar.gz
# Offline vendored crate sources produced for each tagged release.
Source1:        %{url}/releases/download/v%{version}/%{name}-%{version}-vendor.tar.xz
# Per-subpackage systemd presets so each %%post finds its rules in any order.
Source2:        90-meridian.preset
Source3:        90-meridian-keyring.preset
Source4:        90-meridian-stream.preset
Source5:        90-meridian-stream-user.preset

# seccompiler 0.5 supports x86_64, aarch64, and riscv64 on Linux.
ExclusiveArch:  x86_64 aarch64 riscv64

BuildRequires:  cargo-rpm-macros >= 24
BuildRequires:  clang-devel
BuildRequires:  desktop-file-utils
BuildRequires:  fonts-filesystem
BuildRequires:  gcc
BuildRequires:  glslang
BuildRequires:  rust >= 1.92
BuildRequires:  spirv-tools
BuildRequires:  systemd-rpm-macros
BuildRequires:  pkgconfig(fontconfig)
BuildRequires:  pkgconfig(gbm)
BuildRequires:  pkgconfig(libdisplay-info)
BuildRequires:  pkgconfig(libdrm)
BuildRequires:  pkgconfig(libinput)
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  pkgconfig(libseat)
BuildRequires:  pkgconfig(libspa-0.2)
BuildRequires:  pkgconfig(libudev)
BuildRequires:  pkgconfig(pam)
BuildRequires:  pkgconfig(wayland-client)
BuildRequires:  pkgconfig(wayland-server)
BuildRequires:  pkgconfig(xkbcommon)
%if %{with system_opus}
BuildRequires:  pkgconfig(opus) >= 1.5.0
BuildRequires:  python3
%else
BuildRequires:  cmake
%endif

Requires:       %{name}-cursor-themes = %{version}-%{release}
Requires:       %{name}-data = %{version}-%{release}
Requires:       %{name}-icon-theme = %{version}-%{release}
Requires:       %{name}-keyring%{?_isa} = %{version}-%{release}
Requires:       %{name}-manrope-fonts = %{version}-%{release}
Requires:       %{name}-picture-loader%{?_isa} = %{version}-%{release}
Requires:       %{name}-portal%{?_isa} = %{version}-%{release}
Requires:       %{name}-sound-theme = %{version}-%{release}
Requires:       dbus-common
Requires:       google-roboto-fonts
Requires:       pam
Requires:       polkit
# ash loads libvulkan.so.1 dynamically at run time.
Requires:       vulkan-loader%{?_isa}
%{?systemd_ordering}

Recommends:     %{name}-stream%{?_isa} = %{version}-%{release}
Recommends:     NetworkManager
Recommends:     bluez
Recommends:     google-noto-color-emoji-fonts
Recommends:     mesa-vulkan-drivers%{?_isa}
Recommends:     power-profiles-daemon
Recommends:     upower
Recommends:     wireplumber
Recommends:     xorg-x11-server-Xwayland >= 22.1

Suggests:       %{name}-dm%{?_isa} = %{version}-%{release}
Suggests:       libdav1d%{?_isa}
Suggests:       libvpx%{?_isa}
Suggests:       openh264%{?_isa}

%description
Meridian is a Wayland desktop environment written in Rust with a Vulkan
renderer. This package installs the compositor, session launcher, shell,
screen locker, settings application, authentication agent, on-screen keyboard,
screen recorder, brightness and audio daemon, DDC/CI helper, and memory
management service.

%package dm
Summary:        Display manager and greeter for Meridian
License:        (0BSD OR Apache-2.0 OR MIT) AND Apache-2.0 AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND BSD-2-Clause AND BSD-3-Clause AND GPL-3.0-or-later AND ISC AND MIT AND (MIT OR Unlicense) AND Unicode-3.0 AND Zlib
Requires:       %{name}%{?_isa} = %{version}-%{release}
Requires:       pam
Provides:       service(graphical-login) = %{name}-dm
%{?systemd_ordering}

%description dm
Display manager (mdm) and Wayland greeter for Meridian, including its PAM
service configurations, systemd unit, sysusers entry, and tmpfiles entry.
The service stays disabled on install until enabled with
"systemctl enable --force meridian-dm".

%package keyring
Summary:        Secret keyring daemon and PAM unlock module for Meridian
License:        (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR MIT) AND BSD-3-Clause AND GPL-3.0-or-later AND MIT AND (MIT OR Unlicense) AND Unicode-3.0
Requires:       pam%{?_isa}
%{?systemd_ordering}

%description keyring
Socket-activated secret storage and SSH agent daemon for Meridian, along with
pam_meridian_keyring.so to unlock the keyring during login and screen unlock.

%package portal
Summary:        XDG desktop portal backend for Meridian
License:        (0BSD OR Apache-2.0 OR MIT) AND Apache-2.0 AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND BSD-2-Clause AND BSD-3-Clause AND GPL-3.0-or-later AND ISC AND MIT AND (MIT OR Unlicense) AND Unicode-3.0 AND Zlib
Requires:       %{name}%{?_isa} = %{version}-%{release}
Requires:       dbus-common
Requires:       xdg-desktop-portal
Recommends:     xdg-desktop-portal-gtk
%{?systemd_ordering}

%description portal
Portal backend implementing access, clipboard, global shortcuts, inhibit,
input capture, remote desktop, screencast, screenshot, secret, settings, and
wallpaper interfaces for sandboxed applications running under Meridian.

%package stream
Summary:        Remote display streaming client and host service for Meridian
License:        Apache-2.0 AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR GPL-2.0-only) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND BSD-2-Clause AND BSD-3-Clause AND GPL-3.0-or-later AND ISC AND MIT AND (MIT OR Unlicense) AND Unicode-3.0
Requires:       pam
# ash loads libvulkan.so.1 dynamically at run time.
Requires:       vulkan-loader%{?_isa}
Recommends:     %{name}-keyring%{?_isa} = %{version}-%{release}
Recommends:     mesa-vulkan-drivers%{?_isa}
Suggests:       libdav1d%{?_isa}
Suggests:       libvpx%{?_isa}
Suggests:       openh264%{?_isa}
%{?systemd_ordering}

%description stream
Streaming player and host daemon for sharing a Meridian display with paired
devices, including its PAM configuration and socket-activated virtual gamepad
helper.

%package picture-loader
Summary:        Sandboxed out-of-process image decoder helper for Meridian
License:        (0BSD OR Apache-2.0 OR MIT) AND (Apache-2.0 OR Apache-2.0 WITH LLVM-exception OR MIT) AND (Apache-2.0 OR BSD-2-Clause OR MIT) AND (Apache-2.0 OR BSD-3-Clause) AND (Apache-2.0 OR MIT) AND (Apache-2.0 OR MIT OR Zlib) AND BSD-2-Clause AND BSD-3-Clause AND (BSD-3-Clause OR MIT) AND ISC AND MIT AND (MIT OR Unlicense) AND Unicode-3.0 AND Zlib
Suggests:       libdav1d%{?_isa}
Suggests:       libvpx%{?_isa}
Suggests:       openh264%{?_isa}

%description picture-loader
Standalone executable that decodes untrusted image and media poster bytes
inside a Landlock and seccomp sandbox for Meridian and meridian-toolkit
applications.

%package data
Summary:        Locale data, word lists, and translations for Meridian
License:        GPL-3.0-or-later AND Unicode-3.0 AND CC-BY-SA-4.0
BuildArch:      noarch

%description data
Architecture-independent CLDR locale data, on-screen keyboard word frequency
lists, and Fluent translation catalogs for Meridian.

%package icon-theme
Summary:        Icon theme for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch
Requires:       hicolor-icon-theme

%description icon-theme
Default icon theme and hicolor application and action icons for Meridian.

%package cursor-themes
Summary:        Cursor themes for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch

%description cursor-themes
Meridian, Meridian-Light, Meridian-Classic, and Meridian-Colour Xcursor
themes.

%package sound-theme
Summary:        Sound theme for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch

%description sound-theme
Default system event sound theme for Meridian.

%package manrope-fonts
Summary:        Manrope variable sans-serif font packaged for Meridian
License:        OFL-1.1
BuildArch:      noarch
Requires:       fonts-filesystem

%description manrope-fonts
Variable-weight Manrope font installed as Meridian's primary interface
typeface.

%package bash-completion
Summary:        Bash completion for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch
Requires:       %{name} = %{version}-%{release}
Requires:       filesystem
Supplements:    (%{name} and bash-completion)

%description bash-completion
Bash shell completion definitions for the meridian command.

%package zsh-completion
Summary:        Zsh completion for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch
Requires:       %{name} = %{version}-%{release}
Requires:       filesystem
Supplements:    (%{name} and zsh)

%description zsh-completion
Zsh shell completion definitions for the meridian command.

%package fish-completion
Summary:        Fish completion for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch
Requires:       %{name} = %{version}-%{release}
Requires:       filesystem
Supplements:    (%{name} and fish)

%description fish-completion
Fish shell completion definitions for the meridian command.

%package spiral-integration
Summary:        File manager menu entries and directory association for Meridian
License:        GPL-3.0-or-later
BuildArch:      noarch
Requires:       %{name} = %{version}-%{release}
Supplements:    (%{name} and spiral)

%description spiral-integration
Desktop and item context menu entries under %{_datadir}/spiral and the
inode/directory MIME association connecting Meridian settings with spiral.

%prep
%autosetup -n %{name}-%{version} -b 1
%cargo_prep -v vendor
# Upstream crates occasionally ship executable source files whose #![...]
# attributes trip brp-mangle-shebangs when copied into debugsource.
find vendor -type f \( -name '*.rs' -o -name '*.c' -o -name '*.h' \) -perm /111 -exec chmod -x {} +
%if %{with system_opus}
# opus 0.4 enables opusic-sys's bundled default unconditionally; drop it and
# remove the bundled C tree so pkg-config resolves Fedora's shared libopus.
python3 - <<'PY'
import glob, hashlib, json, pathlib, shutil
manifests = sorted(glob.glob("vendor/opusic-sys*/Cargo.toml"))
if not manifests:
    raise SystemExit("no vendored opusic-sys crate found")
for manifest_str in manifests:
    manifest = pathlib.Path(manifest_str)
    original = manifest.read_text(encoding="utf-8")
    updated = original.replace('default = ["bundled"]', "default = []", 1)
    if updated == original:
        raise SystemExit(f"expected bundled default feature in {manifest}")
    manifest.write_text(updated, encoding="utf-8")
    bundled_dir = manifest.parent / "opus"
    if bundled_dir.is_dir():
        shutil.rmtree(bundled_dir)
    checksum_path = manifest.parent / ".cargo-checksum.json"
    checksum = json.loads(checksum_path.read_text(encoding="utf-8"))
    files = {k: v for k, v in checksum["files"].items() if not k.startswith("opus/")}
    files["Cargo.toml"] = hashlib.sha256(updated.encode("utf-8")).hexdigest()
    checksum["files"] = files
    checksum_path.write_text(json.dumps(checksum, separators=(",", ":")), encoding="utf-8")
PY
%endif

%build
# Limit concurrent thin-LTO debuginfo=2 rustc links to fit builder memory.
# Export RPM_BUILD_NCPUS explicitly because RPM 6 expands %%{_smp_mflags} to it.
%constrain_build -m 8192
export RPM_BUILD_NCPUS="%{_smp_build_ncpus}"
export BINDIR="%{_bindir}"
export LIBEXECDIR="%{_libexecdir}"
export MERIDIAN_POLKIT_AGENT_HELPER="%{_prefix}/lib/polkit-1/polkit-agent-helper-1"
# meridian-cursor-theme and meridian-sound-theme only run during build to
# render cursor bitmaps and Ogg Vorbis files; neither binary is packaged.
%{cargo_build} \
  -p meridian \
  -p meridian-cursor-theme \
  -p meridian-daemon \
  -p meridian-dm \
  -p meridian-dmem \
  -p meridian-greeter \
  -p meridian-keyboard \
  -p meridian-keyring \
  -p meridian-keyring-pam \
  -p meridian-lock \
  -p meridian-picture-loader \
  -p meridian-polkit-agent \
  -p meridian-portal \
  -p meridian-recorder \
  -p meridian-settings \
  -p meridian-shell \
  -p meridian-sound-theme \
  -p meridian-stream

target/rpm/meridian-cursor-theme data/cursors target/rpm/icons
target/rpm/meridian-sound-theme data/sounds/sounds.toml target/rpm/sounds

%cargo_license_summary
%{cargo_license} > LICENSE.dependencies
# Invoke cargo tree directly because cargo2rpm formats -p as literal "{package}".
%{__cargo} tree -Z avoid-dev-deps --package=meridian-picture-loader --offline \
  --edges=no-build,no-dev,no-proc-macro --prefix=none --format '{l}: {p}' \
  | sort -u > LICENSE.dependencies.picture-loader
%cargo_vendor_manifest
chmod 0644 LICENSE.dependencies LICENSE.dependencies.picture-loader cargo-vendor.txt

%install
render_template() {
  sed \
    -e 's|@bindir@|%{_bindir}|g' \
    -e 's|@libexecdir@|%{_libexecdir}|g' \
    -e 's|@datadir@|%{_datadir}|g' \
    "$1" | install -Dpm 0644 /dev/stdin "$2"
}

for program in mdm meridian meridian-greeter meridian-lock meridian-recorder \
               meridian-settings meridian-shell meridian-stream; do
  install -Dpm 0755 "target/rpm/${program}" "%{buildroot}%{_bindir}/${program}"
done

for helper in meridian-compositor meridian-daemon meridian-ddc-helper \
              meridian-dmem meridian-keyboard meridian-keyring \
              meridian-picture-loader meridian-polkit-agent \
              meridian-stream-serve meridian-uinput-helper \
              xdg-desktop-portal-meridian; do
  install -Dpm 0755 "target/rpm/${helper}" "%{buildroot}%{_libexecdir}/${helper}"
done

install -Dpm 0755 target/rpm/libpam_meridian_keyring.so \
  %{buildroot}%{_libdir}/security/pam_meridian_keyring.so

target/rpm/meridian completions bash \
  | install -Dpm 0644 /dev/stdin %{buildroot}%{bash_completions_dir}/meridian
target/rpm/meridian completions zsh \
  | install -Dpm 0644 /dev/stdin %{buildroot}%{zsh_completions_dir}/_meridian
target/rpm/meridian completions fish \
  | install -Dpm 0644 /dev/stdin %{buildroot}%{fish_completions_dir}/meridian.fish

install -Dpm 0644 data/meridian.portal \
  %{buildroot}%{_datadir}/xdg-desktop-portal/portals/meridian.portal
install -Dpm 0644 data/meridian-portals.conf \
  %{buildroot}%{_datadir}/xdg-desktop-portal/meridian-portals.conf

install -Dpm 0644 data/locale-data.postcard \
  %{buildroot}%{_datadir}/meridian/locale-data.postcard
install -Dpm 0644 -t %{buildroot}%{_datadir}/meridian/words data/words/*.tsv
cp -p data/words/LICENSE.txt words-LICENSE.txt

install -Dpm 0644 'data/fonts/Manrope[wght].ttf' \
  '%{buildroot}%{_fontbasedir}/meridian-manrope/Manrope[wght].ttf'

for service in meridian-lock meridian-stream meridian-login meridian-greeter meridian-pin; do
  install -Dpm 0644 "data/${service}.pam" "%{buildroot}%{_sysconfdir}/pam.d/${service}"
done

install -Dpm 0644 data/meridian-dm.sysusers %{buildroot}%{_sysusersdir}/meridian-dm.conf
install -Dpm 0644 data/meridian-dm.tmpfiles %{buildroot}%{_tmpfilesdir}/meridian-dm.conf
install -dpm 0750 %{buildroot}%{_sharedstatedir}/meridian-greeter
install -dpm 0700 %{buildroot}%{_sharedstatedir}/meridian-dm

for unit in meridian-dm meridian-dmem meridian-ddc meridian-uinput; do
  render_template "data/${unit}.service.in" "%{buildroot}%{_unitdir}/${unit}.service"
done
for socket in meridian-ddc meridian-uinput; do
  install -Dpm 0644 "data/${socket}.socket" "%{buildroot}%{_unitdir}/${socket}.socket"
done
install -Dpm 0644 data/meridian-i2c.conf %{buildroot}%{_modulesloaddir}/meridian-i2c.conf

install -Dpm 0644 data/meridian-session.target \
  %{buildroot}%{_userunitdir}/meridian-session.target
install -Dpm 0644 data/meridian-.service.d/part.conf \
  %{buildroot}%{_userunitdir}/meridian-.service.d/part.conf
install -Dpm 0644 'data/session-meridian\x2dapplets.slice' \
  '%{buildroot}%{_userunitdir}/session-meridian\x2dapplets.slice'
for unit in meridian-shell meridian-lock meridian-polkit-agent meridian-keyboard \
            meridian-daemon meridian-portal meridian-stream meridian-keyring; do
  render_template "data/${unit}.service.in" "%{buildroot}%{_userunitdir}/${unit}.service"
done
for socket in meridian-keyring meridian-keyring-ssh; do
  install -Dpm 0644 "data/${socket}.socket" "%{buildroot}%{_userunitdir}/${socket}.socket"
done

%if %{with bundled_presets}
install -Dpm 0644 %{SOURCE2} %{buildroot}%{_presetdir}/90-meridian.preset
install -Dpm 0644 %{SOURCE3} %{buildroot}%{_userpresetdir}/90-meridian-keyring.preset
install -Dpm 0644 %{SOURCE4} %{buildroot}%{_presetdir}/90-meridian-stream.preset
install -Dpm 0644 %{SOURCE5} %{buildroot}%{_userpresetdir}/90-meridian-stream.preset
%endif

render_template data/meridian.desktop.in \
  %{buildroot}%{_datadir}/wayland-sessions/meridian.desktop
render_template data/org.meridian.Settings.desktop.in \
  %{buildroot}%{_datadir}/applications/org.meridian.Settings.desktop
install -Dpm 0644 data/meridian-mimeapps.list \
  %{buildroot}%{_datadir}/applications/meridian-mimeapps.list

for entry in meridian-background meridian-displays; do
  render_template "data/desktop-menu/${entry}.desktop.in" \
    "%{buildroot}%{_datadir}/spiral/desktop-menu/${entry}.desktop"
done
render_template data/item-menu/meridian-wallpaper.desktop.in \
  %{buildroot}%{_datadir}/spiral/item-menu/meridian-wallpaper.desktop

install -Dpm 0644 data/icons/screen-time-symbolic.svg \
  %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/screen-time-symbolic.svg
for icon in data/icons/*.svg; do
  install -Dpm 0644 "$icon" \
    "%{buildroot}%{_datadir}/icons/hicolor/scalable/actions/$(basename "$icon")"
done
for icon in data/icons/apps/*.svg; do
  case "$icon" in
    *-symbolic.svg) kind=symbolic ;;
    *) kind=scalable ;;
  esac
  install -Dpm 0644 "$icon" \
    "%{buildroot}%{_datadir}/icons/hicolor/${kind}/apps/$(basename "$icon")"
done

install -dpm 0755 %{buildroot}%{_datadir}/icons/Meridian
cp -a data/icons/Meridian/. %{buildroot}%{_datadir}/icons/Meridian/
rm -rf %{buildroot}%{_datadir}/icons/Meridian/cursors
cp -a target/rpm/icons/. %{buildroot}%{_datadir}/icons/
chmod -R u=rwX,go=rX \
  %{buildroot}%{_datadir}/icons/Meridian \
  %{buildroot}%{_datadir}/icons/Meridian-Light \
  %{buildroot}%{_datadir}/icons/Meridian-Classic \
  %{buildroot}%{_datadir}/icons/Meridian-Colour

install -dpm 0755 %{buildroot}%{_datadir}/sounds
cp -a target/rpm/sounds/. %{buildroot}%{_datadir}/sounds/
chmod -R u=rwX,go=rX %{buildroot}%{_datadir}/sounds/Meridian

render_template data/org.meridian.Daemon.service.in \
  %{buildroot}%{_datadir}/dbus-1/services/org.meridian.Daemon.service
render_template data/org.freedesktop.impl.portal.desktop.meridian.service.in \
  %{buildroot}%{_datadir}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service

# English strings are compiled in; tag runtime Fluent catalogs with %%lang.
: > meridian-data.lang
for catalog in locale/*/meridian.ftl crates/meridian-toolkit/locale/*/meridian-toolkit.ftl; do
  lang=$(basename "$(dirname "$catalog")")
  [ "$lang" = "en-US" ] && continue
  filename=$(basename "$catalog")
  install -Dpm 0644 "$catalog" "%{buildroot}%{_datadir}/locale/${lang}/${filename}"
  echo "%%lang(${lang}) %{_datadir}/locale/${lang}/${filename}" >> meridian-data.lang
done
sort -u -o meridian-data.lang meridian-data.lang
# Clear inherited setgid or default ACL bits on staged directories outside /var/lib.
find %{buildroot} -type d ! -path '%{buildroot}%{_sharedstatedir}/meridian-*' -exec chmod 00755 {} +

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/org.meridian.Settings.desktop
test -s %{buildroot}%{_datadir}/wayland-sessions/meridian.desktop
test -s %{buildroot}%{_datadir}/spiral/desktop-menu/meridian-background.desktop
test -s %{buildroot}%{_datadir}/spiral/desktop-menu/meridian-displays.desktop
test -s %{buildroot}%{_datadir}/spiral/item-menu/meridian-wallpaper.desktop

%post
%systemd_post meridian-dmem.service meridian-ddc.socket

%preun
%systemd_preun meridian-dmem.service meridian-ddc.socket

%postun
%systemd_postun_with_restart meridian-dmem.service meridian-ddc.socket

%post dm
%systemd_post meridian-dm.service

# Leave meridian-dm.service stopped/untouched on upgrade so active sessions survive.
%preun dm
%systemd_preun meridian-dm.service

%post keyring
%systemd_user_post meridian-keyring.socket meridian-keyring-ssh.socket

# Keep the running keyring alive across upgrades so open secrets stay unlocked.
%preun keyring
%systemd_user_preun meridian-keyring.socket meridian-keyring-ssh.socket

%post stream
%systemd_post meridian-uinput.socket
%systemd_user_post meridian-stream.service

%preun stream
%systemd_preun meridian-uinput.socket
%systemd_user_preun meridian-stream.service

%postun stream
%systemd_postun_with_restart meridian-uinput.socket
%systemd_user_postun_with_restart meridian-stream.service

%files
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%doc README.md
%{_bindir}/meridian
%{_bindir}/meridian-lock
%{_bindir}/meridian-recorder
%{_bindir}/meridian-settings
%{_bindir}/meridian-shell
%caps(cap_sys_nice=p) %{_libexecdir}/meridian-compositor
%{_libexecdir}/meridian-daemon
%{_libexecdir}/meridian-ddc-helper
%{_libexecdir}/meridian-dmem
%{_libexecdir}/meridian-keyboard
%{_libexecdir}/meridian-polkit-agent
%config(noreplace) %{_sysconfdir}/pam.d/meridian-lock
%{_modulesloaddir}/meridian-i2c.conf
%{_unitdir}/meridian-dmem.service
%{_unitdir}/meridian-ddc.socket
%{_unitdir}/meridian-ddc.service
%{_userunitdir}/meridian-session.target
%dir %{_userunitdir}/meridian-.service.d
%{_userunitdir}/meridian-.service.d/part.conf
%{_userunitdir}/session-meridian\\x2dapplets.slice
%{_userunitdir}/meridian-daemon.service
%{_userunitdir}/meridian-keyboard.service
%{_userunitdir}/meridian-lock.service
%{_userunitdir}/meridian-polkit-agent.service
%{_userunitdir}/meridian-shell.service
%if %{with bundled_presets}
%{_presetdir}/90-meridian.preset
%endif
%{_datadir}/wayland-sessions/meridian.desktop
%{_datadir}/applications/org.meridian.Settings.desktop
%{_datadir}/dbus-1/services/org.meridian.Daemon.service

%files dm
%license LICENSE
%license LICENSE.dependencies
%{_bindir}/mdm
%{_bindir}/meridian-greeter
%config(noreplace) %{_sysconfdir}/pam.d/meridian-greeter
%config(noreplace) %{_sysconfdir}/pam.d/meridian-login
%config(noreplace) %{_sysconfdir}/pam.d/meridian-pin
%{_sysusersdir}/meridian-dm.conf
%{_tmpfilesdir}/meridian-dm.conf
%{_unitdir}/meridian-dm.service
%ghost %dir %attr(0750,meridian-greeter,meridian-greeter) %{_sharedstatedir}/meridian-greeter
%ghost %dir %attr(0700,root,root) %{_sharedstatedir}/meridian-dm

%files keyring
%license LICENSE
%license LICENSE.dependencies
%{_libexecdir}/meridian-keyring
%{_libdir}/security/pam_meridian_keyring.so
%{_userunitdir}/meridian-keyring.service
%{_userunitdir}/meridian-keyring.socket
%{_userunitdir}/meridian-keyring-ssh.socket
%if %{with bundled_presets}
%{_userpresetdir}/90-meridian-keyring.preset
%endif

%files portal
%license LICENSE
%license LICENSE.dependencies
%{_libexecdir}/xdg-desktop-portal-meridian
%{_userunitdir}/meridian-portal.service
%{_datadir}/dbus-1/services/org.freedesktop.impl.portal.desktop.meridian.service
%{_datadir}/xdg-desktop-portal/portals/meridian.portal
%{_datadir}/xdg-desktop-portal/meridian-portals.conf

%files stream
%license LICENSE
%license LICENSE.dependencies
%{_bindir}/meridian-stream
%caps(cap_sys_nice=p) %{_libexecdir}/meridian-stream-serve
%{_libexecdir}/meridian-uinput-helper
%config(noreplace) %{_sysconfdir}/pam.d/meridian-stream
%{_unitdir}/meridian-uinput.socket
%{_unitdir}/meridian-uinput.service
%{_userunitdir}/meridian-stream.service
%if %{with bundled_presets}
%{_presetdir}/90-meridian-stream.preset
%{_userpresetdir}/90-meridian-stream.preset
%endif

%files picture-loader
%license crates/meridian-picture-loader/LICENSE-MIT
%license crates/meridian-picture-loader/LICENSE-APACHE
%license LICENSE.dependencies.picture-loader
%{_libexecdir}/meridian-picture-loader

%files data -f meridian-data.lang
%license LICENSE
%license data/locale-data-LICENSE.txt
%license words-LICENSE.txt
%dir %{_datadir}/meridian
%{_datadir}/meridian/locale-data.postcard
%dir %{_datadir}/meridian/words
%lang(en) %{_datadir}/meridian/words/eng.tsv
%lang(uk) %{_datadir}/meridian/words/ukr.tsv

%files icon-theme
%license LICENSE
%{_datadir}/icons/hicolor/scalable/actions/display-brightness-auto-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/display-hdr-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/keep-awake-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/keyboard-floating-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/network-mesh-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/preferences-desktop-multitasking-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/screen-time-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/system-monitor-symbolic.svg
%{_datadir}/icons/hicolor/scalable/actions/torch-symbolic.svg
%{_datadir}/icons/hicolor/scalable/apps/meridian.svg
%{_datadir}/icons/hicolor/scalable/apps/org.meridian.Settings.svg
%{_datadir}/icons/hicolor/scalable/apps/screen-time-symbolic.svg
%{_datadir}/icons/hicolor/symbolic/apps/meridian-symbolic.svg
%{_datadir}/icons/hicolor/symbolic/apps/org.meridian.Settings-symbolic.svg
%{_datadir}/icons/Meridian/
%exclude %{_datadir}/icons/Meridian/cursors
%ghost %attr(0644,root,root) %{_datadir}/icons/Meridian/icon-theme.cache

%files cursor-themes
%license LICENSE
%dir %{_datadir}/icons/Meridian
%{_datadir}/icons/Meridian/cursors/
%{_datadir}/icons/Meridian-Light/
%{_datadir}/icons/Meridian-Classic/
%{_datadir}/icons/Meridian-Colour/

%files sound-theme
%license LICENSE
%{_datadir}/sounds/Meridian/

%files manrope-fonts
%license data/fonts/Manrope-OFL.txt
%dir %{_fontbasedir}/meridian-manrope
%{_fontbasedir}/meridian-manrope/Manrope\[wght\].ttf

%files bash-completion
%{bash_completions_dir}/meridian

%files zsh-completion
%{zsh_completions_dir}/_meridian

%files fish-completion
%{fish_completions_dir}/meridian.fish

%files spiral-integration
%{_datadir}/applications/meridian-mimeapps.list
%dir %{_datadir}/spiral
%dir %{_datadir}/spiral/desktop-menu
%{_datadir}/spiral/desktop-menu/meridian-background.desktop
%{_datadir}/spiral/desktop-menu/meridian-displays.desktop
%dir %{_datadir}/spiral/item-menu
%{_datadir}/spiral/item-menu/meridian-wallpaper.desktop

%changelog
* Sat Dec 12 2026 sachesi <xsachesi@pm.me> - 0.1.2-1
- Add sidebar_hidden_by_default and sidebar_open controls on toolkit Body
- Add zero-fd dmabuf slot registration and presentation on toolkit FramePusher
- Render synthetic bold and oblique fonts across text layout, canvas, and Vulkan
- Propagate session monospace and interface font defaults, cluster-based styled spans, and integer pen snapping under full hinting
- Watch leaf icon theme folders on disk and invalidate cached renderer icon textures on reload
- Gate compositor text loupe popups on active text fields without an open menu grab
- Stack wide form controls on narrow layouts, wrap shortcut groups and empty-state titles, and align search bars and pinned headers
- Route Ctrl+Q quit with keeps_running, pick filtered combo rows on Return, fall through unhandled navigation keys, and keep text and lightbox pointer input scoped
- Speed up toolkit frame traversal, picture path lookup, and sandboxed image downscaling

* Fri Dec 11 2026 sachesi <xsachesi@pm.me> - 0.1.1-1
- Route vertical wheel events past nested horizontal scroll views
- Add App::update_changed forwarding in Windowed
- Preserve widened tile bounds when compositing rotated or scaled canvas groups
- Search leading full-color icon names across themes and base dirs before symbolic fallbacks

* Fri Dec 11 2026 sachesi <xsachesi@pm.me> - 0.1.0-1
- Initial Fedora package
