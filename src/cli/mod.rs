pub mod args;
pub mod compare;
pub mod error;
pub mod events;
pub mod inspect;
pub mod launch;
pub mod lifecycle;
pub mod output;
pub mod runner;
pub mod scenario;

use crate::session::meta::SessionState;
use crate::session::{self, protocol::PROTOCOL_VERSION, stale};
use args::{Cli, Command, WaitCommand};
use clap::error::ErrorKind;
use clap::{Parser, ValueEnum};
use error::CliError;
use serde_json::{Map, Value, json};

/// Resolved invocation context passed to command handlers.
#[derive(Debug, Clone)]
pub struct Ctx {
    pub session: String,
    pub timeout_ms: u64,
    /// The targeted session was a stale one with state `display_lost` that the sweep just removed.
    pub display_lost: bool,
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
            // Everything before the "Usage:" / "For more information" trailer, on one line.
            let msg = text
                .lines()
                .map(str::trim)
                .take_while(|l| !l.starts_with("Usage:") && !l.starts_with("For more information"))
                .filter(|l| !l.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let msg = msg.strip_prefix("error: ").unwrap_or(&msg);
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
        Command::Test { .. } => 600_000,
        _ => 5_000,
    }
}

/// Make `p` absolute against the CLI's working directory (the supervisor's differs).
fn absolute(p: &std::path::Path) -> Result<std::path::PathBuf, CliError> {
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    std::env::current_dir()
        .map(|d| d.join(p))
        .map_err(|e| CliError::internal(format!("cannot determine the working directory: {e}")))
}

/// The command-line spelling of a `ValueEnum` value.
fn value_name<T: ValueEnum>(v: &T) -> String {
    v.to_possible_value()
        .map(|p| p.get_name().to_string())
        .unwrap_or_default()
}

