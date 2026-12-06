//! Privileged streaming host binary (installed to `libexec` with
//! `cap_sys_nice=p` so RGB-to-NV12 capture conversion preempts games).

use std::process::ExitCode;

use clap::Parser;
use meridian_stream::ServeArgs;

#[derive(Debug, Parser)]
#[command(version, about = "Stream this PC's display to paired devices")]
struct Cli {
    #[command(flatten)]
    serve: ServeArgs,
}

fn main() -> ExitCode {
    meridian_stream::run_serve(&Cli::parse().serve)
}
