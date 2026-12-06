//! Graphics memory kept for a cgroup over the dmem controller: what a
//! cgroup has in `dmem.low` of a GPU's memory is evicted to system memory
//! only once nothing unprotected is left there, and only as far as its
//! parents keep that much too.
//!
//! The controller has to be turned on in each cgroup down from the root
//! before its children have the files. Root turns it on down to each user's
//! slice, which gives their systemd the files; the session turns it on from
//! there down to app.slice, where each app has a unit of its own. Root must
//! not turn it on inside a user's systemd: that cgroup is made empty and
//! its process put in after, which the kernel refuses once the controller
//! is on for children, and the user's systemd fails to start.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// Where cgroups and processes are found: the system's own, or a made up
/// tree to try things on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    pub cgroups: PathBuf,
    pub processes: PathBuf,
}

impl Places {
    pub fn system() -> Self {
        Self {
            cgroups: "/sys/fs/cgroup".into(),
            processes: "/proc".into(),
        }
    }

    /// The GPU memory the controller keeps count of: a line of
    /// `dmem.capacity` for each device's region, as `DRIVER/DEVICE/REGION
    /// BYTES`. The kernel leaves the name to the driver: amdgpu and xe give
    /// `drm/…`, NVIDIA's open modules `nvidia/…/vidmem`. Some drivers list
    /// regions of none.
    pub fn regions(&self) -> Vec<Region> {
        let capacity = fs::read_to_string(self.cgroups.join("dmem.capacity")).unwrap_or_default();
        capacity
            .lines()
            .filter_map(|line| {
                let (name, bytes) = line.split_once(' ')?;
                let bytes = bytes.trim().parse().ok()?;
                let of_a_device = name.split('/').map(str::is_empty).eq([false; 3]);
                (of_a_device && bytes > 0).then(|| Region {
                    name: name.to_owned(),
                    bytes,
                })
            })
            .collect()
    }

    /// The cgroup of a user's systemd, which it hands its units' cgroups.
    pub fn user_manager(&self, uid: u32) -> PathBuf {
        self.cgroups
            .join("user.slice")
            .join(format!("user-{uid}.slice"))
            .join(format!("user@{uid}.service"))
    }

    /// Whether graphics memory can be kept for a user's apps: the kernel
    /// counts some, and root turned the controller on down to the user's
    /// systemd, which is to turn it on for its units.
    pub fn available(&self, uid: u32) -> bool {
        !self.regions().is_empty() && self.user_manager(uid).join("dmem.low").exists()
    }

    /// Whether a user's systemd can weigh CPU time between their units: the
    /// cpu controller is handed to it, as systemd hands it by default.
    pub fn weighs_cpu(&self, uid: u32) -> bool {
        fs::read_to_string(self.user_manager(uid).join("cgroup.controllers"))
            .is_ok_and(|controllers| controllers.split_whitespace().any(|name| name == "cpu"))
    }

    /// The cgroup a process is in, from the root of the tree.
    pub fn cgroup_of(&self, pid: u32) -> Option<String> {
        let listed =
            fs::read_to_string(self.processes.join(pid.to_string()).join("cgroup")).ok()?;
        listed
            .lines()
            .find_map(|line| line.strip_prefix("0::"))
            .map(str::to_owned)
    }

    /// The unit of a user's app a process runs in, when it has one under
    /// app.slice: a scope or service of its own, or a slice around those.
    pub fn app_unit(&self, uid: u32, pid: u32) -> Option<String> {
        let relative = self.app_cgroup(uid, pid)?;
        relative
            .components()
            .next()
            .and_then(|first| first.as_os_str().to_str())
            .map(str::to_owned)
    }

    /// Relative path under `app.slice` for `pid`'s actual cgroup, preserving
    /// nested sub-cgroups such as Flatpak's `app` leaf or D-Bus sub-slices.
    pub fn app_cgroup(&self, uid: u32, pid: u32) -> Option<PathBuf> {
        let cgroup = self.cgroup_of(pid)?;
        let apps = format!("/user.slice/user-{uid}.slice/user@{uid}.service/app.slice/");
        let tail = cgroup.strip_prefix(&apps)?.trim_end_matches('/');
        if tail.is_empty() {
            return None;
        }
        let mut relative = PathBuf::new();
        for segment in tail.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                return None;
            }
            relative.push(segment);
        }
        Some(relative)
    }
}

