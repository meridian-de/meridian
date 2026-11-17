//! `meridian output brightness`: the displays' brightness, set through
//! meridian-daemon on the session bus, shown on the shell's OSD.
//!
//! ```text
//! output brightness                         every display and its brightness
//! output [DISPLAY] brightness LEVEL
//! output [DISPLAY] brightness up [STEP]     5% unless told
//! output [DISPLAY] brightness down [STEP]
//! output brightness osd LEVEL               shows LEVEL, setting nothing
//! ```
//!
//! DISPLAY is `current`, the one under the pointer and the default, `all`
//! or `*`, or a connector such as DP-1. A level or step is 0.65, 65 or 65%.

use std::collections::HashMap;

use serde_json::json;
use zbus::{
    blocking::Connection,
    proxy::{CacheProperties, MethodFlags},
    zvariant::{OwnedValue, Value},
};

const DAEMON: &str = "org.meridian.Daemon";
const PATH: &str = "/org/meridian/Brightness";
const INTERFACE: &str = "org.meridian.Brightness";
const STEP: f64 = 0.05;

pub const USAGE: &str = "Usage: meridian output [current|all|DISPLAY] brightness \
                         [LEVEL | up [STEP] | down [STEP]], or output brightness osd LEVEL";

/// Why it stopped: a mistake in how it was run, or something that did not
/// work.
pub enum Failure {
    Usage(String),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Target {
    Current,
    All,
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Change {
    Set(f64),
    By(f64),
}

fn level(word: &str) -> Option<f64> {
    let (number, percent) = match word.strip_suffix('%') {
        Some(number) => (number, true),
        None => (word, false),
    };
    let value: f64 = number
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite())?;
    Some(if percent || value > 1.0 {
        value / 100.0
    } else {
        value
    })
}

fn target(word: &str) -> Target {
    match word {
        "current" => Target::Current,
        "all" | "*" => Target::All,
        name => Target::Named(name.to_owned()),
    }
}

fn parse(display: Option<&str>, words: &[String]) -> Result<Option<(Target, Change)>, Failure> {
    let usage = || Failure::Usage(USAGE.to_owned());
    let step = |word: Option<&String>| word.map_or(Some(STEP), |word| level(word));
    let change = match words {
        [] => return Ok(None),
        [verb, rest @ ..] if verb == "up" && rest.len() <= 1 => {
            Change::By(step(rest.first()).ok_or_else(usage)?)
        }
        [verb, rest @ ..] if verb == "down" && rest.len() <= 1 => {
            Change::By(-step(rest.first()).ok_or_else(usage)?)
        }
        [word] => Change::Set(level(word).ok_or_else(usage)?),
        _ => return Err(usage()),
    };
    Ok(Some((display.map_or(Target::Current, target), change)))
}

fn session_bus() -> Result<Connection, Failure> {
    Connection::session().map_err(|error| Failure::Failed(format!("no session bus: {error}")))
}

fn said(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(message), _) => message,
        error => error.to_string(),
    }
}

