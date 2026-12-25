use std::{fmt, io};

/// Everything that can go wrong while reading or writing an archive.
#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// The data is damaged.
    Data(String),
    /// Decoded fine but the checksum does not match.
    Crc,
    /// The archive is valid but uses something we do not implement.
    Unsupported(String),
    /// A password is needed and none was supplied.
    PasswordNeeded,
    WrongPassword,
    /// Not an archive of the format that was tried.
    NotArchive,
    Cancelled,
    Msg(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => match e.kind() {
                io::ErrorKind::UnexpectedEof => write!(f, "Unexpected end of data"),
                _ => write!(f, "{e}"),
            },
            Error::Data(s) if s.is_empty() => write!(f, "Data Error"),
            Error::Data(s) => write!(f, "Data Error : {s}"),
            Error::Crc => write!(f, "CRC Failed"),
            Error::Unsupported(s) => write!(f, "Unsupported Method : {s}"),
            Error::PasswordNeeded => write!(f, "Password is required"),
            Error::WrongPassword => write!(f, "Wrong password?"),
            Error::NotArchive => write!(f, "Cannot open the file as archive"),
            Error::Cancelled => write!(f, "Break signaled"),
            Error::Msg(s) => write!(f, "{s}"),
        }
    }
}
impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        // Errors tunnelled through `Read` come back out as themselves.
        if e.get_ref().map_or(false, |r| r.is::<Error>()) {
            return *e.into_inner().unwrap().downcast::<Error>().unwrap();
        }
        Error::Io(e)
    }
}
impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Io(e) => e,
            e => io::Error::new(io::ErrorKind::InvalidData, e),
        }
    }
}

pub fn data<T>(s: &str) -> Result<T> {
    Err(Error::Data(s.into()))
}
pub fn unsup<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Unsupported(s.into()))
}
pub fn msg<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Msg(s.into()))
}
/// Shorthand used inside `Read` implementations.
pub fn bad(s: &str) -> io::Error {
    Error::Data(s.into()).into()
}