/// Memory reclaim floor per protected session holder (`session-N.scope` or
/// `session.slice`): one sixteenth of system RAM, capped at 256 MiB.
pub fn memory_low_for_holder(total_ram_bytes: u64) -> u64 {
    (total_ram_bytes / 16).min(256 << 20)
}

/// Installed physical RAM in bytes from `/proc/meminfo`, or `0` if unreadable.
pub fn total_ram_bytes() -> u64 {
    let Ok(meminfo) = fs::read_to_string("/proc/meminfo") else {
        return 0;
    };
    parse_memtotal_bytes(&meminfo)
}

fn parse_memtotal_bytes(meminfo: &str) -> u64 {
    meminfo
        .lines()
        .find_map(|line| {
            let rest = line.strip_prefix("MemTotal:")?.trim();
            let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
            Some(kib.saturating_mul(1024))
        })
        .unwrap_or(0)
}

/// Whether `scope` under `user-{uid}.slice` is a Meridian graphical session,
/// excluding SSH logins and plain TTY shells.
pub fn is_meridian_session(
    places: &Places,
    uid: u32,
    scope: &str,
    session_type: &str,
    desktop: &str,
) -> bool {
    if session_type == "wayland" && desktop.eq_ignore_ascii_case("meridian") {
        return true;
    }
    if session_type != "tty" {
        return false;
    }
    let procs_path = places
        .cgroups
        .join("user.slice")
        .join(format!("user-{uid}.slice"))
        .join(scope)
        .join("cgroup.procs");
    let Ok(procs) = fs::read_to_string(procs_path) else {
        return false;
    };
    procs.lines().any(|line| {
        let Ok(pid) = line.trim().parse::<u32>() else {
            return false;
        };
        is_meridian_compositor_pid(places, pid)
    })
}

fn is_meridian_compositor_pid(places: &Places, pid: u32) -> bool {
    let dir = places.processes.join(pid.to_string());
    let Ok(comm) = fs::read_to_string(dir.join("comm")) else {
        return false;
    };
    let comm = comm.trim();
    if comm == "meridian-compos" {
        return true;
    }
    if comm != "meridian" {
        return false;
    }
    let Ok(cmdline) = fs::read(dir.join("cmdline")) else {
        return false;
    };
    cmdline
        .split(|&byte| byte == 0)
        .any(|arg| arg == b"--session")
}

/// The least CPU utilization, in percent, the focused app's cgroup is
/// given (`cpu.uclamp.min`): enough on a CPU with small cores, or one whose
/// clock follows how busy it is, for a frame's work to be done at a
/// mid clock, without the clock and the big cores every busy task would
/// get with more.
pub const FOCUSED_UCLAMP_MIN: u32 = 50;

/// The extended attribute on a cgroup whose clamp Meridian lifted, keeping
/// the clamp to give it back: a service that sets clamps for the whole
/// session sets this one in its place, and the clamp itself only higher.
pub const CLAMP_BEFORE: &str = "user.meridian.uclamp-min";

/// The extended attribute saving a cgroup's prior `MemoryLow` value across
/// service restarts and session exits.
pub const MEMORY_LOW_BEFORE: &str = "user.meridian.memory-low";

/// Lifts the clamp of each user's slices, and of their systemd, to at least
/// [`FOCUSED_UCLAMP_MIN`]: a cgroup's clamp is capped by its parents', which
/// the kernel starts at 0, and the session lifts the focused app's and
/// app.slice's from there. Only a cgroup whose children have the cpu
/// controller is lifted; theirs would otherwise run at its clamp. A higher
/// clamp stays, marked with [`CLAMP_BEFORE`] all the same, so that it is
/// not lowered under the focused app's. Answers whether there is a clamp to
/// lift.
pub fn lift_users_clamps(places: &Places) -> bool {
    let users = places.cgroups.join("user.slice");
    if !users.join("cpu.uclamp.min").exists() {
        return false;
    }
    let mut cgroups = vec![users.clone()];
    for slice in children(&users, "user-", ".slice") {
        cgroups.extend(children(&slice, "user@", ".service"));
        cgroups.push(slice);
    }
    for cgroup in &cgroups {
        if let Err(error) = lift_clamp(cgroup)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!("the clamp of {} not lifted: {error}", cgroup.display());
        }
    }
    true
}

