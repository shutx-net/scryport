//! The MCP tool catalogue and everything around it that needs no I/O server (doc/phase4.md
//! §5.5-§5.7): the 30 tool definitions, the check of a call's arguments, the translation of the
//! arguments into the CLI's argument list, and the mapping of the CLI's output into a
//! `tools/call` result.
//!
//! The catalogue is declarative: `definitions()` is served as `tools/list`, `invocation()` turns
//! a call into an argument list for the `scryport` child process, and `parse_output()` plus
//! `call_result()` turn the child's stdout into the result. The catalogue adds no capability,
//! argument or default the CLI lacks (P4-D3); value ranges and enum values are checked by the
//! CLI itself (§5.6), only the JSON types are checked here.

use super::base64;
use crate::cli::error::CliError;
use serde_json::{Map, Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The JSON type of a tool argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Str,
    /// A number without a fractional part that fits a 64-bit integer.
    Int,
    Bool,
    /// An array of strings.
    StrList,
    /// A string; the allowed values are listed in the schema and checked by the CLI.
    Enum(&'static [&'static str]),
    /// `{"x": int, "y": int}`, passed as `X,Y`.
    Point,
    /// An array of `{"x", "y", "width", "height"}` (all integers), each passed as `X,Y,W,H`.
    Rects,
    /// An array of JSON objects (only that is checked; the CLI checks the contents), passed as
    /// one word: the compact JSON of the array.
    Objects,
}

/// Where an argument goes on the CLI's command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// `--<flag>=<value>` (a boolean is the bare `--<flag>`, only when true; an array repeats
    /// the flag).
    Flag(&'static str),
    /// After `--`, in table order; an array is expanded.
    Positional,
    /// Only the MCP server uses it; it never reaches the CLI.
    McpOnly,
}

#[derive(Debug, Clone, Copy)]
pub struct Arg {
    /// The JSON name (the CLI flag's name in snake_case).
    pub name: &'static str,
    pub kind: Kind,
    pub required: bool,
    pub to: To,
    pub description: &'static str,
    /// The lower bound shown in the JSON Schema as `minimum` (the CLI does the check).
    pub minimum: Option<i64>,
}

impl Arg {
    const fn new(name: &'static str, kind: Kind, to: To, description: &'static str) -> Arg {
        Arg {
            name,
            kind,
            required: false,
            to,
            description,
            minimum: None,
        }
    }

    const fn required(self) -> Arg {
        Arg {
            required: true,
            ..self
        }
    }

    const fn min(self, minimum: i64) -> Arg {
        Arg {
            minimum: Some(minimum),
            ..self
        }
    }
}

#[derive(Debug)]
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The CLI command words, such as `["wait", "window"]`.
    pub command: &'static [&'static str],
    /// The tool has the `session` argument (every tool except sessions, compare and version).
    pub session: bool,
    /// `readOnlyHint`: the tool changes neither a file nor the application's state.
    pub read_only: bool,
    pub args: &'static [Arg],
}

const SESSION: Arg = Arg::new(
    "session",
    Kind::Str,
    To::Flag("session"),
    "Session name (default: $SCRYPORT_SESSION or \"default\")",
);

const TIMEOUT_MS: Arg = Arg::new(
    "timeout_ms",
    Kind::Int,
    To::Flag("timeout"),
    "Command timeout in milliseconds (default: 10000 for launch and wait_*, 600000 for test, 5000 otherwise)",
)
.min(0);

const WINDOW: Arg = Arg::new(
    "window",
    Kind::Str,
    To::Flag("window"),
    "Window ID, 0x-prefixed hex or decimal (see windows)",
);

const NODE: Arg = Arg::new(
    "node",
    Kind::Str,
    To::Flag("node"),
    "ID of a Debug Adapter scene node (see inspect_tree): act at the centre of its screen_bounds. Not with x, y, at or window",
);

const BUTTON: Arg = Arg::new(
    "button",
    Kind::Enum(&["left", "middle", "right"]),
    To::Flag("button"),
    "Mouse button (default: left)",
);

const MASK: Arg = Arg::new(
    "mask",
    Kind::Rects,
    To::Flag("mask"),
    "Rectangles {x, y, width, height} that are not compared (width and height at least 1)",
);

const fn pos_int(name: &'static str, description: &'static str) -> Arg {
    Arg::new(name, Kind::Int, To::Positional, description).required()
}

const fn opt_int(name: &'static str, description: &'static str) -> Arg {
    Arg::new(name, Kind::Int, To::Positional, description)
}

const fn flag_int(
    name: &'static str,
    flag: &'static str,
    description: &'static str,
    minimum: i64,
) -> Arg {
    Arg::new(name, Kind::Int, To::Flag(flag), description).min(minimum)
}

const fn flag_str(name: &'static str, description: &'static str) -> Arg {
    Arg::new(name, Kind::Str, To::Flag(name), description)
}

