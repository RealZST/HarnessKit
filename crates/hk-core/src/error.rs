use serde::Serialize;
use std::fmt;

/// A refusal the user can do something about. The UI words each one in the
/// user's language, by its code; `Display` is the English the CLI prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum Refusal {
    /// ZCode has plugins switched off as a whole, so none can be enabled.
    ZcodePluginsOff,
    /// A dsh patch row without an id, which no override can target.
    DshRowWithoutId {
        #[serde(skip)]
        name: String,
        #[serde(skip)]
        source: String,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZcodePluginsOff => write!(
                f,
                "Plugins are turned off in ZCode's config (`plugins.enabled` is false), \
                 so no plugin can be enabled."
            ),
            Self::DshRowWithoutId { name, source } => write!(
                f,
                "the insert row for '{name}' has no id — add an `id:` to the row in \
                 cordis.patch.yml so a patch override can target it ({source})"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(into = "WireError")]
pub enum HkError {
    /// Extension, agent, project, or config entry not found
    NotFound(String),
    /// Network request failed (timeout, DNS, connection refused)
    Network(String),
    /// File or directory permission denied
    PermissionDenied(String),
    /// Config file is malformed or corrupted
    ConfigCorrupted(String),
    /// Operation would conflict with existing state
    Conflict(String),
    /// Path is outside allowed directories (security)
    PathNotAllowed(String),
    /// Database operation failed
    Database(String),
    /// External tool/command failed
    CommandFailed(String),
    /// Input validation failed
    Validation(String),
    /// Catch-all for unexpected errors
    Internal(String),
    /// The action is ruled out by a state the user can change
    Refused(Refusal),
}

/// An error as the UI receives it: the variant as `kind`, its English wording
/// as `message` and, for a refusal, the code the UI words it by.
#[derive(Serialize)]
struct WireError {
    kind: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    refusal: Option<Refusal>,
}

impl From<HkError> for WireError {
    fn from(error: HkError) -> Self {
        let (kind, message) = match error {
            HkError::NotFound(message) => ("NotFound", message),
            HkError::Network(message) => ("Network", message),
            HkError::PermissionDenied(message) => ("PermissionDenied", message),
            HkError::ConfigCorrupted(message) => ("ConfigCorrupted", message),
            HkError::Conflict(message) => ("Conflict", message),
            HkError::PathNotAllowed(message) => ("PathNotAllowed", message),
            HkError::Database(message) => ("Database", message),
            HkError::CommandFailed(message) => ("CommandFailed", message),
            HkError::Validation(message) => ("Validation", message),
            HkError::Internal(message) => ("Internal", message),
            HkError::Refused(refusal) => {
                return Self {
                    kind: "Refused",
                    message: refusal.to_string(),
                    refusal: Some(refusal),
                };
            }
        };
        Self {
            kind,
            message,
            refusal: None,
        }
    }
}

impl fmt::Display for HkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(msg) => write!(f, "Not found: {msg}"),
            Self::Network(msg) => write!(f, "Network error: {msg}"),
            Self::PermissionDenied(msg) => write!(f, "Permission denied: {msg}"),
            Self::ConfigCorrupted(msg) => write!(f, "Config error: {msg}"),
            Self::Conflict(msg) => write!(f, "Conflict: {msg}"),
            Self::PathNotAllowed(msg) => write!(f, "Path not allowed: {msg}"),
            Self::Database(msg) => write!(f, "Database error: {msg}"),
            Self::CommandFailed(msg) => write!(f, "Command failed: {msg}"),
            Self::Validation(msg) => write!(f, "Validation error: {msg}"),
            Self::Internal(msg) => write!(f, "Internal error: {msg}"),
            Self::Refused(refusal) => write!(f, "{refusal}"),
        }
    }
}

impl std::error::Error for HkError {}

impl From<rusqlite::Error> for HkError {
    fn from(e: rusqlite::Error) -> Self {
        Self::Database(e.to_string())
    }
}

