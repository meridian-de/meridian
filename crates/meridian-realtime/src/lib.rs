//! A loop run ahead of everything else on the machine: realtime scheduling
//! for its thread, asked of rtkit on the system bus, so that what it waits
//! for, input and frames, waits for nothing else. At the lowest realtime
//! priority, below audio's.
//!
//! The threads the loop hands its work to and waits on are asked for with
//! it: left behind, they would hold the loop up anyway. Those of the GPU
//! driver are found by their names; others join as they start.
//!
//! A realtime thread that never sleeps would hold its CPU from everything
//! else. The kernel counts how long each runs without sleeping; at a soft
//! limit the loop and the threads with it go back to normal scheduling,
//! well before the hard limit, where the kernel would kill them, and ask
//! again a little later, later each time one keeps running too long. Back
//! to normal, the loop still runs ahead of the rest at a raised nice level,
//! which realtime scheduling keeps for it.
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
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use rustix::process::{Resource, Rlimit};
use tracing::{info, warn};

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

/// Mesa's threads the loop waits on, by the name Mesa gives them after the
/// process's, as in `meridian:gdrv0`: GL calls passed on (`gl`), Gallium's
/// driver (`gdrv`) and submission to the kernel (`cs`). Its shader
/// compilers are left out: they run long, and the loop seldom waits on them.
const DRIVER_THREADS: [&str; 3] = ["gl", "gdrv", "cs"];

const MAX_THREADS: usize = 16;

static THREADS: [AtomicI32; MAX_THREADS] = [const { AtomicI32::new(0) }; MAX_THREADS];
static SOFT_LIMIT: AtomicU64 = AtomicU64::new(HARD / 2);
static HARD_LIMIT: AtomicU64 = AtomicU64::new(HARD);
static RAN_LONG: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static KEEPER: Mutex<Option<Keeper>> = Mutex::new(None);
static JOINED: Mutex<Vec<i32>> = Mutex::new(Vec::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Granted,
    Refused,
    Absent,
}

struct Keeper {
    generation: u64,
    threads: Vec<i32>,
    bus: Option<Arc<str>>,
    asking: bool,
    had: bool,
    due: bool,
    next_ask: Instant,
    looked: Instant,
    ran_long: Option<(Instant, Duration)>,
    refused: u32,
}

/// Asks for realtime scheduling for the calling thread, the loop's, on the
/// system bus at `bus`, or the system's own with none.
pub fn start(bus: Option<&str>) {
    let bus: Option<Arc<str>> = bus.map(Arc::from);
    if let Err(error) = limit_time(HARD_LIMIT.load(Ordering::Relaxed)) {
        warn!("the loop is not realtime: the time it may run is not limited: {error}");
        return;
    }
    let mut threads = vec![rustix::thread::gettid().as_raw_nonzero().get()];
    threads.extend(driver_threads());
    for tid in JOINED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .copied()
    {
        if !threads.contains(&tid) {
            threads.push(tid);
        }
    }
    threads.truncate(MAX_THREADS);
    put_back_on_signal(&threads);
    if let Err(error) = put_back_when_too_long() {
        warn!("the loop is not realtime: nothing puts it back once it runs too long: {error}");
        return;
    }
    RAN_LONG.store(false, Ordering::Relaxed);
    let now = Instant::now();
    let generation = {
        let mut guard = keeper();
        let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        *guard = Some(Keeper {
            generation,
            threads: threads.clone(),
            bus: bus.clone(),
            asking: true,
            had: false,
            due: false,
            next_ask: now,
            looked: now,
            ran_long: None,
            refused: 0,
        });
        generation
    };
    ask(&threads, bus, generation);
}

/// Restores every thread promoted by [`start`] back to `SCHED_OTHER` and stops
/// renewing realtime scheduling until [`start`] is called again.
pub fn stop() {
    let keeper = {
        let mut guard = keeper();
        GENERATION.fetch_add(1, Ordering::AcqRel);
        guard.take()
    };
    let Some(keeper) = keeper else {
        return;
    };
    demote_to_normal(&keeper.threads);
    put_back_on_signal(&[]);
}

