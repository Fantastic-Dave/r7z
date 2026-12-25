//! 7-Zip's formats and codecs in Rust.
#![allow(clippy::needless_range_loop, clippy::precedence, clippy::many_single_char_names)]
pub mod codec;
pub mod error;
pub mod io;
pub mod util;
pub use error::{Error, Result};
