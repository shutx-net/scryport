use serde::{Deserialize, Serialize};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Starting,
    Running,
    Exited,
    DisplayLost,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    pub name: String,
    pub protocol: u32,
    pub supervisor_pid: u32,
    pub supervisor_start_ticks: u64,
    pub started_at_ms: u64,
    pub state: SessionState,
    pub display: Option<String>,
    pub width: u32,
    pub height: u32,
    pub command: Vec<String>,
    pub cwd: PathBuf,
    pub app_pid: Option<u32>,
    pub app_start_ticks: Option<u64>,
    pub xvfb_pid: Option<u32>,
    pub xvfb_start_ticks: Option<u64>,
    pub idle_timeout_s: u64,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Write `<path>.tmp` (0600) then rename over `path`.
pub fn write_atomic(path: &Path, meta: &SessionMeta) -> std::io::Result<()> {
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let data = serde_json::to_vec_pretty(meta).map_err(std::io::Error::other)?;
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

pub fn read(path: &Path) -> std::io::Result<SessionMeta> {
    let data = std::fs::read(path)?;
    serde_json::from_slice(&data).map_err(std::io::Error::other)
}

#[cfg(test)]
pub fn sample(name: &str, pid: u32, ticks: u64) -> SessionMeta {
    SessionMeta {
        name: name.into(),
        protocol: 1,
        supervisor_pid: pid,
        supervisor_start_ticks: ticks,
        started_at_ms: 1,
        state: SessionState::Running,
        display: Some(":99".into()),
        width: 1280,
        height: 800,
        command: vec!["sh".into(), "-c".into(), "x".into()],
        cwd: "/tmp".into(),
        app_pid: None,
        app_start_ticks: None,
        xvfb_pid: None,
        xvfb_start_ticks: None,
        idle_timeout_s: 1800,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn round_trip() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("session.json");
        let mut m = sample("a", 5, 6);
        m.app_pid = Some(7);
        m.app_start_ticks = Some(8);
        write_atomic(&p, &m).unwrap();
        assert_eq!(read(&p).unwrap(), m);
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(!t.path().join("session.json.tmp").exists());
        m.state = SessionState::DisplayLost;
        write_atomic(&p, &m).unwrap();
        assert_eq!(read(&p).unwrap().state, SessionState::DisplayLost);
    }

    #[test]
    fn state_names() {
        assert_eq!(
            serde_json::to_string(&SessionState::DisplayLost).unwrap(),
            "\"display_lost\""
        );
    }

    #[test]
    fn read_garbage_fails() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("session.json");
        std::fs::write(&p, "{").unwrap();
        assert!(read(&p).is_err());
        assert!(read(&t.path().join("none")).is_err());
    }
}
