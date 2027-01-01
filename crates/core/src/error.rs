/// The one error type of Podnest. The codes and statuses are the table in `docs/api.md`.
///
/// Printing it gives the full text for the log. Only `public_message` may be sent to a person.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{field}: {message}")]
    Invalid { field: String, message: String },
    #[error("signed out")]
    SignedOut,
    #[error("the permission {permission} is missing")]
    Forbidden { permission: String },
    #[error("{what} not found")]
    NotFound { what: String },
    #[error("{message}")]
    Conflict { message: String },
    #[error("too many tries")]
    TooMany,
    #[error("not built yet")]
    NotBuiltYet,
    /// It is built, but this version leaves it out. `what` starts the sentence "… is planned."
    #[error("{what} is planned")]
    Planned { what: String },
    #[error("{0:#}")]
    Internal(#[from] anyhow::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn invalid(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid { field: field.into(), message: message.into() }
    }

    /// `what` is the kind of thing in plain words, such as "project".
    pub fn not_found(what: impl Into<String>) -> Self {
        Self::NotFound { what: what.into() }
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict { message: message.into() }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid { .. } => "invalid",
            Self::SignedOut => "signed_out",
            Self::Forbidden { .. } => "forbidden",
            Self::NotFound { .. } => "not_found",
            Self::Conflict { .. } => "conflict",
            Self::TooMany => "too_many",
            Self::NotBuiltYet => "not_built_yet",
            Self::Planned { .. } => "planned",
            Self::Internal(_) => "internal",
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid { .. } => 400,
            Self::SignedOut => 401,
            Self::Forbidden { .. } => 403,
            Self::NotFound { .. } => 404,
            Self::Conflict { .. } => 409,
            Self::TooMany => 429,
            Self::NotBuiltYet | Self::Planned { .. } => 501,
            Self::Internal(_) => 500,
        }
    }

    /// The text a person sees. It never holds the cause of an internal error.
    pub fn public_message(&self) -> String {
        match self {
            Self::Invalid { message, .. } | Self::Conflict { message } => message.clone(),
            Self::SignedOut => "Please sign in.".into(),
            Self::Forbidden { permission } => format!("You need the permission {permission}."),
            Self::NotFound { what } => format!("This {what} was not found."),
            Self::TooMany => "Too many tries. Please wait and try again.".into(),
            Self::NotBuiltYet => "This is planned, but not built yet.".into(),
            Self::Planned { what } => {
                format!("{what} is planned. It is not ready in this version of Podnest.")
            }
            Self::Internal(error) if is_disk_full(error) => {
                "A disk of the server is full, so this could not be saved. Free some space and try \
                 again."
                    .into()
            }
            Self::Internal(_) => {
                "Something went wrong. The details are in Podnest's log.".to_owned()
            }
        }
    }
}

/// How Linux, SQLite and PostgreSQL say it. By its text, because it may come out of Docker or a
/// container, too.
fn is_disk_full(error: &anyhow::Error) -> bool {
    let says = ["no space left on device", "database or disk is full"];
    error.chain().any(|cause| {
        let text = cause.to_string().to_lowercase();
        says.iter().any(|full| text.contains(full))
    })
}

/// Turns the error of another library into `Error::Internal`: `read(path).internal()?`.
pub trait OrInternal<T> {
    fn internal(self) -> Result<T>;
}

impl<T, E: Into<anyhow::Error>> OrInternal<T> for std::result::Result<T, E> {
    fn internal(self) -> Result<T> {
        self.map_err(|error| Error::Internal(error.into()))
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Internal(error.into())
    }
}

#[cfg(feature = "database")]
impl From<sea_orm::DbErr> for Error {
    fn from(error: sea_orm::DbErr) -> Self {
        Self::Internal(anyhow::Error::new(error).context("database"))
    }
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn codes_and_statuses_are_the_ones_in_api_md() {
        let table = [
            (Error::invalid("name", "The name is empty."), "invalid", 400),
            (Error::SignedOut, "signed_out", 401),
            (Error::Forbidden { permission: "deploys.create".into() }, "forbidden", 403),
            (Error::not_found("project"), "not_found", 404),
            (Error::conflict("It was changed since."), "conflict", 409),
            (Error::TooMany, "too_many", 429),
            (Error::NotBuiltYet, "not_built_yet", 501),
            (Error::Planned { what: "Moving an app".into() }, "planned", 501),
            (Error::Internal(anyhow!("x")), "internal", 500),
        ];
        for (error, code, status) in table {
            assert_eq!((error.code(), error.status()), (code, status));
            assert!(!error.public_message().is_empty());
        }
    }

    #[test]
    fn forbidden_names_the_permission() {
        let error = Error::Forbidden { permission: "deploys.create".into() };
        assert_eq!(error.public_message(), "You need the permission deploys.create.");
    }

    #[test]
    fn internal_errors_hide_their_cause() {
        let error = Error::Internal(anyhow!("password is hunter2"));
        assert!(!error.public_message().contains("hunter2"));
        assert_eq!(
            error.public_message(),
            "Something went wrong. The details are in Podnest's log."
        );
    }

    #[test]
    fn a_full_disk_is_named() {
        let linux = std::io::Error::from_raw_os_error(28);
        let sqlite = anyhow!("(code: 13) database or disk is full").context("database");
        for error in [linux.into(), Error::Internal(sqlite)] {
            assert_eq!(error.code(), "internal", "{error}");
            assert!(error.public_message().contains("full"), "{error}");
        }
    }

    #[test]
    fn the_log_text_of_an_internal_error_has_every_cause() {
        let error = Error::Internal(anyhow!("disk full").context("could not save"));
        assert_eq!(error.to_string(), "could not save: disk full");
    }

    #[test]
    fn any_error_can_become_internal() {
        fn parse() -> Result<u8> {
            "x".parse::<u8>().internal()
        }
        assert_eq!(parse().unwrap_err().code(), "internal");
    }
}
