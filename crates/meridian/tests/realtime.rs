#![expect(
    clippy::unwrap_used,
    reason = "helpers fail the test by panicking, as the tests do"
)]

mod support;

use std::{
    fs,
    sync::{Mutex, MutexGuard, mpsc},
    time::Duration,
};

use gio::prelude::*;
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use support::{Session, bus::Bus};

const WAIT: Duration = Duration::from_secs(10);

const RTKIT: &str = r#"<node><interface name="org.freedesktop.RealtimeKit1">
<method name="MakeThreadRealtime"><arg type="t" direction="in"/><arg type="u" direction="in"/></method>
<method name="MakeThreadHighPriority"><arg type="t" direction="in"/><arg type="i" direction="in"/></method>
</interface></node>"#;

#[derive(Debug, PartialEq, Eq)]
enum Ask {
    Realtime(u64, u32),
    Nice(u64, i32),
}

fn fake_rtkit(bus: &Bus) -> mpsc::Receiver<Ask> {
    let (told, heard) = mpsc::channel();
    let (ready, readied) = mpsc::channel();
    let address = bus.address.clone();
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let bus = gio::DBusConnection::for_address_sync(
                    &address,
                    gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
                    None,
                    gio::Cancellable::NONE,
                )
                .unwrap();
                let node = gio::DBusNodeInfo::for_xml(RTKIT).unwrap();
                let interface = node
                    .lookup_interface("org.freedesktop.RealtimeKit1")
                    .unwrap();
                bus.register_object("/org/freedesktop/RealtimeKit1", &interface)
                    .method_call(move |_, _, _, _, method, arguments, invocation| {
                        let ask = if method == "MakeThreadRealtime" {
                            let (thread, priority) = arguments.get().unwrap();
                            Ask::Realtime(thread, priority)
                        } else {
                            let (thread, nice) = arguments.get().unwrap();
                            Ask::Nice(thread, nice)
                        };
                        let _ = told.send(ask);
                        invocation.return_value(None);
                    })
                    .build()
                    .unwrap();
                bus.call_sync(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    "org.freedesktop.DBus",
                    "RequestName",
                    Some(&("org.freedesktop.RealtimeKit1", 4_u32).to_variant()),
                    None,
                    gio::DBusCallFlags::NONE,
                    -1,
                    gio::Cancellable::NONE,
                )
                .unwrap();
                ready.send(()).unwrap();
                glib::MainLoop::new(Some(&context), false).run();
            })
            .unwrap();
    });
    readied.recv_timeout(WAIT).unwrap();
    heard
}

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn start() -> (
    MutexGuard<'static, ()>,
    tempfile::TempDir,
    Bus,
    mpsc::Receiver<Ask>,
    Session,
) {
    let turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let directory = tempfile::tempdir().unwrap();
    let bus = Bus::start(directory.path());
    let heard = fake_rtkit(&bus);
    let address = bus.address.clone();
    let session = Session::configured(|config| {
        config.realtime = true;
        config
            .environment
            .push(("DBUS_SYSTEM_BUS_ADDRESS".into(), address.into()));
    });
    (turn, directory, bus, heard, session)
}

fn asked(heard: &mpsc::Receiver<Ask>) -> u64 {
    let Ask::Nice(thread, -11) = heard.recv_timeout(WAIT).expect("an ask of rtkit") else {
        panic!("not first a nice level of -11");
    };
    assert_eq!(
        heard.recv_timeout(WAIT).expect("a second ask of rtkit"),
        Ask::Realtime(thread, 1)
    );
    thread
}

#[test]
fn the_loop_asks_for_realtime_priority_for_its_thread_with_its_time_limited() {
    let (_turn, _directory, _bus, heard, _session) = start();
    let thread = asked(&heard);
    let name = fs::read_to_string(format!("/proc/self/task/{thread}/comm")).unwrap();
    assert_eq!(name.trim_end(), "meridian");
    let limit = getrlimit(Resource::Rttime);
    assert_eq!(
        (limit.current, limit.maximum),
        (Some(100_000), Some(200_000))
    );
}

#[expect(
    unsafe_code,
    reason = "the signal is sent as the kernel sends it, to the thread"
)]
fn run_too_long(thread: u64) {
    // As the kernel leaves the limit once it signals: a second further on,
    // which setrlimit takes no higher than the hard one.
    let raised = Rlimit {
        current: Some(200_000),
        maximum: Some(200_000),
    };
    setrlimit(Resource::Rttime, raised).unwrap();
    // What the kernel sends at the soft limit, which ends the process unless
    // something takes it.
    let pid = rustix::process::getpid().as_raw_nonzero().get();
    // SAFETY: a plain system call.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_tgkill,
            pid,
            i32::try_from(thread).unwrap(),
            libc::SIGXCPU,
        )
    };
    assert_eq!(sent, 0);
}

#[test]
#[expect(unsafe_code, reason = "the thread's scheduling is read back")]
fn the_loop_running_too_long_goes_back_to_normal_rather_than_ending() {
    let (_turn, _directory, _bus, heard, session) = start();
    let thread = asked(&heard);
    run_too_long(thread);
    session.settle();
    assert!(session.alive());
    // SAFETY: a plain system call.
    let policy = unsafe { libc::sched_getscheduler(i32::try_from(thread).unwrap()) };
    // Threads it starts from then on start at normal priority.
    assert_eq!(policy, libc::SCHED_OTHER | libc::SCHED_RESET_ON_FORK);
    // So that the next time it runs too long, it goes back again.
    let limit = getrlimit(Resource::Rttime);
    assert_eq!(
        (limit.current, limit.maximum),
        (Some(100_000), Some(200_000))
    );
}

#[test]
fn the_loop_asks_again_a_while_after_it_ran_too_long() {
    let (_turn, _directory, _bus, heard, session) = start();
    let thread = asked(&heard);
    run_too_long(thread);
    assert!(
        heard.recv_timeout(Duration::from_secs(5)).is_err(),
        "asked again at once"
    );
    assert_eq!(asked(&heard), thread);
    assert!(session.alive());
}
