# Streaming

A PC running Meridian can show its whole session on another machine running
Meridian, such as a tablet or a laptop on the same network, with the second
machine's keyboard, pointer, touch and gamepads going to the PC, and the PC's
sound and a game's rumble coming back. It is meant for playing games from the
PC, so everything in it is built around latency.

## On the PC

Streaming is off until it is turned on under Streaming in Settings, which also
pairs devices and lists the ones paired. The PC has to be awake and logged in.

The PC's GPU has to encode H.265 through Vulkan Video, which depends on the GPU and
on how its driver was built. A PC that cannot encode tells the client so, and its
session stays as it was. Where the GPU takes a quantizer for each block of a
picture, dark blocks are coded finer than the rest, as banding and blocking show
most there.

The stream uses UDP port 47990, and pairing port 47991. A firewall on the PC has to
let both in from the network the client is on.

Gamepads are made on the PC through `/dev/uinput`, which the rule
`60-meridian-uinput.rules` opens to the user at the seat. Anything that user runs
could then make a keyboard too; to do without gamepads, remove
`/etc/udev/rules.d/60-meridian-uinput.rules`.

## On the client

The Stream app lists the PCs paired with. Pairing takes the code the PC shows, and
each connection takes the account password on the PC, as well as someone at the PC
allowing it if Ask Here Each Time is turned on there. The app also has the size of the
picture, Automatic by default, which tries a few pictures when connecting and takes
the largest size both machines keep up with, and the refresh rate.

Decoding uses Vulkan Video where the driver has it, and otherwise a V4L2 decoder.

Everything goes to the PC while a stream has the input, the top edge of a touch
screen included. Meta+Insert takes the input back and gives it again; holding five
fingers still does the same where there is no keyboard.

## What happens on the PC meanwhile

Its monitors go dark and the session moves to a display made for the stream, the
size of the client's. A locked session opens for a client that gave the password.
Sound goes to the client and comes back to the PC's speakers afterwards. Meanwhile
there is one volume, the client's: turning it up or down at either end does so on
both, and each gets back the level it had once the stream ends. Brightness goes the
same way: the PC's brightness keys and slider set the client's screen, its own
changes show on the PC, and it is put back afterwards. The panel on that display
shows a stream going on, with a menu to stop it.

A key at the PC lights its monitors with the lock screen, while the stream goes on
untouched. Unlocking there ends the stream and puts every window back where it was;
left alone for 30 seconds the monitors go dark again.

Ending a stream from the client, or losing the connection, changes nothing on the
PC: the display stays dark, its apps draw about once a second, and connecting again
goes on where it was.

## Who can connect

Only a paired device, and only with the account's password. Pairing shows a six-digit
code on the PC, works out a key from it that someone watching the network cannot try
codes against, and takes three wrong tries before it ends. Each machine then keeps
the other's public key, so a machine pretending to be the PC is told nothing, the
password least of all. After three wrong passwords a device waits 30 seconds, then
twice as long after each further one, up to an hour. All of it is encrypted with
Noise.

A key taken from a paired device still needs the password to connect.

## Getting the most from Wi-Fi

Over Wi-Fi the machine's power saving costs more latency than anything else here,
tens of milliseconds at the worst moments, and NetworkManager does not let a program
change it for a connection in use. On the client it can be turned off for good with
`wifi.powersave = 2` in a file under `/etc/NetworkManager/conf.d/`, for the battery it
costs. The PC does best on a cable.

Over Wi-Fi to a tablet with a Snapdragon 870 at 90 Hz from a PC with an RX 5700 XT,
at half the panel's pixels, input took 28 ms to reach the screen (median, 37 ms at
the 95th percentile), from moving a mouse on the tablet to the frame it changed being
shown.

## From the command line

`meridian-stream serve` is what the Settings switch starts as a user unit,
`meridian-stream.service`. `meridian-stream pair-show` and `pair-enter` pair,
and `meridian-stream connect ADDRESS` connects, reading the password from standard
input.
