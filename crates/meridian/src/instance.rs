use std::{
    io,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{self, JoinHandle},
};

use anyhow::Context;
use calloop::{
    EventLoop,
    channel::{self, Event},
};

use crate::{
    Config,
    control::{self, ControlSocket, Reply, Request, Response, Subscriber},
    settings::Desktop,
    state::State,
    x11::X11Display,
};

#[derive(Debug, thiserror::Error)]
#[error("Vulkan's validation layers found {0} errors in how the compositor drew")]
struct Misdrawn(usize);

enum Message {
    Request(Request, mpsc::Sender<Response>),
    Connect(UnixStream),
    Desktop(Box<Desktop>),
    Subscribe(Vec<String>, mpsc::Sender<control::Event>),
}

/// Meridian running on a thread of its own, with no Wayland socket: clients
/// connect through [`Instance::connect`]. It listens for commands on its
/// control socket when the config names one. Stops when dropped.
pub struct Instance {
    sender: channel::Sender<Message>,
    thread: Option<JoinHandle<anyhow::Result<()>>>,
    x11: Option<(String, PathBuf)>,
}

impl Instance {
    /// # Errors
    /// When the compositor cannot start, with why.
    pub fn start(config: Config) -> anyhow::Result<Self> {
        let (started, starting) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("meridian".to_owned())
            .spawn(move || {
                let setup = || -> anyhow::Result<_> {
                    let mut event_loop = EventLoop::try_new().context("creating the event loop")?;
                    let mut state = State::new(&config, &mut event_loop, false)?;
                    if config.x11 {
                        state.open_x11();
                    }
                    if let Some(path) = &config.control_socket {
                        state.control = Some(
                            ControlSocket::listen(path, &event_loop.handle())
                                .with_context(|| format!("listening on {}", path.display()))?,
                        );
                    }
                    let (sender, receiver) = channel::channel();
                    event_loop
                        .handle()
                        .insert_source(receiver, |event, (), state: &mut State| match event {
                            Event::Msg(Message::Request(request, answer)) => {
                                state.handle_request(
                                    request,
                                    Reply::new(move |response| {
                                        let _ = answer.send(response);
                                    }),
                                );
                            }
                            Event::Msg(Message::Connect(stream)) => state.add_client(stream),
                            Event::Msg(Message::Desktop(desktop)) => state.apply_desktop(*desktop),
                            Event::Msg(Message::Subscribe(kinds, events)) => {
                                state.subscribers.push(Subscriber::new(kinds, move |event| {
                                    events.send(event.clone()).is_ok()
                                }));
                            }
                            Event::Closed => state.stop(),
                        })
                        .map_err(|error| anyhow::anyhow!("listening for requests: {error}"))?;
                    Ok((event_loop, state, sender))
                };
                match setup() {
                    Ok((mut event_loop, mut state, sender)) => {
                        let x11 = state.x11_display.as_ref().map(|display: &X11Display| {
                            (display.name(), display.authority().to_owned())
                        });
                        let _ = started.send(Ok((sender, x11)));
                        let ran = state.run(&mut event_loop);
                        state.remember_window_sizes();
                        let errors = state.backend.gpu().renderer.device().validation_errors();
                        ran.and_then(|()| {
                            if errors == 0 {
                                Ok(())
                            } else {
                                Err(Misdrawn(errors).into())
                            }
                        })
                    }
                    Err(error) => {
                        let _ = started.send(Err(error));
                        Ok(())
                    }
                }
            })
            .context("starting the compositor thread")?;
        let (sender, x11) = starting
            .recv()
            .context("the compositor thread died starting")??;
        Ok(Self {
            sender,
            thread: Some(thread),
            x11,
        })
    }

    /// The X11 display it holds, as `DISPLAY` names it.
    pub fn x11_display(&self) -> Option<&str> {
        self.x11.as_ref().map(|(display, _)| display.as_str())
    }

    /// The Xauthority file of the X11 display's cookie, as `XAUTHORITY`
    /// names it.
    pub fn x11_authority(&self) -> Option<&Path> {
        self.x11.as_ref().map(|(_, authority)| authority.as_path())
    }

    /// Asks the compositor, and waits for the answer.
    pub fn request(&self, request: Request) -> Response {
        self.ask(request)
            .recv()
            .unwrap_or_else(|_| Response::error("the compositor has stopped"))
    }

    /// Asks the compositor, for the answer to come later; asked before
    /// what is asked after it.
    pub fn ask(&self, request: Request) -> mpsc::Receiver<Response> {
        let (answer, answered) = mpsc::channel();
        let _ = self.sender.send(Message::Request(request, answer));
        answered
    }

    /// Hears of what happens of `kinds`, as `meridian event` names them;
    /// of everything with none named.
    pub fn subscribe(&self, kinds: &[&str]) -> mpsc::Receiver<control::Event> {
        let (events, heard) = mpsc::channel();
        let kinds = kinds.iter().map(|&kind| kind.to_owned()).collect();
        let _ = self.sender.send(Message::Subscribe(kinds, events));
        heard
    }

    /// Changes the settings, as the session changing them would.
    pub fn change_settings(&self, desktop: Desktop) {
        let _ = self.sender.send(Message::Desktop(Box::new(desktop)));
    }

    /// A connection to the compositor for a Wayland client.
    ///
    /// # Errors
    /// When no socket pair can be made, or the compositor has stopped.
    pub fn connect(&self) -> io::Result<UnixStream> {
        let (client, server) = UnixStream::pair()?;
        self.add_client(server)?;
        Ok(client)
    }

    /// Takes `stream` as a Wayland client's connection, such as one
    /// accepted on a socket of the caller's.
    ///
    /// # Errors
    /// When the compositor has stopped.
    pub fn add_client(&self, stream: UnixStream) -> io::Result<()> {
        self.sender
            .send(Message::Connect(stream))
            .map_err(|_| io::Error::other("the compositor has stopped"))
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.request(Request::Quit);
        if let Some(thread) = self.thread.take() {
            match thread.join() {
                Ok(Err(error)) => match error.downcast_ref::<Misdrawn>() {
                    Some(misdrawn) if !thread::panicking() => panic!("{misdrawn}"),
                    _ => tracing::error!("{error:#}"),
                },
                Err(_) => tracing::error!("the compositor thread panicked"),
                Ok(Ok(())) => {}
            }
        }
    }
}
