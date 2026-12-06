# Streaming

A PC running Meridian can show its whole session on another machine running
Meridian, such as a tablet or a laptop on the same network, with the second
machine's keyboard, pointer, touch and gamepads going to the PC, and the PC's
sound and a game's rumble coming back. It is meant for playing games from the
PC, so everything in it is built around latency.

## On the PC

Streaming is off until Allow Connections is turned on under Connect to This PC, on
the Streaming page in Settings, which also pairs devices and lists the ones paired.
The PC has to be awake and logged in. Pair a Device shows the code to type on the
device, with what the device can reach the PC at: its name, its address on the local
network and, when it is on a tailnet, its Tailscale address.

The PC's GPU has to encode H.265 through Vulkan Video, which depends on the GPU and
on how its driver was built. A PC that cannot encode tells the client so, and its
session stays as it was. Where the GPU takes a quantizer for each block of a
picture, dark blocks are coded finer than the rest, as banding and blocking show
most there.

The stream uses UDP port 47990, and pairing port 47991. A firewall on the PC has to
let both in from the network the client is on.

Gamepads are created on the PC through `meridian-uinput-helper` (socket-activated
by `meridian-uinput.socket`), which accepts connections only from unsandboxed
processes of the active local seat and exposes only gamepad buttons, axes and
rumble without granting raw `/dev/uinput` access to user sessions. To disable
virtual gamepads, disable `meridian-uinput.socket`.

## On the client

Pairing with a PC is under Connect to Another PC on the Streaming page in Settings:
Add a PC takes the PC's name or address and the code it shows. Once a PC is paired,
the Control Center has a Stream tile: its button connects to the PC streamed from
last, and its menu lists every PC paired with, to connect to, show or disconnect. A
PC's row in Settings connects to it too, and its options hold the size of the
picture, the refresh rate and the quality. Each connection takes the account password on the PC, asked for in a prompt
here, as well as someone at the PC allowing it if Ask Here Each Time is turned on
there.

The size is Automatic by default, which tries a few pictures when connecting and takes
the largest size both machines keep up with at this panel's refresh rate. The quality
is Automatic too: Sharper, the best the PC's encoder codes, where it keeps up at that
size, and Faster otherwise. After the first connect a PC's options offer Sharper and
Faster themselves, or say that the PC's encoder has one quality.

Each PC streamed from has a workspace of its own after the client's last, ringed in
the accent in the overview, with the PC's name and how well the stream arrives under
it, and a ringed dot in the bar's workspace switcher. While it is shown, everything
goes to the PC, the top edge of a touch screen included, but for five fingers, which
do what three do elsewhere: swiped up they open the overview, and across they go to
the workspace before. Meta+Insert or Meta+Escape open the overview too, and
Meta+Ctrl with the wheel goes between workspaces. Picking the stream in the overview
gives the PC the input back. Several PCs can stream at once, and only the one
shown is decoded: the others rest at their last picture, while their PCs' displays
refresh once a second and send no sound. Live Previews in Settings keeps them playing
in the overview instead, a few pictures a second, at the cost of decoding them.

The X on a stream's small picture in the overview, which shows while the pointer is
over that picture, ends it once confirmed. Swiping its big picture straight down takes
the whole card away and asks in its place whether to disconnect; Cancel, or leaving
the overview, brings the card back. Disconnect in the Stream tile's menu ends it at
once. The PC's apps go on running. A connection lost leaves the last picture darkened
with a Close button, which ends the stream, and a Connect button, which asks for the
password again; the same ways lead out of it.

Decoding uses Vulkan Video where the driver has it, and otherwise a V4L2 decoder.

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

The PC does best on a cable. The client does best on 5 or 6 GHz, on a channel
without radar detection: an access point that hears radar on its channel has to
leave it, and every device on it drops off while it moves, a stream with them.
Where the access point offers airtime fairness, a slow device elsewhere in the house
takes less of the stream's time. In a mesh, the client is best joined to the node
the PC is wired to, as a hop between nodes over the air sends everything twice.

A client's Wi-Fi power saving lets its radio sleep between beacons and the access
point hold what comes for it meanwhile. While a stream is shown the client answers
the PC several times a second, which can keep an adapter awake: on the tablet
measured below, power saving on or off made no difference that could be measured.
An adapter or access point that still holds pictures back costs tens of milliseconds
at the worst moments, and NetworkManager does not let a program change power saving
for a connection in use; it can be turned off for good with `wifi.powersave = 2` in
a file under `/etc/NetworkManager/conf.d/`, for the battery it costs.

Over Wi-Fi to a tablet with a Snapdragon 870 at 90 Hz from a PC with an RX 5700 XT,
at half the panel's pixels, input took 28 ms to reach the screen (median, 37 ms at
the 95th percentile), from moving a mouse on the tablet to the frame it changed being
shown.

## From the command line

`meridian-stream serve` (which runs `libexec/meridian-stream-serve`) is what
the Settings switch starts as a user unit, `meridian-stream.service`.
`meridian-stream pair-show` and `pair-enter` pair, and
`meridian-stream connect ADDRESS` connects, reading the password from standard
input. The shell runs it with `--status`, which takes the password and what to do
next as lines on standard input and tells how the stream goes on standard output.
