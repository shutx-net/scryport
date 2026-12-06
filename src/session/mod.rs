pub mod dir;
pub mod meta;
pub mod protocol;
pub mod stale;

use crate::cli::error::CliError;

pub const DEFAULT_SESSION: &str = "default";

/// Session names: `^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$`.
pub fn validate_name(name: &str) -> Result<(), CliError> {
    let b = name.as_bytes();
    let ok = !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(CliError::usage(format!("invalid session name '{name}'"))
            .hint("use 1-64 characters from [A-Za-z0-9_.-], starting with a letter or digit"))
    }
}

/// Resolve the session name: flag > environment value > `default`. The
/// environment value is passed in so tests need not touch the process env.
pub fn resolve_name_from(flag: Option<&str>, env: Option<&str>) -> Result<String, CliError> {
    let name = flag
        .or(env.filter(|s| !s.is_empty()))
        .unwrap_or(DEFAULT_SESSION);
    validate_name(name)?;
    Ok(name.to_string())
}

pub fn resolve_name(flag: Option<&str>) -> Result<String, CliError> {
    resolve_name_from(flag, std::env::var("SCRYPORT_SESSION").ok().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["default", "a", "A1", "a_b.c-d", &"a".repeat(64), "0x"] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-a",
            ".a",
            "_a",
            "a/b",
            "a b",
            "a\n",
            "é",
            &"a".repeat(65),
            "../x",
        ] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
        assert_eq!(validate_name("a/b").unwrap_err().code.exit_code(), 2);
    }

    #[test]
    fn resolution_order() {
        assert_eq!(resolve_name_from(Some("f"), Some("e")).unwrap(), "f");
        assert_eq!(resolve_name_from(None, Some("e")).unwrap(), "e");
        assert_eq!(resolve_name_from(None, Some("")).unwrap(), "default");
        assert_eq!(resolve_name_from(None, None).unwrap(), "default");
        assert!(resolve_name_from(None, Some("bad/x")).is_err());
    }
}