/// The tools in the order of doc/phase4.md §5.5, which is the order of `scryport --help`.
static CATALOGUE: [Tool; 30] = [
    Tool {
        name: "launch",
        title: "Launch application",
        description: "Create a session and start the application. By default it returns when the application's first window is visible; it does not wait for the Debug Adapter (use wait_adapter). Same as `scryport launch -- COMMAND...`.",
        command: &["launch"],
        session: true,
        read_only: false,
        args: &[
            Arg::new(
                "command",
                Kind::StrList,
                To::Positional,
                "Application command and its arguments (at least one element)",
            )
            .required(),
            flag_int("width", "width", "Screen width in pixels (default: 1280)", 1),
            flag_int("height", "height", "Screen height in pixels (default: 800)", 1),
            Arg::new(
                "env",
                Kind::StrList,
                To::Flag("env"),
                "Extra environment variables for the application, each KEY=VALUE",
            ),
            flag_str("cwd", "Working directory of the application"),
            Arg::new(
                "no_wait",
                Kind::Bool,
                To::Flag("no-wait"),
                "Return as soon as the application process has started, without waiting for its first window (use wait_window)",
            ),
            Arg::new(
                "replace",
                Kind::Bool,
                To::Flag("replace"),
                "Stop an existing session of the same name first",
            ),
            flag_int(
                "idle_timeout",
                "idle-timeout",
                "Seconds without requests before the session stops itself, 0 disables (default: 1800)",
                0,
            ),
        ],
    },
    Tool {
        name: "status",
        title: "Show session status",
        description: "Show session and application state. Same as `scryport status`.",
        command: &["status"],
        session: true,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "sessions",
        title: "List sessions",
        description: "List sessions. Same as `scryport sessions`.",
        command: &["sessions"],
        session: false,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "stop",
        title: "Stop session",
        description: "Stop the session. Same as `scryport stop`.",
        command: &["stop"],
        session: true,
        read_only: false,
        args: &[Arg::new(
            "all",
            Kind::Bool,
            To::Flag("all"),
            "Stop every session",
        )],
    },
    Tool {
        name: "logs",
        title: "Show application output",
        description: "Show the tail of the application's output. Same as `scryport logs`.",
        command: &["logs"],
        session: true,
        read_only: true,
        args: &[
            Arg::new(
                "stream",
                Kind::Enum(&["stdout", "stderr"]),
                To::Flag("stream"),
                "Which stream to show (default: both)",
            ),
            flag_int("tail", "tail", "Number of lines (default: 50)", 0),
        ],
    },
    Tool {
        name: "windows",
        title: "List windows",
        description: "List top-level windows. Same as `scryport windows`.",
        command: &["windows"],
        session: true,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "resize",
        title: "Resize window",
        description: "Resize a window. Same as `scryport resize WIDTH HEIGHT`.",
        command: &["resize"],
        session: true,
        read_only: false,
        args: &[
            pos_int("width", "New width in pixels").min(1),
            pos_int("height", "New height in pixels").min(1),
            WINDOW,
        ],
    },
    Tool {
        name: "screenshot",
        title: "Take screenshot",
        description: "Save a PNG screenshot and return it as an image. Same as `scryport screenshot`.",
        command: &["screenshot"],
        session: true,
        read_only: false,
        args: &[
            flag_str("output", "Path of the PNG file (default: a file in the session's directory)"),
            WINDOW,
            Arg::new(
                "image",
                Kind::Bool,
                To::McpOnly,
                "Attach the PNG to the result as an image (default: true)",
            ),
        ],
    },
    Tool {
        name: "move",
        title: "Move pointer",
        description: "Move the pointer to either screen coordinates x and y (relative to the window when window is given), or the centre of the Debug Adapter scene node `node` (its screen_bounds), in which case x, y and window are not used. Same as `scryport move X Y` or `scryport move --node ID`. The result's ok means the input was sent to the display, not that the application handled it: check the effect with inspect_state, wait_log or a screenshot.",
        command: &["move"],
        session: true,
        read_only: false,
        args: &[
            opt_int("x", "X coordinate in pixels (with y; not with node)"),
            opt_int("y", "Y coordinate in pixels (with x; not with node)"),
            NODE,
            WINDOW,
        ],
    },
    Tool {
        name: "click",
        title: "Click",
        description: "Click at either screen coordinates x and y (relative to the window when window is given), or the centre of the Debug Adapter scene node `node` (its screen_bounds, as found by inspect_tree), in which case x, y and window are not used. Same as `scryport click X Y` or `scryport click --node ID`. The result's ok means the input was sent to the display, not that the application handled it: check the effect with inspect_state, wait_log or a screenshot.",
        command: &["click"],
        session: true,
        read_only: false,
        args: &[
            opt_int("x", "X coordinate in pixels (with y; not with node)"),
            opt_int("y", "Y coordinate in pixels (with x; not with node)"),
            NODE,
            BUTTON,
            flag_int("count", "count", "Number of clicks (default: 1)", 1),
            flag_int(
                "hold_ms",
                "hold-ms",
                "Milliseconds the button stays pressed (default: 50)",
                0,
            ),
            WINDOW,
        ],
    },
    Tool {
        name: "drag",
        title: "Drag",
        description: "Drag from one point to another, in screen coordinates (relative to the window when window is given). Same as `scryport drag X1 Y1 X2 Y2`.",
        command: &["drag"],
        session: true,
        read_only: false,
        args: &[
            pos_int("x1", "Start X coordinate in pixels"),
            pos_int("y1", "Start Y coordinate in pixels"),
            pos_int("x2", "End X coordinate in pixels"),
            pos_int("y2", "End Y coordinate in pixels"),
            BUTTON,
            flag_int(
                "duration_ms",
                "duration-ms",
                "Milliseconds the drag takes (default: 300)",
                0,
            ),
            WINDOW,
        ],
    },
    Tool {
        name: "scroll",
        title: "Scroll",
        description: "Scroll the wheel, at the pointer's position, at `at`, or at the centre of the Debug Adapter scene node `node` (its screen_bounds), in which case at and window are not used. Same as `scryport scroll DIRECTION [--node ID]`. The result's ok means the input was sent to the display, not that the application handled it: check the effect with inspect_state, wait_log or a screenshot.",
        command: &["scroll"],
        session: true,
        read_only: false,
        args: &[
            Arg::new(
                "direction",
                Kind::Enum(&["up", "down", "left", "right"]),
                To::Positional,
                "Scroll direction",
            )
            .required(),
            flag_int("count", "count", "Number of wheel steps (default: 1)", 1),
            Arg::new(
                "at",
                Kind::Point,
                To::Flag("at"),
                "Pointer position {x, y} to scroll at, in screen coordinates (relative to the window when window is given)",
            ),
            NODE,
            WINDOW,
        ],
    },
    Tool {
        name: "key",
        title: "Press key",
        description: "Press a key combination. Same as `scryport key COMBO`.",
        command: &["key"],
        session: true,
        read_only: false,
        args: &[
            Arg::new(
                "combo",
                Kind::Str,
                To::Positional,
                "Key combination such as ctrl+s",
            )
            .required(),
            flag_int(
                "hold_ms",
                "hold-ms",
                "Milliseconds the keys stay pressed (default: 50)",
                0,
            ),
        ],
    },
    Tool {
        name: "type",
        title: "Type text",
        description: "Type text. Same as `scryport type TEXT`.",
        command: &["type"],
        session: true,
        read_only: false,
        args: &[Arg::new("text", Kind::Str, To::Positional, "Text to type").required()],
    },
    Tool {
        name: "dispatch",
        title: "Dispatch input events",
        description: "Send pointer, wheel, key and text events straight to the application's input handling through its Debug Adapter, not through X: the pointer and the focus do not move. Coordinates are window pixels like `bounds` in inspect_tree. Event types and fields: pointer_move {x, y}; pointer_down and pointer_up {x, y, button: left, middle or right}; wheel {x, y, dx, dy} (steps from -100 to 100, not both 0; positive dy is down, positive dx is right); key_down and key_up {key} (an X keysym name such as a, Return, Escape, Left, F5, Control_L); text {text}. The application usually handles them in its next frame: follow with wait_frames. Same as `scryport dispatch EVENTS`.",
        command: &["dispatch"],
        session: true,
        read_only: false,
        args: &[Arg::new(
            "events",
            Kind::Objects,
            To::Positional,
            "The events, in order: an array of 1 to 64 objects, each with a `type` and the fields of that type",
        )
        .required()],
    },
    Tool {
        name: "wait_window",
        title: "Wait for window",
        description: "Wait for a window to appear. Same as `scryport wait window`.",
        command: &["wait", "window"],
        session: true,
        read_only: true,
        args: &[flag_str(
            "title",
            "Regular expression matched against the window title",
        )],
    },
    Tool {
        name: "wait_stable",
        title: "Wait for stable screen",
        description: "Wait until the screen stops changing. Same as `scryport wait stable`.",
        command: &["wait", "stable"],
        session: true,
        read_only: true,
        args: &[
            flag_int(
                "quiet_ms",
                "quiet-ms",
                "Milliseconds without change that count as stable (default: 300)",
                0,
            ),
            WINDOW,
            Arg::new(
                "mask",
                Kind::Rects,
                To::Flag("mask"),
                "Rectangles {x, y, width, height} that are ignored (width and height at least 1); with window, relative to the top-left of the captured part of the window",
            ),
        ],
    },
    Tool {
        name: "wait_exit",
        title: "Wait for exit",
        description: "Wait for the application to exit. Same as `scryport wait exit`.",
        command: &["wait", "exit"],
        session: true,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "wait_adapter",
        title: "Wait for adapter",
        description: "Wait until the Debug Adapter is connected. Same as `scryport wait adapter`.",
        command: &["wait", "adapter"],
        session: true,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "wait_frames",
        title: "Wait for frames",
        description: "Wait until the application has presented N more frames. Same as `scryport wait frames`.",
        command: &["wait", "frames"],
        session: true,
        read_only: true,
        args: &[flag_int(
            "count",
            "count",
            "Number of frames to wait for, 1 to 600 (default: 3). The frame in progress when the request arrives is not counted, so the wait is at least this many frames",
            1,
        )],
    },
    Tool {
        name: "wait_log",
        title: "Wait for log entry",
        description: "Wait until the application sends a matching log entry through its Debug Adapter (not its stdout or stderr, see logs). Entries already received count. Pass since = last_seq from inspect_log to wait only for new entries. Same as `scryport wait log`.",
        command: &["wait", "log"],
        session: true,
        read_only: true,
        args: &[
            flag_str(
                "match",
                "Regular expression matched against the message (default: any entry)",
            ),
            flag_int(
                "since",
                "since",
                "Only entries with a seq greater than this (default: 0)",
                0,
            ),
            Arg::new(
                "level",
                Kind::Enum(&["debug", "info", "warn", "error"]),
                To::Flag("level"),
                "Only entries at or above this level (default: debug)",
            ),
        ],
    },
    Tool {
        name: "inspect_state",
        title: "Inspect state",
        description: "Print the application-defined state through its Debug Adapter. Same as `scryport inspect state`.",
        command: &["inspect", "state"],
        session: true,
        read_only: false,
        args: &[
            flag_str(
                "pointer",
                "RFC 6901 JSON Pointer: return only that part of the state",
            ),
            flag_str(
                "output",
                "Write the full result to this file and return only a summary",
            ),
        ],
    },
    Tool {
        name: "inspect_tree",
        title: "Inspect scene tree",
        description: "List scene nodes (pre-order) with their bounds (relative to the application window) and screen_bounds (screen coordinates, the ones click, move and drag take when no window is given). Same as `scryport inspect tree`.",
        command: &["inspect", "tree"],
        session: true,
        read_only: false,
        args: &[
            flag_str("root", "Start at this node ID (default: the whole scene)"),
            Arg::new(
                "type",
                Kind::Str,
                To::Flag("type"),
                "Only nodes of exactly this type",
            ),
            flag_str(
                "label",
                "Only nodes whose label contains this text (case-sensitive)",
            ),
            flag_str(
                "output",
                "Write the full result to this file and return only a summary",
            ),
            flag_int(
                "depth",
                "depth",
                "Levels below the start to return, 1 is its direct children",
                1,
            ),
            flag_int(
                "limit",
                "limit",
                "Return at most this many nodes (default: 200)",
                1,
            ),
        ],
    },
    Tool {
        name: "inspect_node",
        title: "Inspect scene node",
        description: "Print one scene node. Same as `scryport inspect node ID`.",
        command: &["inspect", "node"],
        session: true,
        read_only: true,
        args: &[Arg::new("id", Kind::Str, To::Positional, "Node ID").required()],
    },
    Tool {
        name: "inspect_metrics",
        title: "Inspect metrics",
        description: "Print frame rate and frame-time metrics. Same as `scryport inspect metrics`.",
        command: &["inspect", "metrics"],
        session: true,
        read_only: true,
        args: &[],
    },
    Tool {
        name: "inspect_frame",
        title: "Inspect rendered frame",
        description: "Save the frame the application rendered, as a PNG, through its Debug Adapter, and return it as an image. Unlike screenshot, which reads the X display, this is the application's own rendering. Same as `scryport inspect frame`.",
        command: &["inspect", "frame"],
        session: true,
        read_only: false,
        args: &[
            flag_str(
                "output",
                "Path of the PNG file (default: a file in the session's directory)",
            ),
            Arg::new(
                "image",
                Kind::Bool,
                To::McpOnly,
                "Attach the PNG to the result as an image (default: true)",
            ),
        ],
    },
    Tool {
        name: "inspect_log",
        title: "Inspect application log",
        description: "Print the log entries the application sent through its Debug Adapter, numbered by seq (not its stdout or stderr, see logs). missed counts entries that were evicted from the buffer. Same as `scryport inspect log`.",
        command: &["inspect", "log"],
        session: true,
        read_only: true,
        args: &[
            flag_int(
                "since",
                "since",
                "Only entries with a seq greater than this (default: 0)",
                0,
            ),
            Arg::new(
                "level",
                Kind::Enum(&["debug", "info", "warn", "error"]),
                To::Flag("level"),
                "Only entries at or above this level (default: debug)",
            ),
            flag_int(
                "tail",
                "tail",
                "Return at most this many entries, the newest, 1 to 10000 (default: 50)",
                1,
            ),
        ],
    },
    Tool {
        name: "compare",
        title: "Compare images",
        description: "Compare two PNG images. Same as `scryport compare EXPECTED ACTUAL`.",
        command: &["compare"],
        session: false,
        read_only: false,
        args: &[
            Arg::new(
                "expected",
                Kind::Str,
                To::Positional,
                "The reference image (a baseline, or an earlier screenshot)",
            )
            .required(),
            Arg::new("actual", Kind::Str, To::Positional, "The image to check").required(),
            flag_int(
                "threshold",
                "threshold",
                "A pixel differs when its largest channel difference is greater than this, 0 to 255 (default: 0)",
                0,
            ),
            flag_int(
                "max_diff_pixels",
                "max-diff-pixels",
                "The images match when at most this many pixels differ (default: 0)",
                0,
            ),
            MASK,
            flag_str("diff", "Write an image of the differences here"),
        ],
    },
    Tool {
        name: "test",
        title: "Run scenarios",
        description: "Run scenario files (regression tests). Same as `scryport test SCENARIO...`.",
        command: &["test"],
        session: true,
        read_only: false,
        args: &[
            Arg::new(
                "scenarios",
                Kind::StrList,
                To::Positional,
                "Scenario files, or directories whose *.json files are run in name order (at least one element)",
            )
            .required(),
            flag_str(
                "artifacts",
                "Directory for logs, screenshots and report.json (default: scryport-artifacts)",
            ),
            flag_str(
                "baselines",
                "Directory that relative baseline paths are resolved against (default: the directory of each scenario file)",
            ),
            Arg::new(
                "update_baselines",
                Kind::Bool,
                To::Flag("update-baselines"),
                "Write the baselines that are missing or do not match",
            ),
        ],
    },
    Tool {
        name: "version",
        title: "Show version",
        description: "Print the version. Same as `scryport version`.",
        command: &["version"],
        session: false,
        read_only: true,
        args: &[],
    },
];

/// The 30 tools in the order of `scryport --help` (doc/phase4.md §5.5, doc/phase5.md §10.1).
#[cfg(test)]
pub fn catalogue() -> &'static [Tool] {
    &CATALOGUE
}

pub fn find(name: &str) -> Option<&'static Tool> {
    CATALOGUE.iter().find(|t| t.name == name)
}

fn object_schema(keys: &[&str], description: &str) -> Value {
    let properties: Map<String, Value> = keys
        .iter()
        .map(|k| ((*k).to_string(), json!({"type": "integer"})))
        .collect();
    json!({
        "type": "object",
        "description": description,
        "properties": properties,
        "required": keys,
        "additionalProperties": false,
    })
}

