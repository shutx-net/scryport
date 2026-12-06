use super::dir::{SessionPaths, sessions_root};
use super::meta::{self, SessionMeta, SessionState};
use crate::cli::output::verbose;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// A session directory younger than this without a readable session.json is still being set up.
const STARTING_GRACE: Duration = Duration::from_secs(10);

/// Parse field 22 (starttime) of a /proc/<pid>/stat line. The comm field may contain
/// spaces and parentheses, so everything is counted from the LAST ')'.
pub fn parse_start_ticks(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // fields after ')' start at field 3 (state); starttime is field 22 -> index 19
    rest.split_whitespace().nth(19)?.parse().ok()
}

pub fn proc_start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_start_ticks(&stat)
}

/// Process state letter (field 3) of a /proc/<pid>/stat line.
pub fn parse_state(stat: &str) -> Option<char> {
    stat[stat.rfind(')')? + 1..]
        .split_whitespace()
        .next()?
        .chars()
        .next()
}

/// True when the pid still names the same process (start time) and it is not a zombie.
pub fn is_alive(pid: u32, ticks: u64) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    parse_start_ticks(&stat) == Some(ticks) && parse_state(&stat) != Some('Z')
}

#[derive(Debug, Clone, PartialEq)]
pub enum Liveness {
    Live(SessionMeta),
    Starting,
    Stale(Option<SessionMeta>),
}

pub fn classify(paths: &SessionPaths) -> Liveness {
    match meta::read(&paths.session_json) {
        Ok(m) => {
            if is_alive(m.supervisor_pid, m.supervisor_start_ticks) {
                Liveness::Live(m)
            } else {
                Liveness::Stale(Some(m))
            }
        }
        Err(_) => {
            let young = std::fs::metadata(&paths.dir)
                .and_then(|md| md.modified())
                .ok()
                .and_then(|t| SystemTime::now().duration_since(t).ok())
                .is_some_and(|age| age < STARTING_GRACE);
            if young {
                Liveness::Starting
            } else {
                Liveness::Stale(None)
            }
        }
    }
}

