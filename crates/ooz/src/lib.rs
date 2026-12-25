//! Decoder for Oodle's Kraken, Mermaid, Selkie, Leviathan, LZNA, BitKnit and LZB16, vendored from
//! oozextract 0.5.8 (https://github.com/lvlvllvlvllvlvl/oozextract, MIT, after ooz by powzix).
//! Reading from async streams and logging were taken out, and with them the libraries they need.
#![allow(clippy::all, dead_code, unused_imports, unexpected_cfgs, unused_variables)]
#![forbid(unsafe_code)]
mod algorithm;
mod decoder;
mod ooz;
pub use crate::ooz::error::OozError;
pub use crate::ooz::Extractor;
