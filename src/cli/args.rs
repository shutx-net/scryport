use crate::cli::events::Events;
use crate::visual::diff::{DEFAULT_MAX_DIFF_PIXELS, DEFAULT_THRESHOLD, parse_mask};
use crate::x11::capture::Rect;
use clap::{Parser, Subcommand, ValueEnum, value_parser};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(
    name = "scryport",
    about = "Headless X11 harness for GUI apps",
    disable_version_flag = true
)]
pub struct Cli {
    /// Session name (default: $SCRYPORT_SESSION or "default")
    #[arg(long, global = true)]
    pub session: Option<String>,
    /// Command timeout in milliseconds (default: 10000 for launch/wait, 600000 for test, 5000
    /// otherwise)
    #[arg(long, global = true)]
    pub timeout: Option<u64>,
    /// Print diagnostics to stderr
    #[arg(long, global = true)]
    pub verbose: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// A log level (doc/phase5.md §7.1): `--level` selects the entries at or above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    /// The spelling `--level` takes, also used in the supervisor request.
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Button {
    Left,
    Middle,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

pub fn parse_window_id(s: &str) -> Result<WindowId, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => s.parse::<u32>(),
    };
    r.map(WindowId)
        .map_err(|_| format!("invalid window id '{s}' (use 0x-prefixed hex or decimal)"))
}

pub fn parse_point(s: &str) -> Result<Point, String> {
    let bad = || format!("invalid point '{s}' (expected X,Y)");
    let (x, y) = s.split_once(',').ok_or_else(bad)?;
    Ok(Point {
        x: x.trim().parse().map_err(|_| bad())?,
        y: y.trim().parse().map_err(|_| bad())?,
    })
}

