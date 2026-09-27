//! `meridian msg`: asks the compositor something over its control socket and
//! prints the answer, a line of JSON; `subscribe` goes on printing what it
//! hears. `brightness` is asked of meridian-daemon instead.

use std::{
    env,
    ffi::OsString,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::ExitCode,
};

use crate::brightness::{self, Failure};

const USAGE: &str = "Usage: meridian msg [-s SOCKET] ACTION [ARGUMENT...]
meridian msg --help lists the actions.";
pub const HELP: &str = "\
Usage: meridian msg [-s SOCKET] ACTION [ARGUMENT...]

Asks the compositor of this session over its control socket, found from
MERIDIAN_SOCKET or the Wayland display unless given with -s, and prints the
answer as a line of JSON. The status is 0 when it went, 1 when meridian said
no, 2 when it could not be asked.

Windows, by the id `windows` gives:
  windows                           every window
  focus ID                          give it the keyboard, raising it
  close ID                          ask it to close
  maximize|minimize|fullscreen ID [on|off|toggle]
  above|sticky ID [on|off|toggle]   keep it on top, or on every workspace
  move ID X Y                       put it at X, Y
  resize ID WIDTH HEIGHT            make it that large
  move-to-workspace ID NUMBER       take it to a workspace, counted from 1

The desktop:
  outputs                           every display
  layers                            every layer surface: panels, docks,
                                    wallpapers
  workspaces [NUMBER]               how many there are, or go to one
  keyboard-layouts [next|prev|NUMBER]
                                    the layouts and the active one, or
                                    switch to another
  overview [on|off|toggle]          show or leave the overview, or say how it is
  screenshot [--output NAME | --window ID] FILE
                                    write the screen, a display or a window
                                    to a PNG
  subscribe [EVENT...]              go on printing what happens, a line each;
                                    window, or open, close, focus or title
  brightness [set|up|down] [current|all|DISPLAY] [LEVEL]
                                    the displays' brightness, from 0 to 1 or
                                    in percent, 50%
  brightness osd LEVEL              show a level without setting it

Input, as if from a device:
  pointer move X Y | move-by DX DY | scroll DX DY
  pointer button left|right|middle|CODE [press|release|click]
  key KEYSYM [press|release|tap]
  type TEXT

Waiting:
  wait window TEXT [MILLISECONDS]   until a window whose app id or title has
                                    TEXT is drawn
  wait idle [MILLISECONDS]          until nothing is left to draw

Sessions without seats:
  plug                              add a display
  unplug NAME                       take one away
  quit                              end the session
";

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

/// Asks for what `words` say, after `meridian msg`.
pub fn run(words: &[String]) -> ExitCode {
    let mut words = words.to_vec();
    let socket = if words.len() > 1 && matches!(words[0].as_str(), "-s" | "--socket") {
        let socket = PathBuf::from(words.remove(1));
        words.remove(0);
        Some(socket)
    } else {
        default_socket()
    };
    if matches!(
        words.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if words.first().map(String::as_str) == Some("brightness") {
        let current = socket.as_deref().and_then(pointer_output);
        return match brightness::run(&words[1..], current.as_deref()) {
            Ok(answer) => {
                println!("{answer}");
                ExitCode::SUCCESS
            }
            Err(Failure::Usage(usage)) => {
                eprintln!("{usage}");
                ExitCode::from(2)
            }
            Err(Failure::Failed(error)) => {
                println!("{}", serde_json::json!({ "ok": false, "error": error }));
                ExitCode::from(1)
            }
        };
    }
    let (Some(socket), Some(request)) = (socket, words.first()) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    // Which events a subscriber prints; all when none are named.
    let events = if request == "subscribe" {
        Some(words.split_off(1))
    } else {
        None
    };
    let mut stream = match UnixStream::connect(&socket) {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("cannot reach meridian on {}: {error}", socket.display());
            return ExitCode::from(2);
        }
    };
    if let Err(error) = writeln!(stream, "{}", words.join("\x1f")) {
        eprintln!("cannot ask meridian: {error}");
        return ExitCode::from(2);
    }
    let mut status = None;
    let mut out = std::io::stdout().lock();
    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else {
            break;
        };
        let answer = status.is_none();
        if (answer || events.as_deref().is_none_or(|events| wanted(&line, events)))
            && writeln!(out, "{line}").and_then(|()| out.flush()).is_err()
        {
            break;
        }
        if answer {
            let went = serde_json::from_str::<serde_json::Value>(&line)
                .is_ok_and(|answer| answer["ok"] == true);
            status = Some(u8::from(!went));
            if events.is_none() {
                break;
            }
        }
    }
    ExitCode::from(status.unwrap_or(2))
}

fn wanted(line: &str, events: &[String]) -> bool {
    if events.is_empty() {
        return true;
    }
    let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    ["event", "change"].into_iter().any(|field| {
        event[field]
            .as_str()
            .is_some_and(|name| events.iter().any(|wanted| wanted == name))
    })
}

fn pointer_output(socket: &Path) -> Option<String> {
    let mut stream = UnixStream::connect(socket).ok()?;
    writeln!(stream, "outputs").ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    let answer: serde_json::Value = serde_json::from_str(&line).ok()?;
    answer["outputs"]
        .as_array()?
        .iter()
        .find(|output| output["pointer"] == true)
        .and_then(|output| output["name"].as_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_picked_by_kind_or_change() {
        let focus = r#"{"event":"window","change":"focus","window":{}}"#;
        let events = |names: &[&str]| -> Vec<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        assert!(wanted(focus, &events(&[])));
        assert!(wanted(focus, &events(&["window"])));
        assert!(wanted(focus, &events(&["open", "focus"])));
        assert!(!wanted(focus, &events(&["close"])));
    }
}
