//! Authenticated X11 connection (pure-Rust `RustConnection`, MIT-MAGIC-COOKIE-1).
use crate::cli::error::{CliError, ErrorCode};
use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::Path;
use std::sync::Arc;
use x11rb::connection::Connection;
use x11rb::rust_connection::{DefaultStream, RustConnection};

const AUTH_NAME: &[u8] = b"MIT-MAGIC-COOKIE-1";
/// Xauthority family value meaning "any host" (FamilyWild).
const FAMILY_WILD: u16 = 0xFFFF;

/// Encode a single-entry Xauthority file: FamilyWild, empty address, empty display number.
pub fn encode_xauthority(cookie: &[u8; 16]) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    b.extend_from_slice(&FAMILY_WILD.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b.extend_from_slice(&0u16.to_be_bytes());
    b.extend_from_slice(&(AUTH_NAME.len() as u16).to_be_bytes());
    b.extend_from_slice(AUTH_NAME);
    b.extend_from_slice(&(cookie.len() as u16).to_be_bytes());
    b.extend_from_slice(cookie);
    b
}

/// Generate a random cookie and write the Xauthority file (mode 0600). The display number is
/// not known yet, hence the wildcard entry.
pub fn write_xauthority(path: &Path) -> std::io::Result<[u8; 16]> {
    let mut cookie = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut cookie)?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(&encode_xauthority(&cookie))?;
    f.sync_all()?;
    Ok(cookie)
}

/// Live connection to the session's display.
#[derive(Clone)]
pub struct X {
    pub conn: Arc<RustConnection>,
    pub root: u32,
    pub width: u16,
    pub height: u16,
}

fn open_stream(display: u32) -> std::io::Result<UnixStream> {
    let name = format!("/tmp/.X11-unix/X{display}");
    // Prefer the abstract socket (not subject to /tmp permissions), fall back to the path.
    match SocketAddr::from_abstract_name(name.as_bytes()).and_then(|a| UnixStream::connect_addr(&a))
    {
        Ok(s) => Ok(s),
        Err(_) => UnixStream::connect(&name),
    }
}

/// The only way to open an X11 connection in scryport. `x11rb::connect` and
/// `RustConnection::connect` are banned in clippy.toml because they follow the host's `DISPLAY`.
pub fn connect(display: u32, cookie: &[u8; 16]) -> Result<X, CliError> {
    let fail = |m: String| CliError::new(ErrorCode::DisplayStartFailed, m);
    let stream = open_stream(display)
        .map_err(|e| fail(format!("cannot connect to display :{display}: {e}")))?;
    let (stream, _peer) = DefaultStream::from_unix_stream(stream)
        .map_err(|e| fail(format!("cannot use the X11 socket of :{display}: {e}")))?;
    let conn = RustConnection::connect_to_stream_with_auth_info(
        stream,
        0,
        AUTH_NAME.to_vec(),
        cookie.to_vec(),
    )
    .map_err(|e| fail(format!("X11 handshake with :{display} failed: {e}")))?;
    let screen = &conn.setup().roots[0];
    let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
    Ok(X {
        conn: Arc::new(conn),
        root,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xauthority_layout() {
        let cookie = [7u8; 16];
        let b = encode_xauthority(&cookie);
        assert_eq!(&b[..6], &[0xFF, 0xFF, 0, 0, 0, 0]);
        assert_eq!(&b[6..8], &[0, 18]);
        assert_eq!(&b[8..26], AUTH_NAME);
        assert_eq!(&b[26..28], &[0, 16]);
        assert_eq!(&b[28..], &cookie);
    }

    #[test]
    fn xauthority_file_mode_and_random() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap();
        let p = d.path().join("Xauthority");
        let c1 = write_xauthority(&p).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read(&p).unwrap(), encode_xauthority(&c1));
        let c2 = write_xauthority(&p).unwrap();
        assert_ne!(c1, c2);
    }
}
