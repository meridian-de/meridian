# Development

[CONTRIBUTING.md](../CONTRIBUTING.md) lists where each program lives in the
source tree and what a change needs before it goes in. This page adds how the
pieces are tested and how to work on them.

## Building and running

    just build-debug         # every program, debug
    just run                 # the compositor, in a window of the session you are in
    just run --outputs 2     # with two windows standing in for displays

Nothing has to be installed for `just run`. Programs other than the
compositor can be started inside it by giving them the nested compositor's
`WAYLAND_DISPLAY`, or with `--startup COMMAND`.

`meridian --headless` draws into memory instead of on displays or in windows,
which is what the tests use. [Driving a headless session](#driving-a-headless-session)
tells how to run one by hand or from a script.

## Checks

    just check               # formatting, clippy -D warnings, desktop entry
    just test                # every crate's tests
    just deny                # advisories, licenses and sources of the dependencies

CI runs `just check`, `MERIDIAN_TESTS_WITHOUT_GPU=1 just unit-test` on lavapipe,
a workspace `cargo check` against the minimum Rust version in `Cargo.toml`, and
`cargo deny check`. Session tests need a GPU, so they run on a machine with one.

## How the tests run

The tests drive the real programs. `meridian-testing` gives each test a
private Meridian session: the compositor running headless in the test's process,
on the GPU's render node; private session and system buses; and its own
directories and settings, so nothing of the user's is read or touched. The
programs under test, the shell, the lock screen, the portal and the others, run
in it as child processes, and the tests talk to them as a user or an app would:
through Wayland, D-Bus, the control socket, or synthetic input.

What an app on the toolkit does when it is pressed and typed into is tested
without any of that, with the toolkit's driver (`meridian_toolkit::testing`,
enabled via the `testing` feature in `[dev-dependencies]`):
it runs the app in the test's process with no compositor and no GPU, and acts
on its views as assistive technology does. The toolkit book's testing chapter
shows it.

The session tests need a GPU and its render node. Each test stops every client it
starts; a client left running keeps its video memory until it is killed. Some
crates have tests of their own needs: the keyring's PAM module runs under
`pam_wrapper`, and the keyring has fuzz targets in `crates/meridian-keyring/fuzz`
(nightly `cargo fuzz`).

Text in the tests is set in Inter, kept in `crates/meridian-testing/fonts` with
its license, so that it measures and draws the same on every machine whatever
fonts are installed. A session takes it as its interface font and adds it to
the fonts of its programs through their own font configuration; the compositor
and the toolkit running in the test's process have it registered with
`meridian_text::register_font_file`. Tests of following a font the person
chooses use installed fonts.

A crate's integration tests are one binary, each file in its `tests/` a
module of it, so a change links one test binary per crate instead of one per
file. The few tests that change what their whole process shares, such as its
environment or its limits, are binaries of their own, listed in the crate's
`Cargo.toml`. Run a crate's tests, a file's or one test by its path:

    cargo test -p meridian-shell --test shell
    cargo test -p meridian-shell --test shell dock::
    cargo test -p meridian-keyring --test keyring format::

