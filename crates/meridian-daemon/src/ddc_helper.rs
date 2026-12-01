//! Root helper for external display brightness over DDC/CI.
//!
//! Only accepts requests from unsandboxed processes of the active seat user,
//! resolves connectors strictly under `/sys/class/drm`, binds I²C address 0x37
//! only, and executes only VCP 0x10 (luminance) get/set operations.

#[path = "ddc.rs"]
mod ddc;

use std::{
    collections::HashMap,
    fs, io,
    os::{fd::AsFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Condvar, Mutex, PoisonError},
    thread,
    time::Duration,
};

use meridian_daemon::ddc_protocol::{self, Request, Response};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt,
};

/// Exits after this much inactivity when socket-activated by systemd.
const IDLE_EXIT: Duration = Duration::from_mins(10);
/// Caps cached connector entries to bound memory if many connectors are queried.
const MAX_CACHED_CONNECTORS: usize = 32;
const MAX_CONCURRENT_PEERS: usize = 16;

#[derive(Default)]
struct PeerSlots {
    active: Mutex<usize>,
    available: Condvar,
}

struct PeerGuard {
    slots: Arc<PeerSlots>,
}

impl PeerSlots {
    fn acquire(slots: &Arc<Self>) -> PeerGuard {
        let mut active = slots.active.lock().unwrap_or_else(PoisonError::into_inner);
        while *active >= MAX_CONCURRENT_PEERS {
            active = slots
                .available
                .wait(active)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *active += 1;
        PeerGuard {
            slots: Arc::clone(slots),
        }
    }

    fn is_idle(&self) -> bool {
        *self.active.lock().unwrap_or_else(PoisonError::into_inner) == 0
    }
}

impl Drop for PeerGuard {
    fn drop(&mut self) {
        let mut active = self
            .slots
            .active
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *active = active.saturating_sub(1);
        self.slots.available.notify_one();
    }
}

trait BusBackend: Send + Sync {
    type Device: ddc::Channel + Send;

    fn find_connector(&self, connector: &str) -> Option<(PathBuf, Vec<PathBuf>)>;
    fn is_connected(&self, status_path: &Path) -> bool;
    fn open_devices(&self, paths: &[PathBuf]) -> io::Result<Vec<Self::Device>>;
}

struct SysfsBackend {
    drm: PathBuf,
    dev: PathBuf,
}

impl SysfsBackend {
    fn system() -> Self {
        Self {
            drm: PathBuf::from("/sys/class/drm"),
            dev: PathBuf::from("/dev"),
        }
    }
}

fn status_is_connected(status_path: &Path) -> bool {
    fs::read_to_string(status_path).is_ok_and(|status| status.trim() == "connected")
}

fn connector_status_path(drm: &Path, connector: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(drm).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((_, found)) = name.split_once('-') else {
            continue;
        };
        if found != connector {
            continue;
        }
        let status = entry.path().join("status");
        if status_is_connected(&status) {
            return Some(status);
        }
    }
    None
}

impl BusBackend for SysfsBackend {
    type Device = ddc::Device;

    fn find_connector(&self, connector: &str) -> Option<(PathBuf, Vec<PathBuf>)> {
        let found = ddc::find(&self.drm, &self.dev)
            .into_iter()
            .find(|display| display.connector == connector)?;
        let status = connector_status_path(&self.drm, connector)?;
        Some((status, found.devices))
    }

    fn is_connected(&self, status_path: &Path) -> bool {
        status_is_connected(status_path)
    }

    fn open_devices(&self, paths: &[PathBuf]) -> io::Result<Vec<Self::Device>> {
        ddc::open_devices(paths).map(|opened| opened.into_iter().map(|(_, dev)| dev).collect())
    }
}

struct CachedDevice<C> {
    status_path: PathBuf,
    known_devices: Vec<PathBuf>,
    device: C,
}

type ConnectorTarget = (PathBuf, Vec<PathBuf>);
type Slot<C> = Arc<Mutex<Option<CachedDevice<C>>>>;

