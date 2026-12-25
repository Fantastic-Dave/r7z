//! What differs between the platforms the game is built for (r7z: only what reading archives needs).
use anyhow::{Context, Result};

pub struct Platform {
    pub name: &'static str,
    /// The game's executable, looked for beside or above an archive.
    pub exe: &'static str,
    /// The first letter of the resource extensions, and byte +0x19 of an archive's header.
    pub letter: u8,
    /// The executable's `.rdata` as its virtual address and bytes.
    pub rdata: fn(read: &dyn Fn(u64, usize) -> Result<Vec<u8>>) -> Result<(u64, Vec<u8>)>,
    /// The key records and cipher tables in it.
    pub keys: fn(va: u64, rdata: &[u8]) -> Result<crate::exe::Found>,
}
pub static PLATFORMS: [&Platform; 2] = [&XBOX_SERIES, &PS5];
pub static PS5: Platform = Platform { name: "PS5", exe: "eboot.bin", letter: b'p', rdata: crate::exe::ps5_image, keys: crate::exe::scan_ps5 };
pub static XBOX_SERIES: Platform = Platform { name: "Xbox Series", exe: "game_scarlett_master.exe", letter: b'z', rdata: crate::exe::pe_rdata, keys: crate::exe::scan };

pub fn by_letter(letter: u8) -> Result<&'static Platform> {
    PLATFORMS.iter().copied().find(|p| p.letter == letter).with_context(|| format!("platform letter '{}' is not known", letter.escape_ascii()))
}
