//! Runtime systemd memory and OOM protection for active Meridian graphical
//! sessions, excluding SSH and plain TTY logins.

use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use meridian_dmem::{
    MEMORY_LOW_BEFORE, Places, children, is_meridian_session, memory_low_for_holder,
    total_ram_bytes,
};
use rustix::fs::XattrFlags;
use tracing::{debug, warn};
use zbus::{
    blocking::Connection,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const SYSTEMD_SLICE: &str = "org.freedesktop.systemd1.Slice";
const SYSTEMD_SERVICE: &str = "org.freedesktop.systemd1.Service";
const SYSTEMD_SCOPE: &str = "org.freedesktop.systemd1.Scope";
const LOGIN1: &str = "org.freedesktop.login1";
const LOGIN1_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER: &str = "org.freedesktop.login1.Manager";
const LOGIN1_SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const NO_SUCH_UNIT: &str = "org.freedesktop.systemd1.NoSuchUnit";

#[derive(Default)]
struct HolderFloor {
    saved: Option<u64>,
    applied: Option<u64>,
}

impl HolderFloor {
    fn apply(&mut self, bus: &Connection, cgroup: &Path, unit: &str, interface: &str, wanted: u64) {
        if wanted == 0 {
            return;
        }
        if self.saved.is_none() {
            let prior = read_saved_low(cgroup).or_else(|| {
                let current = unit_property::<u64>(bus, unit, interface, "MemoryLow")?;
                if current >= wanted {
                    return None;
                }
                write_saved_low(cgroup, current);
                Some(current)
            });
            let Some(prior) = prior else {
                return;
            };
            self.saved = Some(prior);
        }
        let Some(floor) = self.saved else {
            return;
        };
        let desired = wanted.max(floor);
        if self.applied != Some(desired) && set_memory_low(bus, unit, desired) {
            self.applied = Some(desired);
        }
    }

    fn restore(&mut self, bus: &Connection, cgroup: &Path, unit: &str) {
        let prior = self.saved.take().or_else(|| read_saved_low(cgroup));
        self.applied = None;
        if let Some(bytes) = prior {
            let _ = set_memory_low(bus, unit, bytes);
            let _ = rustix::fs::removexattr(cgroup, MEMORY_LOW_BEFORE);
        }
    }
}

struct SavedScope {
    memory_low: Option<u64>,
    oom_preference: Option<String>,
}

#[derive(Default)]
struct SavedUser {
    slice: HolderFloor,
    manager: HolderFloor,
}

pub struct SessionProtector {
    bus: Connection,
    holder_memory_low: u64,
    user_slice: HolderFloor,
    users: HashMap<u32, SavedUser>,
    scopes: HashMap<String, SavedScope>,
}

impl SessionProtector {
    pub fn connect() -> Option<Self> {
        let bus = Connection::system()
            .inspect_err(|error| warn!("no system bus for session protection: {error}"))
            .ok()?;
        Some(Self::with_bus(
            bus,
            memory_low_for_holder(total_ram_bytes()),
        ))
    }

    pub(crate) fn with_bus(bus: Connection, holder_memory_low: u64) -> Self {
        Self {
            bus,
            holder_memory_low,
            user_slice: HolderFloor::default(),
            users: HashMap::new(),
            scopes: HashMap::new(),
        }
    }

    /// Reconciles active Meridian graphical sessions with runtime systemd
    /// `MemoryLow` and `ManagedOOMPreference=avoid`, preserving higher values
    /// and restoring prior settings once a session ends.
    pub fn sync(&mut self, places: &Places) {
        let Some(active) = active_meridian_sessions(&self.bus, places) else {
            return;
        };
        let mut by_user: HashMap<u32, Vec<String>> = HashMap::new();
        let mut active_scopes = HashSet::new();
        for (uid, scope) in active {
            active_scopes.insert(scope.clone());
            by_user.entry(uid).or_default().push(scope);
        }

        self.restore_gone_scopes(&active_scopes);
        self.restore_gone_users(places, &by_user);
        let users_dir = places.cgroups.join("user.slice");
        self.restore_orphan_users(&users_dir, &by_user);

        if by_user.is_empty() {
            self.user_slice.restore(&self.bus, &users_dir, "user.slice");
            return;
        }

        let mut total_holders: u64 = 0;
        for (&uid, scopes) in &by_user {
            let user_holders = (scopes.len() as u64).saturating_add(1);
            total_holders = total_holders.saturating_add(user_holders);
            self.protect_user(places, uid, user_holders);
            for scope in scopes {
                self.protect_scope(scope);
            }
        }
        let wanted = self.holder_memory_low.saturating_mul(total_holders);
        self.user_slice
            .apply(&self.bus, &users_dir, "user.slice", SYSTEMD_SLICE, wanted);
    }

    fn protect_user(&mut self, places: &Places, uid: u32, holders: u64) {
        let unit_low = self.holder_memory_low;
        if unit_low == 0 {
            return;
        }
        let slice_name = format!("user-{uid}.slice");
        let manager_name = format!("user@{uid}.service");
        let slice_dir = places.cgroups.join("user.slice").join(&slice_name);
        let manager_dir = slice_dir.join(&manager_name);
        let saved = self.users.entry(uid).or_default();
        saved.slice.apply(
            &self.bus,
            &slice_dir,
            &slice_name,
            SYSTEMD_SLICE,
            unit_low.saturating_mul(holders),
        );
        saved.manager.apply(
            &self.bus,
            &manager_dir,
            &manager_name,
            SYSTEMD_SERVICE,
            unit_low,
        );
    }

    fn protect_scope(&mut self, scope: &str) {
        if self.scopes.contains_key(scope) {
            return;
        }
        let Some(current_low) = unit_property::<u64>(&self.bus, scope, SYSTEMD_SCOPE, "MemoryLow")
        else {
            return;
        };
        let Some(current_oom) =
            unit_property::<String>(&self.bus, scope, SYSTEMD_SCOPE, "ManagedOOMPreference")
        else {
            return;
        };
        let saved_low = (self.holder_memory_low > 0 && current_low < self.holder_memory_low)
            .then_some(current_low);
        let saved_oom = (current_oom == "none").then_some(current_oom);

        let mut props: Vec<(&str, Value<'_>)> = Vec::new();
        if saved_low.is_some() {
            props.push(("MemoryLow", Value::from(self.holder_memory_low)));
        }
        if saved_oom.is_some() {
            props.push(("ManagedOOMPreference", Value::from("avoid")));
        }
        if !props.is_empty() && !set_properties(&self.bus, scope, props) {
            return;
        }
        self.scopes.insert(
            scope.to_owned(),
            SavedScope {
                memory_low: saved_low,
                oom_preference: saved_oom,
            },
        );
    }

    fn restore_gone_scopes(&mut self, active: &HashSet<String>) {
        let gone: Vec<String> = self
            .scopes
            .keys()
            .filter(|scope| !active.contains(*scope))
            .cloned()
            .collect();
        for scope in gone {
            let Some(saved) = self.scopes.remove(&scope) else {
                continue;
            };
            let mut props: Vec<(&str, Value<'_>)> = Vec::new();
            if let Some(low) = saved.memory_low {
                props.push(("MemoryLow", Value::from(low)));
            }
            if let Some(pref) = saved.oom_preference {
                props.push(("ManagedOOMPreference", Value::from(pref)));
            }
            if !props.is_empty() {
                let _ = set_properties(&self.bus, &scope, props);
            }
        }
    }

    fn restore_gone_users(&mut self, places: &Places, active: &HashMap<u32, Vec<String>>) {
        let gone: Vec<u32> = self
            .users
            .keys()
            .filter(|uid| !active.contains_key(*uid))
            .copied()
            .collect();
        for uid in gone {
            let Some(mut saved) = self.users.remove(&uid) else {
                continue;
            };
            let slice_name = format!("user-{uid}.slice");
            let manager_name = format!("user@{uid}.service");
            let slice_dir = places.cgroups.join("user.slice").join(&slice_name);
            saved
                .manager
                .restore(&self.bus, &slice_dir.join(&manager_name), &manager_name);
            saved.slice.restore(&self.bus, &slice_dir, &slice_name);
        }
    }

    fn restore_orphan_users(&self, users_dir: &Path, active: &HashMap<u32, Vec<String>>) {
        for slice_dir in children(users_dir, "user-", ".slice") {
            let Some(slice_name) = slice_dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(uid) = slice_name
                .strip_prefix("user-")
                .and_then(|rest| rest.strip_suffix(".slice"))
                .and_then(|text| text.parse::<u32>().ok())
            else {
                continue;
            };
            if active.contains_key(&uid) || self.users.contains_key(&uid) {
                continue;
            }
            let manager_name = format!("user@{uid}.service");
            HolderFloor::default().restore(
                &self.bus,
                &slice_dir.join(&manager_name),
                &manager_name,
            );
            HolderFloor::default().restore(&self.bus, &slice_dir, slice_name);
        }
    }
}

fn read_saved_low(cgroup: &Path) -> Option<u64> {
    let mut buffer = [0; 24];
    let length = rustix::fs::getxattr(cgroup, MEMORY_LOW_BEFORE, &mut buffer[..]).ok()?;
    std::str::from_utf8(&buffer[..length]).ok()?.parse().ok()
}

fn write_saved_low(cgroup: &Path, bytes: u64) {
    if let Err(error) = rustix::fs::setxattr(
        cgroup,
        MEMORY_LOW_BEFORE,
        bytes.to_string().as_bytes(),
        XattrFlags::CREATE,
    ) && error != rustix::io::Errno::EXIST
    {
        debug!(
            "could not stash {MEMORY_LOW_BEFORE} on {}: {error}",
            cgroup.display()
        );
    }
}

type SessionEntry = (String, u32, String, String, OwnedObjectPath);

fn active_meridian_sessions(bus: &Connection, places: &Places) -> Option<Vec<(u32, String)>> {
    let reply = match bus.call_method(
        Some(LOGIN1),
        LOGIN1_PATH,
        Some(LOGIN1_MANAGER),
        "ListSessions",
        &(),
    ) {
        Ok(reply) => reply,
        Err(error) => {
            warn!("could not list login sessions: {error}");
            return None;
        }
    };
    let sessions = match reply.body().deserialize::<Vec<SessionEntry>>() {
        Ok(sessions) => sessions,
        Err(error) => {
            warn!("could not decode login sessions: {error}");
            return None;
        }
    };
    let mut found = Vec::new();
    for (_, uid, _, _, path) in sessions {
        let Some(scope) = session_string(bus, &path, "Scope") else {
            continue;
        };
        let Some(session_type) = session_string(bus, &path, "Type") else {
            continue;
        };
        let desktop = session_string(bus, &path, "Desktop").unwrap_or_default();
        if !scope.is_empty() && is_meridian_session(places, uid, &scope, &session_type, &desktop) {
            found.push((uid, scope));
        }
    }
    Some(found)
}

fn session_string(bus: &Connection, path: &OwnedObjectPath, property: &str) -> Option<String> {
    let value: OwnedValue = bus
        .call_method(
            Some(LOGIN1),
            path.as_str(),
            Some(PROPERTIES),
            "Get",
            &(LOGIN1_SESSION, property),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    String::try_from(value).ok()
}

fn unit_object_path(bus: &Connection, unit: &str) -> Option<OwnedObjectPath> {
    bus.call_method(
        Some(SYSTEMD),
        SYSTEMD_PATH,
        Some(SYSTEMD_MANAGER),
        "GetUnit",
        &(unit,),
    )
    .ok()?
    .body()
    .deserialize()
    .ok()
}

fn unit_property<T: TryFrom<OwnedValue>>(
    bus: &Connection,
    unit: &str,
    interface: &str,
    property: &str,
) -> Option<T> {
    let path = unit_object_path(bus, unit)?;
    let value: OwnedValue = bus
        .call_method(
            Some(SYSTEMD),
            path.as_str(),
            Some(PROPERTIES),
            "Get",
            &(interface, property),
        )
        .ok()?
        .body()
        .deserialize()
        .ok()?;
    T::try_from(value).ok()
}

fn set_memory_low(bus: &Connection, unit: &str, bytes: u64) -> bool {
    set_properties(bus, unit, vec![("MemoryLow", Value::from(bytes))])
}

fn set_properties(bus: &Connection, unit: &str, properties: Vec<(&str, Value<'_>)>) -> bool {
    match bus.call_method(
        Some(SYSTEMD),
        SYSTEMD_PATH,
        Some(SYSTEMD_MANAGER),
        "SetUnitProperties",
        &(unit, true, properties),
    ) {
        Ok(_) => true,
        Err(zbus::Error::MethodError(name, _, _)) if name.as_str() == NO_SUCH_UNIT => {
            debug!("{unit} ended before runtime properties were applied");
            false
        }
        Err(error) => {
            warn!("could not set runtime properties on {unit}: {error}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{BufRead, BufReader},
        process::{Child, Command, Stdio},
        sync::{Arc, Mutex},
    };

    use zbus::interface;

    use super::*;

    struct TestBus {
        address: String,
        daemon: Child,
        _dir: tempfile::TempDir,
    }

    impl TestBus {
        fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let config = dir.path().join("bus.conf");
            fs::write(
                &config,
                format!(
                    r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir={}</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
                    dir.path().display()
                ),
            )
            .unwrap();
            let mut daemon = Command::new("dbus-daemon")
                .args([
                    format!("--config-file={}", config.display()),
                    "--nofork".to_owned(),
                    "--nopidfile".to_owned(),
                    "--print-address".to_owned(),
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap())
                .read_line(&mut address)
                .unwrap();
            Self {
                address: address.trim().to_owned(),
                daemon,
                _dir: dir,
            }
        }
    }

    impl Drop for TestBus {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    #[derive(Clone, Default)]
    struct FakeState {
        sessions: Vec<(String, u32, String, String, String)>,
        memory_low: HashMap<String, u64>,
        oom_pref: HashMap<String, String>,
        fail_reads: HashSet<String>,
        fail_list_sessions: bool,
        writes: Vec<(String, String, String)>,
    }

    struct FakeLogin1(Arc<Mutex<FakeState>>);

    #[interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogin1 {
        fn list_sessions(&self) -> zbus::fdo::Result<Vec<SessionEntry>> {
            let guard = self.0.lock().expect("lock state");
            if guard.fail_list_sessions {
                return Err(zbus::fdo::Error::Failed("login1 restarting".to_owned()));
            }
            Ok(guard
                .sessions
                .iter()
                .map(|(id, uid, ..)| {
                    (
                        id.clone(),
                        *uid,
                        "user".to_owned(),
                        "seat0".to_owned(),
                        OwnedObjectPath::try_from(format!("/org/freedesktop/login1/session/{id}"))
                            .expect("session path"),
                    )
                })
                .collect())
        }
    }

    struct FakeSession {
        id: String,
        state: Arc<Mutex<FakeState>>,
    }

    #[interface(name = "org.freedesktop.login1.Session")]
    impl FakeSession {
        #[zbus(property)]
        fn scope(&self) -> String {
            self.field(0)
        }

        #[zbus(property, name = "Type")]
        fn session_type(&self) -> String {
            self.field(1)
        }

        #[zbus(property)]
        fn desktop(&self) -> String {
            self.field(2)
        }
    }

    impl FakeSession {
        fn field(&self, which: usize) -> String {
            let guard = self.state.lock().unwrap();
            let Some((_, _, scope, kind, desktop)) =
                guard.sessions.iter().find(|(id, ..)| id == &self.id)
            else {
                return String::new();
            };
            match which {
                0 => scope.clone(),
                1 => kind.clone(),
                _ => desktop.clone(),
            }
        }
    }

    struct FakeSystemd(Arc<Mutex<FakeState>>);

    #[interface(name = "org.freedesktop.systemd1.Manager")]
    impl FakeSystemd {
        fn get_unit(&self, name: &str) -> zbus::fdo::Result<OwnedObjectPath> {
            if self.0.lock().unwrap().fail_reads.contains(name) {
                return Err(zbus::fdo::Error::Failed(
                    "transient read failure".to_owned(),
                ));
            }
            let encoded = name.replace(['-', '.', '@'], "_");
            Ok(
                OwnedObjectPath::try_from(format!("/org/freedesktop/systemd1/unit/{encoded}"))
                    .unwrap(),
            )
        }

        fn set_unit_properties(
            &self,
            name: &str,
            runtime: bool,
            properties: Vec<(String, OwnedValue)>,
        ) {
            assert!(runtime);
            let mut guard = self.0.lock().unwrap();
            for (key, value) in properties {
                if key == "MemoryLow" {
                    let bytes = u64::try_from(value).unwrap();
                    guard.memory_low.insert(name.to_owned(), bytes);
                    guard.writes.push((name.to_owned(), key, bytes.to_string()));
                } else if key == "ManagedOOMPreference" {
                    let pref = String::try_from(value).unwrap();
                    guard.oom_pref.insert(name.to_owned(), pref.clone());
                    guard.writes.push((name.to_owned(), key, pref));
                }
            }
        }
    }

    struct FakeSlice {
        unit: String,
        state: Arc<Mutex<FakeState>>,
    }

    #[interface(name = "org.freedesktop.systemd1.Slice")]
    impl FakeSlice {
        #[zbus(property)]
        fn memory_low(&self) -> u64 {
            *self
                .state
                .lock()
                .unwrap()
                .memory_low
                .get(&self.unit)
                .unwrap_or(&0)
        }
    }

    struct FakeService {
        unit: String,
        state: Arc<Mutex<FakeState>>,
    }

    #[interface(name = "org.freedesktop.systemd1.Service")]
    impl FakeService {
        #[zbus(property)]
        fn memory_low(&self) -> u64 {
            *self
                .state
                .lock()
                .unwrap()
                .memory_low
                .get(&self.unit)
                .unwrap_or(&0)
        }
    }

    struct FakeScope {
        unit: String,
        state: Arc<Mutex<FakeState>>,
    }

    #[interface(name = "org.freedesktop.systemd1.Scope")]
    impl FakeScope {
        #[zbus(property)]
        fn memory_low(&self) -> u64 {
            *self
                .state
                .lock()
                .unwrap()
                .memory_low
                .get(&self.unit)
                .unwrap_or(&0)
        }

        #[zbus(property, name = "ManagedOOMPreference")]
        fn managed_oom_preference(&self) -> String {
            self.state
                .lock()
                .unwrap()
                .oom_pref
                .get(&self.unit)
                .cloned()
                .unwrap_or_else(|| "none".to_owned())
        }
    }

    fn setup_bus(state: &Arc<Mutex<FakeState>>) -> (TestBus, Connection, Connection) {
        let bus = TestBus::start();
        let server = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .name(LOGIN1)
            .unwrap()
            .name(SYSTEMD)
            .unwrap()
            .serve_at(LOGIN1_PATH, FakeLogin1(Arc::clone(state)))
            .unwrap()
            .serve_at(SYSTEMD_PATH, FakeSystemd(Arc::clone(state)))
            .unwrap()
            .serve_at(
                "/org/freedesktop/login1/session/s1",
                FakeSession {
                    id: "s1".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/login1/session/s2",
                FakeSession {
                    id: "s2".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/systemd1/unit/user_slice",
                FakeSlice {
                    unit: "user.slice".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/systemd1/unit/user_1000_slice",
                FakeSlice {
                    unit: "user-1000.slice".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/systemd1/unit/user_1000_service",
                FakeService {
                    unit: "user@1000.service".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/systemd1/unit/session_1_scope",
                FakeScope {
                    unit: "session-1.scope".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .serve_at(
                "/org/freedesktop/systemd1/unit/session_2_scope",
                FakeScope {
                    unit: "session-2.scope".to_owned(),
                    state: Arc::clone(state),
                },
            )
            .unwrap()
            .build()
            .unwrap();
        let client = zbus::blocking::connection::Builder::address(bus.address.as_str())
            .unwrap()
            .build()
            .unwrap();
        (bus, server, client)
    }

    fn fake_places() -> (tempfile::TempDir, Places) {
        let dir = tempfile::tempdir().unwrap();
        let places = Places {
            cgroups: dir.path().join("cgroup"),
            processes: dir.path().join("proc"),
        };
        fs::create_dir_all(
            places
                .cgroups
                .join("user.slice/user-1000.slice/user@1000.service"),
        )
        .unwrap();
        (dir, places)
    }

    #[test]
    fn protects_meridian_session_skips_redundant_writes_and_restores_on_exit() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        state.lock().unwrap().sessions = vec![
            (
                "s1".to_owned(),
                1000,
                "session-1.scope".to_owned(),
                "wayland".to_owned(),
                "meridian".to_owned(),
            ),
            (
                "s2".to_owned(),
                1000,
                "session-2.scope".to_owned(),
                "unspecified".to_owned(),
                String::new(),
            ),
        ];
        let (_bus, _server, client) = setup_bus(&state);
        let (_dir, places) = fake_places();
        let mut protector = SessionProtector::with_bus(client, 100);

        protector.sync(&places);
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.memory_low.get("session-1.scope"), Some(&100));
            assert_eq!(
                guard.oom_pref.get("session-1.scope").map(String::as_str),
                Some("avoid")
            );
            assert_eq!(guard.memory_low.get("user@1000.service"), Some(&100));
            assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&200));
            assert_eq!(guard.memory_low.get("user.slice"), Some(&200));
            assert!(!guard.memory_low.contains_key("session-2.scope"));
        }

        state.lock().unwrap().writes.clear();
        protector.sync(&places);
        assert!(
            state.lock().unwrap().writes.is_empty(),
            "unchanged sync should emit zero SetUnitProperties calls"
        );

        state.lock().unwrap().sessions.clear();
        protector.sync(&places);
        let guard = state.lock().unwrap();
        assert_eq!(guard.memory_low.get("session-1.scope"), Some(&0));
        assert_eq!(
            guard.oom_pref.get("session-1.scope").map(String::as_str),
            Some("none")
        );
        assert_eq!(guard.memory_low.get("user@1000.service"), Some(&0));
        assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&0));
        assert_eq!(guard.memory_low.get("user.slice"), Some(&0));
    }

    #[test]
    fn preserves_stronger_values_and_retries_after_transient_read_error() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.sessions.push((
                "s1".to_owned(),
                1000,
                "session-1.scope".to_owned(),
                "wayland".to_owned(),
                "meridian".to_owned(),
            ));
            guard.memory_low.insert("user.slice".to_owned(), 500);
            guard
                .oom_pref
                .insert("session-1.scope".to_owned(), "omit".to_owned());
            guard.fail_reads.insert("session-1.scope".to_owned());
            guard.fail_reads.insert("user-1000.slice".to_owned());
        }
        let (_bus, _server, client) = setup_bus(&state);
        let (_dir, places) = fake_places();
        let mut protector = SessionProtector::with_bus(client, 100);

        protector.sync(&places);
        {
            let guard = state.lock().unwrap();
            assert_eq!(guard.memory_low.get("user.slice"), Some(&500));
            assert!(!guard.memory_low.contains_key("session-1.scope"));
            assert!(!guard.memory_low.contains_key("user-1000.slice"));
        }

        state.lock().unwrap().fail_reads.clear();
        protector.sync(&places);
        let guard = state.lock().unwrap();
        assert_eq!(guard.memory_low.get("session-1.scope"), Some(&100));
        assert_eq!(
            guard.oom_pref.get("session-1.scope").map(String::as_str),
            Some("omit")
        );
        assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&200));
        assert_eq!(guard.memory_low.get("user.slice"), Some(&500));
    }

    #[test]
    fn recovers_saved_memory_low_from_xattrs_after_restart() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        {
            let mut guard = state.lock().unwrap();
            guard.sessions.push((
                "s1".to_owned(),
                1000,
                "session-1.scope".to_owned(),
                "wayland".to_owned(),
                "meridian".to_owned(),
            ));
            guard.memory_low.insert("user.slice".to_owned(), 50);
            guard.memory_low.insert("user-1000.slice".to_owned(), 25);
        }
        let (_bus, _server, client) = setup_bus(&state);
        let (_dir, places) = fake_places();
        let mut first = SessionProtector::with_bus(client.clone(), 100);
        first.sync(&places);
        drop(first);

        // Simulate daemon restart after the session has already ended.
        state.lock().unwrap().sessions.clear();
        let mut restarted = SessionProtector::with_bus(client, 100);
        restarted.sync(&places);
        let guard = state.lock().unwrap();
        assert_eq!(guard.memory_low.get("user.slice"), Some(&50));
        assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&25));
        assert_eq!(guard.memory_low.get("user@1000.service"), Some(&0));
    }

    #[test]
    fn skips_reconciliation_when_list_sessions_fails() {
        let state = Arc::new(Mutex::new(FakeState::default()));
        {
            let mut guard = state.lock().expect("lock state");
            guard.sessions.push((
                "s1".to_owned(),
                1000,
                "session-1.scope".to_owned(),
                "wayland".to_owned(),
                "meridian".to_owned(),
            ));
            guard.memory_low.insert("user.slice".to_owned(), 50);
            guard.memory_low.insert("user-1000.slice".to_owned(), 25);
        }
        let (_bus, _server, client) = setup_bus(&state);
        let (_dir, places) = fake_places();
        let mut protector = SessionProtector::with_bus(client, 100);

        protector.sync(&places);
        let user_slice_dir = places.cgroups.join("user.slice");
        assert_eq!(read_saved_low(&user_slice_dir), Some(50));

        state.lock().expect("lock state").fail_list_sessions = true;
        protector.sync(&places);
        {
            let guard = state.lock().expect("lock state");
            assert_eq!(guard.memory_low.get("session-1.scope"), Some(&100));
            assert_eq!(
                guard.oom_pref.get("session-1.scope").map(String::as_str),
                Some("avoid")
            );
            assert_eq!(guard.memory_low.get("user@1000.service"), Some(&100));
            assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&200));
            assert_eq!(guard.memory_low.get("user.slice"), Some(&200));
        }
        assert_eq!(read_saved_low(&user_slice_dir), Some(50));

        {
            let mut guard = state.lock().expect("lock state");
            guard.fail_list_sessions = false;
            guard.sessions.clear();
        }
        protector.sync(&places);
        let guard = state.lock().expect("lock state");
        assert_eq!(guard.memory_low.get("user.slice"), Some(&50));
        assert_eq!(guard.memory_low.get("user-1000.slice"), Some(&25));
        assert_eq!(guard.memory_low.get("user@1000.service"), Some(&0));
    }
}
