// CliError is the uniform error type (spec-shaped struct with Value details); size is irrelevant here.
#![allow(clippy::result_large_err)]

// Later phases (supervisor, input, ...) use the not-yet-called parts of these modules.
#[allow(dead_code)]
mod cli;
#[allow(dead_code)]
mod session;
#[allow(dead_code)]
mod supervisor;
#[allow(dead_code)]
mod x11;

fn main() {
    std::process::exit(cli::run())
}
