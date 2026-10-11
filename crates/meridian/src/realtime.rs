//! The compositor's loop run ahead of every app: realtime scheduling for its
//! thread, asked of rtkit on the system bus, so input and frames wait for
//! nothing the apps run. At the lowest realtime priority, below audio's.
//!
//! A realtime thread that never sleeps would hold its CPU from everything
//! else. The kernel counts how long the loop runs without sleeping; at a
//! soft limit it goes back to normal scheduling, well before the hard limit,
//! where the kernel would kill it, and asks again a little later, later each
//! time it keeps running too long. Back to normal, it still runs ahead of
//! the apps at a raised nice level, which realtime scheduling keeps for it.
//!
//! rtkit takes realtime scheduling back without a signal when its watchdog
//! finds the system starved, and refuses it for a while after. The loop
//! looks as it turns, now and then, whether it still has it, and asks again
//! once it lost it, less often each time it is refused.

#![expect(
    unsafe_code,
    reason = "the time limit is kept by a signal handler and raw system calls"
)]

use std::{
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use gio::prelude::*;
use rustix::process::{Resource, Rlimit};
use tracing::{info, warn};

use crate::session;

const RTKIT: &str = "org.freedesktop.RealtimeKit1";

const PRIORITY: u32 = 1;

const NICE: i32 = -11;

/// How long, in microseconds, the loop may run at realtime priority without
/// sleeping before the kernel kills it, unless rtkit allows less: the most
/// it allows by default. The loop goes back to normal scheduling at half.
const HARD: u64 = 200_000;

/// How long the loop runs normally after it ran too long; twice as long each
/// time it runs too long again within `AGAIN_MOST` of asking again, up to
/// that.
const AGAIN: Duration = Duration::from_secs(2);
const AGAIN_MOST: Duration = Duration::from_secs(64);

/// How long after rtkit refused the loop asks again; twice as long each time
/// it is refused again, up to `REFUSED_MOST`, past the five minutes rtkit
/// refuses everyone once its watchdog stepped in.
const REFUSED: Duration = Duration::from_secs(5);
const REFUSED_MOST: Duration = Duration::from_secs(320);

/// How often at most the loop looks whether it still is realtime.
const LOOK: Duration = Duration::from_secs(1);

static LOOP_THREAD: AtomicI32 = AtomicI32::new(0);
static SOFT_LIMIT: AtomicU64 = AtomicU64::new(HARD / 2);
static HARD_LIMIT: AtomicU64 = AtomicU64::new(HARD);
static RAN_LONG: AtomicBool = AtomicBool::new(false);
static KEEPER: Mutex<Option<Keeper>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Granted,
    Refused,
    Absent,
}

struct Keeper {
    tid: i32,
    address: Option<String>,
    asking: bool,
    had: bool,
    due: bool,
    next_ask: Instant,
    looked: Instant,
    ran_long: Option<(Instant, Duration)>,
    refused: u32,
}

/// Asks for realtime scheduling for the calling thread, the loop's, on the
/// system bus at `address`, or the system's own with none.
pub fn start(address: Option<String>) {
    if let Err(error) = limit_time(HARD) {
        warn!("the loop is not realtime: the time it may run is not limited: {error}");
        return;
    }
    let tid = rustix::thread::gettid().as_raw_nonzero().get();
    LOOP_THREAD.store(tid, Ordering::Relaxed);
    if let Err(error) = put_back_when_too_long() {
        warn!("the loop is not realtime: nothing puts it back once it runs too long: {error}");
        return;
    }
    RAN_LONG.store(false, Ordering::Relaxed);
    let now = Instant::now();
    *keeper() = Some(Keeper {
        tid,
        address: address.clone(),
        asking: true,
        had: false,
        due: false,
        next_ask: now,
        looked: now,
        ran_long: None,
        refused: 0,
    });
    ask(tid, address);
}

/// Called as the loop turns: asks again once that is due, a while after the
/// loop ran too long or once rtkit took realtime scheduling back. With the
/// loop asleep nothing needs it, and nothing is asked until it wakes.
pub fn keep() {
    let mut keeper = keeper();
    let Some(keeper) = keeper.as_mut() else {
        return;
    };
    let now = Instant::now();
    if RAN_LONG.swap(false, Ordering::Relaxed) {
        let normal = match keeper.ran_long {
            Some((at, normal)) if now.saturating_duration_since(at + normal) < AGAIN_MOST => {
                (normal * 2).min(AGAIN_MOST)
            }
            _ => AGAIN,
        };
        info!(
            "the loop ran too long at realtime priority, asking again in {}s",
            normal.as_secs()
        );
        keeper.ran_long = Some((now, normal));
        keeper.had = false;
        keeper.due = true;
        keeper.next_ask = now + normal;
    }
    if keeper.asking || now < keeper.next_ask || now < keeper.looked + LOOK {
        return;
    }
    keeper.looked = now;
    let has = realtime(keeper.tid);
    if keeper.had && !has && !keeper.due {
        warn!("the loop lost realtime priority, asking again");
        keeper.due = true;
    }
    keeper.had = has;
    if keeper.due && !has {
        keeper.due = false;
        keeper.asking = true;
        ask(keeper.tid, keeper.address.clone());
    }
}

