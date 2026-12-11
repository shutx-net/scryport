//! Scenario files: loading and validation (doc/phase3.md §6.2-§6.3).
//!
//! Every mistake is a `usage` error whose `details` are `{file, pointer}`: the scenario file and
//! the RFC 6901 location of the offending value inside it. Nothing is launched before all the
//! scenarios of a run have been validated.
use super::args::{Cli, Command, InspectCommand, WaitCommand};
use super::error::CliError;
use super::inspect::check_pointer;
use crate::session::validate_name;
use crate::visual::diff::{DEFAULT_MAX_DIFF_PIXELS, DEFAULT_THRESHOLD, mask_from_json};
use crate::x11::capture::Rect;
use clap::Parser;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The longest `sleep_ms` (doc/phase3.md §6.3).
pub const MAX_SLEEP_MS: u64 = 60_000;

/// Default `stable_ms` of `expect_screenshot`: how long the screen must stay unchanged before it
/// is captured. Fixed by M0 (doc/phase3.md §6.5, P3-S4): one stable-wait-to-compare cycle at
/// 1280x800 took at most about 780 ms on the slowest runner.
pub const DEFAULT_STABLE_MS: u64 = 300;

/// Default `timeout_ms` of `expect_screenshot`: how long the wait, capture and compare may be
/// retried (doc/phase3.md §6.5, P3-S4).
pub const DEFAULT_SCREENSHOT_TIMEOUT_MS: u64 = 5000;

/// A validated scenario.
#[derive(Debug, Clone, PartialEq)]
pub struct Scenario {
    pub name: String,
    /// Absolute path of the scenario file.
    pub file: PathBuf,
    /// The `launch` arguments exactly as written (without `launch` itself).
    pub launch: Vec<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// A CLI command (`argv` without the program name) and the `expect` pointers to check, in
    /// file order.
    Run {
        argv: Vec<String>,
        expect: Vec<(String, Value)>,
    },
    Sleep {
        ms: u64,
    },
    /// Compare the whole screen with a baseline (doc/phase3.md §6.5).
    ExpectScreenshot {
        /// The baseline path as written in the scenario.
        baseline: PathBuf,
        masks: Vec<Rect>,
        threshold: u8,
        max_diff_pixels: u64,
        stable_ms: u64,
        timeout_ms: u64,
    },
}

impl Action {
    /// The `failure.action` name of this step (doc/phase3.md §7.3).
    pub fn name(&self) -> &'static str {
        match self {
            Action::Run { .. } => "run",
            Action::Sleep { .. } => "sleep_ms",
            Action::ExpectScreenshot { .. } => "expect_screenshot",
        }
    }
}

const TOP_KEYS: [&str; 5] = ["scenario", "name", "description", "launch", "steps"];
const STEP_KEYS: [&str; 10] = [
    "run",
    "expect",
    "sleep_ms",
    "expect_screenshot",
    "mask",
    "threshold",
    "max_diff_pixels",
    "stable_ms",
    "timeout_ms",
    "note",
];
/// The keys of a mask rectangle.
const MASK_KEYS: [&str; 4] = ["x", "y", "width", "height"];
/// The keys that go only with `expect_screenshot`.
const SCREENSHOT_KEYS: [&str; 5] = [
    "mask",
    "threshold",
    "max_diff_pixels",
    "stable_ms",
    "timeout_ms",
];

/// Names that would collide with the top-level entries of the artifacts directory: the report and
/// the marker file (doc/phase3.md §6.7). The name of a scenario is the name of its directory there.
const RESERVED_NAMES: [&str; 2] = ["report.json", super::runner::MARKER];

/// RFC 6901 escaping of one reference token.
fn esc(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn invalid(file: &Path, pointer: &str, msg: impl std::fmt::Display) -> CliError {
    let at = if pointer.is_empty() {
        String::new()
    } else {
        format!(" (at {pointer})")
    };
    CliError::usage(format!("scenario {}: {msg}{at}", file.display()))
        .details(json!({"file": file, "pointer": pointer}))
}

/// Parse `args` as a scryport command line; a clap error becomes its one-line message.
fn parse_cli(args: &[String]) -> Result<Cli, String> {
    Cli::try_parse_from(std::iter::once("scryport").chain(args.iter().map(String::as_str))).map_err(
        |e| match super::clap_error_result(&e) {
            Err(ce) => ce.message,
            Ok(_) => "a command is required".to_string(),
        },
    )
}

fn check_launch(args: &[String]) -> Result<(), String> {
    let mut argv = vec!["launch".to_string()];
    argv.extend(args.iter().cloned());
    let cli = parse_cli(&argv)?;
    if cli.session.is_some() {
        return Err("--session cannot be used in a scenario".into());
    }
    if cli.verbose {
        return Err("--verbose cannot be used in a scenario".into());
    }
    match cli.command {
        Command::Launch { replace: true, .. } => {
            Err("--replace cannot be used in a scenario".into())
        }
        Command::Launch { .. } => Ok(()),
        _ => Err("'launch' must hold the arguments of the launch command".into()),
    }
}

fn disallowed_name(c: &Command) -> Option<&'static str> {
    match c {
        Command::Launch { .. } => Some("launch"),
        Command::Stop { .. } => Some("stop"),
        Command::Sessions => Some("sessions"),
        Command::Compare { .. } => Some("compare"),
        Command::Test { .. } => Some("test"),
        Command::Version => Some("version"),
        Command::Mcp => Some("mcp"),
        Command::Supervisor { .. } => Some("__supervisor"),
        _ => None,
    }
}

