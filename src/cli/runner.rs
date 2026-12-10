//! `scryport test`: run scenario files in-process (doc/phase3.md §6.4, §6.7, §6.8, §7.3, §7.4).
//!
//! Every scenario gets a session of its own, started with the test defaults ([`TEST_ENV`]) and
//! always stopped again. Steps run through the same command dispatch as the CLI itself; no
//! `scryport` subprocess is spawned.
use super::args::{Cli, Command, InspectCommand};
use super::error::{CliError, ErrorCode};
use super::scenario::{self, Action, Scenario};
use super::{Ctx, default_timeout_ms, dispatch, lifecycle, output};
use crate::session::dir::{SessionPaths, sessions_root};
use crate::session::stale::{self, Liveness};
use clap::Parser;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Environment every session of `test` starts with, placed before the scenario's own `--env`
/// (doc/phase3.md P3-D10). No Mesa variable: raylib rendered identically without one (M0).
pub const TEST_ENV: &[(&str, &str)] = &[("LC_ALL", "C.UTF-8"), ("TZ", "UTC")];

/// The file that marks a directory as one `test` may clear (doc/phase3.md §6.7).
pub const MARKER: &str = ".scryport-artifacts";

/// How long stopping a session may take, even after the run deadline (doc/phase3.md §6.8).
const STOP_TIMEOUT_MS: u64 = 5000;

pub struct Opts<'a> {
    pub scenarios: &'a [PathBuf],
    pub artifacts: &'a Path,
}

/// The deadline of the whole run (`--timeout`). A step's budget is the smaller of its own limit
/// and what is left of the run.
#[derive(Debug, Clone, Copy)]
struct Deadline {
    at: Instant,
    total_ms: u64,
}

impl Deadline {
    fn after_ms(total_ms: u64) -> Self {
        let now = Instant::now();
        let at = now
            .checked_add(Duration::from_millis(total_ms))
            .unwrap_or_else(|| now + Duration::from_secs(100 * 365 * 24 * 3600));
        Deadline { at, total_ms }
    }

    fn remaining_ms(self) -> u64 {
        millis(self.at.saturating_duration_since(Instant::now()))
    }

    /// Less than a millisecond is left: nothing more may start.
    fn exhausted(self) -> bool {
        self.remaining_ms() == 0
    }

    /// The time a step may take when its own limit is `own_ms`.
    fn budget(self, own_ms: u64) -> u64 {
        own_ms.min(self.remaining_ms())
    }

    fn error(self) -> CliError {
        CliError::new(
            ErrorCode::Timeout,
            format!(
                "the --timeout of {} ms for the whole run was reached",
                self.total_ms
            ),
        )
        .hint("raise --timeout, or split the scenarios over several runs")
        .details(json!({"timeout_ms": self.total_ms}))
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Passed,
    Failed,
    Error,
    Skipped,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Passed => "passed",
            Status::Failed => "failed",
            Status::Error => "error",
            Status::Skipped => "skipped",
        }
    }
}

/// Why a scenario did not pass: the step (`None` for launch and stop), its action and the error.
#[derive(Debug)]
struct Failure {
    step: Option<usize>,
    action: &'static str,
    error: CliError,
}

#[derive(Debug)]
struct Outcome {
    name: String,
    file: PathBuf,
    status: Status,
    /// Steps executed, including the one that failed.
    steps: usize,
    elapsed_ms: u64,
    /// Absolute paths of the baselines this scenario wrote.
    updated: Vec<PathBuf>,
    artifacts: PathBuf,
    failure: Option<Failure>,
    /// The run deadline had passed when the steps ended without a pass.
    deadline_hit: bool,
}

impl Outcome {
    fn skipped(sc: &Scenario, artifacts: &Path) -> Outcome {
        Outcome {
            name: sc.name.clone(),
            file: sc.file.clone(),
            status: Status::Skipped,
            steps: 0,
            elapsed_ms: 0,
            updated: Vec::new(),
            artifacts: artifacts.join(&sc.name),
            failure: None,
            deadline_hit: false,
        }
    }

