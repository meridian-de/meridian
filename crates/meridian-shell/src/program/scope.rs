//! The systemd scope a program runs in, one for each time it starts: what
//! it starts stays in the scope, within an applet's limits, and is killed
//! with it.

use std::{cell::Cell, ffi::OsString, path::Path, sync::OnceLock};

/// Under the session's slice, so that its weight is set against the
/// shell's and the other parts' beside it. A `-` in a slice's name would
/// make another slice its parent.
pub const SLICE: &str = "session-meridian\\x2dapplets.slice";
/// What an applet's processes may use together: past the first they are
/// slowed while memory is taken back, past the second killed. Sized above
/// short-lived CLI applet peaks (~140 MiB) to avoid direct reclaim and zram
/// thrash while bounding runaway applets.
const LIMITS: [&str; 2] = ["MemoryHigh=256M", "MemoryMax=512M"];

thread_local! {
    static MADE: Cell<u64> = const { Cell::new(0) };
}

pub struct Scope {
    unit: String,
}

impl Scope {
    /// A scope to start a program in, while systemd runs for the user to
    /// make one; a program starts without one otherwise.
    pub fn new() -> Option<Self> {
        let manager = meridian_dirs::runtime_dir()?.join("systemd/private");
        if meridian_desktop::entry::find_program("systemd-run").is_none() || !manager.exists() {
            return None;
        }
        let made = MADE.replace(MADE.get() + 1);
        Some(Self {
            unit: format!("meridian-applet-{}-{made}.scope", std::process::id()),
        })
    }

    /// The command starting `program` in the scope, named after `instance`.
    /// systemd-run puts itself in the scope before it becomes the program,
    /// so nothing the program starts is left outside.
    pub fn command(&self, instance: &str, program: &Path) -> Vec<OsString> {
        command_for(&self.unit, instance, program)
    }
}

fn command_for(unit: &str, instance: &str, program: &Path) -> Vec<OsString> {
    let mut command: Vec<OsString> = ["systemd-run", "--user", "--scope", "--quiet", "--collect"]
        .map(OsString::from)
        .into();
    command.push(format!("--unit={unit}").into());
    command.push(format!("--description={instance}").into());
    command.push(format!("--slice={SLICE}").into());
    let bound = own_service().map(|service| format!("BindsTo={service}"));
    for property in LIMITS.map(str::to_owned).into_iter().chain(bound) {
        command.push("-p".into());
        command.push(property.into());
    }
    command.push("--".into());
    command.push(program.as_os_str().to_owned());
    command
}

impl Drop for Scope {
    fn drop(&mut self) {
        let unit = self.unit.clone();
        meridian_loop::spawn(async move {
            let killed = async {
                meridian_loop::bus::session()
                    .await?
                    .call_method(
                        Some("org.freedesktop.systemd1"),
                        "/org/freedesktop/systemd1",
                        Some("org.freedesktop.systemd1.Manager"),
                        "KillUnit",
                        &(unit.as_str(), "all", libc::SIGKILL),
                    )
                    .await
            };
            // Gone already when nothing was left in it.
            if let Err(error) = killed.await {
                tracing::debug!("{unit} not killed: {error}");
            }
        });
    }
}

/// The service the shell runs as: its applets are bound to it, so nothing
/// they started outlives a shell started again.
fn own_service() -> Option<&'static str> {
    static SERVICE: OnceLock<Option<String>> = OnceLock::new();
    SERVICE
        .get_or_init(|| {
            let cgroup = std::fs::read_to_string("/proc/self/cgroup").ok()?;
            service_of(&cgroup).map(str::to_owned)
        })
        .as_deref()
}

fn service_of(cgroup: &str) -> Option<&str> {
    cgroup
        .lines()
        .find_map(|line| line.strip_prefix("0::"))?
        .rsplit('/')
        .next()
        .filter(|unit| unit.ends_with(".service"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_service_is_the_last_part_of_the_cgroup() {
        let shell = "0::/user.slice/user-1000.slice/user@1000.service/session.slice/meridian-shell.service\n";
        assert_eq!(service_of(shell), Some("meridian-shell.service"));
        let terminal =
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/vte-spawn-1.scope\n";
        assert_eq!(service_of(terminal), None);
        assert_eq!(service_of("1:name=systemd:/user.slice/a.service\n"), None);
    }

    #[test]
    fn scope_command_sets_raised_memory_limits_and_applet_slice() {
        let args = command_for(
            "meridian-applet-1-0.scope",
            "weather",
            Path::new("/tmp/applet"),
        );
        let strings: Vec<String> = args
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(strings.contains(&"MemoryHigh=256M".to_owned()));
        assert!(strings.contains(&"MemoryMax=512M".to_owned()));
        assert!(strings.contains(&format!("--slice={SLICE}")));
    }
}