fn property(arg: &Arg) -> Value {
    let mut p = Map::new();
    let mut put = |k: &str, v: Value| {
        p.insert(k.to_string(), v);
    };
    match arg.kind {
        Kind::Str => put("type", json!("string")),
        Kind::Int => put("type", json!("integer")),
        Kind::Bool => put("type", json!("boolean")),
        Kind::StrList => {
            put("type", json!("array"));
            put("items", json!({"type": "string"}));
            if arg.required {
                put("minItems", json!(1));
            }
        }
        Kind::Enum(values) => {
            put("type", json!("string"));
            put("enum", json!(values));
        }
        Kind::Point => {
            put("type", json!("object"));
            put(
                "properties",
                json!({"x": {"type": "integer"}, "y": {"type": "integer"}}),
            );
            put("required", json!(["x", "y"]));
            put("additionalProperties", json!(false));
        }
        Kind::Rects => {
            put("type", json!("array"));
            put(
                "items",
                object_schema(&["x", "y", "width", "height"], "A rectangle in pixels"),
            );
        }
        Kind::Objects => {
            put("type", json!("array"));
            put("items", json!({"type": "object"}));
            put("minItems", json!(1));
        }
    }
    if let Some(minimum) = arg.minimum {
        put("minimum", json!(minimum));
    }
    put("description", json!(arg.description));
    Value::Object(p)
}

fn definition(tool: &Tool) -> Value {
    let globals: &[Arg] = if tool.session {
        &[SESSION, TIMEOUT_MS]
    } else {
        &[TIMEOUT_MS]
    };
    let mut properties = Map::new();
    for arg in tool.args.iter().chain(globals) {
        properties.insert(arg.name.to_string(), property(arg));
    }
    let required: Vec<&str> = tool
        .args
        .iter()
        .filter(|a| a.required)
        .map(|a| a.name)
        .collect();
    json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": {"readOnlyHint": tool.read_only, "openWorldHint": false},
    })
}

/// The `tools/list` entries, in the order of the catalogue.
pub fn definitions() -> Vec<Value> {
    CATALOGUE.iter().map(definition).collect()
}

/// A tool call translated for the CLI (doc/phase4.md §5.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    /// The arguments after the program name.
    pub argv: Vec<String>,
    /// Attach the screenshot to the result (only `screenshot`, unless `image` is false).
    pub image: bool,
}

fn bad_argument(name: &str, message: impl Into<String>) -> CliError {
    CliError::usage(message).details(json!({"argument": name}))
}

/// An integer argument as decimal text.
fn integer(name: &str, v: &Value) -> Result<String, CliError> {
    let wrong = || {
        bad_argument(
            name,
            format!(
                "argument '{name}' must be an integer without a fractional part that fits 64 bits"
            ),
        )
    };
    let Value::Number(n) = v else {
        return Err(wrong());
    };
    if let Some(i) = n.as_i64() {
        return Ok(i.to_string());
    }
    if let Some(u) = n.as_u64() {
        return Ok(u.to_string());
    }
    // A float such as 2.0 or 1e3 is an integer when it has no fractional part and is in range.
    match n.as_f64() {
        Some(f) if f.fract() == 0.0 && (-9_223_372_036_854_775_808.0..0.0).contains(&f) => {
            Ok((f as i64).to_string())
        }
        Some(f) if f.fract() == 0.0 && (0.0..18_446_744_073_709_551_616.0).contains(&f) => {
            Ok((f as u64).to_string())
        }
        _ => Err(wrong()),
    }
}

fn text<'a>(name: &str, v: &'a Value) -> Result<&'a str, CliError> {
    let s = v
        .as_str()
        .ok_or_else(|| bad_argument(name, format!("argument '{name}' must be a string")))?;
    if s.contains('\0') {
        return Err(bad_argument(
            name,
            format!("argument '{name}' must not contain a NUL character"),
        ));
    }
    Ok(s)
}

/// The integer fields of an object that has exactly `keys`, in the order of `keys`.
fn fields(name: &str, v: &Value, keys: &[&str]) -> Result<Vec<String>, CliError> {
    let shape = || {
        bad_argument(
            name,
            format!(
                "argument '{name}' must be an object with exactly the keys {}, each an integer",
                keys.join(", ")
            ),
        )
    };
    let Value::Object(o) = v else {
        return Err(shape());
    };
    if o.len() != keys.len() || keys.iter().any(|k| !o.contains_key(*k)) {
        return Err(shape());
    }
    keys.iter().map(|k| integer(name, &o[*k])).collect()
}

/// What a checked argument contributes to the command line.
enum Rendered {
    One(String),
    Many(Vec<String>),
    Bool(bool),
}

fn render(arg: &Arg, v: &Value) -> Result<Rendered, CliError> {
    let name = arg.name;
    Ok(match arg.kind {
        Kind::Str | Kind::Enum(_) => Rendered::One(text(name, v)?.to_string()),
        Kind::Int => Rendered::One(integer(name, v)?),
        Kind::Bool => {
            Rendered::Bool(v.as_bool().ok_or_else(|| {
                bad_argument(name, format!("argument '{name}' must be a boolean"))
            })?)
        }
        Kind::StrList => {
            let items = v.as_array().ok_or_else(|| {
                bad_argument(
                    name,
                    format!("argument '{name}' must be an array of strings"),
                )
            })?;
            Rendered::Many(
                items
                    .iter()
                    .map(|i| text(name, i).map(str::to_string))
                    .collect::<Result<_, _>>()?,
            )
        }
        Kind::Point => Rendered::One(fields(name, v, &["x", "y"])?.join(",")),
        Kind::Objects => {
            let wrong = || {
                bad_argument(
                    name,
                    format!("argument '{name}' must be an array of objects"),
                )
            };
            let items = v.as_array().ok_or_else(wrong)?;
            if !items.iter().all(Value::is_object) {
                return Err(wrong());
            }
            Rendered::One(v.to_string())
        }
        Kind::Rects => {
            let items = v.as_array().ok_or_else(|| {
                bad_argument(
                    name,
                    format!("argument '{name}' must be an array of rectangles"),
                )
            })?;
            Rendered::Many(
                items
                    .iter()
                    .map(|i| fields(name, i, &["x", "y", "width", "height"]).map(|f| f.join(",")))
                    .collect::<Result<_, _>>()?,
            )
        }
    })
}

/// Check the arguments of a `tools/call` and build the CLI's argument list (doc/phase4.md §5.6):
/// `[--session=<s>] [--timeout=<n>] <command words> <options> [-- <positionals>]`.
///
/// Every value that takes an operand is one `--flag=value` word, so a value that starts with `-`
/// is never read as a flag, and positionals always follow `--`, so negative numbers and strings
/// that start with `-` stay positionals. A wrong argument is a `usage` error whose details are
/// `{"argument": <name>}`; nothing has been run then.
pub fn invocation(tool: &Tool, args: &Map<String, Value>) -> Result<Invocation, CliError> {
    let globals: &[Arg] = if tool.session {
        &[SESSION, TIMEOUT_MS]
    } else {
        &[TIMEOUT_MS]
    };
    let declared = |name: &str| globals.iter().chain(tool.args).any(|a| a.name == name);
    if let Some(unknown) = args.keys().find(|k| !declared(k)) {
        return Err(bad_argument(
            unknown,
            format!("unknown argument '{unknown}' for tool {}", tool.name),
        ));
    }
    // Check everything before building anything: the first wrong argument in table order wins.
    let mut checked: Vec<(&Arg, Rendered)> = Vec::new();
    for arg in globals.iter().chain(tool.args) {
        match args.get(arg.name) {
            Some(v) => checked.push((arg, render(arg, v)?)),
            None if arg.required => {
                return Err(bad_argument(
                    arg.name,
                    format!("missing required argument '{}'", arg.name),
                ));
            }
            None => {}
        }
    }

    // `x` and `y` are positionals that follow each other, so a lone `y` would be read as `x`.
    if matches!(tool.name, "move" | "click") {
        for (given, missing) in [("x", "y"), ("y", "x")] {
            if args.contains_key(given) && !args.contains_key(missing) {
                return Err(bad_argument(
                    missing,
                    format!("missing required argument '{missing}'"),
                ));
            }
        }
    }

    let mut argv = Vec::new();
    let mut options = Vec::new();
    let mut positionals = Vec::new();
    for (arg, rendered) in checked {
        let words = match rendered {
            Rendered::One(s) => vec![s],
            Rendered::Many(v) => v,
            Rendered::Bool(b) => {
                if b {
                    vec![String::new()]
                } else {
                    Vec::new()
                }
            }
        };
        match arg.to {
            To::McpOnly => {}
            To::Positional => positionals.extend(words),
            To::Flag(flag) => {
                let out = if globals.iter().any(|g| g.name == arg.name) {
                    &mut argv
                } else {
                    &mut options
                };
                for w in words {
                    out.push(if arg.kind == Kind::Bool {
                        format!("--{flag}")
                    } else {
                        format!("--{flag}={w}")
                    });
                }
            }
        }
    }
    argv.extend(tool.command.iter().map(|w| (*w).to_string()));
    argv.extend(options);
    if !positionals.is_empty() {
        argv.push("--".to_string());
        argv.extend(positionals);
    }
    let image = tool
        .args
        .iter()
        .any(|a| a.to == To::McpOnly && a.name == "image")
        && args.get("image") != Some(&Value::Bool(false));
    Ok(Invocation { argv, image })
}

/// What a `scryport` child printed, as one tool result's source (doc/phase4.md §5.7).
#[derive(Debug, Clone, PartialEq)]
pub struct CliOutput {
    /// The JSON line without its newline (or the compact form of a synthesized error).
    pub text: String,
    pub json: Value,
    /// The line's `ok`.
    pub ok: bool,
}

/// Read the child's stdout. It is a result only when it is exactly one line, ending in one
/// newline, that holds a JSON object with a boolean `ok`. Anything else (killed by a signal, no
/// output, not JSON) becomes the synthesized `internal` error, which records how the child ended.
pub fn parse_output(stdout: &[u8], exit_code: Option<i32>, signal: Option<i32>) -> CliOutput {
    let parsed = stdout
        .strip_suffix(b"\n")
        .filter(|line| !line.contains(&b'\n'))
        .and_then(|line| std::str::from_utf8(line).ok())
        .and_then(|line| {
            let json: Value = serde_json::from_str(line).ok()?;
            let ok = json.as_object()?.get("ok")?.as_bool()?;
            Some(CliOutput {
                text: line.to_string(),
                json,
                ok,
            })
        });
    parsed.unwrap_or_else(|| {
        let json = json!({
            "ok": false,
            "error": {
                "code": "internal",
                "message": "scryport ended without a result",
                "details": {"exit_code": exit_code, "signal": signal},
            },
        });
        CliOutput {
            text: json.to_string(),
            json,
            ok: false,
        }
    })
}

/// The result of a call whose arguments were wrong: the usage JSON, as the CLI would print it.
pub fn usage_output(e: &CliError) -> CliOutput {
    let json = e.to_json();
    CliOutput {
        text: json.to_string(),
        json,
        ok: false,
    }
}

/// A screenshot over this size is not attached (doc/phase4.md §5.7).
pub const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