    fn to_json(&self) -> Value {
        let failure = self.failure.as_ref().map_or(Value::Null, |f| {
            json!({
                "step": f.step,
                "action": f.action,
                "error": f.error.to_json()["error"].clone(),
            })
        });
        json!({
            "name": self.name,
            "file": self.file,
            "status": self.status.as_str(),
            "steps": self.steps,
            "elapsed_ms": self.elapsed_ms,
            "updated": self.updated,
            "artifacts": self.artifacts,
            "failure": failure,
        })
    }
}

/// The progress of one scenario.
struct Progress {
    status: Status,
    steps: usize,
    failure: Option<Failure>,
}

impl Progress {
    /// Record the first failure. An `expect` that did not hold fails the scenario; anything else
    /// is an error.
    fn fail(&mut self, step: Option<usize>, action: &'static str, error: CliError) {
        if self.failure.is_some() {
            return;
        }
        self.status = if error.code == ErrorCode::ExpectMismatch {
            Status::Failed
        } else {
            Status::Error
        };
        self.failure = Some(Failure {
            step,
            action,
            error,
        });
    }
}

/// Run the scenarios named by `o`. `explicit_session` is the global `--session`, if any.
pub fn run(
    ctx: &Ctx,
    explicit_session: Option<&str>,
    o: &Opts,
) -> Result<Map<String, Value>, CliError> {
    let started = Instant::now();
    if let Some(s) = explicit_session {
        crate::session::validate_name(s)?;
    }
    let scenarios = scenario::load_all(o.scenarios)?;
    let artifacts = prepare_artifacts(o.artifacts, &scenarios)?;
    let deadline = Deadline::after_ms(ctx.timeout_ms);
    let pid = std::process::id();

    let mut outcomes: Vec<Outcome> = Vec::with_capacity(scenarios.len());
    let mut timed_out = false;
    for (i, sc) in scenarios.iter().enumerate() {
        if timed_out || deadline.exhausted() {
            timed_out = true;
            outcomes.push(Outcome::skipped(sc, &artifacts));
            continue;
        }
        let session =
            explicit_session.map_or_else(|| format!("test-{pid}-{}", i + 1), String::from);
        let out = run_scenario(sc, &session, &artifacts, deadline);
        timed_out = out.deadline_hit;
        outcomes.push(out);
    }

    let count = |s: Status| outcomes.iter().filter(|o| o.status == s).count();
    let (passed, failed, errors, skipped) = (
        count(Status::Passed),
        count(Status::Failed),
        count(Status::Error),
        count(Status::Skipped),
    );
    let report_path = artifacts.join("report.json");
    let mut report = Map::new();
    report.insert("passed".into(), json!(passed));
    report.insert("failed".into(), json!(failed));
    report.insert("errors".into(), json!(errors));
    report.insert("skipped".into(), json!(skipped));
    report.insert(
        "updated".into(),
        json!(outcomes.iter().map(|o| o.updated.len()).sum::<usize>()),
    );
    report.insert("elapsed_ms".into(), json!(millis(started.elapsed())));
    report.insert("artifacts".into(), json!(artifacts));
    report.insert("report".into(), json!(report_path));
    report.insert(
        "scenarios".into(),
        Value::Array(outcomes.iter().map(Outcome::to_json).collect()),
    );
    write_report(&report_path, &report)?;

    let total = outcomes.len();
    let hint = format!(
        "details are in {} and in the directories under {}",
        report_path.display(),
        artifacts.display()
    );
    let details = Value::Object(report.clone());
    if timed_out {
        return Err(CliError::new(
            ErrorCode::Timeout,
            format!(
                "the --timeout of {} ms for the whole run was reached ({skipped} of {total} scenarios were not run)",
                deadline.total_ms
            ),
        )
        .hint(hint)
        .details(details));
    }
    if errors > 0 {
        return Err(CliError::new(
            ErrorCode::TestError,
            format!("{errors} of {total} scenarios could not be run to the end"),
        )
        .hint(hint)
        .details(details));
    }
    if failed > 0 {
        return Err(CliError::new(
            ErrorCode::TestFailed,
            format!("{failed} of {total} scenarios failed"),
        )
        .hint(hint)
        .details(details));
    }
    Ok(report)
}

