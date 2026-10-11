# Screenshots and recording

## The screenshot tool

Print opens the screenshot tool. Every display freezes and dims at once, and a
bar on the pointer's display offers three modes:

- **Selection**: drag out an area. Handles on its edges and corners resize it;
  with no paint tool picked, a drag inside moves it.
- **Window**: click a window. What is shown in its place is the clean picture
  of that window alone, with its shadow on a clear background, which is what
  will be saved.
- **Screen**: click a display.

A selection stays within one display. The tool remembers the last mode, and the
last selection on each display, across logins.

### Painting on it

Once something is chosen, a paint bar appears beside it. Its tools are a pen, a
highlighter, an arrow, a box, text, **hide** (a box that pixelates what is under
it in blocks of 5 by 5) and **numbered steps** (each click drops a circle with
the next number). Three stroke sizes and five colours are shared by the tools.
Ctrl+Z undoes, Ctrl+Shift+Z or Ctrl+Y redoes. Escape first drops the tool, then
closes.

Painting happens on the frozen display before the shot is taken, so there is no
separate editor afterwards.

### Taking it

| Key | Does |
| --- | --- |
| Enter, a double-click, or the capture button | Save and copy |
| Ctrl+C, or Copy on the paint bar | Copy only: no file, no notification |
| Ctrl+S, or Save on the paint bar | Save only |

The clipboard has the picture before the file is written. Pictures are saved
in `Screenshots` in your Pictures folder unless another folder is set in
Settings > Behaviour, which also decides how PNGs are compressed: fast by
default (bigger files), or small.

A notification follows with a thumbnail: click it to open the picture in the
default image viewer, or use Show in Files to see it in Spiral.

Ctrl+Print takes the screen and Shift+Print the focused window at once,
without the tool. From a terminal, `meridian screenshot FILE` does the same,
with `--output`, `--window` or `--window-at` to narrow it.

## Recording the screen

The tool's bar has a Photo/Video toggle. In Video, Selection, Window and Screen
work as for shots, and the capture button starts recording. Stop is in the
panel's privacy indicators, or on the Record applet if one is placed.
Ctrl+Shift+Print starts and stops a recording of the whole screen without the
tool.

The bar also has **System Sound** and **Microphone** toggles, both off at first
and remembered, for recording what the computer plays and what the microphone
hears.

How recordings are made:

- **Encoding** runs on the GPU through Vulkan Video, in H.265 where the GPU
  encodes it, else H.264. Where the driver has no video encoder, as Fedora's
  own Mesa, H.264 is encoded on the CPU by openh264 instead; see
  [installing](installing.md).
- **Frames** are written only when the recorded area changes, at most 60 a
  second whatever the display's refresh rate. The pointer is drawn in.
- **Quality** is constant, Standard or High, set in Settings > Behaviour.
- **Files** are MP4 with Opus sound, saved in `Screencasts` in your Videos
  folder unless another folder is set. A notification with a thumbnail opens
  the file, and the clipboard gets its address.

## The colour picker

Super+Shift+C picks a colour: a loupe shows the pixels around the pointer,
zoomed, the one in the middle outlined. Click to pick; Escape gives up. A small
card then shows the colour in each colour system, and the row you choose is
copied.

From a terminal, `meridian color` prints the colour clicked next, as `#rrggbb`
unless `--format` asks for `rgb`, `hsl`, `hsv`, `oklch` or `cmyk`.

## What captures leave out

Meridian's password prompts (the keyring and polkit) and the lock screen are
black in every capture: screenshots, recordings, screen sharing and remote
desktop. The display still shows them. A window rule can keep any app out of
captures the same way. See [privacy and portals](privacy-and-portals.md).
