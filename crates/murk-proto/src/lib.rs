//! Murk IRC protocol layer. Pure data, no I/O.

pub mod casemap;
pub mod ctcp;
pub mod dcc;
pub mod filehost;
pub mod format;
pub mod isupport;
pub mod markdown;
pub mod message;
pub mod runs;

pub use message::{Message, ParseError, Prefix, Tag};
