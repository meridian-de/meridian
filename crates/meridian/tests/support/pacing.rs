//! Content updates committed to wait, over fifo and commit-timing, on the
//! connection of the client whose window they are to, with presentation
//! feedback telling when each is shown.

use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, Proxy, QueueHandle, WEnum,
    backend::{WaylandError, protocol::ProtocolError},
    globals::GlobalListContents,
    protocol::{
        wl_compositor::WlCompositor, wl_output::WlOutput, wl_registry, wl_surface::WlSurface,
    },
};
use wayland_protocols::wp::{
    commit_timing::v1::client::{
        wp_commit_timer_v1::WpCommitTimerV1, wp_commit_timing_manager_v1::WpCommitTimingManagerV1,
    },
    fifo::v1::client::{wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1},
};

use meridian_protocols::presentation_time::client as protocol;

pub use protocol::wp_presentation_feedback::Kind;
use protocol::{
    wp_presentation::WpPresentation,
    wp_presentation_feedback::{self, WpPresentationFeedback},
};

use super::{handoff::beside, turns::Turns};

const PATIENCE: Duration = Duration::from_secs(10);

/// How the updates went: each shown, or dropped for a later one.
#[derive(Debug, Default)]
pub struct Shown {
    pub presented: usize,
    pub discarded: usize,
    /// When the last of them was shown or dropped.
    pub last: Option<Instant>,
    /// When each shown was, on the presentation clock, and the refresh
    /// told with it.
    pub times: Vec<(Duration, Duration)>,
    /// How each shown was.
    pub kinds: Vec<Kind>,
}

/// Commits `count` updates to `surface`, each waiting for the one before
/// it to be shown, as a game presenting in FIFO does.
pub fn fifo_commits(surface: &WlSurface, count: usize) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpFifoManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_fifo_manager_v1");
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    let fifo = manager.get_fifo(surface, &handle, ());
    for _ in 0..count {
        fifo.wait_barrier();
        fifo.set_barrier();
        presentation.feedback(surface, &handle, ());
        surface.commit();
    }
    let shown = wait_shown(&mut queue, count);
    fifo.destroy();
    shown
}

/// Commits an update to `surface` not to be shown before `after` from now,
/// as a video player times its frames.
pub fn timed_commit(surface: &WlSurface, after: Duration) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    let timer = manager.get_timer(surface, &handle, ());
    let due = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let due = Duration::new(due.tv_sec as u64, due.tv_nsec as u32) + after;
    let seconds = due.as_secs();
    timer.set_timestamp((seconds >> 32) as u32, seconds as u32, due.subsec_nanos());
    presentation.feedback(surface, &handle, ());
    surface.commit();
    let shown = wait_shown(&mut queue, 1);
    timer.destroy();
    shown
}

/// Commits updates to `surface` one at a time, each not to be shown
/// before the time `after` it from when it is committed, each after the
/// one before is shown: the time each was due.
pub fn timed_commits(surface: &WlSurface, after: &[Duration]) -> (Shown, Vec<Duration>) {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    let timer = manager.get_timer(surface, &handle, ());
    let mut shown = Shown::default();
    let mut due = Vec::new();
    for (count, after) in (1..).zip(after) {
        let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        let at = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + *after;
        let seconds = at.as_secs();
        timer.set_timestamp((seconds >> 32) as u32, seconds as u32, at.subsec_nanos());
        presentation.feedback(surface, &handle, ());
        surface.commit();
        due.push(at);
        wait_until_shown(&mut queue, &mut shown, count);
    }
    timer.destroy();
    (shown, due)
}

/// Commits an update to `surface` not to be shown before `after` from
/// now, and at once one with no time, which is not to overtake it.
pub fn timed_then_untimed(surface: &WlSurface, after: Duration) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    let timer = manager.get_timer(surface, &handle, ());
    let due = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let due = Duration::new(due.tv_sec as u64, due.tv_nsec as u32) + after;
    let seconds = due.as_secs();
    timer.set_timestamp((seconds >> 32) as u32, seconds as u32, due.subsec_nanos());
    presentation.feedback(surface, &handle, ());
    surface.commit();
    presentation.feedback(surface, &handle, ());
    surface.commit();
    let shown = wait_shown(&mut queue, 2);
    timer.destroy();
    shown
}

