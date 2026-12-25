//! UHARC 0.6 container: header, contents table and solid-stream extraction.
//!
//! References are to UnUHARC 0.6b: header `0x4032b8`, contents table
//! `0x403840`, extraction `0x405858`, output sink `0x4051a2`.

use crate::codec::{self, DecodeError, Family};
use crate::crc;
use crate::crypto::{self, Key};
use crate::filter;
use std::fmt;

pub const MAGIC: &[u8; 3] = b"UHA";
pub const VERSION: u8 = 0x06;
const HEADER_LEN: usize = 0x27;
/// Method used for the two compressed contents-table streams.
const TOC_METHOD: u8 = 0x11;

#[derive(Debug)]
pub enum Error {
    NotAnArchive,
    /// "UHA" magic with another version byte: (major, minor).
    WrongVersion(u8, u8),
    Truncated,
    HeaderCrc,
    PasswordRequired,
    /// Contents-table CRC failed while a user password was in use.
    BadPassword,
    ContentsCrc,
    Corrupt(&'static str),
    Decode(DecodeError),
    /// CRC failure for the given entry index.
    FileCrc(usize),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotAnArchive => write!(f, "no UHARC 0.6 archive"),
            Error::WrongVersion(a, b) => write!(f, "no UHARC 0.6 archive --> use UHARC version {a:X}.{b:X}"),
            Error::Truncated => write!(f, "unexpected end of file (archive truncated or corrupt)"),
            Error::HeaderCrc => write!(f, "CRC failure (archive header)"),
            Error::PasswordRequired => write!(f, "archive requires a password (use -pw<password>)"),
            Error::BadPassword => write!(f, "CRC failure (archive contents table) - probably incorrect password"),
            Error::ContentsCrc => write!(f, "CRC failure (archive contents table)"),
            Error::Corrupt(s) => write!(f, "corrupt archive: {s}"),
            Error::Decode(e) => write!(f, "{e}"),
            Error::FileCrc(i) => write!(f, "CRC failure (entry {i})"),
        }
    }
}

impl std::error::Error for Error {}

impl From<DecodeError> for Error {
    fn from(e: DecodeError) -> Self {
        Error::Decode(e)
    }
}

/// Decoded archive header.
#[derive(Debug, Clone)]
pub struct Header {
    /// Offset of the "UHA" magic inside the file (non-zero for SFX archives).
    pub base: usize,
    /// DOS date (high 16 bits) and time (low 16 bits) of creation.
    pub dos_datetime: u32,
    pub flags: u8,
    pub flags2: u8,
    pub method: u8,
    pub ndirs: u16,
    pub unpacked_size: u32,
    pub packed_size: u32,
    pub nfiles: u32,
    pub names_size: u32,
    pub names_packed: u32,
    pub attrs_packed: u32,
    pub crc_names: u16,
    pub crc_attrs: u16,
}

impl Header {
    /// Data stream encrypted with the user password.
    pub fn data_encrypted(&self) -> bool {
        self.flags & 0x02 != 0
    }
    /// Contents table encrypted with the user password ("header encryption").
    pub fn toc_encrypted(&self) -> bool {
        self.flags & 0x04 != 0
    }
    pub fn method_name(&self) -> String {
        match Family::of(self.method) {
            Some(f) => f.name(self.method),
            None => format!("method 0x{:02x}", self.method),
        }
    }
    pub fn dictionary_size(&self) -> Option<u32> {
        codec::dictionary_size(self.method)
    }
}

/// One file of the archive.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Index into [`Archive::dirs`].
    pub dir: u16,
    /// DOS attribute byte.
    pub attr: u8,
    pub size: u32,
    pub crc32: u32,
    pub dos_time: u16,
    pub dos_date: u16,
    /// File name as stored (OEM code page, no directory part).
    pub name: Vec<u8>,
}

