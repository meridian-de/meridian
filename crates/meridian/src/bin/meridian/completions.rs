//! `meridian completions`: scripts that complete the command in a shell,
//! printed or put where the shell finds them. Most ask meridian itself at
//! each Tab, so that windows, displays and the like come from the session
//! running; Nushell's are written once, without them.

use std::{env, fs, io::Write, path::PathBuf, process::ExitCode};

use clap::{Args, CommandFactory, ValueEnum, builder::StyledStr};
use clap_complete::{
    CompletionCandidate,
    env::{EnvCompleter, Shells},
};
use meridian::{
    control::{EVENT_KINDS, WindowChange},
    settings::ACTION_NAMES,
};
use serde_json::Value;

use crate::{Cli, Client, msg};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    Elvish,
    Nushell,
}

#[derive(Debug, Args)]
pub struct CompletionsCommand {
    /// The shell, the one SHELL names when left out.
    shell: Option<Shell>,
    /// Puts the script where the shell finds it, under your home.
    #[arg(long)]
    install: bool,
}

const VAR: &str = "COMPLETE";

impl Shell {
    fn from_environment() -> Option<Self> {
        let path = PathBuf::from(env::var_os("SHELL")?);
        let name = path.file_name()?.to_str()?;
        Self::from_str(name, true).ok()
    }

    fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
            Self::Elvish => "elvish",
            Self::Nushell => "nushell",
        }
    }

    fn place(self) -> Option<(PathBuf, Option<&'static str>)> {
        let home = PathBuf::from(env::var_os("HOME")?);
        let config =
            env::var_os("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
        let data = env::var_os("XDG_DATA_HOME")
            .map_or_else(|| home.join(".local").join("share"), PathBuf::from);
        Some(match self {
            Self::Bash => (data.join("bash-completion/completions/meridian"), None),
            Self::Zsh => (
                data.join("zsh/site-functions/_meridian"),
                Some("add ~/.local/share/zsh/site-functions to fpath before compinit in ~/.zshrc"),
            ),
            Self::Fish => (config.join("fish/completions/meridian.fish"), None),
            Self::Elvish => (
                config.join("elvish/lib/meridian.elv"),
                Some("add `use meridian` to ~/.config/elvish/rc.elv"),
            ),
            Self::Nushell => (
                config.join("nushell/completions/meridian.nu"),
                Some("add `source ~/.config/nushell/completions/meridian.nu` to config.nu"),
            ),
        })
    }

    fn script(self) -> std::io::Result<Vec<u8>> {
        let mut script = Vec::new();
        if self == Self::Nushell {
            clap_complete::generate(
                clap_complete_nushell::Nushell,
                &mut Cli::command(),
                "meridian",
                &mut script,
            );
            return Ok(script);
        }
        let shells = Shells::builtins();
        let shell: &dyn EnvCompleter = shells
            .completer(self.name())
            .ok_or_else(|| std::io::Error::other(format!("no completions for {}", self.name())))?;
        shell.write_registration(VAR, "meridian", "meridian", "meridian", &mut script)?;
        // Loaded from fpath, the file is the completion function itself: it
        // registers the one it defines, which completes this first time too.
        // Sourced, there is no completion under way to complete.
        if self == Self::Zsh {
            writeln!(
                script,
                "if (( ${{+compstate}} )); then _clap_dynamic_completer_meridian \"$@\"; fi"
            )?;
        }
        Ok(script)
    }
}

