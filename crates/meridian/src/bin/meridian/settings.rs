//! `meridian settings`: the desktop's settings files read and written as
//! Meridian's parts do, with the same lock, for scripts.

use std::{fmt::Write as _, process::ExitCode};

use clap::{Args, Subcommand};
use clap_complete::{ArgValueCandidates, CompletionCandidate};
use meridian_config::{GROUPS, Kind, Limit, Store};
use toml::{Table, Value};

#[derive(Debug, Args)]
pub struct SettingsCommand {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Debug, Subcommand)]
enum Verb {
    /// The groups, or every key of one and its value.
    List {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: Option<String>,
    },
    /// A key's value.
    Get {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: String,
        key: String,
    },
    /// Sets a key. VALUE is written as in TOML (`64`, `true`, `["a", "b"]`); a
    /// word that is not TOML is taken as text.
    Set {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: String,
        key: String,
        value: String,
    },
    /// Puts a group, or one key of it, back on its defaults.
    Reset {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: String,
        key: Option<String>,
    },
    /// Puts a group back as it was before its last change.
    Restore {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: String,
    },
    /// What differs from Meridian's own defaults on this device, in every
    /// group or in one, as set by hand or by the administrator.
    Diff {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: Option<String>,
    },
    /// Reads every group and tells what in its files is left out.
    Check,
    /// What each key of a group, or one key, holds, allows and sets, and
    /// its default on this device.
    Describe {
        #[arg(add = ArgValueCandidates::new(groups))]
        group: String,
        key: Option<String>,
    },
}

fn groups() -> Vec<CompletionCandidate> {
    GROUPS
        .iter()
        .map(|kind| CompletionCandidate::new(kind.name))
        .collect()
}