fn call(
    bus: &Connection,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> Result<zbus::Message, Failure> {
    bus.call_method(Some(DAEMON), PATH, Some(INTERFACE), method, body)
        .map_err(|error| Failure::Failed(said(error)))
}

fn displays(bus: &Connection) -> Result<Vec<(String, f64, bool)>, Failure> {
    let displays: OwnedValue = bus
        .call_method(
            Some(DAEMON),
            PATH,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(INTERFACE, "Displays"),
        )
        .and_then(|reply| reply.body().deserialize())
        .map_err(|error| Failure::Failed(format!("no brightness to set: {error}")))?;
    Vec::try_from(displays)
        .map_err(|_| Failure::Failed("the displays are not as expected".to_owned()))
}

fn show(bus: &Connection, level: f64) {
    let arguments = (
        "brightness-osd",
        vec![Value::from(level)],
        HashMap::<String, Value<'_>>::new(),
    );
    let shell = zbus::blocking::proxy::Builder::<zbus::blocking::Proxy<'_>>::new(bus)
        .destination("org.meridian.Shell")
        .and_then(|builder| builder.path("/org/meridian/Shell"))
        .and_then(|builder| builder.interface("org.gtk.Actions"))
        .map(|builder| builder.cache_properties(CacheProperties::No))
        .and_then(zbus::blocking::proxy::Builder::build);
    if let Ok(shell) = shell {
        let _ = shell.call_with_flags::<_, _, ()>(
            "Activate",
            MethodFlags::NoAutoStart.into(),
            &arguments,
        );
    }
}

/// Runs `words`, after `brightness`, on the displays `display` names, and
/// answers with the displays as they then are; `current` is the display
/// under the pointer, when known.
pub fn run(
    display: Option<&str>,
    words: &[String],
    current: Option<&str>,
) -> Result<serde_json::Value, Failure> {
    let bus = session_bus()?;
    if words.first().map(String::as_str) == Some("osd") {
        let value = match words {
            [_, word] => level(word),
            _ => None,
        }
        .ok_or_else(|| Failure::Usage(USAGE.to_owned()))?;
        show(&bus, value.clamp(0.0, 1.0));
        return Ok(json!({ "ok": true }));
    }
    let Some((target, change)) = parse(display, words)? else {
        return Ok(listed(&displays(&bus)?));
    };
    let known = displays(&bus)?;
    let chosen: Vec<&(String, f64, bool)> = match &target {
        Target::All => known.iter().collect(),
        Target::Named(name) => vec![
            known
                .iter()
                .find(|(known, _, _)| known == name)
                .ok_or_else(|| Failure::Failed(format!("no display {name}")))?,
        ],
        // The one under the pointer when it has a brightness to set, else
        // the one set when none is named.
        Target::Current => current
            .and_then(|current| known.iter().find(|(name, _, _)| name == current))
            .or_else(|| known.first())
            .into_iter()
            .collect(),
    };
    let mut shown = None;
    for (name, _, _) in chosen {
        let level = match change {
            Change::Set(level) => {
                let level = level.clamp(0.0, 1.0);
                call(&bus, "SetDisplayBrightness", &(name.as_str(), level))?;
                level
            }
            Change::By(step) => call(&bus, "StepDisplayBrightness", &(name.as_str(), step))?
                .body()
                .deserialize::<f64>()
                .map_err(|_| Failure::Failed("the brightness is not as expected".to_owned()))?,
        };
        shown.get_or_insert(level);
    }
    if let Some(level) = shown {
        show(&bus, level);
    }
    Ok(listed(&displays(&bus)?))
}

fn listed(displays: &[(String, f64, bool)]) -> serde_json::Value {
    let displays: Vec<_> = displays
        .iter()
        .map(|(name, level, external)| {
            json!({ "name": name, "brightness": level, "external": external })
        })
        .collect();
    json!({ "ok": true, "displays": displays })
}

#[cfg(test)]
mod tests {
    use super::{Change, Target, level, parse};

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn levels_are_fractions_or_percentages() {
        assert_eq!(level("0.65"), Some(0.65));
        assert_eq!(level("65"), Some(0.65));
        assert_eq!(level("65%"), Some(0.65));
        assert_eq!(level("5%"), Some(0.05));
        assert_eq!(level("1"), Some(1.0));
        assert_eq!(level("DP-1"), None);
        assert_eq!(level("NaN"), None);
    }

    #[test]
    fn the_display_is_the_current_one_unless_named() {
        assert_eq!(
            parse(None, &words("40")).ok().flatten(),
            Some((Target::Current, Change::Set(0.4)))
        );
        assert_eq!(
            parse(Some("DP-1"), &words("up 10")).ok().flatten(),
            Some((Target::Named("DP-1".to_owned()), Change::By(0.1)))
        );
        assert_eq!(
            parse(Some("*"), &words("down")).ok().flatten(),
            Some((Target::All, Change::By(-0.05)))
        );
        assert_eq!(
            parse(None, &words("up")).ok().flatten(),
            Some((Target::Current, Change::By(0.05)))
        );
        assert!(parse(None, &words("")).is_ok_and(|asked| asked.is_none()));
        assert!(parse(None, &words("brighter")).is_err());
        assert!(parse(None, &words("up lots")).is_err());
        assert!(parse(Some("DP-1"), &words("40 50")).is_err());
    }
}
