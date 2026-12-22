/// Errors of the core and of plugin code called by it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Two registrations claim the same name; the message names both plugins (CUS-10).
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("configuration: {0}")]
    Config(String),
    /// A request that is malformed or names something that does not exist (API-8).
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Dictionary(#[from] groundkit_dictionary::DictError),
    /// The link to the flight software or its adapter failed.
    #[error("{0}")]
    Link(String),
    #[error("{0}")]
    Storage(String),
    /// A running GDS did not answer a command-line tool, or answered with a failure of its own.
    #[error("{0}")]
    Server(String),
}

impl Error {
    pub fn link(message: impl std::fmt::Display) -> Self {
        Error::Link(message.to_string())
    }

    pub fn storage(message: impl std::fmt::Display) -> Self {
        Error::Storage(message.to_string())
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
