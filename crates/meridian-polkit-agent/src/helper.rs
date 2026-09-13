//! A conversation with polkit's helper, which runs PAM as root for one user
//! and one request, and tells polkitd itself when the user proved who they
//! are.
//!
//! The helper is reached through the socket polkitd's systemd unit listens
//! on, or else run as the setuid program. Either way it is sent the user's
//! name, the request's cookie and then the answers to what PAM asks, a line
//! each, and it sends back PAM's prompts and messages, escaped a line each,
//! until SUCCESS or FAILURE.

use std::{cell::Cell, path::Path, rc::Rc};

use gio::{
    DataInputStream, IOStream, OutputStream, Subprocess, SubprocessFlags, UnixSocketAddress,
    prelude::*,
};

const SOCKET: &str = "/run/polkit/agent-helper.socket";
const PROGRAM: &str = "/usr/lib/polkit-1/polkit-agent-helper-1";

/// What the helper tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// PAM asks something, to be shown as typed when `echo`.
    Prompt {
        text: String,
        echo: bool,
    },
    Error(String),
    Info(String),
    /// The helper is done, the user authenticated or not.
    Done(bool),
}

impl Said {
    fn parse(line: &str) -> Self {
        let line = unescape(line);
        let rest = |prefix: &str| line.strip_prefix(prefix).map(str::to_owned);
        if let Some(text) = rest("PAM_PROMPT_ECHO_OFF ") {
            Self::Prompt { text, echo: false }
        } else if let Some(text) = rest("PAM_PROMPT_ECHO_ON ") {
            Self::Prompt { text, echo: true }
        } else if let Some(text) = rest("PAM_ERROR_MSG ") {
            Self::Error(text)
        } else if let Some(text) = rest("PAM_TEXT_INFO ") {
            Self::Info(text)
        } else {
            Self::Done(line.starts_with("SUCCESS"))
        }
    }
}

fn unescape(line: &str) -> String {
    let mut bytes = Vec::with_capacity(line.len());
    let mut rest = line.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        rest = after;
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let Some((&escaped, after)) = rest.split_first() else {
            break;
        };
        rest = after;
        bytes.push(match escaped {
            b'b' => 0x08,
            b'f' => 0x0c,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 0x0b,
            b'0'..=b'7' => {
                let mut value = u32::from(escaped - b'0');
                for _ in 0..2 {
                    match rest.split_first() {
                        Some((&digit @ b'0'..=b'7', after)) => {
                            value = value * 8 + u32::from(digit - b'0');
                            rest = after;
                        }
                        _ => break,
                    }
                }
                value as u8
            }
            other => other,
        });
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// A running helper. Dropping it ends the conversation.
pub struct Helper {
    output: OutputStream,
    far_end: FarEnd,
    over: Rc<Cell<bool>>,
}

enum FarEnd {
    Socket(IOStream),
    Process(Subprocess),
}

impl Helper {
    /// Starts authenticating `user` for the request with `cookie`, calling
    /// `heard` with what the helper says until it is done.
    pub fn start(
        user: &str,
        cookie: &str,
        heard: impl Fn(Said) + 'static,
    ) -> Result<Self, glib::Error> {
        let (input, output, far_end) = if let Some(connection) = connect() {
            let output = connection.output_stream();
            output.write_all(format!("{user}\n").as_bytes(), gio::Cancellable::NONE)?;
            let input = connection.input_stream();
            (input, output, FarEnd::Socket(connection.upcast()))
        } else {
            let process = Subprocess::newv(
                &[PROGRAM.as_ref(), user.as_ref()],
                SubprocessFlags::STDIN_PIPE | SubprocessFlags::STDOUT_PIPE,
            )?;
            let input = process.stdout_pipe().expect("asked for a pipe");
            let output = process.stdin_pipe().expect("asked for a pipe");
            (input, output, FarEnd::Process(process))
        };
        // On stdin, where no one else can read it.
        output.write_all(format!("{cookie}\n").as_bytes(), gio::Cancellable::NONE)?;
        let over = Rc::new(Cell::new(false));
        let listening = Rc::clone(&over);
        let lines = DataInputStream::new(&input);
        glib::spawn_future_local(async move {
            loop {
                let said = match lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
                    Ok(Some(line)) => Said::parse(&line),
                    Ok(None) | Err(_) => Said::Done(false),
                };
                if listening.get() {
                    return;
                }
                let done = matches!(said, Said::Done(_));
                listening.set(done);
                heard(said);
                if done {
                    return;
                }
            }
        });
        Ok(Self {
            output,
            far_end,
            over,
        })
    }

    /// Answers what PAM asked.
    pub fn answer(&self, text: &str) {
        // Written as it is, so that no copy of the password is left behind.
        if let Err(error) = [text.as_bytes(), b"\n"].into_iter().try_for_each(|part| {
            self.output
                .write_all(part, gio::Cancellable::NONE)
                .map(drop)
        }) {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "could not answer polkit's helper: {error}"
            );
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.over.set(true);
        match &self.far_end {
            FarEnd::Socket(connection) => {
                let _ = connection.close(gio::Cancellable::NONE);
            }
            FarEnd::Process(process) => process.send_signal(nix::libc::SIGTERM),
        }
    }
}

fn connect() -> Option<gio::SocketConnection> {
    if !Path::new(SOCKET).exists() {
        return None;
    }
    let address = UnixSocketAddress::new(Path::new(SOCKET));
    SocketClientExt::connect(&gio::SocketClient::new(), &address, gio::Cancellable::NONE)
        .inspect_err(|error| {
            glib::g_warning!(
                crate::LOG_DOMAIN,
                "cannot reach polkit's helper at {SOCKET}, running it instead: {error}"
            );
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_and_messages_are_told_apart() {
        assert_eq!(
            Said::parse("PAM_PROMPT_ECHO_OFF Password: "),
            Said::Prompt {
                text: "Password: ".into(),
                echo: false
            }
        );
        assert_eq!(
            Said::parse("PAM_PROMPT_ECHO_ON Login:"),
            Said::Prompt {
                text: "Login:".into(),
                echo: true
            }
        );
        assert_eq!(
            Said::parse("PAM_ERROR_MSG Account locked"),
            Said::Error("Account locked".into())
        );
        assert_eq!(
            Said::parse("PAM_TEXT_INFO Touch the key"),
            Said::Info("Touch the key".into())
        );
        assert_eq!(Said::parse("SUCCESS"), Said::Done(true));
        assert_eq!(Said::parse("FAILURE"), Said::Done(false));
    }

    #[test]
    fn escapes_are_undone() {
        assert_eq!(
            unescape(r#"a\tb\\c\ncaf\303\251\"d\""#),
            "a\tb\\c\ncafé\"d\""
        );
        assert_eq!(unescape(r"trailing\"), "trailing");
    }
}
