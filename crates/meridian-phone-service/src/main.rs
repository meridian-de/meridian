//! meridian-phone: rings, answers and takes text messages in for the
//! session through `ModemManager`, with no app open, and answers for the
//! phone on the session bus as org.meridian.Phone. Without a modem it waits
//! for one.

mod locked;
mod modem;
mod notices;
mod phone;
mod sound;

use std::process::ExitCode;

use futures_util::StreamExt;
use meridian_loop::Loop;
use zbus::{
    Connection, MessageStream,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
};

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    log();
    let mut main_loop = match Loop::new() {
        Ok(main_loop) => main_loop,
        Err(error) => {
            tracing::error!("no main loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(error) = meridian_loop::quit_on_termination() {
        tracing::warn!("SIGTERM ends the phone where it stands: {error}");
    }
    meridian_loop::spawn(async {
        if let Err(error) = serve().await {
            tracing::error!("cannot put the phone on the bus: {error}");
        }
        meridian_loop::quit();
    });
    if let Err(error) = main_loop.run() {
        tracing::error!("the main loop failed: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

async fn serve() -> zbus::Result<()> {
    let session = Connection::session().await?;
    let system = Connection::system()
        .await
        .inspect_err(|error| tracing::warn!("no system bus to find a modem on: {error}"))
        .ok();
    // Read from now on, so that no call made once the name is taken is
    // missed.
    let calls = MessageStream::from(&session);
    // Who calls is asked over a connection with no stream on it: a
    // connection stops reading while one of its streams is full, and the
    // calls queue up while the first caller is asked about.
    let lookup = Connection::session().await?;
    let _phone = phone::Phone::serve(&session, &lookup, system, calls).await?;
    let bus = DBusProxy::new(&session).await?;
    let mut lost = bus
        .receive_name_lost_with_args(&[(0, meridian_phone::NAME)])
        .await?;
    // Asked of the bus itself: the connection's own asking expects an
    // object server, and the calls here are read without one.
    let name = zbus::names::WellKnownName::try_from(meridian_phone::NAME)?;
    let reply = bus
        .request_name(name, RequestNameFlags::DoNotQueue.into())
        .await?;
    if !matches!(
        reply,
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner
    ) {
        tracing::info!("{} is already served", meridian_phone::NAME);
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
