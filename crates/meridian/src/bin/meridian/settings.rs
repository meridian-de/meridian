//! `meridian settings`: the desktop's settings files read and written as
//! Meridian's parts do, with the same lock, for scripts.

use std::process::ExitCode;

use clap::{Args, Subcommand};
use clap_complete::{ArgValueCandidates, CompletionCandidate};
use meridian_config::{GROUPS, Kind, Store};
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

fn kind(name: &str) -> Result<Kind, String> {
    meridian_config::group(name).ok_or_else(|| {
        let names: Vec<&str> = GROUPS.iter().map(|kind| kind.name).collect();
        format!("no group {name}; the groups are {}", names.join(", "))
    })
}

fn run_on(store: &Store, verb: &Verb) -> Result<String, String> {
    match verb {
        Verb::List { group: None } => {
            Ok(GROUPS.iter().flat_map(|kind| [kind.name, "\n"]).collect())
        }
        Verb::List { group: Some(name) } => {
            let (table, _) = kind(name)?.read(store);
            toml::to_string(&table).map_err(|error| error.to_string())
        }
        Verb::Get { group, key } => {
            let (table, _) = kind(group)?.read(store);
            let value = table
                .get(key)
                .ok_or_else(|| format!("{group} has no key {key}"))?;
            Ok(format!("{value}\n"))
        }
        Verb::Set { group, key, value } => {
            let value = parse(value);
            kind(group)?
                .set(store, key, value)
                .map(|()| String::new())
                .map_err(|error| error.to_string())
        }
        Verb::Reset {
            group,
            key: Some(key),
        } => kind(group)?
            .unset(store, key)
            .map(|()| String::new())
            .map_err(|error| error.to_string()),
        Verb::Reset { group, key: None } => {
            kind(group)?;
            store
                .reset(group)
                .map(|()| String::new())
                .map_err(|error| error.to_string())
        }
        Verb::Restore { group } => {
            kind(group)?;
            store
                .restore(group)
                .map(|()| String::new())
                .map_err(|error| error.to_string())
        }
        Verb::Diff { group: Some(name) } => {
            toml::to_string(&kind(name)?.changed(store)).map_err(|error| error.to_string())
        }
        Verb::Diff { group: None } => {
            let changed: Table = GROUPS
                .iter()
                .map(|kind| (kind.name.to_owned(), kind.changed(store)))
                .filter(|(_, changed)| !changed.is_empty())
                .map(|(name, changed)| (name, Value::Table(changed)))
                .collect();
            toml::to_string(&changed).map_err(|error| error.to_string())
        }
        Verb::Check => {
            let faults: Vec<String> = GROUPS
                .iter()
                .flat_map(|kind| kind.read(store).1)
                .map(|fault| fault.to_string())
                .collect();
            if faults.is_empty() {
                Ok(String::new())
            } else {
                Err(faults.join("\n"))
            }
        }
    }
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
    use super::parse;
    use toml::Value;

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
