//! meridian-daemon: the session's sound, the desktop's sounds and the
//! displays' brightness on D-Bus, as org.meridian.Daemon, for the top bar,
//! the keys and the shell. D-Bus starts it when first asked.

mod audio;
mod brightness;
mod ddc;
mod external;
mod levels;
mod mixer;
mod picture;
mod sounds;
mod streamed;

use std::process::ExitCode;

use futures_util::StreamExt;
use zbus::{
    Connection,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
};

use meridian_loop::Loop;

use crate::{audio::Audio, brightness::Brightness};

const NAME: &str = "org.meridian.Daemon";

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    log();
    pipewire::init();
    let mut main_loop = match Loop::new() {
        Ok(main_loop) => main_loop,
        Err(error) => {
            tracing::error!("no main loop: {error}");
            return ExitCode::FAILURE;
        }
    };
    meridian_loop::spawn(async {
        if let Err(error) = serve().await {
            tracing::warn!("not on the bus: {error}");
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
        .inspect_err(|error| tracing::info!("no system bus: {error}"))
        .ok();
    let _brightness = Brightness::serve(&session, system.as_ref())
        .await
        .inspect_err(|error| tracing::warn!("no brightness: {error}"));
    let _audio = Audio::serve(&session, system.as_ref())
        .await
        .inspect_err(|error| tracing::warn!("no sound: {error}"));
    let bus = DBusProxy::new(&session).await?;
    let mut lost = bus.receive_name_lost_with_args(&[(0, NAME)]).await?;
    let reply = session
        .request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into())
        .await;
    match reply {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => {
            tracing::info!("{NAME} is already served");
            return Ok(());
        }
        Err(error) => return Err(error),
    }
    let mut heart = meridian_watchdog::Heart::start();
    if let Some(every) = heart.every() {
        meridian_loop::every(every, move || heart.beat()).keep();
    }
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