fn keeper() -> MutexGuard<'static, Option<Keeper>> {
    KEEPER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn realtime(tid: i32) -> bool {
    // SAFETY: a plain system call.
    let policy = unsafe { libc::sched_getscheduler(tid) };
    policy >= 0 && policy & !libc::SCHED_RESET_ON_FORK == libc::SCHED_RR
}

fn limit_time(hard: u64) -> rustix::io::Result<()> {
    rustix::process::setrlimit(
        Resource::Rttime,
        Rlimit {
            current: Some(hard / 2),
            maximum: Some(hard),
        },
    )?;
    SOFT_LIMIT.store(hard / 2, Ordering::Relaxed);
    HARD_LIMIT.store(hard, Ordering::Relaxed);
    Ok(())
}

fn ask(tid: i32, address: Option<String>) {
    let thread = u64::from(tid.unsigned_abs());
    let asked = thread::Builder::new()
        .name("realtime".to_owned())
        .spawn(move || {
            let answer = session::system_bus(address.as_deref())
                .map_or(Answer::Absent, |bus| ask_rtkit(&bus, thread));
            answered(answer);
        });
    if let Err(error) = asked {
        warn!("the loop is not realtime: {error}");
        answered(Answer::Refused);
    }
}

fn ask_rtkit(bus: &gio::DBusConnection, thread: u64) -> Answer {
    let call = |interface, method, arguments: glib::Variant| {
        bus.call_sync(
            Some(RTKIT),
            "/org/freedesktop/RealtimeKit1",
            interface,
            method,
            Some(&arguments),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
    };
    let property = |name: &str| {
        call(
            "org.freedesktop.DBus.Properties",
            "Get",
            (RTKIT, name).to_variant(),
        )
        .ok()
        .and_then(|reply| reply.child_value(0).as_variant())
    };
    let (hard, nice) = limits(
        property("RTTimeUSecMax").and_then(|most| most.get()),
        property("MinNiceLevel").and_then(|least| least.get()),
    );
    if hard < HARD_LIMIT.load(Ordering::Relaxed)
        && let Err(error) = limit_time(hard)
    {
        warn!("the loop is not realtime: rtkit wants it to run {hard}µs at most: {error}");
        return Answer::Absent;
    }
    if let Err(error) = call(RTKIT, "MakeThreadHighPriority", (thread, nice).to_variant()) {
        warn!("the loop runs at normal priority out of realtime: {error}");
    }
    match call(RTKIT, "MakeThreadRealtime", (thread, PRIORITY).to_variant()) {
        Ok(_) => {
            info!("the loop runs at realtime priority");
            Answer::Granted
        }
        Err(error) => {
            warn!("the loop is not realtime: {error}");
            let absent = matches!(
                gio::DBusError::remote_error(&error).as_deref(),
                Some(
                    "org.freedesktop.DBus.Error.ServiceUnknown"
                        | "org.freedesktop.DBus.Error.NameHasNoOwner"
                )
            );
            if absent {
                Answer::Absent
            } else {
                Answer::Refused
            }
        }
    }
}

fn limits(most_time: Option<i64>, least_nice: Option<i32>) -> (u64, i32) {
    let hard = most_time
        .and_then(|most| u64::try_from(most).ok())
        .filter(|&most| most > 0)
        .map_or(HARD, |most| most.min(HARD));
    let nice = least_nice.map_or(NICE, |least| NICE.max(least));
    (hard, nice)
}

fn answered(answer: Answer) {
    let mut keeper = keeper();
    let Some(keeper) = keeper.as_mut() else {
        return;
    };
    keeper.asking = false;
    if answer == Answer::Granted {
        keeper.refused = 0;
    } else if answer == Answer::Refused {
        keeper.refused += 1;
        keeper.due = true;
        let wait = REFUSED * 2_u32.pow(keeper.refused.min(7) - 1);
        keeper.next_ask = Instant::now() + wait.min(REFUSED_MOST);
    }
}

fn put_back_when_too_long() -> std::io::Result<()> {
    // SAFETY: an all-zero sigaction is a valid one to fill in.
    let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
    action.sa_sigaction = put_back as extern "C" fn(libc::c_int) as libc::sighandler_t;
    action.sa_flags = libc::SA_RESTART;
    // SAFETY: the handler only makes system calls and touches atomics, which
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
        rlim_cur: SOFT_LIMIT.load(Ordering::Relaxed),
        rlim_max: HARD_LIMIT.load(Ordering::Relaxed),
    };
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
        *libc::__errno_location() = errno;
    }
    RAN_LONG.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtkit_lowers_the_time_limit_and_the_nice_level_but_never_raises_them() {
        assert_eq!(limits(None, None), (200_000, -11));
        assert_eq!(limits(Some(50_000), Some(-5)), (50_000, -5));
        assert_eq!(limits(Some(1_000_000), Some(-20)), (200_000, -11));
        assert_eq!(limits(Some(0), None), (200_000, -11));
        assert_eq!(limits(Some(-1), None), (200_000, -11));
    }
}
