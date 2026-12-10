#![allow(
    clippy::result_large_err,
    reason = "CliError is the uniform, spec-shaped error type; its size is irrelevant here"
)]

mod cli;
mod mcp;
mod session;
mod supervisor;
mod visual;
mod x11;

#[expect(
    clippy::disallowed_methods,
    reason = "the only process exit: cli::run has already written the JSON line (spec §7.1, §7.2)"
)]
fn main() {
    std::process::exit(cli::run())
}