fn write_report(path: &Path, report: &Map<String, Value>) -> Result<(), CliError> {
    let mut line = serde_json::to_vec(&Value::Object(report.clone()))
        .map_err(|e| CliError::internal(format!("cannot encode the report: {e}")))?;
    line.push(b'\n');
    std::fs::write(path, line)
        .map_err(|e| CliError::internal(format!("cannot write {}: {e}", path.display())))
}

/// Make the artifacts directory ready (doc/phase3.md §6.7) and return its absolute path.
fn prepare_artifacts(dir: &Path, scenarios: &[Scenario]) -> Result<PathBuf, CliError> {
    let dir = super::absolute(dir)?;
    let usage = |msg: String, hint: &str| {
        CliError::usage(msg)
            .hint(hint.to_string())
            .details(json!({"path": dir}))
    };
    let io = |what: &str, p: &Path, e: std::io::Error| {
        CliError::internal(format!("cannot {what} {}: {e}", p.display()))
    };
    let marker = dir.join(MARKER);
    if !dir.exists() {
        std::fs::create_dir_all(&dir).map_err(|e| io("create", &dir, e))?;
        std::fs::write(&marker, b"").map_err(|e| io("write", &marker, e))?;
        return Ok(dir);
    }
    if !dir.is_dir() {
        return Err(usage(
            format!("--artifacts {} is not a directory", dir.display()),
            "choose a directory that does not exist yet",
        ));
    }
    let entries: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| io("read", &dir, e))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| *p != marker)
        .collect();
    if marker.is_file() {
        if let Some(sc) = scenarios.iter().find(|s| s.file.starts_with(&dir)) {
            return Err(usage(
                format!(
                    "the scenario {} is inside the artifacts directory {}, which would be cleared",
                    sc.file.display(),
                    dir.display()
                ),
                "choose another --artifacts directory",
            ));
        }
        for p in entries {
            let is_real_dir = std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir());
            let r = if is_real_dir {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            r.map_err(|e| io("remove", &p, e))?;
        }
    } else if entries.is_empty() {
        std::fs::write(&marker, b"").map_err(|e| io("write", &marker, e))?;
    } else {
        return Err(usage(
            format!(
                "--artifacts {} is not empty and was not created by scryport test",
                dir.display()
            ),
            "choose another directory, or empty this one; nothing was deleted",
        ));
    }
    Ok(dir)
}

fn run_scenario(sc: &Scenario, session: &str, artifacts: &Path, deadline: Deadline) -> Outcome {
    let started = Instant::now();
    let dir = artifacts.join(&sc.name);
    let paths = SessionPaths::new(&sessions_root(), session);
    let mut p = Progress {
        status: Status::Passed,
        steps: 0,
        failure: None,
    };
    let mut owned = false;
    'work: {
        if let Err(e) = std::fs::create_dir_all(&dir) {
            let e = CliError::internal(format!("cannot create {}: {e}", dir.display()));
            p.fail(None, "launch", e);
            break 'work;
        }
        // Never touch a session that this run did not start.
        if paths.dir.exists() && !matches!(stale::classify(&paths), Liveness::Stale(_)) {
            let e = CliError::new(
                ErrorCode::SessionExists,
                format!("session '{session}' already exists"),
            )
            .hint("choose another --session, or stop that session first");
            p.fail(None, "launch", e);
            break 'work;
        }
        owned = true;
        if let Err(e) = launch(sc, session, deadline) {
            p.fail(None, "launch", e);
            break 'work;
        }
        for (i, step) in sc.steps.iter().enumerate() {
            let action = step.action.name();
            if deadline.exhausted() {
                p.fail(Some(i), action, deadline.error());
                break 'work;
            }
            p.steps = i + 1;
            if let Err(e) = exec_step(&step.action, session, &dir, deadline) {
                p.fail(Some(i), action, e);
                break 'work;
            }
        }
    }
    let deadline_hit = p.status != Status::Passed && deadline.exhausted();
    if p.status != Status::Passed {
        copy_logs(&paths, &dir);
    }
    if owned {
        match lifecycle::stop_session(&paths, STOP_TIMEOUT_MS) {
            Ok(_) => {}
            Err(e) if e.code == ErrorCode::SessionNotFound => {}
            Err(e) => {
                if p.status == Status::Passed {
                    p.fail(None, "stop", e);
                    copy_logs(&paths, &dir);
                }
            }
        }
    }
    Outcome {
        name: sc.name.clone(),
        file: sc.file.clone(),
        status: p.status,
        steps: p.steps,
        elapsed_ms: millis(started.elapsed()),
        updated: Vec::new(),
        artifacts: dir,
        failure: p.failure,
        deadline_hit,
    }
}