/// Read the PNG a successful `screenshot` wrote. The error says why it cannot be attached: the
/// file is over `MAX_IMAGE_BYTES` (checked from the metadata before reading) or unreadable.
pub fn read_image(path: &Path) -> Result<Vec<u8>, String> {
    let unreadable = |e: std::io::Error| format!("cannot read {}: {e}", path.display());
    let too_big = |bytes: u64| {
        format!(
            "{} is {bytes} bytes, over the limit of {MAX_IMAGE_BYTES} bytes",
            path.display()
        )
    };
    let size = std::fs::metadata(path).map_err(unreadable)?.len();
    if size > MAX_IMAGE_BYTES {
        return Err(too_big(size));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_IMAGE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(unreadable)?;
    // The file may have grown since the metadata was read.
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(too_big(bytes.len() as u64));
    }
    Ok(bytes)
}

/// The file a successful `screenshot` result names (its `path`).
pub fn image_path(out: &CliOutput) -> Option<PathBuf> {
    if !out.ok {
        return None;
    }
    out.json.get("path")?.as_str().map(PathBuf::from)
}

/// The image of a `screenshot` result: `None` when the call failed (nothing to attach), else the
/// bytes of the file its `path` names, or the reason they cannot be attached.
pub fn attach_image(out: &CliOutput) -> Option<Result<Vec<u8>, String>> {
    if !out.ok {
        return None;
    }
    Some(match image_path(out) {
        Some(path) => read_image(&path),
        None => Err("the result has no path".to_string()),
    })
}

