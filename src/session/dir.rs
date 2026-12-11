use crate::cli::error::CliError;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The session directories this process has created, with the device and i-node they got
/// (doc/phase4.md §7.4): what lets `scryport test` tell its own half-started session from one
/// that another process created under the same name.
static CREATED: Mutex<Vec<(PathBuf, u64, u64)>> = Mutex::new(Vec::new());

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
    /// Raw RGBA8 files of `Renderer.captureFrame` (0700, created by the supervisor on first use).
    pub frames: PathBuf,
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
            frames: dir.join("frames"),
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
    ///
    /// The directory is remembered (device and i-node) as created by this process before
    /// `shots/` is made, so [`Self::created_by_this_process`] holds even if the rest fails.
    pub fn create_session_dir(&self) -> Result<(), CliError> {
        let create = |d: &Path| {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(d)
                .map_err(|e| CliError::internal(format!("cannot create {}: {e}", d.display())))
        };
        create(&self.dir)?;
        if let Ok(md) = std::fs::symlink_metadata(&self.dir)
            && let Ok(mut created) = CREATED.lock()
        {
            created.retain(|(p, ..)| *p != self.dir);
            created.push((self.dir.clone(), md.dev(), md.ino()));
        }
        create(&self.shots)
    }

    /// Forget that this process created the directory at this path, if it did. A later
    /// `create_session_dir` records it again. A record of an earlier session of the same name
    /// must not make a directory that somebody else made (and that happens to get the same
    /// i-node) look like ours (doc/phase4.md §7.4).
    pub fn forget_created(&self) {
        if let Ok(mut created) = CREATED.lock() {
            created.retain(|(p, ..)| *p != self.dir);
        }
    }

    /// The session directory is a directory that this process created itself (same path, device
    /// and i-node as `create_session_dir` recorded), not one that somebody else made under that
    /// name (doc/phase4.md §7.4).
    pub fn created_by_this_process(&self) -> bool {
        let Ok(md) = std::fs::symlink_metadata(&self.dir) else {
            return false;
        };
        if !md.is_dir() {
            return false;
        }
        CREATED.lock().is_ok_and(|created| {
            created
                .iter()
                .any(|(p, dev, ino)| *p == self.dir && *dev == md.dev() && *ino == md.ino())
        })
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
        assert_eq!(p.frames, Path::new("/r/n/frames"));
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

    #[test]
    fn only_a_directory_this_process_created_counts_as_its_own() {
        let t = tempfile::tempdir().unwrap();
        let mine = SessionPaths::new(t.path(), "mine");
        assert!(!mine.created_by_this_process(), "nothing exists yet");
        mine.create_session_dir().unwrap();
        assert!(mine.created_by_this_process());
        // somebody else made the directory
        let theirs = SessionPaths::new(t.path(), "theirs");
        std::fs::create_dir(&theirs.dir).unwrap();
        assert!(!theirs.created_by_this_process());
        // the directory is gone
        std::fs::remove_dir_all(&mine.dir).unwrap();
        assert!(!mine.created_by_this_process());
        // removed and made again by somebody else: keep the old one alive under another name, so
        // that the new directory cannot get its i-node back
        let again = SessionPaths::new(t.path(), "again");
        again.create_session_dir().unwrap();
        std::fs::rename(&again.dir, t.path().join("again-old")).unwrap();
        assert!(!again.created_by_this_process());
        std::fs::create_dir(&again.dir).unwrap();
        assert!(!again.created_by_this_process());
        // a symlink to our own directory is not the directory
        let link = SessionPaths::new(t.path(), "link");
        std::os::unix::fs::symlink(t.path().join("again-old"), &link.dir).unwrap();
        assert!(!link.created_by_this_process());
    }

    #[test]
    fn forgetting_the_record_makes_the_directory_somebody_elses() {
        let t = tempfile::tempdir().unwrap();
        let p = SessionPaths::new(t.path(), "s");
        p.forget_created(); // nothing recorded: harmless
        p.create_session_dir().unwrap();
        assert!(p.created_by_this_process());
        p.forget_created();
        assert!(p.dir.is_dir());
        assert!(!p.created_by_this_process());
        // the directory goes away and is created again: recorded again
        std::fs::remove_dir_all(&p.dir).unwrap();
        p.create_session_dir().unwrap();
        assert!(p.created_by_this_process());
    }
}
