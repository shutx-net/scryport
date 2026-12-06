//! Control socket: accept loop and one thread per connection.
use super::handlers;
use super::state::Shared;
use crate::cli::error::CliError;
use crate::session::protocol::{self, Request};
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::Arc;

/// Bind `ctl.sock` (0600), replacing a leftover file.
pub fn bind(shared: &Shared) -> std::io::Result<UnixListener> {
    let path = &shared.paths.ctl_sock;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

pub fn spawn_accept_thread(listener: UnixListener, shared: Arc<Shared>) {
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            match conn {
                Ok(stream) => {
                    let shared = shared.clone();
                    std::thread::spawn(move || serve(stream, &shared));
                }
                Err(e) => {
                    super::diag(format_args!("accept failed: {e}"));
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    });
}

fn serve(mut stream: UnixStream, shared: &Shared) {
    let (resp, was_stop) = match protocol::read_request(&mut stream) {
        Ok(req) => {
            shared.touch();
            let is_stop = req.command == "stop";
            (answer(shared, &req), is_stop)
        }
        Err(e) => (e.to_json(), false),
    };
    if let Err(e) = protocol::write_response(&mut stream, &resp) {
        super::diag(format_args!("cannot write response: {e}"));
    }
    if was_stop {
        shared.mark_reply_written();
    }
}

fn answer(shared: &Shared, req: &Request) -> Value {
    match protocol::check_version(req) {
        Ok(()) => handlers::handle(shared, req),
        Err(e) => e.to_json(),
    }
}

/// Convert a handler result into the response JSON (errors never drop the connection).
pub fn finish(r: Result<Value, CliError>) -> Value {
    r.unwrap_or_else(|e| e.to_json())
}
