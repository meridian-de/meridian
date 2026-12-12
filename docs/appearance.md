# Appearance

The look is set on three pages of Settings: Appearance, Themes and Fonts.

## Light and dark

Appearance has two cards, Light and Dark. "Dark Style on a Schedule" switches
between them at the hours you set, by default dark from 20:00 to 07:00. Dark
Style is also a control in the Control Center, Super+Ctrl+T switches between the
two, and `meridian style` sets it and the rest of this page from a script, as
[command-line.md](command-line.md#the-look) tells.

**Always Dark**, under Shell, keeps the panel, the dock and their menus dark in
the light style too.

## Accent color

Pick one of eight colors, teal by default, or **From Wallpaper**. From
Wallpaper takes one accent from the light style's picture and one from the dark
one's, and the accent follows the style. It keeps the picture's main hue but
takes a lightness that stands apart from the picture, with text on it readable.
Apps that only know the desktop's nine accent names are given the one nearest
the accent: violet is told as purple and amber as yellow.

## Corners

Corner size, on the Appearance page, rounds every corner more or less: windows,
the sidebars, cards, menus and rows in them, and the panel, the dock and the
Control Center. Its five steps go from None, square everywhere, through Small,
Default and Large (the Meridian session default) to Largest, twice as round as
Default. Controls, buttons,
fields, switches, checks, slider knobs, avatars, swatches and floating panels
scale from square at None through continuous squircles up to full squircle span
at Large and Largest (reaching circular ends under Simple Corners); semantic
circles such as radio buttons, window buttons and small indicator dots stay
circular at every step. **Simple Corners** (off by default in Meridian) draws
each corner as a plain circular arc in place of the curve that eases into its
sides.

In a Meridian session, both keys live in `appearance.toml`. On another
compositor whose Settings portal does not serve `org.meridian.appearance`,
toolkit apps follow the active portal's light/dark style and accent color,
default to `default` corners (15 px window corners) with circular arcs
(`simple-corners = true`), and read an optional
`standalone-appearance.toml` instead of `appearance.toml` so dual-session
machines keep separate corner settings:

```toml
# ~/.config/meridian/standalone-appearance.toml
corners = "small"
simple-corners = false
```

A sandboxed app outside a Meridian session reads the file only when the
folder is shared with it, as `flatpak override --user
--filesystem=xdg-config/meridian:ro` does.

## Wallpaper

The Background grid lists the wallpapers installed for Meridian and your own;
Add Picture, or dropping image files on the grid, adds more. Installed
wallpapers are listed in XML files in `meridian/wallpapers` under the system's
data folders, such as `/usr/share/meridian/wallpapers`; other desktops' lists
are not read, and their pictures can be added like any other. With "Different in
Dark Style" on, each style has a picture of its own: the Light / Dark switch in
the group's header picks which style's choice the grid shows. Picture Position decides how a picture that does not fill the display is
placed, and Color what fills the rest (solid deep teal `#0d5c63` by default
when no picture is set). A file manager's menu of a picture can also set it as
the wallpaper.

Pictures added are copied into `~/.local/share/backgrounds`. The light and
dark pictures in use are also kept in `~/.cache/meridian/wallpapers`, scaled
down to just cover your displays, so that a change of style shows its picture
at once without decoding the original again; they are made again when the
picture or the displays change.

## Glass

The panel, the dock, the Control Center, menus, cards and the compositor's own
surfaces (Alt+Tab, snap layouts, the scratchpad) are made of glass: frosted,
tinted, with a thin rim. Under Shell on the Appearance page:

- Glass on or off. Off, every surface takes an opaque look that follows
  the style. Glass is also a control for the Control Center.
- Clarity, from frosted to as clear as keeps text readable.
- Tint with Accent, on by default at 50% strength. The tint stays slight
  even at full strength, and rims and text stay neutral.

Under Surfaces on the Appearance page, opaque surfaces (windows, sidebars,
cards and menus) are tinted slightly with the accent by default at 50%
strength, and soft surface shadows are off by default.

## Windows

The Windows group sets which buttons titlebars show and on which side. By
default titlebars show only Close at the right (`appmenu:close`); hover snap
layouts open from the maximize button once maximize is enabled, and drag edge
tiling and Super+Arrows work out of the box.

## Themes

The Themes page sets the icon theme, the theme of GTK 3 apps, and the cursor:
its theme, shown as tiles of each theme's pointer, hand and text cursor, and its
size. "Different in Dark Style" gives each style a cursor theme of its own.

Meridian has an icon theme of its own, called Meridian, which a Meridian
session uses until another is picked. For an icon it has none of, apps take
the one the other installed themes have. Its folders and places are in the
accent color and change with it, the wallpaper's when the accent comes from
the wallpaper, in other apps too: the session keeps copies of them in the
accent under its runtime directory, which comes first in the data
directories apps are started with. An app already open shows the new color
the next time it looks its icons up, some only once started again.

## Fonts

The Fonts page sets the interface, document, monospace and titlebar fonts, each
button showing its font, and hinting, antialiasing and a text scaling factor.
Until another is picked, the interface font is Manrope, with Roboto for the
characters Manrope has none of, such as polytonic Greek and mathematical
symbols. Meridian installs both, so they are there on any distribution.

## Animations

The Animations group turns animations on or off, sets how fast they play, from
half as fast to twice as fast, and how windows minimize: magic lamp by default,
or scale.
Animations is also a control for the Control Center.

Meridian's animations run on a few shared springs. Menus and cards are there at
once and fade out; windows open at once and fade out when closed; dialogs fade
in growing slightly. Nothing bounces past where it settles, and no animation
holds up what you do while it plays. With animations off, glass is still there
from a card's first frame and only what is on it fades.
