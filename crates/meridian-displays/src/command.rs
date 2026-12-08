//! Setting the displays up for `meridian output`, keeping what it sets for
//! the next time the same displays are plugged in.

use std::fmt;

use crate::{
    arrangement::{self, Head, Setup},
    client::{Error, Outputs},
    hdr_peak,
};

pub const TRANSFORMS: [&str; 8] = [
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

/// The words a display is set up with, those that take a value first.
pub const SETTINGS: [&str; 10] = [
    "mode",
    "scale",
    "position",
    "transform",
    "vrr",
    "hdr",
    "hdr-peak",
    "ten-bit",
    "on",
    "off",
];

/// Why a command stops: a mistake in how it was run, or something that
/// did not work.
#[derive(Debug)]
pub enum Failure {
    Usage(String),
    Failed(String),
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self::Usage(message.into())
    }

    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage(message) | Self::Failed(message) => f.write_str(message),
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::NoDisplay => Self::usage(error.to_string()),
            Error::Unmanaged | Error::Lost => Self::failed(error.to_string()),
        }
    }
}

#[derive(Default)]
struct Request {
    name: String,
    enabled: Option<bool>,
    mode: Option<String>,
    scale: Option<f64>,
    transform: Option<u32>,
    position: Option<(i32, i32)>,
    variable_refresh_rate: Option<bool>,
    hdr: Option<bool>,
    hdr_peak: Option<HdrPeak>,
    ten_bit: Option<bool>,
}

#[derive(Clone, Copy)]
enum HdrPeak {
    Edid,
    Set(f64),
}

fn parse_settings(words: &[String], names: &[String]) -> Result<Vec<Request>, Failure> {
    let mut requests: Vec<Request> = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        if names.contains(word) {
            requests.push(Request {
                name: word.clone(),
                ..Request::default()
            });
            continue;
        }
        let Some(request) = requests.last_mut() else {
            return Err(Failure::failed(format!("no display {word}")));
        };
        let takes_value = SETTINGS[..8].contains(&word.as_str());
        let value = if takes_value {
            words
                .next()
                .ok_or_else(|| Failure::usage(format!("{word} needs a value")))?
                .as_str()
        } else {
            ""
        };
        let switch = |value: &str| match value {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err(Failure::usage(format!("{word} is on or off, not {value}"))),
        };
        match word.as_str() {
            "on" => request.enabled = Some(true),
            "off" => request.enabled = Some(false),
            "mode" => request.mode = Some(value.to_owned()),
            "scale" => {
                let scale = value
                    .parse::<f64>()
                    .ok()
                    .filter(|scale| scale.is_finite() && *scale > 0.0)
                    .ok_or_else(|| Failure::usage(format!("not a scale: {value}")))?;
                request.scale = Some(scale);
            }
            "transform" => {
                let index = TRANSFORMS
                    .iter()
                    .position(|name| *name == value)
                    .ok_or_else(|| Failure::usage(format!("not a transform: {value}")))?;
                request.transform = Some(index as u32);
            }
            "position" => {
                let position = value
                    .split_once(',')
                    .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
                    .ok_or_else(|| Failure::usage(format!("not a position: {value}")))?;
                request.position = Some(position);
            }
            "vrr" => request.variable_refresh_rate = Some(switch(value)?),
            "hdr" => request.hdr = Some(switch(value)?),
            "hdr-peak" if value == "edid" => request.hdr_peak = Some(HdrPeak::Edid),
            "hdr-peak" => {
                let peak = value
                    .parse::<f64>()
                    .ok()
                    .filter(|peak| (100.0..=10_000.0).contains(peak))
                    .ok_or_else(|| Failure::usage(format!("not a peak in cd/m²: {value}")))?;
                request.hdr_peak = Some(HdrPeak::Set(peak));
            }
            "ten-bit" => request.ten_bit = Some(switch(value)?),
            _ => {
                return Err(Failure::usage(format!(
                    "{word} is neither a display nor a setting"
                )));
            }
        }
    }
    if let Some(bare) = requests.iter().find(|request| {
        request.enabled.is_none()
            && request.mode.is_none()
            && request.scale.is_none()
            && request.transform.is_none()
            && request.position.is_none()
            && request.variable_refresh_rate.is_none()
            && request.hdr.is_none()
            && request.hdr_peak.is_none()
            && request.ten_bit.is_none()
    }) {
        return Err(Failure::usage(format!("nothing to set on {}", bare.name)));
    }
    Ok(requests)
}