struct ConnectorCache<B: BusBackend> {
    backend: B,
    slots: Mutex<HashMap<String, Slot<B::Device>>>,
}

impl<B: BusBackend> ConnectorCache<B> {
    fn new(backend: B) -> Self {
        Self {
            backend,
            slots: Mutex::new(HashMap::new()),
        }
    }

    fn dispatch(&self, request: &Request) -> Response {
        let connector = match request {
            Request::Get { connector } | Request::Set { connector, .. } => connector,
        };
        if !ddc_protocol::valid_connector(connector) {
            return Response::err(&io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid connector name",
            ));
        }
        let (slot, initial) = match self.slot_for(connector) {
            Ok(found) => found,
            Err(error) => return Response::err(&error),
        };
        self.run_on_slot(&slot, connector, initial, request)
    }

    fn slot_for(&self, connector: &str) -> io::Result<(Slot<B::Device>, Option<ConnectorTarget>)> {
        {
            let slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(slot) = slots.get(connector) {
                return Ok((Arc::clone(slot), None));
            }
        }
        let Some(target) = self.backend.find_connector(connector) else {
            return Err(no_display(connector));
        };
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.get(connector) {
            return Ok((Arc::clone(slot), Some(target)));
        }
        if slots.len() >= MAX_CACHED_CONNECTORS {
            self.evict_stale(&mut slots);
        }
        if slots.len() >= MAX_CACHED_CONNECTORS {
            return Err(io::Error::other("too many cached connectors"));
        }
        let slot = Arc::new(Mutex::new(None));
        slots.insert(connector.to_owned(), Arc::clone(&slot));
        Ok((slot, Some(target)))
    }

    fn evict_stale(&self, slots: &mut HashMap<String, Slot<B::Device>>) {
        slots.retain(|_, slot| {
            let Ok(guard) = slot.try_lock() else {
                return true;
            };
            guard
                .as_ref()
                .is_some_and(|cached| self.backend.is_connected(&cached.status_path))
        });
    }

    fn run_on_slot(
        &self,
        slot: &Mutex<Option<CachedDevice<B::Device>>>,
        connector: &str,
        initial: Option<ConnectorTarget>,
        request: &Request,
    ) -> Response {
        let mut guard = slot.lock().unwrap_or_else(PoisonError::into_inner);
        let mut previous_devices = None;
        if let Some(cached) = guard.as_mut() {
            if self.backend.is_connected(&cached.status_path) {
                match run_cached(&mut cached.device, request) {
                    Ok(response) => return response,
                    Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                        return Response::err(&error);
                    }
                    Err(error) => {
                        previous_devices = Some((cached.known_devices.clone(), error));
                        *guard = None;
                    }
                }
            } else {
                *guard = None;
            }
        }
        match self.discover(connector, initial, previous_devices, request) {
            Ok((cached, response)) => {
                *guard = Some(cached);
                response
            }
            Err(error) => Response::err(&error),
        }
    }

    fn discover(
        &self,
        connector: &str,
        initial: Option<ConnectorTarget>,
        previous: Option<(Vec<PathBuf>, io::Error)>,
        request: &Request,
    ) -> io::Result<(CachedDevice<B::Device>, Response)> {
        let Some((status_path, devices)) =
            initial.or_else(|| self.backend.find_connector(connector))
        else {
            return Err(no_display(connector));
        };
        // Same bus list already failed all retries on its working bus; do not
        // re-probe dead sibling buses for a display that is simply unresponsive.
        if let Some((known_devices, error)) = previous
            && devices == known_devices
        {
            return Err(error);
        }
        let opened = self.backend.open_devices(&devices)?;
        let (device, response) = ddc::try_channels(opened, |channel| run_once(channel, request))?;
        Ok((
            CachedDevice {
                status_path,
                known_devices: devices,
                device,
            },
            response,
        ))
    }
}

fn no_display(connector: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no external display {connector}"),
    )
}

