//! Errors.

/// What went wrong, in words a person or an agent can act on.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The file could not be read.
    #[error("{0}")]
    Io(String),
    /// The file is not an ELF file this crate understands, or its DWARF is malformed.
    #[error("{0}")]
    Format(String),
    /// No symbol, variable, member or source line matches.
    #[error("{0}")]
    NotFound(String),
    /// The expression or location could not be parsed.
    #[error("{0}")]
    Syntax(String),
    /// The request is understood but cannot be answered, such as reading a variable the
    /// compiler optimized out, or indexing past the end of an array.
    #[error("{0}")]
    Unavailable(String),
    /// A value does not fit the variable's type.
    #[error("{0}")]
    Type(String),
    /// Target memory could not be read.
    #[error("{0}")]
    Memory(String),
}

impl Error {
    pub(crate) fn io(m: impl Into<String>) -> Self {
        Error::Io(m.into())
    }
    pub(crate) fn format(m: impl Into<String>) -> Self {
        Error::Format(m.into())
    }
    pub(crate) fn not_found(m: impl Into<String>) -> Self {
        Error::NotFound(m.into())
    }
    pub(crate) fn syntax(m: impl Into<String>) -> Self {
        Error::Syntax(m.into())
    }
    pub(crate) fn unavailable(m: impl Into<String>) -> Self {
        Error::Unavailable(m.into())
    }
    pub(crate) fn type_error(m: impl Into<String>) -> Self {
        Error::Type(m.into())
    }
}

impl From<gimli::Error> for Error {
    fn from(e: gimli::Error) -> Self {
        Error::Format(format!("malformed DWARF: {e}"))
    }
}

/// A `Result` with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;