fn check_run(argv: &[String]) -> Result<(), String> {
    let cli = parse_cli(argv)?;
    if cli.session.is_some() {
        return Err("--session cannot be used in a step".into());
    }
    if cli.verbose {
        return Err("--verbose cannot be used in a step".into());
    }
    if let Some(name) = disallowed_name(&cli.command) {
        return Err(format!("'{name}' cannot be used in a step"));
    }
    match &cli.command {
        Command::Wait {
            what: WaitCommand::Window { title: Some(t) },
        } => {
            regex::Regex::new(t).map_err(|e| format!("invalid --title regex: {e}"))?;
        }
        Command::Wait {
            what: WaitCommand::Log {
                match_: Some(m), ..
            },
        } => {
            regex::Regex::new(m).map_err(|e| format!("invalid --match regex: {e}"))?;
        }
        _ => {}
    }
    // What would otherwise fail at run time, after the session was started (doc/phase4.md §7.2).
    // Only syntax and the key name tables are checked: the X keymap is not consulted.
    match &cli.command {
        Command::Type { text } => {
            crate::x11::keymap::validate_text(text).map_err(|e| e.message)?;
        }
        Command::Key { combo, .. } => {
            crate::x11::keymap::parse_combo(combo).map_err(|e| e.message)?;
        }
        Command::Inspect {
            what: InspectCommand::State {
                pointer: Some(p), ..
            },
        } => check_pointer(p).map_err(|e| e.message)?,
        _ => {}
    }
    Ok(())
}

/// `v` as an array of strings; the error is `(pointer, message)`.
fn string_array(v: &Value, pointer: &str) -> Result<Vec<String>, (String, String)> {
    let arr = v.as_array().ok_or_else(|| {
        (
            pointer.to_string(),
            "must be an array of strings".to_string(),
        )
    })?;
    arr.iter()
        .enumerate()
        .map(|(i, s)| {
            s.as_str()
                .map(str::to_string)
                .ok_or_else(|| (format!("{pointer}/{i}"), "must be a string".to_string()))
        })
        .collect()
}

fn parse_step(file: &Path, i: usize, v: &Value) -> Result<Step, CliError> {
    let ptr = format!("/steps/{i}");
    let bad = |pointer: &str, msg: &str| invalid(file, pointer, msg);
    let obj = v
        .as_object()
        .ok_or_else(|| bad(&ptr, "a step must be a JSON object"))?;
    if let Some(k) = obj.keys().find(|k| !STEP_KEYS.contains(&k.as_str())) {
        return Err(bad(
            &format!("{ptr}/{}", esc(k)),
            &format!("unknown field '{k}'"),
        ));
    }
    if obj.get("note").is_some_and(|n| !n.is_string()) {
        return Err(bad(&format!("{ptr}/note"), "'note' must be a string"));
    }
    let present: Vec<&str> = ["run", "sleep_ms", "expect_screenshot"]
        .into_iter()
        .filter(|k| obj.contains_key(*k))
        .collect();
    match present.as_slice() {
        [] => Err(bad(
            &ptr,
            "a step needs 'run', 'expect_screenshot' or 'sleep_ms'",
        )),
        [_, _, ..] => Err(bad(
            &ptr,
            "a step has exactly one of 'run', 'expect_screenshot' and 'sleep_ms'",
        )),
        ["sleep_ms"] => {
            if let Some(k) = ["expect"]
                .into_iter()
                .chain(SCREENSHOT_KEYS)
                .find(|k| obj.contains_key(*k))
            {
                let msg = if k == "expect" {
                    "'expect' goes with 'run'".to_string()
                } else {
                    format!("'{k}' goes with 'expect_screenshot'")
                };
                return Err(bad(&format!("{ptr}/{k}"), &msg));
            }
            let ms = obj["sleep_ms"]
                .as_u64()
                .filter(|ms| *ms <= MAX_SLEEP_MS)
                .ok_or_else(|| {
                    bad(
                        &format!("{ptr}/sleep_ms"),
                        &format!("'sleep_ms' must be an integer from 0 to {MAX_SLEEP_MS}"),
                    )
                })?;
            Ok(Step {
                action: Action::Sleep { ms },
            })
        }
        ["expect_screenshot"] => {
            if obj.contains_key("expect") {
                return Err(bad(&format!("{ptr}/expect"), "'expect' goes with 'run'"));
            }
            parse_expect_screenshot(file, &ptr, obj)
        }
        _ => {
            if let Some(k) = SCREENSHOT_KEYS.into_iter().find(|k| obj.contains_key(*k)) {
                return Err(bad(
                    &format!("{ptr}/{k}"),
                    &format!("'{k}' goes with 'expect_screenshot'"),
                ));
            }
            let run_ptr = format!("{ptr}/run");
            let argv = string_array(&obj["run"], &run_ptr).map_err(|(p, m)| bad(&p, &m))?;
            check_run(&argv).map_err(|m| bad(&run_ptr, &m))?;
            let expect = match obj.get("expect") {
                None => Vec::new(),
                Some(e) => parse_expect(file, &format!("{ptr}/expect"), e)?,
            };
            Ok(Step {
                action: Action::Run { argv, expect },
            })
        }
    }
}

