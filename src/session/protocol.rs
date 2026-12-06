use super::dir::SessionPaths;
use crate::cli::error::{CliError, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// CARGO_PKG_VERSION of the sending CLI.
    pub version: String,
    pub protocol: u32,
    /// e.g. "status", "click", "wait_window"
    pub command: String,
    pub args: Value,
    pub timeout_ms: u64,
}

impl Request {
    pub fn new(command: &str, args: Value, timeout_ms: u64) -> Self {
        Request {
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol: PROTOCOL_VERSION,
            command: command.to_string(),
            args,
            timeout_ms,
        }
    }
}

fn read_line_json(stream: &UnixStream) -> std::io::Result<Option<Value>> {
    let mut line = String::new();
    let n = BufReader::new(stream).read_line(&mut line)?;
    if n == 0 || line.trim().is_empty() {
        return Ok(None);
    }
    serde_json::from_str(&line)
        .map(Some)
        .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))
}

fn write_line_json(stream: &mut UnixStream, v: &impl Serialize) -> std::io::Result<()> {
    let mut data = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    data.push(b'\n');
    stream.write_all(&data)?;
    stream.flush()
}

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

/// Send `req` on an already connected stream and read one response line.
pub fn call_on(stream: &mut UnixStream, req: &Request) -> Result<Value, CliError> {
    let timeout_err = || {
        CliError::new(
            ErrorCode::Timeout,
            format!("no response from supervisor within {} ms", req.timeout_ms),
        )
        .details(json!({"timeout_ms": req.timeout_ms}))
    };
    stream
        .set_write_timeout(Some(Duration::from_secs(2)))
        .and_then(|_| stream.set_read_timeout(Some(Duration::from_millis(req.timeout_ms + 1000))))
        .map_err(|e| CliError::internal(format!("socket setup failed: {e}")))?;
    write_line_json(stream, req).map_err(|e| {
        if is_timeout(&e) {
            timeout_err()
        } else {
            CliError::internal(format!("failed to send request: {e}"))
        }
    })?;
    match read_line_json(stream) {
        Ok(Some(v)) => Ok(v),
        Ok(None) => Err(CliError::internal("supervisor closed the connection")),
        Err(e) if is_timeout(&e) => Err(timeout_err()),
        Err(e) => Err(CliError::internal(format!(
            "bad response from supervisor: {e}"
        ))),
    }
}

/// Connect to the session's control socket, send one request, return the response object.
pub fn call(
    paths: &SessionPaths,
    command: &str,
    args: Value,
    timeout_ms: u64,
) -> Result<Value, CliError> {
    let mut stream = UnixStream::connect(&paths.ctl_sock).map_err(|e| match e.kind() {
        ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
            CliError::new(ErrorCode::SessionNotFound, "no such session")
                .hint("start one with: scryport launch -- <command>")
        }
        _ => CliError::internal(format!(
            "cannot connect to {}: {e}",
            paths.ctl_sock.display()
        )),
    })?;
    call_on(&mut stream, &Request::new(command, args, timeout_ms))
}

/// Server side: read one request (2 s read timeout).
pub fn read_request(stream: &mut UnixStream) -> Result<Request, CliError> {
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|e| CliError::internal(format!("socket setup failed: {e}")))?;
    match read_line_json(stream) {
        Ok(Some(v)) => serde_json::from_value(v)
            .map_err(|e| CliError::internal(format!("malformed request: {e}"))),
        Ok(None) => Err(CliError::internal("client closed the connection")),
        Err(e) if is_timeout(&e) => Err(CliError::new(
            ErrorCode::Timeout,
            "request not received in time",
        )),
        Err(e) => Err(CliError::internal(format!("malformed request: {e}"))),
    }
}

/// Server side: write one response line.
pub fn write_response(stream: &mut UnixStream, v: &Value) -> std::io::Result<()> {
    write_line_json(stream, v)
}

pub fn check_version(req: &Request) -> Result<(), CliError> {
    let ours = env!("CARGO_PKG_VERSION");
    if req.version != ours || req.protocol != PROTOCOL_VERSION {
        return Err(CliError::new(
            ErrorCode::VersionMismatch,
            format!(
                "CLI version {} (protocol {}) does not match supervisor version {ours} (protocol {PROTOCOL_VERSION})",
                req.version, req.protocol
            ),
        )
        .hint("stop the session with the old binary, then launch again")
        .details(json!({"cli": req.version, "supervisor": ours})));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal supervisor stand-in: checks the version and echoes the command.
    fn serve_once(mut s: UnixStream) {
        let resp = match read_request(&mut s).and_then(|r| check_version(&r).map(|_| r)) {
            Ok(r) => {
                json!({"ok": true, "echo": r.command, "args": r.args, "timeout_ms": r.timeout_ms})
            }
            Err(e) => e.to_json(),
        };
        write_response(&mut s, &resp).unwrap();
    }

    #[test]
    fn round_trip_over_socket_pair() {
        let (mut c, s) = UnixStream::pair().unwrap();
        let h = std::thread::spawn(move || serve_once(s));
        let req = Request::new("click", json!({"x": 1, "y": -2}), 500);
        let v = call_on(&mut c, &req).unwrap();
        h.join().unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["echo"], "click");
        assert_eq!(v["args"], json!({"x": 1, "y": -2}));
        assert_eq!(v["timeout_ms"], 500);
    }

    #[test]
    fn version_mismatch_rejected() {
        for (version, protocol) in [
            ("0.0.1".to_string(), PROTOCOL_VERSION),
            (env!("CARGO_PKG_VERSION").to_string(), 99),
        ] {
            let (mut c, s) = UnixStream::pair().unwrap();
            let h = std::thread::spawn(move || serve_once(s));
            let mut req = Request::new("status", json!({}), 500);
            req.version = version.clone();
            req.protocol = protocol;
            let v = call_on(&mut c, &req).unwrap();
            h.join().unwrap();
            let e = CliError::from_json(&v).unwrap();
            assert_eq!(e.code, ErrorCode::VersionMismatch);
            assert_eq!(
                e.details.unwrap(),
                json!({"cli": version, "supervisor": env!("CARGO_PKG_VERSION")})
            );
        }
        assert!(check_version(&Request::new("x", json!({}), 1)).is_ok());
    }

    #[test]
    fn eof_is_internal() {
        let (mut c, s) = UnixStream::pair().unwrap();
        drop(s);
        let e = call_on(&mut c, &Request::new("status", json!({}), 100)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Internal);
    }

    #[test]
    fn silent_server_times_out() {
        let (mut c, _s) = UnixStream::pair().unwrap();
        let t = std::time::Instant::now();
        let e = call_on(&mut c, &Request::new("status", json!({}), 50)).unwrap_err();
        assert_eq!(e.code, ErrorCode::Timeout);
        assert_eq!(e.details.unwrap(), json!({"timeout_ms": 50}));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn missing_socket_is_session_not_found() {
        let root = tempfile::tempdir().unwrap();
        let p = SessionPaths::new(root.path(), "nope");
        let e = call(&p, "status", json!({}), 100).unwrap_err();
        assert_eq!(e.code, ErrorCode::SessionNotFound);
        assert_eq!(e.code.exit_code(), 3);
        assert!(e.hint.unwrap().contains("scryport launch"));
    }

    #[test]
    fn garbage_request_is_internal() {
        let (mut c, mut s) = UnixStream::pair().unwrap();
        c.write_all(b"not json\n").unwrap();
        assert_eq!(read_request(&mut s).unwrap_err().code, ErrorCode::Internal);
    }
}
