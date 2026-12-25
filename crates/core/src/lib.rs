//! 7-Zip's formats and codecs in Rust.
#![allow(clippy::needless_range_loop, clippy::precedence, clippy::many_single_char_names)]
pub mod arc;
pub mod codec;
pub mod crypto;
pub mod error;
pub mod extract;
pub mod fmt;
pub mod hash;
pub mod io;
pub mod scan;
pub mod tmp;
pub mod update;
pub mod util;
pub use error::{Error, Result};
