# Displays

## Arrangement, resolution and scale

The Displays page of Settings sets each display's resolution, refresh rate,
scale and orientation, whether it is used at all, and how the displays are
arranged: side by side, mirrored, and which one is primary. A change asks to be
kept, and goes back by itself after a few seconds if nobody answers, in case it
left nothing to see the question on.

The setup is kept for each set of displays: plug the same displays in again and
they come back as they were, while a different set has its own. Scales between
whole numbers are drawn sharp for apps that support fractional scaling.

The same can be done from a terminal; see [the meridian command](command-line.md#displays):

    meridian output
    meridian output DP-1 mode 2560x1440@144 scale 1.25
    meridian output HDMI-A-1 position 2560,0

## Variable refresh rate

Each display that supports it has a VRR switch. The VRR setting under it decides
when it applies:

- **Fullscreen** (the default): only while a fullscreen window, or one covering
  the display, is in front, so the desktop itself refreshes at a steady rate.
  A window that stops drawing for a second is no longer followed until it
  draws again.
- **Always**: all the time.

While the refresh rate follows a game, the pointer is shown with the game's
frames, so moving it does not swing the rate up and down, which makes some
panels flicker. A switch under the VRR rows lets the pointer move at the
display's full rate instead. See [performance](performance.md) for how frames
are paced.

## Night light

Night light makes the displays warmer, from 6500 K down to 1700 K, 4000 K by
default. Turned on from the Control Center it applies at once and all the time;
"Only at Night" in Settings keeps it to the hours you set, fading in and out
over half an hour. It works through each display's gamma ramp, so it costs no
drawing.

## Brightness

The brightness keys and the Control Center's sliders set the brightness of the
display under the pointer. Built-in panels are set through their backlight.
Displays plugged in by cable are set over DDC/CI, which needs the `i2c-dev`
module and the udev rule `just install` puts in place.

Settings > Displays also has:

- whether displays plugged in by cable have their brightness set at all, and
  a list of displays to leave alone, for monitors that misbehave over DDC/CI;
- the same brightness on every display;
- the lowest level brightness goes down to, so a display never goes fully dark.

From a terminal:

    meridian output brightness up
    meridian output all brightness 60%

## HDR

Settings has an HDR switch for each display, but no display can show HDR yet:
the renderer draws in sRGB only.

## 10-bit colour

Displays are shown in 10 bits a colour channel wherever the GPU can, and 8
where not, which smooths gradients, shadows and glass. A display that says it
takes 10 bits gets a 10-Bit Color switch in Settings. Turning it off goes back
to 8 bits and also holds the link to the display to 8 bits, which frees
bandwidth: a display, dock or cable that flickers or will not take a refresh
rate at 10 bits may work at 8. The display goes blank for a moment as it
switches. The choice is kept for the display wherever it is plugged in.

    meridian output DP-1 ten-bit off