/// Commits an update to `surface` asking to hear of it.
pub fn commit_asking(surface: &WlSurface) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    presentation.feedback(surface, &handle, ());
    surface.commit();
    wait_shown(&mut queue, 1)
}

/// Commits an update to `surface` asking to hear of it as the third
/// version of presentation-time tells, with the rate it was shown at.
pub fn commit_asking_rate(surface: &WlSurface) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let presentation: WpPresentation = globals.bind(&handle, 3..=3, ()).expect("wp_presentation");
    presentation.feedback(surface, &handle, ());
    surface.commit();
    wait_shown(&mut queue, 1)
}

/// Commits an update to `surface` asking to hear of it, and at once
/// another that does not ask, so the first is never shown.
pub fn superseded_commit(surface: &WlSurface) -> Shown {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let presentation: WpPresentation = globals.bind(&handle, 1..=1, ()).expect("wp_presentation");
    presentation.feedback(surface, &handle, ());
    surface.commit();
    surface.commit();
    wait_shown(&mut queue, 1)
}

fn ended(queue: &mut EventQueue<Shown>) -> Option<ProtocolError> {
    match queue.roundtrip(&mut Shown::default()) {
        Err(DispatchError::Backend(WaylandError::Protocol(error))) => Some(error),
        _ => None,
    }
}

/// Gives `surface` two fifo objects: the error that ends its client for
/// it, if any.
pub fn two_fifos(surface: &WlSurface) -> Option<ProtocolError> {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpFifoManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_fifo_manager_v1");
    manager.get_fifo(surface, &handle, ());
    manager.get_fifo(surface, &handle, ());
    ended(&mut queue)
}

/// Gives `surface` two commit timers: the error that ends its client for
/// it, if any.
pub fn two_timers(surface: &WlSurface) -> Option<ProtocolError> {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    manager.get_timer(surface, &handle, ());
    manager.get_timer(surface, &handle, ());
    ended(&mut queue)
}

/// Sets each of `timestamps` (seconds, nanoseconds) on `surface` before
/// one commit: the error that ends its client for it, if any.
pub fn timestamps(surface: &WlSurface, timestamps: &[(u64, u32)]) -> Option<ProtocolError> {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let timer = manager.get_timer(surface, &handle, ());
    for &(seconds, nanoseconds) in timestamps {
        timer.set_timestamp((seconds >> 32) as u32, seconds as u32, nanoseconds);
    }
    surface.commit();
    let error = ended(&mut queue);
    timer.destroy();
    error
}

fn an_hour_ahead() -> (u32, u32, u32) {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let due = Duration::new(now.tv_sec as u64, now.tv_nsec as u32) + Duration::from_hours(1);
    let seconds = due.as_secs();
    ((seconds >> 32) as u32, seconds as u32, due.subsec_nanos())
}

/// Commits an update to `surface` not to be shown for an hour, then
/// `more` after it, which wait behind it: whether its client is still
/// connected after.
pub fn held_back_then(surface: &WlSurface, more: usize) -> bool {
    let _turn = Turns::of(surface).hold();
    let (globals, mut queue) = beside::<Shown>(surface);
    let handle = queue.handle();
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let timer = manager.get_timer(surface, &handle, ());
    let (high, low, nanoseconds) = an_hour_ahead();
    timer.set_timestamp(high, low, nanoseconds);
    surface.commit();
    for _ in 0..more {
        surface.commit();
    }
    queue.roundtrip(&mut Shown::default()).is_ok()
}

/// Commits `count` updates to `surface`: whether its client is still
/// connected after. The error ending it may never be read, the client's
/// own thread having sent what it was ended for and found the connection
/// closed.
pub fn commits(surface: &WlSurface, count: usize) -> bool {
    let _turn = Turns::of(surface).hold();
    let (_, mut queue) = beside::<Shown>(surface);
    for _ in 0..count {
        surface.commit();
    }
    queue.roundtrip(&mut Shown::default()).is_ok()
}

