//! `scryport mcp`, the MCP server (doc/phase4.md §5), driven over stdio.
//!
//! Covers the acceptance criteria P4-A1 (protocol eras, errors, stdout and stderr), P4-A3 (results
//! equal the CLI's), P4-A4 (an agent flow on the echo fixture through tools only) and P4-A5
//! (concurrency, cancellation, EOF). Every read from the server has a deadline, the server is
//! killed when its client value is dropped, and a test that starts sessions has a guard that
//! stops them, so that a failing test leaves nothing behind.
mod common;
mod p2_support;
mod p3_support;
mod p4_support;

use common::{Harness, echo_bin, path_str, procs_matching, wait_until};
use p3_support::artifacts_dir;
use p4_support::{McpClient, StopAll, base64_decode, run_cli, sessions, wait_for_session};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// How long a quick request may take to be answered (a child process starts and ends).
const FAST: Duration = Duration::from_secs(30);

const VERSIONS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// The 30 tools in the order of `scryport --help` (doc/phase4.md §5.5, doc/phase5.md §10.1).
const TOOLS: [&str; 30] = [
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

/// A runtime directory of its own, and a guard that stops every session in it when dropped.
struct World {
    h: Harness,
    _stop: StopAll,
}

impl World {
    fn new(tag: &str) -> World {
        let h = Harness::new(tag);
        let stop = StopAll(h.rt.path().to_path_buf());
        World { h, _stop: stop }
    }

    fn rt(&self) -> &Path {
        self.h.rt.path()
    }

    fn server(&self) -> McpClient {
        McpClient::start(self.rt(), &[])
    }

    /// No session is left in the runtime directory and no process has `marker` in its command line.
    fn assert_clean(&self, marker: &str) {
        assert_eq!(
            sessions(self.rt()),
            Vec::<String>::new(),
            "a session is left"
        );
        assert!(
            wait_until(Duration::from_secs(10), || procs_matching(marker)
                .is_empty()),
            "a process with {marker:?} is still running: {:?}",
            procs_matching(marker)
        );
    }
}

/// A client that numbers its requests and unwraps their results.
struct Agent {
    c: McpClient,
    next: i64,
}

impl Agent {
    fn new(c: McpClient) -> Agent {
        Agent { c, next: 1 }
    }

    /// Call a tool and return the `result` of the response (a JSON-RPC error fails the test).
    fn call(&mut self, tool: &str, args: Value) -> Value {
        let id = self.next;
        self.next += 1;
        self.c.call(id, tool, args);
        let r = self.c.response(id, FAST);
        assert!(r.get("error").is_none(), "{tool}: {r}");
        r["result"].clone()
    }

    /// Call a tool that must succeed; return its `structuredContent`.
    fn ok(&mut self, tool: &str, args: Value) -> Value {
        let r = self.call(tool, args.clone());
        assert_eq!(r["isError"], false, "{tool} {args}: {r}");
        assert_eq!(r["structuredContent"]["ok"], true, "{tool} {args}: {r}");
        assert_text_is_structured(&r);
        r["structuredContent"].clone()
    }

    /// Call a tool that must fail with `code`; return its `structuredContent`.
    fn fails(&mut self, tool: &str, args: Value, code: &str) -> Value {
        let r = self.call(tool, args.clone());
        assert_eq!(r["isError"], true, "{tool} {args}: {r}");
        assert_eq!(r["structuredContent"]["ok"], false, "{tool} {args}: {r}");
        assert_eq!(
            r["structuredContent"]["error"]["code"], code,
            "{tool} {args}: {r}"
        );
        assert_text_is_structured(&r);
        r["structuredContent"].clone()
    }
}

/// The first content item is the text of the JSON line, which parses to `structuredContent`.
fn assert_text_is_structured(result: &Value) {
    assert_eq!(result["content"][0]["type"], "text", "{result}");
    let text = result["content"][0]["text"].as_str().unwrap();
    let parsed: Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed, result["structuredContent"], "{result}");
}

fn error_code(response: &Value) -> i64 {
    response["error"]["code"]
        .as_i64()
        .unwrap_or_else(|| panic!("not an error response: {response}"))
}

/// A pattern for `wait window` that matches no title, unique to this test.
fn nomatch(h: &Harness) -> String {
    format!("zznomatch-{}", h.session)
}