/// Prints every display, or only the one named, with their modes when
/// asked.
///
/// # Errors
/// When there is no compositor to ask, or no display of that name.
pub fn show(only: Option<&str>, modes: bool) -> Result<(), Failure> {
    let mut outputs = Outputs::connect()?;
    if let Some(name) = only
        && !outputs.heads().iter().any(|head| head.name == name)
    {
        return Err(Failure::failed(format!("no display {name}")));
    }
    print_heads(&mut outputs, only, modes)
}

/// Sets displays up as `words` say: a display's name, what it is set to,
/// and so on for the next; kept unless told otherwise.
///
/// # Errors
/// When the words do not read as a setup, or the displays cannot be set
/// up that way.
pub fn set(words: &[String], dry_run: bool, keep: bool) -> Result<(), Failure> {
    let mut outputs = Outputs::connect()?;
    let names: Vec<String> = outputs.heads().into_iter().map(|head| head.name).collect();
    let requests = parse_settings(words, &names)?;
    let setups = set_up(&outputs, &requests)?;
    let mut peaks = Vec::new();
    for request in &requests {
        let Some(peak) = request.hdr_peak else {
            continue;
        };
        let head = setups
            .iter()
            .map(|setup| &setup.head)
            .find(|head| head.name == request.name)
            .ok_or_else(|| Failure::failed(format!("no display {}", request.name)))?;
        if !head.hdr_capable {
            return Err(Failure::failed(format!("{} cannot show HDR", head.name)));
        }
        // The peak is only ever kept: the compositor follows its key.
        if !keep {
            return Err(Failure::usage(
                "hdr-peak is kept, so it cannot be set --once",
            ));
        }
        let peak = match peak {
            HdrPeak::Edid => None,
            HdrPeak::Set(peak) => Some(peak),
        };
        peaks.push((head.identity(), peak));
    }
    change(&mut outputs, &setups, dry_run, keep)?;
    if dry_run {
        return Ok(());
    }
    for (identity, peak) in peaks {
        if !hdr_peak::save(&identity, peak) {
            return Err(Failure::failed("there are no settings to keep the peak in"));
        }
    }
    Ok(())
}

/// Every display showing the same, at a resolution they all have.
///
/// # Errors
/// When fewer than two displays are on, or they share no resolution.
pub fn mirror(dry_run: bool, keep: bool) -> Result<(), Failure> {
    let mut outputs = Outputs::connect()?;
    let mut setups = outputs.setups();
    if setups.iter().filter(|setup| setup.enabled).count() < 2 {
        return Err(Failure::failed("mirroring needs two displays that are on"));
    }
    if !arrangement::mirror(&mut setups) {
        return Err(Failure::failed(
            "the displays that are on have no resolution in common",
        ));
    }
    change(&mut outputs, &setups, dry_run, keep)
}

/// The displays side by side.
///
/// # Errors
/// When the displays cannot be set up that way.
pub fn join(dry_run: bool, keep: bool) -> Result<(), Failure> {
    let mut outputs = Outputs::connect()?;
    let mut setups = outputs.setups();
    arrangement::join(&mut setups);
    change(&mut outputs, &setups, dry_run, keep)
}

/// Keeps `name` as the primary display, or none.
///
/// # Errors
/// When there is no such display, it is off, or nothing keeps settings.
pub fn primary(name: &str) -> Result<(), Failure> {
    let outputs = Outputs::connect()?;
    choose_primary(&outputs, name)
}

fn describe_refresh(refresh: i32) -> String {
    format!("{:.3} Hz", f64::from(refresh) / 1000.0)
}