/// Copy the `*.log` files of the session directory into `dir`.
fn copy_logs(paths: &SessionPaths, dir: &Path) {
    let Ok(rd) = std::fs::read_dir(&paths.dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        if name.to_string_lossy().ends_with(".log") && e.path().is_file() {
            let _ = std::fs::copy(e.path(), dir.join(&name));
        }
    }
}

fn parse_cli(argv: &[String]) -> Result<Cli, CliError> {
    match Cli::try_parse_from(std::iter::once("scryport").chain(argv.iter().map(String::as_str))) {
        Ok(cli) => Ok(cli),
        Err(e) => match super::clap_error_result(&e) {
            Err(ce) => Err(ce),
            Ok(_) => Err(CliError::usage("a command is required")),
        },
    }
}

/// Dispatch like `run_parsed` does: a panic becomes `internal`.
fn dispatch_guarded(cli: &Cli, ctx: &Ctx) -> Result<Map<String, Value>, CliError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(cli, ctx)))
        .unwrap_or_else(|_| Err(CliError::internal("internal panic")))
}

/// The context of a command that has `own_ms` of its own, or the command's `--timeout`.
fn step_ctx(cli: &Cli, session: &str, deadline: Deadline) -> Ctx {
    let own = cli
        .timeout
        .unwrap_or_else(|| default_timeout_ms(&cli.command));
    Ctx {
        session: session.to_string(),
        timeout_ms: deadline.budget(own),
        display_lost: false,
    }
}

fn launch(sc: &Scenario, session: &str, deadline: Deadline) -> Result<(), CliError> {
    let mut argv: Vec<String> = vec!["launch".into()];
    for (k, v) in TEST_ENV {
        argv.push("--env".into());
        argv.push(format!("{k}={v}"));
    }
    argv.extend(sc.launch.iter().cloned());
    let cli = parse_cli(&argv)?;
    let ctx = step_ctx(&cli, session, deadline);
    dispatch_guarded(&cli, &ctx).map(|_| ())
}

/// Relative output paths of `screenshot` and `inspect` land in the scenario's directory.
fn resolve_outputs(cmd: &mut Command, dir: &Path) {
    let fix = |p: &mut PathBuf| {
        if p.is_relative() {
            *p = dir.join(&*p);
        }
    };
    match cmd {
        Command::Screenshot {
            output: Some(p), ..
        }
        | Command::Inspect {
            what:
                InspectCommand::State {
                    output: Some(p), ..
                }
                | InspectCommand::Tree {
                    output: Some(p), ..
                },
        } => fix(p),
        _ => {}
    }
}

fn exec_step(
    action: &Action,
    session: &str,
    dir: &Path,
    deadline: Deadline,
) -> Result<(), CliError> {
    match action {
        Action::Sleep { ms } => {
            let remaining = deadline.remaining_ms();
            std::thread::sleep(Duration::from_millis((*ms).min(remaining)));
            if *ms > remaining {
                return Err(deadline.error());
            }
            Ok(())
        }
        Action::Run { argv, expect } => {
            let mut cli = parse_cli(argv)?;
            resolve_outputs(&mut cli.command, dir);
            let ctx = step_ctx(&cli, session, deadline);
            let result = dispatch_guarded(&cli, &ctx)?;
            check_expect(output::ok_envelope(result), expect)
        }
    }
}

/// JSON equality as `expect` defines it: object keys in any order, numbers by value.
pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(x), Some(y)) = (x.as_i64(), y.as_i64()) {
                x == y
            } else if let (Some(x), Some(y)) = (x.as_u64(), y.as_u64()) {
                x == y
            } else {
                x.as_f64() == y.as_f64()
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_eq(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, xv)| y.get(k).is_some_and(|yv| json_eq(xv, yv)))
        }
        _ => a == b,
    }
}

