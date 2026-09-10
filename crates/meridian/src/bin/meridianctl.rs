//! Asks the compositor something over its control socket and prints the
//! answer, a line of JSON; `subscribe` goes on printing what it hears.

use std::{
    env,
    ffi::OsString,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    process::ExitCode,
};

const USAGE: &str = "Usage: meridianctl [-s control-socket] request [argument...]";

fn default_socket() -> Option<PathBuf> {
    if let Some(socket) = env::var_os("MERIDIAN_SOCKET") {
        return Some(socket.into());
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    let display = env::var_os("WAYLAND_DISPLAY")?;
    let mut name = OsString::from("meridian-");
    name.push(display);
    name.push(".sock");
    Some(PathBuf::from(runtime).join(name))
}

fn main() -> ExitCode {
    let mut arguments: Vec<String> = env::args().skip(1).collect();
    let socket = if arguments.len() > 1 && arguments[0] == "-s" {
        let socket = PathBuf::from(arguments.remove(1));
        arguments.remove(0);
        Some(socket)
    } else {
        default_socket()
    };
    let (Some(socket), Some(request)) = (socket, arguments.first()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let streaming = request == "subscribe";
    let mut stream = match UnixStream::connect(&socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("cannot reach meridian on {}: {error}", socket.display());
            return ExitCode::from(2);
        }
    };
    if let Err(error) = writeln!(stream, "{}", arguments.join("\x1f")) {
        eprintln!("cannot ask meridian: {error}");
        return ExitCode::from(2);
    }
    let mut status = None;
    let mut out = std::io::stdout().lock();
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else {
            break;
        };
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            break;
        }
        if status.is_none() {
            status = Some(u8::from(!line.starts_with(r#"{"ok":true"#)));
            if !streaming {
                break;
            }
        }
    }
    ExitCode::from(status.unwrap_or(2))
}
