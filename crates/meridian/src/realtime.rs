//! The compositor's loop run ahead of every app: realtime scheduling for its
//! thread, asked of rtkit on the system bus, so input and frames wait for
//! nothing the apps run. At the lowest realtime priority, below audio's.
//!
//! A realtime thread that never sleeps would hold its CPU from everything
//! else. The kernel counts how long the loop runs without sleeping; at a
//! soft limit it goes back to normal scheduling, well before the hard limit,
//! where the kernel would kill it, and asks again a little later. Back to
//! normal, it still runs ahead of the apps at a raised nice level, which
//! realtime scheduling keeps for it.

#![expect(
    unsafe_code,
    reason = "the time limit is kept by a signal handler and raw system calls"
)]

use std::{
    os::fd::{AsFd, AsRawFd, OwnedFd},
    sync::{
        OnceLock,
        atomic::{AtomicI32, Ordering},
    },
    thread,
    time::Duration,
};

use gio::prelude::*;
use rustix::{
    event::EventfdFlags,
    process::{Resource, Rlimit},
};
use smithay::reexports::calloop::{
    Interest, LoopHandle, Mode, PostAction,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use tracing::{info, warn};

use crate::{session, state::State};

const PRIORITY: u32 = 1;

const NICE: i32 = -11;

/// How long, in microseconds, the loop runs at realtime priority without
/// sleeping before it goes back to normal scheduling; and before the kernel
/// kills it, the most rtkit allows.
const SOFT: u64 = 100_000;
const HARD: u64 = 200_000;

/// How long the loop runs normally after it ran too long.
const AGAIN: Duration = Duration::from_secs(10);

static LOOP_THREAD: AtomicI32 = AtomicI32::new(0);
static PUT_BACK: OnceLock<OwnedFd> = OnceLock::new();

/// Asks for realtime scheduling for the calling thread, the loop's, on the
/// system bus at `address`, or the system's own with none.
pub fn start(handle: &LoopHandle<'static, State>, address: Option<String>) {
    let limit = Rlimit {
        current: Some(SOFT),
        maximum: Some(HARD),
    };
    if let Err(error) = rustix::process::setrlimit(Resource::Rttime, limit) {
        warn!("the loop is not realtime: the time it may run is not limited: {error}");
        return;
    }
    let tid = rustix::thread::gettid().as_raw_nonzero().get();
    LOOP_THREAD.store(tid, Ordering::Relaxed);
    if let Err(error) = put_back_when_too_long() {
        warn!("the loop is not realtime: nothing puts it back once it runs too long: {error}");
        return;
    }
    if let Err(error) = ask_again_once_put_back(handle, tid, address.clone()) {
        warn!("the loop stays normal once it ran too long: {error}");
    }
    ask(tid, address);
}

fn ask_again_once_put_back(
    handle: &LoopHandle<'static, State>,
    tid: i32,
    address: Option<String>,
) -> std::io::Result<()> {
    if PUT_BACK.get().is_none() {
        let flags = EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK;
        let _ = PUT_BACK.set(rustix::event::eventfd(0, flags)?);
    }
    let woken = PUT_BACK
        .get()
        .ok_or_else(|| std::io::Error::other("no descriptor to be woken by"))?
        .try_clone()?;
    handle
        .insert_source(
            Generic::new(woken, Interest::READ, Mode::Level),
            move |_, woken, state| {
                let _ = rustix::io::read(woken.as_fd(), &mut [0; 8]);
                info!("the loop ran too long at realtime priority, asking again later");
                let address = address.clone();
                let again = state.loop_handle.insert_source(
                    Timer::from_duration(AGAIN),
                    move |_, (), _| {
                        ask(tid, address.clone());
                        TimeoutAction::Drop
                    },
                );
                if let Err(error) = again {
                    warn!("the loop stays normal: {error}");
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(())
}

fn ask(tid: i32, address: Option<String>) {
    let tid = u64::from(tid.unsigned_abs());
    let asked = thread::Builder::new()
        .name("realtime".to_owned())
        .spawn(move || {
            let Some(bus) = session::system_bus(address.as_deref()) else {
                return;
            };
            let call = |method, arguments: glib::Variant| {
                bus.call_sync(
                    Some("org.freedesktop.RealtimeKit1"),
                    "/org/freedesktop/RealtimeKit1",
                    "org.freedesktop.RealtimeKit1",
                    method,
                    Some(&arguments),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
            };
            if let Err(error) = call("MakeThreadHighPriority", (tid, NICE).to_variant()) {
                warn!("the loop runs at normal priority out of realtime: {error}");
            }
            match call("MakeThreadRealtime", (tid, PRIORITY).to_variant()) {
                Ok(_) => info!("the loop runs at realtime priority"),
                Err(error) => warn!("the loop is not realtime: {error}"),
            }
        });
    if let Err(error) = asked {
        warn!("the loop is not realtime: {error}");
    }
}

fn put_back_when_too_long() -> std::io::Result<()> {
    // SAFETY: an all-zero sigaction is a valid one to fill in.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = put_back as extern "C" fn(libc::c_int) as libc::sighandler_t;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: the handler only makes system calls and loads atomics, which
    // a signal handler may, and `action` lives through the call.
    let set = unsafe { libc::sigaction(libc::SIGXCPU, &raw const action, std::ptr::null_mut()) };
    if set == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

extern "C" fn put_back(_: libc::c_int) {
    let normal = libc::sched_param { sched_priority: 0 };
    let limit = libc::rlimit {
        rlim_cur: SOFT,
        rlim_max: HARD,
    };
    let woken: u64 = 1;
    // SAFETY: plain system calls, with what they read living through them;
    // errno is kept for whatever the signal interrupted.
    unsafe {
        let errno = *libc::__errno_location();
        libc::sched_setscheduler(
            LOOP_THREAD.load(Ordering::Relaxed),
            libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK,
            &raw const normal,
        );
        libc::setrlimit(libc::RLIMIT_RTTIME, &raw const limit);
        if let Some(put_back) = PUT_BACK.get() {
            libc::write(
                put_back.as_raw_fd(),
                (&raw const woken).cast(),
                size_of::<u64>(),
            );
        }
        *libc::__errno_location() = errno;
    }
}
