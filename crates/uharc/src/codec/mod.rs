//! Decompression back-ends.
//!
//! UnUHARC 0.6b dispatches on a *method* byte (`0x40705c`).  The byte table at
//! `0x4228c2` maps methods to families; within a family the low bits select the
//! dictionary size (`1 KB << (method - family_base)`).
//!
//! | methods      | family | decoder entry (init / run)  |
//! |--------------|--------|-----------------------------|
//! | 0x00         | STORE  | - / `0x40b4bb`              |
//! | 0x01         | RLE    | - / `0x40b504`              |
//! | 0x02..=0x07  | LZ78   | `0x40b5f1` / `0x40b8df`     |
//! | 0x08..=0x17  | LZP    | `0x40bc62` / `0x40c305`     |
//! | 0x18..=0x27  | PPM    | `0x40cdd1` / `0x40f962`     |
//! | 0x28..=0x57  | ALZ    | `0x413c76` / `0x414bf3`     |
//!
//! ALZ:1 = 0x28.., ALZ:2 = 0x38.., ALZ:3 = 0x48..
//!
//! Every decoder has the same contract:
//!
//! * `input`     – the (already decrypted) compressed bytes;
//! * `out_len`   – exact number of bytes to produce;
//! * `file_ends` – cumulative end offsets of the files inside the solid
//!   stream (`None` for the contents-table streams).  Several decoders reset or
//!   re-tune their models at file boundaries, mirroring `0x40807f`.

pub mod store;
pub mod rle;
pub mod lz78;
pub mod lzp;
pub mod ppm;
pub mod alz;

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    UnknownMethod(u8),
    /// The decoder needed more input than was provided.
    InputExhausted,
    /// Structurally invalid data (bad symbol, impossible distance, ...).
    Corrupt(&'static str),
    Unimplemented(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::UnknownMethod(m) => write!(f, "unknown compression method 0x{m:02x}"),
            DecodeError::InputExhausted => write!(f, "unexpected end of compressed data"),
            DecodeError::Corrupt(s) => write!(f, "corrupt compressed data: {s}"),
            DecodeError::Unimplemented(s) => write!(f, "not implemented: {s}"),
        }
    }
}

impl std::error::Error for DecodeError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Store,
    Rle,
    Lz78,
    Lzp,
    Ppm,
    Alz,
}

impl Family {
    pub fn of(method: u8) -> Option<Family> {
        Some(match method {
            0x00 => Family::Store,
            0x01 => Family::Rle,
            0x02..=0x07 => Family::Lz78,
            0x08..=0x17 => Family::Lzp,
            0x18..=0x27 => Family::Ppm,
            0x28..=0x57 => Family::Alz,
            _ => return None,
        })
    }

    pub fn name(self, method: u8) -> String {
        match self {
            Family::Store => "STORE".into(),
            Family::Rle => "RLE".into(),
            Family::Lz78 => "LZ78".into(),
            Family::Lzp => "LZP".into(),
            Family::Ppm => "PPM".into(),
            Family::Alz => format!("ALZ:{}", (method - 0x28) / 16 + 1),
        }
    }
}

/// Dictionary size in bytes implied by a method byte.
pub fn dictionary_size(method: u8) -> Option<u32> {
    let base = match Family::of(method)? {
        Family::Store | Family::Rle => return None,
        Family::Lz78 => 0x02,
        Family::Lzp => 0x08,
        Family::Ppm => 0x18,
        Family::Alz => 0x28 + ((method - 0x28) / 16) * 16,
    };
    Some(1024u32 << (method - base))
}

pub fn decode(method: u8, input: &[u8], out_len: usize, file_ends: Option<&[u32]>) -> Result<Vec<u8>, DecodeError> {
    if out_len == 0 {
        return Ok(Vec::new());
    }
    match Family::of(method).ok_or(DecodeError::UnknownMethod(method))? {
        Family::Store => store::decode(input, out_len),
        Family::Rle => rle::decode(input, out_len),
        Family::Lz78 => lz78::decode(method, input, out_len, file_ends),
        Family::Lzp => lzp::decode(method, input, out_len, file_ends),
        Family::Ppm => ppm::decode(method, input, out_len, file_ends),
        Family::Alz => alz::decode(method, input, out_len, file_ends),
    }
}

/// Like [`decode`], but passes the archive header `flags2` byte to decoders
/// that depend on it (PPM uses bit 6 for a special-cased spreadsheet model).
pub fn decode_with_flags2(method: u8, input: &[u8], out_len: usize, file_ends: Option<&[u32]>, flags2: u8) -> Result<Vec<u8>, DecodeError> {
    if out_len == 0 {
        return Ok(Vec::new());
    }
    match Family::of(method) {
        Some(Family::Ppm) => ppm::decode_with_flags2(method, input, out_len, file_ends, flags2),
        _ => decode(method, input, out_len, file_ends),
    }
}
