//! `meridian applet`: for writing applets. A folder checked for what keeps
//! its applet from working, an instance's program started again or its log
//! shown, and a program run outside the bar, printing what it would show
//! while events are typed to it.

use std::{
    fmt::Write as _,
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, ExitCode, Stdio},
};

use calloop::signals::{Signal, Signals};
use clap::{Args, Subcommand, ValueEnum, ValueHint};
use meridian_applets::{
    check, folders, instances_anywhere, kind,
    program::{self, FEATURES, Manifest, PROTOCOL, RESTART_ACTION},
};
use meridian_config::{Store, groups};
use serde_json::{Map, Value, json};

/// The longest line read from a program, as the shell reads them; one
/// longer is passed over.
const LONGEST_LINE: usize = 1 << 20;
const SHOWN: [&str; 9] = [
    "icon",
    "label",
    "label_room",
    "tooltip",
    "urgent",
    "menu",
    "card",
    "notify",
    "instance",
];

#[derive(Debug, Args)]
pub struct AppletCommand {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Debug, Subcommand)]
enum Verb {
    /// Tells what keeps the applet in a folder from working as its
    /// manifest says, or that nothing does.
    Check {
        #[arg(value_hint = ValueHint::DirPath, default_value = ".")]
        folder: PathBuf,
    },
    /// Starts the program of an instance placed again, as Restart in its
    /// menu does.
    Restart { instance: String },
    /// What the program of an instance wrote to its standard error, from
    /// the journal; words after it go to journalctl, as -f to follow.
    Log {
        instance: String,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        journalctl: Vec<String>,
    },
    /// Runs the applet in a folder outside the bar, printing what each line
    /// it writes would show. Events are typed a line each: as JSON, or as
    /// their name and key=value words, `menu id=refresh`; Ctrl+D closes its
    /// input.
    Run {
        #[arg(value_hint = ValueHint::DirPath, default_value = ".")]
        folder: PathBuf,
        /// Where it runs as if placed.
        #[arg(long, value_enum, default_value_t = Place::Panel)]
        place: Place,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Place {
    Panel,
    Dock,
}

impl Place {
    fn word(self) -> &'static str {
        match self {
            Self::Panel => "panel",
            Self::Dock => "dock",
        }
    }
}

pub fn run(command: &AppletCommand) -> ExitCode {
    let done = match &command.verb {
        Verb::Check { folder } => check_folder(folder),
        Verb::Restart { instance } => restart(instance),
        Verb::Log {
            instance,
            journalctl,
        } => log(instance, journalctl),
        Verb::Run { folder, place } => run_outside(folder, *place),
    };
    done.unwrap_or_else(|error| {
        eprintln!("meridian: {error}");
        ExitCode::FAILURE
    })
}

#[derive(Debug, thiserror::Error)]
enum Failure {
    #[error("no applet {0} is placed")]
    NotPlaced(String),
    #[error("{0} comes with the shell and runs in it")]
    BuiltIn(String),
    #[error("the shell is not running")]
    NoShell,
    #[error("cannot ask the shell: {0}")]
    Bus(zbus::Error),
    #[error("cannot run journalctl: {0}")]
    Journal(std::io::Error),
    #[error(transparent)]
    Manifest(#[from] program::ManifestError),
    #[error("cannot run {}: {error}", .exec.display())]
    Spawn {
        exec: PathBuf,
        error: std::io::Error,
    },
    #[error("cannot make the program's folders as {}", .0.display())]
    Folders(PathBuf),
}

fn check_folder(folder: &Path) -> Result<ExitCode, Failure> {
    let faults = check::check(folder);
    if faults.is_empty() {
        let manifest = Manifest::read(folder)?;
        println!("{}: nothing wrong", manifest.id);
        return Ok(ExitCode::SUCCESS);
    }
    for fault in faults {
        println!("{fault}");
    }
    Ok(ExitCode::FAILURE)
}

fn store() -> Store {
    Store::desktop().on(meridian_device::current())
}

fn restart(instance: &str) -> Result<ExitCode, Failure> {
    let store = store();
    let (panel, dock) = (store.get::<groups::Panel>(), store.get::<groups::Dock>());
    if !(instances_anywhere(&panel, &dock).iter()).any(|placed| placed == instance) {
        return Err(Failure::NotPlaced(instance.to_owned()));
    }
    if !kind(instance).contains('/') {
        return Err(Failure::BuiltIn(instance.to_owned()));
    }
    let arguments = (
        RESTART_ACTION,
        vec![zbus::zvariant::Value::from(instance)],
        std::collections::HashMap::<String, zbus::zvariant::Value<'_>>::new(),
    );
    let shell = zbus::blocking::Connection::session().and_then(|bus| {
        zbus::blocking::proxy::Builder::<zbus::blocking::Proxy<'_>>::new(&bus)
            .destination("org.meridian.Shell")?
            .path("/org/meridian/Shell")?
            .interface("org.gtk.Actions")?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
    });
    shell
        .and_then(|shell| {
            shell.call_with_flags::<_, _, ()>(
                "Activate",
                zbus::proxy::MethodFlags::NoAutoStart.into(),
                &arguments,
            )
        })
        .map_err(|error| match error {
            zbus::Error::MethodError(name, _, _)
                if name.as_str() == "org.freedesktop.DBus.Error.ServiceUnknown" =>
            {
                Failure::NoShell
            }
            error => Failure::Bus(error),
        })?;
    Ok(ExitCode::SUCCESS)
}

fn log(instance: &str, journalctl: &[String]) -> Result<ExitCode, Failure> {
    let shared = program::Places::of(&store().get())
        .runnable()
        .get(kind(instance))
        .is_some_and(|manifest| manifest.shared);
    let identifier = if shared { kind(instance) } else { instance };
    let error = Command::new("journalctl")
        .args(["--user", "--identifier", identifier])
        .args(journalctl)
        .exec();
    Err(Failure::Journal(error))
}

fn run_outside(folder: &Path, place: Place) -> Result<ExitCode, Failure> {
    let manifest = Manifest::read(folder)?;
    for fault in check::check(folder) {
        eprintln!("meridian: {fault}");
    }
    let template = glib::tmp_dir().join("meridian-applet-XXXXXX");
    let made = glib::mkdtemp(&template).ok_or(Failure::Folders(template))?;
    let ran = run_in(&manifest, place, &made);
    let _ = std::fs::remove_dir_all(&made);
    ran
}

fn run_in(manifest: &Manifest, place: Place, made: &Path) -> Result<ExitCode, Failure> {
    let mut command = Command::new(&manifest.exec);
    command
        .current_dir(&manifest.folder)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if !manifest.shared {
        command
            .env("MERIDIAN_APPLET_INSTANCE", &manifest.id)
            .env("MERIDIAN_APPLET_PLACE", place.word());
    }
    for (variable, name) in folders::VARIABLES.iter().zip(["cache", "state", "runtime"]) {
        let folder = made.join(name);
        std::fs::create_dir(&folder).map_err(|error| Failure::Spawn {
            exec: folder.clone(),
            error,
        })?;
        command.env(variable, folder);
    }
    // Ctrl+C ends the program, as it is in the same process group, and
    // this once the program's output closes, deleting its folders.
    let _interrupt = Signals::new(&[Signal::SIGINT]).map_err(|error| Failure::Spawn {
        exec: manifest.exec.clone(),
        error: std::io::Error::other(error),
    })?;
    meridian_loop::unblock_signals(&mut command);
    let mut child = command.spawn().map_err(|error| Failure::Spawn {
        exec: manifest.exec.clone(),
        error,
    })?;
    if let Some(input) = child.stdin.take() {
        let told = Told {
            instance: manifest.shared.then(|| manifest.id.clone()),
            input,
        };
        let first = first_events(manifest, place);
        std::thread::spawn(move || told.events(first));
    }
    if let Some(output) = child.stdout.take() {
        show(BufReader::new(output));
    }
    let status = child.wait().map_err(|error| Failure::Spawn {
        exec: manifest.exec.clone(),
        error,
    })?;
    eprintln!("meridian: the program ended, {status}");
    Ok(if status.success() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn first_events(manifest: &Manifest, place: Place) -> Vec<Value> {
    let mut events = Vec::new();
    if manifest.protocol >= 2 {
        events.push(json!({"event": "hello", "protocol": PROTOCOL, "features": FEATURES}));
    }
    let defaults: Vec<(String, glib::Variant)> = (manifest.settings.iter())
        .map(|setting| (setting.key.clone(), setting.default.clone()))
        .collect();
    let mut settings = json!({
        "event": "settings",
        "settings": meridian_applets::settings::json(&defaults),
    });
    if manifest.shared {
        settings["place"] = json!(place.word());
    }
    events.push(settings);
    if manifest.protocol >= 2 {
        events.push(json!({"event": "online", "online": meridian_network::online()}));
        let choices = meridian_style::Session::open().choices().for_shell();
        let scheme = match choices.scheme {
            meridian_style::Scheme::Dark => "dark",
            meridian_style::Scheme::Light => "light",
        };
        events.push(json!({
            "event": "style",
            "scheme": scheme,
            "accent": format!("#{:06x}", choices.accent),
        }));
    }
    events
}

struct Told {
    instance: Option<String>,
    input: ChildStdin,
}

impl Told {
    fn events(mut self, first: Vec<Value>) {
        for event in first {
            if !self.tell(event) {
                return;
            }
        }
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else {
                return;
            };
            match typed(&line) {
                Ok(None) => {}
                Ok(Some(event)) => {
                    if !self.tell(event) {
                        return;
                    }
                }
                Err(error) => eprintln!("meridian: {error}"),
            }
        }
    }

    fn tell(&mut self, mut event: Value) -> bool {
        if let Some(instance) = &self.instance
            && event.get("instance").is_none()
        {
            event["instance"] = json!(instance);
        }
        writeln!(self.input, "{event}").is_ok()
    }
}

#[derive(Debug, thiserror::Error)]
enum NoEvent {
    #[error("not JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("an event is a JSON object with \"event\", or its name and key=value words")]
    Unnamed,
    #[error("{0:?} is not key=value")]
    Word(String),
}

/// The event `line` types: a JSON object, or a name and key=value words,
/// each value read as JSON where it reads as such and as text otherwise.
fn typed(line: &str) -> Result<Option<Value>, NoEvent> {
    let line = line.trim();
    if line.is_empty() {
        return Ok(None);
    }
    if line.starts_with('{') {
        let event: Value = serde_json::from_str(line)?;
        return match event.get("event") {
            Some(Value::String(_)) => Ok(Some(event)),
            _ => Err(NoEvent::Unnamed),
        };
    }
    let mut words = line.split_whitespace();
    let name = words.next().ok_or(NoEvent::Unnamed)?;
    let mut event = Map::new();
    event.insert("event".to_owned(), json!(name));
    for word in words {
        let (key, value) = word
            .split_once('=')
            .ok_or_else(|| NoEvent::Word(word.to_owned()))?;
        let value = serde_json::from_str(value).unwrap_or_else(|_| json!(value));
        event.insert(key.to_owned(), value);
    }
    Ok(Some(Value::Object(event)))
}

fn show(mut output: impl BufRead) {
    let mut line = Vec::new();
    loop {
        line.clear();
        let Ok(read) = output
            .by_ref()
            .take(LONGEST_LINE as u64 + 1)
            .read_until(b'\n', &mut line)
        else {
            return;
        };
        if read == 0 {
            return;
        }
        if line.len() > LONGEST_LINE && line.last() != Some(&b'\n') {
            eprintln!("meridian: passed over a line longer than a mebibyte");
            let mut rest = Vec::new();
            if output.read_until(b'\n', &mut rest).is_err() {
                return;
            }
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        match serde_json::from_str::<Value>(text.trim()) {
            Ok(Value::Object(update)) => print!("{}", shown(&update)),
            _ if text.trim().is_empty() => {}
            _ => eprintln!(
                "meridian: passed over a line that is no JSON object: {}",
                text.trim().chars().take(200).collect::<String>()
            ),
        }
    }
}

fn shown(update: &Map<String, Value>) -> String {
    let mut shown = String::new();
    for (key, value) in update {
        if !SHOWN.contains(&key.as_str()) {
            eprintln!("meridian: the shell does not know {key:?}");
            continue;
        }
        let value = match value {
            Value::Null => "cleared".to_owned(),
            Value::String(text) => text.clone(),
            Value::Bool(_) | Value::Number(_) => value.to_string(),
            Value::Array(_) | Value::Object(_) => serde_json::to_string_pretty(value)
                .unwrap_or_default()
                .replace('\n', "\n  "),
        };
        let _ = writeln!(shown, "{key}: {value}");
    }
    if !shown.is_empty() {
        shown.push('\n');
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_typed_as_json_or_as_words() {
        assert_eq!(
            typed("{\"event\": \"click\", \"button\": 2}")
                .ok()
                .flatten(),
            Some(json!({"event": "click", "button": 2}))
        );
        assert_eq!(
            typed("card id=volume value=0.5 label=Loud").ok().flatten(),
            Some(json!({"event": "card", "id": "volume", "value": 0.5, "label": "Loud"}))
        );
        assert_eq!(typed("  ").ok().flatten(), None);
        assert!(matches!(typed("menu refresh"), Err(NoEvent::Word(_))));
        assert!(matches!(typed("{\"id\": 1}"), Err(NoEvent::Unnamed)));
        assert!(matches!(typed("{\"event\""), Err(NoEvent::Json(_))));
    }
}
