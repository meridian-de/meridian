//! Asking the compositor over its control socket and printing the answer,
//! as text or as a line of JSON. The status is 0 when it went, 1 when
//! meridian said no, 2 when it could not be asked.

use std::{
    env,
    io::{self, BufRead, BufReader, ErrorKind, IsTerminal, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::ExitCode,
};

use meridian::control::NEWLINE;
use serde_json::Value;

use crate::{Client, text};

fn default_socket() -> Option<PathBuf> {
    if let Some(socket) = env::var_os("MERIDIAN_SOCKET") {
        return Some(socket.into());
    }
    let display = env::var_os("WAYLAND_DISPLAY")?;
    meridian::control_socket(&display)
}

pub fn socket(client: &Client) -> Option<PathBuf> {
    client.socket.clone().or_else(default_socket)
}

/// The words of a command line as the compositor reads them: without the
/// options of the command itself, and each `--name=value` as two words.
pub fn words(arguments: &[String]) -> Vec<String> {
    let mut words = Vec::new();
    let mut arguments = arguments.iter();
    while let Some(word) = arguments.next() {
        match word.as_str() {
            "--" => {
                words.extend(arguments.cloned());
                break;
            }
            "-j" | "--json" | "-y" | "--yes" => {}
            "--socket" => {
                arguments.next();
            }
            option if option.starts_with("--socket=") => {}
            option if option.starts_with("--") && option.contains('=') => {
                let (name, value) = option.split_once('=').unwrap_or((option, ""));
                words.extend([name.to_owned(), value.to_owned()]);
            }
            _ => words.push(word.clone()),
        }
    }
    words
}

fn write_line_to(out: &mut impl Write, line: &str) -> io::Result<()> {
    match writeln!(out, "{line}") {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(error),
    }
}

/// Writes `line` to stdout, stopping quietly when a downstream pipe closes.
pub fn print_line(line: &str) {
    if let Err(error) = write_line_to(&mut io::stdout().lock(), line) {
        eprintln!("meridian: cannot write output: {error}");
    }
}

fn tell(client: &Client, noun: &str, line: &str) -> u8 {
    let answer: Value = serde_json::from_str(line).unwrap_or(Value::Null);
    let went = answer["ok"] == true;
    if client.json {
        print_line(line);
    } else if !went {
        eprintln!("meridian: {}", answer["error"].as_str().unwrap_or(line));
    } else if let Some(said) = text::answer(noun, &answer).filter(|said| !said.is_empty()) {
        print_line(&said);
    }
    u8::from(!went)
}

/// A refusal of this command's own, told as the compositor's are.
pub fn refuse(client: &Client, noun: &str, error: &str) -> ExitCode {
    let line = serde_json::json!({ "ok": false, "error": error }).to_string();
    ExitCode::from(tell(client, noun, &line))
}

/// Prints an answer this command made up, as one from the compositor.
pub fn answer(client: &Client, noun: &str, answer: &Value) -> ExitCode {
    ExitCode::from(tell(client, noun, &answer.to_string()))
}

fn connect(client: &Client) -> Result<UnixStream, ExitCode> {
    let Some(socket) = socket(client) else {
        eprintln!(
            "meridian: no compositor to ask: MERIDIAN_SOCKET is unset, and so is WAYLAND_DISPLAY or XDG_RUNTIME_DIR"
        );
        return Err(ExitCode::from(2));
    };
    UnixStream::connect(&socket).map_err(|error| {
        eprintln!("cannot reach meridian on {}: {error}", socket.display());
        ExitCode::from(2)
    })
}

fn line(words: &[String]) -> String {
    words.join("\x1f").replace('\n', &NEWLINE.to_string())
}

fn exchange(stream: &UnixStream, requests: &[Vec<String>]) -> std::io::Result<Vec<String>> {
    let mut writer = stream;
    for words in requests {
        writeln!(writer, "{}", line(words))?;
    }
    let mut reader = BufReader::new(stream);
    let mut answers = Vec::new();
    for _ in requests {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        answers.push(line.trim_end().to_owned());
    }
    Ok(answers)
}

/// Asks for what `words` say and prints the answer.
pub fn ask(client: &Client, words: &[String]) -> ExitCode {
    ask_reworded(client, words, |_| ())
}

/// As [`ask`], with the answer changed by `reword` before it is printed.
pub fn ask_reworded(
    client: &Client,
    words: &[String],
    reword: impl FnOnce(&mut Value),
) -> ExitCode {
    let stream = match connect(client) {
        Ok(stream) => stream,
        Err(status) => return status,
    };
    match exchange(&stream, &[words.to_vec()]) {
        Ok(answers) => {
            let line = match serde_json::from_str::<Value>(&answers[0]) {
                Ok(mut answer) => {
                    reword(&mut answer);
                    answer.to_string()
                }
                Err(_) => answers[0].clone(),
            };
            ExitCode::from(tell(client, &words[0], &line))
        }
        Err(error) => {
            eprintln!("cannot ask meridian: {error}");
            ExitCode::from(2)
        }
    }
}

/// The answer to `words` as JSON, for this command's own use.
pub fn query(client: &Client, words: &[&str]) -> Option<Value> {
    let stream = UnixStream::connect(socket(client)?).ok()?;
    let words = words.iter().map(|&word| word.to_owned()).collect();
    let answers = exchange(&stream, &[words]).ok()?;
    serde_json::from_str(&answers[0]).ok()
}

/// `meridian msg`: words sent as they are, or several requests split by
/// semicolons, on one connection, an answer each.
pub fn raw(client: &Client, batch: Option<&str>, words: &[String]) -> ExitCode {
    let requests: Vec<Vec<String>> = match batch {
        Some(batch) => batch
            .split(';')
            .map(|request| request.split_whitespace().map(str::to_owned).collect())
            .filter(|words: &Vec<String>| !words.is_empty())
            .collect(),
        None => vec![words.to_vec()],
    };
    if requests.is_empty() {
        eprintln!("meridian: nothing to ask");
        return ExitCode::from(2);
    }
    let stream = match connect(client) {
        Ok(stream) => stream,
        Err(status) => return status,
    };
    match exchange(&stream, &requests) {
        Ok(answers) => {
            let status = requests
                .iter()
                .zip(&answers)
                .map(|(words, line)| tell(client, &words[0], line))
                .max()
                .unwrap_or(0);
            ExitCode::from(status)
        }
        Err(error) => {
            eprintln!("cannot ask meridian: {error}");
            ExitCode::from(2)
        }
    }
}

/// `meridian event`: goes on printing what the compositor tells, a line
/// each, until it goes or nobody reads.
pub fn follow(client: &Client, words: &[String]) -> ExitCode {
    let stream = match connect(client) {
        Ok(stream) => stream,
        Err(status) => return status,
    };
    let mut writer = &stream;
    if let Err(error) = writeln!(writer, "{}", words.join("\x1f")) {
        eprintln!("cannot ask meridian: {error}");
        return ExitCode::from(2);
    }
    let mut lines = BufReader::new(&stream).lines();
    let Some(Ok(first)) = lines.next() else {
        return ExitCode::from(2);
    };
    let status = tell(client, "event", &first);
    if status != 0 {
        return ExitCode::from(status);
    }
    let mut out = std::io::stdout().lock();
    for line in lines {
        let Ok(line) = line else {
            break;
        };
        let shown = if client.json {
            line
        } else {
            text::event(&serde_json::from_str(&line).unwrap_or(Value::Null))
        };
        if writeln!(out, "{shown}").and_then(|()| out.flush()).is_err() {
            break;
        }
    }
    ExitCode::SUCCESS
}

/// Whether the person at the terminal says yes to `question`; no without
/// one.
pub fn confirm(question: &str) -> bool {
    let input = std::io::stdin();
    if !input.is_terminal() {
        eprintln!("meridian: {question} Not without --yes, with no terminal to ask at");
        return false;
    }
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    input.read_line(&mut answer).is_ok() && matches!(answer.trim(), "y" | "Y" | "yes")
}

/// The display the pointer is on, as the compositor says.
pub fn pointer_output(socket: &Path) -> Option<String> {
    let stream = UnixStream::connect(socket).ok()?;
    let answers = exchange(&stream, &[vec!["output".to_owned()]]).ok()?;
    let answer: Value = serde_json::from_str(&answers[0]).ok()?;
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

    fn line(words: &str) -> Vec<String> {
        words.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_command_s_own_options_stay_behind() {
        assert_eq!(
            words(&line("window -j focus --socket /run/x.sock 3")),
            line("window focus 3")
        );
        assert_eq!(
            words(&line("workspace go 2 --output=DP-1 --json")),
            line("workspace go 2 --output DP-1")
        );
        assert_eq!(words(&line("quit --yes")), line("quit"));
        assert_eq!(
            words(&line("input type -- -j stays")),
            line("input type -j stays")
        );
    }

    #[test]
    fn write_line_to_ignores_broken_pipe_and_propagates_other_errors() {
        struct Failing(ErrorKind);
        impl Write for Failing {
            fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
                Err(io::Error::from(self.0))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        assert!(write_line_to(&mut Failing(ErrorKind::BrokenPipe), "ok").is_ok());
        let err = write_line_to(&mut Failing(ErrorKind::PermissionDenied), "ok")
            .expect_err("non-BrokenPipe error propagates");
        assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    }
}