fn lift_clamp(cgroup: &Path) -> io::Result<()> {
    let below = fs::read_to_string(cgroup.join("cgroup.subtree_control"))?;
    if !below.split_whitespace().any(|name| name == "cpu") {
        return Ok(());
    }
    let file = cgroup.join("cpu.uclamp.min");
    let read = fs::read_to_string(&file)?;
    let clamp = match read.trim() {
        "max" => 100.0,
        clamp => clamp.parse().unwrap_or(0.0),
    };
    match rustix::fs::setxattr(
        cgroup,
        CLAMP_BEFORE,
        read.trim().as_bytes(),
        rustix::fs::XattrFlags::CREATE,
    ) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(error.into()),
    }
    if clamp < f64::from(FOCUSED_UCLAMP_MIN) {
        write(&file, &FOCUSED_UCLAMP_MIN.to_string())?;
    }
    Ok(())
}

/// A GPU's memory, as the controller names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Region {
    pub name: String,
    pub bytes: u64,
}

/// Turns the controller on for the cgroups under `cgroup`.
///
/// # Errors
/// When the controller is not on in `cgroup` itself, or the file is not
/// ours to write.
pub fn turn_on_below(cgroup: &Path) -> io::Result<()> {
    let file = cgroup.join("cgroup.subtree_control");
    if fs::read_to_string(&file).is_ok_and(|enabled| {
        enabled
            .split_whitespace()
            .any(|name| name == "dmem" || name == "+dmem")
    }) {
        return Ok(());
    }
    write(&file, "+dmem")
}

/// Keeps `share` of each region for `cgroup`, 0 keeping nothing.
///
/// # Errors
/// When `cgroup` has no such file, as it has not while the controller is
/// off in its parent, or it is not ours to write.
pub fn keep(cgroup: &Path, regions: &[Region], share: f64) -> io::Result<()> {
    let file = cgroup.join("dmem.low");
    for region in regions {
        let bytes = (region.bytes as f64 * share.clamp(0.0, 1.0)) as u64;
        write(&file, &format!("{} {bytes}", region.name))?;
    }
    Ok(())
}

/// What a login session holds outright of a region: a tenth of it, up to
/// 512 MiB. The compositor runs there, and every frame shown goes through
/// it, a game's too; what it uses is far less, and only what is used is
/// held.
pub fn held_for_session(region: &Region) -> u64 {
    (region.bytes / 10).min(512 << 20)
}

/// Root's part, for every user there is: the controller on down to each
/// user's slice, never inside their systemd, and all of each region kept for their slice, their
/// systemd and their login sessions, next to the system's services. Each
/// login session holds [`held_for_session`] outright, and so does each
/// user's systemd, for the session's parts it runs in session.slice, as far
/// as their parents hold that much for all of theirs. Answers with the
/// users' slices, to follow for systemds and sessions to come.
///
/// # Errors
/// When the controller cannot be turned on for the users.
pub fn set_up_users(places: &Places, regions: &[Region]) -> io::Result<Vec<PathBuf>> {
    let users = places.cgroups.join("user.slice");
    turn_on_below(&places.cgroups)?;
    turn_on_below(&users)?;
    keep(&users, regions, 1.0)?;
    let mut slices = Vec::new();
    let mut all_holders = 0;
    for slice in children(&users, "user-", ".slice") {
        let (Ok(()), Ok(())) = (turn_on_below(&slice), keep(&slice, regions, 1.0)) else {
            continue;
        };
        let holders: Vec<PathBuf> = children(&slice, "user@", ".service")
            .into_iter()
            .chain(children(&slice, "session-", ".scope"))
            .collect();
        for holder in &holders {
            // Gone meanwhile, when the user logs out.
            let _ = keep(holder, regions, 1.0).and_then(|()| hold(holder, regions, 1));
        }
        let _ = hold(&slice, regions, holders.len());
        all_holders += holders.len();
        slices.push(slice);
    }
    hold(&users, regions, all_holders)?;
    Ok(slices)
}

