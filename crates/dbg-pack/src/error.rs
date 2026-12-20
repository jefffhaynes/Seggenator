use std::path::PathBuf;

/// Errors from reading CMSIS-Packs.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file could not be read.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// A `.pack` file is not a ZIP archive this reader understands.
    #[error("{path}: {message}")]
    Archive {
        /// The archive.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// A pack description (`.pdsc`) is not valid.
    #[error("{path}: {message}")]
    Description {
        /// The description, or the pack holding it.
        path: PathBuf,
        /// What is wrong with it.
        message: String,
    },
    /// A flash algorithm (`.FLM`) is not valid.
    #[error("flash algorithm {name}: {message}")]
    Algorithm {
        /// The algorithm's file name within its pack.
        name: String,
        /// What is wrong with it.
        message: String,
    },
    /// A file the pack description names is missing from the pack.
    #[error("{pack}: {file} is missing from the pack")]
    Missing {
        /// The pack.
        pack: PathBuf,
        /// The file, relative to the pack's root.
        file: String,
    },
    /// No pack describes the chip.
    #[error("{0}")]
    NotFound(String),
    /// Several devices match the name.
    #[error("\"{name}\" matches several devices: {}; give the full name", candidates.join(", "))]
    Ambiguous {
        /// The name asked for.
        name: String,
        /// Some of the devices it matches.
        candidates: Vec<String>,
    },
    /// The device cannot be debugged by this engine.
    #[error("{0}")]
    Unsupported(String),
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, Error>;