/// The `tools/call` result (doc/phase4.md §5.7): the CLI's JSON line as text and as
/// `structuredContent`, `isError` when `ok` is false. For a successful call with an `image`, the
/// PNG follows as an image item, or, when it cannot be attached, a second text item says why.
pub fn call_result(out: &CliOutput, image: Option<Result<Vec<u8>, String>>) -> Value {
    let mut content = vec![json!({"type": "text", "text": out.text})];
    if out.ok {
        match image {
            Some(Ok(png)) => content.push(json!({
                "type": "image",
                "data": base64::encode(&png),
                "mimeType": "image/png",
            })),
            Some(Err(reason)) => content.push(json!({
                "type": "text",
                "text": format!("image not attached: {reason}"),
            })),
            None => {}
        }
    }
    json!({
        "content": content,
        "structuredContent": out.json,
        "isError": !out.ok,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::args::{
        Button, Cli, Command, Direction, InspectCommand, LogLevel, Stream, WaitCommand, WindowId,
    };
    use crate::cli::error::ErrorCode;
    use clap::{CommandFactory, Parser};

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            other => panic!("not an object: {other}"),
        }
    }

    fn argv(tool: &str, args: Value) -> Vec<String> {
        invocation(find(tool).unwrap(), &obj(args)).unwrap().argv
    }

    fn argument_error(tool: &str, args: Value) -> CliError {
        invocation(find(tool).unwrap(), &obj(args)).unwrap_err()
    }

    fn assert_argument_error(tool: &str, args: Value, argument: &str) {
        let e = argument_error(tool, args.clone());
        assert_eq!(e.code, ErrorCode::Usage, "{tool} {args}");
        assert_eq!(
            e.details,
            Some(json!({"argument": argument})),
            "{tool} {args}: {}",
            e.message
        );
        assert!(e.message.contains(argument), "{}", e.message);
    }

    fn parse_cli(argv: &[String]) -> Cli {
        Cli::try_parse_from(std::iter::once("scryport".to_string()).chain(argv.iter().cloned()))
            .unwrap_or_else(|e| panic!("{argv:?}: {e}"))
    }

    // ---- the catalogue ----------------------------------------------------------------------

    const NAMES: [&str; 30] = [
        "launch",
        "status",
        "sessions",
        "stop",
        "logs",
        "windows",
        "resize",
        "screenshot",
        "move",
        "click",
        "drag",
        "scroll",
        "key",
        "type",
        "dispatch",
        "wait_window",
        "wait_stable",
        "wait_exit",
        "wait_adapter",
        "wait_frames",
        "wait_log",
        "inspect_state",
        "inspect_tree",
        "inspect_node",
        "inspect_metrics",
        "inspect_frame",
        "inspect_log",
        "compare",
        "test",
        "version",
    ];

    /// The CLI's leaf commands in declaration order, as command paths.
    fn clap_leaves(cmd: &clap::Command, prefix: &[String], out: &mut Vec<Vec<String>>) {
        for sub in cmd.get_subcommands() {
            // `mcp` itself and the internal `__supervisor` get no tool (doc/phase4.md §5.5).
            if sub.is_hide_set() || sub.get_name() == "help" || sub.get_name() == "mcp" {
                continue;
            }
            let mut path = prefix.to_vec();
            path.push(sub.get_name().to_string());
            if sub.has_subcommands() {
                clap_leaves(sub, &path, out);
            } else {
                out.push(path);
            }
        }
    }

    #[test]
    fn the_catalogue_matches_the_cli_command_tree_one_to_one() {
        let mut leaves = Vec::new();
        clap_leaves(&Cli::command(), &[], &mut leaves);
        let tools: Vec<Vec<String>> = catalogue()
            .iter()
            .map(|t| t.command.iter().map(|w| (*w).to_string()).collect())
            .collect();
        // Same commands, same order, each exactly once.
        assert_eq!(tools, leaves);
        assert_eq!(leaves.len(), 30);
    }

    #[test]
    fn tool_names_and_order() {
        let names: Vec<&str> = catalogue().iter().map(|t| t.name).collect();
        assert_eq!(names, NAMES);
        for t in catalogue() {
            // wait_* is `wait <kind>`, inspect_* is `inspect <kind>`, the rest is the command.
            assert_eq!(t.name, t.command.join("_"));
            assert!((1..=128).contains(&t.name.len()));
            assert!(
                t.name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_-.".contains(c))
            );
            assert!(std::ptr::eq(find(t.name).unwrap(), t));
        }
        assert!(find("mcp").is_none());
        assert!(find("__supervisor").is_none());
        assert!(find("nope").is_none());
    }

    #[test]
    fn definitions_have_the_documented_shape() {
        let defs = definitions();
        assert_eq!(defs.len(), 30);
        let read_only = [
            "status",
            "sessions",
            "logs",
            "windows",
            "wait_window",
            "wait_stable",
            "wait_exit",
            "wait_adapter",
            "wait_frames",
            "wait_log",
            "inspect_node",
            "inspect_metrics",
            "inspect_log",
            "version",
        ];
        for (def, name) in defs.iter().zip(NAMES) {
            let o = def.as_object().unwrap();
            assert_eq!(o["name"], name);
            assert!(!o["title"].as_str().unwrap().is_empty());
            let description = o["description"].as_str().unwrap();
            assert!(description.contains("scryport"), "{name}: {description}");
            assert_eq!(
                o["annotations"],
                json!({"readOnlyHint": read_only.contains(&name), "openWorldHint": false}),
                "{name}"
            );
            let schema = o["inputSchema"].as_object().unwrap();
            assert_eq!(schema["type"], "object");
            assert_eq!(schema["additionalProperties"], false);
            let props = schema["properties"].as_object().unwrap();
            let required = schema["required"].as_array().unwrap();
            for r in required {
                assert!(props.contains_key(r.as_str().unwrap()), "{name}: {r}");
            }
            for (key, p) in props {
                assert!(p["type"].is_string(), "{name}.{key}");
                assert!(
                    !p["description"].as_str().unwrap().is_empty(),
                    "{name}.{key}"
                );
            }
            // `session` everywhere except sessions, compare and version; `timeout_ms` always.
            let has_session = !["sessions", "compare", "version"].contains(&name);
            assert_eq!(props.contains_key("session"), has_session, "{name}");
            assert_eq!(props["timeout_ms"]["type"], "integer", "{name}");
            assert_eq!(props["timeout_ms"]["minimum"], 0, "{name}");
        }
        assert_eq!(read_only.len(), 14);
        let read_only_count = catalogue().iter().filter(|t| t.read_only).count();
        assert_eq!(read_only_count, read_only.len());
    }

    #[test]
    fn schemas_of_the_individual_arguments() {
        let defs = definitions();
        let schema = |name: &str| -> Value {
            let i = NAMES.iter().position(|n| *n == name).unwrap();
            defs[i]["inputSchema"].clone()
        };
        let launch = schema("launch");
        assert_eq!(launch["required"], json!(["command"]));
        assert_eq!(
            launch["properties"]["command"],
            json!({
                "type": "array",
                "items": {"type": "string"},
                "minItems": 1,
                "description": "Application command and its arguments (at least one element)",
            })
        );
        assert_eq!(launch["properties"]["width"]["minimum"], 1);
        assert_eq!(launch["properties"]["idle_timeout"]["minimum"], 0);
        assert_eq!(launch["properties"]["no_wait"]["type"], "boolean");
        assert_eq!(
            launch["properties"]["env"]["items"],
            json!({"type": "string"})
        );
        assert!(launch["properties"]["env"].get("minItems").is_none());

        let click = schema("click");
        assert_eq!(click["required"], json!([]));
        assert_eq!(click["properties"]["x"]["type"], "integer");
        assert_eq!(click["properties"]["node"]["type"], "string");
        assert_eq!(schema("move")["required"], json!([]));
        assert_eq!(schema("move")["properties"]["node"]["type"], "string");
        assert_eq!(
            click["properties"]["button"]["enum"],
            json!(["left", "middle", "right"])
        );
        assert_eq!(click["properties"]["count"]["minimum"], 1);

        let scroll = schema("scroll");
        assert_eq!(scroll["required"], json!(["direction"]));
        assert_eq!(scroll["properties"]["node"]["type"], "string");
        assert_eq!(
            scroll["properties"]["direction"]["enum"],
            json!(["up", "down", "left", "right"])
        );
        let at = &scroll["properties"]["at"];
        assert_eq!(at["required"], json!(["x", "y"]));
        assert_eq!(at["additionalProperties"], false);
        assert_eq!(at["properties"]["x"], json!({"type": "integer"}));

        let wait_stable = schema("wait_stable");
        let mask = &wait_stable["properties"]["mask"];
        assert_eq!(mask["type"], "array");
        assert_eq!(
            mask["items"]["required"],
            json!(["x", "y", "width", "height"])
        );
        assert_eq!(mask["items"]["additionalProperties"], false);

        assert_eq!(
            schema("logs")["properties"]["stream"]["enum"],
            json!(["stdout", "stderr"])
        );
        assert_eq!(schema("test")["required"], json!(["scenarios"]));
        assert_eq!(schema("compare")["required"], json!(["expected", "actual"]));
        assert_eq!(schema("status")["required"], json!([]));
    }

    #[test]
    fn the_screenshot_image_argument_is_mcp_only() {
        let screenshot = find("screenshot").unwrap();
        let image = screenshot.args.iter().find(|a| a.name == "image").unwrap();
        assert_eq!((image.kind, image.to), (Kind::Bool, To::McpOnly));
        assert!(!image.required);
        let defs = definitions();
        let props = &defs[7]["inputSchema"]["properties"];
        assert_eq!(props["image"]["type"], "boolean");
        // Only inspect_frame has one as well; no other tool has an MCP-only argument.
        let frame = find("inspect_frame").unwrap();
        let image = frame.args.iter().find(|a| a.name == "image").unwrap();
        assert_eq!((image.kind, image.to), (Kind::Bool, To::McpOnly));
        assert!(!image.required);
        for t in catalogue()
            .iter()
            .filter(|t| !["screenshot", "inspect_frame"].contains(&t.name))
        {
            assert!(t.args.iter().all(|a| a.to != To::McpOnly), "{}", t.name);
        }
    }

    #[test]
    fn every_flag_is_declared_once_per_tool() {
        for t in catalogue() {
            let mut names: Vec<&str> = t.args.iter().map(|a| a.name).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), t.args.len(), "{}", t.name);
            assert!(
                t.args
                    .iter()
                    .all(|a| a.name != "session" && a.name != "timeout_ms"),
                "{}: session and timeout_ms are added automatically",
                t.name
            );
            let mut flags: Vec<&str> = t
                .args
                .iter()
                .filter_map(|a| match a.to {
                    To::Flag(f) => Some(f),
                    _ => None,
                })
                .collect();
            flags.sort_unstable();
            flags.dedup();
            assert_eq!(
                flags.len(),
                t.args
                    .iter()
                    .filter(|a| matches!(a.to, To::Flag(_)))
                    .count(),
                "{}",
                t.name
            );
        }
    }

    // ---- argument translation: one round trip through clap per tool --------------------------

    struct Case {
        tool: &'static str,
        args: Value,
        argv: &'static [&'static str],
        check: fn(&Cli),
    }

    fn cases() -> Vec<Case> {
        vec![
            Case {
                tool: "launch",
                args: json!({
                    "command": ["/bin/app", "--flag", "-x"],
                    "env": ["A=1", "B=x=y"],
                    "width": 800,
                    "height": 600,
                    "cwd": "/tmp",
                    "no_wait": true,
                    "replace": true,
                    "idle_timeout": 0,
                    "session": "s",
                    "timeout_ms": 20000,
                }),
                argv: &[
                    "--session=s",
                    "--timeout=20000",
                    "launch",
                    "--width=800",
                    "--height=600",
                    "--env=A=1",
                    "--env=B=x=y",
                    "--cwd=/tmp",
                    "--no-wait",
                    "--replace",
                    "--idle-timeout=0",
                    "--",
                    "/bin/app",
                    "--flag",
                    "-x",
                ],
                check: |cli| {
                    assert_eq!(cli.session.as_deref(), Some("s"));
                    assert_eq!(cli.timeout, Some(20000));
                    let Command::Launch {
                        replace,
                        width,
                        height,
                        env,
                        cwd,
                        no_wait,
                        idle_timeout,
                        command,
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert!(*replace && *no_wait);
                    assert_eq!((*width, *height, *idle_timeout), (800, 600, 0));
                    assert_eq!(env, &["A=1", "B=x=y"]);
                    assert_eq!(cwd, &Some(PathBuf::from("/tmp")));
                    assert_eq!(command, &["/bin/app", "--flag", "-x"]);
                },
            },
            Case {
                tool: "status",
                args: json!({"session": "s1"}),
                argv: &["--session=s1", "status"],
                check: |cli| assert!(matches!(cli.command, Command::Status)),
            },
            Case {
                tool: "sessions",
                args: json!({"timeout_ms": 100}),
                argv: &["--timeout=100", "sessions"],
                check: |cli| {
                    assert_eq!(cli.timeout, Some(100));
                    assert!(matches!(cli.command, Command::Sessions));
                },
            },
            Case {
                tool: "stop",
                args: json!({"all": true, "session": "a"}),
                argv: &["--session=a", "stop", "--all"],
                check: |cli| assert!(matches!(cli.command, Command::Stop { all: true })),
            },
            Case {
                tool: "logs",
                args: json!({"stream": "stderr", "tail": 7}),
                argv: &["logs", "--stream=stderr", "--tail=7"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Logs {
                            stream: Some(Stream::Stderr),
                            tail: 7
                        }
                    ));
                },
            },
            Case {
                tool: "windows",
                args: json!({}),
                argv: &["windows"],
                check: |cli| assert!(matches!(cli.command, Command::Windows)),
            },
            Case {
                tool: "resize",
                args: json!({"width": 640, "height": 480, "window": "0x400001"}),
                argv: &["resize", "--window=0x400001", "--", "640", "480"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Resize {
                            width: 640,
                            height: 480,
                            window: Some(WindowId(0x400001))
                        }
                    ));
                },
            },
            Case {
                tool: "screenshot",
                args: json!({"output": "-a.png", "window": "42"}),
                argv: &["screenshot", "--output=-a.png", "--window=42"],
                check: |cli| {
                    let Command::Screenshot { output, window } = &cli.command else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(output, &Some(PathBuf::from("-a.png")));
                    assert_eq!(window, &Some(WindowId(42)));
                },
            },
            Case {
                tool: "move",
                args: json!({"x": -5, "y": -10, "window": "0x1"}),
                argv: &["move", "--window=0x1", "--", "-5", "-10"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Move {
                            x: Some(-5),
                            y: Some(-10),
                            node: None,
                            window: Some(WindowId(1))
                        }
                    ));
                },
            },
            Case {
                tool: "click",
                args: json!({
                    "x": -5,
                    "y": 10,
                    "button": "right",
                    "count": 2,
                    "window": "0x400001",
                    "session": "s1",
                    "timeout_ms": 7000,
                }),
                argv: &[
                    "--session=s1",
                    "--timeout=7000",
                    "click",
                    "--button=right",
                    "--count=2",
                    "--window=0x400001",
                    "--",
                    "-5",
                    "10",
                ],
                check: |cli| {
                    assert_eq!(cli.session.as_deref(), Some("s1"));
                    assert_eq!(cli.timeout, Some(7000));
                    assert!(matches!(
                        cli.command,
                        Command::Click {
                            x: Some(-5),
                            y: Some(10),
                            node: None,
                            button: Button::Right,
                            count: 2,
                            hold_ms: 50,
                            window: Some(WindowId(0x400001))
                        }
                    ));
                },
            },
            Case {
                tool: "drag",
                args: json!({
                    "x1": -1,
                    "y1": -2,
                    "x2": -3,
                    "y2": -4,
                    "button": "middle",
                    "duration_ms": 10,
                    "window": "7",
                }),
                argv: &[
                    "drag",
                    "--button=middle",
                    "--duration-ms=10",
                    "--window=7",
                    "--",
                    "-1",
                    "-2",
                    "-3",
                    "-4",
                ],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Drag {
                            x1: -1,
                            y1: -2,
                            x2: -3,
                            y2: -4,
                            button: Button::Middle,
                            duration_ms: 10,
                            window: Some(WindowId(7))
                        }
                    ));
                },
            },
            Case {
                tool: "scroll",
                args: json!({
                    "direction": "down",
                    "count": 3,
                    "at": {"x": -1, "y": 2},
                    "window": "0x2",
                }),
                argv: &[
                    "scroll",
                    "--count=3",
                    "--at=-1,2",
                    "--window=0x2",
                    "--",
                    "down",
                ],
                check: |cli| {
                    let Command::Scroll {
                        direction,
                        count,
                        at,
                        node,
                        window,
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!((*direction, *count), (Direction::Down, 3));
                    let at = at.unwrap();
                    assert_eq!((at.x, at.y), (-1, 2));
                    assert_eq!(node, &None);
                    assert_eq!(window, &Some(WindowId(2)));
                },
            },
            Case {
                tool: "key",
                args: json!({"combo": "-", "hold_ms": 500}),
                argv: &["key", "--hold-ms=500", "--", "-"],
                check: |cli| {
                    let Command::Key { combo, hold_ms } = &cli.command else {
                        panic!("{cli:?}")
                    };
                    assert_eq!((combo.as_str(), *hold_ms), ("-", 500));
                },
            },
            Case {
                tool: "type",
                args: json!({"text": "-n --x"}),
                argv: &["type", "--", "-n --x"],
                check: |cli| {
                    let Command::Type { text } = &cli.command else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(text, "-n --x");
                },
            },
            Case {
                tool: "dispatch",
                args: json!({
                    "events": [
                        {"type": "pointer_down", "x": 250, "y": 240, "button": "left"},
                        {"type": "key_down", "key": "enter"},
                    ],
                    "session": "d",
                }),
                argv: &[
                    "--session=d",
                    "dispatch",
                    "--",
                    r#"[{"type":"pointer_down","x":250,"y":240,"button":"left"},{"type":"key_down","key":"enter"}]"#,
                ],
                check: |cli| {
                    let Command::Dispatch { events } = &cli.command else {
                        panic!("{cli:?}")
                    };
                    // the CLI normalizes: `enter` is `Return`
                    assert_eq!(
                        events.0,
                        [
                            json!({"type": "pointer_down", "x": 250, "y": 240, "button": "left"}),
                            json!({"type": "key_down", "key": "Return"}),
                        ]
                    );
                },
            },
            Case {
                tool: "wait_window",
                args: json!({"title": "-a.*"}),
                argv: &["wait", "window", "--title=-a.*"],
                check: |cli| {
                    let Command::Wait {
                        what: WaitCommand::Window { title },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(title.as_deref(), Some("-a.*"));
                },
            },
            Case {
                tool: "wait_stable",
                args: json!({
                    "quiet_ms": 100,
                    "window": "0x1",
                    "mask": [
                        {"x": 1, "y": 2, "width": 3, "height": 4},
                        {"x": 0, "y": 0, "width": 5, "height": 6},
                    ],
                }),
                argv: &[
                    "wait",
                    "stable",
                    "--quiet-ms=100",
                    "--window=0x1",
                    "--mask=1,2,3,4",
                    "--mask=0,0,5,6",
                ],
                check: |cli| {
                    let Command::Wait {
                        what:
                            WaitCommand::Stable {
                                quiet_ms,
                                window,
                                mask,
                            },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!((*quiet_ms, window), (100, &Some(WindowId(1))));
                    let rects: Vec<_> =
                        mask.iter().map(|r| (r.x, r.y, r.width, r.height)).collect();
                    assert_eq!(rects, [(1, 2, 3, 4), (0, 0, 5, 6)]);
                },
            },
            Case {
                tool: "wait_exit",
                args: json!({}),
                argv: &["wait", "exit"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Wait {
                            what: WaitCommand::Exit
                        }
                    ));
                },
            },
            Case {
                tool: "wait_adapter",
                args: json!({"session": "x"}),
                argv: &["--session=x", "wait", "adapter"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Wait {
                            what: WaitCommand::Adapter
                        }
                    ));
                },
            },
            Case {
                tool: "wait_frames",
                args: json!({"count": 600}),
                argv: &["wait", "frames", "--count=600"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Wait {
                            what: WaitCommand::Frames { count: 600 }
                        }
                    ));
                },
            },
            Case {
                tool: "wait_log",
                args: json!({"match": "-a.*", "since": 12, "level": "warn"}),
                argv: &["wait", "log", "--match=-a.*", "--since=12", "--level=warn"],
                check: |cli| {
                    let Command::Wait {
                        what:
                            WaitCommand::Log {
                                match_,
                                since,
                                level,
                            },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(match_.as_deref(), Some("-a.*"));
                    assert_eq!((*since, *level), (12, LogLevel::Warn));
                },
            },
            Case {
                tool: "inspect_state",
                args: json!({"pointer": "/a/b", "output": "o.json"}),
                argv: &["inspect", "state", "--pointer=/a/b", "--output=o.json"],
                check: |cli| {
                    let Command::Inspect {
                        what: InspectCommand::State { pointer, output },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(pointer.as_deref(), Some("/a/b"));
                    assert_eq!(output, &Some(PathBuf::from("o.json")));
                },
            },
            Case {
                tool: "inspect_tree",
                args: json!({
                    "root": "-r",
                    "type": "-t",
                    "label": "-l",
                    "depth": 1,
                    "limit": 5,
                    "output": "o.json",
                }),
                argv: &[
                    "inspect",
                    "tree",
                    "--root=-r",
                    "--type=-t",
                    "--label=-l",
                    "--output=o.json",
                    "--depth=1",
                    "--limit=5",
                ],
                check: |cli| {
                    let Command::Inspect {
                        what:
                            InspectCommand::Tree {
                                root,
                                depth,
                                limit,
                                type_,
                                label,
                                output,
                            },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(root.as_deref(), Some("-r"));
                    assert_eq!(type_.as_deref(), Some("-t"));
                    assert_eq!(label.as_deref(), Some("-l"));
                    assert_eq!((*depth, *limit), (Some(1), 5));
                    assert_eq!(output, &Some(PathBuf::from("o.json")));
                },
            },
            Case {
                tool: "inspect_node",
                args: json!({"id": "--weird"}),
                argv: &["inspect", "node", "--", "--weird"],
                check: |cli| {
                    let Command::Inspect {
                        what: InspectCommand::Node { id },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(id, "--weird");
                },
            },
            Case {
                tool: "inspect_metrics",
                args: json!({}),
                argv: &["inspect", "metrics"],
                check: |cli| {
                    assert!(matches!(
                        cli.command,
                        Command::Inspect {
                            what: InspectCommand::Metrics
                        }
                    ));
                },
            },
            Case {
                tool: "inspect_frame",
                args: json!({"output": "-f.png", "image": false}),
                argv: &["inspect", "frame", "--output=-f.png"],
                check: |cli| {
                    let Command::Inspect {
                        what: InspectCommand::Frame { output },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(output, &Some(PathBuf::from("-f.png")));
                },
            },
            Case {
                tool: "inspect_log",
                args: json!({"since": 3, "level": "error", "tail": 10}),
                argv: &["inspect", "log", "--since=3", "--level=error", "--tail=10"],
                check: |cli| {
                    let Command::Inspect {
                        what: InspectCommand::Log { since, level, tail },
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!((*since, *level, *tail), (3, LogLevel::Error, 10));
                },
            },
            Case {
                tool: "compare",
                args: json!({
                    "expected": "-a.png",
                    "actual": "b.png",
                    "threshold": 255,
                    "max_diff_pixels": 99,
                    "mask": [
                        {"x": 10, "y": 20, "width": 30, "height": 40},
                        {"x": 0, "y": 0, "width": 1, "height": 1},
                    ],
                    "diff": "d.png",
                }),
                argv: &[
                    "compare",
                    "--threshold=255",
                    "--max-diff-pixels=99",
                    "--mask=10,20,30,40",
                    "--mask=0,0,1,1",
                    "--diff=d.png",
                    "--",
                    "-a.png",
                    "b.png",
                ],
                check: |cli| {
                    let Command::Compare {
                        expected,
                        actual,
                        threshold,
                        max_diff_pixels,
                        mask,
                        diff,
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(expected, &PathBuf::from("-a.png"));
                    assert_eq!(actual, &PathBuf::from("b.png"));
                    assert_eq!((*threshold, *max_diff_pixels), (255, 99));
                    let rects: Vec<_> =
                        mask.iter().map(|r| (r.x, r.y, r.width, r.height)).collect();
                    assert_eq!(rects, [(10, 20, 30, 40), (0, 0, 1, 1)]);
                    assert_eq!(diff, &Some(PathBuf::from("d.png")));
                },
            },
            Case {
                tool: "test",
                args: json!({
                    "scenarios": ["-a.json", "b"],
                    "artifacts": "art",
                    "baselines": "base",
                    "update_baselines": true,
                    "session": "s",
                }),
                argv: &[
                    "--session=s",
                    "test",
                    "--artifacts=art",
                    "--baselines=base",
                    "--update-baselines",
                    "--",
                    "-a.json",
                    "b",
                ],
                check: |cli| {
                    let Command::Test {
                        scenarios,
                        artifacts,
                        baselines,
                        update_baselines,
                    } = &cli.command
                    else {
                        panic!("{cli:?}")
                    };
                    assert_eq!(scenarios, &[PathBuf::from("-a.json"), PathBuf::from("b")]);
                    assert_eq!(artifacts, &PathBuf::from("art"));
                    assert_eq!(baselines, &Some(PathBuf::from("base")));
                    assert!(*update_baselines);
                },
            },
            Case {
                tool: "version",
                args: json!({}),
                argv: &["version"],
                check: |cli| assert!(matches!(cli.command, Command::Version)),
            },
        ]
    }

    #[test]
    fn every_tool_translates_and_parses_back_through_clap() {
        let cases = cases();
        let tested: Vec<&str> = cases.iter().map(|c| c.tool).collect();
        assert_eq!(tested, NAMES, "one round trip per tool, in catalogue order");
        for c in cases {
            let inv = invocation(find(c.tool).unwrap(), &obj(c.args.clone())).unwrap();
            assert_eq!(inv.argv, c.argv, "{} {}", c.tool, c.args);
            // `inspect_frame` with `image: false` is the one case with an image tool and none.
            let has_image = ["screenshot", "inspect_frame"].contains(&c.tool)
                && c.args.get("image") != Some(&json!(false));
            assert_eq!(inv.image, has_image, "{}", c.tool);
            (c.check)(&parse_cli(&inv.argv));
        }
    }

    #[test]
    fn node_arguments_translate_and_parse_back_through_clap() {
        // A node id is one `--node=<id>` word, so an id that starts with '-' stays a value.
        let a = argv("move", json!({"node": "-box"}));
        assert_eq!(a, ["move", "--node=-box"]);
        let Command::Move { x, y, node, window } = parse_cli(&a).command else {
            panic!("{a:?}")
        };
        assert_eq!((x, y, window), (None, None, None));
        assert_eq!(node.as_deref(), Some("-box"));

        let a = argv(
            "click",
            json!({"node": "box-1", "button": "middle", "session": "s"}),
        );
        assert_eq!(
            a,
            ["--session=s", "click", "--node=box-1", "--button=middle"]
        );
        let Command::Click {
            x,
            y,
            node,
            button,
            window,
            ..
        } = parse_cli(&a).command
        else {
            panic!("{a:?}")
        };
        assert_eq!((x, y, window), (None, None, None));
        assert_eq!(node.as_deref(), Some("box-1"));
        assert_eq!(button, Button::Middle);

        let a = argv("scroll", json!({"direction": "up", "node": "-item"}));
        assert_eq!(a, ["scroll", "--node=-item", "--", "up"]);
        let Command::Scroll {
            direction,
            at,
            node,
            window,
            ..
        } = parse_cli(&a).command
        else {
            panic!("{a:?}")
        };
        assert_eq!(direction, Direction::Up);
        assert!(at.is_none() && window.is_none());
        assert_eq!(node.as_deref(), Some("-item"));
    }

    #[test]
    fn a_node_with_coordinates_is_left_to_the_cli() {
        // The combination is the CLI's usage error, not the catalogue's.
        for (tool, args) in [
            ("click", json!({"node": "a", "x": 1, "y": 2})),
            (
                "move",
                json!({"node": "a", "window": "0x1", "x": 1, "y": 2}),
            ),
            (
                "scroll",
                json!({"direction": "up", "node": "a", "at": {"x": 1, "y": 2}}),
            ),
        ] {
            let inv = invocation(find(tool).unwrap(), &obj(args)).unwrap();
            let e = Cli::try_parse_from(std::iter::once("scryport".to_string()).chain(inv.argv))
                .unwrap_err();
            assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict, "{tool}");
        }
        // Neither node nor coordinates: the CLI reports the missing arguments.
        let a = argv("click", json!({}));
        assert_eq!(a, ["click"]);
        assert!(Cli::try_parse_from(["scryport", "click"]).is_err());
    }

    #[test]
    fn the_example_of_the_spec() {
        assert_eq!(
            argv(
                "click",
                json!({"session": "s1", "x": -5, "y": 10, "button": "right"})
            ),
            ["--session=s1", "click", "--button=right", "--", "-5", "10"]
        );
    }

    #[test]
    fn omitted_arguments_leave_the_cli_defaults() {
        let a = argv("click", json!({"x": 1, "y": 2}));
        assert_eq!(a, ["click", "--", "1", "2"]);
        assert!(matches!(
            parse_cli(&a).command,
            Command::Click {
                button: Button::Left,
                count: 1,
                hold_ms: 50,
                window: None,
                ..
            }
        ));
        assert_eq!(
            argv("launch", json!({"command": ["x"]})),
            ["launch", "--", "x"]
        );
        // Booleans are flags only when true, and arrays may be empty.
        assert_eq!(argv("stop", json!({"all": false})), ["stop"]);
        assert_eq!(argv("wait_stable", json!({"mask": []})), ["wait", "stable"]);
        assert_eq!(
            argv(
                "launch",
                json!({"command": ["x"], "env": [], "no_wait": false})
            ),
            ["launch", "--", "x"]
        );
    }

    #[test]
    fn a_missing_arguments_object_is_an_empty_one() {
        let inv = invocation(find("status").unwrap(), &Map::new()).unwrap();
        assert_eq!(inv.argv, ["status"]);
        assert!(!inv.image);
    }

    #[test]
    fn values_that_start_with_a_dash_stay_values() {
        // Options carry their value in the same word.
        let a = argv(
            "screenshot",
            json!({"output": "--session=x", "window": "-1"}),
        );
        assert_eq!(a, ["screenshot", "--output=--session=x", "--window=-1"]);
        assert_eq!(
            argv("inspect_state", json!({"pointer": "-p", "session": "-s"})),
            ["--session=-s", "inspect", "state", "--pointer=-p"]
        );
        // Positionals follow `--`.
        let a = argv("type", json!({"text": "--help"}));
        assert_eq!(a, ["type", "--", "--help"]);
        let Command::Type { text } = parse_cli(&a).command else {
            panic!()
        };
        assert_eq!(text, "--help");
        let a = argv("launch", json!({"command": ["--", "-a", "--"]}));
        assert_eq!(a, ["launch", "--", "--", "-a", "--"]);
        let Command::Launch { command, .. } = parse_cli(&a).command else {
            panic!()
        };
        assert_eq!(command, ["--", "-a", "--"]);
        let a = argv("key", json!({"combo": "-5"}));
        assert!(matches!(parse_cli(&a).command, Command::Key { .. }));
    }

    #[test]
    fn integers_are_written_in_decimal() {
        assert_eq!(
            argv("wait_stable", json!({"quiet_ms": 2.0})),
            ["wait", "stable", "--quiet-ms=2"]
        );
        assert_eq!(
            argv("wait_stable", json!({"quiet_ms": 1e3})),
            ["wait", "stable", "--quiet-ms=1000"]
        );
        assert_eq!(
            argv("click", json!({"x": i64::MIN, "y": i64::MAX})),
            ["click", "--", "-9223372036854775808", "9223372036854775807"]
        );
        assert_eq!(
            argv("click", json!({"x": u64::MAX, "y": -0.0})),
            ["click", "--", "18446744073709551615", "0"]
        );
        // Out-of-range values are still integers here when they fit 64 bits; the CLI checks
        // the range (clap rejects `-1` for an unsigned option).
        assert_eq!(
            argv("wait_frames", json!({"count": -1})),
            ["wait", "frames", "--count=-1"]
        );
        let a = argv("wait_frames", json!({"count": -1}));
        assert!(Cli::try_parse_from(std::iter::once("scryport".to_string()).chain(a)).is_err());
    }

    #[test]
    fn the_screenshot_image_argument_never_reaches_the_cli() {
        let shot = find("screenshot").unwrap();
        let inv = invocation(shot, &obj(json!({}))).unwrap();
        assert_eq!(
            (inv.argv.as_slice(), inv.image),
            (&["screenshot".to_string()][..], true)
        );
        let inv = invocation(shot, &obj(json!({"image": true}))).unwrap();
        assert_eq!(inv.argv, ["screenshot"]);
        assert!(inv.image);
        let inv = invocation(shot, &obj(json!({"image": false, "session": "q"}))).unwrap();
        assert_eq!(inv.argv, ["--session=q", "screenshot"]);
        assert!(!inv.image);
        assert_argument_error("screenshot", json!({"image": "no"}), "image");
        assert_argument_error("status", json!({"image": false}), "image");
    }

    #[test]
    fn the_events_of_dispatch_are_one_compact_json_word_after_the_dashes() {
        let a = argv(
            "dispatch",
            json!({"events": [{"type": "text", "text": "-x --y"}, {"type": "pointer_move", "x": 1, "y": 2}]}),
        );
        assert_eq!(a[..2], ["dispatch", "--"]);
        assert_eq!(a.len(), 3);
        let parsed: Value = serde_json::from_str(&a[2]).unwrap();
        assert_eq!(
            parsed,
            json!([{"type": "text", "text": "-x --y"}, {"type": "pointer_move", "x": 1, "y": 2}])
        );
        assert_eq!(a[2], serde_json::to_string(&parsed).unwrap(), "compact");
        let Command::Dispatch { events } = parse_cli(&a).command else {
            panic!("{a:?}")
        };
        assert_eq!(events.0.len(), 2);
        // the catalogue checks only that it is an array of objects; the CLI checks the rest
        let a = argv("dispatch", json!({"events": [{"type": "nope"}]}));
        assert!(Cli::try_parse_from(std::iter::once("scryport".to_string()).chain(a)).is_err());
        assert_argument_error("dispatch", json!({"events": {"type": "text"}}), "events");
        assert_argument_error("dispatch", json!({"events": "[]"}), "events");
        assert_argument_error("dispatch", json!({"events": [1]}), "events");
        assert_argument_error(
            "dispatch",
            json!({"events": [{"type": "text"}, null]}),
            "events",
        );
        assert_argument_error("dispatch", json!({}), "events");
    }

    #[test]
    fn the_schema_of_an_array_of_objects() {
        let defs = definitions();
        let i = NAMES.iter().position(|n| *n == "dispatch").unwrap();
        let schema = &defs[i]["inputSchema"];
        assert_eq!(schema["required"], json!(["events"]));
        let events = &schema["properties"]["events"];
        assert_eq!(events["type"], "array");
        assert_eq!(events["items"], json!({"type": "object"}));
        assert_eq!(events["minItems"], 1);
        assert!(!events["description"].as_str().unwrap().is_empty());
        let i = NAMES.iter().position(|n| *n == "inspect_frame").unwrap();
        let props = &defs[i]["inputSchema"]["properties"];
        assert_eq!(props["image"]["type"], "boolean");
        assert_eq!(props["output"]["type"], "string");
    }

    #[test]
    fn inspect_frame_attaches_its_image_unless_told_not_to() {
        let tool = find("inspect_frame").unwrap();
        let inv = invocation(tool, &obj(json!({}))).unwrap();
        assert_eq!(
            (inv.argv.as_slice(), inv.image),
            (&["inspect".to_string(), "frame".to_string()][..], true)
        );
        let inv = invocation(tool, &obj(json!({"image": false, "output": "o.png"}))).unwrap();
        assert_eq!(inv.argv, ["inspect", "frame", "--output=o.png"]);
        assert!(!inv.image);
        assert_argument_error("inspect_frame", json!({"image": 1}), "image");
        assert_argument_error("dispatch", json!({"events": [], "image": true}), "image");
    }

    // ---- argument errors ---------------------------------------------------------------------

    #[test]
    fn unknown_arguments_are_usage_errors() {
        assert_argument_error("status", json!({"bogus": 1}), "bogus");
        assert_argument_error("click", json!({"x": 1, "y": 2, "z": 3}), "z");
        // The tools without a session reject it.
        assert_argument_error("sessions", json!({"session": "a"}), "session");
        assert_argument_error("compare", json!({"session": "a"}), "session");
        assert_argument_error("version", json!({"session": "a"}), "session");
        // Flag spellings and CLI-only options are not arguments.
        assert_argument_error(
            "launch",
            json!({"command": ["x"], "no-wait": true}),
            "no-wait",
        );
        assert_argument_error("status", json!({"verbose": true}), "verbose");
        assert_argument_error("status", json!({"timeout": 5}), "timeout");
    }

    #[test]
    fn missing_required_arguments_are_usage_errors() {
        assert_argument_error("click", json!({"x": 1}), "y");
        assert_argument_error("click", json!({"y": 5}), "x");
        assert_argument_error("move", json!({"y": 5}), "x");
        assert_argument_error("move", json!({"x": 5, "session": "s"}), "y");
        assert_argument_error("launch", json!({}), "command");
        assert_argument_error("type", json!({"session": "s"}), "text");
        assert_argument_error("key", json!({}), "combo");
        assert_argument_error("inspect_node", json!({}), "id");
        assert_argument_error("scroll", json!({"count": 1}), "direction");
        assert_argument_error("compare", json!({"expected": "a"}), "actual");
        assert_argument_error("test", json!({}), "scenarios");
        assert_argument_error("resize", json!({"width": 1}), "height");
    }

    #[test]
    fn wrong_json_types_are_usage_errors() {
        assert_argument_error("click", json!({"x": "1", "y": 2}), "x");
        assert_argument_error("click", json!({"x": 1, "y": null}), "y");
        assert_argument_error("click", json!({"x": 1, "y": [2]}), "y");
        assert_argument_error("click", json!({"x": 1, "y": 2, "button": 1}), "button");
        assert_argument_error("click", json!({"x": 1, "y": 2, "window": 4}), "window");
        assert_argument_error("stop", json!({"all": "true"}), "all");
        assert_argument_error("stop", json!({"all": 1}), "all");
        assert_argument_error("launch", json!({"command": "ls"}), "command");
        assert_argument_error("launch", json!({"command": ["ls", 1]}), "command");
        assert_argument_error("launch", json!({"command": ["ls"], "env": "A=1"}), "env");
        assert_argument_error(
            "launch",
            json!({"command": ["ls"], "width": "800"}),
            "width",
        );
        assert_argument_error("type", json!({"text": 5}), "text");
        assert_argument_error("status", json!({"session": 5}), "session");
        assert_argument_error("status", json!({"timeout_ms": "5"}), "timeout_ms");
        assert_argument_error("status", json!({"timeout_ms": true}), "timeout_ms");
        assert_argument_error(
            "test",
            json!({"scenarios": ["a"], "artifacts": ["x"]}),
            "artifacts",
        );
    }

    #[test]
    fn numbers_with_a_fractional_part_or_out_of_range_are_usage_errors() {
        assert_argument_error("click", json!({"x": 1.5, "y": 2}), "x");
        assert_argument_error("click", json!({"x": 1, "y": -0.5}), "y");
        assert_argument_error("status", json!({"timeout_ms": 1000.25}), "timeout_ms");
        assert_argument_error("status", json!({"timeout_ms": 1e30}), "timeout_ms");
        assert_argument_error("status", json!({"timeout_ms": -1e30}), "timeout_ms");
        assert_argument_error("click", json!({"x": 18446744073709551616.0, "y": 0}), "x");
        assert_argument_error("click", json!({"x": 0, "y": 2e19}), "y");
        let e = argument_error("click", json!({"x": 1.5, "y": 2}));
        assert!(e.message.contains("integer"), "{}", e.message);
    }

    #[test]
    fn strings_with_a_nul_are_usage_errors() {
        assert_argument_error("type", json!({"text": "a\u{0}b"}), "text");
        assert_argument_error("status", json!({"session": "a\u{0}"}), "session");
        assert_argument_error("launch", json!({"command": ["ok", "a\u{0}b"]}), "command");
        assert_argument_error(
            "launch",
            json!({"command": ["x"], "env": ["A=\u{0}"]}),
            "env",
        );
        assert_argument_error(
            "click",
            json!({"x": 1, "y": 2, "window": "\u{0}"}),
            "window",
        );
        assert_argument_error("test", json!({"scenarios": ["\u{0}"]}), "scenarios");
        // Other control characters are not the server's business.
        assert_eq!(
            argv("type", json!({"text": "a\nb\t"})),
            ["type", "--", "a\nb\t"]
        );
    }

    #[test]
    fn points_and_rectangles_need_exactly_their_keys() {
        for at in [
            json!({"x": 1}),
            json!({"y": 1}),
            json!({}),
            json!({"x": 1, "y": 2, "z": 3}),
            json!({"x": 1, "z": 2}),
            json!({"x": "1", "y": 2}),
            json!({"x": 1.5, "y": 2}),
            json!([1, 2]),
            json!("1,2"),
            json!(null),
        ] {
            assert_argument_error("scroll", json!({"direction": "up", "at": at}), "at");
        }
        for mask in [
            json!([{"x": 1, "y": 2, "width": 3}]),
            json!([{"x": 1, "y": 2, "width": 3, "height": 4, "depth": 5}]),
            json!([{"x": 1, "y": 2, "width": 3, "height": "4"}]),
            json!([{"x": 1, "y": 2, "width": 3, "height": 4.5}]),
            json!([{"x": 1, "y": 2, "w": 3, "h": 4}]),
            json!([[1, 2, 3, 4]]),
            json!(["1,2,3,4"]),
            json!([{"x": 1, "y": 2, "width": 3, "height": 4}, {}]),
            json!({"x": 1, "y": 2, "width": 3, "height": 4}),
            json!("1,2,3,4"),
        ] {
            assert_argument_error("wait_stable", json!({"mask": mask.clone()}), "mask");
            assert_argument_error(
                "compare",
                json!({"expected": "a", "actual": "b", "mask": mask}),
                "mask",
            );
        }
    }

    #[test]
    fn which_argument_is_reported_when_several_are_wrong() {
        // Unknown arguments first, then the table order (session and timeout_ms lead).
        assert_argument_error("click", json!({"x": "a", "y": "b", "q": 1}), "q");
        assert_argument_error("click", json!({"x": "a", "y": "b"}), "x");
        assert_argument_error("click", json!({"timeout_ms": "a", "x": "a"}), "timeout_ms");
        assert_argument_error("click", json!({"y": 2, "session": 1}), "session");
    }

    #[test]
    fn values_the_cli_validates_pass_through_unchanged() {
        // §5.6: ranges and enum values are the CLI's business, not the server's.
        let a = argv(
            "click",
            json!({"x": 1, "y": 2, "button": "left-ish", "count": 0}),
        );
        assert_eq!(
            a,
            ["click", "--button=left-ish", "--count=0", "--", "1", "2"]
        );
        assert!(
            Cli::try_parse_from(std::iter::once("scryport".to_string()).chain(a)).is_err(),
            "clap rejects it with a usage error of its own"
        );
        assert_eq!(
            argv("launch", json!({"command": [], "width": 0})),
            ["launch", "--width=0"]
        );
        assert_eq!(
            argv(
                "compare",
                json!({"expected": "a", "actual": "b", "threshold": 256})
            ),
            ["compare", "--threshold=256", "--", "a", "b"]
        );
    }

    // ---- result mapping ----------------------------------------------------------------------

    const OK_LINE: &str = r#"{"ok":true,"state":"running"}"#;
    const ERR_LINE: &str =
        r#"{"ok":false,"error":{"code":"session_not_found","message":"no such session"}}"#;

    fn internal(exit_code: Value, signal: Value) -> Value {
        json!({
            "ok": false,
            "error": {
                "code": "internal",
                "message": "scryport ended without a result",
                "details": {"exit_code": exit_code, "signal": signal},
            },
        })
    }

    #[test]
    fn an_ok_line_is_a_result() {
        let out = parse_output(format!("{OK_LINE}\n").as_bytes(), Some(0), None);
        assert!(out.ok);
        assert_eq!(out.text, OK_LINE);
        assert_eq!(out.json, json!({"ok": true, "state": "running"}));
        let result = call_result(&out, None);
        assert_eq!(
            result,
            json!({
                "content": [{"type": "text", "text": OK_LINE}],
                "structuredContent": {"ok": true, "state": "running"},
                "isError": false,
            })
        );
    }

    #[test]
    fn the_text_is_the_line_as_the_cli_wrote_it() {
        // Not re-serialized: spacing and key order are the CLI's.
        let line = r#"{ "z":1, "ok" : true ,"a":[1, 2]}"#;
        let out = parse_output(format!("{line}\n").as_bytes(), Some(0), None);
        assert_eq!(out.text, line);
        assert_eq!(out.json["a"], json!([1, 2]));
    }

    #[test]
    fn an_error_line_is_an_error_result() {
        let out = parse_output(format!("{ERR_LINE}\n").as_bytes(), Some(3), None);
        assert!(!out.ok);
        let result = call_result(&out, None);
        assert_eq!(result["isError"], true);
        assert_eq!(
            result["content"],
            json!([{"type": "text", "text": ERR_LINE}])
        );
        assert_eq!(
            result["structuredContent"]["error"]["code"],
            "session_not_found"
        );
        // The exit code is not part of the result (P4-D8).
        assert!(!result.to_string().contains("exit_code"));
    }

    #[test]
    fn anything_else_is_the_synthesized_internal_error() {
        let ok_with_text = |bytes: &[u8]| parse_output(bytes, Some(0), None);
        let cases: Vec<Vec<u8>> = vec![
            // two lines
            format!("{OK_LINE}\n{OK_LINE}\n").into_bytes(),
            format!("{OK_LINE}\n\n").into_bytes(),
            // no newline at the end
            OK_LINE.as_bytes().to_vec(),
            // not JSON
            b"hello\n".to_vec(),
            b"{\"ok\":tru\n".to_vec(),
            // JSON, but not an object with a boolean ok
            b"[true]\n".to_vec(),
            b"true\n".to_vec(),
            b"{}\n".to_vec(),
            b"{\"ok\":\"true\"}\n".to_vec(),
            b"{\"ok\":1}\n".to_vec(),
            b"{\"ok\":null}\n".to_vec(),
            b"{\"fine\":true}\n".to_vec(),
            // not UTF-8
            b"{\"ok\":true,\"x\":\"\xff\"}\n".to_vec(),
            // empty, or only a newline
            Vec::new(),
            b"\n".to_vec(),
        ];
        for bytes in cases {
            let out = ok_with_text(&bytes);
            let expected = internal(json!(0), json!(null));
            assert!(!out.ok, "{bytes:?}");
            assert_eq!(out.json, expected, "{bytes:?}");
            assert_eq!(out.text, expected.to_string(), "{bytes:?}");
            let result = call_result(&out, None);
            assert_eq!(result["isError"], true);
            assert_eq!(result["structuredContent"], expected);
            assert_eq!(result["content"][0]["text"], out.text);
        }
    }

    #[test]
    fn the_synthesized_error_records_how_the_child_ended() {
        let killed = parse_output(b"", None, Some(9));
        assert_eq!(killed.json, internal(json!(null), json!(9)));
        assert_eq!(
            killed.text,
            r#"{"ok":false,"error":{"code":"internal","message":"scryport ended without a result","details":{"exit_code":null,"signal":9}}}"#
        );
        assert_eq!(
            parse_output(b"oops\n", Some(101), None).json,
            internal(json!(101), json!(null))
        );
        // A signal that ended the child is recorded even if it had printed a partial line.
        assert_eq!(
            parse_output(b"{\"ok\":tr", None, Some(15)).json,
            internal(json!(null), json!(15))
        );
    }

    #[test]
    fn an_argument_error_has_the_usage_shape() {
        let e = argument_error("click", json!({"x": 1}));
        let out = usage_output(&e);
        assert!(!out.ok);
        let expected = json!({
            "ok": false,
            "error": {
                "code": "usage",
                "message": "missing required argument 'y'",
                "details": {"argument": "y"},
            },
        });
        assert_eq!(out.json, expected);
        assert_eq!(out.text, expected.to_string());
        let result = call_result(&out, Some(Ok(vec![1])));
        assert_eq!(result["isError"], true);
        assert_eq!(result["structuredContent"], expected);
        // Nothing is attached to an error.
        assert_eq!(result["content"].as_array().unwrap().len(), 1);
        // The CLI's own usage errors parse like any other error line.
        let line = CliError::usage("bad").to_json().to_string() + "\n";
        assert_eq!(
            parse_output(line.as_bytes(), Some(2), None).json["error"]["code"],
            "usage"
        );
    }

    #[test]
    fn a_screenshot_is_attached_as_an_image() {
        let line = r#"{"ok":true,"path":"/tmp/x.png","width":1,"height":1}"#;
        let out = parse_output(format!("{line}\n").as_bytes(), Some(0), None);
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let result = call_result(&out, Some(Ok(png.to_vec())));
        assert_eq!(result["isError"], false);
        assert_eq!(
            result["content"],
            json!([
                {"type": "text", "text": line},
                {"type": "image", "data": "iVBORw0KGgo=", "mimeType": "image/png"},
            ])
        );
        assert_eq!(result["structuredContent"]["path"], "/tmp/x.png");
    }

    #[test]
    fn an_image_that_cannot_be_attached_is_explained() {
        let out = parse_output(format!("{OK_LINE}\n").as_bytes(), Some(0), None);
        let result = call_result(&out, Some(Err("file is too big".to_string())));
        assert_eq!(result["isError"], false);
        assert_eq!(
            result["content"],
            json!([
                {"type": "text", "text": OK_LINE},
                {"type": "text", "text": "image not attached: file is too big"},
            ])
        );
    }

    #[test]
    fn read_image_reads_checks_the_size_and_explains() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        std::fs::write(&path, b"png bytes").unwrap();
        assert_eq!(read_image(&path).unwrap(), b"png bytes");

        let exact = dir.path().join("exact.png");
        let f = std::fs::File::create(&exact).unwrap();
        f.set_len(MAX_IMAGE_BYTES).unwrap();
        assert_eq!(read_image(&exact).unwrap().len() as u64, MAX_IMAGE_BYTES);

        let big = dir.path().join("big.png");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_IMAGE_BYTES + 1).unwrap();
        let reason = read_image(&big).unwrap_err();
        assert!(reason.contains("16777217 bytes"), "{reason}");
        assert!(reason.contains("limit"), "{reason}");
        assert!(reason.contains("big.png"), "{reason}");

        let missing = read_image(&dir.path().join("missing.png")).unwrap_err();
        assert!(missing.starts_with("cannot read "), "{missing}");
        assert!(missing.contains("missing.png"), "{missing}");

        // A directory has a size but cannot be read.
        let reason = read_image(dir.path()).unwrap_err();
        assert!(reason.starts_with("cannot read "), "{reason}");
    }

    #[test]
    fn attach_image_follows_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.png");
        std::fs::write(&path, b"abc").unwrap();
        let line = json!({"ok": true, "path": path}).to_string() + "\n";
        let out = parse_output(line.as_bytes(), Some(0), None);
        assert_eq!(image_path(&out), Some(path));
        assert_eq!(attach_image(&out), Some(Ok(b"abc".to_vec())));

        // No path in a successful result, an unreadable file, and a failed call.
        let out = parse_output(format!("{OK_LINE}\n").as_bytes(), Some(0), None);
        assert_eq!(image_path(&out), None);
        assert!(matches!(attach_image(&out), Some(Err(r)) if r.contains("no path")));
        let line = json!({"ok": true, "path": dir.path().join("gone.png")}).to_string() + "\n";
        let out = parse_output(line.as_bytes(), Some(0), None);
        assert!(matches!(attach_image(&out), Some(Err(r)) if r.contains("gone.png")));
        let out = parse_output(format!("{ERR_LINE}\n").as_bytes(), Some(3), None);
        assert_eq!(attach_image(&out), None);
        let line = json!({"ok": false, "path": "/x"}).to_string() + "\n";
        let out = parse_output(line.as_bytes(), Some(1), None);
        assert_eq!((image_path(&out), attach_image(&out)), (None, None));
    }
}
