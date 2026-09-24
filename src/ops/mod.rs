//! Shared types for file-system-mutating operations (create/copy/move/
//! delete). Only [`OpError`] and the `mkdir` module exist so far (T9);
//! `OpKind`, `Destination`, `resolve_destination()` and `validate()` are
//! T13's job (see docs/DESIGN.md section 5's `ops/mod.rs` architecture
//! note).

pub mod mkdir;

/// Errors from an operation that mutates the file system.
#[derive(Debug, thiserror::Error)]
pub enum OpError {
    /// F2.6: the target name already exists, as a file or as a directory.
    /// Kept as its own variant (rather than folded into `Io`) so callers -
    /// the T11 mkdir dialog, and later the copy/move conflict handling - can
    /// show the exact wording `"<name>" already exists` without parsing an
    /// OS error string.
    #[error("\"{name}\" already exists")]
    AlreadyExists { name: String },

    /// Any other OS error (invalid characters such as `a?b`, access denied,
    /// a file blocking a path component, ...), shown using the underlying
    /// `io::Error`'s message (F2.6: "using the OS error text").
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl OpError {
    /// Builds an [`OpError::Io`] for an input that is rejected before any OS
    /// call is made (e.g. an empty name), so it still surfaces through the
    /// same "OS error text" path callers already handle.
    fn invalid_name(name: &str, reason: &str) -> Self {
        OpError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("\"{name}\": {reason}"),
        ))
    }
}
