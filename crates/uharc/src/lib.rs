//! UHARC 0.6 decoder by James Carruthers (MIT), from
//! https://github.com/jamescarruthers/uharc-rs, without its command line.
#![forbid(unsafe_code)]
#![allow(clippy::all)]
pub mod archive;
pub mod codec;
pub mod crc;
pub mod crypto;
pub mod filter;