/// Holds outright, in `dmem.min`, what `holders` login sessions hold.
///
/// # Errors
/// When `cgroup` has no such file, as it has not while the controller is
/// off in its parent, or it is not ours to write.
pub fn hold(cgroup: &Path, regions: &[Region], holders: usize) -> io::Result<()> {
    let file = cgroup.join("dmem.min");
    for region in regions {
        let bytes = held_for_session(region).saturating_mul(holders as u64);
        write(&file, &format!("{} {bytes}", region.name))?;
    }
    Ok(())
}

/// The cgroups under `parent` named `prefix`…`suffix`.
pub fn children(parent: &Path, prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_dir()
        })
        .map(|entry| entry.path())
        .collect()
}

fn write(file: &Path, line: &str) -> io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(file)?
        .write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> (tempfile::TempDir, Places) {
        let directory = tempfile::tempdir().unwrap();
        let places = Places {
            cgroups: directory.path().join("cgroup"),
            processes: directory.path().join("proc"),
        };
        fs::create_dir_all(&places.cgroups).unwrap();
        (directory, places)
    }

    #[test]
    fn only_regions_of_a_device_with_memory_count() {
        let (_directory, places) = tree();
        fs::write(
            places.cgroups.join("dmem.capacity"),
            "drm/0000:03:00.0/vram0 8589934592\ndrm/0000:03:00.0/stolen 0\nttm/system 100\n\
             drm/0000:03:00.0 100\nsystem 100\nnvidia/00000000:01:00.0/vidmem 12884901888\n",
        )
        .unwrap();
        assert_eq!(
            places.regions(),
            [
                Region {
                    name: "drm/0000:03:00.0/vram0".to_owned(),
                    bytes: 8_589_934_592
                },
                Region {
                    name: "nvidia/00000000:01:00.0/vidmem".to_owned(),
                    bytes: 12_884_901_888
                }
            ]
        );
    }

    #[test]
    fn apps_have_memory_kept_only_once_root_turned_the_controller_on_for_them() {
        let (_directory, places) = tree();
        fs::write(
            places.cgroups.join("dmem.capacity"),
            "drm/card/vram0 1024\n",
        )
        .unwrap();
        let manager = places.user_manager(1000);
        fs::create_dir_all(&manager).unwrap();
        assert!(!places.available(1000));
        fs::write(manager.join("dmem.low"), "").unwrap();
        assert!(places.available(1000));
        assert!(!places.available(1001));
    }

    #[test]
    fn a_share_of_each_region_is_kept() {
        let (_directory, places) = tree();
        fs::write(places.cgroups.join("dmem.low"), "").unwrap();
        let regions = [Region {
            name: "drm/card/vram0".to_owned(),
            bytes: 1000,
        }];
        keep(&places.cgroups, &regions, 0.9).unwrap();
        assert_eq!(
            fs::read_to_string(places.cgroups.join("dmem.low")).unwrap(),
            "drm/card/vram0 900"
        );
    }

    #[test]
    fn root_turns_the_controller_on_down_to_each_users_slice_and_not_inside_it() {
        let (_directory, places) = tree();
        let manager = places.user_manager(1000);
        let session = manager.with_file_name("session-3.scope");
        let files = ["cgroup.subtree_control", "dmem.low", "dmem.min"];
        for cgroup in [
            places.cgroups.clone(),
            places.cgroups.join("user.slice"),
            manager.parent().unwrap().to_owned(),
            manager.clone(),
            session.clone(),
        ] {
            fs::create_dir_all(&cgroup).unwrap();
            for file in files {
                fs::write(cgroup.join(file), "").unwrap();
            }
        }
        let regions = [Region {
            name: "drm/card/vram0".to_owned(),
            bytes: 1000,
        }];
        let slices = set_up_users(&places, &regions).unwrap();
        assert_eq!(slices, [manager.parent().unwrap()]);
        let read = |cgroup: &Path, file: &str| fs::read_to_string(cgroup.join(file)).unwrap();
        for cgroup in [
            &places.cgroups,
            &places.cgroups.join("user.slice"),
            manager.parent().unwrap(),
        ] {
            assert_eq!(
                read(cgroup, "cgroup.subtree_control"),
                "+dmem",
                "{cgroup:?}"
            );
        }
        // The user's systemd is put in its cgroup after the cgroup is made,
        // which the kernel refuses once the controller is on below it.
        assert_eq!(read(&manager, "cgroup.subtree_control"), "");
        for cgroup in [&places.cgroups.join("user.slice"), &manager, &session] {
            assert_eq!(
                read(cgroup, "dmem.low"),
                "drm/card/vram0 1000",
                "{cgroup:?}"
            );
        }
        assert_eq!(read(&session, "cgroup.subtree_control"), "");
        // Held outright: the session and the user's systemd, and their
        // parents for both.
        for cgroup in [&session, &manager] {
            assert_eq!(read(cgroup, "dmem.min"), "drm/card/vram0 100", "{cgroup:?}");
        }
        for cgroup in [
            manager.parent().unwrap(),
            &places.cgroups.join("user.slice"),
        ] {
            assert_eq!(read(cgroup, "dmem.min"), "drm/card/vram0 200", "{cgroup:?}");
        }
    }

    #[test]
    fn users_clamps_are_lifted_where_their_children_have_the_cpu_controller() {
        let (_directory, places) = tree();
        let users = places.cgroups.join("user.slice");
        assert!(!lift_users_clamps(&places), "lifted without clamps");
        let lifted = places.user_manager(1000);
        let slice = lifted.parent().unwrap().to_owned();
        let higher = places.user_manager(1001);
        let higher_slice = higher.parent().unwrap().to_owned();
        let other = places.user_manager(1002);
        let other_slice = other.parent().unwrap().to_owned();
        for (cgroup, below, clamp) in [
            (&users, "cpu memory", "0.00"),
            (&slice, "cpu memory", "25.00"),
            (&lifted, "cpu memory pids", "0.00"),
            (&higher_slice, "cpu", "max"),
            (&higher, "cpu", "85.00"),
            (&other_slice, "cpu", "0.00"),
            // Its units would all run at its clamp.
            (&other, "memory pids", "0.00"),
        ] {
            fs::create_dir_all(cgroup).unwrap();
            fs::write(cgroup.join("cgroup.subtree_control"), below).unwrap();
            fs::write(cgroup.join("cpu.uclamp.min"), clamp).unwrap();
        }
        assert!(lift_users_clamps(&places));
        let clamp = |cgroup: &Path| fs::read_to_string(cgroup.join("cpu.uclamp.min")).unwrap();
        for cgroup in [&users, &slice, &lifted, &other_slice] {
            assert_eq!(clamp(cgroup), "50", "{cgroup:?}");
        }
        assert_eq!(clamp(&higher_slice), "max");
        assert_eq!(clamp(&higher), "85.00");
        assert_eq!(clamp(&other), "0.00");
        let mark = |cgroup: &Path| {
            let mut before = [0; 16];
            let length = rustix::fs::getxattr(cgroup, CLAMP_BEFORE, &mut before[..]).ok()?;
            Some(String::from_utf8_lossy(&before[..length]).into_owned())
        };
        assert_eq!(mark(&slice).as_deref(), Some("25.00"));
        assert_eq!(mark(&higher).as_deref(), Some("85.00"));
        assert_eq!(mark(&other), None);
    }

    #[test]
    fn a_session_holds_a_tenth_of_a_region_up_to_512_mib() {
        let region = |bytes| Region {
            name: "drm/card/vram0".to_owned(),
            bytes,
        };
        assert_eq!(held_for_session(&region(4 << 30)), 429_496_729);
        assert_eq!(held_for_session(&region(16 << 30)), 512 << 20);
    }

    #[test]
    fn a_process_is_found_in_its_cgroup() {
        let (_directory, places) = tree();
        fs::create_dir_all(places.processes.join("42")).unwrap();
        fs::write(
            places.processes.join("42/cgroup"),
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-x.scope\n",
        )
        .unwrap();
        assert_eq!(
            places.cgroup_of(42).as_deref(),
            Some("/user.slice/user-1000.slice/user@1000.service/app.slice/app-x.scope")
        );
        assert_eq!(places.cgroup_of(43), None);
        assert_eq!(places.app_unit(1000, 42).as_deref(), Some("app-x.scope"));
        assert_eq!(
            places.app_cgroup(1000, 42),
            Some(PathBuf::from("app-x.scope"))
        );
        assert_eq!(places.app_unit(1001, 42), None);
    }

    #[test]
    fn nested_flatpak_and_dbus_cgroups_preserve_leaf_path() {
        let (_directory, places) = tree();
        fs::create_dir_all(places.processes.join("77")).unwrap();
        fs::write(
            places.processes.join("77/cgroup"),
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-flatpak-org.foo-77.scope/app\n",
        )
        .unwrap();
        assert_eq!(
            places.app_unit(1000, 77).as_deref(),
            Some("app-flatpak-org.foo-77.scope")
        );
        assert_eq!(
            places.app_cgroup(1000, 77),
            Some(PathBuf::from("app-flatpak-org.foo-77.scope/app"))
        );
    }

    #[test]
    fn memory_low_scales_with_ram_and_caps_at_256_mib() {
        assert_eq!(memory_low_for_holder(2 << 30), 128 << 20);
        assert_eq!(memory_low_for_holder(8 << 30), 256 << 20);
        assert_eq!(memory_low_for_holder(32 << 30), 256 << 20);
        assert_eq!(
            parse_memtotal_bytes("MemTotal:       16384000 kB\n"),
            16_384_000 * 1024
        );
    }

    #[test]
    fn meridian_session_detection_excludes_ssh_and_plain_tty() {
        let (_directory, places) = tree();
        assert!(is_meridian_session(
            &places,
            1000,
            "session-2.scope",
            "wayland",
            "meridian"
        ));
        assert!(!is_meridian_session(
            &places,
            1000,
            "session-3.scope",
            "wayland",
            "other"
        ));
        assert!(!is_meridian_session(
            &places,
            1000,
            "session-4.scope",
            "unspecified",
            ""
        ));

        let tty_scope = places
            .cgroups
            .join("user.slice/user-1000.slice/session-5.scope");
        fs::create_dir_all(&tty_scope).unwrap();
        fs::write(tty_scope.join("cgroup.procs"), "500\n").unwrap();
        fs::create_dir_all(places.processes.join("500")).unwrap();
        fs::write(places.processes.join("500/comm"), "bash\n").unwrap();
        assert!(!is_meridian_session(
            &places,
            1000,
            "session-5.scope",
            "tty",
            ""
        ));

        fs::write(places.processes.join("500/comm"), "meridian-compos\n").unwrap();
        assert!(is_meridian_session(
            &places,
            1000,
            "session-5.scope",
            "tty",
            ""
        ));

        fs::write(places.processes.join("500/comm"), "meridian\n").unwrap();
        fs::write(places.processes.join("500/cmdline"), b"meridian\0window\0").unwrap();
        assert!(!is_meridian_session(
            &places,
            1000,
            "session-5.scope",
            "tty",
            ""
        ));
        fs::write(
            places.processes.join("500/cmdline"),
            b"meridian\0--session\0",
        )
        .unwrap();
        assert!(is_meridian_session(
            &places,
            1000,
            "session-5.scope",
            "tty",
            ""
        ));
    }

    #[test]
    fn cpu_is_weighed_where_the_users_systemd_has_the_controller() {
        let (_directory, places) = tree();
        let manager = places.user_manager(1000);
        fs::create_dir_all(&manager).unwrap();
        assert!(!places.weighs_cpu(1000));
        fs::write(
            manager.join("cgroup.controllers"),
            "cpuset io memory pids\n",
        )
        .unwrap();
        assert!(!places.weighs_cpu(1000));
        fs::write(manager.join("cgroup.controllers"), "cpu io memory pids\n").unwrap();
        assert!(places.weighs_cpu(1000));
    }

    #[test]
    fn turn_on_below_skips_write_when_dmem_is_already_enabled() {
        let (_directory, places) = tree();
        let control = places.cgroups.join("cgroup.subtree_control");
        fs::write(&control, "cpu memory dmem\n").unwrap();
        turn_on_below(&places.cgroups).unwrap();
        assert_eq!(fs::read_to_string(&control).unwrap(), "cpu memory dmem\n");

        fs::write(&control, "cpu memory\n").unwrap();
        turn_on_below(&places.cgroups).unwrap();
        assert_eq!(fs::read_to_string(&control).unwrap(), "+dmem");
    }
}