fn demote_to_normal(threads: &[i32]) {
    // SAFETY: zeroed `sched_param` is priority 0 for `SCHED_OTHER`.
    let normal: libc::sched_param = unsafe { std::mem::zeroed() };
    for &tid in threads {
        // SAFETY: `sched_setscheduler` on a tracked thread id with `SCHED_OTHER`.
        unsafe {
            libc::sched_setscheduler(
                tid,
                libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK,
                &raw const normal,
            );
        }
    }
}

/// Has thread `tid` run at realtime priority with the loop, asked for as
/// the loop next turns, unless it has as many as it keeps already.
pub fn join(tid: i32) {
    {
        let mut joined = JOINED.lock().unwrap_or_else(PoisonError::into_inner);
        if !joined.contains(&tid) {
            joined.push(tid);
        }
    }
    let mut keeper = keeper();
    let Some(keeper) = keeper.as_mut() else {
        return;
    };
    if keeper.threads.contains(&tid) {
        return;
    }
    if keeper.threads.len() >= MAX_THREADS {
        warn!("thread {tid} is not realtime: the loop has {MAX_THREADS} already");
        return;
    }
    keeper.threads.push(tid);
    put_back_on_signal(&keeper.threads);
    keeper.due = true;
}

/// Lets thread `tid`, about to end, go from those run at realtime priority.
pub fn leave(tid: i32) {
    JOINED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .retain(|&kept| kept != tid);
    let mut keeper = keeper();
    if let Some(keeper) = keeper.as_mut() {
        keeper.threads.retain(|&kept| kept != tid);
        put_back_on_signal(&keeper.threads);
    }
}

fn put_back_on_signal(threads: &[i32]) {
    for (index, kept) in THREADS.iter().enumerate() {
        kept.store(threads.get(index).copied().unwrap_or(0), Ordering::Relaxed);
    }
}