#[test]
fn discovery_and_the_tool_list() {
    let w = World::new("mcp1");
    let mut c = w.server();
    c.request_modern(1, "server/discover", json!({}));
    let r = c.response(1, FAST);
    assert_eq!(r["jsonrpc"], "2.0");
    let result = &r["result"];
    assert_eq!(result["supportedVersions"], json!(VERSIONS));
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    assert!(
        result["instructions"]
            .as_str()
            .unwrap()
            .contains("scryport runs Linux X11"),
        "{result}"
    );
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 3_600_000);
    assert_eq!(result["cacheScope"], "public");
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"],
        json!({"name": "scryport", "version": "0.1.0"})
    );

    c.request_modern(2, "tools/list", json!({}));
    let first = c.response(2, FAST);
    let result = &first["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["ttlMs"], 3_600_000);
    assert_eq!(result["cacheScope"], "public");
    assert!(result.get("nextCursor").is_none(), "{result}");
    let tools = result["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, TOOLS);
    for t in tools {
        let schema = &t["inputSchema"];
        assert_eq!(schema["type"], "object", "{t}");
        assert_eq!(schema["additionalProperties"], false, "{t}");
        assert!(schema["properties"].is_object(), "{t}");
        assert!(schema["required"].is_array(), "{t}");
        assert!(
            t["description"].as_str().is_some_and(|d| !d.is_empty()),
            "{t}"
        );
        assert_eq!(t["annotations"]["openWorldHint"], false, "{t}");
    }

    // the list is the same every time
    c.request_modern(3, "tools/list", json!({"cursor": null}));
    let second = c.response(3, FAST);
    assert_eq!(first["result"], second["result"]);
    drop(c);
    assert_eq!(sessions(w.rt()), Vec::<String>::new());
}

#[test]
fn protocol_errors() {
    let w = World::new("mcp2");
    let mut c = w.server();

    c.send_raw("this is not json");
    let r = c.response(Value::Null, FAST);
    assert_eq!(error_code(&r), -32700, "{r}");

    c.send_raw(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#);
    let r = c.response(Value::Null, FAST);
    assert_eq!(error_code(&r), -32600, "{r}");

    // not a request: no method, a wrong jsonrpc, an id that is not a string or an integer
    c.send_raw(r#"{"jsonrpc":"2.0","id":4,"method":7}"#);
    assert_eq!(error_code(&c.response(4, FAST)), -32600);
    c.send_raw(r#"{"jsonrpc":"1.0","id":"x","method":"ping"}"#);
    assert_eq!(error_code(&c.response("x", FAST)), -32600);
    c.send_raw(r#"{"jsonrpc":"2.0","id":1.5,"method":"ping"}"#);
    assert_eq!(error_code(&c.response(Value::Null, FAST)), -32600);

    // an empty line is ignored; a response of the client too
    c.send_raw("");
    c.send_raw(r#"{"jsonrpc":"2.0","id":99,"result":{}}"#);

    // no `_meta` and no initialize
    c.request(5, "tools/list", json!({}));
    let r = c.response(5, FAST);
    assert_eq!(error_code(&r), -32602, "{r}");
    assert!(
        r["error"]["message"]
            .as_str()
            .unwrap()
            .contains("initialize"),
        "{r}"
    );

    // an unsupported version
    c.request(
        6,
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "1900-01-01",
                          "io.modelcontextprotocol/clientCapabilities": {}}}),
    );
    let r = c.response(6, FAST);
    assert_eq!(error_code(&r), -32022, "{r}");
    assert_eq!(r["error"]["data"]["supported"], json!(VERSIONS));
    assert_eq!(r["error"]["data"]["requested"], "1900-01-01");

    // a version without the capabilities
    c.request(
        7,
        "tools/list",
        json!({"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}}),
    );
    assert_eq!(error_code(&c.response(7, FAST)), -32602);

    c.request_modern(8, "no/such/method", json!({}));
    assert_eq!(error_code(&c.response(8, FAST)), -32601);
    for (i, method) in ["logging/setLevel", "resources/list", "prompts/list"]
        .iter()
        .enumerate()
    {
        c.request_modern(80 + i as i64, method, json!({}));
        assert_eq!(
            error_code(&c.response(80 + i as i64, FAST)),
            -32601,
            "{method}"
        );
    }

    c.call(9, "nope", json!({}));
    let r = c.response(9, FAST);
    assert_eq!(error_code(&r), -32602, "{r}");
    assert_eq!(r["error"]["message"], "Unknown tool: nope");

    c.call(10, "status", json!("x"));
    assert_eq!(error_code(&c.response(10, FAST)), -32602);
    c.request_modern(11, "tools/call", json!({"name": 5}));
    assert_eq!(error_code(&c.response(11, FAST)), -32602);
    c.request_modern(12, "tools/list", json!({"cursor": "next"}));
    assert_eq!(error_code(&c.response(12, FAST)), -32602);

    // a line over 16 MiB is dropped
    c.send_raw(&"x".repeat(16 * 1024 * 1024 + 1));
    let r = c.response(Value::Null, FAST);
    assert_eq!(error_code(&r), -32600, "{r}");

    // notifications get no response, whatever they are: the next response is the ping's
    c.notify("notifications/initialized", json!({}));
    c.notify("notifications/something-else", json!({"x": 1}));
    c.notify("tools/list", json!({}));
    c.notify("notifications/cancelled", json!({"requestId": "unknown"}));
    c.request_modern(13, "ping", json!({}));
    let r = c.response(13, FAST);
    assert_eq!(r["result"]["resultType"], "complete", "{r}");
    assert_eq!(
        c.pending(),
        Vec::<Value>::new(),
        "something was answered that must not be"
    );

    // the server went on through all of it
    c.close_stdin();
    let status = c
        .wait_exit(Duration::from_secs(10))
        .expect("the server ended");
    assert_eq!(status.code(), Some(0));
    assert_eq!(c.stderr(), "");
    assert_eq!(c.leftover(), Vec::<Value>::new());
}

#[test]
fn legacy_clients_use_initialize() {
    let w = World::new("mcp3");
    let mut c = w.server();
    // before initialize, only ping works
    c.request(1, "ping", json!({}));
    assert_eq!(c.response(1, FAST)["result"], json!({}));

    c.request(
        2,
        "initialize",
        json!({"protocolVersion": "2025-06-18", "capabilities": {},
               "clientInfo": {"name": "t", "version": "1"}}),
    );
    let r = c.response(2, FAST);
    let result = &r["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(
        result["serverInfo"],
        json!({"name": "scryport", "version": "0.1.0"})
    );
    assert!(result["capabilities"]["tools"].is_object(), "{result}");
    assert!(result["instructions"].is_string());
    assert!(result.get("resultType").is_none(), "{result}");
    assert!(result.get("_meta").is_none(), "{result}");

    c.notify("notifications/initialized", json!({}));
    // no `_meta` any more; no modern fields in the results
    c.request(3, "tools/list", json!({}));
    let r = c.response(3, FAST);
    assert_eq!(r["result"]["tools"].as_array().unwrap().len(), 30, "{r}");
    for key in ["resultType", "ttlMs", "cacheScope", "_meta"] {
        assert!(r["result"].get(key).is_none(), "{key} in {r}");
    }
    c.request(4, "tools/call", json!({"name": "version", "arguments": {}}));
    let r = c.response(4, FAST);
    assert_eq!(r["result"]["isError"], false, "{r}");
    assert_eq!(r["result"]["structuredContent"]["ok"], true);
    for key in ["resultType", "_meta"] {
        assert!(r["result"].get(key).is_none(), "{key} in {r}");
    }
    c.request(5, "ping", json!({}));
    assert_eq!(c.response(5, FAST)["result"], json!({}));

    // a version the server does not know is answered with the latest legacy one
    c.request(
        6,
        "initialize",
        json!({"protocolVersion": "1999-01-01", "capabilities": {}, "clientInfo": {}}),
    );
    assert_eq!(
        c.response(6, FAST)["result"]["protocolVersion"],
        "2025-11-25"
    );
    // so is the modern version, which has no initialize
    c.request(
        7,
        "initialize",
        json!({"protocolVersion": "2026-07-28", "capabilities": {}}),
    );
    assert_eq!(
        c.response(7, FAST)["result"]["protocolVersion"],
        "2025-11-25"
    );
    // a request with the modern `_meta` is still served as modern
    c.request_modern(8, "tools/list", json!({}));
    assert_eq!(c.response(8, FAST)["result"]["resultType"], "complete");
}

#[test]
fn results_equal_the_cli_output() {
    let w = World::new("mcp4");
    let mut a = Agent::new(w.server());

    let (line, json) = run_cli(w.rt(), &["version"]);
    let r = a.call("version", json!({}));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["content"], json!([{"type": "text", "text": line}]));
    assert_eq!(r["structuredContent"], json);
    assert_eq!(r["resultType"], "complete");
    assert_eq!(
        r["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "scryport"
    );

    // a failing command: the same line, isError true
    let missing = format!("missing-{}", w.h.session);
    let (line, json) = run_cli(w.rt(), &["--session", &missing, "status"]);
    assert_eq!(json["error"]["code"], "session_not_found");
    let r = a.call("status", json!({"session": missing}));
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["content"], json!([{"type": "text", "text": line}]));
    assert_eq!(r["structuredContent"], json);

    // sessions has no session argument
    let (line, json) = run_cli(w.rt(), &["sessions"]);
    let r = a.call("sessions", json!({}));
    assert_eq!(r["content"][0]["text"], line);
    assert_eq!(r["structuredContent"], json);
    let r = a.call("sessions", json!({"session": "x"}));
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["error"]["code"], "usage");

    // a mistake the CLI finds (a value out of range) is the CLI's usage error
    let (_, json) = run_cli(w.rt(), &["--session", &missing, "scroll", "--", "sideways"]);
    assert_eq!(json["error"]["code"], "usage");
    let r = a.call(
        "scroll",
        json!({"session": missing, "direction": "sideways"}),
    );
    assert_eq!(r["isError"], true, "{r}");
    assert_eq!(r["structuredContent"]["error"]["code"], "usage");
    assert_eq!(
        r["structuredContent"]["error"]["message"],
        json["error"]["message"]
    );

    // arguments are optional
    a.c.request_modern(500, "tools/call", json!({"name": "version"}));
    let r = a.c.response(500, FAST);
    assert_eq!(r["result"]["isError"], false, "{r}");
}

#[test]
fn an_agent_drives_the_echo_fixture_with_tools_only() {
    let w = World::new("mcp5");
    let session = w.h.session.clone();
    let marker = format!("mcpflow-{session}");
    let echo = echo_bin();
    let dir = tempfile::Builder::new()
        .prefix("spmcp")
        .tempdir_in("/tmp")
        .unwrap();
    let mut a = Agent::new(w.server());
    let s = |extra: Value| {
        let mut v = json!({"session": session});
        for (k, x) in extra.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };

    let r = a.ok(
        "launch",
        s(json!({"command": [path_str(&echo), "--title", marker], "width": 800, "height": 600})),
    );
    assert_eq!(r["session"], session.as_str());
    assert!(
        wait_until(Duration::from_secs(10), || {
            let r = a.ok("windows", s(json!({})));
            r["windows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w["focused"] == true)
        }),
        "no window got the focus"
    );

    // windows equals what the CLI says
    let windows = a.ok("windows", s(json!({})));
    let (_, cli) = run_cli(w.rt(), &["--session", &session, "windows"]);
    assert_eq!(windows, cli);

    // a screenshot comes with its image, which is the file at `path`
    let before = dir.path().join("before.png");
    let r = a.call("screenshot", s(json!({"output": path_str(&before)})));
    assert_eq!(r["isError"], false, "{r}");
    let content = r["content"].as_array().unwrap();
    assert_eq!(content.len(), 2, "{r}");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    let path = r["structuredContent"]["path"].as_str().unwrap();
    assert_eq!(path, path_str(&before));
    let png = base64_decode(content[1]["data"].as_str().unwrap());
    assert_eq!(png, std::fs::read(path).unwrap());
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

    // image: false leaves it out
    let plain = dir.path().join("plain.png");
    let r = a.call(
        "screenshot",
        s(json!({"output": path_str(&plain), "image": false})),
    );
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["content"].as_array().unwrap().len(), 1, "{r}");
    assert!(plain.is_file());

    a.ok("click", s(json!({"x": 100, "y": 100})));
    // a text that starts with `-`, and a key
    a.ok("type", s(json!({"text": "-x"})));
    a.ok("key", s(json!({"combo": "a"})));
    a.ok(
        "wait_stable",
        s(json!({"mask": [{"x": 0, "y": 0, "width": 10, "height": 10}]})),
    );

    // the application logs an event a moment after the server injected it: poll, as input.rs does
    let mut events: Vec<Value> = Vec::new();
    let logged = wait_until(Duration::from_secs(10), || {
        let r = a.ok("logs", s(json!({"stream": "stdout", "tail": 1000})));
        events = r["stdout"]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|l| l.as_str())
            .filter(|l| l.starts_with('{'))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        events.iter().filter(|e| e["event"] == "key_press").count() >= 3
    });
    assert!(logged, "the typed keys were not logged: {events:?}");
    assert!(
        events
            .iter()
            .any(|e| e["event"] == "button_press" && e["x"] == 100 && e["y"] == 100),
        "no click in {events:?}"
    );
    let typed: Vec<&str> = events
        .iter()
        .filter(|e| e["event"] == "key_press")
        .filter_map(|e| e["char"].as_str())
        .collect();
    assert_eq!(typed, ["-", "x", "a"], "{events:?}");

    // the screen changed: compare reports a mismatch as an error result
    let after = dir.path().join("after.png");
    a.ok(
        "screenshot",
        s(json!({"output": path_str(&after), "image": false})),
    );
    let r = a.fails(
        "compare",
        json!({"expected": path_str(&before), "actual": path_str(&after)}),
        "image_mismatch",
    );
    assert!(r["error"]["details"].is_object(), "{r}");

    // a wrong argument is a usage result that names it
    let r = a.fails("click", s(json!({"x": "a", "y": 1})), "usage");
    assert_eq!(r["error"]["details"]["argument"], "x");

    a.ok("stop", s(json!({})));
    let r = a.ok("sessions", json!({}));
    assert_eq!(r["sessions"], json!([]));
    drop(a);
    w.assert_clean(&marker);
}

#[test]
fn a_cancelled_wait_gets_no_response_and_its_child_ends() {
    let w = World::new("mcp6");
    w.h.launch_echo(&[]);
    let marker = nomatch(&w.h);
    let mut c = w.server();

    c.call(
        "w1",
        "wait_window",
        json!({"session": w.h.session, "title": marker, "timeout_ms": 60000}),
    );
    assert!(
        wait_until(Duration::from_secs(15), || !procs_matching(&marker)
            .is_empty()),
        "the child of the call did not start"
    );
    let children = procs_matching(&marker);
    assert_eq!(children.len(), 1, "{children:?}");

    // the server answers other requests meanwhile, also calls
    c.request_modern(2, "ping", json!({}));
    assert_eq!(c.response(2, FAST)["result"]["resultType"], "complete");
    c.call(3, "status", json!({"session": w.h.session}));
    let r = c.response(3, FAST);
    assert_eq!(r["result"]["structuredContent"]["ok"], true, "{r}");
    c.request_modern(4, "tools/list", json!({}));
    assert_eq!(
        c.response(4, FAST)["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        30
    );

    // an id that is in use is refused (and the running call is not touched)
    c.call("w1", "version", json!({}));
    let r = c.response("w1", FAST);
    assert_eq!(error_code(&r), -32600, "{r}");
    assert!(procs_matching(&marker).len() == 1);

    c.notify(
        "notifications/cancelled",
        json!({"requestId": "w1", "reason": "test"}),
    );
    assert!(
        wait_until(Duration::from_secs(2), || procs_matching(&marker)
            .is_empty()),
        "the child of the cancelled call is still running"
    );
    assert!(
        c.try_response("w1", Duration::from_secs(3)).is_none(),
        "a cancelled call was answered"
    );
    // the server still works, and the session of the application stays
    c.request_modern(5, "ping", json!({}));
    assert_eq!(c.response(5, FAST)["result"]["resultType"], "complete");
    assert_eq!(c.pending(), Vec::<Value>::new());
    assert_eq!(sessions(w.rt()), std::slice::from_ref(&w.h.session));

    // the id can be used again once the call is over
    c.call("w1", "version", json!({}));
    assert_eq!(c.response("w1", FAST)["result"]["isError"], false);

    // a notification for an id that is not running changes nothing
    c.notify("notifications/cancelled", json!({"requestId": "w1"}));
    c.notify("notifications/cancelled", json!({"requestId": 12345}));
    c.request_modern(6, "ping", json!({}));
    assert_eq!(c.response(6, FAST)["result"]["resultType"], "complete");
}

#[test]
fn a_cancelled_test_stops_its_session() {
    let w = World::new("mcp7");
    let title = format!("mcptest-{}", w.h.session);
    let art = artifacts_dir(&w.h.session);
    let dir = tempfile::Builder::new()
        .prefix("spmcp")
        .tempdir_in("/tmp")
        .unwrap();
    let scenario = dir.path().join("sleep.json");
    let launch = vec![
        "--".to_string(),
        path_str(&echo_bin()).to_string(),
        "--title".into(),
        title.clone(),
    ];
    std::fs::write(
        &scenario,
        json!({"scenario": 1, "name": "sleep", "launch": launch, "steps": [{"sleep_ms": 60000}]})
            .to_string(),
    )
    .unwrap();
    let mut c = w.server();

    c.call(
        "t1",
        "test",
        json!({"scenarios": [path_str(&scenario)], "artifacts": path_str(&art.path)}),
    );
    wait_for_session(w.rt(), "test-", Duration::from_secs(30));
    assert!(
        !procs_matching(&title).is_empty(),
        "the application is not running"
    );

    c.notify("notifications/cancelled", json!({"requestId": "t1"}));
    assert!(
        wait_until(Duration::from_secs(15), || {
            sessions(w.rt()).is_empty() && procs_matching(&title).is_empty()
        }),
        "the session of the cancelled test is still there: {:?}, {:?}",
        sessions(w.rt()),
        procs_matching(&title)
    );
    assert!(
        c.try_response("t1", Duration::from_secs(3)).is_none(),
        "a cancelled call was answered"
    );
    c.request_modern(2, "tools/list", json!({}));
    assert_eq!(
        c.response(2, FAST)["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        30
    );
    drop(c);
    w.assert_clean(&title);
}

#[test]
fn closing_stdin_stops_the_calls_and_ends_the_server() {
    let w = World::new("mcp8");
    w.h.launch_echo(&[]);
    let marker = nomatch(&w.h);
    let mut c = w.server();
    c.call(
        1,
        "wait_window",
        json!({"session": w.h.session, "title": marker, "timeout_ms": 60000}),
    );
    assert!(
        wait_until(Duration::from_secs(15), || !procs_matching(&marker)
            .is_empty()),
        "the child of the call did not start"
    );
    c.close_stdin();
    let status = c
        .wait_exit(Duration::from_secs(25))
        .expect("the server did not end");
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(procs_matching(&marker).is_empty(), "a child is left");
    // nothing was written for the call that was running, and nothing on stderr
    assert_eq!(c.leftover(), Vec::<Value>::new());
    assert_eq!(c.stderr(), "");
}

#[test]
fn verbose_writes_diagnostics_to_stderr_only() {
    let w = World::new("mcp9");
    let mut c = McpClient::start(w.rt(), &["--verbose"]);
    c.call(1, "version", json!({}));
    let r = c.response(1, FAST);
    assert_eq!(r["result"]["isError"], false, "{r}");
    // a rejected request is logged too
    c.request(2, "tools/list", json!({}));
    assert_eq!(error_code(&c.response(2, FAST)), -32602);
    c.close_stdin();
    assert_eq!(
        c.wait_exit(Duration::from_secs(10)).unwrap().code(),
        Some(0)
    );
    let err = c.stderr();
    assert!(err.contains("id=2 version=none"), "{err}");
    assert!(err.contains("mcp:"), "{err}");
    assert!(err.contains("tools/call"), "{err}");
    assert!(err.contains("version"), "{err}");
    assert!(err.contains("id=1 version=2026-07-28"), "{err}");
    assert!(err.lines().all(|l| l.starts_with("scryport: ")), "{err}");
    assert_eq!(c.leftover(), Vec::<Value>::new());
}

#[test]
fn session_and_timeout_cannot_be_set_for_the_server() {
    let w = World::new("mcp10");
    for args in [
        &["--session", "x", "mcp"][..],
        &["--timeout", "5", "mcp"],
        &["mcp", "--session=x"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_scryport"))
            .args(args)
            .env("XDG_RUNTIME_DIR", w.rt())
            .env_remove("SCRYPORT_SESSION")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stderr.is_empty(), "{args:?}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert_eq!(stdout.matches('\n').count(), 1, "{stdout:?}");
        let v: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["error"]["code"], "usage");
        assert!(
            v["error"]["message"].as_str().unwrap().contains("mcp"),
            "{v}"
        );
        assert!(
            v["error"]["hint"].as_str().unwrap().contains("timeout_ms"),
            "{v}"
        );
    }
    // `mcp` is not a command a scenario step may run
    let dir = tempfile::Builder::new()
        .prefix("spmcp")
        .tempdir_in("/tmp")
        .unwrap();
    let scenario = dir.path().join("mcp.json");
    std::fs::write(
        &scenario,
        json!({"scenario": 1, "name": "m", "launch": ["--", path_str(&echo_bin())],
               "steps": [{"run": ["mcp"]}]})
        .to_string(),
    )
    .unwrap();
    let (_, v) = run_cli(w.rt(), &["test", path_str(&scenario)]);
    assert_eq!(v["error"]["code"], "usage", "{v}");
    assert_eq!(v["error"]["details"]["pointer"], "/steps/0/run");
    assert_eq!(sessions(w.rt()), Vec::<String>::new());
}