fn print_heads(outputs: &mut Outputs, only: Option<&str>, modes: bool) -> Result<(), Failure> {
    let primary = outputs.primary();
    for head in outputs.heads() {
        if only.is_some_and(|name| name != head.name) {
            continue;
        }
        println!("{} \"{}\"", head.name, head.description);
        if primary.as_deref() == Some(head.name.as_str()) {
            println!("  primary");
        }
        match head.current.filter(|_| head.enabled) {
            None => println!("  off"),
            Some(mode) => {
                print!("  mode {}x{}", mode.width, mode.height);
                if mode.refresh != 0 {
                    print!(" @ {}", describe_refresh(mode.refresh));
                }
                println!();
                println!("  position {},{}", head.x, head.y);
                println!("  scale {}", head.scale);
                println!("  transform {}", TRANSFORMS[(head.transform & 7) as usize]);
                let variable = if head.variable_refresh_rate {
                    "on"
                } else if outputs.can_vary_refresh(&head)? {
                    "off"
                } else {
                    "unsupported"
                };
                println!("  variable refresh rate {variable}");
                let hdr = if head.hdr {
                    "on"
                } else if head.hdr_capable {
                    "off"
                } else {
                    "unsupported"
                };
                println!("  hdr {hdr}");
                if let Some(peak) = head.hdr_peak {
                    let note = match (peak.drawn == peak.default, peak.from_edid) {
                        (true, true) => String::new(),
                        (true, false) => " (assumed, the EDID gives none)".to_owned(),
                        (false, true) => format!(" (EDID {})", peak.default),
                        (false, false) => " (the EDID gives none)".to_owned(),
                    };
                    println!("  hdr peak {} cd/m²{note}", peak.drawn);
                }
                let ten_bit = match (head.ten_bit_capable, head.ten_bit) {
                    (false, _) => "unsupported",
                    (true, true) => "on",
                    (true, false) => "off",
                };
                println!("  10-bit colour {ten_bit}");
            }
        }
        if modes {
            println!("  modes");
            for mode in &head.modes {
                print!("    {}x{}", mode.width, mode.height);
                if mode.refresh != 0 {
                    print!(" @ {}", describe_refresh(mode.refresh));
                }
                let preferred = if mode.preferred { " preferred" } else { "" };
                let current = if head.current == Some(*mode) {
                    " current"
                } else {
                    ""
                };
                println!("{preferred}{current}");
            }
        }
    }
    Ok(())
}

fn parse_millihertz(text: &str) -> Option<i32> {
    let hertz: f64 = text.parse().ok()?;
    if !hertz.is_finite() || hertz <= 0.0 {
        return None;
    }
    let rounded = (hertz * 1000.0).round();
    (1.0..=f64::from(i32::MAX))
        .contains(&rounded)
        .then_some(rounded as i32)
}

fn set_mode(setup: &mut Setup, text: &str) -> bool {
    let (size, millihertz) = match text.split_once('@') {
        Some((size, hertz)) => match parse_millihertz(hertz) {
            Some(millihertz) => (size, Some(millihertz)),
            None => return false,
        },
        None => (text, None),
    };
    let Some((width, height)) = size
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse::<i32>().ok()?, height.parse::<i32>().ok()?)))
        .filter(|&(width, height)| width > 0 && height > 0)
    else {
        return false;
    };
    let Some(wanted) = millihertz else {
        setup.set_size(width, height);
        return true;
    };
    let nearest = setup
        .head
        .refreshes_at(width, height)
        .into_iter()
        .min_by_key(|&refresh| refresh.abs_diff(wanted));
    setup.width = width;
    setup.height = height;
    // A size the display does not list is asked for as it is.
    setup.refresh = nearest.unwrap_or(wanted);
    true
}

