//! The echo fixture's Debug Protocol adapter against a fake supervisor: the test owns the
//! listener, passes its path through `launch --env SCRYPORT_DEBUG_SOCKET=...` and plays the
//! supervisor's side of doc/debug-protocol.md.
mod common;
use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(5);

/// The supervisor's end of the connection.
struct Peer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
}

impl Peer {
    fn accept(listener: &UnixListener) -> Peer {
        listener.set_nonblocking(true).unwrap();
        let mut stream = None;
        assert!(
            wait_until(WAIT, || match listener.accept() {
                Ok((s, _)) => {
                    stream = Some(s);
                    true
                }
                Err(e) => {
                    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock, "{e}");
                    false
                }
            }),
            "the adapter never connected"
        );
        let stream = stream.unwrap();
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        stream.set_write_timeout(Some(WAIT)).unwrap();
        Peer {
            reader: BufReader::new(stream.try_clone().unwrap()),
            writer: stream,
            next_id: 0,
        }
    }

    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let mut line =
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
        line.push('\n');
        self.writer.write_all(line.as_bytes()).unwrap();
        id
    }

    fn recv(&mut self) -> Value {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("adapter response");
        assert!(n > 0, "the adapter closed the connection");
        assert!(line.ends_with('\n'), "{line:?}");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    /// Send a request and return its response.
    fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params);
        let m = self.recv();
        assert_eq!(m["jsonrpc"], "2.0");
        assert_eq!(m["id"], id, "{m}");
        m
    }

    fn result(&mut self, method: &str, params: Value) -> Value {
        let m = self.call(method, params);
        assert!(m.get("error").is_none(), "{method}: {m}");
        m["result"].clone()
    }
}

fn int(v: &Value) -> i64 {
    v.as_i64().unwrap_or_else(|| panic!("not an integer: {v}"))
}

#[test]
fn echo_adapter_speaks_protocol_1_to_a_fake_supervisor() {
    let h = Harness::new("ea");
    let sock = h.rt.path().join("fake.sock");
    assert!(sock.as_os_str().len() < 107, "socket path too long");
    let listener = UnixListener::bind(&sock).unwrap();
    let env = format!("SCRYPORT_DEBUG_SOCKET={}", sock.display());
    h.launch_echo_with(&["--env", &env], &["--adapter", "--adapter-nodes", "3"]);
    let mut peer = Peer::accept(&listener);

    // handshake
    let info = peer.result(
        "Application.getInfo",
        json!({"protocol": 1, "session": "t"}),
    );
    assert_eq!(
        info,
        json!({
            "protocol": 1,
            "adapter": {"name": "scryport-echo-adapter", "version": "0.1.0"},
            "app": {"name": "scryport-echo", "version": "0.1.0"},
            "methods": [
                "Application.getInfo", "Runtime.getState", "Scene.getTree",
                "Scene.getNode", "Renderer.getMetrics", "Renderer.waitFrames",
            ],
        })
    );

    // before any click
    let state = peer.result("Runtime.getState", json!({}));
    assert!(state["frame"].as_u64().unwrap() >= 1);
    assert_eq!(state["state"]["last_click"], Value::Null);
    assert_eq!(state["state"]["last_clicked_node"], Value::Null);
    assert_eq!(state["state"]["event_count"], 0);
    let bg = state["state"]["background"].as_str().unwrap();
    assert!(
        bg.len() == 7 && bg.starts_with('#') && bg[1..].bytes().all(|b| b.is_ascii_hexdigit()),
        "{bg}"
    );
    let tree = peer.result("Scene.getTree", json!({}));
    let ids: Vec<&str> = tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["window", "item-0", "item-1", "item-2"]);
    assert_eq!(tree["truncated"], false);
    assert_eq!(
        tree["nodes"][0]["bounds"],
        json!({"x": 0, "y": 0, "width": 640, "height": 480})
    );

    // click the middle of item-1 as its bounds say
    let item = &peer.result("Scene.getNode", json!({"id": "item-1"}))["node"];
    assert_eq!(item["type"], "item");
    assert_eq!(item["label"], "item 1");
    assert_eq!(item["parent"], "window");
    assert_eq!(item["props"], json!({"index": 1}));
    let b = &item["bounds"];
    let (cx, cy) = (
        int(&b["x"]) + int(&b["width"]) / 2,
        int(&b["y"]) + int(&b["height"]) / 2,
    );
    let r = h.cmd(&["click", &cx.to_string(), &cy.to_string()]);
    assert!(r.ok(), "{}", r.json);

    // two frames later the app reflects the click
    let w = peer.result("Renderer.waitFrames", json!({"count": 2}));
    let state = peer.result("Runtime.getState", json!({}));
    assert!(state["frame"].as_u64().unwrap() >= w["frame"].as_u64().unwrap());
    assert_eq!(state["state"]["last_click"], json!({"x": cx, "y": cy}));
    assert_eq!(state["state"]["last_clicked_node"], "item-1");
    assert!(int(&state["state"]["event_count"]) >= 2, "{state}");

    // the marker follows the click
    let tree = peer.result("Scene.getTree", json!({"type": "marker"}));
    let nodes = tree["nodes"].as_array().unwrap();
    assert_eq!(nodes.len(), 1, "{tree}");
    assert_eq!(nodes[0]["id"], "marker");
    assert_eq!(nodes[0]["parent"], "window");
    assert_eq!(
        nodes[0]["bounds"],
        json!({"x": cx - 4, "y": cy - 4, "width": 9, "height": 9})
    );
    let marker = &peer.result("Scene.getNode", json!({"id": "marker"}))["node"];
    assert_eq!(marker["bounds"], nodes[0]["bounds"]);

    // the stdout log reports the node click only in adapter mode
    assert!(
        wait_until(WAIT, || h
            .echo_events()
            .iter()
            .any(|e| e["event"] == "node_click" && e["id"] == "item-1")),
        "{:?}",
        h.echo_events()
    );

    // errors
    let m = peer.call("Scene.getNode", json!({"id": "nope"}));
    assert_eq!(m["error"]["code"], -32001, "{m}");
    let m = peer.call("Renderer.waitFrames", json!({"count": 0}));
    assert_eq!(m["error"]["code"], -32602, "{m}");
    let m = peer.call("Renderer.waitFrames", json!({"count": 601}));
    assert_eq!(m["error"]["code"], -32602, "{m}");
    let m = peer.call("No.suchMethod", json!({}));
    assert_eq!(m["error"]["code"], -32601, "{m}");

    // metrics
    let m = peer.result("Renderer.getMetrics", json!({}));
    assert!(m["frame"].as_u64().unwrap() >= 1);
    let fps = m["fps"].as_f64().unwrap();
    assert!((20.0..=100.0).contains(&fps), "fps {fps}");
    let ft = &m["frame_time_ms"];
    let (last, avg, max) = (
        ft["last"].as_f64().unwrap(),
        ft["avg"].as_f64().unwrap(),
        ft["max"].as_f64().unwrap(),
    );
    assert!(last > 0.0 && avg > 0.0 && max >= avg, "{ft}");
    assert!(m["extra"].is_object());

    // waitFrames {count: 3}: the response carries a frame at least 3 polls after the request
    let before = peer.result("Runtime.getState", json!({}))["frame"]
        .as_u64()
        .unwrap();
    let w = peer.result("Renderer.waitFrames", json!({"count": 3}));
    assert!(w["frame"].as_u64().unwrap() >= before + 3, "{before} {w}");

    // Phase 1 commands keep working next to the adapter
    assert!(h.cmd(&["status"]).ok());
}