/// An optional integer key of `obj` within `min..=max`, or `default`.
fn int_key(
    file: &Path,
    ptr: &str,
    obj: &Map<String, Value>,
    key: &str,
    range: (u64, u64),
    default: u64,
) -> Result<u64, CliError> {
    let Some(v) = obj.get(key) else {
        return Ok(default);
    };
    v.as_u64()
        .filter(|n| (range.0..=range.1).contains(n))
        .ok_or_else(|| {
            let max = if range.1 == u64::MAX {
                String::new()
            } else {
                format!(" up to {}", range.1)
            };
            invalid(
                file,
                &format!("{ptr}/{key}"),
                format!("'{key}' must be an integer from {}{max}", range.0),
            )
        })
}

fn parse_expect_screenshot(
    file: &Path,
    ptr: &str,
    obj: &Map<String, Value>,
) -> Result<Step, CliError> {
    let baseline = obj["expect_screenshot"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            invalid(
                file,
                &format!("{ptr}/expect_screenshot"),
                "'expect_screenshot' must be a non-empty string (the baseline path)",
            )
        })?;
    let masks = match obj.get("mask") {
        None => Vec::new(),
        Some(m) => {
            let mptr = format!("{ptr}/mask");
            let arr = m
                .as_array()
                .ok_or_else(|| invalid(file, &mptr, "'mask' must be an array of rectangles"))?;
            arr.iter()
                .enumerate()
                .map(|(i, r)| {
                    // `mask_from_json` is shared with the supervisor, which stays lenient; the
                    // strictness about misspelt keys (doc/phase3.md §6.3) belongs to the scenario.
                    if let Some(k) = r
                        .as_object()
                        .and_then(|o| o.keys().find(|k| !MASK_KEYS.contains(&k.as_str())))
                    {
                        return Err(invalid(
                            file,
                            &format!("{mptr}/{i}/{}", esc(k)),
                            format!("unknown field '{k}' in a mask"),
                        ));
                    }
                    mask_from_json(r).map_err(|msg| invalid(file, &format!("{mptr}/{i}"), msg))
                })
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    let threshold = int_key(
        file,
        ptr,
        obj,
        "threshold",
        (0, 255),
        u64::from(DEFAULT_THRESHOLD),
    )?;
    let max_diff_pixels = int_key(
        file,
        ptr,
        obj,
        "max_diff_pixels",
        (0, u64::MAX),
        DEFAULT_MAX_DIFF_PIXELS,
    )?;
    let stable_ms = int_key(
        file,
        ptr,
        obj,
        "stable_ms",
        (1, u64::MAX),
        DEFAULT_STABLE_MS,
    )?;
    let timeout_ms = int_key(
        file,
        ptr,
        obj,
        "timeout_ms",
        (1, u64::MAX),
        DEFAULT_SCREENSHOT_TIMEOUT_MS,
    )?;
    if timeout_ms <= stable_ms {
        return Err(invalid(
            file,
            &format!("{ptr}/timeout_ms"),
            format!(
                "'timeout_ms' ({timeout_ms}) must be greater than 'stable_ms' ({stable_ms}): the screen has to stay unchanged for 'stable_ms' within 'timeout_ms'"
            ),
        ));
    }
    Ok(Step {
        action: Action::ExpectScreenshot {
            baseline: PathBuf::from(baseline),
            masks,
            // the range check above keeps this within u8
            threshold: u8::try_from(threshold).unwrap_or(u8::MAX),
            max_diff_pixels,
            stable_ms,
            timeout_ms,
        },
    })
}

fn parse_expect(file: &Path, ptr: &str, v: &Value) -> Result<Vec<(String, Value)>, CliError> {
    let obj = v
        .as_object()
        .ok_or_else(|| invalid(file, ptr, "'expect' must be an object of JSON Pointers"))?;
    obj.iter()
        .map(|(k, want)| {
            check_pointer(k).map_err(|_| {
                invalid(
                    file,
                    &format!("{ptr}/{}", esc(k)),
                    format!("'{k}' is not a JSON Pointer: it must be empty or start with '/'"),
                )
            })?;
            Ok((k.clone(), want.clone()))
        })
        .collect()
}

fn from_value(file: PathBuf, v: &Value) -> Result<Scenario, CliError> {
    let bad = |pointer: &str, msg: &str| invalid(&file, pointer, msg);
    let obj: &Map<String, Value> = v
        .as_object()
        .ok_or_else(|| bad("", "a scenario must be a JSON object"))?;
    if let Some(k) = obj.keys().find(|k| !TOP_KEYS.contains(&k.as_str())) {
        return Err(bad(
            &format!("/{}", esc(k)),
            &format!("unknown field '{k}'"),
        ));
    }
    match obj.get("scenario") {
        Some(s) if s.as_u64() == Some(1) => {}
        Some(_) => return Err(bad("/scenario", "'scenario' must be the integer 1")),
        None => return Err(bad("", "missing field 'scenario' (the format version, 1)")),
    }
    let name = match obj.get("name") {
        Some(n) => {
            let n = n
                .as_str()
                .ok_or_else(|| bad("/name", "'name' must be a string"))?;
            validate_name(n).map_err(|_| {
                bad(
                    "/name",
                    "'name' must be 1-64 characters from [A-Za-z0-9_.-], starting with a letter or digit",
                )
            })?;
            n.to_string()
        }
        None => {
            let stem = file
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            validate_name(&stem).map_err(|_| {
                bad(
                    "",
                    &format!(
                        "the file name '{stem}' is not a valid scenario name; add a \"name\" field"
                    ),
                )
            })?;
            stem
        }
    };
    if RESERVED_NAMES.contains(&name.as_str()) {
        return Err(bad(
            "/name",
            &format!(
                "the name '{name}' is reserved: it is a file of the artifacts directory; choose another name"
            ),
        ));
    }
    if obj.get("description").is_some_and(|d| !d.is_string()) {
        return Err(bad("/description", "'description' must be a string"));
    }
    let launch = obj
        .get("launch")
        .ok_or_else(|| bad("", "missing field 'launch'"))?;
    let launch = string_array(launch, "/launch").map_err(|(p, m)| bad(&p, &m))?;
    check_launch(&launch).map_err(|m| bad("/launch", &m))?;
    let steps = obj
        .get("steps")
        .ok_or_else(|| bad("", "missing field 'steps'"))?
        .as_array()
        .ok_or_else(|| bad("/steps", "'steps' must be an array"))?;
    let steps = steps
        .iter()
        .enumerate()
        .map(|(i, s)| parse_step(&file, i, s))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Scenario {
        name,
        file,
        launch,
        steps,
    })
}