fn run_cached(device: &mut impl ddc::Channel, request: &Request) -> io::Result<Response> {
    match request {
        Request::Get { .. } => ddc::brightness(device).map(|(c, m)| Response::value(c, m)),
        Request::Set { value, .. } => {
            ddc::set_brightness(device, *value).map(|()| Response::done())
        }
    }
}

fn run_once(device: &mut impl ddc::Channel, request: &Request) -> io::Result<Response> {
    match request {
        Request::Get { .. } => ddc::brightness_once(device).map(|(c, m)| Response::value(c, m)),
        Request::Set { value, .. } => {
            ddc::set_brightness_once(device, *value).map(|()| Response::done())
        }
    }
}

fn main() -> ExitCode {
    meridian_log::init();
    let (listener, activated) =
        match meridian_desktop::system::listen_unix(&ddc_protocol::socket_path(), 0o666) {
            Ok(pair) => pair,
            Err(error) => {
                tracing::error!("cannot listen on DDC helper socket: {error}");
                return ExitCode::FAILURE;
            }
        };
    let cache = Arc::new(ConnectorCache::new(SysfsBackend::system()));
    let peers = Arc::new(PeerSlots::default());
    loop {
        if activated {
            let mut fds = [PollFd::new(&listener, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: IDLE_EXIT.as_secs().cast_signed(),
                tv_nsec: 0,
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) if peers.is_idle() => return ExitCode::SUCCESS,
                Ok(0) | Err(rustix::io::Errno::INTR) => continue,
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!("DDC helper poll failed: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                let guard = PeerSlots::acquire(&peers);
                let cache = Arc::clone(&cache);
                let spawned = thread::Builder::new()
                    .name("ddc-peer".to_owned())
                    .spawn(move || {
                        let _guard = guard;
                        handle_peer(&mut stream, &cache);
                    });
                if let Err(error) = spawned {
                    tracing::warn!("DDC helper could not spawn peer thread: {error}");
                }
            }
            Err(error) => tracing::warn!("DDC helper accept failed: {error}"),
        }
    }
}

fn handle_peer<B: BusBackend>(stream: &mut UnixStream, cache: &ConnectorCache<B>) {
    if let Err(error) = stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(5))))
    {
        tracing::warn!("DDC helper could not set socket timeouts: {error}");
        return;
    }
    let allowed = sockopt::socket_peercred(stream.as_fd()).is_ok_and(|cred| {
        let pid = cred.pid.as_raw_nonzero().get().cast_unsigned();
        let uid = cred.uid.as_raw();
        meridian_desktop::access::allow_seat_peer(pid, uid)
    });
    if !allowed {
        let error = io::Error::new(
            io::ErrorKind::PermissionDenied,
            "caller is not an unsandboxed active seat session",
        );
        let _ = ddc_protocol::write_line(stream, &Response::err(&error));
        return;
    }
    let response = match ddc_protocol::read_bounded_line(stream).and_then(|line| {
        serde_json::from_str::<Request>(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }) {
        Ok(request) => cache.dispatch(&request),
        Err(error) => Response::err(&error),
    };
    let _ = ddc_protocol::write_line(stream, &response);
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        io,
        path::{Path, PathBuf},
        sync::{
            Arc, Barrier, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        thread,
    };

    use meridian_daemon::ddc_protocol::{Request, Response, valid_connector};

    use super::{BusBackend, ConnectorCache, ddc};

    struct FakeDevice {
        state: Arc<Mutex<FakeBusState>>,
        barrier: Option<Arc<Barrier>>,
    }

    struct FakeBusState {
        dead: bool,
        display: ddc::tests::Display,
        sends: usize,
    }

    impl ddc::Channel for FakeDevice {
        fn send(&mut self, bytes: &[u8]) -> io::Result<()> {
            if let Some(barrier) = &self.barrier {
                barrier.wait();
            }
            let mut state = self.state.lock().unwrap();
            state.sends += 1;
            if state.dead {
                return Err(io::Error::other("ENXIO"));
            }
            state.display.send(bytes)
        }

        fn receive(&mut self, bytes: &mut [u8]) -> io::Result<()> {
            self.state.lock().unwrap().display.receive(bytes)
        }
    }

    struct FakeConnector {
        connected: bool,
        buses: Vec<PathBuf>,
    }

    struct FakeBackend {
        connectors: Mutex<HashMap<String, FakeConnector>>,
        buses: Mutex<HashMap<PathBuf, Arc<Mutex<FakeBusState>>>>,
        barrier: Option<Arc<Barrier>>,
        finds: AtomicUsize,
        opens: AtomicUsize,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                connectors: Mutex::new(HashMap::new()),
                buses: Mutex::new(HashMap::new()),
                barrier: None,
                finds: AtomicUsize::new(0),
                opens: AtomicUsize::new(0),
            }
        }

        fn add_bus(&self, path: &str, dead: bool, brightness: u16) -> Arc<Mutex<FakeBusState>> {
            let state = Arc::new(Mutex::new(FakeBusState {
                dead,
                display: ddc::tests::Display::new(brightness),
                sends: 0,
            }));
            self.buses
                .lock()
                .unwrap()
                .insert(PathBuf::from(path), Arc::clone(&state));
            state
        }

        fn set_connector(&self, name: &str, connected: bool, buses: &[&str]) {
            self.connectors.lock().unwrap().insert(
                name.to_owned(),
                FakeConnector {
                    connected,
                    buses: buses.iter().map(PathBuf::from).collect(),
                },
            );
        }
    }

    impl BusBackend for FakeBackend {
        type Device = FakeDevice;

        fn find_connector(&self, connector: &str) -> Option<(PathBuf, Vec<PathBuf>)> {
            self.finds.fetch_add(1, Ordering::Relaxed);
            let connectors = self.connectors.lock().unwrap();
            let entry = connectors.get(connector)?;
            entry
                .connected
                .then(|| (PathBuf::from(connector), entry.buses.clone()))
        }

        fn is_connected(&self, status_path: &Path) -> bool {
            let Some(name) = status_path.to_str() else {
                return false;
            };
            self.connectors
                .lock()
                .unwrap()
                .get(name)
                .is_some_and(|entry| entry.connected)
        }

        fn open_devices(&self, paths: &[PathBuf]) -> io::Result<Vec<Self::Device>> {
            self.opens.fetch_add(1, Ordering::Relaxed);
            let buses = self.buses.lock().unwrap();
            let mut opened = Vec::new();
            for path in paths {
                if let Some(state) = buses.get(path) {
                    opened.push(FakeDevice {
                        state: Arc::clone(state),
                        barrier: self.barrier.clone(),
                    });
                }
            }
            if opened.is_empty() {
                return Err(io::Error::new(io::ErrorKind::NotFound, "no I2C bus"));
            }
            Ok(opened)
        }
    }

    #[test]
    fn connector_validation_blocks_path_traversal() {
        assert!(valid_connector("DP-1"));
        assert!(valid_connector("HDMI-A-1"));
        assert!(!valid_connector(""));
        assert!(!valid_connector("../i2c-0"));
        assert!(!valid_connector("DP-1/ddc"));
        assert!(!valid_connector(&"A".repeat(65)));
    }

    #[test]
    fn response_roundtrips_error_kinds() {
        let error = std::io::Error::new(std::io::ErrorKind::Unsupported, "no VCP");
        let resp = Response::err(&error);
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed.into_io_error().kind(),
            std::io::ErrorKind::Unsupported
        );

        let req = Request::Set {
            connector: "DP-1".to_owned(),
            value: 50,
        };
        let parsed_req: Request =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert_eq!(parsed_req, req);
    }

    #[test]
    fn cached_device_skips_dead_bus_and_sysfs_scan_on_subsequent_sets() {
        let backend = FakeBackend::new();
        let dead = backend.add_bus("/dev/i2c-2", true, 0);
        let live = backend.add_bus("/dev/i2c-7", false, 40);
        backend.set_connector("DP-1", true, &["/dev/i2c-2", "/dev/i2c-7"]);
        let cache = ConnectorCache::new(backend);

        let got = cache.dispatch(&Request::Get {
            connector: "DP-1".to_owned(),
        });
        assert!(got.ok);
        assert_eq!((got.current, got.max), (Some(40), Some(100)));
        assert_eq!(dead.lock().unwrap().sends, 1);
        assert_eq!(cache.backend.finds.load(Ordering::Relaxed), 1);
        assert_eq!(cache.backend.opens.load(Ordering::Relaxed), 1);

        for level in [50, 60, 70, 80] {
            let set = cache.dispatch(&Request::Set {
                connector: "DP-1".to_owned(),
                value: level,
            });
            assert!(set.ok);
        }
        assert_eq!(live.lock().unwrap().display.brightness, 80);
        assert_eq!(dead.lock().unwrap().sends, 1);
        assert_eq!(cache.backend.finds.load(Ordering::Relaxed), 1);
        assert_eq!(cache.backend.opens.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn disconnected_connector_evicts_cached_device_and_returns_not_found() {
        let backend = FakeBackend::new();
        let live = backend.add_bus("/dev/i2c-7", false, 40);
        backend.set_connector("DP-1", true, &["/dev/i2c-7"]);
        let cache = ConnectorCache::new(backend);

        assert!(
            cache
                .dispatch(&Request::Get {
                    connector: "DP-1".to_owned()
                })
                .ok
        );
        cache.backend.set_connector("DP-1", false, &["/dev/i2c-7"]);

        let reply = cache.dispatch(&Request::Set {
            connector: "DP-1".to_owned(),
            value: 90,
        });
        assert!(!reply.ok);
        assert_eq!(reply.into_io_error().kind(), io::ErrorKind::NotFound);
        assert_eq!(live.lock().unwrap().display.brightness, 40);
    }

    #[test]
    fn hotplugged_bus_renumber_recovers_after_cached_device_failure() {
        let backend = FakeBackend::new();
        let old = backend.add_bus("/dev/i2c-7", false, 40);
        let replacement = backend.add_bus("/dev/i2c-10", false, 40);
        backend.set_connector("DP-1", true, &["/dev/i2c-7"]);
        let cache = ConnectorCache::new(backend);

        assert!(
            cache
                .dispatch(&Request::Get {
                    connector: "DP-1".to_owned()
                })
                .ok
        );
        old.lock().unwrap().dead = true;
        cache.backend.set_connector("DP-1", true, &["/dev/i2c-10"]);

        let reply = cache.dispatch(&Request::Set {
            connector: "DP-1".to_owned(),
            value: 75,
        });
        assert!(reply.ok);
        assert_eq!(replacement.lock().unwrap().display.brightness, 75);
    }

    #[test]
    fn different_connectors_run_concurrently_without_blocking_each_other() {
        let mut backend = FakeBackend::new();
        backend.barrier = Some(Arc::new(Barrier::new(2)));
        let dp1 = backend.add_bus("/dev/i2c-7", false, 40);
        let dp2 = backend.add_bus("/dev/i2c-8", false, 40);
        backend.set_connector("DP-1", true, &["/dev/i2c-7"]);
        backend.set_connector("DP-2", true, &["/dev/i2c-8"]);
        let cache = Arc::new(ConnectorCache::new(backend));

        let c1 = Arc::clone(&cache);
        let t1 = thread::spawn(move || {
            c1.dispatch(&Request::Set {
                connector: "DP-1".to_owned(),
                value: 60,
            })
        });
        let c2 = Arc::clone(&cache);
        let t2 = thread::spawn(move || {
            c2.dispatch(&Request::Set {
                connector: "DP-2".to_owned(),
                value: 85,
            })
        });
        assert!(t1.join().unwrap().ok);
        assert!(t2.join().unwrap().ok);
        assert_eq!(dp1.lock().unwrap().display.brightness, 60);
        assert_eq!(dp2.lock().unwrap().display.brightness, 85);
    }
}