pub struct Archive {
    pub header: Header,
    /// Directory names as stored (OEM code page, `\` separators). Index 0 is
    /// usually the root (empty string).
    pub dirs: Vec<Vec<u8>>,
    pub entries: Vec<Entry>,
    raw: Vec<u8>,
    data_key: Option<Key>,
}

/// Locate the archive inside a file; handles SFX stubs (`0x4031d7`).
fn find_base(raw: &[u8]) -> usize {
    if raw.len() < 0x40 || &raw[0..2] != b"MZ" {
        return 0;
    }
    let rd32 = |o: usize| raw.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let rd16 = |o: usize| raw.get(o..o + 2).map(|b| u16::from_le_bytes(b.try_into().unwrap()) as usize);
    let Some(pe) = rd32(0x3c) else { return 0 };
    let (Some(nsec), Some(optsz)) = (rd16(pe + 6), rd16(pe + 0x14)) else { return 0 };
    let mut end = 0usize;
    let sec = pe + 0x18 + optsz;
    for i in 0..nsec {
        let o = sec + 40 * i;
        let (Some(rsz), Some(rptr)) = (rd32(o + 16), rd32(o + 20)) else { return 0 };
        end = end.max(rptr + rsz);
    }
    end
}

fn parse_header(raw: &[u8], base: usize) -> Result<Header, Error> {
    let h = raw.get(base..base + HEADER_LEN).ok_or(Error::NotAnArchive)?;
    if &h[0..3] != MAGIC {
        return Err(Error::NotAnArchive);
    }
    if h[3] != VERSION {
        return Err(Error::WrongVersion(h[3] >> 4, h[3] & 0x0f));
    }
    let salt = h[0x25];
    let mut d = [0u8; 31];
    for (i, b) in d.iter_mut().enumerate() {
        *b = h[4 + i] ^ ((i as u8).wrapping_mul(i as u8).wrapping_add(salt));
    }
    let stored = u16::from_le_bytes([h[0x25], h[0x26]]);
    if crc::crc32(&d) as u16 != stored {
        return Err(Error::HeaderCrc);
    }
    let u16_ = |o: usize| u16::from_le_bytes([d[o], d[o + 1]]);
    let u24 = |o: usize| u32::from_le_bytes([d[o], d[o + 1], d[o + 2], 0]);
    let u32_ = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    Ok(Header {
        base,
        dos_datetime: u32_(0),
        flags: d[4],
        flags2: d[5],
        method: d[6],
        ndirs: u16_(7),
        unpacked_size: u32_(9),
        packed_size: u32_(13),
        nfiles: u24(17),
        names_size: u24(20),
        names_packed: u24(23),
        attrs_packed: u24(26),
        crc_names: u16_(29),
        crc_attrs: u16::from_le_bytes([h[0x23], h[0x24]]),
    })
}

fn read_pascal(buf: &[u8], pos: &mut usize) -> Result<Vec<u8>, Error> {
    let len = *buf.get(*pos).ok_or(Error::Corrupt("names table"))? as usize;
    let s = buf.get(*pos + 1..*pos + 1 + len).ok_or(Error::Corrupt("names table"))?;
    *pos += 1 + len;
    Ok(s.to_vec())
}

