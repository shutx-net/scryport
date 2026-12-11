//! Client side of `inspect state|tree|node|metrics|frame` and `wait frames` (doc/phase2.md §7.1,
//! doc/phase5.md §7.1).
//!
//! The supervisor does the work (it owns the Debug Adapter connection). This module checks what
//! needs no session (the pointer syntax, the `--output` directory), asks for the adapter's
//! result and then applies `--pointer` and `--output` to it.
use super::args::InspectCommand;
use super::error::CliError;
use super::{Ctx, absolute, lifecycle};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub fn run(ctx: &Ctx, what: &InspectCommand) -> Result<Map<String, Value>, CliError> {
    match what {
        InspectCommand::State { pointer, output } => {
            if let Some(p) = pointer {
                check_pointer(p)?;
            }
            let out = output.as_deref().map(output_path).transpose()?;
            let mut result = lifecycle::call_session(ctx, "inspect_state", json!({}))?;
            if let Some(p) = pointer {
                result = apply_pointer(result, p)?;
            }
            finish(result, out.as_deref(), false)
        }
        InspectCommand::Tree {
            root,
            depth,
            limit,
            type_,
            label,
            output,
        } => {
            let out = output.as_deref().map(output_path).transpose()?;
            let args = tree_args(
                root.as_deref(),
                *depth,
                *limit,
                type_.as_deref(),
                label.as_deref(),
            );
            let result = lifecycle::call_session(ctx, "inspect_tree", args)?;
            finish(result, out.as_deref(), true)
        }
        InspectCommand::Node { id } => {
            lifecycle::call_session(ctx, "inspect_node", json!({"id": id}))
        }
        InspectCommand::Metrics => lifecycle::call_session(ctx, "inspect_metrics", json!({})),
        InspectCommand::Frame { output } => {
            let out = output.as_deref().map(output_path).transpose()?;
            lifecycle::call_session(ctx, "inspect_frame", json!({"output": out}))
        }
        InspectCommand::Log { since, level, tail } => lifecycle::call_session(
            ctx,
            "inspect_log",
            json!({"since": since, "level": level.as_str(), "tail": tail}),
        ),
    }
}

pub fn wait_frames(ctx: &Ctx, count: u32) -> Result<Map<String, Value>, CliError> {
    lifecycle::call_session(ctx, "wait_frames", json!({"count": count}))
}

/// The `Scene.getTree` parameters: only what was given (`limit` always has a value).
fn tree_args(
    root: Option<&str>,
    depth: Option<u32>,
    limit: u32,
    type_: Option<&str>,
    label: Option<&str>,
) -> Value {
    let mut m = Map::new();
    if let Some(r) = root {
        m.insert("root".into(), json!(r));
    }
    if let Some(d) = depth {
        m.insert("depth".into(), json!(d));
    }
    m.insert("limit".into(), json!(limit));
    if let Some(t) = type_ {
        m.insert("type".into(), json!(t));
    }
    if let Some(l) = label {
        m.insert("label".into(), json!(l));
    }
    Value::Object(m)
}

/// RFC 6901: a pointer is empty (the whole document) or starts with `/`.
pub(super) fn check_pointer(p: &str) -> Result<(), CliError> {
    if p.is_empty() || p.starts_with('/') {
        return Ok(());
    }
    Err(CliError::usage(format!(
        "invalid --pointer '{p}': a JSON Pointer is empty or starts with '/'"
    ))
    .hint("example: --pointer /camera/yaw"))
}

/// Replace `state` by the value at `pointer`: the result becomes `{frame, state}`.
fn apply_pointer(
    result: Map<String, Value>,
    pointer: &str,
) -> Result<Map<String, Value>, CliError> {
    let frame = result.get("frame").cloned().unwrap_or(Value::Null);
    let picked = result
        .get("state")
        .unwrap_or(&Value::Null)
        .pointer(pointer)
        .cloned();
    match picked {
        Some(v) => {
            let mut m = Map::new();
            m.insert("frame".into(), frame);
            m.insert("state".into(), v);
            Ok(m)
        }
        None => Err(CliError::usage(format!(
            "the pointer '{pointer}' does not resolve in the state"
        ))
        .hint("print the state without --pointer to see its shape")
        .details(json!({"pointer": pointer, "frame": frame}))),
    }
}

/// The absolute `--output` path. The directory must exist: nothing is created.
fn output_path(p: &Path) -> Result<PathBuf, CliError> {
    let path = absolute(p)?;
    if path.is_dir() {
        return Err(CliError::usage(format!(
            "--output {} is a directory",
            path.display()
        )));
    }
    if let Some(parent) = path.parent()
        && !parent.is_dir()
    {
        return Err(CliError::usage(format!(
            "the directory {} does not exist",
            parent.display()
        )));
    }
    Ok(path)
}

