//! What the loader gives up before it decodes.

use rustix::process::{Resource, Rlimit, setrlimit};

/// Seconds of processor time a picture may take, and bytes of memory the
/// loader may map: a picture made to spin a decoder or to grow without end
/// has the loader stopped.
const MOST_SECONDS: u64 = 20;
const MOST_MAPPED: u64 = 8 << 30;

pub fn limit() -> Result<(), String> {
    for (resource, most) in [(Resource::Cpu, MOST_SECONDS), (Resource::As, MOST_MAPPED)] {
        setrlimit(
            resource,
            Rlimit {
                current: Some(most),
                maximum: Some(most),
            },
        )
        .map_err(|error| format!("the loader's limits were not taken: {error}"))?;
    }
    Ok(())
}

/// Gives up every file, every connection and every system call decoding
/// needs none of. A kernel without Landlock still has the calls cut; where
/// they cannot be, nothing is decoded unless Landlock shuts everything.
pub fn enter() -> Result<(), String> {
    close_inherited()?;
    rustix::thread::set_no_new_privs(true)
        .map_err(|error| format!("the loader could not be shut off: {error}"))?;
    let files_shut =
        shut_files().map_err(|error| format!("the loader could not be shut off: {error}"))?;
    shut_enough(cut_calls()?, files_shut)
}

fn shut_enough(calls_cut: bool, files_shut: bool) -> Result<(), String> {
    if calls_cut || files_shut {
        Ok(())
    } else {
        Err(format!(
            "the loader cannot be shut off here: no system call filter is made for {} \
             and this kernel's Landlock does not shut it all",
            std::env::consts::ARCH
        ))
    }
}

#[expect(unsafe_code, reason = "closing files by their numbers")]
fn close_inherited() -> Result<(), String> {
    // SAFETY: nothing in the loader uses a file above its standard ones
    // from here on; the fonts found are mapped, not read through files.
    let closed = unsafe { libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, 0) };
    if closed == 0 {
        return Ok(());
    }
    // Before Linux 5.9, each file open is found in /proc and closed.
    let open: Vec<libc::c_int> = std::fs::read_dir("/proc/self/fd")
        .map_err(|error| format!("the loader's open files were not found: {error}"))?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|&number| number > 2)
        .collect();
    for number in open {
        // SAFETY: as above; the folder's own file is closed already and
        // fails alone.
        unsafe { libc::close(number) };
    }
    Ok(())
}

