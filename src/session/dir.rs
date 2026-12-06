use crate::cli::error::CliError;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// sun_path is 108 bytes including the trailing NUL.
pub const MAX_SOCKET_PATH: usize = 107;

/// Pure helper: `$XDG_RUNTIME_DIR/scryport` when set and non-empty, else `/tmp/scryport-<uid>`.
pub fn sessions_root_from(xdg_runtime_dir: Option<&str>, uid: u32) -> PathBuf {
    match xdg_runtime_dir.filter(|s| !s.is_empty()) {
        Some(x) => Path::new(x).join("scryport"),
        None => PathBuf::from(format!("/tmp/scryport-{uid}")),
    }
}

pub fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

pub fn sessions_root() -> PathBuf {
    sessions_root_from(
        std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        current_uid(),
    )
}

/// Create the sessions root (0700) if needed and verify it is a real directory owned by us.
pub fn ensure_root() -> Result<PathBuf, CliError> {
    let root = sessions_root();
    match std::fs::DirBuilder::new().mode(0o700).create(&root) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => {
            return Err(CliError::internal(format!(
                "cannot create {}: {e}",
                root.display()
            )));
        }
    }
    let md = std::fs::symlink_metadata(&root)
        .map_err(|e| CliError::internal(format!("cannot stat {}: {e}", root.display())))?;
    if !md.is_dir() || md.uid() != current_uid() {
        return Err(CliError::internal(format!(
            "{} is not a directory owned by the current user",
            root.display()
        )));
    }
    if md.permissions().mode() & 0o777 != 0o700 {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| CliError::internal(format!("cannot chmod {}: {e}", root.display())))?;
    }
    Ok(root)
}

#[derive(Debug, Clone)]
pub struct SessionPaths {
    pub dir: PathBuf,
    pub ctl_sock: PathBuf,
    pub session_json: PathBuf,
    pub xauthority: PathBuf,
    pub app_stdout: PathBuf,
    pub app_stderr: PathBuf,
    pub xvfb_log: PathBuf,
    pub supervisor_log: PathBuf,
    pub shots: PathBuf,
    pub debug_sock: PathBuf,
    pub adapter_log: PathBuf,
}

impl SessionPaths {
    pub fn new(root: &Path, name: &str) -> Self {
        let dir = root.join(name);
        SessionPaths {
            ctl_sock: dir.join("ctl.sock"),
            session_json: dir.join("session.json"),
            xauthority: dir.join("Xauthority"),
            app_stdout: dir.join("app.stdout.log"),
            app_stderr: dir.join("app.stderr.log"),
            xvfb_log: dir.join("xvfb.log"),
            supervisor_log: dir.join("supervisor.log"),
            shots: dir.join("shots"),
            debug_sock: dir.join("debug.sock"),
            adapter_log: dir.join("adapter.log"),
            dir,
        }
    }

    pub fn check_socket_path(&self) -> Result<(), CliError> {
        let n = self.ctl_sock.as_os_str().len();
        if n > MAX_SOCKET_PATH {
            return Err(CliError::usage(format!(
                "session socket path is too long ({n} bytes, max {MAX_SOCKET_PATH}): {}",
                self.ctl_sock.display()
            ))
            .hint("set XDG_RUNTIME_DIR to a shorter directory or use a shorter session name"));
        }
        Ok(())
    }

    /// Create the session directory (0700) and `shots/` (0700). Fails if the directory exists.
    pub fn create_session_dir(&self) -> Result<(), CliError> {
        for d in [&self.dir, &self.shots] {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(d)
                .map_err(|e| CliError::internal(format!("cannot create {}: {e}", d.display())))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_with_and_without_xdg() {
        assert_eq!(
            sessions_root_from(Some("/run/user/1000"), 1000),
            PathBuf::from("/run/user/1000/scryport")
        );
        assert_eq!(
            sessions_root_from(None, 42),
            PathBuf::from("/tmp/scryport-42")
        );
        assert_eq!(
            sessions_root_from(Some(""), 42),
            PathBuf::from("/tmp/scryport-42")
        );
    }

    #[test]
    fn paths_layout() {
        let p = SessionPaths::new(Path::new("/r"), "n");
        assert_eq!(p.dir, Path::new("/r/n"));
        assert_eq!(p.ctl_sock, Path::new("/r/n/ctl.sock"));
        assert_eq!(p.session_json, Path::new("/r/n/session.json"));
        assert_eq!(p.xauthority, Path::new("/r/n/Xauthority"));
        assert_eq!(p.app_stdout, Path::new("/r/n/app.stdout.log"));
        assert_eq!(p.app_stderr, Path::new("/r/n/app.stderr.log"));
        assert_eq!(p.xvfb_log, Path::new("/r/n/xvfb.log"));
        assert_eq!(p.supervisor_log, Path::new("/r/n/supervisor.log"));
        assert_eq!(p.shots, Path::new("/r/n/shots"));
        assert_eq!(p.debug_sock, Path::new("/r/n/debug.sock"));
        assert_eq!(p.adapter_log, Path::new("/r/n/adapter.log"));
    }

    fn paths_with_sock_len(len: usize) -> SessionPaths {
        // "<root>/n/ctl.sock": root + 1 + 1 + 1 + 8
        let fixed = "/n/ctl.sock".len();
        let root = format!("/{}", "a".repeat(len - fixed - 1));
        let p = SessionPaths::new(Path::new(&root), "n");
        assert_eq!(p.ctl_sock.as_os_str().len(), len);
        p
    }

    #[test]
    fn socket_path_boundary() {
        assert!(paths_with_sock_len(107).check_socket_path().is_ok());
        let e = paths_with_sock_len(108).check_socket_path().unwrap_err();
        assert_eq!(e.code, crate::cli::error::ErrorCode::Usage);
        assert!(
            e.message
                .starts_with("session socket path is too long (108 bytes, max 107): ")
        );
        assert!(e.hint.unwrap().contains("XDG_RUNTIME_DIR"));
    }

    #[test]
    fn create_dir_modes() {
        let t = tempfile::tempdir().unwrap();
        let p = SessionPaths::new(t.path(), "s");
        p.create_session_dir().unwrap();
        for d in [&p.dir, &p.shots] {
            let m = std::fs::metadata(d).unwrap().permissions().mode() & 0o777;
            assert_eq!(m, 0o700);
        }
        assert!(p.create_session_dir().is_err());
    }
}
