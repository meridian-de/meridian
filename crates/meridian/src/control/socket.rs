use std::{
    io::{self, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};

use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic};
use tracing::{debug, warn};

use super::{Reply, Response, text};
use crate::state::State;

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
        let connections = handle.clone();
        handle
            .insert_source(
                Generic::new(listener, Interest::READ, Mode::Level),
                move |_, listener, _| {
                    loop {
                        match listener.accept() {
                            Ok((stream, _)) => accept(stream, &connections),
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
    let inserted = handle.insert_source(
        Generic::new(stream, Interest::READ, Mode::Level),
        move |_, stream, state| {
            let mut chunk = [0; 4096];
            let mut reader: &UnixStream = stream;
            // A client may write its requests and hang up at once, and
            // those are still run.
            let hung_up = loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break true,
                    Ok(count) => pending.extend_from_slice(&chunk[..count]),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => break false,
                    Err(_) => break true,
                }
            };
            while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let line = String::from_utf8_lossy(&line[..end]).into_owned();
                debug!(request = line.as_str(), "control");
                let Ok(writer) = reader.try_clone() else {
                    return Ok(PostAction::Remove);
                };
                run_line(state, &line, writer);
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

fn run_line(state: &mut State, line: &str, writer: UnixStream) {
    let send = move |mut writer: UnixStream, response: serde_json::Value| {
        let mut bytes = response.to_string().into_bytes();
        bytes.push(b'\n');
        // A client that stopped reading loses its answer.
        let _ = writer.write_all(&bytes);
    };
    let line = match text::parse(&text::split(line)) {
        Ok(line) => line,
        Err(message) => {
            send(writer, text::encode(&Response::Error(message)));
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
        let writer = writer.try_clone();
        state.handle_request(
            request,
            Reply::new(move |response| {
                let Ok(writer) = writer else { return };
                let answer = match (response, png) {
                    (Response::Screenshot(image), Some(path)) => match image.write_png(&path) {
                        Ok(()) => serde_json::json!({ "ok": true, "path": path }),
                        Err(error) => {
                            text::encode(&Response::Error(format!("{}: {error}", path.display())))
                        }
                    },
                    (response, _) => text::encode(&response),
                };
                send(writer, answer);
            }),
        );
    }
}