/// Read and validate one scenario file.
pub fn load(path: &Path) -> Result<Scenario, CliError> {
    let file = super::absolute(path)?;
    let text = std::fs::read_to_string(&file)
        .map_err(|e| invalid(&file, "", format!("cannot read the file: {e}")))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| invalid(&file, "", format!("not valid JSON: {e}")))?;
    from_value(file, &v)
}

/// The scenario files named by `paths`: files as given, a directory as its direct `*.json`
/// children in name order.
pub fn expand(paths: &[PathBuf]) -> Result<Vec<PathBuf>, CliError> {
    let mut out = Vec::new();
    for p in paths {
        let abs = super::absolute(p)?;
        if abs.is_dir() {
            let rd = std::fs::read_dir(&abs)
                .map_err(|e| invalid(&abs, "", format!("cannot read the directory: {e}")))?;
            let mut files: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|f| f.extension().is_some_and(|x| x == "json") && f.is_file())
                .collect();
            files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
            if files.is_empty() {
                return Err(invalid(&abs, "", "the directory has no *.json files"));
            }
            out.extend(files);
        } else if abs.is_file() {
            out.push(abs);
        } else {
            return Err(invalid(&abs, "", "no such file or directory"));
        }
    }
    Ok(out)
}

/// Load every scenario of `paths` (files or directories). The names must be unique: they name
/// the artifact directories.
pub fn load_all(paths: &[PathBuf]) -> Result<Vec<Scenario>, CliError> {
    let mut out: Vec<Scenario> = Vec::new();
    let mut seen: HashMap<String, PathBuf> = HashMap::new();
    for f in expand(paths)? {
        let sc = load(&f)?;
        if let Some(first) = seen.get(&sc.name) {
            return Err(invalid(
                &sc.file,
                "/name",
                format!(
                    "the name '{}' is already used by {}",
                    sc.name,
                    first.display()
                ),
            ));
        }
        seen.insert(sc.name.clone(), sc.file.clone());
        out.push(sc);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::error::ErrorCode;

    fn file() -> PathBuf {
        PathBuf::from("/w/my-scenario.json")
    }

    fn parse(v: Value) -> Result<Scenario, CliError> {
        from_value(file(), &v)
    }

    fn ok_base() -> Value {
        json!({"scenario": 1, "launch": ["--", "app"], "steps": []})
    }

    /// The `details.pointer` of the usage error for `v`.
    fn pointer_of(v: Value) -> String {
        let e = parse(v).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        let d = e.details.unwrap();
        assert_eq!(d["file"], "/w/my-scenario.json");
        d["pointer"].as_str().unwrap().to_string()
    }

    fn with_steps(steps: Value) -> Value {
        json!({"scenario": 1, "launch": ["--", "app"], "steps": steps})
    }

    #[test]
    fn a_full_scenario_parses() {
        let sc = parse(json!({
            "scenario": 1,
            "name": "echo.click_1",
            "description": "d",
            "launch": ["--width", "800", "--env", "A=b", "--", "app", "--x"],
            "steps": [
                {"run": ["windows"], "expect": {"/windows/0/width": 640, "": {}}, "note": "n"},
                {"sleep_ms": 60000},
                {"run": ["click", "1", "2", "--timeout", "100"]},
                {"run": ["inspect", "state", "--pointer", "/a"]},
                {"run": ["wait", "stable", "--mask", "0,0,1,1"]}
            ]
        }))
        .unwrap();
        assert_eq!(sc.name, "echo.click_1");
        assert_eq!(sc.file, file());
        assert_eq!(sc.launch.len(), 7);
        assert_eq!(sc.steps.len(), 5);
        match &sc.steps[0].action {
            Action::Run { argv, expect } => {
                assert_eq!(argv, &["windows"]);
                assert_eq!(expect.len(), 2);
                assert_eq!(expect[0], ("/windows/0/width".to_string(), json!(640)));
                assert_eq!(expect[1].0, "");
            }
            a => panic!("{a:?}"),
        }
        assert_eq!(sc.steps[1].action, Action::Sleep { ms: 60000 });
        assert_eq!(sc.steps[1].action.name(), "sleep_ms");
        assert_eq!(sc.steps[0].action.name(), "run");
    }

    #[test]
    fn the_name_defaults_to_the_file_stem() {
        assert_eq!(parse(ok_base()).unwrap().name, "my-scenario");
        let e = from_value(PathBuf::from("/w/bad name.json"), &ok_base()).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert_eq!(e.details.unwrap()["pointer"], "");
        let e = from_value(PathBuf::from("/w/.hidden.json"), &ok_base());
        assert!(e.is_err());
    }

    #[test]
    fn top_level_rules() {
        assert_eq!(pointer_of(json!([])), "");
        assert_eq!(
            pointer_of(json!({"scenario": 1, "launch": [], "steps": [], "thresold": 1})),
            "/thresold"
        );
        assert_eq!(pointer_of(json!({"a/b": 1})), "/a~1b");
        assert_eq!(pointer_of(json!({"launch": ["--", "a"], "steps": []})), "");
        assert_eq!(
            pointer_of(json!({"scenario": 2, "launch": ["--", "a"], "steps": []})),
            "/scenario"
        );
        assert_eq!(
            pointer_of(json!({"scenario": "1", "launch": ["--", "a"], "steps": []})),
            "/scenario"
        );
        assert_eq!(
            pointer_of(json!({"scenario": 1.5, "launch": ["--", "a"], "steps": []})),
            "/scenario"
        );
        assert_eq!(pointer_of(json!({"scenario": 1, "steps": []})), "");
        assert_eq!(
            pointer_of(json!({"scenario": 1, "launch": ["--", "a"]})),
            ""
        );
        assert_eq!(
            pointer_of(json!({"scenario": 1, "launch": ["--", "a"], "steps": {}})),
            "/steps"
        );
        let mut v = ok_base();
        v["name"] = json!("a/b");
        assert_eq!(pointer_of(v), "/name");
        let mut v = ok_base();
        v["name"] = json!(3);
        assert_eq!(pointer_of(v), "/name");
        let mut v = ok_base();
        v["description"] = json!(3);
        assert_eq!(pointer_of(v), "/description");
    }

    #[test]
    fn launch_rules() {
        let mk = |l: Value| json!({"scenario": 1, "launch": l, "steps": []});
        assert_eq!(pointer_of(mk(json!("x"))), "/launch");
        assert_eq!(pointer_of(mk(json!(["--", 3]))), "/launch/1");
        // no application command
        assert_eq!(pointer_of(mk(json!(["--width", "10"]))), "/launch");
        assert_eq!(pointer_of(mk(json!([]))), "/launch");
        // flags that a scenario must not set
        assert_eq!(pointer_of(mk(json!(["--replace", "--", "a"]))), "/launch");
        assert_eq!(
            pointer_of(mk(json!(["--session", "s", "--", "a"]))),
            "/launch"
        );
        assert_eq!(pointer_of(mk(json!(["--verbose", "--", "a"]))), "/launch");
        // a bad option value
        assert_eq!(
            pointer_of(mk(json!(["--width", "0", "--", "a"]))),
            "/launch"
        );
        assert_eq!(pointer_of(mk(json!(["--help"]))), "/launch");
        // --timeout is allowed
        assert!(parse(mk(json!(["--timeout", "500", "--", "a"]))).is_ok());
    }

    #[test]
    fn step_rules_and_pointers() {
        assert_eq!(pointer_of(with_steps(json!([3]))), "/steps/0");
        assert_eq!(
            pointer_of(with_steps(
                json!([{"sleep_ms": 1}, {"run": ["status"], "thresold": 1}])
            )),
            "/steps/1/thresold"
        );
        assert_eq!(pointer_of(with_steps(json!([{}]))), "/steps/0");
        assert_eq!(pointer_of(with_steps(json!([{"note": "n"}]))), "/steps/0");
        assert_eq!(
            pointer_of(with_steps(json!([{"run": ["status"], "sleep_ms": 1}]))),
            "/steps/0"
        );
        assert_eq!(
            pointer_of(with_steps(json!([{"run": ["status"], "note": 1}]))),
            "/steps/0/note"
        );
        assert_eq!(
            pointer_of(with_steps(json!([{"sleep_ms": 1, "expect": {}}]))),
            "/steps/0/expect"
        );
        // exactly one action
        assert_eq!(
            pointer_of(with_steps(
                json!([{"expect_screenshot": "a.png", "run": ["status"]}])
            )),
            "/steps/0"
        );
        assert_eq!(
            pointer_of(with_steps(
                json!([{"expect_screenshot": "a.png", "sleep_ms": 1}])
            )),
            "/steps/0"
        );
        // companion keys go with their own action
        assert_eq!(
            pointer_of(with_steps(json!([{"run": ["status"], "mask": []}]))),
            "/steps/0/mask"
        );
        assert_eq!(
            pointer_of(with_steps(json!([{"sleep_ms": 1, "timeout_ms": 5}]))),
            "/steps/0/timeout_ms"
        );
        assert_eq!(
            pointer_of(with_steps(
                json!([{"expect_screenshot": "a.png", "expect": {}}])
            )),
            "/steps/0/expect"
        );
    }

    fn shot(extra: Value) -> Value {
        let mut step = json!({"expect_screenshot": "a/b.png"});
        step.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        with_steps(json!([{"sleep_ms": 0}, step]))
    }

    #[test]
    fn expect_screenshot_defaults_and_values() {
        let sc = parse(shot(json!({}))).unwrap();
        assert_eq!(
            sc.steps[1].action,
            Action::ExpectScreenshot {
                baseline: PathBuf::from("a/b.png"),
                masks: vec![],
                threshold: 0,
                max_diff_pixels: 0,
                stable_ms: 300,
                timeout_ms: 5000,
            }
        );
        assert_eq!(sc.steps[1].action.name(), "expect_screenshot");
        let sc = parse(shot(json!({
            "mask": [{"x": 0, "y": 1, "width": 2, "height": 3}],
            "threshold": 255, "max_diff_pixels": 162, "stable_ms": 1, "timeout_ms": 9, "note": "n"
        })))
        .unwrap();
        assert_eq!(
            sc.steps[1].action,
            Action::ExpectScreenshot {
                baseline: PathBuf::from("a/b.png"),
                masks: vec![Rect {
                    x: 0,
                    y: 1,
                    width: 2,
                    height: 3
                }],
                threshold: 255,
                max_diff_pixels: 162,
                stable_ms: 1,
                timeout_ms: 9,
            }
        );
        let abs = with_steps(json!([{"expect_screenshot": "/abs/x.png"}]));
        assert!(parse(abs).is_ok());
    }

    #[test]
    fn expect_screenshot_ranges() {
        for ok in [
            json!({"threshold": 0}),
            json!({"threshold": 255}),
            json!({"max_diff_pixels": 0}),
            json!({"max_diff_pixels": u64::MAX}),
            json!({"stable_ms": 1}),
            json!({"stable_ms": 1, "timeout_ms": 2}),
            json!({"timeout_ms": 301}),
            json!({"stable_ms": 4999}),
            json!({"stable_ms": 6000, "timeout_ms": 6001}),
            json!({"mask": []}),
        ] {
            assert!(parse(shot(ok.clone())).is_ok(), "{ok}");
        }
        let rect = |x: Value, w: Value| json!({"x": x, "y": 0, "width": w, "height": 1});
        for (bad, at) in [
            (json!({"threshold": 256}), "threshold"),
            (json!({"threshold": -1}), "threshold"),
            (json!({"threshold": 1.5}), "threshold"),
            (json!({"max_diff_pixels": -1}), "max_diff_pixels"),
            (json!({"max_diff_pixels": "1"}), "max_diff_pixels"),
            (json!({"stable_ms": 0}), "stable_ms"),
            (json!({"timeout_ms": 0}), "timeout_ms"),
            (json!({"timeout_ms": null}), "timeout_ms"),
            (json!({"mask": {}}), "mask"),
            (json!({"mask": [3]}), "mask/0"),
            (
                json!({"mask": [rect(json!(0), json!(1)), rect(json!(-1), json!(1))]}),
                "mask/1",
            ),
            (json!({"mask": [rect(json!(0), json!(0))]}), "mask/0"),
            (json!({"mask": [rect(json!(0.5), json!(1))]}), "mask/0"),
            (json!({"mask": [{"x": 0, "y": 0, "width": 1}]}), "mask/0"),
            (
                json!({"mask": [{"x": 0, "y": 0, "width": 1, "height": 1, "w": 2}]}),
                "mask/0/w",
            ),
            (
                json!({"mask": [rect(json!(0), json!(1)), {"x": 0, "y": 0, "width": 1, "height": 1, "a/b": 2}]}),
                "mask/1/a~1b",
            ),
            // the screen has to stay unchanged for stable_ms within timeout_ms
            (json!({"stable_ms": 300, "timeout_ms": 300}), "timeout_ms"),
            (json!({"stable_ms": 300, "timeout_ms": 250}), "timeout_ms"),
            (json!({"timeout_ms": 300}), "timeout_ms"),
            // the defaults count: stable_ms 5000 is not below the default timeout_ms 5000
            (json!({"stable_ms": 5000}), "timeout_ms"),
            (json!({"stable_ms": 6000}), "timeout_ms"),
            (json!({"expect_screenshot": ""}), "expect_screenshot"),
            (json!({"expect_screenshot": 3}), "expect_screenshot"),
            (json!({"nope": 1}), "nope"),
        ] {
            assert_eq!(
                pointer_of(shot(bad.clone())),
                format!("/steps/1/{at}"),
                "{bad}"
            );
        }
    }

    #[test]
    fn sleep_ms_range() {
        for ok in [0, 1, 60000] {
            assert!(parse(with_steps(json!([{"sleep_ms": ok}]))).is_ok(), "{ok}");
        }
        for bad in [json!(60001), json!(-1), json!(1.5), json!("1"), json!(null)] {
            assert_eq!(
                pointer_of(with_steps(json!([{"sleep_ms": bad}]))),
                "/steps/0/sleep_ms"
            );
        }
    }

    #[test]
    fn run_commands_and_flags() {
        let step = |argv: Value| with_steps(json!([{"sleep_ms": 0}, {"run": argv}]));
        for ok in [
            json!(["status"]),
            json!(["logs", "--stream", "stdout", "--tail", "3"]),
            json!(["windows"]),
            json!(["resize", "10", "20"]),
            json!(["screenshot", "--output", "a.png"]),
            json!(["move", "1", "2"]),
            json!(["click", "1", "2"]),
            json!(["drag", "1", "2", "3", "4"]),
            json!(["scroll", "up"]),
            json!(["key", "a"]),
            json!(["type", "abc"]),
            json!(["wait", "window", "--title", "x"]),
            json!(["wait", "exit"]),
            json!(["wait", "adapter"]),
            json!(["wait", "frames"]),
            json!(["inspect", "metrics"]),
            json!(["inspect", "tree", "--limit", "3"]),
            json!(["--timeout", "5", "status"]),
        ] {
            assert!(parse(step(ok.clone())).is_ok(), "{ok}");
        }
        for bad in [
            json!(["stop"]),
            json!(["launch", "--", "a"]),
            json!(["sessions"]),
            json!(["compare", "a.png", "b.png"]),
            json!(["test", "x.json"]),
            json!(["version"]),
            json!(["mcp"]),
            json!(["--session", "x", "status"]),
            json!(["status", "--session", "x"]),
            json!(["--verbose", "status"]),
            json!(["bogus"]),
            json!(["click", "1"]),
            json!(["--help"]),
            json!([]),
            json!(["wait", "window", "--title", "("]),
            json!(["wait", "log", "--match", "("]),
        ] {
            assert_eq!(pointer_of(step(bad.clone())), "/steps/1/run", "{bad}");
        }
        assert_eq!(pointer_of(step(json!(["click", 1, 2]))), "/steps/1/run/1");
        assert_eq!(pointer_of(step(json!("status"))), "/steps/1/run");
    }

    #[test]
    fn type_key_and_pointer_are_checked_at_load_time() {
        let step = |argv: Value| with_steps(json!([{"run": argv}]));
        for ok in [
            json!(["type", "hello"]),
            json!(["key", "ctrl+s"]),
            json!(["inspect", "state", "--pointer", "/a"]),
            json!(["inspect", "state", "--pointer", ""]),
            json!(["inspect", "state"]),
        ] {
            assert!(parse(step(ok.clone())).is_ok(), "{ok}");
        }
        for (bad, message) in [
            (
                json!(["type", "a\u{e9}"]),
                "unsupported character U+00E9 at index 1",
            ),
            (json!(["key", "nosuchmod+a"]), "unknown modifier"),
            (json!(["key", "ctrl+nosuchkey"]), "nosuchkey"),
            (
                json!(["inspect", "state", "--pointer", "abc"]),
                "invalid --pointer",
            ),
        ] {
            let e = parse(step(bad.clone())).unwrap_err();
            assert_eq!(e.code, super::super::error::ErrorCode::Usage, "{bad}");
            assert_eq!(e.details.as_ref().unwrap()["pointer"], "/steps/0/run");
            assert!(e.message.contains(message), "{bad}: {}", e.message);
        }
    }

    #[test]
    fn expect_keys_are_pointers() {
        let with = |e: Value| with_steps(json!([{"run": ["status"], "expect": e}]));
        assert!(parse(with(json!({"": 1, "/a": 2, "/a~1b/0": 3}))).is_ok());
        assert_eq!(pointer_of(with(json!({"a/b": 1}))), "/steps/0/expect/a~1b");
        assert_eq!(
            pointer_of(with(json!({"state": 1}))),
            "/steps/0/expect/state"
        );
        assert_eq!(pointer_of(with(json!([1]))), "/steps/0/expect");
    }

    #[test]
    fn expand_and_load_all() {
        let d = tempfile::tempdir().unwrap();
        let w = |n: &str, name: &str| {
            std::fs::write(
                d.path().join(n),
                json!({"scenario": 1, "name": name, "launch": ["--", "a"], "steps": []})
                    .to_string(),
            )
            .unwrap();
        };
        w("b.json", "bb");
        w("a.json", "aa");
        std::fs::write(d.path().join("c.txt"), "x").unwrap();
        std::fs::create_dir(d.path().join("sub.json")).unwrap();
        let names: Vec<String> = load_all(&[d.path().to_path_buf()])
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["aa", "bb"]);
        // a file and a directory keep the order given
        let names: Vec<String> = load_all(&[d.path().join("b.json"), d.path().to_path_buf()])
            .map(|v| v.into_iter().map(|s| s.name).collect())
            .unwrap_or_else(|e| vec![e.message]);
        assert!(names[0].contains("already used"), "{names:?}");
        // missing path, directory without *.json, bad JSON
        let e = load_all(&[d.path().join("nope.json")]).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert_eq!(e.details.unwrap()["pointer"], "");
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            load_all(&[empty.path().to_path_buf()]).unwrap_err().code,
            ErrorCode::Usage
        );
        std::fs::write(d.path().join("bad.json"), "{").unwrap();
        let e = load(&d.path().join("bad.json")).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(e.message.contains("not valid JSON"), "{}", e.message);
    }

    #[test]
    fn names_that_collide_with_the_artifacts_directory_are_rejected() {
        let named = |n: &str| json!({"scenario": 1, "name": n, "launch": ["--", "a"], "steps": []});
        for n in ["report.json", ".scryport-artifacts"] {
            assert_eq!(pointer_of(named(n)), "/name", "{n}");
        }
        assert!(parse(named("report")).is_ok());
        assert!(parse(named("report.json.d")).is_ok());
        // a file named report.json.json gets the name report.json: the same collision
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("report.json.json");
        std::fs::write(&f, ok_base().to_string()).unwrap();
        let e = load(&f).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert_eq!(e.details.unwrap()["pointer"], "/name");
    }

    #[test]
    fn duplicate_names_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        for n in ["x.json", "y.json"] {
            std::fs::write(
                d.path().join(n),
                json!({"scenario": 1, "name": "same", "launch": ["--", "a"], "steps": []})
                    .to_string(),
            )
            .unwrap();
        }
        let e = load_all(&[d.path().to_path_buf()]).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        let det = e.details.unwrap();
        assert!(det["file"].as_str().unwrap().ends_with("y.json"));
        assert_eq!(det["pointer"], "/name");
    }
}
