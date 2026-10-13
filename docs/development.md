# Development

[CONTRIBUTING.md](../CONTRIBUTING.md) lists where each program lives in the
source tree and what a change needs before it goes in. This page adds how the
pieces are tested and how to work on them.

## Building and running

    just build-debug         # every program, debug
    just run                 # the compositor, in a window of the session you are in
    just run --outputs 2     # with two windows standing in for displays

`just run` compiles the settings schemas into `target/schemas` and points
`GSETTINGS_SCHEMA_DIR` at them, so nothing has to be installed. Programs other
than the compositor can be started inside it the same way, by giving them that
directory and the nested compositor's `WAYLAND_DISPLAY`, or with
`--startup COMMAND`.

`meridian --headless` draws into memory instead of on displays or in windows,
which is what the tests use.

## Checks

    just check               # formatting, clippy -D warnings, Blueprint, schemas, desktop entry, catalogues
    just test                # every crate's tests
    just deny                # advisories, licences and sources of the dependencies

CI runs `just check` and `cargo deny check`. It cannot run the tests, which need
a GPU.

## How the tests run

The tests drive the real programs. `meridian-testing` gives each test a
private Meridian session: the compositor running headless in the test's process,
on the GPU's render node; private session and system buses; and its own
directories and settings, so nothing of the user's is read or touched. The
programs under test, the shell, the lock screen, the portal and the others, run
in it as child processes, and the tests talk to them as a user or an app would:
through Wayland, D-Bus, the control socket, or synthetic input.

So the tests need a GPU and its render node. Each test stops every client it
starts; a client left running keeps its video memory until it is killed. Some
crates have tests of their own needs: the keyring's PAM module runs under
`pam_wrapper`, and the keyring has fuzz targets in `crates/meridian-keyring/fuzz`
(nightly `cargo fuzz`).

Run one crate's tests, or one test, as usual with Cargo:

    cargo test -p meridian-shell --test dock
    cargo test -p meridian-keyring --test format

## Logging

Every program uses `tracing` and reads `RUST_LOG`:

    RUST_LOG=debug just run
    RUST_LOG=meridian::render=trace,info just run

## Translations

Every string the user sees goes through gettext in one catalogue, `meridian`,
for every program of the session, with named placeholders so translations can
reorder them:

    gettext_f("Quit {app}", &[("app", &name)])

`just pot` regenerates `po/meridian.pot` from the Rust sources, the Blueprint
files, the desktop entries and the schemas. `just po` brings every catalogue up
to date with it. A new language is a line in `po/LINGUAS` and its `<lang>.po`.

The compositor and its command line stay untranslated: they draw no translated
interface, and scripts read what the command prints.

## Settings keys

The session keeps its settings in GSettings, in `data/*.gschema.xml`. A key or
schema, once released, is never renamed: what users set would be lost. Add new
keys instead, with a summary and a description that say what the key does.

## Security

- Unsafe code is denied across the workspace. The modules that need it say so
  with `#[expect(unsafe_code, reason = …)]`, and every unsafe block carries a
  `// SAFETY:` comment.
- Wayland globals that reach beyond a client's own windows are created with
  `security::unsandboxed`, so sandboxed clients never see them. A new global
  of that kind that skips it is a sandbox escape.
- Problems that could let a password or a session reach someone else go to
  [SECURITY.md](../SECURITY.md), not the issue tracker.

## Meridian's protocols

`protocols/` holds Meridian's own Wayland protocols, under the MIT licence so
any client or compositor can implement them:

| Protocol | For |
| --- | --- |
| `meridian_glass_v1` | Glass behind a shell's surfaces, with corners that can each round or flare |
| `meridian_window_boxes_v1` | Where windows are, for the shell |
| `meridian_window_icons_v1` | The icons windows set for themselves |
| `meridian_shortcuts_v1` | Keys taken from the session for the global shortcuts portal |
| `meridian_input_capture_v1` | The keyboard and pointer taken for the input capture portal |
| `meridian_eis_v1` | EIS connections for the remote desktop portal's input |
| `meridian_hdr_v1` | High dynamic range, its peak, dimming its picture and 10-bit colour on the displays, for display settings, the Control Center and the brightness service |

The privileged ones are offered only to unsandboxed clients.
