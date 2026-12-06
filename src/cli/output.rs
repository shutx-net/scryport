use super::error::{CliError, ErrorCode};
use serde_json::{Map, Value};
use std::fmt::Display;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

pub fn is_verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// Diagnostic output; stderr only when `--verbose` is set.
///
/// The only CLI stderr writer: `clippy::print_stderr` and clippy.toml enforce this (spec §7.1).
#[expect(
    clippy::print_stderr,
    reason = "--verbose diagnostics are the only CLI stderr output (spec §7.1)"
)]
pub fn verbose(msg: impl Display) {
    if is_verbose() {
        eprintln!("scryport: {msg}");
    }
}

/// Build the success envelope with `ok` first.
pub fn ok_envelope(fields: Map<String, Value>) -> Value {
    let mut m = Map::new();
    m.insert("ok".into(), Value::Bool(true));
    m.extend(fields);
    Value::Object(m)
}

/// The only stdout writer; `[workspace.lints]` and clippy.toml reject every other one (spec §7.1).
#[expect(
    clippy::disallowed_methods,
    reason = "the single stdout writer (spec §7.1)"
)]
fn write_line(v: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{v}");
    let _ = out.flush();
}

/// Print the single JSON result line and return the process exit code.
pub fn emit(result: Result<Map<String, Value>, CliError>) -> i32 {
    match result {
        Ok(fields) => {
            write_line(&ok_envelope(fields));
            0
        }
        Err(e) => {
            write_line(&e.to_json());
            e.code.exit_code()
        }
    }
}

/// Exit code for a response relayed from the supervisor.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "used only by emit_raw (not wired in yet) and unit tests"
    )
)]
pub fn exit_code_for(v: &Value) -> i32 {
    match v.get("ok").and_then(Value::as_bool) {
        Some(true) if v.is_object() => 0,
        Some(false) => CliError::from_json(v).map_or(1, |e| e.code.exit_code()),
        _ => ErrorCode::Internal.exit_code(),
    }
}

/// Relay a supervisor response verbatim. Malformed responses become `internal`.
#[expect(
    dead_code,
    reason = "verbatim relay of a supervisor response; not wired into any command yet"
)]
pub fn emit_raw(v: &Value) -> i32 {
    let valid = match v.get("ok").and_then(Value::as_bool) {
        Some(true) => v.is_object(),
        Some(false) => CliError::from_json(v).is_some(),
        None => false,
    };
    if valid {
        write_line(v);
        exit_code_for(v)
    } else {
        emit(Err(CliError::internal(
            "malformed response from supervisor",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ok_envelope_puts_ok_first() {
        let mut f = Map::new();
        f.insert("a".into(), json!(1));
        let v = ok_envelope(f);
        assert_eq!(v.to_string(), r#"{"ok":true,"a":1}"#);
    }

    #[test]
    fn exit_codes_for_raw() {
        assert_eq!(exit_code_for(&json!({"ok": true})), 0);
        assert_eq!(exit_code_for(&json!(5)), 1);
        assert_eq!(exit_code_for(&json!({"x": 1})), 1);
        let e = CliError::new(ErrorCode::AppNotRunning, "m").to_json();
        assert_eq!(exit_code_for(&e), 5);
    }
}