/// On the connection of `beside_of`, makes `count` surfaces of its own,
/// each committing an update not to be shown for an hour: how long until
/// the compositor has taken them all in, or none once it has ended the
/// client.
pub fn held_back_on_surfaces(beside_of: &WlSurface, count: usize) -> Option<Duration> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Shown>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager: WpCommitTimingManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_commit_timing_manager_v1");
    let (high, low, nanoseconds) = an_hour_ahead();
    let started = Instant::now();
    for made in 1..=count {
        let surface = compositor.create_surface(&handle, ());
        let timer = manager.get_timer(&surface, &handle, ());
        timer.set_timestamp(high, low, nanoseconds);
        surface.commit();
        // Before more is sent than the socket holds.
        if (made % 20 == 0 || made == count) && queue.roundtrip(&mut Shown::default()).is_err() {
            return None;
        }
    }
    Some(started.elapsed())
}

/// On the connection of `beside_of`, makes a surface of its own and a fifo
/// object for it, destroys the surface, sets a barrier if `set_after`,
/// and destroys the fifo object: the error that ends the client for it,
/// if any.
pub fn fifo_outliving_surface(beside_of: &WlSurface, set_after: bool) -> Option<ProtocolError> {
    let _turn = Turns::of(beside_of).hold();
    let (globals, mut queue) = beside::<Shown>(beside_of);
    let handle = queue.handle();
    let compositor: WlCompositor = globals.bind(&handle, 4..=6, ()).expect("wl_compositor");
    let manager: WpFifoManagerV1 = globals
        .bind(&handle, 1..=1, ())
        .expect("wp_fifo_manager_v1");
    let surface = compositor.create_surface(&handle, ());
    let fifo = manager.get_fifo(&surface, &handle, ());
    surface.destroy();
    if set_after {
        fifo.set_barrier();
    }
    fifo.destroy();
    ended(&mut queue)
}

fn wait_shown(queue: &mut wayland_client::EventQueue<Shown>, count: usize) -> Shown {
    let mut shown = Shown::default();
    wait_until_shown(queue, &mut shown, count);
    shown
}

fn wait_until_shown(queue: &mut EventQueue<Shown>, shown: &mut Shown, count: usize) {
    let deadline = Instant::now() + PATIENCE;
    queue.flush().expect("the updates sent");
    while shown.presented + shown.discarded < count {
        assert!(
            Instant::now() < deadline,
            "only {shown:?} of {count} updates were told of"
        );
        queue.dispatch_pending(shown).expect("the feedback");
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            let wait = Timespec {
                tv_sec: 0,
                tv_nsec: 20_000_000,
            };
            if poll(&mut fds, Some(&wait)).is_ok_and(|ready| ready > 0) {
                let _ = guard.read();
            }
        }
        queue.dispatch_pending(shown).expect("the feedback");
    }
}

impl Dispatch<WpPresentationFeedback, ()> for Shown {
    fn event(
        shown: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wp_presentation_feedback::Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                refresh,
                flags,
                ..
            } => {
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                shown.times.push((
                    Duration::new(seconds, tv_nsec),
                    Duration::from_nanos(refresh.into()),
                ));
                shown.kinds.push(match flags {
                    WEnum::Value(kind) => kind,
                    WEnum::Unknown(bits) => Kind::from_bits_retain(bits),
                });
                shown.presented += 1;
            }
            wp_presentation_feedback::Event::Discarded => shown.discarded += 1,
            _ => return,
        }
        shown.last = Some(Instant::now());
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Shown {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

macro_rules! ignore_events {
    ($($interface:ty),* $(,)?) => {$(
        impl Dispatch<$interface, ()> for Shown {
            fn event(_: &mut Self, _: &$interface, _: <$interface as Proxy>::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    WpFifoManagerV1,
    WpFifoV1,
    WpCommitTimingManagerV1,
    WpCommitTimerV1,
    WpPresentation,
    WlOutput,
    WlCompositor,
    WlSurface,
);
