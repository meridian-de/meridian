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
Default and Large to Largest, twice as round as the default. Controls, buttons,
fields, switches, checks, slider knobs, avatars, swatches and floating panels
scale from square at None through continuous squircles up to full squircle span
at Large and Largest (reaching circular ends under Simple Corners); semantic
circles such as radio buttons, window buttons and small indicator dots stay
circular at every step. **Simple Corners** draws each corner as a plain circular
arc in place of the curve that eases into its sides.

Both are kept in `appearance.toml`, which apps made with Meridian's toolkit
read on other desktops too, so their corners can be set there by editing it:

```toml
# ~/.config/meridian/appearance.toml
corners = "small"
simple-corners = true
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
the group's header picks which style's choice the grid shows. Picture Position
decides how a picture that does not fill the display is placed, and Color what
fills the rest. A file manager's menu of a picture can also set it as the wallpaper.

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
- Tint with Accent, off by default, with a strength. The tint stays slight
  even at full strength, and rims and text stay neutral.

## Windows

The Windows group sets which buttons titlebars show and on which side. By
default they are minimize, maximize and close, at the right; the maximize
button is where snap layouts open.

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
half as fast to twice as fast, and how windows minimize: scale or magic lamp.
Animations is also a control for the Control Center.

Meridian's animations run on a few shared springs. Menus and cards are there at
once and fade out; windows open at once and fade out when closed; dialogs fade
in growing slightly. Nothing bounces past where it settles, and no animation
holds up what you do while it plays. With animations off, glass is still there
from a card's first frame and only what is on it fades.
