use std::io;

/// The result of a deskwing call.
pub type Result<T> = std::result::Result<T, Error>;

/// What can go wrong in a deskwing call.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The platform, or the current session, cannot do this.
    #[error("not supported here: {0}")]
    Unsupported(&'static str),

    /// The operating system refused, usually because the user has not granted a permission.
    #[error("permission denied: {0}")]
    PermissionDenied(&'static str),

    /// A call to the operating system failed.
    #[error("{context}: {source}")]
    Os {
        /// What deskwing was doing.
        context: &'static str,
        /// The error the operating system gave.
        #[source]
        source: io::Error,
    },

    /// An argument was not valid.
    #[error("invalid input: {0}")]
    Invalid(String),

    /// Any other failure.
    #[error("{0}")]
    Other(String),
}

impl Error {
    /// Wraps the last error of the operating system.
    #[allow(dead_code)]
    pub(crate) fn last_os(context: &'static str) -> Self {
        Self::Os {
            context,
            source: io::Error::last_os_error(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn other(error: impl std::fmt::Display) -> Self {
        Self::Other(error.to_string())
    }
}
