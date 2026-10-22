//! meridian-keyring: keeps the session's passwords and keys.

use std::{path::Path, process::ExitCode};

use gio::{BusType, prelude::*};
use meridian_keyring::{
    askpass, control,
    service::{self, Daemon},
    ssh::Ssh,
    store::Store,
    sys,
};

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    if let Some(socket) = std::env::var_os(askpass::VARIABLE) {
        let prompt = std::env::args().nth(1).unwrap_or_default();
        let kind = std::env::var("SSH_ASKPASS_PROMPT").unwrap_or_default();
        return askpass::run(Path::new(&socket), &prompt, &kind);
    }
    log();
    sys::harden();
    meridian_i18n::init();
    let store = match Store::open(&Store::default_directory()) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let bus = match gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(error) => {
            tracing::error!("no session bus: {error}");
            return ExitCode::FAILURE;
        }
    };
    let daemon = Daemon::start(bus.clone(), store);
    let mut passed = sys::passed_sockets();
    let mut passed = |name: &str| {
        let at = passed.iter().position(|(passed, _)| passed == name)?;
        Some(passed.remove(at).1)
    };
    let runtime = glib::user_runtime_dir();
    let control = control::socket_path(&runtime);
    let _listener = control::listen(&control, passed("control"), &daemon)
        .inspect_err(|error| tracing::error!("cannot listen at {}: {error}", control.display()))
        .ok();
    let ssh = Ssh::start(
        &daemon,
        &runtime,
        glib::home_dir().join(".ssh"),
        passed("ssh"),
    )
    .inspect_err(|error| tracing::error!("cannot serve ssh: {error}"))
    .ok();
    own_name(&bus);
    let main_loop = glib::MainLoop::new(None, false);
    for signal in [libc_signal::TERM, libc_signal::INT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local_once(signal, move || main_loop.quit());
    }
    meridian_watchdog::ready();
    main_loop.run();
    drop(ssh);
    drop(daemon);
    ExitCode::SUCCESS
}

mod libc_signal {
    pub const INT: i32 = 2;
    pub const TERM: i32 = 15;
}

fn own_name(bus: &gio::DBusConnection) {
    const DO_NOT_QUEUE: u32 = 4;
    const PRIMARY_OWNER: u32 = 1;
    let reply = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&(service::NAME, DO_NOT_QUEUE).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    match reply.map(|reply| reply.get::<(u32,)>()) {
        Ok(Some((PRIMARY_OWNER,))) => {}
        Ok(_) => say_who_has(bus, service::NAME),
        Err(error) => tracing::error!("cannot own {}: {error}", service::NAME),
    }
}

fn say_who_has(bus: &gio::DBusConnection, name: &str) {
    let owner = bus
        .call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "GetConnectionUnixProcessID",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.child_value(0).get::<u32>())
        .map(|pid| {
            let program = std::fs::read_to_string(format!("/proc/{pid}/comm")).map_or_else(
                |_| "an unknown program".to_owned(),
                |comm| comm.trim().to_owned(),
            );
            format!("{program} (pid {pid})")
        });
    if let Some(owner) = owner {
        tracing::error!("{owner} holds {name}; apps keep their secrets there, not here");
    } else {
        tracing::error!("cannot own {name} on the session bus");
    }
}

fn log() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::builder()
                .with_default_directive(tracing_subscriber::filter::LevelFilter::WARN.into())
                .from_env_lossy(),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}
