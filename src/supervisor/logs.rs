//! Capture of the application's stdout/stderr into capped log files.
use crate::session::dir::SessionPaths;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// Per-stream log cap (spec §5.2).
pub const LOG_CAP_BYTES: u64 = 16 * 1024 * 1024;

/// Copy `reader` into `path` (0600) until `cap` bytes were written. Further output is read and
/// discarded so the application never blocks on a full pipe; `truncated` is then set.
pub fn spawn_capture(
    mut reader: impl Read + Send + 'static,
    path: &Path,
    cap: u64,
) -> std::io::Result<(JoinHandle<()>, Arc<AtomicBool>)> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    let truncated = Arc::new(AtomicBool::new(false));
    let flag = truncated.clone();
    let handle = std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut written = 0u64;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let room = cap.saturating_sub(written);
            let take = (n as u64).min(room) as usize;
            if take > 0 && file.write_all(&buf[..take]).is_ok() {
                written += take as u64;
            }
            if take < n {
                flag.store(true, Ordering::Relaxed);
            }
        }
    });
    Ok((handle, truncated))
}

/// Last `n` lines of a file (lossy UTF-8, no trailing empty line).
pub fn tail_lines(path: &Path, n: usize) -> std::io::Result<Vec<String>> {
    let data = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&data);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    Ok(lines[start..].iter().map(|s| s.to_string()).collect())
}

/// Last 20 lines of the application's stderr joined with `\n` (empty when unavailable).
pub fn stderr_tail(paths: &SessionPaths) -> String {
    tail_lines(&paths.app_stderr, 20)
        .map(|l| l.join("\n"))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("sp")
            .tempdir_in("/tmp")
            .unwrap()
    }

    #[test]
    fn cap_truncates_and_drains() {
        let d = tmp();
        let p = d.path().join("o.log");
        let (r, mut w) = std::io::pipe().unwrap();
        let (h, trunc) = spawn_capture(r, &p, 100).unwrap();
        for _ in 0..10 {
            w.write_all(&[b'x'; 30]).unwrap();
        }
        drop(w);
        h.join().unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 100);
        assert!(trunc.load(Ordering::Relaxed));
    }

    #[test]
    fn under_cap_is_not_truncated() {
        let d = tmp();
        let p = d.path().join("o.log");
        let (r, mut w) = std::io::pipe().unwrap();
        let (h, trunc) = spawn_capture(r, &p, 100).unwrap();
        w.write_all(b"hello\n").unwrap();
        drop(w);
        h.join().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"hello\n");
        assert!(!trunc.load(Ordering::Relaxed));
    }

    #[test]
    fn tail() {
        let d = tmp();
        let p = d.path().join("t.log");
        std::fs::write(&p, "a\nb\nc\n").unwrap();
        assert_eq!(tail_lines(&p, 2).unwrap(), ["b", "c"]);
        assert_eq!(tail_lines(&p, 10).unwrap(), ["a", "b", "c"]);
        assert!(tail_lines(&p, 0).unwrap().is_empty());
        std::fs::write(&p, "").unwrap();
        assert!(tail_lines(&p, 5).unwrap().is_empty());
        std::fs::write(&p, "x\n\ny").unwrap();
        assert_eq!(tail_lines(&p, 5).unwrap(), ["x", "", "y"]);
    }
}
