//! Direct Linux scheduling syscalls (`sched_setattr` for per-thread utilization
//! clamps and `sched_setscheduler` fallback when rtkit is unavailable).

#![expect(
    unsafe_code,
    reason = "Linux scheduling policy and uclamp attributes use raw syscalls"
)]

use std::io;

use crate::capabilities::with_sys_nice;

const SCHED_ATTR_SIZE_VER1: u32 = 56;
const SCHED_FLAG_KEEP_POLICY: u64 = 0x08;
const SCHED_FLAG_KEEP_PARAMS: u64 = 0x10;
const SCHED_FLAG_UTIL_CLAMP_MIN: u64 = 0x20;
const SCHED_FLAG_KEEP_ALL: u64 = SCHED_FLAG_KEEP_POLICY | SCHED_FLAG_KEEP_PARAMS;

#[repr(C)]
#[derive(Default)]
struct SchedAttr {
    size: u32,
    sched_policy: u32,
    sched_flags: u64,
    sched_nice: i32,
    sched_priority: u32,
    sched_runtime: u64,
    sched_deadline: u64,
    sched_period: u64,
    sched_util_min: u32,
    sched_util_max: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThreadState {
    Realtime,
    Normal,
    Gone,
}

pub(crate) fn thread_state(tid: i32) -> ThreadState {
    // SAFETY: `sched_getscheduler` is a plain syscall reading `tid`'s policy.
    let policy = unsafe { libc::sched_getscheduler(tid) };
    if policy < 0 {
        if io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return ThreadState::Gone;
        }
        return ThreadState::Normal;
    }
    if policy & !libc::SCHED_RESET_ON_FORK == libc::SCHED_RR {
        ThreadState::Realtime
    } else {
        ThreadState::Normal
    }
}

pub(crate) fn set_util_min(tid: i32, min: Option<u32>) -> io::Result<()> {
    let mut attr = SchedAttr {
        size: SCHED_ATTR_SIZE_VER1,
        sched_flags: SCHED_FLAG_KEEP_ALL | SCHED_FLAG_UTIL_CLAMP_MIN,
        sched_util_min: min.unwrap_or(u32::MAX),
        ..SchedAttr::default()
    };
    with_sys_nice(|| {
        // SAFETY: `attr` matches Linux `struct sched_attr` (size 56) and lives through the syscall.
        let rc = unsafe { libc::syscall(libc::SYS_sched_setattr, tid, &raw mut attr, 0_u32) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

pub(crate) fn promote_direct(tid: i32, priority: u32, nice: i32) -> io::Result<()> {
    with_sys_nice(|| {
        // Linux setpriority(PRIO_PROCESS, tid, nice) applies to the specific thread.
        // SAFETY: plain syscall with validated thread id and nice value.
        if unsafe { libc::setpriority(libc::PRIO_PROCESS, tid.unsigned_abs(), nice) } != 0 {
            let error = io::Error::last_os_error();
            tracing::debug!("thread {tid} keeps its nice level out of realtime: {error}");
        }
        // SAFETY: `sched_param` is plain integers; musl carries extra zero-initialized fields.
        let mut param: libc::sched_param = unsafe { std::mem::zeroed() };
        param.sched_priority = i32::try_from(priority).unwrap_or(1);
        // SAFETY: `param` lives through the syscall.
        let rc = unsafe {
            libc::sched_setscheduler(
                tid,
                libc::SCHED_RR | libc::SCHED_RESET_ON_FORK,
                &raw const param,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sched_attr_matches_linux_ver1_abi_size() {
        assert_eq!(size_of::<SchedAttr>(), SCHED_ATTR_SIZE_VER1 as usize);
    }

    #[test]
    fn thread_state_distinguishes_live_and_gone_tids() {
        let self_tid = rustix::thread::gettid().as_raw_nonzero().get();
        assert_eq!(thread_state(self_tid), ThreadState::Normal);
        assert_eq!(thread_state(i32::MAX), ThreadState::Gone);
    }

    #[test]
    fn lowering_own_util_min_to_zero_succeeds_or_reports_unsupported() {
        let res = set_util_min(0, Some(0));
        if let Err(err) = res {
            assert!(
                matches!(
                    err.raw_os_error(),
                    Some(libc::EOPNOTSUPP | libc::EINVAL | libc::ENOSYS | libc::EPERM)
                ),
                "unexpected error lowering util_min: {err}"
            );
        }
    }
}
