//! Reader for GTA VI's RPF9 archives, vendored from vicerpf-core 0.14.0 by Ethan Aldrich
//! (https://github.com/0x000NULL/vicerpf, MIT, see LICENSE). Keys and cipher tables are taken from
//! the user's own executable. Trimmed to reading; changes marked "r7z:" keep crafted files from using
//! up memory. The format is described in docs/FORMAT.md there.
#![allow(dead_code)]
pub mod crypto;
pub mod exe;
pub mod hash;
pub mod platform;
pub mod rpf;