impl From<std::io::Error> for HkError {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied(e.to_string()),
            std::io::ErrorKind::NotFound => Self::NotFound(e.to_string()),
            _ => Self::Internal(e.to_string()),
        }
    }
}

impl From<reqwest::Error> for HkError {
    fn from(e: reqwest::Error) -> Self {
        Self::Network(e.to_string())
    }
}

impl From<serde_json::Error> for HkError {
    fn from(e: serde_json::Error) -> Self {
        Self::ConfigCorrupted(e.to_string())
    }
}

impl From<toml::de::Error> for HkError {
    fn from(e: toml::de::Error) -> Self {
        Self::ConfigCorrupted(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_reaches_the_ui_with_its_code_and_other_errors_without_one() {
        let refusal = Refusal::ZcodePluginsOff;
        let refused = serde_json::to_value(HkError::Refused(refusal.clone())).unwrap();
        assert_eq!(
            refused,
            serde_json::json!({
                "kind": "Refused",
                "message": refusal.to_string(),
                "refusal": { "code": "zcode_plugins_off" },
            })
        );
        let other = serde_json::to_value(HkError::NotFound("x".into())).unwrap();
        assert_eq!(
            other,
            serde_json::json!({ "kind": "NotFound", "message": "x" })
        );
    }

    #[test]
    fn test_from_rusqlite_error() {
        let err = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(1), Some("test".into()));
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::Database(_)));
        assert!(hk.to_string().contains("Database error"));
    }

    #[test]
    fn test_from_io_error_permission_denied() {
        let err = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "no access");
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::PermissionDenied(_)));
    }

    #[test]
    fn test_from_io_error_not_found() {
        let err = std::io::Error::new(std::io::ErrorKind::NotFound, "file missing");
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::NotFound(_)));
    }

    #[test]
    fn test_from_io_error_other() {
        let err = std::io::Error::other("something else");
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::Internal(_)));
    }

    #[test]
    fn test_from_reqwest_error() {
        // Build a reqwest error by trying to parse an invalid URL
        let err = reqwest::blocking::Client::new()
            .get("http://[invalid")
            .build()
            .unwrap_err();
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::Network(_)));
    }

    #[test]
    fn test_from_serde_json_error() {
        let err = serde_json::from_str::<serde_json::Value>("not json").unwrap_err();
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::ConfigCorrupted(_)));
    }

    #[test]
    fn test_from_toml_error() {
        let err = toml::from_str::<toml::Value>("= invalid").unwrap_err();
        let hk: HkError = err.into();
        assert!(matches!(hk, HkError::ConfigCorrupted(_)));
        assert!(hk.to_string().contains("Config error"));
    }

    #[test]
    fn test_validation_variant() {
        let hk = HkError::Validation("bad input".into());
        assert!(matches!(hk, HkError::Validation(_)));
        assert_eq!(hk.to_string(), "Validation error: bad input");
    }

    #[test]
    fn test_display_all_variants() {
        let variants = vec![
            HkError::NotFound("x".into()),
            HkError::Network("x".into()),
            HkError::PermissionDenied("x".into()),
            HkError::ConfigCorrupted("x".into()),
            HkError::Conflict("x".into()),
            HkError::PathNotAllowed("x".into()),
            HkError::Database("x".into()),
            HkError::CommandFailed("x".into()),
            HkError::Validation("x".into()),
            HkError::Internal("x".into()),
        ];
        for v in &variants {
            // All variants should produce non-empty display strings
            assert!(!v.to_string().is_empty());
        }
    }

    #[test]
    fn test_serialize_format() {
        let err = HkError::Network("timeout".into());
        let json = serde_json::to_string(&err).unwrap();
        assert!(json.contains("\"kind\":\"Network\""));
        assert!(json.contains("\"message\":\"timeout\""));
    }
}