fn dispatch(cli: &Cli, ctx: &Ctx) -> Result<Map<String, Value>, CliError> {
    match &cli.command {
        Command::Launch {
            replace,
            width,
            height,
            env,
            cwd,
            no_wait,
            idle_timeout,
            command,
        } => launch::run(
            ctx,
            &launch::Opts {
                replace: *replace,
                width: *width,
                height: *height,
                env,
                cwd: cwd.as_deref(),
                no_wait: *no_wait,
                idle_timeout: *idle_timeout,
                command,
            },
        ),
        Command::Status => lifecycle::call_session(ctx, "status", json!({})),
        Command::Logs { stream, tail } => {
            let stream = stream
                .and_then(|s| s.to_possible_value())
                .map(|v| v.get_name().to_string());
            lifecycle::call_session(ctx, "logs", json!({"stream": stream, "tail": tail}))
        }
        Command::Stop { all } => lifecycle::stop(ctx, *all),
        Command::Sessions => lifecycle::sessions(),
        Command::Version => {
            let mut m = Map::new();
            m.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
            m.insert("protocol".into(), json!(PROTOCOL_VERSION));
            Ok(m)
        }
        Command::Compare {
            expected,
            actual,
            threshold,
            max_diff_pixels,
            mask,
            diff,
        } => compare::run(&compare::Opts {
            expected,
            actual,
            threshold: *threshold,
            max_diff_pixels: *max_diff_pixels,
            masks: mask,
            diff: diff.as_deref(),
        }),
        Command::Test {
            scenarios,
            artifacts,
            baselines,
            update_baselines,
        } => runner::run(
            ctx,
            cli.session.as_deref(),
            &runner::Opts {
                scenarios,
                artifacts,
                baselines: baselines.as_deref(),
                update: *update_baselines,
            },
        ),
        Command::Windows => lifecycle::call_session(ctx, "windows", json!({})),
        Command::Screenshot { output, window } => {
            let output = output.as_deref().map(absolute).transpose()?;
            lifecycle::call_session(
                ctx,
                "screenshot",
                json!({"output": output, "window": window.map(|w| w.0)}),
            )
        }
        Command::Wait {
            what: WaitCommand::Window { title },
        } => lifecycle::call_session(ctx, "wait_window", json!({"title": title})),
        Command::Wait {
            what:
                WaitCommand::Stable {
                    quiet_ms,
                    window,
                    mask,
                },
        } => {
            let masks: Vec<Value> = mask.iter().map(crate::visual::diff::rect_json).collect();
            lifecycle::call_session(
                ctx,
                "wait_stable",
                json!({"quiet_ms": quiet_ms, "window": window.map(|w| w.0), "masks": masks}),
            )
        }
        Command::Wait {
            what: WaitCommand::Exit,
        } => lifecycle::call_session(ctx, "wait_exit", json!({})),
        Command::Wait {
            what: WaitCommand::Adapter,
        } => lifecycle::call_session(ctx, "wait_adapter", json!({})),
        Command::Wait {
            what: WaitCommand::Frames { count },
        } => inspect::wait_frames(ctx, *count),
        Command::Wait {
            what:
                WaitCommand::Log {
                    match_,
                    since,
                    level,
                },
        } => lifecycle::call_session(
            ctx,
            "wait_log",
            json!({"match": match_, "since": since, "level": level.as_str()}),
        ),
        Command::Inspect { what } => inspect::run(ctx, what),
        Command::Resize {
            width,
            height,
            window,
        } => lifecycle::call_session(
            ctx,
            "resize",
            json!({"width": width, "height": height, "window": window.map(|w| w.0)}),
        ),
        Command::Move { x, y, node, window } => lifecycle::call_session(
            ctx,
            "move",
            match node {
                Some(id) => json!({"node": id}),
                None => json!({"x": x, "y": y, "window": window.map(|w| w.0)}),
            },
        ),
        Command::Click {
            x,
            y,
            node,
            button,
            count,
            hold_ms,
            window,
        } => lifecycle::call_session(
            ctx,
            "click",
            match node {
                Some(id) => json!({"node": id, "button": value_name(button), "count": count,
                                   "hold_ms": hold_ms}),
                None => json!({"x": x, "y": y, "button": value_name(button), "count": count,
                               "hold_ms": hold_ms, "window": window.map(|w| w.0)}),
            },
        ),
        Command::Drag {
            x1,
            y1,
            x2,
            y2,
            button,
            duration_ms,
            window,
        } => lifecycle::call_session(
            ctx,
            "drag",
            json!({"x1": x1, "y1": y1, "x2": x2, "y2": y2, "button": value_name(button),
                   "duration_ms": duration_ms, "window": window.map(|w| w.0)}),
        ),
        Command::Scroll {
            direction,
            count,
            at,
            node,
            window,
        } => lifecycle::call_session(
            ctx,
            "scroll",
            match node {
                Some(id) => json!({"direction": value_name(direction), "count": count,
                                   "node": id}),
                None => json!({"direction": value_name(direction), "count": count,
                               "at": at.map(|p| json!({"x": p.x, "y": p.y})),
                               "window": window.map(|w| w.0)}),
            },
        ),
        Command::Key { combo, hold_ms } => {
            lifecycle::call_session(ctx, "key", json!({"combo": combo, "hold_ms": hold_ms}))
        }
        Command::Type { text } => {
            // Nothing reaches the supervisor when the text has an unsupported character.
            crate::x11::keymap::validate_text(text)?;
            lifecycle::call_session(ctx, "type", json!({"text": text}))
        }
        Command::Dispatch { events } => {
            lifecycle::call_session(ctx, "dispatch", json!({"events": events.0}))
        }
        Command::Supervisor { .. } => Err(CliError::internal("unexpected __supervisor command")),
        Command::Mcp => Err(CliError::internal("unexpected mcp command")),
    }
}

fn run_parsed(cli: Cli) -> Result<Map<String, Value>, CliError> {
    output::set_verbose(cli.verbose);
    // `version`, `compare` and `test` use no session of the environment: `test` starts sessions
    // of its own (`--session` or `test-<pid>-<n>`), never `SCRYPORT_SESSION` or `default`.
    let name = if matches!(
        cli.command,
        Command::Version | Command::Compare { .. } | Command::Test { .. }
    ) {
        session::DEFAULT_SESSION.to_string()
    } else {
        session::resolve_name(cli.session.as_deref())?
    };
    match &cli.command {
        Command::Wait {
            what: WaitCommand::Window { title: Some(t) },
        } => {
            regex::Regex::new(t)
                .map_err(|e| CliError::usage(format!("invalid --title regex: {e}")))?;
        }
        Command::Wait {
            what: WaitCommand::Log {
                match_: Some(m), ..
            },
        } => {
            regex::Regex::new(m)
                .map_err(|e| CliError::usage(format!("invalid --match regex: {e}")))?;
        }
        _ => {}
    }
    let ctx = Ctx {
        session: name,
        timeout_ms: cli
            .timeout
            .unwrap_or_else(|| default_timeout_ms(&cli.command)),
        display_lost: false,
    };
    let mut display_lost = false;
    for s in stale::sweep() {
        output::verbose(format!("swept stale session '{}'", s.name));
        if s.name == ctx.session && s.state == Some(SessionState::DisplayLost) {
            display_lost = true;
        }
    }
    let ctx = Ctx {
        display_lost,
        ..ctx
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&cli, &ctx)));
    r.unwrap_or_else(|_| Err(CliError::internal("internal panic")))
}

