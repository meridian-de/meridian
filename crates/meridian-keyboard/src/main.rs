//! meridian-keyboard: the on-screen keyboard. Meridian shows it when a text
//! field wants it and fades it out again; it types into the field through the
//! input method, and as keys where there is none. With `--login-screen` it
//! is the login screen's: dark and along the bottom, as the screen is.

mod clipboard;
mod emoji;
mod kept;
mod keys;
mod layout;
mod seat;

fn main() -> glib::ExitCode {
    meridian_malloc::share_arenas();
    log();
    meridian_i18n::init();
    let Some(seat) = seat::Seat::connect() else {
        return glib::ExitCode::FAILURE;
    };
    let display = match meridian_toolkit::Display::connect() {
        Ok(display) => display,
        Err(error) => {
            tracing::error!("{error}");
            return glib::ExitCode::FAILURE;
        }
    };
    let login_screen = std::env::args().any(|argument| argument == "--login-screen");
    if !login_screen {
        clipboard::own_name();
    }
    let _keys = meridian_toolkit::App::new(&display, |sender| {
        keys::Keys::new(&display, seat, sender, login_screen)
    });
    meridian_watchdog::ready();
    display.run();
    glib::ExitCode::FAILURE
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
