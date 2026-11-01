use std::{
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    thread,
};

use calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic};
use tracing::{debug, warn};

use super::{EVENT_KINDS, Reply, Response, Subscriber, text};
use crate::state::State;

/// The longest request line taken: a connection sending a longer one is
/// closed so the compositor bounds memory per connection.
const MOST_LINE: usize = 1 << 20;
/// The most read from a connection at a time, so one whose writer keeps
/// it full lets the rest of the session go on between reads.
const READ_AT_A_TIME: usize = 64 << 10;

#[derive(Debug)]
pub(crate) struct ControlSocket {
    path: PathBuf,
}

impl ControlSocket {
    pub fn listen(path: &Path, handle: &LoopHandle<'static, State>) -> io::Result<Self> {
        // One left behind by a Meridian that crashed would refuse the bind.
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        handle
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                // Uses the state's loop handle instead of owning one: a handle
                // held by a source of its loop would keep the loop alive.
                |_, listener, state: &mut State| {
                    loop {
                        match listener.accept() {
                            Ok((stream, _)) => accept(stream, &state.loop_handle),
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                            Err(error) => return Err(error),
                        }
                    }
                    Ok(PostAction::Continue)
                },
            )
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(Self {
            path: path.to_owned(),
        })
    }
}

impl Drop for ControlSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn accept(stream: UnixStream, handle: &LoopHandle<'static, State>) {
    if let Err(error) = stream.set_nonblocking(true) {
        warn!("control connection refused: {error}");
        return;
    }
    let mut pending = Vec::new();
    // How much of `pending` is known to hold no end of line.
    let mut searched = 0;
    let inserted = handle.insert_source(
        Generic::new(stream, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut chunk = [0; 4096];
            let mut reader: &UnixStream = stream;
            let mut read = 0;
            // A client may write its requests and hang up at once, and
            // those are still run.
            let hung_up = loop {
                if read >= READ_AT_A_TIME {
                    break false;
                }
                match reader.read(&mut chunk) {
                    Ok(0) => break true,
                    Ok(count) => {
                        pending.extend_from_slice(&chunk[..count]);
                        read += count;
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break false,
                    Err(_) => break true,
                }
            };
            while let Some(end) = pending[searched..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map(|at| searched + at)
            {
                searched = 0;
                let line: Vec<u8> = pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).into_owned();
                debug!(request = line.as_str(), "control");
                let Ok(writer) = reader.try_clone() else {
                    return Ok(PostAction::Remove);
                };
                run_line(state, &line, writer);
            }
            searched = pending.len();
            if pending.len() > MOST_LINE {
                warn!(
                    "control connection closed: a request over {MOST_LINE} bytes, {} so far",
                    pending.len()
                );
                return Ok(PostAction::Remove);
            }
            Ok(if hung_up {
                PostAction::Remove
            } else {
                PostAction::Continue
            })
        },
    );
    if let Err(error) = inserted {
        warn!("control connection refused: {error}");
    }
}

fn send(mut writer: UnixStream, response: &serde_json::Value) {
    let mut bytes = response.to_string().into_bytes();
    bytes.push(b'\n');
    // A client that stopped reading loses its answer.
    let _ = writer.write_all(&bytes);
}

fn subscribe(state: &mut State, kinds: &[&str], writer: UnixStream) {
    let (with_state, kinds): (Vec<&str>, Vec<&str>) =
        kinds.iter().partition(|&&kind| kind == "--state");
    let kinds: Vec<String> = kinds.into_iter().map(str::to_owned).collect();
    if let Some(unknown) = kinds
        .iter()
        .find(|kind| !EVENT_KINDS.contains(&kind.split(':').next().unwrap_or_default()))
    {
        let known = EVENT_KINDS.join(", ");
        send(
            writer,
            &text::encode(&Response::error(format!(
                "no events {unknown}: there are {known}"
            ))),
        );
        return;
    }
    let Ok(mut events) = writer.try_clone() else {
        return;
    };
    let mut subscriber = Subscriber::new(kinds, move |event| {
        let mut line = serde_json::to_vec(event).unwrap_or_default();
        line.push(b'\n');
        events.write_all(&line).is_ok()
    });
    send(writer, &text::encode(&Response::Done));
    if !with_state.is_empty() {
        for event in state.events_of_now() {
            subscriber.tell(&event);
        }
    }
    state.subscribers.push(subscriber);
}

fn run_line(state: &mut State, line: &str, writer: UnixStream) {
    let line = line.replace(text::NEWLINE, "\n");
    let words = text::split(&line);
    if let Some((&"event", kinds)) = words.split_first() {
        subscribe(state, kinds, writer);
        return;
    }
    let parsed = text::parse(&words, &|matching| state.windows_matching(matching));
    let line = match parsed {
        Ok(line) => line,
        Err(error) => {
            send(writer, &text::encode(&Response::Error(error.to_string())));
            return;
        }
    };
    let png = line.png;
    let mut requests = line.requests.into_iter().peekable();
    while let Some(request) = requests.next() {
        if requests.peek().is_some() {
            state.handle_request(request, Reply::new(|_| {}));
            continue;
        }
        let png = png.clone();
        let Ok(asker) = writer.try_clone() else {
            return;
        };
        let writer = writer.try_clone();
        state.handle_request(
            request,
            Reply::on(asker, move |response| {
                let Ok(writer) = writer else { return };
                match (response, png) {
                    // Encoding a picture of a large display takes long
                    // enough to hold everything else up.
                    (Response::Screenshot { image, frame }, Some(text::Png { path, small })) => {
                        let written =
                            thread::Builder::new()
                                .name("screenshot".to_owned())
                                .spawn(move || {
                                    let written = if small {
                                        image.write_small_png(&path)
                                    } else {
                                        image.write_png(&path)
                                    };
                                    let answer = match written {
                                        Ok(()) => {
                                            serde_json::json!({ "ok": true, "path": path, "frame": frame })
                                        }
                                        Err(error) => text::encode(&Response::Error(format!(
                                            "{}: {error}",
                                            path.display()
                                        ))),
                                    };
                                    send(writer, &answer);
                                });
                        if let Err(error) = written {
                            warn!("cannot write a screenshot: {error}");
                        }
                    }
                    (response, _) => send(writer, &text::encode(&response)),
                }
            }),
        );
    }
}