/// Entry point: returns the process exit code. Prints exactly one JSON line to stdout.
pub fn run() -> i32 {
    std::panic::set_hook(Box::new(|info| output::verbose(format!("panic: {info}"))));
    let result = match Cli::try_parse_from(std::env::args_os()) {
        Ok(Cli {
            command: Command::Supervisor { dir, ready_fd },
            ..
        }) => {
            // The supervisor has no terminal: panics must reach supervisor.log.
            std::panic::set_hook(Box::new(|info| {
                crate::supervisor::diag(format_args!("panic: {info}"));
            }));
            return crate::supervisor::run(dir, ready_fd);
        }
        Ok(cli) if matches!(cli.command, Command::Mcp) => {
            output::set_verbose(cli.verbose);
            if cli.session.is_some() || cli.timeout.is_some() {
                // The server keeps no session or deadline of its own (doc/phase4.md §5.1).
                Err(
                    CliError::usage("--session and --timeout cannot be used with mcp")
                        .hint("pass `session` and `timeout_ms` as tool arguments"),
                )
            } else {
                return crate::mcp::serve();
            }
        }
        Ok(cli) => run_parsed(cli),
        Err(e) => {
            // `--verbose` may precede a parse error; honor it best-effort.
            output::set_verbose(std::env::args_os().any(|a| a == "--verbose"));
            clap_error_result(&e)
        }
    };
    let interrupted = matches!(&result, Err(e) if e.code == error::ErrorCode::Interrupted);
    let code = output::emit(result);
    // `test` ends by the signal that interrupted it, once its result is out, so that a shell loop
    // or a parent sees a signalled process (doc/phase4.md §7.1). The default action is restored
    // first; if the process somehow survives, the exit code of the error stands.
    if interrupted && let Some(sig) = runner::interrupted_signal() {
        let _ = signal_hook::low_level::emulate_default_handler(sig);
    }
    code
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
    fn default_timeouts_and_version() {
        let p = |a: &[&str]| {
            Cli::try_parse_from(std::iter::once("scryport").chain(a.iter().copied())).unwrap()
        };
        assert_eq!(
            default_timeout_ms(&p(&["launch", "--", "x"]).command),
            10_000
        );
        assert_eq!(default_timeout_ms(&p(&["wait", "exit"]).command), 10_000);
        assert_eq!(default_timeout_ms(&p(&["wait", "frames"]).command), 10_000);
        assert_eq!(default_timeout_ms(&p(&["status"]).command), 5_000);
        assert_eq!(default_timeout_ms(&p(&["inspect", "state"]).command), 5_000);
        assert_eq!(default_timeout_ms(&p(&["inspect", "tree"]).command), 5_000);
        let ctx = Ctx {
            session: "default".into(),
            timeout_ms: 1,
            display_lost: false,
        };
        let v = dispatch(&p(&["version"]), &ctx).unwrap();
        assert_eq!(v["protocol"], 1);
        assert_eq!(v["version"], "0.1.0");
    }

    #[test]
    fn usage_message_names_missing_arguments() {
        let e = clap_error_result(&err_of(&["click", "5"])).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(
            e.message
                .starts_with("the following required arguments were not provided:"),
            "{}",
            e.message
        );
        assert!(e.message.contains("<Y>"), "{}", e.message);
        assert!(!e.message.contains('\n'));
        assert!(!e.message.contains("Usage:"));
        assert!(!e.message.contains("For more information"));
    }

    #[test]
    fn strips_ansi() {
        assert_eq!(strip_ansi("\u{1b}[1mhi\u{1b}[0m"), "hi");
    }
}