fn driver_threads() -> Vec<i32> {
    let Ok(tasks) = std::fs::read_dir("/proc/self/task") else {
        return Vec::new();
    };
    tasks
        .flatten()
        .filter_map(|task| {
            let tid = task.file_name().to_str()?.parse().ok()?;
            let name = std::fs::read_to_string(task.path().join("comm")).ok()?;
            let (_, own) = name.trim_end().rsplit_once(':')?;
            DRIVER_THREADS
                .contains(&own.trim_end_matches(|c: char| c.is_ascii_digit()))
                .then_some(tid)
        })
        .collect()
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
    let has = keeper.threads.iter().all(|&tid| realtime(tid));
    if keeper.had && !has && !keeper.due {
        warn!("the loop lost realtime priority, asking again");
        keeper.due = true;
    }
    keeper.had = has;
    if keeper.due && !has {
        keeper.due = false;
        keeper.asking = true;
        ask(&keeper.threads, keeper.bus.clone(), keeper.generation);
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

fn ask(threads: &[i32], bus: Option<Arc<str>>, generation: u64) {
    let raw_tids: Vec<i32> = threads.to_vec();
    let threads: Vec<u64> = threads
        .iter()
        .map(|tid| u64::from(tid.unsigned_abs()))
        .collect();
    let asked = thread::Builder::new()
        .name("realtime".to_owned())
        .spawn(move || {
            if GENERATION.load(Ordering::Acquire) != generation {
                return;
            }
            let answer =
                system_bus(bus.as_deref()).map_or(Answer::Absent, |bus| ask_rtkit(&bus, &threads));
            answered(generation, &raw_tids, answer);
        });
    if let Err(error) = asked {
        warn!("the loop is not realtime: {error}");
        answered(generation, &[], Answer::Refused);
    }
}

fn ask_rtkit(bus: &zbus::blocking::Connection, threads: &[u64]) -> Answer {
    let rtkit = match zbus::blocking::Proxy::new(bus, RTKIT, "/org/freedesktop/RealtimeKit1", RTKIT)
    {
        Ok(rtkit) => rtkit,
        Err(error) => {
            warn!("the loop is not realtime: {error}");
            return Answer::Absent;
        }
    };
    let (hard, nice) = limits(
        rtkit.get_property("RTTimeUSecMax").ok(),
        rtkit.get_property("MinNiceLevel").ok(),
    );
    if hard < HARD_LIMIT.load(Ordering::Relaxed)
        && let Err(error) = limit_time(hard)
    {
        warn!("the loop is not realtime: rtkit wants it to run {hard}µs at most: {error}");
        return Answer::Absent;
    }
    let Some((&looping, others)) = threads.split_first() else {
        return Answer::Absent;
    };
    if let Err(error) = rtkit.call::<_, _, ()>("MakeThreadHighPriority", &(looping, nice)) {
        warn!("the loop runs at normal priority out of realtime: {error}");
    }
    let realtime = |thread: u64| rtkit.call::<_, _, ()>("MakeThreadRealtime", &(thread, PRIORITY));
    if let Err(error) = realtime(looping) {
        warn!("the loop is not realtime: {error}");
        return refusal(&error);
    }
    for &thread in others {
        if let Err(error) = realtime(thread) {
            warn!("thread {thread} the loop waits on is not realtime: {error}");
            return refusal(&error);
        }
    }
    info!(
        "the loop and {} threads it waits on run at realtime priority",
        others.len()
    );
    Answer::Granted
}

fn system_bus(address: Option<&str>) -> Option<zbus::blocking::Connection> {
    let connected = match address {
        Some(address) => zbus::blocking::connection::Builder::address(address)
            .and_then(zbus::blocking::connection::Builder::build),
        None => zbus::blocking::Connection::system(),
    };
    connected
        .inspect_err(|error| warn!("the loop is not realtime: no system bus: {error}"))
        .ok()
}

fn refusal(error: &zbus::Error) -> Answer {
    let absent = matches!(
        error,
        zbus::Error::MethodError(name, ..)
            if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name.as_str() == "org.freedesktop.DBus.Error.NameHasNoOwner"
    );
    if absent {
        Answer::Absent
    } else {
        Answer::Refused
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

fn answered(generation: u64, threads: &[i32], answer: Answer) {
    let mut guard = keeper();
    let Some(keeper) = guard.as_mut() else {
        drop(guard);
        if answer == Answer::Granted {
            demote_to_normal(threads);
        }
        return;
    };
    if keeper.generation != generation {
        return;
    }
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
    // SAFETY: a scheduling parameter is plain integers, and zero is
    // priority 0; musl's has more fields than glibc's.
    let normal: libc::sched_param = unsafe { std::mem::zeroed() };
    let limit = libc::rlimit {
        rlim_cur: SOFT_LIMIT.load(Ordering::Relaxed),
        rlim_max: HARD_LIMIT.load(Ordering::Relaxed),
    };
    // SAFETY: plain system calls, with what they read living through them;
    // errno is kept for whatever the signal interrupted.
    unsafe {
        let errno = *libc::__errno_location();
        for thread in &THREADS {
            let tid = thread.load(Ordering::Relaxed);
            if tid != 0 {
                libc::sched_setscheduler(
                    tid,
                    libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK,
                    &raw const normal,
                );
            }
        }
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

    #[test]
    fn join_persists_across_stop_and_leave_removes_it() {
        let tid = 999_999_001;
        join(tid);
        stop();
        assert!(JOINED.lock().unwrap().contains(&tid));
        leave(tid);
        assert!(!JOINED.lock().unwrap().contains(&tid));
    }

    #[test]
    fn stale_rtkit_answer_does_not_clobber_newer_generation() {
        let now = Instant::now();
        let new_gen = {
            let mut guard = keeper();
            let generation = GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
            *guard = Some(Keeper {
                generation,
                threads: Vec::new(),
                bus: None,
                asking: true,
                had: false,
                due: false,
                next_ask: now,
                looked: now,
                ran_long: None,
                refused: 0,
            });
            generation
        };
        answered(new_gen - 1, &[], Answer::Refused);
        {
            let guard = keeper();
            let current = guard.as_ref().expect("keeper active");
            assert!(current.asking);
            assert_eq!(current.refused, 0);
        }
        answered(new_gen, &[], Answer::Refused);
        {
            let guard = keeper();
            let current = guard.as_ref().expect("keeper active");
            assert!(!current.asking);
            assert_eq!(current.refused, 1);
        }
        stop();
    }
}
