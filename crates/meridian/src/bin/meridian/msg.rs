//! `meridian msg`: asks the compositor something over its control socket and
//! prints the answer, as text or as a line of JSON; `subscribe` goes on
//! printing what it hears. `brightness` is asked of meridian-daemon instead.

use std::{
    env,
    ffi::OsString,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::Value;

use crate::{
    brightness::{self, Failure},
    text,
};

const USAGE: &str = "Usage: meridian msg [-s SOCKET] [-j] ACTION [ARGUMENT...]
meridian msg --help lists the actions.";
pub const HELP: &str = "\
Usage: meridian msg [-s SOCKET] [-j] ACTION [ARGUMENT...]

Asks the compositor of this session over its control socket, found from
MERIDIAN_SOCKET or the Wayland display unless given with -s, and prints the
answer: as text, or with -j or --json as a line of JSON. The status is 0
when it went, 1 when meridian said no, 2 when it could not be asked.

Windows, by the id `windows` gives:
  windows                           every window
  focus ID                          give it the keyboard, raising it
  close ID                          ask it to close
  maximize|minimize|fullscreen ID [on|off|toggle]
  above|sticky ID [on|off|toggle]   keep it on top, or on every workspace
  move ID X Y                       put it at X, Y
  resize ID WIDTH HEIGHT            make it that large
  move-to-workspace ID NUMBER       take it to a workspace of its display,
                                    counted from 1

The desktop:
  outputs                           every display
  layers                            every layer surface: panels, docks,
                                    wallpapers
  color                             the colour of the pixel clicked next,
                                    as #rrggbb; Escape or another button
                                    gives up
  workspaces [NUMBER]               how many there are on the pointer's
                                    display, or go to one
  keyboard-layouts [next|prev|NUMBER]
                                    the layouts and the active one, or
                                    switch to another
  overview [on|off|toggle]          show or leave the overview, or say how it is
  screenshot [--output NAME | --window ID | --window-at X Y] FILE
                                    write the screen, a display or a window
                                    to a PNG; the window at a point of the
                                    layout alone, with its shadow
  subscribe [EVENT...]              go on printing what happens, a line each;
                                    window, or open, close, focus or title
  brightness [set|up|down] [current|all|DISPLAY] [LEVEL]
                                    the displays' brightness, from 0 to 1 or
                                    in percent, 50%
  brightness osd LEVEL              show a level without setting it

Input, as if from a device:
  pointer move X Y | move-by DX DY | scroll DX DY
  pointer button left|right|middle|CODE [press|release|click]
  pointer swipe FINGERS DX DY | pinch FINGERS SCALE DEGREES
  pointer swipe-begin FINGERS | swipe-by DX DY | swipe-end | swipe-cancel
  pointer scroll-fingers DX DY | scroll-lifted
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
    let (mut socket, mut json) = (None, false);
    loop {
        match words.first().map(String::as_str) {
            Some("-s" | "--socket") if words.len() > 1 => {
                socket = Some(PathBuf::from(words.remove(1)));
                words.remove(0);
            }
            Some("-j" | "--json") => {
                json = true;
                words.remove(0);
            }
            _ => break,
        }
    }
    let socket = socket.or_else(default_socket);
    if matches!(
        words.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let tell = |request: &str, line: &str| -> u8 {
        let answer: Value = serde_json::from_str(line).unwrap_or(Value::Null);
        let went = answer["ok"] == true;
        if json {
            println!("{line}");
        } else if !went {
            eprintln!("meridian: {}", answer["error"].as_str().unwrap_or(line));
        } else if let Some(said) = text::answer(request, &answer) {
            println!("{said}");
        }
        u8::from(!went)
    };
    if words.first().map(String::as_str) == Some("brightness") {
        let current = socket.as_deref().and_then(pointer_output);
        return match brightness::run(&words[1..], current.as_deref()) {
            Ok(answer) => ExitCode::from(tell("brightness", &answer)),
            Err(Failure::Usage(usage)) => {
                eprintln!("{usage}");
                ExitCode::from(2)
            }
            Err(Failure::Failed(error)) => ExitCode::from(tell(
                "brightness",
                &serde_json::json!({ "ok": false, "error": error }).to_string(),
            )),
        };
    }
    let (Some(socket), Some(request)) = (socket, words.first().cloned()) else {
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
        let Some(events) = &events.as_ref().filter(|_| status.is_some()) else {
            status = Some(tell(&request, &line));
            if events.is_none() || status != Some(0) {
                break;
            }
            continue;
        };
        if !wanted(&line, events) {
            continue;
        }
        let shown = if json {
            line
        } else {
            text::event(&serde_json::from_str(&line).unwrap_or(Value::Null))
        };
        if writeln!(out, "{shown}").and_then(|()| out.flush()).is_err() {
            break;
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