impl Archive {
    /// Parse an archive held in memory.  `password` is required when the
    /// archive was created with `-pw`.
    pub fn parse(raw: Vec<u8>, password: Option<&[u8]>) -> Result<Archive, Error> {
        let base = if raw.starts_with(MAGIC) { 0 } else { find_base(&raw) };
        let header = parse_header(&raw, base)?;
        let user_key = password.filter(|p| !p.is_empty()).map(Key::derive);
        if (header.toc_encrypted() || header.data_encrypted()) && user_key.is_none() {
            return Err(Error::PasswordRequired);
        }
        let toc_key = if header.toc_encrypted() { user_key.clone().unwrap() } else { Key::default_key() };
        let n = header.nfiles as usize;
        let slice = |off: usize, len: usize| -> Result<&[u8], Error> {
            raw.get(base + off..base + off + len).ok_or(Error::Truncated)
        };
        let mut pos = HEADER_LEN + header.packed_size as usize;

        // Part 1: per-file CRC32 table (stored).
        let part1 = crypto::decrypt(&toc_key, slice(pos, 4 * n)?);
        pos += 4 * n;
        // Part 2: names.
        let names_raw = crypto::decrypt(&toc_key, slice(pos, header.names_packed as usize)?);
        pos += header.names_packed as usize;
        let names = codec::decode(TOC_METHOD, &names_raw, header.names_size as usize, None)?;
        let c = !crc::update(crc::update(0xFFFF_FFFF, &part1), &names) as u16;
        if c != header.crc_names {
            return Err(if user_key.is_some() { Error::BadPassword } else { Error::ContentsCrc });
        }
        // Part 3: attributes, sizes, dates (column-major).
        let attrs_raw = crypto::decrypt(&toc_key, slice(pos, header.attrs_packed as usize)?);
        let attrs = codec::decode(TOC_METHOD, &attrs_raw, 11 * n, None)?;
        if crc::crc32(&attrs) as u16 != header.crc_attrs {
            return Err(Error::ContentsCrc);
        }

        let mut npos = 0usize;
        let mut dirs = Vec::with_capacity(header.ndirs as usize);
        for _ in 0..header.ndirs {
            dirs.push(read_pascal(&names, &mut npos)?);
        }
        let mut acc: u32 = 0;
        let mut entries = Vec::with_capacity(n);
        for i in 0..n {
            let w = |base: usize| u16::from_le_bytes([attrs[base + 2 * i], attrs[base + 2 * i + 1]]);
            let date = w(0);
            let time = w(2 * n);
            let dir = u16::from_le_bytes([attrs[4 * n + i], attrs[5 * n + i]]);
            let delta = u32::from_le_bytes([attrs[6 * n + i], attrs[7 * n + i], attrs[8 * n + i], attrs[9 * n + i]]);
            acc = acc.wrapping_sub(delta);
            let attr = attrs[10 * n + i];
            let crc32 = u32::from_le_bytes(part1[4 * i..4 * i + 4].try_into().unwrap());
            let name = read_pascal(&names, &mut npos)?;
            if dir as usize >= dirs.len() {
                return Err(Error::Corrupt("directory index out of range"));
            }
            entries.push(Entry { dir, attr, size: acc, crc32, dos_time: time, dos_date: date, name });
        }
        let total: u64 = entries.iter().map(|e| e.size as u64).sum();
        if total != header.unpacked_size as u64 {
            return Err(Error::Corrupt("file sizes do not add up to the unpacked size"));
        }
        let data_key = if header.data_encrypted() { user_key } else { None };
        Ok(Archive { header, dirs, entries, raw, data_key })
    }

    /// Full stored path of an entry with `\` separators (as the original shows it).
    pub fn stored_path(&self, i: usize) -> Vec<u8> {
        let e = &self.entries[i];
        let mut p = self.dirs[e.dir as usize].clone();
        if !p.is_empty() && *p.last().unwrap() != b'\\' {
            p.push(b'\\');
        }
        p.extend_from_slice(&e.name);
        p
    }

    /// Decompress the solid stream and return every file's content, in entry
    /// order, after post-filters and CRC verification.
    pub fn extract_all(&self) -> Result<Vec<Vec<u8>>, Error> {
        let h = &self.header;
        let start = h.base + HEADER_LEN;
        let packed = self.raw.get(start..start + h.packed_size as usize).ok_or(Error::Truncated)?;
        let input: std::borrow::Cow<[u8]> = match &self.data_key {
            Some(k) => crypto::decrypt(k, packed).into(),
            None => packed.into(),
        };
        let mut ends = Vec::with_capacity(self.entries.len());
        let mut acc = 0u32;
        for e in &self.entries {
            acc += e.size;
            ends.push(acc);
        }
        let stream = codec::decode_with_flags2(h.method, &input, h.unpacked_size as usize, Some(&ends), h.flags2)?;
        let mut out = Vec::with_capacity(self.entries.len());
        let mut pos = 0usize;
        for (i, e) in self.entries.iter().enumerate() {
            let (data, ok) = self.finish_entry_slice(i, &stream[pos..pos + e.size as usize]);
            pos += e.size as usize;
            if !ok {
                return Err(Error::FileCrc(i));
            }
            out.push(data.into_owned());
        }
        Ok(out)
    }
}

