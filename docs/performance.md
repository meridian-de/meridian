# Performance

## Drawing through Vulkan

Meridian draws through its own Vulkan renderer, on a GPU with a Vulkan 1.3
driver. Where there is none, as in a virtual machine without 3D, it draws on
lavapipe, Mesa's software Vulkan: the same pictures, at the cost of the CPU.
Apps then hand their windows over in shared memory instead of GPU buffers,
and displays show frames copied into memory buffers of the card.

## Drawing on demand

Meridian draws only when something changed: a window drew, input came, an
animation runs, a capture or a timer is due. With nothing changing it does not
wake at all, which lets the CPU and GPU sleep and saves battery.

A window that is not on screen (on another workspace, minimized or fully
covered) is still let draw about once a second, so an app waiting for its turn
never stalls and shows a fresh picture when it comes back. Where something shows
such a window live, the overview or a minimized window's picture in the dock,
it draws at that pace. A game drawing opaque on a subsurface covers what is
under it too, so a launcher behind a fullscreen game stops drawing.

## Games and the refresh rate

- Variable refresh rate, with the default "Fullscreen" setting, follows
  only the fullscreen window, or the window covering the display, that is in
  front: never one minimized, on another workspace or under others, nor while
  the overview or the lock is up. The desktop itself refreshes at a steady
  rate.
- A window that stops drawing for a second is no longer followed, and the
  display goes back to its fixed rate at once, so moving the pointer over a
  paused game does not swing the rate.
- The pointer over a game drawing at 30 frames a second or more waits for
  the game's next frame, so it does not raise the rate as it moves. Below
  that, it gets refreshes of its own spaced evenly between the game's frames,
  never delaying them. Settings > Displays can let the pointer move at the full
  rate instead.
- Frames are shown as soon as the GPU has finished them; Meridian does not
  hold them back to an even schedule, which would cost up to a frame of
  latency.
- Tearing: a window asking to be shown as soon as it is drawn, as games
  do, gets that while it is in front over its whole display.
- Scanout: the buffer of a window covering a display goes straight to the
  display, without being composited, whenever nothing Meridian draws is over
  it.

Uneven frame times under VRR can come from the GPU clocking down between
frames instead of the compositor; on amdgpu, a GPU held at high clocks
gives even frames.

## The app in use first

The focused window's app, in its systemd scope, is put ahead of the apps next
to it:

- CPU: when the CPU is fully busy, background apps wait longer. On by
  default. Where a resource daemon that weighs apps by the window in use
  runs, it is told which app that is, and its own weights for the CPU and
  the disk are the ones kept. Except on the power saver profile, the app in
  use is also scheduled as needing at least half of the fastest core: the
  scheduler cannot see a missed frame, and an app drawing every frame can
  otherwise settle on a small core or a low clock at half its frame rate.
  This needs a
  kernel with CPU clamps for cgroups, a clock that follows how busy the CPU
  is (the `schedutil` governor) and the `meridian-dmem` system service,
  which lifts the clamp of the user's slices above the app. With a driver
  that picks its own clock, as amd-pstate and intel_pstate do in their
  active mode, it changes nothing.
- Graphics memory: when VRAM runs out, background apps are moved to
  system memory first. On by default. This needs the kernel's dmem cgroup
  controller and the `meridian-dmem` system service, which keeps memory for
  the login session and the user's services and hands the rest out as the
  focused app changes. On a kernel without the controller, `meridian-dmem`
  leaves VRAM alone and still protects the graphical session's system memory
  and OOM preference. amdgpu counts VRAM there from Linux 6.15,
  and so do Intel's xe and NVIDIA's open kernel modules (driver 615 and
  later). NVIDIA's driver, going by its source, heeds only what is held
  outright, the login session's share, and not what is kept for the focused
  app.

Both are switches on the Behaviour page. `meridian priority` shows which app is
put first and its unit. Priority clears when the session locks or when the
tracked app has no remaining open, unminimized window.

While a Meridian session runs, runtime systemd properties weigh `session.slice`
above `app.slice` (500 to 100) and `background.slice` below it (25), keeping
any stronger administrator or resource-daemon values and restoring them on
exit. On kernels with CPU clamps, `session.slice` and the interactive UI
services (`meridian-shell`, `meridian-lock`, `meridian-keyboard`,
`meridian-polkit-agent`) stay at the same 50% floor when not on power saver,
while applets and background services stay at 0%.

The compositor (`libexec/meridian-compositor`) runs at realtime priority
(`SCHED_RR 2`, above streaming at `1` and below audio at `20`), asked of rtkit
first so its starvation watchdog remains active, with `CAP_SYS_NICE` as a
fallback when rtkit is absent and for Vulkan global GPU queue priority across
drivers. Its per-display KMS commit threads join the same realtime and nice
`-11` level, while background shader compilation, icon rendering, and wallpaper
decoding run at nice `+10`. On power saver, the compositor lowers its realtime
threads' per-thread utilization clamp to 0 so small wakes do not pull prime
cores to maximum clocks. If its loop runs too long without sleeping, it drops
back to normal scheduling for a moment, longer each time it does so again soon,
and asks again after rtkit demotions with backoff.

## Measuring

Super+Shift+F12, or Frame Rate and Delays on the Behaviour page, shows a card at
the top right of every display: how many frames a second change the picture,
how far apart frames are drawn and shown, how many a display showed a refresh
late, how long drawing one takes, and how long input waits to reach the screen.
Below them it shows how long the session has run, how many windows are open and
clients connected, and which renderer draws, on what GPU.
