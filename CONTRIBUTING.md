# Contributing

Bugs and ideas go to the [issue tracker](https://github.com/meridian-de/meridian/issues);
security problems do not, see [SECURITY.md](SECURITY.md).

Before a change goes in:

- `just check` and `just test` pass. CI runs `just check`, `just unit-test`
  (with `MERIDIAN_TESTS_WITHOUT_GPU=1` on lavapipe), a workspace `cargo check`
  against the minimum Rust version in `Cargo.toml`, and `cargo deny check` on
  Fedora for every push and pull request. Its machines have no GPU, so the tests
  that start a compositor run on the machine the change was made on.
- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/):
  `fix:`, `feat:`, `perf:`, `docs:` and so on, scoped by the program they touch
  (`feat(dock): …`), with a subject that says what changed for someone using the
  session.
- Every string the user sees is a Fluent message, written by its id with `tr!`
  (`tr!("applet-stopped-working", applet = name)`) and given its English in
  `locale/en-US/meridian.ftl`, or the toolkit's own catalog for the toolkit.
  The catalog tests in `crates/meridian-locale` fail on a message asked for that
  the catalog lacks, or one it has that nothing asks for.

## Where things are

    crates/meridian/              the compositor, its backends (a console's displays, a
                                  window of another session, headless memory) and the
                                  `meridian` command that talks to a running one
    crates/meridian-shell/        the top bar, dock, control center, app grid, search and
                                  pickers, as layer-shell surfaces
    crates/meridian-settings/     the settings app
    crates/meridian-lock/         the lock screen
    crates/meridian-greeter/      the login screen mdm shows
    crates/meridian-face/         what the lock and login screens show alike
    crates/meridian-dm/           mdm, the display manager: logs a user in and starts the session
    crates/meridian-portal/       xdg-desktop-portal-meridian
    crates/meridian-polkit-agent/ the password dialog polkit asks for
    crates/meridian-daemon/       sound, the desktop's sounds and brightness over D-Bus
    crates/meridian-dmem/         keeps the focused app's video memory in place
    crates/meridian-displays/     the display layout, shared by the compositor and settings
    crates/meridian-accent/       the accent color, resolved alike by every part
    crates/meridian-media/        what MPRIS players play
    crates/meridian-motion/       the springs animations run on
    crates/meridian-i18n/         the Fluent catalog runtime and parameterized tr! macro
    crates/meridian-locale/       the session's Fluent catalog, default tr! macro and catalog checks
    crates/meridian-testing/      a private session for tests: compositor, buses, settings
    crates/meridian-renderer/     draws scenes, canvases, text, icons and glass on the GPU
    crates/meridian-icon-theme/   draws the Meridian icon theme in data/icons
    crates/meridian-protocols/    Meridian's own Wayland protocols, as client and server code
    data/                         desktop entries, services, PAM files, icons, cursors, sounds, fonts
    locale/                       the English catalog and its translations

## Running

    just run                 # the compositor's debug build, in a window of this session
    just check               # fmt, clippy -D warnings, the settings app's desktop entry
    just test                # every crate's tests
    just unit-test           # the tests inside the crates, as CI runs them
    just deny                # advisories, licenses and sources of the dependencies
    just icons               # the icon theme drawn again into data/icons

## Before changing the tricky parts

The tests run a headless compositor on the GPU's render node, with private session and
system buses and settings, and start the programs under test in it. They need a GPU
and its render node, and stop every client they start; a test that leaves one running
keeps its video memory until it is killed. The tests inside the crates
(`just unit-test`) fail without a render node too, unless `MERIDIAN_TESTS_WITHOUT_GPU=1`
says the machine has none: then they draw on lavapipe, Mesa's software Vulkan, and
those of dmabufs, display buffers and explicit sync return early.

Unsafe code is denied across the workspace. The modules and functions that need it
(PAM in mdm and the lock screen, the VT and DDC/CI ioctls, GPU and PipeWire buffers,
real-time scheduling) say so with `#[expect(unsafe_code, reason = …)]`, and every
unsafe block carries a `// SAFETY:` comment.

Wayland globals that reach beyond a client's own windows (capture, session lock, input
methods, output power, gamma, data control) return `security::unsandboxed(client)` from
`Binds::can_view`, so sandboxed clients never see them. `Binds::can_view` has no default:
every global explicitly declares whether all clients (`true`) or only unsandboxed clients
(`security::unsandboxed(client)`) can see it.

The session keeps its settings in TOML files, a group to each, whose keys are the
fields of the structs in `crates/meridian-config/src/groups.rs` (see
[docs/settings.md](docs/settings.md)). A key or group renamed loses what users have
set, so they are kept even when a name reads oddly.