/// Print `result`, or with `output` write it to the file and print only a summary.
fn finish(
    result: Map<String, Value>,
    output: Option<&Path>,
    tree: bool,
) -> Result<Map<String, Value>, CliError> {
    let Some(path) = output else {
        return Ok(result);
    };
    let summary = summarize(&result, path, tree);
    // The file holds exactly what stdout would have carried.
    let mut full = Map::new();
    full.insert("ok".into(), Value::Bool(true));
    full.extend(result);
    let mut line = serde_json::to_vec(&Value::Object(full))
        .map_err(|e| CliError::internal(format!("cannot encode the result: {e}")))?;
    line.push(b'\n');
    std::fs::write(path, line)
        .map_err(|e| CliError::internal(format!("cannot write {}: {e}", path.display())))?;
    Ok(summary)
}

fn summarize(result: &Map<String, Value>, path: &Path, tree: bool) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("path".into(), json!(path));
    m.insert(
        "frame".into(),
        result.get("frame").cloned().unwrap_or(Value::Null),
    );
    if tree {
        let nodes = result
            .get("nodes")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        m.insert("node_count".into(), json!(nodes));
        m.insert(
            "truncated".into(),
            result.get("truncated").cloned().unwrap_or(json!(false)),
        );
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::error::ErrorCode;

    fn obj(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn pointer_syntax() {
        assert!(check_pointer("").is_ok());
        assert!(check_pointer("/").is_ok());
        assert!(check_pointer("/a/b~1c").is_ok());
        for bad in ["a", "a/b", " /a", "#/a"] {
            let e = check_pointer(bad).unwrap_err();
            assert_eq!(e.code, ErrorCode::Usage, "{bad}");
        }
    }

    #[test]
    fn pointer_picks_a_part_of_the_state() {
        let r = obj(json!({"frame": 7, "state": {"a": {"b": [10, 20]}, "": 1, "x/y": 2}}));
        let p = |ptr: &str| apply_pointer(r.clone(), ptr).map(|m| m["state"].clone());
        assert_eq!(p("/a/b/1").unwrap(), json!(20));
        assert_eq!(p("/a").unwrap(), json!({"b": [10, 20]}));
        assert_eq!(p("/x~1y").unwrap(), json!(2));
        assert_eq!(p("/").unwrap(), json!(1));
        assert_eq!(p("").unwrap(), r["state"]);
        let m = apply_pointer(r.clone(), "/a/b/0").unwrap();
        assert_eq!(m.keys().collect::<Vec<_>>(), ["frame", "state"]);
        assert_eq!(m["frame"], 7);
    }

    #[test]
    fn unresolved_pointer_is_a_usage_error_with_the_frame() {
        let r = obj(json!({"frame": 9, "state": {"a": 1}}));
        for ptr in ["/nope", "/a/b", "/a/0"] {
            let e = apply_pointer(r.clone(), ptr).unwrap_err();
            assert_eq!(e.code, ErrorCode::Usage, "{ptr}");
            assert_eq!(e.details, Some(json!({"pointer": ptr, "frame": 9})));
        }
    }

    #[test]
    fn tree_args_carry_only_what_was_given() {
        assert_eq!(
            tree_args(None, None, 200, None, None),
            json!({"limit": 200})
        );
        assert_eq!(
            tree_args(Some("r"), Some(2), 5, Some("item"), Some("x")),
            json!({"root": "r", "depth": 2, "limit": 5, "type": "item", "label": "x"})
        );
    }

    #[test]
    fn output_needs_an_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let ok = output_path(&dir.path().join("a.json")).unwrap();
        assert_eq!(ok, dir.path().join("a.json"));
        let e = output_path(&dir.path().join("missing/a.json")).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        let e = output_path(dir.path()).unwrap_err();
        assert_eq!(e.code, ErrorCode::Usage);
        // A relative path is made absolute against the working directory.
        let rel = output_path(Path::new("rel.json")).unwrap();
        assert!(rel.is_absolute());
        assert!(rel.ends_with("rel.json"));
    }

    #[test]
    fn output_writes_the_full_result_and_summarizes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tree.json");
        let result =
            obj(json!({"frame": 4, "nodes": [{"id": "a"}, {"id": "b"}], "truncated": true}));
        let s = finish(result.clone(), Some(&path), true).unwrap();
        assert_eq!(
            Value::Object(s),
            json!({"path": path, "frame": 4, "node_count": 2, "truncated": true})
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.matches('\n').count(), 1);
        assert!(text.ends_with('\n'));
        let mut full = Map::new();
        full.insert("ok".into(), Value::Bool(true));
        full.extend(result);
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            Value::Object(full)
        );
        assert!(text.starts_with("{\"ok\":true,\"frame\":4"));
    }

    #[test]
    fn state_summary_has_no_node_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        let result = obj(json!({"frame": 1, "state": {"k": 1}}));
        let s = finish(result, Some(&path), false).unwrap();
        assert_eq!(Value::Object(s), json!({"path": path, "frame": 1}));
    }

    #[test]
    fn without_output_the_result_is_unchanged() {
        let result = obj(json!({"frame": 1, "state": {}}));
        assert_eq!(finish(result.clone(), None, false).unwrap(), result);
    }

    #[test]
    fn unwritable_output_is_internal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone").join("x.json");
        let e = finish(obj(json!({"frame": 1})), Some(&path), false).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }
}