/// Compare the `expect` pointers with the JSON that the command printed (`ok` included).
fn check_expect(envelope: Value, expect: &[(String, Value)]) -> Result<(), CliError> {
    let mut mismatches = Vec::new();
    for (pointer, want) in expect {
        match envelope.pointer(pointer) {
            Some(got) if json_eq(want, got) => {}
            Some(got) => {
                mismatches.push(json!({"pointer": pointer, "expected": want, "actual": got}))
            }
            None => mismatches.push(
                json!({"pointer": pointer, "expected": want, "actual": null, "missing": true}),
            ),
        }
    }
    let Some(first) = mismatches.first() else {
        return Ok(());
    };
    let describe = |m: &Value| {
        if m["missing"] == true {
            format!("{} is missing (expected {})", m["pointer"], m["expected"])
        } else {
            format!(
                "{} is {} (expected {})",
                m["pointer"], m["actual"], m["expected"]
            )
        }
    };
    let message = if mismatches.len() == 1 {
        format!("expect did not hold: {}", describe(first))
    } else {
        format!(
            "{} expectations did not hold; the first: {}",
            mismatches.len(),
            describe(first)
        )
    };
    Err(CliError::new(ErrorCode::ExpectMismatch, message)
        .hint("print the command's output and compare it with the expect values")
        .details(json!({"mismatches": mismatches})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_by_value() {
        assert!(json_eq(&json!(1), &json!(1.0)));
        assert!(json_eq(&json!(640), &json!(640.0)));
        assert!(json_eq(&json!(-3), &json!(-3.0)));
        assert!(!json_eq(&json!(1), &json!(2)));
        assert!(!json_eq(&json!(1), &json!("1")));
        assert!(json_eq(&json!(u64::MAX), &json!(u64::MAX)));
        assert!(!json_eq(&json!(u64::MAX), &json!(u64::MAX - 1)));
        assert!(!json_eq(&json!(1.5), &json!(1)));
    }

    #[test]
    fn objects_ignore_key_order_and_arrays_do_not() {
        assert!(json_eq(
            &json!({"a": 1, "b": {"c": [1, 2.0]}}),
            &json!({"b": {"c": [1.0, 2]}, "a": 1.0})
        ));
        assert!(!json_eq(&json!({"a": 1}), &json!({"a": 1, "b": 2})));
        assert!(!json_eq(&json!({"a": 1, "b": 2}), &json!({"a": 1})));
        assert!(!json_eq(&json!({"a": 1}), &json!({"b": 1})));
        assert!(!json_eq(&json!([1, 2]), &json!([2, 1])));
        assert!(!json_eq(&json!([1]), &json!([1, 2])));
        assert!(json_eq(&json!(null), &json!(null)));
        assert!(!json_eq(&json!(null), &json!(false)));
    }

    #[test]
    fn expect_reports_every_mismatch() {
        let env = json!({"ok": true, "windows": [{"width": 640}], "s": "x"});
        let exp = |v: Value| -> Vec<(String, Value)> {
            v.as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        assert!(
            check_expect(
                env.clone(),
                &exp(json!({"/windows/0/width": 640.0, "/ok": true, "/s": "x"}))
            )
            .is_ok()
        );
        assert!(check_expect(env.clone(), &exp(json!({"": env.clone()}))).is_ok());
        let e = check_expect(
            env,
            &exp(json!({"/windows/0/width": 800, "/windows/1": {}, "/s": "x"})),
        )
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ExpectMismatch);
        let m = &e.details.unwrap()["mismatches"];
        assert_eq!(
            *m,
            json!([
                {"pointer": "/windows/0/width", "expected": 800, "actual": 640},
                {"pointer": "/windows/1", "expected": {}, "actual": null, "missing": true}
            ])
        );
    }

    #[test]
    fn deadline_budget() {
        let d = Deadline::after_ms(10_000);
        assert!(!d.exhausted());
        assert_eq!(d.budget(5), 5);
        assert!(d.budget(u64::MAX) <= 10_000);
        let gone = Deadline::after_ms(0);
        assert!(gone.exhausted());
        assert_eq!(gone.budget(5000), 0);
        // an absurd value does not overflow
        assert!(!Deadline::after_ms(u64::MAX).exhausted());
        assert_eq!(d.error().code, ErrorCode::Timeout);
    }

    fn scenario_in(file: PathBuf) -> Scenario {
        Scenario {
            name: "s".into(),
            file,
            launch: vec![],
            steps: vec![],
        }
    }

    #[test]
    fn artifacts_directory_rules() {
        let t = tempfile::tempdir().unwrap();
        // missing: created with the marker
        let a = t.path().join("new/art");
        let got = prepare_artifacts(&a, &[]).unwrap();
        assert_eq!(got, a);
        assert!(a.join(MARKER).is_file());
        // marker: stale contents are removed, the marker stays
        std::fs::write(a.join("stale.txt"), "x").unwrap();
        std::fs::create_dir_all(a.join("old/deeper")).unwrap();
        prepare_artifacts(&a, &[]).unwrap();
        assert!(a.join(MARKER).is_file());
        assert!(!a.join("stale.txt").exists());
        assert!(!a.join("old").exists());
        // empty: marker placed
        let e = t.path().join("empty");
        std::fs::create_dir(&e).unwrap();
        prepare_artifacts(&e, &[]).unwrap();
        assert!(e.join(MARKER).is_file());
        // non-empty without marker: refused, nothing deleted
        let n = t.path().join("mine");
        std::fs::create_dir(&n).unwrap();
        std::fs::write(n.join("keep.txt"), "x").unwrap();
        let err = prepare_artifacts(&n, &[]).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        assert!(n.join("keep.txt").is_file());
        assert!(!n.join(MARKER).exists());
        // a file
        let err = prepare_artifacts(&n.join("keep.txt"), &[]).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // a scenario inside a directory that would be cleared
        let sc = scenario_in(a.join("x.json"));
        let err = prepare_artifacts(&a, &[sc]).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
    }

    #[test]
    fn relative_outputs_resolve_into_the_scenario_directory() {
        let dir = Path::new("/art/s");
        let cli =
            |a: &[&str]| parse_cli(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap();
        let mut c = cli(&["screenshot", "--output", "shot.png"]);
        resolve_outputs(&mut c.command, dir);
        match c.command {
            Command::Screenshot { output, .. } => {
                assert_eq!(output, Some(PathBuf::from("/art/s/shot.png")));
            }
            c => panic!("{c:?}"),
        }
        let mut c = cli(&["inspect", "state", "--output", "/abs/s.json"]);
        resolve_outputs(&mut c.command, dir);
        match c.command {
            Command::Inspect {
                what: InspectCommand::State { output, .. },
            } => assert_eq!(output, Some(PathBuf::from("/abs/s.json"))),
            c => panic!("{c:?}"),
        }
        let mut c = cli(&["inspect", "tree", "--output", "t.json"]);
        resolve_outputs(&mut c.command, dir);
        match c.command {
            Command::Inspect {
                what: InspectCommand::Tree { output, .. },
            } => assert_eq!(output, Some(PathBuf::from("/art/s/t.json"))),
            c => panic!("{c:?}"),
        }
    }

    #[test]
    fn only_the_first_failure_is_kept() {
        let mut p = Progress {
            status: Status::Passed,
            steps: 0,
            failure: None,
        };
        p.fail(
            Some(1),
            "run",
            CliError::new(ErrorCode::ExpectMismatch, "m"),
        );
        assert_eq!(p.status, Status::Failed);
        p.fail(None, "stop", CliError::new(ErrorCode::Timeout, "t"));
        assert_eq!(p.status, Status::Failed);
        assert_eq!(p.failure.as_ref().unwrap().step, Some(1));
        let mut p = Progress {
            status: Status::Passed,
            steps: 0,
            failure: None,
        };
        p.fail(
            None,
            "launch",
            CliError::new(ErrorCode::AppStartFailed, "m"),
        );
        assert_eq!(p.status, Status::Error);
    }
}
