//! The displays command: shows the displays and sets them up, keeping what
//! it sets for the next time the same displays are plugged in.

use std::process::ExitCode;

use crate::{
    arrangement::{self, Head, Setup},
    client::{Error, Outputs},
};

const USAGE: &str = "\
Usage: {0} show [--modes]
       {0} set [--dry-run] DISPLAY [--on | --off] [--mode WIDTHxHEIGHT[@HZ]]
              [--scale SCALE] [--transform TRANSFORM] [--position X,Y] [--vrr on|off]
              [--hdr on|off] [DISPLAY ...]
       {0} mirror [--dry-run]
       {0} join [--dry-run]
       {0} primary DISPLAY | none
TRANSFORM is normal, 90, 180, 270, flipped, flipped-90, flipped-180 or flipped-270.
--vrr turns the variable refresh rate on or off, where the display has one, and --hdr high
dynamic range, where the display can show it.
Changes are kept for the next time the same displays are plugged in.
";

const TRANSFORMS: [&str; 8] = [
    "normal",
    "90",
    "180",
    "270",
    "flipped",
    "flipped-90",
    "flipped-180",
    "flipped-270",
];

enum Failure {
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

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::NoDisplay => Self::usage(error.to_string()),
            Error::Unmanaged | Error::Lost => Self::failed(error.to_string()),
        }
    }
}

enum Command {
    Show {
        modes: bool,
    },
    Set {
        requests: Vec<Request>,
        dry_run: bool,
    },
    Mirror {
        dry_run: bool,
    },
    Join {
        dry_run: bool,
    },
    Primary(String),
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
}

/// Runs the command with `arguments`, `program` being how it is called
/// in its usage.
pub fn run(program: &str, arguments: &[String]) -> ExitCode {
    if matches!(
        arguments.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        print!("{}", USAGE.replace("{0}", program));
        return ExitCode::SUCCESS;
    }
    let result = parse(arguments)
        .and_then(|command| command.ok_or(Failure::usage("")))
        .and_then(execute);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) if message.is_empty() => {
            eprint!("{}", USAGE.replace("{0}", program));
            ExitCode::from(2)
        }
        Err(Failure::Usage(message)) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
        Err(Failure::Failed(message)) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn parse(arguments: &[String]) -> Result<Option<Command>, Failure> {
    let Some((command, rest)) = arguments.split_first() else {
        return Ok(None);
    };
    let flags = |allowed: &str| -> Option<bool> {
        match rest {
            [] => Some(false),
            [flag] if flag == allowed => Some(true),
            _ => None,
        }
    };
    Ok(match command.as_str() {
        "show" => flags("--modes").map(|modes| Command::Show { modes }),
        "mirror" => flags("--dry-run").map(|dry_run| Command::Mirror { dry_run }),
        "join" => flags("--dry-run").map(|dry_run| Command::Join { dry_run }),
        "primary" => match rest {
            [name] => Some(Command::Primary(name.clone())),
            _ => None,
        },
        "set" => {
            let (requests, dry_run) = parse_requests(rest)?;
            Some(Command::Set { requests, dry_run })
        }
        _ => None,
    })
}

