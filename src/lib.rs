//! Compact, typed, seekable storage for chess games, convertible to and from PGN.
//!
//! See `docs/SPEC.md` for the file format.

pub mod eco;
pub mod export;
pub mod fields;
pub mod file;
pub mod moves;
pub mod pgn;
pub mod positions;
pub mod query;
mod wire;

pub use fields::{Date, Game, Item, MATE, Value};
pub use file::{Block, BlockInfo, Reader, Writer};
pub use moves::Move;
pub use query::Query;
pub use wire::{Ints, Texts};

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The file is damaged or is not a chesstensors file.
    Corrupt(&'static str),
    /// The file needs a feature this version does not know.
    Unsupported(String),
    /// A game breaks the rules of the format.
    Invalid(String),
    /// A search that cannot be understood.
    Query(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Corrupt(s) => write!(f, "corrupt file: {s}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::Invalid(s) => write!(f, "invalid game: {s}"),
            Error::Query(s) => write!(f, "search: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