impl Archive {
    /// Decrypt and decompress the whole solid stream, *before* the per-file
    /// post-filters.  Use [`Archive::finish_entry`] on each file's slice
    /// (entries are stored back to back in entry order) to get its final
    /// content; unlike [`Archive::extract_all`] this lets a caller process the
    /// files one by one and see exactly which one fails its CRC.
    pub fn decode_stream(&self) -> Result<Vec<u8>, Error> {
        let h = &self.header;
        let start = h.base + HEADER_LEN;
        let packed = self.raw.get(start..start + h.packed_size as usize).ok_or(Error::Truncated)?;
        let input: std::borrow::Cow<[u8]> = match &self.data_key {
            Some(k) => crypto::decrypt(k, packed).into(),
            None => packed.into(),
        };
        let mut ends = Vec::with_capacity(self.entries.len());
        let mut acc = 0u32;
        for e in &self.entries {
            acc += e.size;
            ends.push(acc);
        }
        Ok(codec::decode_with_flags2(h.method, &input, h.unpacked_size as usize, Some(&ends), h.flags2)?)
    }

    /// Apply the post-filters to entry `i`'s raw bytes (its slice of
    /// [`Archive::decode_stream`]) and check its CRC.  Returns the final
    /// content and whether the CRC matched.
    pub fn finish_entry(&self, i: usize, raw: Vec<u8>) -> (Vec<u8>, bool) {
        let h = &self.header;
        let data = filter::unfilter_for_method(h.flags2, h.method, raw);
        let ok = crc::crc32(&data) == self.entries[i].crc32;
        (data, ok)
    }

    /// Like [`Archive::finish_entry`] but borrowing the raw bytes: files that
    /// no post-filter can touch (almost all of them) are returned without a
    /// copy.
    pub fn finish_entry_slice<'s>(&self, i: usize, raw: &'s [u8]) -> (std::borrow::Cow<'s, [u8]>, bool) {
        let h = &self.header;
        let data: std::borrow::Cow<[u8]> = if filter::may_change(h.flags2, h.method, raw) {
            filter::unfilter_for_method(h.flags2, h.method, raw.to_vec()).into()
        } else {
            raw.into()
        };
        let ok = crc::crc32(&data) == self.entries[i].crc32;
        (data, ok)
    }
}

/// Parse only the archive header (locating it inside an SFX stub if needed),
/// without touching the contents table.  Lets a caller report header-level
/// information (creation date, method) even when [`Archive::parse`] fails
/// later, e.g. for a missing password or a truncated contents table.
pub fn read_header(raw: &[u8]) -> Result<Header, Error> {
    let base = if raw.starts_with(MAGIC) { 0 } else { find_base(raw) };
    if raw.len() < base + HEADER_LEN {
        // UnUHARC reads the fixed-size header first and reports a short read
        return Err(Error::Truncated);
    }
    parse_header(raw, base)
}

/// Convert a DOS date/time pair to (year, month, day, hour, minute, second).
pub fn dos_to_ymdhms(date: u16, time: u16) -> (u32, u32, u32, u32, u32, u32) {
    (
        1980 + (date >> 9) as u32,
        ((date >> 5) & 0x0f) as u32,
        (date & 0x1f) as u32,
        (time >> 11) as u32,
        ((time >> 5) & 0x3f) as u32,
        ((time & 0x1f) * 2) as u32,
    )
}
