//! `meridian output`: the displays as the compositor has them, set up over
//! the output management protocol, and their brightness over
//! meridian-daemon.

use std::process::ExitCode;

use clap::Args;
use clap_complete::ArgValueCandidates;
use meridian_displays::command::{self as displays, Failure, SETTINGS};

use crate::{Client, brightness, completions, msg};

const HELP: &str = "\
  output                            every display
  output --modes                    with the modes each can show
  output NAME                       one display, with its modes
  output focused                    the display the pointer is on
  output NAME SETTING...            set it up, kept for the next time the same
                                    displays are plugged in; more displays may
                                    follow, each with its settings:
      on | off
      mode WIDTHxHEIGHT[@HZ]
      scale SCALE
      position X,Y
      transform normal|90|180|270|flipped|flipped-90|flipped-180|flipped-270
      vrr on|off                    the variable refresh rate
      hdr on|off                    high dynamic range
      hdr-peak NITS|edid            how bright HDR is drawn at most, in cd/m²,
                                    in place of what the display's EDID says
      ten-bit on|off                10 bits a colour channel; off holds the
                                    link to the display to 8 as well
  output mirror | join              showing the same, or side by side
  output primary NAME|none
  output [NAME|all] power on|off    dark, staying in the layout, until any input
  output [NAME|current|all] brightness [LEVEL | up [STEP] | down [STEP]]
                                    from 0 to 1 or in percent, of the display
                                    under the pointer unless named
  output brightness osd LEVEL       shows a level without setting it";

#[derive(Debug, Args)]
#[command(after_help = HELP, allow_negative_numbers = true)]
pub struct OutputCommand {
    #[command(flatten)]
    pub client: Client,
    /// With the modes each display can show.
    #[arg(long)]
    modes: bool,
    /// Only tries the setup.
    #[arg(long)]
    dry_run: bool,
    /// Sets the displays up for now only, keeping nothing.
    #[arg(long)]
    once: bool,
    #[arg(
        value_name = "NAME|focused|mirror|join|primary|brightness",
        add = ArgValueCandidates::new(completions::output_words)
    )]
    words: Vec<String>,
}

impl OutputCommand {
    fn wire_words(&self) -> Vec<String> {
        std::iter::once("output".to_owned())
            .chain(self.words.iter().cloned())
            .collect()
    }
}

pub fn run(command: &OutputCommand) -> ExitCode {
    let client = &command.client;
    let words: Vec<&str> = command.words.iter().map(String::as_str).collect();
    let keep = !command.once;
    let done = |result: Result<(), Failure>| match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Usage(message)) => {
            eprintln!("meridian: {message}");
            ExitCode::from(2)
        }
        Err(Failure::Failed(message)) => msg::refuse(client, "output", &message),
    };
    if let Some(at) = words.iter().position(|&word| word == "brightness") {
        let target = match &words[..at] {
            [] => None,
            [target] => Some(*target),
            _ => {
                return done(Err(Failure::Usage(
                    "brightness is of one display, current or all".to_owned(),
                )));
            }
        };
        return brightness_of(client, target, &command.words[at + 1..]);
    }
    match words.as_slice() {
        [] if command.modes => done(displays::show(None, true)),
        [] => msg::ask(client, &["output".to_owned()]),
        ["focused"] => focused(client),
        ["mirror"] => done(displays::mirror(command.dry_run, keep)),
        ["join"] => done(displays::join(command.dry_run, keep)),
        ["primary", name] => done(displays::primary(name)),
        ["primary", ..] => done(Err(Failure::Usage(
            "primary takes a display, or none".to_owned(),
        ))),
        ["power", _] | [_, "power", _] => msg::ask(client, &command.wire_words()),
        [name] => done(displays::show(Some(name), true)),
        [_, setting, ..] if SETTINGS.contains(setting) => {
            done(displays::set(&command.words, command.dry_run, keep))
        }
        [_, other, ..] => done(Err(Failure::Usage(format!(
            "{other} is not a setting: {}",
            SETTINGS.join(", ")
        )))),
    }
}

fn focused(client: &Client) -> ExitCode {
    let Some(mut answer) = msg::query(client, &["output"]) else {
        return msg::ask(client, &["output".to_owned()]);
    };
    if let Some(outputs) = answer["outputs"].as_array_mut() {
        outputs.retain(|output| output["pointer"] == true);
        if outputs.is_empty() {
            return msg::refuse(client, "output", "the pointer is on no display");
        }
    }
    msg::answer(client, "output", &answer)
}

fn brightness_of(client: &Client, target: Option<&str>, words: &[String]) -> ExitCode {
    let current = msg::socket(client).and_then(|socket| msg::pointer_output(&socket));
    match brightness::run(target, words, current.as_deref()) {
        Ok(answer) => msg::answer(client, "brightness", &answer),
        Err(brightness::Failure::Usage(usage)) => {
            eprintln!("{usage}");
            ExitCode::from(2)
        }
        Err(brightness::Failure::Failed(error)) => msg::refuse(client, "brightness", &error),
    }
}
