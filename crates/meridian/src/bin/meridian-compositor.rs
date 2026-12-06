//! Privileged Wayland compositor binary (installed to `libexec` with
//! `cap_sys_nice=p`). Started by `/usr/bin/meridian` after the unprivileged
//! launcher spawns `spawner` with the user's unstripped environment.

use std::process::ExitCode;

use clap::Parser;
use meridian::launcher::CompositorArgs;

#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    compositor: CompositorArgs,
}

fn main() -> ExitCode {
    meridian_malloc::share_arenas();
    meridian::launcher::run(Cli::parse().compositor)
}