`just test` runs every crate's tests with
[cargo-nextest](https://nexte.st) (`cargo install --locked cargo-nextest`),
each test in a process of its own, as `.config/nextest.toml` sets out: at most
four sessions at once, a test that hangs ended after two minutes, the tests that
measure frame pacing run alone, and the few tests known to fail now and then
under load retried and reported as flaky.

## Driving a headless session

A headless session runs any Wayland app from a build tree with nothing
installed, and needs a GPU's render node and no display. A script starts it,
launches an app, sends it input, waits, takes screenshots and stops it. This is
the smallest private one, with the settings a test session starts with: a flat
backdrop, a solid shell, and nothing moving or blinking, so pictures come out
the same.

    cargo build -p meridian
    export PATH=$PWD/target/debug:$PATH
    dir=$(mktemp -d /tmp/mh-XXX)
    mkdir -p "$dir"/config/glib-2.0/settings "$dir"/config/meridian "$dir"/cache "$dir"/state "$dir"/data
    printf 'placement = "none"\ncolor = "#d0d0d0"\n' > "$dir/config/meridian/wallpaper.toml"
    printf 'animations = false\n' > "$dir/config/meridian/motion.toml"
    printf 'enabled = false\n' > "$dir/config/meridian/glass.toml"
    cat > "$dir/config/glib-2.0/settings/keyfile" <<EOF
    [org/gnome/desktop/interface]
    cursor-blink=false
    EOF
    export XDG_RUNTIME_DIR=$dir XDG_CONFIG_HOME=$dir/config XDG_CACHE_HOME=$dir/cache
    export XDG_STATE_HOME=$dir/state XDG_DATA_HOME=$dir/data
    export GSETTINGS_BACKEND=keyfile GIO_USE_VFS=local
    unset WAYLAND_DISPLAY
    meridian --headless --no-x11 -o 1280x800 -c "$dir/c.sock" &
    session=$!
    until [ -S "$dir/c.sock" ]; do kill -0 $session || exit 1; sleep 0.05; done
    export MERIDIAN_SOCKET=$dir/c.sock

The session reads its settings files from `$XDG_CONFIG_HOME/meridian`, and
follows them as they change. The keyfile sits where GTK's keyfile backend looks
under `XDG_CONFIG_HOME`, so that apps started in the session read it instead of
your own settings.

The directory is short because the runtime directory holds the Wayland and
control sockets, and a socket's whole path has to fit in about 107 bytes: longer
ones fail with "path must be shorter than SUN_LEN". The control socket appears
once the compositor can answer, which is why the script waits for it. The
Wayland socket is the first free `wayland-N` in the runtime directory; apps
started with `meridian spawn` or `--startup` are told its name, and other
programs have to find it there.

With `--no-x11` there is no Xwayland, no `DISPLAY` for what the session starts
even if one was set where it started, and no socket or lock file in `/tmp`, so
X11-only apps fail to open a window. Without it, `DISPLAY` names a display taken
from the ones in `/tmp/.X11-unix`, outside the private directory.

These commands drive the session. They are left out of the help, as they are
for tests:

    meridian spawn foot                        # start an app
    meridian test wait window foot 10000       # until its window is drawn
    meridian input type 'hello wörld ✓'        # text for what has the keyboard
    meridian input key ctrl+s                  # a chain of keys
    meridian input key Return press            # one key held, then release
    meridian input pointer move 200 300
    meridian input pointer button left         # click, or press or release
    meridian test wait idle 3000               # until nothing is left to draw
    meridian screenshot --window 3 --alone shot.png
    meridian quit -y

`test wait window TEXT` matches part of an app ID or a title, with case: "factory"
times out against "GTK Widget Factory". `test wait idle` answers once clients have
stopped committing and nothing animates, and times out on an app that never
stops, such as one with a spinner. That is a true answer about the app, so a
script should expect it there and wait for the window instead. Both take a
timeout in milliseconds, and exit with status 1 when it runs out.

`input type` reaches the focused client whichever characters the text has and
whether or not the client supports text input. Text the active layout can type
goes by its keys. Any other text goes in keymaps of its own that only the focused
client hears of, until its next key, so the session's layout stays as it was. A
newline is the Return key and a tab the Tab key. Text starting with a dash goes
after `--`. With the overview open it is searched for, as typed keys are. Text
that needs its own keymaps is refused when nothing has the keyboard, the window
switcher is open or an app has captured the input.

An X11 app asks for the keymap only as it reads a key, and the compositor cannot
tell when it has. Text sent by separate commands reaches it correctly, but it can
get the wrong characters from a single text with more than 200 different ones, or
from text and a key in one `msg --batch`.

`input key` takes a keysym name or a chain like `ctrl+s`, `shift+Tab` or
`ctrl+Page_Down`. The modifiers `ctrl`, `shift`, `alt` and `super` go by those
names, and a plus key is `plus`. Modifiers go down in order and come up in reverse
around the last key. A wrong name is refused before anything is pressed.

`screenshot --window ID --alone` pictures the window alone and whole with its
shadow, on transparency, even when it is covered or wider than its display.
`frame` in the answer is where the window's frame is inside that picture. Plain
`--window` crops the display instead and shows whatever is over the window.

For a run that lasts as long as one command, `--end-with-startup` stops the
compositor when the `--startup` command ends and exits with its status, or 128
and the signal's number if a signal killed it. `meridian quit` during such a run
gives status 0, and leaves a command that is still running to end on its own.

    meridian --headless --no-x11 --end-with-startup --startup ./run-the-app.sh

Stop only the processes you started. Removing the directory removes everything
else the session left, as long as `XDG_RUNTIME_DIR` and the other directories
above are all inside it. Without `--no-x11`, a session that is killed instead of
told to quit leaves its X11 socket and lock file behind in `/tmp`.

### What an app's window contains

Apps drawn with Meridian's toolkit tell assistive technology what they show, over
AT-SPI, and a test can read that instead of clicking coordinates from screenshots.
This needs a session bus for the whole session, with `dbus-run-session` around the
script above:

    meridian test ui                           # every app's views
    meridian test ui meridian-settings -j
    meridian test activate Sound

`test ui` prints a line for each view: its app, role and name, its place and size
in the window, and the actions it has. To get the place on the display, add the
position `meridian window` gives. `test activate NAME` does what the one view with
that name and an action does, and refuses when there are none or several. An app
that has not told its views yet gets 5 seconds. Both commands turn accessibility on
for the session bus they run on, so running them outside a private session turns
it on for your own apps too.

## Logging

Every program uses `tracing` and reads `RUST_LOG`:

    RUST_LOG=debug just run
    RUST_LOG=meridian::render=trace,info just run

## Translations

Every string the user sees is a message of a Fluent catalog, written by its
id: `meridian` for every program of the session, and the toolkit's own,
`meridian-toolkit`. Variables are named, and plurals and other choices are made
in the translation itself:

    tr!("quit-app", app = &name)

    quit-app = Quit { $app }

The English is `locale/en-US/meridian.ftl` (the toolkit's under its crate),
built into each program. A translation is `locale/<language>/meridian.ftl`,
installed to `share/locale/<language>/`; a message it lacks is shown in
English. A message kept in a constant to be translated where it is shown is
marked with `tr_noop!`. The tests of meridian-locale check that every id the
sources ask for is in its catalog with the variables they give, and that
the catalog holds nothing else.

Desktop entries are installed in English.

The compositor and its command line stay untranslated: they draw no translated
interface, and scripts read what the command prints.

## Settings keys

The session keeps its settings in the groups of `meridian-config`, a TOML file
each. A key or group, once released, is never renamed: what users set would be
lost. Add new keys instead, with a comment on the field that says what the key
does. An app on the toolkit keeps its preferences the same way, in groups of
its own in its config folder (`meridian_toolkit::settings`), and the same rule
holds for them.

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

`crates/meridian-protocols/protocols/` holds Meridian's own Wayland protocols,
under the MIT license so any client or compositor can implement them; the
crate around them makes their client and server code:

| Protocol | For |
| --- | --- |
| `meridian_canvas_v1` | Surfaces drawn by the compositor from a tree of nodes (rectangles, glass, shadows, text, icons, images and paths) |
| `meridian_frames_v1` | Frames of a memory or virtual display delivered as they are drawn for encoding |
| `meridian_haptics_v1` | Tactile feedback on the device's vibration motor for the shell, on-screen keyboard and Settings |
| `meridian_idle_inhibit_v1` | Session-wide idle inhibition without a visible surface for privileged session components |
| `meridian_stream_workspace_v1` | Dedicated workspaces showing another machine's streamed display |
| `meridian_window_boxes_v1` | Where windows are, for the shell |
| `meridian_window_icons_v1` | The icons windows set for themselves |
| `meridian_shortcuts_v1` | Keys taken from the session for the global shortcuts portal |
| `meridian_input_capture_v1` | The keyboard and pointer taken for the input capture portal |
| `meridian_eis_v1` | EIS connections for the remote desktop portal's input |
| `meridian_hdr_v1` | High dynamic range, its peak, dimming its picture and 10-bit color on the displays, for display settings, the Control Center and the brightness service |

The privileged ones are offered only to unsandboxed clients.