/// Kill leftover processes recorded in `meta` (if still the same processes) and remove the directory.
pub fn cleanup(paths: &SessionPaths, meta: Option<&SessionMeta>) {
    if let Some(m) = meta {
        if let (Some(pid), Some(t)) = (m.app_pid, m.app_start_ticks)
            && is_alive(pid, t)
        {
            // The app is a process group leader; kill the whole group.
            // SAFETY: plain kill(2) call.
            unsafe { libc::kill(-(pid as i32), libc::SIGKILL) };
        }
        if let (Some(pid), Some(t)) = (m.xvfb_pid, m.xvfb_start_ticks)
            && is_alive(pid, t)
        {
            // SAFETY: plain kill(2) call.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
    }
    match std::fs::remove_dir_all(&paths.dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => verbose(format!("cleanup of {} failed: {e}", paths.dir.display())),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Swept {
    pub name: String,
    pub state: Option<SessionState>,
}

pub fn sweep_in(root: &Path) -> Vec<Swept> {
    let mut swept = Vec::new();
    let Ok(rd) = std::fs::read_dir(root) else {
        return swept;
    };
    for entry in rd.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let paths = SessionPaths::new(root, &name);
        if let Liveness::Stale(meta) = classify(&paths) {
            verbose(format!("removing stale session '{name}'"));
            cleanup(&paths, meta.as_ref());
            swept.push(Swept {
                name,
                state: meta.map(|m| m.state),
            });
        }
    }
    swept
}

/// Remove every stale session under the sessions root. Never fails.
pub fn sweep() -> Vec<Swept> {
    sweep_in(&sessions_root())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::meta::{sample, write_atomic};

    #[test]
    fn parse_state_after_tricky_comm() {
        assert_eq!(parse_state("1 (a) b) Z 0 0"), Some('Z'));
        assert_eq!(parse_state("1 (sleep) S 0 0"), Some('S'));
        assert_eq!(parse_state("garbage"), None);
    }

    #[test]
    fn zombies_are_not_alive() {
        #[expect(
            clippy::disallowed_methods,
            reason = "test needs a short-lived zombie child"
        )]
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        let ticks = proc_start_ticks(pid).unwrap();
        // wait until it exited without reaping it (it stays a zombie)
        for _ in 0..200 {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            if parse_state(&stat) == Some('Z') {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!is_alive(pid, ticks));
        child.wait().unwrap();
    }

    #[test]
    fn parse_stat_with_tricky_comm() {
        // after the last ')': state is field 3, so starttime (field 22) is the 20th token
        let tail: Vec<String> = (4..=21).map(|i| i.to_string()).collect();
        let stat = &format!("123 (a) b) c) S {} 987654 17 18", tail.join(" "));
        assert_eq!(parse_start_ticks(stat), Some(987654));
        assert_eq!(parse_start_ticks("garbage"), None);
        assert_eq!(parse_start_ticks("1 (x) S 1"), None);
    }

    #[test]
    fn own_ticks_stable() {
        let a = proc_start_ticks(std::process::id()).unwrap();
        assert_eq!(proc_start_ticks(std::process::id()), Some(a));
        assert!(is_alive(std::process::id(), a));
        assert!(!is_alive(std::process::id(), a + 1));
        assert_eq!(proc_start_ticks(u32::MAX - 1), None);
    }

    #[test]
    fn classify_live_stale_starting() {
        let root = tempfile::tempdir().unwrap();
        let me = std::process::id();
        let ticks = proc_start_ticks(me).unwrap();

        let live = SessionPaths::new(root.path(), "live");
        live.create_session_dir().unwrap();
        write_atomic(&live.session_json, &sample("live", me, ticks)).unwrap();
        assert!(matches!(classify(&live), Liveness::Live(_)));

        // dead pid
        let dead = SessionPaths::new(root.path(), "dead");
        dead.create_session_dir().unwrap();
        write_atomic(&dead.session_json, &sample("dead", u32::MAX - 1, 1)).unwrap();
        assert!(matches!(classify(&dead), Liveness::Stale(Some(_))));

        // pid reuse: right pid, wrong start time
        let reused = SessionPaths::new(root.path(), "reused");
        reused.create_session_dir().unwrap();
        write_atomic(&reused.session_json, &sample("reused", me, ticks + 1)).unwrap();
        assert!(matches!(classify(&reused), Liveness::Stale(Some(_))));

        // no session.json, fresh dir
        let starting = SessionPaths::new(root.path(), "starting");
        starting.create_session_dir().unwrap();
        assert_eq!(classify(&starting), Liveness::Starting);
    }

    #[test]
    fn classify_old_dir_without_json_is_stale() {
        let root = tempfile::tempdir().unwrap();
        let p = SessionPaths::new(root.path(), "old");
        p.create_session_dir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::open(&p.dir)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(classify(&p), Liveness::Stale(None));
    }

    #[test]
    fn sweep_removes_only_stale() {
        let root = tempfile::tempdir().unwrap();
        let me = std::process::id();
        let ticks = proc_start_ticks(me).unwrap();
        let live = SessionPaths::new(root.path(), "live");
        live.create_session_dir().unwrap();
        write_atomic(&live.session_json, &sample("live", me, ticks)).unwrap();
        let dead = SessionPaths::new(root.path(), "dead");
        dead.create_session_dir().unwrap();
        let mut m = sample("dead", u32::MAX - 1, 1);
        m.state = SessionState::DisplayLost;
        write_atomic(&dead.session_json, &m).unwrap();
        std::fs::write(root.path().join("stray-file"), "x").unwrap();

        let swept = sweep_in(root.path());
        assert_eq!(
            swept,
            vec![Swept {
                name: "dead".into(),
                state: Some(SessionState::DisplayLost)
            }]
        );
        assert!(live.dir.exists());
        assert!(!dead.dir.exists());
        assert!(root.path().join("stray-file").exists());
        assert!(sweep_in(&root.path().join("missing")).is_empty());
    }
}
