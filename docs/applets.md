# Writing applets

An applet of your own is a folder with a manifest, `applet.ini`, and a program
in any language. The shell runs the program and reads what it shows as lines of
JSON on its standard output; clicks, menu picks and the applet's settings come
to it as lines of JSON on its standard input. The program runs in a process of
its own, so a crash stays in the applet.

Applets go on the panel, and in the dock if the manifest says so. Each placed
instance runs its own copy of the program, with its own settings.

## A first applet

`~/.local/share/meridian/applets/uptime/applet.ini`:

    [Applet]
    Id=someone/uptime
    Name=Uptime
    Description=How long the computer has been on
    Icon=preferences-system-time-symbolic
    Exec=uptime.py

    [Setting minutes]
    Type=switch
    Name=Show Minutes
    Default=true

`~/.local/share/meridian/applets/uptime/uptime.py`, made executable:

    #!/usr/bin/python3
    import json, os, sys, threading, time

    minutes = True

    def show():
        seconds = float(open("/proc/uptime").read().split()[0])
        hours, rest = divmod(int(seconds) // 60, 60)
        label = f"{hours}h {rest}m" if minutes else f"{hours}h"
        print(json.dumps({"label": label, "tooltip": "Up since boot"}), flush=True)

    def listen():
        global minutes
        for line in sys.stdin:
            event = json.loads(line)
            if event["event"] == "settings":
                minutes = event["settings"]["minutes"]
                show()
        os._exit(0)  # standard input closed: the applet was removed

    threading.Thread(target=listen, daemon=True).start()
    while True:
        show()
        time.sleep(30)

In Settings > Panel, the applet is listed under the local folder's source.
Enable it, then Add Applet and place it. Applets put in that folder by hand show
up once Settings or the shell looks again, at the latest after a restart.

## The manifest

`applet.ini` is a key file, as desktop entries are:

| Key | |
| --- | --- |
| `Id` | `author/name`, unique; required. A second instance is `author/name#2`. |
| `Name` | Shown in Settings and as the tooltip by default; required. `Name[de]=` and the like translate it. |
| `Description` | Shown in the Add Applet list; translatable. |
| `Icon` | An icon name from the theme, or a picture the applet ships, by its path in the folder (`icon.svg`); shown in Settings, and on the panel until the program says otherwise. |
| `Exec` | The program, a path inside the folder; required. One that leads out of the folder, by an absolute path, `..` or a link, leaves the applet out. |
| `Places` | `panel;` (the default) or `panel;dock;`. |
| `Instances` | `shared` runs one program for all the places the applet has, rather than one each; see below. |
| `Protocol` | The protocol it is written for, `1` unless it says; see below. One for a later protocol than the shell speaks is left out. |

Each setting is a group `[Setting KEY]`, drawn as a row of the applet's settings
in the order the groups come:

| `Type` | Value | Other keys |
| --- | --- | --- |
| `text` | a string | |
| `switch` | `true` or `false` | |
| `number` | a whole number | `Min`, `Max` (0 and 100 unless given) |
| `choice` | one of `Choices` | `Choices=a;b;c;`, `ChoiceNames=A;B;C;` (translatable) |
| `color` | `#rrggbb` | |
| `file` | a path, chosen in a file dialog, or empty | `Folder=true` for a folder, `Filters=image/png;*.jpg;` (globs or MIME types) |
| `timezone` | an identifier such as `Asia/Tokyo`, empty for local time | |
| `secret` | a password or a token, empty while none is kept | |

Every setting takes `Name` (translatable) and `Default`. A value kept that the
setting does not take, a number out of range say, is replaced by the default.

A `secret` is typed in Settings and kept in your keyring, never in the
settings of the session, and is not shown again; it has no default. The
program is told it only in its settings, and it is deleted from the keyring
once the instance is taken away.

## Running

The program runs with its folder as the working directory, and with:

- `MERIDIAN_APPLET_INSTANCE`: the instance, as `someone/uptime#2`;
- `MERIDIAN_APPLET_PLACE`: `panel` or `dock`;
- `MERIDIAN_APPLET_CACHE`, `MERIDIAN_APPLET_STATE` and
  `MERIDIAN_APPLET_RUNTIME`: folders of the instance's own, for what it can
  fetch again, what it keeps between runs, and what goes with the session.
  Only you can open them. They are made before it starts and deleted once
  the instance is taken away in Settings.

It inherits the session's environment otherwise. It is started when placed on
any display, stopped when removed, and stopped when standard input closes, which
it should take as the sign to exit. The applets placed when the shell starts
start once the panel or the dock has first shown, a tenth of a second apart, as
do several placed at once.

Where systemd runs the user's services, each start is a scope of its own in
`session-meridian\x2dapplets.slice`, beside the shell. The program and what it
starts may use 256 MiB of memory, and are slowed past 128 MiB; all applets
together have a fifth of the shell's share of the processor when it is short,
and 64 processes and threads. Whatever is left in the scope is killed when the
program ends, when the applet is removed, and when the shell stops.

A program that ends is started again after a second, then after five. One that
ends three times in a minute is left broken: its icon shows an error, and its
tooltip and its menu the last line it wrote to standard error. Write errors
there: each line also goes to the journal under the instance, at most 100 a
minute, so `meridian applet log someone/uptime` shows them. The menu of a
broken applet has Restart, and it is tried again by itself
after five minutes, then every half hour, for what it needs, such as the
network, may not have been there yet.

An applet in the local folder or a folder you added is read again when its
manifest is saved, and started again when the manifest or the program `Exec`
names is saved, so its changes show as you make them. Other files it uses, such
as modules a script imports, are read when it next starts: save the program, or
pick Restart. The shell does not follow the rest of the folder, as a program may
write files there; keep what it writes in its own folders above instead. An
applet from a repository runs from a checkout of the commit you approved, which
does not change.

## Trying it out

`meridian applet check FOLDER` tells what keeps the applet in a folder from
working as its manifest says: a manifest that cannot be read, a program that is
missing or not executable, and what the shell would pass over without a word,
such as a setting of an unknown type, a default it does not take, a place that
is neither `panel` nor `dock`, or a relative icon that is not in the folder.

`meridian applet run FOLDER` runs the program outside the bar, as the shell
would (`--place dock` for the dock), and prints what each line it writes
changes. It is told what the shell tells a program as it starts, its settings
at their defaults; what you then type goes to it, a line each, as JSON or as
the event's name and `key=value` words:

    menu id=refresh
    card id=volume value=0.55
    {"event": "click", "button": 2}

Ctrl+D closes its standard input, and Ctrl+C ends it. Its folders are its own
for the run, deleted afterwards.

For an applet placed, `meridian applet restart someone/uptime#2` starts its
program again, as Restart in its menu does, and `meridian applet log
someone/uptime#2` shows what it wrote to standard error; words after the
instance go to `journalctl`, `-f` to follow.

The lines a program writes and the events it hears are described as JSON
Schema (2020-12) in [applet-lines.schema.json](applet-lines.schema.json) and
[applet-events.schema.json](applet-events.schema.json), for a program's tests
to check what it writes, and what it is written to take, against them. They
follow the second protocol, and refuse keys the shell does not know, so that a
key spelled wrong shows.

## What it shows

Each line on standard output is a JSON object, at most a mebibyte long, saying
what changed. A key left out stays as it was; `null` clears it. A card shows at
most 200 widgets, a list or a menu 500 items, and a text 4096 characters; what
is past them is cut.

| Key | |
| --- | --- |
| `icon` | An icon name, or the absolute path of a picture |
| `label` | Text beside the icon on the panel |
| `label_room` | Text as wide as the room kept for the label, such as `100%`, so the button keeps its width as the label changes |
| `tooltip` | Shown while the pointer rests on it |
| `urgent` | `true` asks for attention |
| `menu` | A list of menu items |
| `card` | A card, drawn in the shell's own look |

A line can also have the shell post a notification, under the applet's name
and with its icon unless it names one:

    {"notify": {"id": "rain", "summary": "Rain soon", "body": "In about an hour", "icon": "weather-showers-symbolic"}}

The summary and the body are plain text, shown as they are written.
Clicked, it opens the applet's card, or its menu, as a click on the applet
would. One of the same `id` takes the place of the one before. A shell that
posts them names `notify` among the second protocol's features.

The icon can also be an object with a meter under it, how full from 0 to 1,
for a level such as a disk's or a battery's:

    {"icon": {"name": "drive-harddisk-symbolic", "gauge": 0.82, "level": "warning"}}

`level`, `success`, `warning` or `error`, draws the meter in that colour, and
the colour of the text without one. A shell that speaks the second protocol
names `gauge` among its features; an older one shows the manifest's icon in
place of an object.

A menu item is `{"id": "refresh", "label": "Refresh"}`, with `"checked": true`
or `false` for a check item, `{"separator": true}`, or
`{"label": "More", "submenu": [...]}`. An item with `"enabled": false` shows
dimmed and cannot be chosen.

A menu item, a button, a button by a card's title or an item of a list with
`"uri"` in place of an id opens it with what opens it, a web page in the
browser say, and closes the menu or the card; the program is not told. The
shell starts what opens it with an activation token, so its window comes to
the front. A shell that does this names `links` among the second protocol's
features.

One with `"action": "settings"` opens the applet's settings in Settings, on
the page of the panel or the dock it is placed in, and closes the menu or
the card, so a card can have a button by its title for them; such a shell
names `settings_action`.

A card is `{"title": "...", "widgets": [...]}`, its widgets one under the
other:

| `type` | Fields |
| --- | --- |
| `label` | `text`, `style`: `title` or `dim`, `level` |
| `row` | `icon`, `title`, `subtitle`, `id`, `value`, `level`, `heading`, and `switch` (true or false) or `button` (its label) |
| `slider` | `id`, `value`, `min`, `max`, `step` |
| `progress` | `value`, from 0 to 1, `level` |
| `graph` | `values`, the oldest first, `max`, `guide`, `level` |
| `image` | `path` |
| `buttons` | `buttons`: a list of `{"id", "label"}` |
| `separator` | |
| `list` | `id`, `items`: a list of `{"id", "title", "subtitle"}` |

A row's `value`, such as `52%`, is drawn bold at its end, its figures as wide
as each other so that the values of rows one under another line up. A
`heading` row has a larger icon and a bold title. `level`, `success`,
`warning` or `error`, draws a label's text, a row's value, a progress bar or
a graph in that colour. A graph draws its values as a line up to `max`, or
up to the highest of them, with a faint line across at `guide` when it has
one. Any widget can have a `tooltip`, shown while the pointer rests on it,
and `alt`, what a screen reader calls it, for an image or a graph.

Beside the title, `"busy": true` turns a spinner while the program
refreshes, and `title_buttons`, a list of `{"id", "icon", "tooltip"}`, are
small round buttons told as buttons of their id are. A shell that draws all
of these names `readouts` among the second protocol's features.

A picture, as an icon or on a card, is read from a regular file and scaled
down to 1024 pixels a side when it is larger. It is read again whenever the
file changes, written over or another put in its place, so a program can draw
a picture it shows into the same file.

A widget of a type the shell does not know shows its `text` if it has one, and
nothing otherwise, so a card written for a later shell still reads on an older
one.

A primary click opens the card while there is one, else the menu; a secondary
click opens the menu.

## What it hears

One JSON object a line on standard input:

    {"event": "settings", "settings": {"minutes": true}}
    {"event": "click", "button": 2}
    {"event": "scroll", "dx": 0.0, "dy": 1.0}
    {"event": "menu", "id": "refresh"}
    {"event": "menu", "id": "metric", "checked": false}
    {"event": "opened"}
    {"event": "card", "id": "alerts", "active": false}
    {"event": "card", "id": "volume", "value": 0.55}
    {"event": "card", "id": "go"}
    {"event": "card", "id": "city", "item": "lviv"}
    {"event": "closed"}

The settings come first, and again whenever they change. A `click` comes only
while there is neither a card nor a menu to open, and for the middle button.
`opened` and `closed` follow the card, so the program can refresh what it shows
while someone looks.

While the program reads nothing, the shell keeps only the newest settings and
the newest value of each slider, in place of those before, and 64 other lines
beside them; what comes after those is left out.

## The second protocol

A program whose manifest says `Protocol=2` is told first what the shell does
beyond the first protocol, as names it can look for before relying on them:

    {"event": "hello", "protocol": 2, "features": [...]}

It then hears the events of the second protocol as well. One written for the
first hears none of them, so it keeps working as it did.

    {"event": "online", "online": true}
    {"event": "resumed"}
    {"event": "visible", "visible": false}
    {"event": "style", "scheme": "dark", "accent": "#3584e4"}

`online` and `style` follow its settings as it starts. `online` comes again
whenever the network starts or stops reaching the internet, and `style`
whenever the shell is drawn dark or light, or in another accent, so pictures
can be drawn to match. `resumed` comes when the
computer wakes from sleep, the moment to refresh what it shows, though the
network may take a while longer to come back. `visible` comes when a window in
front, as a fullscreen one, covers every panel or the dock showing it, and
again once one shows: a program can rest while no one sees it.

## Shared by its instances

With `Instances=shared`, one program runs for every instance of the applet,
in the panel of each display and in the dock, and goes on while one is
placed. It is told each instance by its settings, which then carry it and its
place:

    {"event": "settings", "instance": "someone/uptime#2", "place": "dock", "settings": {...}}

Every event it hears carries `instance`, and an instance taken away is told:

    {"event": "removed", "instance": "someone/uptime#2"}

A line it writes with `"instance"` changes what that instance shows; one
without changes them all. `MERIDIAN_APPLET_INSTANCE` and `MERIDIAN_APPLET_PLACE`
are not set, and its scope and journal identifier are the applet's id. Its
folders are the applet's, deleted once it is placed nowhere.

## Sources and trust

Applets are found in sources, listed in Settings > Panel:

- `~/.local/share/meridian/applets`, always: a folder of applet folders,
  which run as they are;
- folders you add, each a folder of applets or itself one applet;
- git repositories you add. A repository is cloned into
  `~/.cache/meridian/applets`, without git ever asking for a password. One
  at an `http://` or `git://` address, which anyone on the way could
  change, is added after a warning.

Being found does not run an applet. Enabling one asks once, showing where it
comes from and, for a repository, the commit. Taking an applet off its last
place, on the panel of every display and in the dock, takes the approval back,
so placing it again asks again; Settings > Panel lists the applets approved,
each with Revoke. Links in a repository are checked
out as files holding where they point, so an approved commit runs only what it
holds. An applet from a repository runs
from a checkout of the commit you approved, in
`~/.local/state/meridian/applets`, deleted once no applet is enabled at it
and nothing runs from it. Update fetches the repository and lists the
new commits and the files they change, manifests and programs marked, with a
warning when the repository rewrote its history or its newest commit no longer
has an applet you enabled from it; Show Changes opens the whole patch. Approving them moves every applet enabled from it to the newest commit.
Nothing is fetched in the background.

Applets are not sandboxed: they run as you, with your files and network.
Useful applets need that, and a sandbox from manifest permissions would mostly
be asked to allow everything. Read an applet before enabling it.

An id offered by more than one source is listed once for each, with its
source. It runs from the one it was enabled from, everywhere it is placed;
enabling it from another moves it there.

Removing a source disables its applets; their places stay, shown as not found.

## Making an applet easy to install

- Keep it in its own folder, or one folder per applet in a repository, so it
  can be added as a source as it is.
- Ship what it runs: nothing is built or installed when it is enabled. An
  interpreted program needing only what the system has (`python3` and its
  standard library, the shell) runs everywhere at once.
- Translate the manifest with `Name[xx]=`, and what the program says by the
  locale in `LC_ALL`, `LC_MESSAGES` or `LANG`.
- Print only when something changed, and keep lines small: each one is read
  and drawn by the shell.
