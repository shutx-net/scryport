#![allow(
    clippy::result_large_err,
    reason = "CliError is the uniform, spec-shaped error type; its size is irrelevant here"
)]

mod cli;
mod session;
mod supervisor;
mod x11;

fn main() {
    std::process::exit(cli::run())
}