fn parse_requests(arguments: &[String]) -> Result<(Vec<Request>, bool), Failure> {
    let mut requests: Vec<Request> = Vec::new();
    let mut dry_run = false;
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        if argument == "--dry-run" {
            dry_run = true;
            continue;
        }
        if !argument.starts_with("--") {
            requests.push(Request {
                name: argument.clone(),
                ..Request::default()
            });
            continue;
        }
        let Some(request) = requests.last_mut() else {
            return Err(Failure::usage(format!(
                "{argument} comes before any display"
            )));
        };
        let takes_value = matches!(
            argument.as_str(),
            "--mode" | "--scale" | "--transform" | "--position" | "--vrr" | "--hdr"
        );
        let value = if takes_value {
            arguments
                .next()
                .ok_or_else(|| Failure::usage(format!("{argument} needs a value")))?
                .as_str()
        } else {
            ""
        };
        let switch = |value: &str| match value {
            "on" => Ok(true),
            "off" => Ok(false),
            _ => Err(Failure::usage(format!(
                "{argument} is on or off, not {value}"
            ))),
        };
        match argument.as_str() {
            "--on" => request.enabled = Some(true),
            "--off" => request.enabled = Some(false),
            "--mode" => request.mode = Some(value.to_owned()),
            "--scale" => {
                let scale = value
                    .parse::<f64>()
                    .ok()
                    .filter(|scale| *scale > 0.0)
                    .ok_or_else(|| Failure::usage(format!("not a scale: {value}")))?;
                request.scale = Some(scale);
            }
            "--transform" => {
                let index = TRANSFORMS
                    .iter()
                    .position(|name| *name == value)
                    .ok_or_else(|| Failure::usage(format!("not a transform: {value}")))?;
                request.transform = Some(index as u32);
            }
            "--position" => {
                let position = value
                    .split_once(',')
                    .and_then(|(x, y)| Some((x.parse().ok()?, y.parse().ok()?)))
                    .ok_or_else(|| Failure::usage(format!("not a position: {value}")))?;
                request.position = Some(position);
            }
            "--vrr" => request.variable_refresh_rate = Some(switch(value)?),
            "--hdr" => request.hdr = Some(switch(value)?),
            _ => return Err(Failure::usage(format!("unknown option {argument}"))),
        }
    }
    if requests.is_empty() {
        return Err(Failure::usage("set needs a display"));
    }
    Ok((requests, dry_run))
}

fn execute(command: Command) -> Result<(), Failure> {
    let mut outputs = Outputs::connect()?;
    match command {
        Command::Show { modes } => show(&mut outputs, modes),
        Command::Primary(name) => choose_primary(&outputs, &name),
        Command::Set { requests, dry_run } => {
            let setups = set_up(&outputs, &requests)?;
            change(&mut outputs, &setups, dry_run)
        }
        Command::Join { dry_run } => {
            let mut setups = outputs.setups();
            arrangement::join(&mut setups);
            change(&mut outputs, &setups, dry_run)
        }
        Command::Mirror { dry_run } => {
            let mut setups = outputs.setups();
            if setups.iter().filter(|setup| setup.enabled).count() < 2 {
                return Err(Failure::failed("mirroring needs two displays that are on"));
            }
            if !arrangement::mirror(&mut setups) {
                return Err(Failure::failed(
                    "the displays that are on have no resolution in common",
                ));
            }
            change(&mut outputs, &setups, dry_run)
        }
    }
}

fn describe_refresh(refresh: i32) -> String {
    format!("{:.3} Hz", f64::from(refresh) / 1000.0)
}

fn show(outputs: &mut Outputs, modes: bool) -> Result<(), Failure> {
    let primary = outputs.primary();
    for head in outputs.heads() {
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

fn set_mode(setup: &mut Setup, text: &str) -> bool {
    let (size, hertz) = match text.split_once('@') {
        Some((size, hertz)) => match hertz.parse::<f64>() {
            Ok(hertz) => (size, Some(hertz)),
            Err(_) => return false,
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
    let Some(hertz) = hertz else {
        setup.set_size(width, height);
        return true;
    };
    let wanted = hertz * 1000.0;
    let nearest = setup
        .head
        .refreshes_at(width, height)
        .into_iter()
        .min_by(|a, b| {
            (f64::from(*a) - wanted)
                .abs()
                .total_cmp(&(f64::from(*b) - wanted).abs())
        });
    setup.width = width;
    setup.height = height;
    // A size the display does not list is asked for as it is.
    setup.refresh = nearest.unwrap_or(wanted.round() as i32);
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

fn change(outputs: &mut Outputs, setups: &[Setup], dry_run: bool) -> Result<(), Failure> {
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
    if !outputs.keep(outputs.primary().as_deref()) {
        eprintln!("the displays are set up, but there are no settings to keep them in");
    }
    Ok(())
}
