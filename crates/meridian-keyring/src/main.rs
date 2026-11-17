//! meridian-keyring: keeps the session's passwords and keys.

use std::{path::Path, process::ExitCode};

use meridian_keyring::{
    askpass, control,
    service::{self, Daemon},
    ssh::Ssh,
    store::Store,
    sys,
};
use meridian_loop::Loop;
use zbus::{
    blocking::{self, fdo::DBusProxy},
    fdo::{RequestNameFlags, RequestNameReply},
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
    // Before any thread is made, so that every thread leaves the signals
    // to the loop.
    let mut main_loop = match Loop::new().and_then(|main_loop| {
        meridian_loop::quit_on_termination()?;
        Ok(main_loop)
    }) {
        Ok(main_loop) => main_loop,
        Err(error) => {
            tracing::error!("no main loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    let store = match Store::open(&Store::default_directory()) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!("{error}");
            return ExitCode::FAILURE;
        }
    };
    let bus = match blocking::Connection::session() {
        Ok(bus) => bus,
        Err(error) => {
            tracing::error!("no session bus: {error}");
            return ExitCode::FAILURE;
        }
    };
    let daemon = Daemon::start(bus.inner().clone(), store);
    let mut passed = sys::passed_sockets();
    let mut passed = |name: &str| {
        let at = passed.iter().position(|(passed, _)| passed == name)?;
        Some(passed.remove(at).1)
    };
    let runtime = sys::runtime_dir();
    let control = control::socket_path(&runtime);
    let _listener = control::listen(&control, passed("control"), &daemon)
        .inspect_err(|error| tracing::error!("cannot listen at {}: {error}", control.display()))
        .ok();
    let ssh = Ssh::start(&daemon, &runtime, sys::home().join(".ssh"), passed("ssh"))
        .inspect_err(|error| tracing::error!("cannot serve ssh: {error}"))
        .ok();
    own_name(&bus);
    let mut heart = meridian_watchdog::Heart::start();
    if let Some(every) = heart.every() {
        meridian_loop::every(every, move || heart.beat()).keep();
    }
    let ran = main_loop.run();
    drop(ssh);
    drop(daemon);
    if let Err(error) = ran {
        tracing::error!("the main loop failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn own_name(bus: &blocking::Connection) {
    let reply = DBusProxy::new(bus).and_then(|proxy| {
        proxy
            .request_name(
                service::NAME.try_into()?,
                RequestNameFlags::DoNotQueue.into(),
            )
            .map_err(zbus::Error::from)
    });
    match reply {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(_) => say_who_has(bus, service::NAME),
        Err(error) => tracing::error!("cannot own {}: {error}", service::NAME),
    }
}

fn say_who_has(bus: &blocking::Connection, name: &str) {
    let owner = DBusProxy::new(bus)
        .ok()
        .and_then(|proxy| {
            proxy
                .get_connection_unix_process_id(name.try_into().ok()?)
                .ok()
        })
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