pub fn run(command: &SettingsCommand) -> ExitCode {
    let store = Store::desktop().on(meridian_device::current());
    match run_on(&store, &command.verb) {
        Ok(printed) => {
            print!("{printed}");
            ExitCode::SUCCESS
        }
        Err(failure) => {
            eprintln!("meridian settings: {failure}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, thiserror::Error)]
enum SettingsError {
    #[error("no group {name}; the groups are {known}")]
    UnknownGroup { name: String, known: String },
    #[error("{group} has no key {key}")]
    UnknownKey { group: String, key: String },
    #[error(transparent)]
    Config(#[from] meridian_config::Error),
    #[error(transparent)]
    Serialize(#[from] toml::ser::Error),
    #[error("{0}")]
    Faults(String),
}

fn kind(name: &str) -> Result<Kind, SettingsError> {
    meridian_config::group(name).ok_or_else(|| {
        let names: Vec<&str> = GROUPS.iter().map(|kind| kind.name).collect();
        SettingsError::UnknownGroup {
            name: name.to_owned(),
            known: names.join(", "),
        }
    })
}

fn run_on(store: &Store, verb: &Verb) -> Result<String, SettingsError> {
    match verb {
        Verb::List { group: None } => {
            Ok(GROUPS.iter().flat_map(|kind| [kind.name, "\n"]).collect())
        }
        Verb::List { group: Some(name) } => {
            let (table, _) = kind(name)?.read(store);
            Ok(toml::to_string(&table)?)
        }
        Verb::Get { group, key } => {
            let (table, _) = kind(group)?.read(store);
            let value = table.get(key).ok_or_else(|| SettingsError::UnknownKey {
                group: group.clone(),
                key: key.clone(),
            })?;
            Ok(format!("{value}\n"))
        }
        Verb::Set { group, key, value } => {
            let value = parse(value);
            kind(group)?.set(store, key, value)?;
            Ok(String::new())
        }
        Verb::Reset {
            group,
            key: Some(key),
        } => {
            kind(group)?.unset(store, key)?;
            Ok(String::new())
        }
        Verb::Reset { group, key: None } => {
            kind(group)?;
            store.reset(group)?;
            Ok(String::new())
        }
        Verb::Restore { group } => {
            kind(group)?;
            store.restore(group)?;
            Ok(String::new())
        }
        Verb::Diff { group: Some(name) } => Ok(toml::to_string(&kind(name)?.changed(store))?),
        Verb::Diff { group: None } => {
            let changed: Table = GROUPS
                .iter()
                .map(|kind| (kind.name.to_owned(), kind.changed(store)))
                .filter(|(_, changed)| !changed.is_empty())
                .map(|(name, changed)| (name, Value::Table(changed)))
                .collect();
            Ok(toml::to_string(&changed)?)
        }
        Verb::Describe { group, key } => describe(store, &kind(group)?, key.as_deref()),
        Verb::Check => {
            let faults: Vec<String> = GROUPS
                .iter()
                .flat_map(|kind| kind.read(store).1)
                .map(|fault| fault.to_string())
                .collect();
            if faults.is_empty() {
                Ok(String::new())
            } else {
                Err(SettingsError::Faults(faults.join("\n")))
            }
        }
    }
}

fn describe(store: &Store, kind: &Kind, key: Option<&str>) -> Result<String, SettingsError> {
    let defaults = kind.defaults(store);
    let keys: Vec<_> = (kind.keys().into_iter())
        .filter(|described| key.is_none_or(|key| described.name == key))
        .collect();
    if let (Some(key), true) = (key, keys.is_empty()) {
        return Err(SettingsError::UnknownKey {
            group: kind.name.to_owned(),
            key: key.to_owned(),
        });
    }
    let mut told = String::new();
    for described in &keys {
        let _ = write!(told, "{}: {}", described.name, described.shape);
        if described.limit != Limit::None {
            let _ = write!(told, ", {}", described.limit);
        }
        let _ = match defaults.get(described.name) {
            Some(default) => writeln!(told, "; default {default}"),
            None => writeln!(told, "; not set by default"),
        };
        if !described.description.is_empty() {
            let _ = writeln!(told, "    {}", described.description);
        }
    }
    Ok(told)
}

fn parse(text: &str) -> Value {
    format!("value = {text}")
        .parse::<Table>()
        .ok()
        .and_then(|mut table| table.remove("value"))
        .unwrap_or_else(|| Value::String(text.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{Verb, parse, run_on};
    use meridian_config::Store;
    use toml::Value;

    #[test]
    fn a_key_is_described_and_kept_within_its_limit() {
        let root = tempfile::tempdir().expect("a folder");
        let store = Store::at(root.path());
        let described = run_on(
            &store,
            &Verb::Describe {
                group: "motion".to_owned(),
                key: Some("speed".to_owned()),
            },
        )
        .expect("described");
        assert_eq!(
            described,
            "speed: a number, from 0.25 to 4; default 1.0\n    \
             A multiple of the animations' usual speed, from 0.25 to 4.\n"
        );
        let set = |value: &str| {
            run_on(
                &store,
                &Verb::Set {
                    group: "motion".to_owned(),
                    key: "speed".to_owned(),
                    value: value.to_owned(),
                },
            )
            .map_err(|error| error.to_string())
        };
        assert_eq!(
            set("9"),
            Err("speed in motion cannot be 9.0: it is from 0.25 to 4".to_owned())
        );
        assert_eq!(set("2"), Ok(String::new()));
    }

    #[test]
    fn a_value_is_read_as_toml_or_else_as_text() {
        assert_eq!(parse("64"), Value::Integer(64));
        assert_eq!(parse("true"), Value::Boolean(true));
        assert_eq!(parse("\"left\""), Value::String("left".to_owned()));
        assert_eq!(parse("left"), Value::String("left".to_owned()));
        assert_eq!(
            parse("[\"a\", \"b\"]"),
            Value::Array(vec![
                Value::String("a".to_owned()),
                Value::String("b".to_owned())
            ])
        );
    }
}