fn shut_files() -> Result<bool, landlock::RulesetError> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, RulesetStatus,
        Scope,
    };
    let status = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V6))?
        .handle_access(AccessNet::from_all(ABI::V6))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?
        .no_new_privs(true)
        .restrict_self()?;
    Ok(status.ruleset == RulesetStatus::FullyEnforced)
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
))]
fn cut_calls() -> Result<bool, String> {
    use std::collections::BTreeMap;

    use seccompiler::{
        BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter,
        SeccompRule, TargetArch,
    };

    const KEPT: &[libc::c_long] = &[
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_close,
        libc::SYS_mmap,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_mprotect,
        libc::SYS_madvise,
        libc::SYS_brk,
        libc::SYS_futex,
        libc::SYS_getrandom,
        libc::SYS_clock_gettime,
        libc::SYS_sched_yield,
        libc::SYS_rt_sigreturn,
        libc::SYS_rt_sigprocmask,
        libc::SYS_sigaltstack,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];
    let failed =
        |error: &dyn std::fmt::Display| format!("the loader's calls were not cut: {error}");
    let arch = TargetArch::try_from(std::env::consts::ARCH).map_err(|error| failed(&error))?;
    let mut kept: BTreeMap<i64, Vec<SeccompRule>> =
        KEPT.iter().map(|&call| (call, Vec::new())).collect();
    // A clone makes a thread of the loader and nothing else: one without
    // CLONE_THREAD would be a process of its own.
    let thread = libc::CLONE_THREAD as u64;
    let only_threads = SeccompCondition::new(
        0,
        SeccompCmpArgLen::Qword,
        SeccompCmpOp::MaskedEq(thread),
        thread,
    )
    .and_then(|condition| SeccompRule::new(vec![condition]))
    .map_err(|error| failed(&error))?;
    kept.insert(libc::SYS_clone, vec![only_threads]);
    // clone3 takes its flags in memory a filter cannot read: a filter of
    // its own, put on first, refuses it as a kernel without it does, for
    // the C library to start threads through clone instead, and the one
    // after leaves it to that.
    kept.insert(libc::SYS_clone3, Vec::new());
    let clone3 = SeccompFilter::new(
        BTreeMap::from([(libc::SYS_clone3, Vec::new())]),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::ENOSYS.cast_unsigned()),
        arch,
    )
    .map_err(|error| failed(&error))?;
    let clone3: BpfProgram = clone3.try_into().map_err(|error| failed(&error))?;
    let denied = SeccompAction::Errno(libc::EPERM.cast_unsigned());
    let filter = SeccompFilter::new(kept, denied, SeccompAction::Allow, arch)
        .map_err(|error| failed(&error))?;
    let program: BpfProgram = filter.try_into().map_err(|error| failed(&error))?;
    seccompiler::apply_filter(&clone3).map_err(|error| failed(&error))?;
    seccompiler::apply_filter(&program).map_err(|error| failed(&error))?;
    Ok(true)
}

#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
)))]
#[expect(clippy::unnecessary_wraps, reason = "as the filter is made elsewhere")]
fn cut_calls() -> Result<bool, String> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::{enter, shut_enough};

    const SHUT_OFF: &str = "MERIDIAN_PICTURE_LOADER_TEST_SHUT_OFF";

    #[test]
    fn a_loader_decodes_only_with_its_calls_cut_or_landlock_shutting_it_all() {
        assert!(shut_enough(true, false).is_ok());
        assert!(shut_enough(false, true).is_ok());
        assert!(shut_enough(false, false).is_err());
    }

    #[test]
    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "riscv64"
    ))]
    #[expect(unsafe_code, reason = "asking the kernel for processes it must refuse")]
    fn a_shut_off_loader_starts_threads_and_no_process() {
        if std::env::var_os(SHUT_OFF).is_none() {
            let status = std::process::Command::new(std::env::current_exe().expect("the test"))
                .args([
                    "--exact",
                    "sandbox::tests::a_shut_off_loader_starts_threads_and_no_process",
                ])
                .args(["--test-threads", "1", "--nocapture"])
                .env(SHUT_OFF, "1")
                .status()
                .expect("the test started again");
            assert!(status.success(), "{status}");
            return;
        }
        enter().expect("shut off");
        let four = std::thread::spawn(|| 2 + 2).join().expect("a thread");
        assert_eq!(four, 4);
        let refused = |made: libc::c_long| {
            if made == 0 {
                // SAFETY: a process that should not have been made ends at
                // once, touching nothing its parent shares.
                unsafe { libc::_exit(1) };
            }
            (made, std::io::Error::last_os_error().raw_os_error())
        };
        // SAFETY: refused, as below; a process made by mistake ends above.
        let forked = refused(unsafe { libc::fork() }.into());
        assert_eq!(forked, (-1, Some(libc::EPERM)));
        // SAFETY: a clone as fork makes it, which is refused.
        let cloned = refused(unsafe { libc::syscall(libc::SYS_clone, libc::SIGCHLD, 0, 0, 0, 0) });
        assert_eq!(cloned, (-1, Some(libc::EPERM)));
        // SAFETY: clone3 is refused before it reads its arguments.
        let cloned3 = refused(unsafe { libc::syscall(libc::SYS_clone3, 0, 0) });
        assert_eq!(cloned3, (-1, Some(libc::ENOSYS)));
    }
}