pub fn run(command: &CompletionsCommand) -> ExitCode {
    let Some(shell) = command.shell.or_else(Shell::from_environment) else {
        eprintln!("meridian: name a shell: bash, zsh, fish, elvish or nushell");
        return ExitCode::from(2);
    };
    let script = match shell.script() {
        Ok(script) => script,
        Err(error) => {
            eprintln!("meridian: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !command.install {
        let _ = std::io::stdout().write_all(&script);
        return ExitCode::SUCCESS;
    }
    let Some((path, also)) = shell.place() else {
        eprintln!("meridian: HOME is not set");
        return ExitCode::FAILURE;
    };
    let written = path
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| fs::write(&path, &script));
    if let Err(error) = written {
        eprintln!("meridian: cannot write {}: {error}", path.display());
        return ExitCode::FAILURE;
    }
    println!("Wrote {}", path.display());
    if let Some(also) = also {
        println!("To load it, {also}");
    }
    ExitCode::SUCCESS
}

fn candidate(value: impl Into<String>, help: impl Into<String>) -> CompletionCandidate {
    let help: String = help.into();
    CompletionCandidate::new(value.into()).help((!help.is_empty()).then(|| StyledStr::from(help)))
}

fn asked(words: &[&str]) -> Value {
    let client = Client {
        json: true,
        socket: None,
    };
    msg::query(&client, words).unwrap_or(Value::Null)
}

/// Every window, by ID and by app.
pub fn windows() -> Vec<CompletionCandidate> {
    let answer = asked(&["window"]);
    let windows = answer["windows"].as_array().cloned().unwrap_or_default();
    let mut apps: Vec<String> = Vec::new();
    let mut candidates: Vec<CompletionCandidate> = windows
        .iter()
        .map(|window| {
            let app = window["app_id"].as_str().unwrap_or_default();
            if !app.is_empty() && !apps.iter().any(|known| known == app) {
                apps.push(app.to_owned());
            }
            candidate(
                window["id"].to_string(),
                format!("{app}  {}", window["title"].as_str().unwrap_or_default()),
            )
        })
        .collect();
    candidates.extend(apps.iter().map(|app| candidate(format!("app:{app}"), "")));
    candidates
}

fn output_names() -> Vec<CompletionCandidate> {
    asked(&["output"])["outputs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|output| output["name"].as_str())
        .map(|name| candidate(name, ""))
        .collect()
}

/// The displays by name, for an option naming one.
pub fn outputs() -> Vec<CompletionCandidate> {
    output_names()
}

/// The displays, and what `meridian output` does to them.
pub fn output_words() -> Vec<CompletionCandidate> {
    let words = [
        ("focused", "the display the pointer is on"),
        ("mirror", "every display showing the same"),
        ("join", "the displays side by side"),
        ("primary", "the primary display, or none"),
        ("brightness", "of the display under the pointer"),
        ("power", "dark until any input, or lit"),
        ("mode", "WIDTHxHEIGHT[@HZ]"),
        ("scale", "SCALE"),
        ("position", "X,Y"),
        ("transform", "normal, 90, 180, 270, flipped..."),
        ("vrr", "on or off"),
        ("hdr", "on or off"),
        ("hdr-peak", "NITS or edid"),
        ("ten-bit", "on or off"),
        ("on", ""),
        ("off", ""),
        ("all", "every display"),
        ("current", "the display under the pointer"),
    ];
    let mut candidates = output_names();
    candidates.extend(words.into_iter().map(|(word, help)| candidate(word, help)));
    candidates
}

/// Workspaces by number on the display under the pointer, and from the one
/// shown.
pub fn workspaces() -> Vec<CompletionCandidate> {
    let answer = asked(&["workspace"]);
    let count = answer["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["pointer"] == true)
        .and_then(|row| row["count"].as_u64())
        .unwrap_or(0);
    (1..=count)
        .map(|number| candidate(number.to_string(), ""))
        .chain(
            [
                ("next", "the one after"),
                ("prev", "the one before"),
                ("back", "the one shown before"),
                ("last", "the last"),
                ("empty", "the first with no windows"),
            ]
            .into_iter()
            .map(|(word, help)| candidate(word, help)),
        )
        .collect()
}

/// The keyboard layouts by number, and in turn.
pub fn keyboard_layouts() -> Vec<CompletionCandidate> {
    let answer = asked(&["keyboard-layout"]);
    answer["layouts"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(1..)
        .map(|(name, number)| candidate(number.to_string(), name.as_str().unwrap_or_default()))
        .chain([candidate("next", ""), candidate("prev", "")])
        .collect()
}

/// What `meridian action` runs: each action's name, then what it takes.
pub fn actions() -> Vec<CompletionCandidate> {
    ACTION_NAMES
        .iter()
        .flat_map(|name| name.split([' ', '|']))
        .filter(|word| !word.chars().all(|character| character.is_ascii_uppercase()))
        .map(|word| candidate(word, ""))
        .collect()
}

/// The kinds of event, and the kinds of change of each.
pub fn events() -> Vec<CompletionCandidate> {
    let changes = WindowChange::ALL
        .iter()
        .map(|change| format!("window:{}", change.name()))
        .chain(["added", "removed", "changed"].map(|change| format!("output:{change}")))
        .chain(["mapped", "unmapped"].map(|change| format!("layer:{change}")));
    EVENT_KINDS
        .iter()
        .map(|&kind| kind.to_owned())
        .chain(changes)
        .map(|kind| candidate(kind, ""))
        .collect()
}