pub fn parse_env(s: &str) -> Result<String, String> {
    match s.split_once('=') {
        Some((k, _)) if !k.is_empty() => Ok(s.to_string()),
        _ => Err(format!(
            "invalid --env '{s}' (expected KEY=VALUE with a non-empty KEY)"
        )),
    }
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Create a session and start the application
    Launch {
        /// Stop an existing session of the same name first
        #[arg(long)]
        replace: bool,
        #[arg(long, default_value_t = 1280, value_parser = value_parser!(u32).range(1..))]
        width: u32,
        #[arg(long, default_value_t = 800, value_parser = value_parser!(u32).range(1..))]
        height: u32,
        /// Extra environment variable for the app (repeatable)
        #[arg(long = "env", value_name = "KEY=VALUE", value_parser = parse_env)]
        env: Vec<String>,
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Return as soon as the app process has started
        #[arg(long)]
        no_wait: bool,
        /// Seconds without CLI requests before the session stops itself (0 disables)
        #[arg(long, default_value_t = 1800)]
        idle_timeout: u64,
        /// Application command, after `--`
        #[arg(last = true, required = true, value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// Show session and application state
    Status,
    /// List sessions
    Sessions,
    /// Stop the session
    Stop {
        #[arg(long)]
        all: bool,
    },
    /// Show the tail of the application's output
    Logs {
        #[arg(long, value_enum)]
        stream: Option<Stream>,
        #[arg(long, default_value_t = 50)]
        tail: usize,
    },
    /// List top-level windows
    Windows,
    /// Resize a window
    Resize {
        #[arg(value_parser = value_parser!(u32).range(1..))]
        width: u32,
        #[arg(value_parser = value_parser!(u32).range(1..))]
        height: u32,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Save a PNG screenshot
    Screenshot {
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Move the pointer
    #[command(allow_negative_numbers = true)]
    Move {
        #[arg(required_unless_present = "node")]
        x: Option<i32>,
        #[arg(required_unless_present = "node")]
        y: Option<i32>,
        /// Debug Adapter scene node: act at the centre of its screen_bounds
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["x", "y", "window"])]
        node: Option<String>,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Click
    #[command(allow_negative_numbers = true)]
    Click {
        #[arg(required_unless_present = "node")]
        x: Option<i32>,
        #[arg(required_unless_present = "node")]
        y: Option<i32>,
        /// Debug Adapter scene node: act at the centre of its screen_bounds
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["x", "y", "window"])]
        node: Option<String>,
        #[arg(long, value_enum, default_value_t = Button::Left)]
        button: Button,
        #[arg(long, default_value_t = 1, value_parser = value_parser!(u32).range(1..))]
        count: u32,
        #[arg(long, default_value_t = 50)]
        hold_ms: u64,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Drag
    #[command(allow_negative_numbers = true)]
    Drag {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        #[arg(long, value_enum, default_value_t = Button::Left)]
        button: Button,
        #[arg(long, default_value_t = 300)]
        duration_ms: u64,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Scroll the wheel
    #[command(allow_negative_numbers = true)]
    Scroll {
        #[arg(value_enum)]
        direction: Direction,
        #[arg(long, default_value_t = 1, value_parser = value_parser!(u32).range(1..))]
        count: u32,
        /// Pointer position as X,Y
        #[arg(long, value_parser = parse_point, allow_hyphen_values = true)]
        at: Option<Point>,
        /// Debug Adapter scene node: scroll at the centre of its screen_bounds
        #[arg(long, allow_hyphen_values = true, conflicts_with_all = ["at", "window"])]
        node: Option<String>,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
    },
    /// Press a key combination such as ctrl+s
    Key {
        combo: String,
        #[arg(long, default_value_t = 50)]
        hold_ms: u64,
    },
    /// Type text
    Type { text: String },
    /// Send input events to the application through its Debug Adapter, not through X
    Dispatch {
        /// One event object or an array of 1 to 64, such as '{"type":"key_down","key":"Return"}'
        #[arg(value_parser = crate::cli::events::parse_events, allow_hyphen_values = true, value_name = "EVENTS")]
        events: Events,
    },
    /// Wait for a condition
    Wait {
        #[command(subcommand)]
        what: WaitCommand,
    },
    /// Read the application's state and scene through its Debug Adapter
    Inspect {
        #[command(subcommand)]
        what: InspectCommand,
    },
    /// Compare two PNG images
    Compare {
        /// The reference image (a baseline, or an earlier screenshot)
        expected: PathBuf,
        /// The image to check
        actual: PathBuf,
        /// A pixel differs when its largest channel difference is greater than this (0-255)
        #[arg(long, default_value_t = DEFAULT_THRESHOLD)]
        threshold: u8,
        /// The images match when at most this many pixels differ
        #[arg(long, default_value_t = DEFAULT_MAX_DIFF_PIXELS)]
        max_diff_pixels: u64,
        /// Rectangle that is not compared (repeatable)
        #[arg(long = "mask", value_name = "X,Y,W,H", value_parser = parse_mask, allow_hyphen_values = true)]
        mask: Vec<Rect>,
        /// Write an image of the differences here
        #[arg(long, value_name = "PATH")]
        diff: Option<PathBuf>,
    },
    /// Run scenario files (regression tests)
    Test {
        /// Scenario files, or directories whose *.json files are run in name order
        #[arg(required = true, value_name = "SCENARIO")]
        scenarios: Vec<PathBuf>,
        /// Directory for logs, screenshots and report.json
        #[arg(long, value_name = "DIR", default_value = "scryport-artifacts")]
        artifacts: PathBuf,
        /// Directory that relative baseline paths are resolved against (default: the
        /// directory of each scenario file)
        #[arg(long, value_name = "DIR")]
        baselines: Option<PathBuf>,
        /// Write the baselines that are missing or do not match
        #[arg(long)]
        update_baselines: bool,
    },
    /// Print the version
    Version,
    /// Serve the commands as MCP tools over stdio (JSON-RPC on stdin and stdout)
    // --session and --timeout are global (and still parsed here, which makes them a usage error
    // for `mcp`, doc/phase4.md I-24), but they do not apply: the template leaves them out of the
    // help (doc/phase5.md §10.4).
    #[command(help_template = "\
{about-with-newline}
{usage-heading} {usage}

Options:
      --verbose  Print diagnostics to stderr
  -h, --help     Print help
")]
    Mcp,
    /// Internal: run the detached session supervisor
    #[command(name = "__supervisor", hide = true)]
    Supervisor {
        dir: PathBuf,
        #[arg(long)]
        ready_fd: i32,
    },
}

#[derive(Subcommand, Debug)]
pub enum WaitCommand {
    /// Wait for a window to appear
    Window {
        /// Regular expression matched against the window title
        #[arg(long, allow_hyphen_values = true)]
        title: Option<String>,
    },
    /// Wait until the screen stops changing
    Stable {
        #[arg(long, default_value_t = 300)]
        quiet_ms: u64,
        #[arg(long, value_parser = parse_window_id)]
        window: Option<WindowId>,
        /// Rectangle that is ignored (repeatable); with --window, relative to the top-left of the
        /// captured part of the window (the `origin` of `screenshot --window`)
        #[arg(long = "mask", value_name = "X,Y,W,H", value_parser = parse_mask, allow_hyphen_values = true)]
        mask: Vec<Rect>,
    },
    /// Wait for the application to exit
    Exit,
    /// Wait until the Debug Adapter is connected
    Adapter,
    /// Wait until the application has presented N more frames
    Frames {
        /// Frames to wait for, counted after the one that receives the request
        #[arg(long, default_value_t = 3, value_parser = value_parser!(u32).range(1..=600))]
        count: u32,
    },
    /// Wait for a log entry the application sent through its Debug Adapter (not its
    /// stdout/stderr, see `logs`)
    Log {
        /// Regular expression matched against the message
        #[arg(long = "match", value_name = "REGEX", allow_hyphen_values = true)]
        match_: Option<String>,
        /// Only entries with a number greater than this (use `last_seq` of `inspect log`)
        #[arg(long, default_value_t = 0)]
        since: u64,
        /// Only entries at or above this level
        #[arg(long, value_enum, default_value_t = LogLevel::Debug)]
        level: LogLevel,
    },
}

#[derive(Subcommand, Debug)]
pub enum InspectCommand {
    /// Print the application-defined state
    State {
        /// RFC 6901 JSON Pointer: return only that part of the state
        #[arg(long, value_name = "PTR", allow_hyphen_values = true)]
        pointer: Option<String>,
        /// Write the full result to this file and print only a summary
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// List scene nodes (pre-order) with their window and screen bounds
    Tree {
        /// Start at this node ID (default: the whole scene)
        #[arg(long, allow_hyphen_values = true)]
        root: Option<String>,
        /// Levels below the start to return (1 = its direct children)
        #[arg(long, value_parser = value_parser!(u32).range(1..))]
        depth: Option<u32>,
        /// Return at most this many nodes
        #[arg(long, default_value_t = 200, value_parser = value_parser!(u32).range(1..))]
        limit: u32,
        /// Only nodes of exactly this type
        #[arg(long = "type", value_name = "TYPE", allow_hyphen_values = true)]
        type_: Option<String>,
        /// Only nodes whose label contains this text (case-sensitive)
        #[arg(long, allow_hyphen_values = true)]
        label: Option<String>,
        /// Write the full result to this file and print only a summary
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Print one scene node
    Node {
        /// Node ID
        #[arg(allow_hyphen_values = true)]
        id: String,
    },
    /// Print frame rate and frame-time metrics
    Metrics,
    /// Save the frame the application rendered, as a PNG, through its Debug Adapter
    Frame {
        /// Write the PNG here (default: a file in the session's shots directory)
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
    },
    /// Print the log entries the application sent through its Debug Adapter (not its
    /// stdout/stderr, see `logs`)
    Log {
        /// Only entries with a number greater than this
        #[arg(long, default_value_t = 0)]
        since: u64,
        /// Only entries at or above this level
        #[arg(long, value_enum, default_value_t = LogLevel::Debug)]
        level: LogLevel,
        /// Return at most this many entries (the newest)
        #[arg(long, default_value_t = 50, value_parser = value_parser!(u32).range(1..=10000))]
        tail: u32,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::error::ErrorKind;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("scryport").chain(args.iter().copied()))
    }

    fn cmd(args: &[&str]) -> Command {
        parse(args).unwrap().command
    }

    fn kind(args: &[&str]) -> ErrorKind {
        parse(args).unwrap_err().kind()
    }

    #[test]
    fn launch_full() {
        let cli = parse(&[
            "--session",
            "s1",
            "launch",
            "--env",
            "A=B",
            "--env",
            "C=",
            "--no-wait",
            "--replace",
            "--width",
            "640",
            "--height",
            "480",
            "--cwd",
            "/x",
            "--idle-timeout",
            "0",
            "--",
            "sh",
            "-c",
            "x",
        ])
        .unwrap();
        assert_eq!(cli.session.as_deref(), Some("s1"));
        match cli.command {
            Command::Launch {
                replace,
                width,
                height,
                env,
                cwd,
                no_wait,
                idle_timeout,
                command,
            } => {
                assert!(replace && no_wait);
                assert_eq!((width, height, idle_timeout), (640, 480, 0));
                assert_eq!(env, ["A=B", "C="]);
                assert_eq!(cwd, Some(PathBuf::from("/x")));
                assert_eq!(command, ["sh", "-c", "x"]);
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn launch_defaults_and_errors() {
        match cmd(&["launch", "--", "./app"]) {
            Command::Launch {
                width,
                height,
                idle_timeout,
                env,
                ..
            } => {
                assert_eq!((width, height, idle_timeout), (1280, 800, 1800));
                assert!(env.is_empty());
            }
            c => panic!("{c:?}"),
        }
        assert_eq!(kind(&["launch"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            kind(&["launch", "--env", "=x", "--", "a"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            kind(&["launch", "--env", "nokv", "--", "a"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            kind(&["launch", "--width", "0", "--", "a"]),
            ErrorKind::ValueValidation
        );
    }

    fn help_of(args: &[&str]) -> String {
        let e = parse(args).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::DisplayHelp, "{args:?}");
        e.to_string()
    }

    #[test]
    fn the_mcp_help_lists_only_its_own_flags() {
        for args in [&["mcp", "--help"][..], &["help", "mcp"]] {
            let h = help_of(args);
            assert!(h.contains("--verbose"), "{h}");
            assert!(h.contains("--help"), "{h}");
            assert!(!h.contains("--session"), "{h}");
            assert!(!h.contains("--timeout"), "{h}");
        }
        for args in [&["--help"][..], &["click", "--help"]] {
            let h = help_of(args);
            assert!(h.contains("--session") && h.contains("--timeout"), "{h}");
        }
    }

    #[test]
    fn the_mcp_still_parses_the_global_flags_for_the_usage_error() {
        let cli = parse(&["mcp", "--session=x"]).unwrap();
        assert_eq!(cli.session.as_deref(), Some("x"));
        assert!(matches!(cli.command, Command::Mcp));
        assert_eq!(parse(&["--timeout", "5", "mcp"]).unwrap().timeout, Some(5));
    }

    #[test]
    fn global_flags_anywhere() {
        let cli = parse(&["status", "--session", "x", "--timeout", "99", "--verbose"]).unwrap();
        assert_eq!(cli.session.as_deref(), Some("x"));
        assert_eq!(cli.timeout, Some(99));
        assert!(cli.verbose);
    }

    #[test]
    fn simple_commands() {
        assert!(matches!(cmd(&["status"]), Command::Status));
        assert!(matches!(cmd(&["sessions"]), Command::Sessions));
        assert!(matches!(cmd(&["windows"]), Command::Windows));
        assert!(matches!(cmd(&["version"]), Command::Version));
        assert!(matches!(cmd(&["mcp"]), Command::Mcp));
        assert!(matches!(cmd(&["mcp", "--verbose"]), Command::Mcp));
        assert!(matches!(cmd(&["stop"]), Command::Stop { all: false }));
        assert!(matches!(
            cmd(&["stop", "--all"]),
            Command::Stop { all: true }
        ));
        assert!(matches!(
            cmd(&["logs", "--stream", "stderr", "--tail", "7"]),
            Command::Logs {
                stream: Some(Stream::Stderr),
                tail: 7
            }
        ));
        assert!(matches!(
            cmd(&["logs"]),
            Command::Logs {
                stream: None,
                tail: 50
            }
        ));
    }

    #[test]
    fn resize_and_screenshot() {
        assert!(matches!(
            cmd(&["resize", "640", "480", "--window", "0x400001"]),
            Command::Resize {
                width: 640,
                height: 480,
                window: Some(WindowId(0x400001))
            }
        ));
        assert_eq!(kind(&["resize", "0", "5"]), ErrorKind::ValueValidation);
        match cmd(&["screenshot", "--output", "a.png", "--window", "42"]) {
            Command::Screenshot { output, window } => {
                assert_eq!(output, Some(PathBuf::from("a.png")));
                assert_eq!(window, Some(WindowId(42)));
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn negative_coordinates() {
        assert!(matches!(
            cmd(&["move", "-5", "-10", "--window", "0x400001"]),
            Command::Move {
                x: Some(-5),
                y: Some(-10),
                node: None,
                window: Some(WindowId(0x400001))
            }
        ));
        assert!(matches!(
            cmd(&["click", "-1", "2"]),
            Command::Click {
                x: Some(-1),
                y: Some(2),
                node: None,
                button: Button::Left,
                count: 1,
                hold_ms: 50,
                window: None
            }
        ));
        assert!(matches!(
            cmd(&[
                "drag",
                "-1",
                "-2",
                "-3",
                "-4",
                "--button",
                "right",
                "--duration-ms",
                "10"
            ]),
            Command::Drag {
                x1: -1,
                y1: -2,
                x2: -3,
                y2: -4,
                button: Button::Right,
                duration_ms: 10,
                ..
            }
        ));
    }

    #[test]
    fn click_options_and_errors() {
        assert!(matches!(
            cmd(&[
                "click",
                "1",
                "2",
                "--button",
                "middle",
                "--count",
                "2",
                "--hold-ms",
                "5"
            ]),
            Command::Click {
                button: Button::Middle,
                count: 2,
                hold_ms: 5,
                ..
            }
        ));
        assert_eq!(kind(&["click", "abc", "1"]), ErrorKind::ValueValidation);
        assert_eq!(
            kind(&["click", "1", "2", "--count", "0"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(kind(&["click", "1"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            kind(&["click", "1", "2", "--window", "zz"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(kind(&["bogus"]), ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn scroll_at() {
        assert!(matches!(
            cmd(&["scroll", "down", "--count", "3", "--at", "10,20"]),
            Command::Scroll {
                direction: Direction::Down,
                count: 3,
                at: Some(Point { x: 10, y: 20 }),
                ..
            }
        ));
        assert!(matches!(
            cmd(&["scroll", "left", "--at", "-1,-2"]),
            Command::Scroll {
                direction: Direction::Left,
                at: Some(Point { x: -1, y: -2 }),
                ..
            }
        ));
        assert_eq!(
            kind(&["scroll", "down", "--at", "10"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(kind(&["scroll", "sideways"]), ErrorKind::InvalidValue);
    }

    #[test]
    fn node_targets() {
        assert!(matches!(
            cmd(&["move", "--node", "a"]),
            Command::Move {
                x: None,
                y: None,
                node: Some(n),
                window: None
            } if n == "a"
        ));
        assert!(matches!(
            cmd(&["click", "--node", "box-1", "--button", "right", "--count", "2"]),
            Command::Click {
                x: None,
                y: None,
                node: Some(n),
                button: Button::Right,
                count: 2,
                ..
            } if n == "box-1"
        ));
        assert!(matches!(
            cmd(&["scroll", "down", "--node", "n", "--count", "3"]),
            Command::Scroll {
                direction: Direction::Down,
                count: 3,
                at: None,
                node: Some(n),
                window: None
            } if n == "n"
        ));
        // A node id may start with '-'.
        assert!(matches!(
            cmd(&["click", "--node", "-x"]),
            Command::Click { node: Some(n), .. } if n == "-x"
        ));
        assert!(matches!(
            cmd(&["move", "--node=-x"]),
            Command::Move { node: Some(n), .. } if n == "-x"
        ));
        // The old forms have no node.
        assert!(matches!(
            cmd(&["move", "1", "2"]),
            Command::Move {
                x: Some(1),
                y: Some(2),
                node: None,
                ..
            }
        ));
        assert!(matches!(
            cmd(&["scroll", "up"]),
            Command::Scroll { node: None, .. }
        ));
    }

    #[test]
    fn node_target_combinations_are_usage_errors() {
        for args in [
            &["move", "--node", "a", "1", "2"][..],
            &["move", "--node", "a", "1"],
            &["move", "--node", "a", "--window", "0x1"],
            &["click", "--node", "a", "1", "2"],
            &["click", "--node", "a", "--window", "0x1"],
            &["scroll", "down", "--node", "a", "--at", "1,2"],
            &["scroll", "down", "--node", "a", "--window", "0x1"],
        ] {
            assert_eq!(kind(args), ErrorKind::ArgumentConflict, "{args:?}");
        }
        for args in [&["move"][..], &["move", "5"], &["click"], &["click", "5"]] {
            assert_eq!(kind(args), ErrorKind::MissingRequiredArgument, "{args:?}");
        }
        // `--node` is not an option of drag.
        assert_eq!(
            kind(&["drag", "1", "2", "3", "4", "--node", "a"]),
            ErrorKind::UnknownArgument
        );
    }

    #[test]
    fn key_type_wait() {
        assert!(matches!(
            cmd(&["key", "ctrl+s", "--hold-ms", "500"]),
            Command::Key { hold_ms: 500, .. }
        ));
        assert!(matches!(cmd(&["type", "hello"]), Command::Type { .. }));
        assert!(matches!(
            cmd(&["wait", "window", "--title", "^Foo"]),
            Command::Wait {
                what: WaitCommand::Window { title: Some(_) }
            }
        ));
        assert!(matches!(
            cmd(&["wait", "stable", "--quiet-ms", "100", "--window", "0x1"]),
            Command::Wait {
                what: WaitCommand::Stable {
                    quiet_ms: 100,
                    window: Some(WindowId(1)),
                    ..
                }
            }
        ));
        assert!(matches!(
            cmd(&["wait", "stable"]),
            Command::Wait {
                what: WaitCommand::Stable {
                    quiet_ms: 300,
                    window: None,
                    ..
                }
            }
        ));
        assert!(matches!(
            cmd(&["wait", "exit"]),
            Command::Wait {
                what: WaitCommand::Exit
            }
        ));
        assert!(matches!(
            cmd(&["wait", "adapter"]),
            Command::Wait {
                what: WaitCommand::Adapter
            }
        ));
    }

    #[test]
    fn wait_stable_masks() {
        match cmd(&["wait", "stable"]) {
            Command::Wait {
                what: WaitCommand::Stable { mask, .. },
            } => assert!(mask.is_empty()),
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "wait", "stable", "--mask", "1,2,3,4", "--mask", "0,0,5,6", "--window", "0x1",
        ]) {
            Command::Wait {
                what: WaitCommand::Stable { mask, window, .. },
            } => {
                assert_eq!(window, Some(WindowId(1)));
                assert_eq!(mask.len(), 2);
                assert_eq!(
                    (mask[0].x, mask[0].y, mask[0].width, mask[0].height),
                    (1, 2, 3, 4)
                );
                assert_eq!((mask[1].x, mask[1].width), (0, 5));
            }
            c => panic!("{c:?}"),
        }
        for bad in ["1,2,3", "-1,0,1,1", "0,0,0,1", "x"] {
            assert_eq!(
                kind(&["wait", "stable", "--mask", bad]),
                ErrorKind::ValueValidation,
                "{bad}"
            );
        }
    }

    #[test]
    fn compare_defaults_and_options() {
        match cmd(&["compare", "a.png", "b.png"]) {
            Command::Compare {
                expected,
                actual,
                threshold,
                max_diff_pixels,
                mask,
                diff,
            } => {
                assert_eq!(expected, PathBuf::from("a.png"));
                assert_eq!(actual, PathBuf::from("b.png"));
                assert_eq!((threshold, max_diff_pixels), (0, 0));
                assert!(mask.is_empty());
                assert_eq!(diff, None);
            }
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "compare",
            "a.png",
            "b.png",
            "--threshold",
            "255",
            "--max-diff-pixels",
            "99",
            "--mask",
            "10,20,30,40",
            "--mask",
            "0,0,1,1",
            "--diff",
            "d.png",
        ]) {
            Command::Compare {
                threshold,
                max_diff_pixels,
                mask,
                diff,
                ..
            } => {
                assert_eq!((threshold, max_diff_pixels), (255, 99));
                // repeated masks keep their order
                assert_eq!(mask.len(), 2);
                assert_eq!(
                    (mask[0].x, mask[0].y, mask[0].width, mask[0].height),
                    (10, 20, 30, 40)
                );
                assert_eq!((mask[1].x, mask[1].width), (0, 1));
                assert_eq!(diff, Some(PathBuf::from("d.png")));
            }
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn test_command_parses_scenarios_and_artifacts() {
        match cmd(&["test", "a.json", "dir"]) {
            Command::Test {
                scenarios,
                artifacts,
                baselines,
                update_baselines,
            } => {
                assert_eq!(scenarios, [PathBuf::from("a.json"), PathBuf::from("dir")]);
                assert_eq!(artifacts, PathBuf::from("scryport-artifacts"));
                assert_eq!(baselines, None);
                assert!(!update_baselines);
            }
            c => panic!("{c:?}"),
        }
        match cmd(&["test", "--artifacts", "out", "a.json"]) {
            Command::Test {
                scenarios,
                artifacts,
                ..
            } => {
                assert_eq!(scenarios, [PathBuf::from("a.json")]);
                assert_eq!(artifacts, PathBuf::from("out"));
            }
            c => panic!("{c:?}"),
        }
        match cmd(&["test", "a.json", "--baselines", "b", "--update-baselines"]) {
            Command::Test {
                baselines,
                update_baselines,
                ..
            } => {
                assert_eq!(baselines, Some(PathBuf::from("b")));
                assert!(update_baselines);
            }
            c => panic!("{c:?}"),
        }
        assert_eq!(
            kind(&["test", "a.json", "--baselines"]),
            ErrorKind::InvalidValue
        );
        assert_eq!(kind(&["test"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            kind(&["test", "--artifacts", "out"]),
            ErrorKind::MissingRequiredArgument
        );
        // the global flags apply to `test`
        let c = parse(&["test", "a.json", "--timeout", "9", "--session", "s"]).unwrap();
        assert_eq!((c.timeout, c.session.as_deref()), (Some(9), Some("s")));
    }

    #[test]
    fn compare_rejects_bad_values() {
        assert_eq!(
            kind(&["compare", "a.png"]),
            ErrorKind::MissingRequiredArgument
        );
        assert_eq!(
            kind(&["compare", "a.png", "b.png", "--threshold", "256"]),
            ErrorKind::ValueValidation
        );
        assert_eq!(
            kind(&["compare", "a.png", "b.png", "--threshold", "-1"]),
            ErrorKind::UnknownArgument
        );
        assert_eq!(
            kind(&["compare", "a.png", "b.png", "--max-diff-pixels", "x"]),
            ErrorKind::ValueValidation
        );
        for bad in [
            "1,2,3",
            "1,2,3,4,5",
            "-1,0,1,1",
            "0,0,0,1",
            "0,0,1,0",
            "a,b,c,d",
        ] {
            assert_eq!(
                kind(&["compare", "a.png", "b.png", "--mask", bad]),
                ErrorKind::ValueValidation,
                "{bad}"
            );
        }
    }

    #[test]
    fn inspect_state_and_node_and_metrics() {
        assert!(matches!(
            cmd(&["inspect", "state"]),
            Command::Inspect {
                what: InspectCommand::State {
                    pointer: None,
                    output: None
                }
            }
        ));
        match cmd(&[
            "inspect",
            "state",
            "--pointer",
            "/a/b",
            "--output",
            "o.json",
        ]) {
            Command::Inspect {
                what: InspectCommand::State { pointer, output },
            } => {
                assert_eq!(pointer.as_deref(), Some("/a/b"));
                assert_eq!(output, Some(PathBuf::from("o.json")));
            }
            c => panic!("{c:?}"),
        }
        // The empty pointer is the whole document and is a valid value.
        assert!(matches!(
            cmd(&["inspect", "state", "--pointer", ""]),
            Command::Inspect {
                what: InspectCommand::State {
                    pointer: Some(p),
                    ..
                }
            } if p.is_empty()
        ));
        match cmd(&["inspect", "node", "node-1"]) {
            Command::Inspect {
                what: InspectCommand::Node { id },
            } => assert_eq!(id, "node-1"),
            c => panic!("{c:?}"),
        }
        assert!(matches!(
            cmd(&["inspect", "metrics"]),
            Command::Inspect {
                what: InspectCommand::Metrics
            }
        ));
        assert_eq!(
            kind(&["inspect", "node"]),
            ErrorKind::MissingRequiredArgument
        );
    }

    #[test]
    fn inspect_tree_defaults_and_ranges() {
        match cmd(&["inspect", "tree"]) {
            Command::Inspect {
                what:
                    InspectCommand::Tree {
                        root,
                        depth,
                        limit,
                        type_,
                        label,
                        output,
                    },
            } => {
                assert_eq!((root, depth, limit), (None, None, 200));
                assert_eq!((type_, label, output), (None, None, None));
            }
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "inspect", "tree", "--root", "r", "--depth", "2", "--limit", "5", "--type", "item",
            "--label", "x y", "--output", "t.json",
        ]) {
            Command::Inspect {
                what:
                    InspectCommand::Tree {
                        root,
                        depth,
                        limit,
                        type_,
                        label,
                        output,
                    },
            } => {
                assert_eq!(root.as_deref(), Some("r"));
                assert_eq!((depth, limit), (Some(2), 5));
                assert_eq!(type_.as_deref(), Some("item"));
                assert_eq!(label.as_deref(), Some("x y"));
                assert_eq!(output, Some(PathBuf::from("t.json")));
            }
            c => panic!("{c:?}"),
        }
        for bad in [
            &["inspect", "tree", "--limit", "0"][..],
            &["inspect", "tree", "--depth", "0"],
            &["inspect", "tree", "--depth", "x"],
        ] {
            assert_eq!(kind(bad), ErrorKind::ValueValidation, "{bad:?}");
        }
    }

    #[test]
    fn inspect_frame_takes_an_optional_output() {
        assert!(matches!(
            cmd(&["inspect", "frame"]),
            Command::Inspect {
                what: InspectCommand::Frame { output: None }
            }
        ));
        match cmd(&["inspect", "frame", "--output", "f.png"]) {
            Command::Inspect {
                what: InspectCommand::Frame { output },
            } => assert_eq!(output, Some(PathBuf::from("f.png"))),
            c => panic!("{c:?}"),
        }
        assert_eq!(
            kind(&["inspect", "frame", "extra"]),
            ErrorKind::UnknownArgument
        );
    }

    #[test]
    fn dispatch_takes_one_events_argument_checked_at_parse_time() {
        match cmd(&["dispatch", r#"{"type":"key_down","key":"enter"}"#]) {
            Command::Dispatch { events } => {
                assert_eq!(
                    events.0,
                    [serde_json::json!({"type": "key_down", "key": "Return"})]
                );
            }
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "dispatch",
            r#"[{"type":"pointer_move","x":1,"y":2},{"type":"text","text":"é"}]"#,
        ]) {
            Command::Dispatch { events } => assert_eq!(events.0.len(), 2),
            c => panic!("{c:?}"),
        }
        assert_eq!(kind(&["dispatch"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(&["dispatch", "nope"]), ErrorKind::ValueValidation);
        assert_eq!(
            kind(&["dispatch", r#"{"type":"zoom"}"#]),
            ErrorKind::ValueValidation
        );
        // one value only: a second word is not another list of events
        assert_eq!(
            kind(&[
                "dispatch",
                r#"{"type":"text","text":"a"}"#,
                r#"{"type":"text","text":"b"}"#
            ]),
            ErrorKind::UnknownArgument
        );
        // after `--`, as the MCP server writes it
        assert!(matches!(
            cmd(&["dispatch", "--", r#"[{"type":"text","text":"a"}]"#]),
            Command::Dispatch { .. }
        ));
    }

    #[test]
    fn wait_frames_count_range() {
        assert!(matches!(
            cmd(&["wait", "frames"]),
            Command::Wait {
                what: WaitCommand::Frames { count: 3 }
            }
        ));
        assert!(matches!(
            cmd(&["wait", "frames", "--count", "600"]),
            Command::Wait {
                what: WaitCommand::Frames { count: 600 }
            }
        ));
        assert!(matches!(
            cmd(&["wait", "frames", "--count", "1"]),
            Command::Wait {
                what: WaitCommand::Frames { count: 1 }
            }
        ));
        for bad in ["0", "601", "x"] {
            assert_eq!(
                kind(&["wait", "frames", "--count", bad]),
                ErrorKind::ValueValidation,
                "{bad}"
            );
        }
    }

    #[test]
    fn wait_log_options_and_defaults() {
        match cmd(&["wait", "log"]) {
            Command::Wait {
                what:
                    WaitCommand::Log {
                        match_,
                        since,
                        level,
                    },
            } => {
                assert_eq!((match_, since, level), (None, 0, LogLevel::Debug));
            }
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "wait", "log", "--match", "-x", "--since", "7", "--level", "warn",
        ]) {
            Command::Wait {
                what:
                    WaitCommand::Log {
                        match_,
                        since,
                        level,
                    },
            } => {
                assert_eq!(match_.as_deref(), Some("-x"));
                assert_eq!((since, level), (7, LogLevel::Warn));
            }
            c => panic!("{c:?}"),
        }
        assert_eq!(
            kind(&["wait", "log", "--level", "trace"]),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            kind(&["wait", "log", "--since", "-1"]),
            ErrorKind::UnknownArgument
        );
        assert_eq!(kind(&["wait", "log", "x"]), ErrorKind::UnknownArgument);
    }

    #[test]
    fn inspect_log_options_and_defaults() {
        match cmd(&["inspect", "log"]) {
            Command::Inspect {
                what: InspectCommand::Log { since, level, tail },
            } => assert_eq!((since, level, tail), (0, LogLevel::Debug, 50)),
            c => panic!("{c:?}"),
        }
        match cmd(&[
            "inspect", "log", "--since", "12", "--level", "error", "--tail", "10000",
        ]) {
            Command::Inspect {
                what: InspectCommand::Log { since, level, tail },
            } => assert_eq!((since, level, tail), (12, LogLevel::Error, 10000)),
            c => panic!("{c:?}"),
        }
        for bad in ["0", "10001", "x"] {
            assert_eq!(
                kind(&["inspect", "log", "--tail", bad]),
                ErrorKind::ValueValidation,
                "{bad}"
            );
        }
        assert_eq!(
            kind(&["inspect", "log", "--level", "loud"]),
            ErrorKind::InvalidValue
        );
        assert_eq!(kind(&["inspect", "log", "x"]), ErrorKind::UnknownArgument);
    }

    #[test]
    fn help_and_version_flag() {
        assert_eq!(kind(&["--help"]), ErrorKind::DisplayHelp);
        assert_eq!(kind(&["launch", "--help"]), ErrorKind::DisplayHelp);
        assert_eq!(kind(&["--version"]), ErrorKind::UnknownArgument);
    }

    #[test]
    fn window_id_and_point_parsers() {
        assert_eq!(parse_window_id("0x400001"), Ok(WindowId(0x400001)));
        assert_eq!(parse_window_id("1234"), Ok(WindowId(1234)));
        assert!(parse_window_id("0xzz").is_err());
        assert!(parse_window_id("-1").is_err());
        assert_eq!(parse_point("1,2"), Ok(Point { x: 1, y: 2 }));
        assert!(parse_point("1;2").is_err());
    }
}
