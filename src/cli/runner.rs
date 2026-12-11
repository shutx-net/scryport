//! `scryport test`: run scenario files in-process (doc/phase3.md §6.4, §6.7, §6.8, §7.3, §7.4;
//! doc/phase4.md §7 for the interruption by a signal).
//!
//! Every scenario gets a session of its own, started with the test defaults ([`TEST_ENV`]) and
//! always stopped again. Steps run through the same command dispatch as the CLI itself; no
//! `scryport` subprocess is spawned.
use super::args::{Cli, Command, InspectCommand};
use super::error::{CliError, ErrorCode};
use super::scenario::{self, Action, Scenario};
use super::{Ctx, compare, default_timeout_ms, dispatch, lifecycle, output};
use crate::session::dir::{SessionPaths, sessions_root};
use crate::session::stale::{self, Liveness};
use crate::visual::diff::{self, Comparison};
use crate::visual::image::load_png;
use crate::x11::capture::{self, Image};
use clap::Parser;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Environment every session of `test` starts with, placed before the scenario's own `--env`
/// (doc/phase3.md P3-D10). No Mesa variable: raylib rendered identically without one (M0).
pub const TEST_ENV: &[(&str, &str)] = &[("LC_ALL", "C.UTF-8"), ("TZ", "UTC")];

/// The file that marks a directory as one `test` may clear (doc/phase3.md §6.7).
pub const MARKER: &str = ".scryport-artifacts";

/// How long stopping a session may take, even after the run deadline (doc/phase3.md §6.8).
const STOP_TIMEOUT_MS: u64 = 5000;

/// The time a screenshot may take even when the step's own time is used up: the capture after a
/// successful stable wait is always finished (it is still bounded by the run deadline).
const SCREENSHOT_GRACE_MS: u64 = 2000;

pub struct Opts<'a> {
    pub scenarios: &'a [PathBuf],
    pub artifacts: &'a Path,
    /// `--baselines`: where relative baseline paths are resolved (default: next to the scenario).
    pub baselines: Option<&'a Path>,
    /// `--update-baselines`: write the baselines that are missing or do not match.
    pub update: bool,
}

/// What every step of a run shares.
struct RunEnv<'a> {
    /// `--baselines`, absolute.
    baselines: Option<&'a Path>,
    update: bool,
    deadline: Deadline,
    /// The baselines that an update run has written or confirmed so far, by resolved path
    /// (doc/phase3.md §2.1 I-21). Always empty without `--update-baselines`.
    known: RefCell<HashMap<PathBuf, KnownBaseline>>,
    /// SIGINT, SIGTERM and SIGHUP (doc/phase4.md §7.1).
    intr: Interrupt,
}

/// A baseline that this run has already settled, and who settled it.
struct KnownBaseline {
    /// What the baseline file holds.
    image: Image,
    scenario: String,
    /// The index of the `expect_screenshot` step.
    step: usize,
}

/// What one step needs besides its action.
struct StepCtx<'a> {
    session: &'a str,
    /// `<artifacts>/<name>`.
    dir: &'a Path,
    scenario: &'a Scenario,
    run: &'a RunEnv<'a>,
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

/// The signals `test` handles (doc/phase4.md §7.1).
const HANDLED_SIGNALS: [i32; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// The signal that interrupted this process's run: set only when [`run`] returns the
/// `interrupted` error, read by `cli::run` to end the process by that signal.
static INTERRUPTED: AtomicI32 = AtomicI32::new(0);

/// The signal that ended the run (see [`INTERRUPTED`]), if it ended by one.
pub fn interrupted_signal() -> Option<i32> {
    match INTERRUPTED.load(Ordering::SeqCst) {
        0 => None,
        sig => Some(sig),
    }
}

fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGINT => "SIGINT",
        libc::SIGTERM => "SIGTERM",
        libc::SIGHUP => "SIGHUP",
        _ => "a signal",
    }
}

/// The `interrupted` error: what a scenario's failure and the whole run report. `cut_short` is the
/// error the step had when the signal cut it short, if it had one (doc/phase4.md §7.1).
fn interrupted_error(sig: i32, cut_short: Option<Value>) -> CliError {
    let name = signal_name(sig);
    let mut details = Map::new();
    details.insert("signal".into(), json!(name));
    if let Some(cut) = cut_short {
        details.insert("cut_short".into(), cut);
    }
    CliError::new(ErrorCode::Interrupted, format!("interrupted by {name}"))
        .hint("the session of the scenario was stopped; run the scenarios again")
        .details(Value::Object(details))
}

/// Whether `sig` was ignored (SIG_IGN) when `test` started: `nohup` and background jobs rely on
/// the inherited setting, so such a signal is left alone.
fn is_ignored(sig: i32) -> bool {
    // SAFETY: `sigaction` with a null new action only reads the current action into `old`, a
    // valid and writable struct (all zeroes is a valid `sigaction`).
    unsafe {
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, std::ptr::null(), &mut old) == 0 && old.sa_sigaction == libc::SIG_IGN
    }
}

/// A session this run started and has not yet stopped, and the scenario's artifacts directory.
struct Owned {
    paths: SessionPaths,
    dir: PathBuf,
}

/// What the main thread and the signal watcher share, under one lock so that they never stop the
/// same session concurrently.
#[derive(Default)]
struct Slot {
    /// The session of the scenario in progress, once `launch` has started it.
    owned: Option<Owned>,
    /// The watcher copied the logs of the session and stopped it.
    stopped_by_watcher: bool,
}

/// The interruption of a run by SIGINT, SIGTERM or SIGHUP (doc/phase4.md §7.1).
///
/// The handlers only set atomics. A watcher thread wakes on the first signal and, when the main
/// thread has registered a session, copies its logs and stops it, so that a step blocked in the
/// supervisor ends at once. The main thread checks [`Interrupt::received`] between steps and
/// scenarios and sleeps in short slices. A second signal of any of the three kinds runs the
/// default action of that signal (the process dies by it).
#[derive(Clone)]
struct Interrupt {
    /// Set when the first signal arrived (the condition of the second signal's default action).
    first: Arc<AtomicBool>,
    /// The number of the first signal; stored before `first` is set.
    signal: Arc<AtomicUsize>,
    slot: Arc<Mutex<Slot>>,
}

impl Interrupt {
    /// No handler installed: a signal never arrives.
    fn quiet() -> Interrupt {
        Interrupt {
            first: Arc::new(AtomicBool::new(false)),
            signal: Arc::new(AtomicUsize::new(0)),
            slot: Arc::new(Mutex::new(Slot::default())),
        }
    }

    /// Install the handlers and the watcher thread. A signal that is ignored now stays ignored.
    fn install() -> Interrupt {
        let intr = Interrupt::quiet();
        let mut handled = Vec::new();
        for sig in HANDLED_SIGNALS {
            if is_ignored(sig) {
                continue;
            }
            // The conditional default must come first: on the first signal the flag is still
            // false when it runs, and on the second it is true.
            let registered =
                signal_hook::flag::register_conditional_default(sig, intr.first.clone())
                    .and_then(|_| {
                        let value = usize::try_from(sig).unwrap_or(0);
                        signal_hook::flag::register_usize(sig, intr.signal.clone(), value)
                    })
                    .and_then(|_| signal_hook::flag::register(sig, intr.first.clone()));
            match registered {
                Ok(_) => handled.push(sig),
                Err(e) => output::verbose(format!("cannot handle signal {sig}: {e}")),
            }
        }
        if handled.is_empty() {
            return intr;
        }
        match signal_hook::iterator::Signals::new(&handled) {
            Ok(mut signals) => {
                let slot = intr.slot.clone();
                let spawned = std::thread::Builder::new()
                    .name("scryport-signals".into())
                    .spawn(move || {
                        if signals.forever().next().is_some() {
                            Interrupt::stop_owned_session(&slot);
                        }
                    });
                if let Err(e) = spawned {
                    output::verbose(format!("cannot start the signal watcher: {e}"));
                }
            }
            Err(e) => output::verbose(format!("cannot watch signals: {e}")),
        }
        intr
    }

