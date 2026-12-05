pub mod args;
pub mod error;
pub mod output;

use crate::session::{self, protocol::PROTOCOL_VERSION, stale};
use args::{Cli, Command, WaitCommand};
use clap::Parser;
use clap::error::ErrorKind;
use error::CliError;
use serde_json::{Map, Value, json};

/// Resolved invocation context passed to command handlers.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub session: String,
    pub timeout_ms: u64,
}

/// Convert a clap error into the JSON result (help is a success, everything else is `usage`).
pub fn clap_error_result(e: &clap::Error) -> Result<Map<String, Value>, CliError> {
    let text = strip_ansi(&e.to_string());
    match e.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            let mut m = Map::new();
            m.insert("help".into(), json!(text.trim_end()));
            Ok(m)
        }
        _ => {
            let first = text.lines().next().unwrap_or("").trim();
            let msg = first.strip_prefix("error: ").unwrap_or(first);
            Err(CliError::usage(if msg.is_empty() {
                "invalid usage"
            } else {
                msg
            }))
        }
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn default_timeout_ms(cmd: &Command) -> u64 {
    match cmd {
        Command::Launch { .. } | Command::Wait { .. } => 10_000,
        _ => 5_000,
    }
}

fn not_implemented() -> Result<Map<String, Value>, CliError> {
    Err(CliError::internal("not implemented yet"))
}

fn dispatch(cli: &Cli, _ctx: &Ctx) -> Result<Map<String, Value>, CliError> {
    match &cli.command {
        Command::Version => {
            let mut m = Map::new();
            m.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
            m.insert("protocol".into(), json!(PROTOCOL_VERSION));
            Ok(m)
        }
        // Phases 4-7 replace these arms with local functions or `protocol::call` + `emit_raw`.
        _ => not_implemented(),
    }
}

fn run_parsed(cli: Cli) -> Result<Map<String, Value>, CliError> {
    output::set_verbose(cli.verbose);
    let name = if matches!(cli.command, Command::Version) {
        session::DEFAULT_SESSION.to_string()
    } else {
        session::resolve_name(cli.session.as_deref())?
    };
    if let Command::Wait {
        what: WaitCommand::Window { title: Some(t) },
    } = &cli.command
    {
        regex::Regex::new(t).map_err(|e| CliError::usage(format!("invalid --title regex: {e}")))?;
    }
    let ctx = Ctx {
        session: name,
        timeout_ms: cli
            .timeout
            .unwrap_or_else(|| default_timeout_ms(&cli.command)),
    };
    for s in stale::sweep() {
        output::verbose(format!("swept stale session '{}'", s.name));
    }
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&cli, &ctx)));
    r.unwrap_or_else(|_| Err(CliError::internal("internal panic")))
}

/// Entry point: returns the process exit code. Prints exactly one JSON line to stdout.
pub fn run() -> i32 {
    std::panic::set_hook(Box::new(|info| output::verbose(format!("panic: {info}"))));
    let result = match Cli::try_parse_from(std::env::args_os()) {
        Ok(cli) => run_parsed(cli),
        Err(e) => {
            // `--verbose` may precede a parse error; honor it best-effort.
            output::set_verbose(std::env::args_os().any(|a| a == "--verbose"));
            clap_error_result(&e)
        }
    };
    output::emit(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use error::ErrorCode;

    fn err_of(args: &[&str]) -> clap::Error {
        Cli::try_parse_from(std::iter::once("scryport").chain(args.iter().copied())).unwrap_err()
    }

    #[test]
    fn help_is_ok_json() {
        let m = clap_error_result(&err_of(&["--help"])).unwrap();
        let h = m["help"].as_str().unwrap();
        assert!(h.contains("Usage"));
        assert!(!h.contains('\u{1b}'));
        assert!(clap_error_result(&err_of(&["launch", "--help"])).is_ok());
    }

    #[test]
    fn usage_error_message_is_first_line() {
        let e = clap_error_result(&err_of(&["click", "abc", "1"])).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(!e.message.starts_with("error:"));
        assert!(!e.message.contains('\n'));
        assert!(e.message.contains("abc"));
        let e = clap_error_result(&err_of(&["bogus"])).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
    }

    #[test]
    fn timeouts_and_not_implemented() {
        let p = |a: &[&str]| {
            Cli::try_parse_from(std::iter::once("scryport").chain(a.iter().copied())).unwrap()
        };
        assert_eq!(
            default_timeout_ms(&p(&["launch", "--", "x"]).command),
            10_000
        );
        assert_eq!(default_timeout_ms(&p(&["wait", "exit"]).command), 10_000);
        assert_eq!(default_timeout_ms(&p(&["status"]).command), 5_000);
        let cli = p(&["status"]);
        let ctx = Ctx {
            session: "default".into(),
            timeout_ms: 1,
        };
        let e = dispatch(&cli, &ctx).unwrap_err();
        assert_eq!(
            (e.code, e.message.as_str()),
            (ErrorCode::Internal, "not implemented yet")
        );
        let v = dispatch(&p(&["version"]), &ctx).unwrap();
        assert_eq!(v["protocol"], 1);
        assert_eq!(v["version"], "0.1.0");
    }

    #[test]
    fn strips_ansi() {
        assert_eq!(strip_ansi("\u{1b}[1mhi\u{1b}[0m"), "hi");
    }
}