/// Unless one of them is given a position, displays left alone move along
/// with those that grow or shrink, so they stay touching.
fn set_up(outputs: &Outputs, requests: &[Request]) -> Result<Vec<Setup>, Failure> {
    let mut setups = outputs.setups();
    let placed = requests.iter().any(|request| request.position.is_some());
    for request in requests {
        let index = setups
            .iter()
            .position(|setup| setup.head.name == request.name)
            .ok_or_else(|| Failure::failed(format!("no display {}", request.name)))?;
        let before = setups[index].clone();
        match request.enabled {
            Some(false) => setups[index].enabled = false,
            Some(true) if !setups[index].enabled => arrangement::turn_on(&mut setups, index),
            _ => {}
        }
        let setup = &mut setups[index];
        if let Some(mode) = &request.mode
            && !set_mode(setup, mode)
        {
            return Err(Failure::failed(format!("not a mode: {mode}")));
        }
        if let Some(scale) = request.scale {
            setup.scale = scale;
        }
        if let Some(transform) = request.transform {
            setup.transform = transform;
        }
        if let Some((x, y)) = request.position {
            (setup.x, setup.y) = (x, y);
        }
        if let Some(variable) = request.variable_refresh_rate {
            setup.variable_refresh_rate = variable;
        }
        if let Some(hdr) = request.hdr {
            setup.hdr = hdr;
        }
        if let Some(ten_bit) = request.ten_bit {
            setup.ten_bit = ten_bit;
        }
        if !placed {
            let after = setups[index].clone();
            arrangement::keep_touching(&mut setups, &before, &after);
        }
    }
    Ok(setups)
}

fn choose_primary(outputs: &Outputs, name: &str) -> Result<(), Failure> {
    let primary = if name == "none" {
        None
    } else {
        let heads = outputs.heads();
        let head: &Head = heads
            .iter()
            .find(|head| head.name == name)
            .ok_or_else(|| Failure::failed(format!("no display {name}")))?;
        if !head.enabled {
            return Err(Failure::failed(format!("{name} is off")));
        }
        Some(name)
    };
    if !outputs.keep(primary) {
        return Err(Failure::failed(
            "there are no settings to keep the primary display in",
        ));
    }
    Ok(())
}

fn change(
    outputs: &mut Outputs,
    setups: &[Setup],
    dry_run: bool,
    keep: bool,
) -> Result<(), Failure> {
    for setup in setups.iter().filter(|setup| setup.enabled) {
        let head = &setup.head;
        if setup.variable_refresh_rate
            && !head.variable_refresh_rate
            && head.enabled
            && !outputs.can_vary_refresh(head)?
        {
            return Err(Failure::failed(format!(
                "{} has no variable refresh rate",
                head.name
            )));
        }
        if setup.hdr && !head.hdr && !head.hdr_capable {
            return Err(Failure::failed(format!("{} cannot show HDR", head.name)));
        }
        if setup.ten_bit != head.ten_bit && !head.ten_bit_capable {
            return Err(Failure::failed(format!(
                "{} cannot show 10 bits a channel",
                head.name
            )));
        }
    }
    if dry_run {
        return if outputs.test(setups)? {
            Ok(())
        } else {
            Err(Failure::failed("the displays cannot be set up that way"))
        };
    }
    if !outputs.apply(setups)? {
        return Err(Failure::failed("the displays could not be set up that way"));
    }
    // The displays as they turned out, which the compositor describes right
    // after it answers.
    outputs.roundtrip()?;
    if keep && !outputs.keep(outputs.primary().as_deref()) {
        eprintln!("the displays are set up, but there are no settings to keep them in");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_settings_rejects_non_finite_and_non_positive_scale() {
        let names = vec!["DP-1".to_owned()];
        for bad in ["inf", "-inf", "NaN", "0", "-1.5"] {
            let words = vec!["DP-1".to_owned(), "scale".to_owned(), bad.to_owned()];
            assert!(
                parse_settings(&words, &names).is_err(),
                "scale {bad} must fail"
            );
        }
        let words = vec!["DP-1".to_owned(), "scale".to_owned(), "1.5".to_owned()];
        let parsed = parse_settings(&words, &names).expect("valid scale parses");
        assert_eq!(parsed[0].scale, Some(1.5));
    }

    #[test]
    fn set_mode_rejects_invalid_and_out_of_range_refresh_rates() {
        let mut setup = Setup::of(&Head::default());
        for bad in [
            "1280x720@NaN",
            "1280x720@inf",
            "1280x720@-inf",
            "1280x720@-60",
            "1280x720@0",
            "1280x720@0.0001",
            "1280x720@1e12",
            "1280x720@1e308",
        ] {
            assert!(!set_mode(&mut setup, bad), "mode {bad} must be rejected");
        }
        assert!(set_mode(&mut setup, "1280x720@60"));
        assert_eq!(
            (setup.width, setup.height, setup.refresh),
            (1280, 720, 60_000)
        );
    }
}
