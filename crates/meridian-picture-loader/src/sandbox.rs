//! What the loader gives up before it decodes.

use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    #[error("the loader's limits were not taken: {0}")]
    Limits(rustix::io::Errno),
    #[error("the loader could not be shut off: {0}")]
    NoNewPrivs(rustix::io::Errno),
    #[error("the loader could not be shut off: {0}")]
    Landlock(#[from] landlock::RulesetError),
    #[error("the loader's open files were not found: {0}")]
    OpenFiles(std::io::Error),
    #[error("the loader's calls were not cut: {0}")]
    Seccomp(String),
    #[error("the loader cannot be shut off here: no system call filter is made for {arch}")]
    Unsupported { arch: &'static str },
}

/// Seconds of processor time a picture may take, and bytes of memory the
/// loader may map: a picture made to spin a decoder or to grow without end
/// has the loader stopped.
const MAX_SECONDS: u64 = 20;
const MAX_MAPPED_CAP: u64 = 8 << 30;
const MIN_MAPPED: u64 = 512 << 20;
/// The most the loader writes back, and a page for the words before the
/// pixels: one picture of at most `MAX_DECODED`, or frames whose pixels
/// take at most `MAX_FRAMES`, each with a delay no longer than its
/// pixels. Writing to the memfd it is handed maps nothing, so a loader
/// taken over by a picture would fill it with all memory and swap hold.
const MAX_WRITTEN: u64 = crate::MAX_DECODED + 4096;

fn parse_mem_total(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|line| line.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

fn mapped_limit_for(mem_total_bytes: Option<u64>) -> u64 {
    mem_total_bytes.map_or(MAX_MAPPED_CAP, |ram| {
        (ram / 2).clamp(MIN_MAPPED, MAX_MAPPED_CAP)
    })
}

fn mapped_limit() -> u64 {
    let mem_total = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| parse_mem_total(&text));
    mapped_limit_for(mem_total)
}

fn clamped_limit(requested: u64, current: Rlimit) -> Rlimit {
    let bound = current
        .maximum
        .map_or(requested, |hard| requested.min(hard));
    Rlimit {
        current: Some(bound),
        maximum: Some(bound),
    }
}

pub fn limit() -> Result<(), SandboxError> {
    let max_mapped = mapped_limit();
    for (resource, most) in [
        (Resource::Cpu, MAX_SECONDS),
        (Resource::As, max_mapped),
        (Resource::Fsize, MAX_WRITTEN),
    ] {
        let bounded = clamped_limit(most, getrlimit(resource));
        setrlimit(resource, bounded).map_err(SandboxError::Limits)?;
    }
    Ok(())
}

/// Gives up every file, every connection and every system call decoding
/// needs none of. Landlock runs as defense in depth, while decoding
/// proceeds only when the system call filter is active.
pub fn enter() -> Result<(), SandboxError> {
    close_inherited()?;
    rustix::thread::set_no_new_privs(true).map_err(SandboxError::NoNewPrivs)?;
    shut_files()?;
    shut_enough(cut_calls()?)
}

fn shut_enough(calls_cut: bool) -> Result<(), SandboxError> {
    if calls_cut {
        Ok(())
    } else {
        Err(SandboxError::Unsupported {
            arch: std::env::consts::ARCH,
        })
    }
}

#[expect(unsafe_code, reason = "closing files by their numbers")]
fn close_inherited() -> Result<(), SandboxError> {
    // SAFETY: nothing in the loader uses a file above its standard ones
    // from here on; the fonts found are mapped, not read through files.
    let closed = unsafe { libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, 0) };
    if closed == 0 {
        return Ok(());
    }
    // Before Linux 5.9, each file open is found in /proc and closed.
    let open: Vec<libc::c_int> = std::fs::read_dir("/proc/self/fd")
        .map_err(SandboxError::OpenFiles)?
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

fn shut_files() -> Result<(), landlock::RulesetError> {
    use landlock::{
        ABI, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreatedAttr, Scope,
    };
    let _status = Ruleset::default()
        .handle_access(AccessFs::from_all(ABI::V6))?
        .handle_access(AccessNet::from_all(ABI::V6))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?
        .no_new_privs(true)
        .restrict_self()?;
    Ok(())
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "riscv64"
))]
fn cut_calls() -> Result<bool, SandboxError> {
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
    let failed = |error: &dyn std::fmt::Display| SandboxError::Seccomp(error.to_string());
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
fn cut_calls() -> Result<bool, SandboxError> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::{MAX_WRITTEN, enter, limit, shut_enough};

    const SHUT_OFF: &str = "MERIDIAN_PICTURE_LOADER_TEST_SHUT_OFF";
    const LIMITED: &str = "MERIDIAN_PICTURE_LOADER_TEST_LIMITED";

    #[test]
    fn a_loader_decodes_only_with_its_calls_cut() {
        assert!(shut_enough(true).is_ok());
        assert!(shut_enough(false).is_err());
    }

    #[test]
    fn clamped_limit_respects_existing_hard_limit() {
        use rustix::process::Rlimit;

        assert_eq!(
            super::clamped_limit(
                8 << 30,
                Rlimit {
                    current: Some(2 << 30),
                    maximum: Some(4 << 30),
                },
            ),
            Rlimit {
                current: Some(4 << 30),
                maximum: Some(4 << 30),
            }
        );
        assert_eq!(
            super::clamped_limit(
                20,
                Rlimit {
                    current: Some(60),
                    maximum: Some(120),
                },
            ),
            Rlimit {
                current: Some(20),
                maximum: Some(20),
            }
        );
        assert_eq!(
            super::clamped_limit(
                20,
                Rlimit {
                    current: None,
                    maximum: None,
                },
            ),
            Rlimit {
                current: Some(20),
                maximum: Some(20),
            }
        );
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

    #[test]
    #[expect(unsafe_code, reason = "writing past the loader's bound on a memfd")]
    fn a_limited_loader_writes_no_further_than_a_picture_takes() {
        if std::env::var_os(LIMITED).is_none() {
            let status = std::process::Command::new(std::env::current_exe().expect("the test"))
                .args([
                    "--exact",
                    "sandbox::tests::a_limited_loader_writes_no_further_than_a_picture_takes",
                ])
                .args(["--test-threads", "1", "--nocapture"])
                .env(LIMITED, "1")
                .status()
                .expect("the test started again");
            assert!(status.success(), "{status}");
            return;
        }
        // SAFETY: ignoring a signal touches no memory; the write past the
        // bound returns EPIPE instead of killing the process.
        unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
        limit().expect("limited");
        // SAFETY: the name is a C string; the descriptor is owned below.
        let fd = unsafe { libc::memfd_create(c"written".as_ptr(), libc::MFD_CLOEXEC) };
        assert!(fd >= 0, "{}", std::io::Error::last_os_error());
        let written = |at: u64| {
            let at = libc::off_t::try_from(at).expect("an offset");
            // SAFETY: one byte from a live buffer, to the memfd made above.
            let written = unsafe { libc::pwrite(fd, [1_u8].as_ptr().cast(), 1, at) };
            (written, std::io::Error::last_os_error().raw_os_error())
        };
        assert_eq!(written(MAX_WRITTEN - 1).0, 1);
        assert_eq!(written(MAX_WRITTEN), (-1, Some(libc::EFBIG)));
    }

    #[test]
    fn mapped_limit_scales_with_ram_and_caps_at_8_gib() {
        assert_eq!(
            super::parse_mem_total("MemTotal:       8388608 kB\nMemFree: 100 kB\n"),
            Some(8 << 30)
        );
        assert_eq!(super::mapped_limit_for(Some(256 << 20)), super::MIN_MAPPED);
        assert_eq!(super::mapped_limit_for(Some(4 << 30)), 2 << 30);
        assert_eq!(super::mapped_limit_for(Some(8 << 30)), 4 << 30);
        assert_eq!(
            super::mapped_limit_for(Some(32 << 30)),
            super::MAX_MAPPED_CAP
        );
        assert_eq!(super::mapped_limit_for(None), super::MAX_MAPPED_CAP);
    }
}
