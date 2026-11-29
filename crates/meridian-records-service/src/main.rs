//! meridian-records: keeps the session's contacts, calls, messages and
//! calendars, syncs them with online accounts, and answers for them on the
//! session bus, as org.meridian.Records. D-Bus starts it when first asked.

mod bus;
mod client;
mod dav;
mod discover;
mod grants;
mod imap;
mod mail;
mod net;
mod notices;
mod occur;
mod secret;
mod smtp;
mod store;
mod sync;

use std::{path::PathBuf, process::ExitCode};

use futures_util::StreamExt;
use meridian_loop::Loop;
use zbus::{
    Connection, MessageStream,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
};

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    log();
    // The one set of ciphers TLS here uses, to servers and over HTTP alike.
    let _ = rustls::crypto::ring::default_provider().install_default();
    // Tests keep the records in a folder of their own.
    let folder = std::env::var_os("MERIDIAN_RECORDS_DIR").map_or_else(store::folder, PathBuf::from);
    let store = match store::Store::open(&folder) {
        Ok(store) => store,
        Err(error) => {
            tracing::error!("cannot open the records in {}: {error:?}", folder.display());
            return ExitCode::FAILURE;
        }
    };
    let mut main_loop = match Loop::new() {
        Ok(main_loop) => main_loop,
        Err(error) => {
            tracing::error!("no main loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = meridian_loop::quit_on_termination() {
        tracing::warn!("SIGTERM ends the records where they stand: {error}");
    }
    meridian_loop::spawn(async move {
        if let Err(error) = serve(store).await {
            tracing::error!("cannot put the records on the bus: {error}");
        }
        meridian_loop::quit();
    });
    if let Err(error) = main_loop.run() {
        tracing::error!("the main loop failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn serve(store: store::Store) -> zbus::Result<()> {
    let session = Connection::session().await?;
    // Read from now on, so that no call made once the name is taken is
    // missed.
    let calls = MessageStream::from(&session);
    // Who calls is asked over a connection with no stream on it: a
    // connection stops reading while one of its streams is full, and the
    // calls queue up while the first caller is asked about.
    let lookup = Connection::session().await?;
    let _records = bus::Records::serve(&session, &lookup, calls, store).await?;
    let bus = DBusProxy::new(&session).await?;
    let mut lost = bus
        .receive_name_lost_with_args(&[(0, meridian_records::NAME)])
        .await?;
    // Asked of the bus itself: the connection's own asking expects an
    // object server, and the calls here are read without one.
    let name = zbus::names::WellKnownName::try_from(meridian_records::NAME)?;
    let reply = bus
        .request_name(name, RequestNameFlags::DoNotQueue.into())
        .await?;
    if !matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        tracing::info!("{} is already served", meridian_records::NAME);
        return Ok(());
    }
    meridian_watchdog::ready();
    lost.next().await;
    Ok(())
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
