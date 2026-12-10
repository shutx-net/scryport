use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Every error code of the CLI (spec §7.2). No other codes exist.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    DependencyMissing,
    DisplayStartFailed,
    DisplayLost,
    AppStartFailed,
    WindowNotFound,
    VersionMismatch,
    Internal,
    Usage,
    OutOfBounds,
    UnknownKey,
    UnsupportedCharacter,
    SessionNotFound,
    SessionExists,
    Timeout,
    AppExited,
    AppNotRunning,
    AdapterNotConnected,
    MethodNotSupported,
    NodeNotFound,
    AdapterError,
    ImageMismatch,
    ExpectMismatch,
    TestFailed,
    TestError,
    Interrupted,
}

impl ErrorCode {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "exhaustive list used by the §7.2 exit-code table test"
        )
    )]
    pub const ALL: [ErrorCode; 25] = [
        ErrorCode::DependencyMissing,
        ErrorCode::DisplayStartFailed,
        ErrorCode::DisplayLost,
        ErrorCode::AppStartFailed,
        ErrorCode::WindowNotFound,
        ErrorCode::VersionMismatch,
        ErrorCode::Internal,
        ErrorCode::Usage,
        ErrorCode::OutOfBounds,
        ErrorCode::UnknownKey,
        ErrorCode::UnsupportedCharacter,
        ErrorCode::SessionNotFound,
        ErrorCode::SessionExists,
        ErrorCode::Timeout,
        ErrorCode::AppExited,
        ErrorCode::AppNotRunning,
        ErrorCode::AdapterNotConnected,
        ErrorCode::MethodNotSupported,
        ErrorCode::NodeNotFound,
        ErrorCode::AdapterError,
        ErrorCode::ImageMismatch,
        ErrorCode::ExpectMismatch,
        ErrorCode::TestFailed,
        ErrorCode::TestError,
        ErrorCode::Interrupted,
    ];

    /// Process exit code (1 runtime, 2 usage, 3 session state, 4 timeout, 5 app not running,
    /// 6 check did not hold).
    pub fn exit_code(self) -> i32 {
        use ErrorCode::*;
        match self {
            DependencyMissing | DisplayStartFailed | DisplayLost | AppStartFailed
            | WindowNotFound | VersionMismatch | Internal | NodeNotFound | AdapterError
            | TestError | Interrupted => 1,
            Usage | OutOfBounds | UnknownKey | UnsupportedCharacter | MethodNotSupported => 2,
            SessionNotFound | SessionExists | AdapterNotConnected => 3,
            Timeout => 4,
            AppExited | AppNotRunning => 5,
            ImageMismatch | ExpectMismatch | TestFailed => 6,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::DependencyMissing => "dependency_missing",
            ErrorCode::DisplayStartFailed => "display_start_failed",
            ErrorCode::DisplayLost => "display_lost",
            ErrorCode::AppStartFailed => "app_start_failed",
            ErrorCode::WindowNotFound => "window_not_found",
            ErrorCode::VersionMismatch => "version_mismatch",
            ErrorCode::Internal => "internal",
            ErrorCode::Usage => "usage",
            ErrorCode::OutOfBounds => "out_of_bounds",
            ErrorCode::UnknownKey => "unknown_key",
            ErrorCode::UnsupportedCharacter => "unsupported_character",
            ErrorCode::SessionNotFound => "session_not_found",
            ErrorCode::SessionExists => "session_exists",
            ErrorCode::Timeout => "timeout",
            ErrorCode::AppExited => "app_exited",
            ErrorCode::AppNotRunning => "app_not_running",
            ErrorCode::AdapterNotConnected => "adapter_not_connected",
            ErrorCode::MethodNotSupported => "method_not_supported",
            ErrorCode::NodeNotFound => "node_not_found",
            ErrorCode::AdapterError => "adapter_error",
            ErrorCode::ImageMismatch => "image_mismatch",
            ErrorCode::ExpectMismatch => "expect_mismatch",
            ErrorCode::TestFailed => "test_failed",
            ErrorCode::TestError => "test_error",
            ErrorCode::Interrupted => "interrupted",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CliError {
    pub code: ErrorCode,
    pub message: String,
    pub hint: Option<String>,
    pub details: Option<Value>,
}

impl CliError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        CliError {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Usage, message)
    }

    pub fn to_json(&self) -> Value {
        let mut err = Map::new();
        err.insert("code".into(), json!(self.code));
        err.insert("message".into(), json!(self.message));
        if let Some(h) = &self.hint {
            err.insert("hint".into(), json!(h));
        }
        if let Some(d) = &self.details {
            err.insert("details".into(), d.clone());
        }
        json!({"ok": false, "error": Value::Object(err)})
    }

    /// Parse an error envelope (`{"ok":false,"error":{...}}`).
    pub fn from_json(v: &Value) -> Option<CliError> {
        let err = v.get("error")?;
        let code: ErrorCode = serde_json::from_value(err.get("code")?.clone()).ok()?;
        Some(CliError {
            code,
            message: err.get("message")?.as_str()?.to_string(),
            hint: err.get("hint").and_then(Value::as_str).map(String::from),
            details: err.get("details").cloned(),
        })
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for CliError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_match_spec() {
        use ErrorCode::*;
        let table = [
            (DependencyMissing, 1),
            (DisplayStartFailed, 1),
            (DisplayLost, 1),
            (AppStartFailed, 1),
            (WindowNotFound, 1),
            (VersionMismatch, 1),
            (Internal, 1),
            (Usage, 2),
            (OutOfBounds, 2),
            (UnknownKey, 2),
            (UnsupportedCharacter, 2),
            (SessionNotFound, 3),
            (SessionExists, 3),
            (Timeout, 4),
            (AppExited, 5),
            (AppNotRunning, 5),
            (AdapterNotConnected, 3),
            (MethodNotSupported, 2),
            (NodeNotFound, 1),
            (AdapterError, 1),
            (ImageMismatch, 6),
            (ExpectMismatch, 6),
            (TestFailed, 6),
            (TestError, 1),
            (Interrupted, 1),
        ];
        assert_eq!(table.len(), ErrorCode::ALL.len());
        for (c, e) in table {
            assert_eq!(c.exit_code(), e, "{c:?}");
            assert!(ErrorCode::ALL.contains(&c));
        }
    }

    #[test]
    fn serde_names_match_as_str() {
        for c in ErrorCode::ALL {
            assert_eq!(serde_json::to_value(c).unwrap(), json!(c.as_str()));
        }
    }

    #[test]
    fn envelope_shape_omits_absent_fields() {
        let v = CliError::new(ErrorCode::Usage, "bad").to_json();
        assert_eq!(
            v,
            json!({"ok": false, "error": {"code": "usage", "message": "bad"}})
        );
        let v = CliError::new(ErrorCode::Timeout, "slow")
            .hint("h")
            .details(json!({"timeout_ms": 5}))
            .to_json();
        assert_eq!(
            v,
            json!({"ok": false, "error": {"code": "timeout", "message": "slow", "hint": "h", "details": {"timeout_ms": 5}}})
        );
    }

    #[test]
    fn from_json_round_trip() {
        let e = CliError::new(ErrorCode::AppExited, "gone")
            .hint("x")
            .details(json!({"exit_code": 1}));
        assert_eq!(CliError::from_json(&e.to_json()), Some(e));
        assert_eq!(CliError::from_json(&json!({"ok": true})), None);
        assert_eq!(
            CliError::from_json(&json!({"error": {"code": "nope", "message": "m"}})),
            None
        );
    }
}