    fn lock(slot: &Mutex<Slot>) -> MutexGuard<'_, Slot> {
        slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The watcher's work: copy the logs of the registered session and stop it. The lock is held
    /// throughout, so the main thread's own cleanup waits and then sees that it is done.
    fn stop_owned_session(slot: &Mutex<Slot>) {
        let mut g = Interrupt::lock(slot);
        if let Some(o) = g.owned.take() {
            copy_logs(&o.paths, &o.dir);
            let _ = lifecycle::stop_session(&o.paths, STOP_TIMEOUT_MS);
            g.stopped_by_watcher = true;
        }
    }

    /// The number of the first signal received, if one has arrived.
    fn received(&self) -> Option<i32> {
        self.first
            .load(Ordering::SeqCst)
            .then(|| i32::try_from(self.signal.load(Ordering::SeqCst)).unwrap_or(0))
    }

    /// `Err(interrupted)` once a signal has arrived.
    fn check(&self) -> Result<(), CliError> {
        self.received()
            .map_or(Ok(()), |sig| Err(interrupted_error(sig, None)))
    }

    /// The main thread's session is up: from now on the watcher may stop it.
    fn register(&self, owned: Owned) {
        Interrupt::lock(&self.slot).owned = Some(owned);
    }

    /// The main thread is about to clean up the session itself. Waits for a watcher that is
    /// stopping it. `false`: the watcher has done it, so there is nothing left to do.
    fn reclaim(&self) -> bool {
        let mut g = Interrupt::lock(&self.slot);
        g.owned = None;
        !g.stopped_by_watcher
    }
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
    /// Record the first failure. An `expect` or a screenshot that did not match fails the
    /// scenario; anything else is an error.
    fn fail(&mut self, step: Option<usize>, action: &'static str, error: CliError) {
        if self.failure.is_some() {
            return;
        }
        self.status = if matches!(
            error.code,
            ErrorCode::ExpectMismatch | ErrorCode::ImageMismatch
        ) {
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
    // From here to the end of the run (doc/phase4.md §7.1); only `test` handles these signals.
    let intr = Interrupt::install();
    let scenarios = scenario::load_all(o.scenarios)?;
    let baselines = o.baselines.map(super::absolute).transpose()?;
    let artifacts = prepare_artifacts(o.artifacts, &scenarios, baselines.as_deref())?;
    let deadline = Deadline::after_ms(ctx.timeout_ms);
    let env = RunEnv {
        baselines: baselines.as_deref(),
        update: o.update,
        deadline,
        known: RefCell::new(HashMap::new()),
        intr: intr.clone(),
    };
    let pid = std::process::id();

    let mut outcomes: Vec<Outcome> = Vec::with_capacity(scenarios.len());
    let mut timed_out = false;
    for (i, sc) in scenarios.iter().enumerate() {
        if intr.received().is_some() {
            outcomes.push(Outcome::skipped(sc, &artifacts));
            continue;
        }
        if timed_out || deadline.exhausted() {
            timed_out = true;
            outcomes.push(Outcome::skipped(sc, &artifacts));
            continue;
        }
        let session =
            explicit_session.map_or_else(|| format!("test-{pid}-{}", i + 1), String::from);
        let out = run_scenario(sc, &session, &artifacts, &env);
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

    let tally = Tally {
        failed,
        errors,
        skipped,
        total: outcomes.len(),
    };
    let hint = format!(
        "details are in {} and in the directories under {}",
        report_path.display(),
        artifacts.display()
    );
    let signal = intr.received();
    if let Some(sig) = signal {
        INTERRUPTED.store(sig, Ordering::SeqCst);
    }
    let timeout_ms = timed_out.then_some(deadline.total_ms);
    verdict(report, &tally, timeout_ms, signal, hint)
}

/// How many scenarios ended how.
struct Tally {
    failed: usize,
    errors: usize,
    skipped: usize,
    total: usize,
}

/// The result of the run once the report is written. The order is: interrupted (a signal),
/// timeout (`timeout_ms` is the whole run's limit when it was reached), test_error, test_failed,
/// ok (doc/phase4.md §7.1; `usage` came before the run).
fn verdict(
    report: Map<String, Value>,
    t: &Tally,
    timeout_ms: Option<u64>,
    signal: Option<i32>,
    hint: String,
) -> Result<Map<String, Value>, CliError> {
    let details = Value::Object(report.clone());
    if let Some(sig) = signal {
        return Err(CliError::new(
            ErrorCode::Interrupted,
            format!(
                "interrupted by {} ({} of {} scenarios were not run)",
                signal_name(sig),
                t.skipped,
                t.total
            ),
        )
        .hint(hint)
        .details(details));
    }
    if let Some(total_ms) = timeout_ms {
        return Err(CliError::new(
            ErrorCode::Timeout,
            format!(
                "the --timeout of {total_ms} ms for the whole run was reached ({} of {} scenarios were not run)",
                t.skipped, t.total
            ),
        )
        .hint(hint)
        .details(details));
    }
    if t.errors > 0 {
        return Err(CliError::new(
            ErrorCode::TestError,
            format!(
                "{} of {} scenarios could not be run to the end",
                t.errors, t.total
            ),
        )
        .hint(hint)
        .details(details));
    }
    if t.failed > 0 {
        return Err(CliError::new(
            ErrorCode::TestFailed,
            format!("{} of {} scenarios failed", t.failed, t.total),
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

/// Where the baseline `written` in a scenario file lives: as written when absolute, else under
/// `--baselines`, else next to the scenario file (doc/phase3.md §6.6).
fn resolve_baseline(written: &Path, baselines: Option<&Path>, scenario_file: &Path) -> PathBuf {
    if written.is_absolute() {
        return written.to_path_buf();
    }
    match baselines {
        Some(b) => b.join(written),
        None => scenario_file
            .parent()
            .unwrap_or(Path::new("/"))
            .join(written),
    }
}

/// `p` with the part that exists resolved through symlinks and the rest resolved lexically, so
/// that two spellings of one place compare equal.
///
/// The longest existing prefix is canonicalised first, so a `..` that follows a symlink goes to
/// the parent of the link's target, as the system would resolve it. Only what is below that
/// prefix (which does not exist, so cannot hold a link) is resolved lexically.
pub(super) fn resolve_lenient(p: &Path) -> PathBuf {
    // A `..` below a missing part can bring the path back to a symlink (`missing/../link/x`), so
    // go on until the result no longer changes.
    let mut cur = resolve_once(p);
    for _ in 0..16 {
        let next = resolve_once(&cur);
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

fn resolve_once(p: &Path) -> PathBuf {
    use std::path::Component;
    let comps: Vec<Component> = p.components().collect();
    let below = |mut acc: PathBuf, rest: &[Component]| {
        for c in rest {
            match c {
                Component::CurDir => {}
                Component::ParentDir => {
                    acc.pop();
                }
                other => acc.push(other),
            }
        }
        acc
    };
    for n in (1..=comps.len()).rev() {
        let prefix: PathBuf = comps[..n].iter().collect();
        if let Ok(real) = prefix.canonicalize() {
            return below(real, &comps[n..]);
        }
    }
    below(PathBuf::new(), &comps)
}

/// The working directory of the application of `sc`, and its program when that is a path (it
/// contains '/'), resolved as `launch` resolves them: `--cwd` against the working directory of
/// `test`, the program against the application's working directory. A bare program name is
/// looked up in `PATH`, so it is not a place. `None` when the scenario's `launch` does not parse
/// (a loaded scenario's always does).
fn launch_places(sc: &Scenario) -> Result<Option<(PathBuf, Option<PathBuf>)>, CliError> {
    let argv: Vec<String> = std::iter::once("launch".to_string())
        .chain(sc.launch.iter().cloned())
        .collect();
    let Ok(Cli {
        command: Command::Launch { cwd, command, .. },
        ..
    }) = parse_cli(&argv)
    else {
        return Ok(None);
    };
    let cwd = super::absolute(cwd.as_deref().unwrap_or(Path::new(".")))?;
    let program = command
        .first()
        .filter(|c| c.contains('/'))
        .map(|c| cwd.join(c));
    Ok(Some((cwd, program)))
}

/// Make the artifacts directory ready (doc/phase3.md §6.7) and return its absolute path.
///
/// Clearing must never delete something the run needs: this refuses (`usage`, nothing deleted or
/// created) when the baselines directory or the location of any baseline is inside the
/// artifacts directory, when the working directory or the program path of an application is
/// inside it, and when a scenario file is inside one that would be cleared.
fn prepare_artifacts(
    dir: &Path,
    scenarios: &[Scenario],
    baselines: Option<&Path>,
) -> Result<PathBuf, CliError> {
    let dir = super::absolute(dir)?;
    let usage = |msg: String, hint: &str| {
        CliError::usage(msg)
            .hint(hint.to_string())
            .details(json!({"path": dir}))
    };
    let real_dir = resolve_lenient(&dir);
    let step_baselines = scenarios.iter().flat_map(|sc| {
        sc.steps.iter().filter_map(|st| match &st.action {
            Action::ExpectScreenshot { baseline, .. } => {
                Some(resolve_baseline(baseline, baselines, &sc.file))
            }
            _ => None,
        })
    });
    for place in baselines
        .map(Path::to_path_buf)
        .into_iter()
        .chain(step_baselines)
    {
        if resolve_lenient(&place).starts_with(&real_dir) {
            return Err(usage(
                format!(
                    "the baseline location {} is inside the artifacts directory {}, which every run clears",
                    place.display(),
                    dir.display()
                ),
                "keep the baselines outside --artifacts; nothing was deleted",
            ));
        }
    }
    // The application must not live where every run clears (doc/phase4.md §7.3), marker or not.
    for sc in scenarios {
        let Some((cwd, program)) = launch_places(sc)? else {
            continue;
        };
        let offender = std::iter::once(("working directory", cwd))
            .chain(program.map(|p| ("program", p)))
            .find(|(_, p)| resolve_lenient(p).starts_with(&real_dir));
        if let Some((what, place)) = offender {
            return Err(usage(
                format!(
                    "the {what} {} of the application of scenario '{}' is inside the artifacts directory {}, which every run clears",
                    place.display(),
                    sc.name,
                    dir.display()
                ),
                "move the artifacts directory or the application; nothing was deleted",
            ));
        }
    }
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
        if let Some(sc) = scenarios
            .iter()
            .find(|s| resolve_lenient(&s.file).starts_with(&real_dir))
        {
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

/// What a scenario's work needs to know.
struct Setup<'a> {
    sc: &'a Scenario,
    session: &'a str,
    /// `<artifacts>/<name>`.
    dir: &'a Path,
    paths: &'a SessionPaths,
    env: &'a RunEnv<'a>,
}

/// What the work of a scenario leaves behind. It lives outside the work itself, so that it is
/// still there when the work panics.
struct Work {
    p: Progress,
    /// This run started the session, so it must stop it and may copy its logs. False until
    /// `launch` has succeeded (or panicked in a session directory this process created, see
    /// `owns_after_panic`); a failed `launch` has cleaned up after itself.
    owned: bool,
    updated: Vec<PathBuf>,
    /// The step and action that are being run: what a panic is blamed on.
    at: (Option<usize>, &'static str),
}

fn run_scenario(sc: &Scenario, session: &str, artifacts: &Path, env: &RunEnv) -> Outcome {
    let paths = SessionPaths::new(&sessions_root(), session);
    run_scenario_with(
        sc,
        session,
        artifacts,
        env,
        &paths,
        scenario_work,
        |paths| lifecycle::stop_session(paths, STOP_TIMEOUT_MS).map(|_| ()),
    )
}

/// Run `work` (a panic in it is caught: the scenario becomes an `internal` error and the run goes
/// on), then collect the logs and call `stop` for a session this run started, whatever happened.
fn run_scenario_with(
    sc: &Scenario,
    session: &str,
    artifacts: &Path,
    env: &RunEnv,
    paths: &SessionPaths,
    work: impl FnOnce(&Setup, &mut Work),
    stop: impl FnOnce(&SessionPaths) -> Result<(), CliError>,
) -> Outcome {
    let deadline = env.deadline;
    let started = Instant::now();
    let dir = artifacts.join(&sc.name);
    let mut w = Work {
        p: Progress {
            status: Status::Passed,
            steps: 0,
            failure: None,
        },
        owned: false,
        updated: Vec::new(),
        at: (None, "launch"),
    };
    let setup = Setup {
        sc,
        session,
        dir: &dir,
        paths,
        env,
    };
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&setup, &mut w)));
    let panicked = caught.is_err();
    if let Err(payload) = caught {
        let what = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let (step, action) = w.at;
        w.p.fail(
            step,
            action,
            CliError::internal(format!("internal panic: {what}")),
        );
    }
    let Work {
        mut p,
        owned,
        updated,
        ..
    } = w;
    // The run deadline cut this scenario short (doc/phase3.md §6.8): whatever it had found so far
    // is not to be trusted, a mismatch in a retry window that was truncated least of all.
    let deadline_hit = p.status != Status::Passed && deadline.exhausted();
    if deadline_hit
        && !panicked
        && let Some(f) = p.failure.as_mut()
        && f.error.code != ErrorCode::Timeout
    {
        let cut = f.error.to_json()["error"].clone();
        f.error = deadline.error().details(json!({
            "timeout_ms": deadline.total_ms,
            "cut_short": cut,
        }));
        p.status = Status::Error;
    }
    // Never touch a session that this run did not start. When a signal arrived, the watcher may
    // have copied the logs and stopped the session already (doc/phase4.md §7.1).
    if owned && env.intr.reclaim() {
        if p.status != Status::Passed {
            copy_logs(paths, &dir);
        }
        if let Err(e) = stop(paths)
            && e.code != ErrorCode::SessionNotFound
            && p.status == Status::Passed
        {
            p.fail(None, "stop", e);
            copy_logs(paths, &dir);
        }
    }
    // A signal cut this scenario short (doc/phase4.md §7.1): unless it had passed, it is an
    // `interrupted` error, and the error it had is kept as `cut_short`.
    if let Some(sig) = env.intr.received()
        && p.status != Status::Passed
        && let Some(f) = p.failure.as_mut()
        && f.error.code != ErrorCode::Interrupted
    {
        let cut = f.error.to_json()["error"].clone();
        f.error = interrupted_error(sig, Some(cut));
        p.status = Status::Error;
    }
    Outcome {
        name: sc.name.clone(),
        file: sc.file.clone(),
        status: p.status,
        steps: p.steps,
        elapsed_ms: millis(started.elapsed()),
        updated,
        artifacts: dir,
        failure: p.failure,
        deadline_hit,
    }
}

/// Start the session of a scenario and run its steps.
fn scenario_work(s: &Setup, w: &mut Work) {
    let (sc, session, dir, deadline) = (s.sc, s.session, s.dir, s.env.deadline);
    if let Err(e) = std::fs::create_dir_all(dir) {
        let e = CliError::internal(format!("cannot create {}: {e}", dir.display()));
        w.p.fail(None, "launch", e);
        return;
    }
    if s.paths.dir.exists() && !matches!(stale::classify(s.paths), Liveness::Stale(_)) {
        let e = CliError::new(
            ErrorCode::SessionExists,
            format!("session '{session}' already exists"),
        )
        .hint("choose another --session, or stop that session first");
        w.p.fail(None, "launch", e);
        return;
    }
    // The session is ours once `launch` has started it. A `launch` that fails cleans up after
    // itself (doc/phase1.md; every failure path of src/cli/launch.rs removes the session), and
    // when it fails with `session_exists` the session of that name belongs to somebody else (a
    // race with the check above): neither stopping it nor copying its logs is ours to do. Only a
    // panic inside `launch` can leave a half-started session of ours behind, and then only if the
    // directory is one this process created (doc/phase4.md §7.4): a panic before it was made,
    // while somebody else made one of that name, leaves nothing of ours.
    // A record left by an earlier session of the same name must not make a later panic look like
    // ours (doc/phase4.md §7.4, final-review R1).
    s.paths.forget_created();
    let launched = launch(sc, session, deadline);
    w.owned = match &launched {
        Ok(()) => true,
        Err(f) => owns_after_panic(f, s.paths),
    };
    if w.owned {
        // From now on a signal may stop the session while a step is blocked.
        s.env.intr.register(Owned {
            paths: s.paths.clone(),
            dir: dir.to_path_buf(),
        });
    }
    if let Err(f) = launched {
        w.p.fail(None, "launch", f.error);
        return;
    }
    for (i, step) in sc.steps.iter().enumerate() {
        let action = step.action.name();
        w.at = (Some(i), action);
        // A signal that arrived during `launch` or the previous step.
        if let Err(e) = s.env.intr.check() {
            w.p.fail(Some(i), action, e);
            return;
        }
        if deadline.exhausted() {
            w.p.fail(Some(i), action, deadline.error());
            return;
        }
        w.p.steps = i + 1;
        let st = StepCtx {
            session,
            dir,
            scenario: sc,
            run: s.env,
        };
        if let Err(e) = exec_step(&step.action, i, &st, &mut w.updated) {
            w.p.fail(Some(i), action, e);
            return;
        }
    }
}

/// After a failed `launch`, the session is ours only if `launch` panicked and the session
/// directory is one this process created (doc/phase4.md §7.4).
fn owns_after_panic(f: &LaunchFailure, paths: &SessionPaths) -> bool {
    f.panicked && paths.created_by_this_process()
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

/// Why `launch` failed, and whether it panicked (then it may not have cleaned up).
struct LaunchFailure {
    error: CliError,
    panicked: bool,
}

fn launch(sc: &Scenario, session: &str, deadline: Deadline) -> Result<(), LaunchFailure> {
    let failed = |error| LaunchFailure {
        error,
        panicked: false,
    };
    let mut argv: Vec<String> = vec!["launch".into()];
    for (k, v) in TEST_ENV {
        argv.push("--env".into());
        argv.push(format!("{k}={v}"));
    }
    argv.extend(sc.launch.iter().cloned());
    let cli = parse_cli(&argv).map_err(failed)?;
    let ctx = step_ctx(&cli, session, deadline);
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| dispatch(&cli, &ctx))) {
        Ok(r) => r.map(|_| ()).map_err(failed),
        Err(_) => Err(LaunchFailure {
            error: CliError::internal("internal panic"),
            panicked: true,
        }),
    }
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
                }
                | InspectCommand::Frame { output: Some(p) },
        } => fix(p),
        _ => {}
    }
}

fn exec_step(
    action: &Action,
    index: usize,
    st: &StepCtx,
    updated: &mut Vec<PathBuf>,
) -> Result<(), CliError> {
    let (session, dir, deadline) = (st.session, st.dir, st.run.deadline);
    match action {
        Action::Sleep { ms } => {
            let remaining = deadline.remaining_ms();
            let end = Instant::now() + Duration::from_millis((*ms).min(remaining));
            // In short slices, so that a signal ends the step at once (doc/phase4.md §7.1).
            loop {
                st.run.intr.check()?;
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                std::thread::sleep(left.min(Duration::from_millis(50)));
            }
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
        Action::ExpectScreenshot {
            baseline,
            masks,
            threshold,
            max_diff_pixels,
            stable_ms,
            timeout_ms,
        } => {
            let shot = Shot {
                baseline,
                opts: diff::Options {
                    threshold: *threshold,
                    max_diff_pixels: *max_diff_pixels,
                    masks: masks.clone(),
                },
                stable_ms: *stable_ms,
                timeout_ms: *timeout_ms,
            };
            expect_screenshot(&shot, index, st, updated)
        }
    }
}

/// The values of an `expect_screenshot` step.
struct Shot<'a> {
    /// The baseline path as written in the scenario.
    baseline: &'a Path,
    opts: diff::Options,
    stable_ms: u64,
    timeout_ms: u64,
}

/// A session command with its own timeout, guarded like `dispatch_guarded`.
fn call(
    st: &StepCtx,
    command: &str,
    args: Value,
    timeout_ms: u64,
) -> Result<Map<String, Value>, CliError> {
    let ctx = Ctx {
        session: st.session.to_string(),
        timeout_ms,
        display_lost: false,
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        lifecycle::call_session(&ctx, command, args)
    }))
    .unwrap_or_else(|_| Err(CliError::internal("internal panic")))
}

fn path_json(p: &Path) -> Result<Value, CliError> {
    p.to_str()
        .map(Value::from)
        .ok_or_else(|| CliError::usage(format!("{} is not valid UTF-8", p.display())))
}

fn io_error(what: &str, p: &Path, e: &std::io::Error) -> CliError {
    CliError::internal(format!("cannot {what} {}: {e}", p.display()))
}

/// The `timeout` error of a screen that never stayed unchanged (doc/phase3.md §6.5).
fn never_stable(shot: &Shot, budget_ms: u64) -> CliError {
    CliError::new(
        ErrorCode::Timeout,
        format!(
            "the screen did not stay unchanged for {} ms within {budget_ms} ms",
            shot.stable_ms
        ),
    )
    .hint("the screen never settled; mask the areas that keep changing (\"mask\" in the step)")
    .details(json!({"timeout_ms": budget_ms, "quiet_ms": shot.stable_ms}))
}

/// The files of one `expect_screenshot` step.
struct ShotPaths {
    baseline: PathBuf,
    /// `<i>-<stem>.actual.png`: the capture.
    actual: PathBuf,
    /// `<i>-<stem>.expected.png`: a copy of the baseline.
    expected: PathBuf,
    /// `<i>-<stem>.diff.png`.
    diff: PathBuf,
}

impl ShotPaths {
    fn new(baseline: PathBuf, dir: &Path, index: usize) -> ShotPaths {
        let stem = baseline.file_stem().map_or_else(
            || "baseline".to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        let at = |kind: &str| dir.join(format!("{index}-{stem}.{kind}.png"));
        ShotPaths {
            actual: at("actual"),
            expected: at("expected"),
            diff: at("diff"),
            baseline,
        }
    }
}

/// The `image_mismatch` error of a step. `details` follow doc/phase3.md §7.3: `reason`,
/// `baseline`, `actual`, `expected`, `diff`, then the measurements.
fn screenshot_mismatch(
    paths: &ShotPaths,
    c: &Comparison,
    opts: &diff::Options,
    diff: Option<&Path>,
) -> CliError {
    let e = compare::mismatch_error(&paths.baseline, &paths.actual, c, opts, diff);
    let Some(Value::Object(src)) = e.details else {
        return CliError::new(e.code, e.message);
    };
    let path = |p: &Path| json!(p.display().to_string());
    let mut d = Map::new();
    d.insert(
        "reason".into(),
        src.get("reason").cloned().unwrap_or(Value::Null),
    );
    d.insert("baseline".into(), path(&paths.baseline));
    d.insert("actual".into(), path(&paths.actual));
    d.insert("expected".into(), path(&paths.expected));
    d.insert("diff".into(), diff.map_or(Value::Null, path));
    for (k, v) in src {
        if !d.contains_key(&k) {
            d.insert(k, v);
        }
    }
    let mut err = CliError::new(e.code, e.message).details(Value::Object(d));
    if let Some(h) = e.hint {
        err = err.hint(h);
    }
    err
}

/// The `image_mismatch` error of a step in an update run that shows another screen than an
/// earlier step did for the same baseline file: `details.reason` is `baseline_conflict` and
/// `details.set_by` names the step and the scenario that settled the baseline. The other details
/// are those of [`screenshot_mismatch`].
fn baseline_conflict(
    paths: &ShotPaths,
    prev: &KnownBaseline,
    c: &Comparison,
    opts: &diff::Options,
    diff: Option<&Path>,
) -> CliError {
    let e = screenshot_mismatch(paths, c, opts, diff);
    let mut details = match e.details {
        Some(Value::Object(d)) => d,
        _ => Map::new(),
    };
    details.insert("reason".into(), json!("baseline_conflict"));
    details.insert(
        "set_by".into(),
        json!({"scenario": prev.scenario, "step": prev.step}),
    );
    CliError::new(
        ErrorCode::ImageMismatch,
        format!(
            "the baseline {} was already set in this run by step {} of scenario '{}', and this step shows a different screen ({})",
            paths.baseline.display(),
            prev.step,
            prev.scenario,
            e.message
        ),
    )
    .hint("one baseline file holds one screen: give this step a baseline file of its own, or make the steps show the same screen")
    .details(Value::Object(details))
}

/// `expect_screenshot` (doc/phase3.md §6.5).
fn expect_screenshot(
    shot: &Shot,
    index: usize,
    st: &StepCtx,
    updated: &mut Vec<PathBuf>,
) -> Result<(), CliError> {
    let deadline = st.run.deadline;
    let baseline = resolve_baseline(shot.baseline, st.run.baselines, &st.scenario.file);
    let paths = ShotPaths::new(baseline, st.dir, index);
    let budget_ms = deadline.budget(shot.timeout_ms);
    let step_end = Instant::now() + Duration::from_millis(budget_ms);
    let left = || millis(step_end.saturating_duration_since(Instant::now()));
    let masks: Vec<Value> = shot.opts.masks.iter().map(diff::rect_json).collect();
    // Wait for the screen to settle, then capture it into `paths.actual`. `Ok(None)` when it never
    // settled within the time left.
    let settle_and_capture = || -> Result<Option<Image>, CliError> {
        let t = left();
        if t == 0 {
            return Ok(None);
        }
        let args = json!({"quiet_ms": shot.stable_ms, "window": null, "masks": masks});
        match call(st, "wait_stable", args, t) {
            Ok(_) => {}
            Err(e) if e.code == ErrorCode::Timeout => return Ok(None),
            Err(e) => return Err(e),
        }
        let t = deadline.budget(left().max(SCREENSHOT_GRACE_MS));
        let args = json!({"output": path_json(&paths.actual)?, "window": null});
        call(st, "screenshot", args, t)?;
        load_png(&paths.actual).map(Some)
    };

    if st.run.update {
        let Some(actual) = settle_and_capture()? else {
            return Err(never_stable(shot, budget_ms));
        };
        // A baseline that an earlier step of this run has settled is not written again: this
        // step must show the same screen (doc/phase3.md §2.1 I-21).
        let key = resolve_lenient(&paths.baseline);
        if let Some(prev) = st.run.known.borrow().get(&key) {
            let c = diff::compare(&prev.image, &actual, &shot.opts);
            if c.matches(&shot.opts) {
                let _ = std::fs::remove_file(&paths.actual);
                return Ok(());
            }
            std::fs::copy(&paths.baseline, &paths.expected)
                .map_err(|e| io_error("write", &paths.expected, &e))?;
            let mut written = None;
            if let Some(img) = diff::diff_image(&prev.image, &actual, &shot.opts) {
                capture::write_png(&paths.diff, &img)?;
                written = Some(paths.diff.as_path());
            }
            return Err(baseline_conflict(&paths, prev, &c, &shot.opts, written));
        }
        let existing = if paths.baseline.exists() {
            Some(load_png(&paths.baseline)?)
        } else {
            None
        };
        let image = match existing {
            Some(base) if diff::compare(&base, &actual, &shot.opts).matches(&shot.opts) => base,
            _ => {
                if let Some(parent) = paths.baseline.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| io_error("create", parent, &e))?;
                }
                std::fs::copy(&paths.actual, &paths.baseline)
                    .map_err(|e| io_error("write", &paths.baseline, &e))?;
                updated.push(paths.baseline.clone());
                actual
            }
        };
        let _ = std::fs::remove_file(&paths.actual);
        st.run.known.borrow_mut().insert(
            key,
            KnownBaseline {
                image,
                scenario: st.scenario.name.clone(),
                step: index,
            },
        );
        return Ok(());
    }

    let mut base: Option<Image> = None;
    let mut last: Option<(Image, Comparison)> = None;
    loop {
        // Between the attempts (doc/phase4.md §7.1).
        st.run.intr.check()?;
        let Some(actual) = settle_and_capture()? else {
            break;
        };
        if base.is_none() {
            if !paths.baseline.exists() {
                let at = st
                    .run
                    .baselines
                    .map_or_else(String::new, |b| format!(" --baselines {}", b.display()));
                return Err(CliError::new(
                    ErrorCode::ImageMismatch,
                    format!("the baseline {} does not exist", paths.baseline.display()),
                )
                .hint(format!(
                    "create it with: scryport test {}{at} --update-baselines",
                    st.scenario.file.display()
                ))
                .details(json!({
                    "reason": "baseline_missing",
                    "baseline": path_json(&paths.baseline)?,
                    "actual": path_json(&paths.actual)?,
                })));
            }
            base = Some(load_png(&paths.baseline)?);
        }
        let Some(expected) = base.as_ref() else { break };
        let c = diff::compare(expected, &actual, &shot.opts);
        if c.matches(&shot.opts) {
            let _ = std::fs::remove_file(&paths.actual);
            return Ok(());
        }
        last = Some((actual, c));
    }
    let (Some(expected), Some((actual, c))) = (base, last) else {
        return Err(never_stable(shot, budget_ms));
    };
    std::fs::copy(&paths.baseline, &paths.expected)
        .map_err(|e| io_error("write", &paths.expected, &e))?;
    let mut written = None;
    if let Some(img) = diff::diff_image(&expected, &actual, &shot.opts) {
        capture::write_png(&paths.diff, &img)?;
        written = Some(paths.diff.as_path());
    }
    Err(screenshot_mismatch(&paths, &c, &shot.opts, written))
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
        let got = prepare_artifacts(&a, &[], None).unwrap();
        assert_eq!(got, a);
        assert!(a.join(MARKER).is_file());
        // marker: stale contents are removed, the marker stays
        std::fs::write(a.join("stale.txt"), "x").unwrap();
        std::fs::create_dir_all(a.join("old/deeper")).unwrap();
        prepare_artifacts(&a, &[], None).unwrap();
        assert!(a.join(MARKER).is_file());
        assert!(!a.join("stale.txt").exists());
        assert!(!a.join("old").exists());
        // empty: marker placed
        let e = t.path().join("empty");
        std::fs::create_dir(&e).unwrap();
        prepare_artifacts(&e, &[], None).unwrap();
        assert!(e.join(MARKER).is_file());
        // non-empty without marker: refused, nothing deleted
        let n = t.path().join("mine");
        std::fs::create_dir(&n).unwrap();
        std::fs::write(n.join("keep.txt"), "x").unwrap();
        let err = prepare_artifacts(&n, &[], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        assert!(n.join("keep.txt").is_file());
        assert!(!n.join(MARKER).exists());
        // a file
        let err = prepare_artifacts(&n.join("keep.txt"), &[], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // a scenario inside a directory that would be cleared
        let sc = scenario_in(a.join("x.json"));
        let err = prepare_artifacts(&a, &[sc], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
    }

    #[test]
    fn baselines_resolve_against_the_option_or_the_scenario() {
        let sc = Path::new("/w/tests/a.json");
        assert_eq!(
            resolve_baseline(Path::new("x/y.png"), None, sc),
            PathBuf::from("/w/tests/x/y.png")
        );
        assert_eq!(
            resolve_baseline(Path::new("x/y.png"), Some(Path::new("/b")), sc),
            PathBuf::from("/b/x/y.png")
        );
        assert_eq!(
            resolve_baseline(Path::new("/abs/y.png"), Some(Path::new("/b")), sc),
            PathBuf::from("/abs/y.png")
        );
    }

    fn scenario_with_baseline(file: PathBuf, baseline: &str) -> Scenario {
        Scenario {
            name: "s".into(),
            file,
            launch: vec![],
            steps: vec![scenario::Step {
                action: Action::ExpectScreenshot {
                    baseline: PathBuf::from(baseline),
                    masks: vec![],
                    threshold: 0,
                    max_diff_pixels: 0,
                    stable_ms: 300,
                    timeout_ms: 5000,
                },
            }],
        }
    }

    #[test]
    fn clearing_the_artifacts_never_deletes_baselines() {
        let t = tempfile::tempdir().unwrap();
        let art = t.path().join("art");
        prepare_artifacts(&art, &[], None).unwrap();
        std::fs::write(art.join("stale.txt"), "x").unwrap();
        std::fs::create_dir_all(art.join("base")).unwrap();
        std::fs::write(art.join("base/b.png"), "x").unwrap();
        let outside = t.path().join("scen/a.json");
        let sc = scenario_with_baseline(outside.clone(), "b.png");
        // --baselines inside the artifacts directory
        let err = prepare_artifacts(&art, std::slice::from_ref(&sc), Some(&art.join("base")))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // the artifacts directory itself, and a spelling with `..`
        let err = prepare_artifacts(&art, std::slice::from_ref(&sc), Some(&art)).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        let sneaky = t.path().join("scen/../art/base");
        let err = prepare_artifacts(&art, std::slice::from_ref(&sc), Some(&sneaky)).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // an absolute baseline inside, even though nothing was written there yet
        let abs = art.join("new/c.png");
        let sc_abs = scenario_with_baseline(outside.clone(), abs.to_str().unwrap());
        let err = prepare_artifacts(&art, &[sc_abs], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // a baseline next to a scenario file that is inside the artifacts directory
        let inside = scenario_with_baseline(art.join("s.json"), "b.png");
        let err = prepare_artifacts(&art, &[inside], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        // nothing was deleted
        assert!(art.join("stale.txt").is_file());
        assert!(art.join("base/b.png").is_file());
        // a new artifacts directory is refused too, and not created
        let fresh = t.path().join("fresh");
        let sc_fresh =
            scenario_with_baseline(outside.clone(), fresh.join("b.png").to_str().unwrap());
        let err = prepare_artifacts(&fresh, &[sc_fresh], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        assert!(!fresh.exists());
        // baselines elsewhere (or merely sharing a name prefix) are fine and survive
        let keep = t.path().join("art-baselines");
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("b.png"), "x").unwrap();
        prepare_artifacts(&art, &[sc], Some(&keep)).unwrap();
        assert!(!art.join("stale.txt").exists());
        assert!(keep.join("b.png").is_file());
    }

    #[test]
    fn resolve_lenient_follows_symlinks_and_dotdot() {
        let t = tempfile::tempdir().unwrap();
        let real = t.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, t.path().join("link")).unwrap();
        let a = resolve_lenient(&t.path().join("link/new/x.png"));
        let b = resolve_lenient(&t.path().join("real/other/../new/x.png"));
        assert_eq!(a, b);
        assert!(a.starts_with(resolve_lenient(&real)));
    }

    #[test]
    fn resolve_lenient_resolves_dotdot_after_a_symlink_through_the_target() {
        // /t/link -> /t/real/sub, so /t/link/../art is /t/real/art, not /t/art
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("real/sub")).unwrap();
        std::os::unix::fs::symlink(root.join("real/sub"), root.join("link")).unwrap();
        assert_eq!(
            resolve_lenient(&root.join("link/../art/x.png")),
            root.join("real/art/x.png")
        );
        // below a part that does not exist yet the rest is lexical
        assert_eq!(
            resolve_lenient(&root.join("link/../new/deeper/../x.png")),
            root.join("real/new/x.png")
        );
        assert_eq!(
            resolve_lenient(&root.join("missing/../real/./sub")),
            root.join("real/sub")
        );
        // a `..` below a missing part that lands on the link
        assert_eq!(
            resolve_lenient(&root.join("missing/../link/x.png")),
            root.join("real/sub/x.png")
        );
        // and the protection that rests on it: this baseline is inside the artifacts directory
        let art = root.join("real/art");
        prepare_artifacts(&art, &[], None).unwrap();
        std::fs::write(art.join("keep.png"), "x").unwrap();
        let sneaky = scenario_with_baseline(
            root.join("scen/a.json"),
            root.join("link/../art/x.png").to_str().unwrap(),
        );
        let err = prepare_artifacts(&art, &[sneaky], None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Usage);
        assert!(art.join("keep.png").is_file());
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
        let mut c = cli(&["inspect", "frame", "--output", "f.png"]);
        resolve_outputs(&mut c.command, dir);
        match c.command {
            Command::Inspect {
                what: InspectCommand::Frame { output },
            } => assert_eq!(output, Some(PathBuf::from("/art/s/f.png"))),
            c => panic!("{c:?}"),
        }
        let mut c = cli(&["inspect", "frame", "--output", "/abs/f.png"]);
        resolve_outputs(&mut c.command, dir);
        match c.command {
            Command::Inspect {
                what: InspectCommand::Frame { output },
            } => assert_eq!(output, Some(PathBuf::from("/abs/f.png"))),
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

    /// Run a scenario `s` whose work is `work`; the second value says whether `stop` was called.
    fn run_with(
        t: &Path,
        deadline_ms: u64,
        work: impl FnOnce(&Setup, &mut Work),
    ) -> (Outcome, bool) {
        run_with_intr(t, deadline_ms, Interrupt::quiet(), work)
    }

    fn run_with_intr(
        t: &Path,
        deadline_ms: u64,
        intr: Interrupt,
        work: impl FnOnce(&Setup, &mut Work),
    ) -> (Outcome, bool) {
        let env = RunEnv {
            baselines: None,
            update: false,
            deadline: Deadline::after_ms(deadline_ms),
            known: RefCell::new(HashMap::new()),
            intr,
        };
        let sc = scenario_in(t.join("s.json"));
        let paths = SessionPaths::new(&t.join("sessions"), "sess");
        let stopped = std::cell::Cell::new(false);
        let out = run_scenario_with(&sc, "sess", &t.join("art"), &env, &paths, work, |_| {
            stopped.set(true);
            Ok(())
        });
        (out, stopped.get())
    }

    fn code_of(o: &Outcome) -> ErrorCode {
        o.failure.as_ref().unwrap().error.code
    }

    #[test]
    fn a_panic_ends_the_scenario_with_an_internal_error_and_still_stops_the_session() {
        let t = tempfile::tempdir().unwrap();
        let (out, stopped) = run_with(t.path(), 60_000, |_, w| {
            w.owned = true;
            w.at = (Some(2), "run");
            w.p.steps = 3;
            panic!("boom");
        });
        assert!(stopped, "the session this run started must be stopped");
        assert_eq!(out.status, Status::Error);
        assert_eq!(out.steps, 3);
        let f = out.failure.as_ref().unwrap();
        assert_eq!((f.step, f.action), (Some(2), "run"));
        assert_eq!(f.error.code, ErrorCode::Internal);
        assert!(f.error.message.contains("boom"), "{}", f.error.message);
        // the run goes on: the next scenario is run as usual
        let (next, _) = run_with(t.path(), 60_000, |_, w| w.owned = true);
        assert_eq!(next.status, Status::Passed);
    }

    #[test]
    fn a_session_this_run_did_not_start_is_neither_stopped_nor_read() {
        let t = tempfile::tempdir().unwrap();
        let log = |s: &Setup| {
            std::fs::create_dir_all(&s.paths.dir).unwrap();
            std::fs::create_dir_all(s.dir).unwrap();
            std::fs::write(s.paths.dir.join("app.stdout.log"), "someone else's output").unwrap();
        };
        let session_exists = || CliError::new(ErrorCode::SessionExists, "taken");
        let (out, stopped) = run_with(t.path(), 60_000, |s, w| {
            log(s);
            // `launch` lost the race for the session name
            w.owned = false;
            w.p.fail(None, "launch", session_exists());
        });
        assert!(!stopped);
        assert_eq!(out.status, Status::Error);
        assert_eq!(code_of(&out), ErrorCode::SessionExists);
        assert!(!out.artifacts.join("app.stdout.log").exists());
        // a session of ours that did not pass has its logs copied, then is stopped
        let (out, stopped) = run_with(t.path(), 60_000, |s, w| {
            log(s);
            w.owned = true;
            w.p.fail(
                None,
                "launch",
                CliError::new(ErrorCode::AppStartFailed, "x"),
            );
        });
        assert!(stopped);
        assert!(out.artifacts.join("app.stdout.log").is_file());
    }

    #[test]
    fn a_scenario_cut_short_by_the_run_deadline_is_a_timeout_error() {
        let t = tempfile::tempdir().unwrap();
        let mismatch = || CliError::new(ErrorCode::ImageMismatch, "7 pixels differ");
        // the deadline is gone and the screenshot did not match: not trustworthy
        let (out, stopped) = run_with(t.path(), 0, |_, w| {
            w.owned = true;
            w.p.steps = 1;
            w.p.fail(Some(0), "expect_screenshot", mismatch());
        });
        assert!(stopped);
        assert!(out.deadline_hit);
        assert_eq!(out.status, Status::Error);
        let f = out.failure.as_ref().unwrap();
        assert_eq!((f.step, f.action), (Some(0), "expect_screenshot"));
        assert_eq!(f.error.code, ErrorCode::Timeout);
        let d = f.error.details.as_ref().unwrap();
        assert_eq!(d["timeout_ms"], 0);
        assert_eq!(d["cut_short"]["code"], "image_mismatch");
        assert_eq!(d["cut_short"]["message"], "7 pixels differ");
        // with time left the mismatch stays a failure
        let (out, _) = run_with(t.path(), 60_000, |_, w| {
            w.p.fail(Some(0), "expect_screenshot", mismatch());
        });
        assert!(!out.deadline_hit);
        assert_eq!(out.status, Status::Failed);
        assert_eq!(code_of(&out), ErrorCode::ImageMismatch);
        // a scenario that passed is not touched by the deadline
        let (out, _) = run_with(t.path(), 0, |_, _| {});
        assert!(!out.deadline_hit);
        assert_eq!(out.status, Status::Passed);
        // a timeout stays as it is
        let (out, _) = run_with(t.path(), 0, |_, w| {
            w.p.fail(Some(1), "run", CliError::new(ErrorCode::Timeout, "slow"));
        });
        assert_eq!(out.failure.as_ref().unwrap().error.message, "slow");
    }

    #[test]
    fn a_conflict_error_says_who_set_the_baseline() {
        let paths = ShotPaths::new(PathBuf::from("/b/shared.png"), Path::new("/art/s"), 3);
        let prev = KnownBaseline {
            image: Image {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            },
            scenario: "first".into(),
            step: 1,
        };
        let opts = diff::Options::default();
        let now = Image {
            width: 1,
            height: 1,
            rgba: vec![9, 0, 0, 255],
        };
        let c = diff::compare(&prev.image, &now, &opts);
        let e = baseline_conflict(&paths, &prev, &c, &opts, None);
        assert_eq!(e.code, ErrorCode::ImageMismatch);
        assert!(
            e.message.contains("step 1 of scenario 'first'"),
            "{}",
            e.message
        );
        let d = e.details.unwrap();
        assert_eq!(d["reason"], "baseline_conflict");
        assert_eq!(d["set_by"], json!({"scenario": "first", "step": 1}));
        assert_eq!(d["baseline"], "/b/shared.png");
        assert_eq!(d["diff_pixels"], 1);
        assert_eq!(d["actual"], "/art/s/3-shared.actual.png");
    }

    /// An `Interrupt` that has received `sig`, as the handlers would have left it.
    fn signalled(sig: i32) -> Interrupt {
        let i = Interrupt::quiet();
        i.signal
            .store(usize::try_from(sig).unwrap(), Ordering::SeqCst);
        i.first.store(true, Ordering::SeqCst);
        i
    }

    #[test]
    fn a_scenario_cut_short_by_a_signal_is_an_interrupted_error() {
        let t = tempfile::tempdir().unwrap();
        // the step had an error of its own (the session went away under it): kept as cut_short
        let gone = || CliError::new(ErrorCode::SessionNotFound, "no such session");
        let (out, stopped) = run_with_intr(t.path(), 60_000, signalled(libc::SIGTERM), |_, w| {
            w.owned = true;
            w.p.steps = 2;
            w.p.fail(Some(1), "wait", gone());
        });
        assert!(stopped, "nothing stopped it before, so this thread does");
        assert_eq!(out.status, Status::Error);
        let f = out.failure.as_ref().unwrap();
        assert_eq!((f.step, f.action), (Some(1), "wait"));
        assert_eq!(f.error.code, ErrorCode::Interrupted);
        assert_eq!(f.error.message, "interrupted by SIGTERM");
        let d = f.error.details.as_ref().unwrap();
        assert_eq!(d["signal"], "SIGTERM");
        assert_eq!(d["cut_short"]["code"], "session_not_found");
        // a failed scenario becomes an error too, and the step's own error is not lost
        let mismatch = CliError::new(ErrorCode::ExpectMismatch, "m");
        let (out, _) = run_with_intr(t.path(), 60_000, signalled(libc::SIGINT), |_, w| {
            w.p.fail(Some(0), "run", mismatch);
        });
        assert_eq!(out.status, Status::Error);
        let d = out.failure.as_ref().unwrap().error.details.clone().unwrap();
        assert_eq!(d["signal"], "SIGINT");
        assert_eq!(d["cut_short"]["code"], "expect_mismatch");
        // an interrupted step (no error of its own) is not wrapped again
        let (out, _) = run_with_intr(t.path(), 60_000, signalled(libc::SIGHUP), |_, w| {
            w.p.fail(Some(0), "sleep_ms", interrupted_error(libc::SIGHUP, None));
        });
        let d = out.failure.as_ref().unwrap().error.details.clone().unwrap();
        assert_eq!(d, json!({"signal": "SIGHUP"}));
        // a scenario that passed stays passed
        let (out, _) = run_with_intr(t.path(), 60_000, signalled(libc::SIGINT), |_, _| {});
        assert_eq!(out.status, Status::Passed);
        assert!(out.failure.is_none());
    }

    #[test]
    fn the_watcher_having_stopped_the_session_leaves_nothing_to_stop() {
        let t = tempfile::tempdir().unwrap();
        let intr = signalled(libc::SIGTERM);
        intr.slot.lock().unwrap().stopped_by_watcher = true;
        let (out, stopped) = run_with_intr(t.path(), 60_000, intr, |_, w| {
            w.owned = true;
            w.p.fail(Some(0), "wait", CliError::new(ErrorCode::Timeout, "t"));
        });
        assert!(!stopped);
        assert_eq!(code_of(&out), ErrorCode::Interrupted);
    }

    #[test]
    fn the_signal_is_checked_and_named() {
        let quiet = Interrupt::quiet();
        assert_eq!(quiet.received(), None);
        assert!(quiet.check().is_ok());
        let i = signalled(libc::SIGHUP);
        assert_eq!(i.received(), Some(libc::SIGHUP));
        let e = i.check().unwrap_err();
        assert_eq!(e.code, ErrorCode::Interrupted);
        assert_eq!(e.message, "interrupted by SIGHUP");
        assert_eq!(signal_name(libc::SIGINT), "SIGINT");
        assert_eq!(signal_name(libc::SIGTERM), "SIGTERM");
    }

    #[test]
    fn the_top_level_order_is_interrupted_timeout_test_error_test_failed_ok() {
        let tally = Tally {
            failed: 1,
            errors: 1,
            skipped: 2,
            total: 5,
        };
        let go =
            |timeout, signal| verdict(Map::new(), &tally, timeout, signal, "h".into()).unwrap_err();
        let e = go(Some(100), Some(libc::SIGTERM));
        assert_eq!(e.code, ErrorCode::Interrupted);
        assert_eq!(
            e.message,
            "interrupted by SIGTERM (2 of 5 scenarios were not run)"
        );
        assert_eq!(e.details, Some(json!({})));
        assert_eq!(go(Some(100), None).code, ErrorCode::Timeout);
        assert_eq!(go(None, None).code, ErrorCode::TestError);
        let no_errors = Tally { errors: 0, ..tally };
        let e = verdict(Map::new(), &no_errors, None, None, "h".into()).unwrap_err();
        assert_eq!(e.code, ErrorCode::TestFailed);
        let clean = Tally {
            failed: 0,
            errors: 0,
            skipped: 0,
            total: 5,
        };
        assert!(verdict(Map::new(), &clean, None, None, "h".into()).is_ok());
        // even a clean run is interrupted by a signal that arrived before the result was made
        let e = verdict(Map::new(), &clean, None, Some(libc::SIGINT), "h".into()).unwrap_err();
        assert_eq!(e.code, ErrorCode::Interrupted);
    }

    /// A scenario that launches `program` (with `--cwd` when `cwd` is given).
    fn scenario_launching(cwd: Option<&Path>, program: &str) -> Scenario {
        let mut launch = Vec::new();
        if let Some(c) = cwd {
            launch.extend(["--cwd".to_string(), c.display().to_string()]);
        }
        launch.extend(["--".to_string(), program.to_string()]);
        Scenario {
            name: "app".into(),
            file: PathBuf::from("/nowhere/app.json"),
            launch,
            steps: vec![],
        }
    }

    #[test]
    fn the_application_may_not_live_in_the_artifacts_directory() {
        let t = tempfile::tempdir().unwrap();
        let art = t.path().join("art");
        prepare_artifacts(&art, &[], None).unwrap();
        std::fs::write(art.join("stale.txt"), "x").unwrap();
        std::fs::create_dir_all(art.join("sub")).unwrap();
        let outside = t.path().join("elsewhere");
        std::fs::create_dir(&outside).unwrap();
        let refused = |sc: Scenario| {
            let e = prepare_artifacts(&art, &[sc], None).unwrap_err();
            assert_eq!(e.code, ErrorCode::Usage);
            assert_eq!(e.details.as_ref().unwrap()["path"], json!(art));
            assert!(e.message.contains("scenario 'app'"), "{}", e.message);
            assert!(art.join("stale.txt").is_file(), "nothing is deleted");
            assert!(art.join(MARKER).is_file());
        };
        // the working directory: inside, and the directory itself
        refused(scenario_launching(Some(&art.join("sub")), "app"));
        refused(scenario_launching(Some(&art), "app"));
        // a spelling with `..`
        refused(scenario_launching(Some(&outside.join("../art/sub")), "app"));
        // the program path, resolved against the working directory
        refused(scenario_launching(Some(&art), "./x/app"));
        let abs = art.join("bin/app");
        refused(scenario_launching(Some(&outside), abs.to_str().unwrap()));
        refused(scenario_launching(Some(&outside), "../art/sub/app"));
        // a bare name is looked up in PATH, whatever the directory holds
        std::fs::write(art.join("app"), "x").unwrap();
        prepare_artifacts(&art, &[scenario_launching(Some(&outside), "app")], None).unwrap();
        // a program path and a working directory outside are fine; the stale file is cleared then
        std::fs::write(art.join("stale.txt"), "x").unwrap();
        let sc = scenario_launching(Some(&outside), "./app");
        prepare_artifacts(&art, &[sc], None).unwrap();
        assert!(!art.join("stale.txt").exists());
        // a refusal creates nothing
        let fresh = t.path().join("fresh");
        let e = prepare_artifacts(&fresh, &[scenario_launching(Some(&fresh), "app")], None)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        assert!(!fresh.exists());
        // a scenario whose launch does not parse (the unit-test helpers') is not checked
        prepare_artifacts(&art, &[scenario_in(outside.join("s.json"))], None).unwrap();
    }

    #[test]
    fn a_session_after_a_launch_panic_is_ours_only_if_this_process_made_the_directory() {
        let t = tempfile::tempdir().unwrap();
        let panicked = LaunchFailure {
            error: CliError::internal("internal panic"),
            panicked: true,
        };
        let failed = LaunchFailure {
            error: CliError::internal("x"),
            panicked: false,
        };
        // somebody else's directory (or none yet): not ours
        let theirs = SessionPaths::new(t.path(), "theirs");
        assert!(!owns_after_panic(&panicked, &theirs));
        std::fs::create_dir_all(&theirs.dir).unwrap();
        assert!(!owns_after_panic(&panicked, &theirs));
        // one that `launch` created before it panicked: ours
        let mine = SessionPaths::new(t.path(), "mine");
        mine.create_session_dir().unwrap();
        assert!(owns_after_panic(&panicked, &mine));
        // a launch that failed without panicking cleaned up after itself
        assert!(!owns_after_panic(&failed, &mine));
        // a record that was forgotten does not make the directory ours
        mine.forget_created();
        assert!(!owns_after_panic(&panicked, &mine));
    }
}
