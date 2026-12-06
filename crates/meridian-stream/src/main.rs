//! Unprivileged streaming CLI (`connect`, `play`, `encode`, pairing, and
//! launcher for `libexec/meridian-stream-serve`).

use std::process::ExitCode;

fn main() -> ExitCode {
    meridian_stream::run_cli()
}
