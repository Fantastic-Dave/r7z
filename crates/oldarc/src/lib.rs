//! Decoders for archives of the DOS, Amiga, Atari and Commodore era by Mike
//! Krueger and contributors (MIT or Apache-2.0), taken from
//! https://github.com/mkrueger/unarc-rs. Formats r7z reads itself (zip, rar,
//! 7z, arj, lha, cab, tar ...) and the unified interface are left out.
#![forbid(unsafe_code)]
#![allow(clippy::all, dead_code, unused_imports, unused_macros)]

#[macro_use]
pub(crate) mod macros;
pub mod date_time;
pub mod error;
pub mod limits;
pub use error::{ArchiveError, Result};
pub mod ace;
pub mod amiga;
pub mod arc;
pub mod atr;
pub mod cbm;
pub mod d64;
pub mod dms;
pub mod ha;
pub mod hyp;
pub mod ice;
pub mod jar;
pub mod lynx;
pub mod lzx;
pub mod packice;
pub mod sq;
pub mod sqz;
pub mod t64;
pub mod uc2;
pub mod zoo;
pub mod unified {
    /// Opens the volumes of a multi-volume archive by number.
    pub trait VolumeProvider: Send + Sync {
        fn open_volume(&self, volume_number: u32) -> Option<Box<dyn std::io::Read + Send>>;
    }
    impl std::fmt::Debug for dyn VolumeProvider {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "VolumeProvider")
        }
    }
}
