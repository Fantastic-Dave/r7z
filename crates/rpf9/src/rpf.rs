//! RPF9 archives (magic "9FPR"): header, encrypted column-store TOC, entries. See docs/FORMAT.md.

use crate::crypto;
use crate::exe::{Exe, MAGIC_DEC, MAGIC_ENC};
use crate::platform::Platform;
use anyhow::{bail, ensure, Context, Result};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Where an archive's bytes come from: a file, or anything else that can read a range,
/// such as a browser's `File` (the web build).
pub trait Source: Send + Sync {
    /// `len` bytes at `off`.
    fn read_at(&self, off: u64, len: usize) -> Result<Vec<u8>>;
}






pub const COL_CIPHER: u64 = 0x2860_30A3_58A7_89FB;
pub const COL_LOC: u64 = 0x33F7_0DFA_F2C5_0989;
pub const COL_LOC_RSC: u64 = 0xBA18_0AFB_232D_1B4B;
pub const COL_LOC_ALT: u64 = 0x4EAA_16DD_8299_95BC;
pub const COL_NAME: u64 = 0x73BC_B72D_CE74_F11F;
pub const COL_HASH32: u64 = 0xB707_6B62_45D3_5FB5;
pub const COL_CHUNKS: u64 = 0xE0C1_2D7A_5D48_84C5;
pub const COL_DIGEST: u64 = 0xB6F5_BDB2_C66D_A2E9; // trailer column: u64 per entry
/// Columns whose value is { u32 offset of an array from the value's own address, u32 count }, the
/// arrays lying after the rows of the value's section (main or trailer). They are in 1,519 of the
/// 4,373 archives (378,069 entries, all nested). The game reads 0x97C27D974803FFEC at 0x1404657B0
/// (value address + [value], count = [value + 4] & 0x1FFFFFFF); its arrays are indices into TOC
/// chunk 4, of `[value + 4] >> 29` bytes (2 in 118,639 values, 1 in 16,285). Measured element sizes of
/// the others, whose top count bits are 0: 8 bytes for 0x14BB5E, 4 for the rest.
pub const ARRAY_COLUMNS: [u64; 6] =
    [COL_NAMES, 0x14DC_DA11_3546_FB3E, 0x2455_5172_AC4A_2929, COL_TEXTURES, 0xD07A_10F0_4686_160D, 0xF87F_70B4_5142_A585];
/// The collision files of a room, on the entry of its mesh (`.zmt`): the 64-bit hashes of their names (read at
/// 0x143E5C570). `write::name_lists` writes it.
pub const COL_NAMES: u64 = 0x14BB_5EE5_D9F2_9CA6;
/// The one of them that lists a model's textures, as indices into TOC chunk 4's sorted 64-bit hashes.
pub const COL_TEXTURES: u64 = 0x97C2_7D97_4803_FFEC;
/// The box of a collision resource (`.zbn`), which the game streams it by: { f32 min xyz, f32 max xyz, u8 kind, 3 zero
/// bytes } (read at 0x143E5CA90). `write::zbn_box` works it out.
pub const COL_BOX: u64 = 0x354D_34A2_F990_40D1;
/// Columns whose values hold nothing that points into the TOC: the tag 0x90456C0FBC4D5746 (read at
/// 0x141DEF294), 0x354D34A2F99040D1 and `COL_PARENT`, no u32 field of which resolves into the out-of-line
/// area in any of their 92,120 and 2,749 rows; 0x658E1EF6E7B629CA and
/// 0x938FA71DA04CF30D (80 and 96 bytes), whose hashes are nowhere in the executable, so the game does
/// not read them.
const INLINE_COLUMNS: [u64; 5] = [0x9045_6C0F_BC4D_5746, COL_BOX, COL_PARENT, 0x658E_1EF6_E7B6_29CA, 0x938F_A71D_A04C_F30D];
/// The trailer columns of the map metadata archives that point into the TOC as the array columns do.
/// 0x2B551F38BCA38F34: { u32 offset of an array of u32 from the value's address, u32 count }; its hash
/// is nowhere in the executable, so the game does not read it. 0xEA2E64902A50E4B8: { u32, u32 offset
/// of an array from the value's address, u32 count } (read at 0x1423D1975): the joaats of the type files
/// (`.ztyp`) a map uses, the first u32 1 on a map with a placed interior. The game takes 31 at most.
pub const COL_HASHES: u64 = 0x2B55_1F38_BCA3_8F34;
pub const COL_EA2E: u64 = 0xEA2E_6490_2A50_E4B8;
/// { u32 offset of an array from the value's address, u32 count }, the elements 12 bytes { u16 key,
/// u16, u32 offset of a block of data from the VALUE's address, u32 length }: 0x1428CFDB0 gets the
/// value (0x145568B20), finds the element of a key (0x1455B27C0, a binary search on the u16) and takes
/// the block at value + [element + 4], [element + 8] bytes. So the elements' offsets move with the value.
pub const COL_BLOCKS: u64 = 0x5A9C_2ED4_8D5E_0959;
/// The joaat of the name of the map a `.zmap` belongs to (its field 0x6C0F9C8C).
pub const COL_PARENT: u64 = 0xEACD_FB5A_68C9_9445;
/// The two kinds of block the game reads from `COL_BLOCKS`: the boxes of a map, and the placed interior of a map that
/// has one. A block's key is the place of its kind in TOC chunk 11 (`block_kinds`).
pub const BLOCK_MAP: u64 = 0xF07B_5F18_20EA_0B48;
pub const BLOCK_INTERIOR: u64 = 0x44C9_F77A_D468_5466;
/// The length a `COL_BLOCKS` element has for either kind. The list of 8-byte values a block may have follows it and is not
/// in the length: so in all 120,129 blocks of 1.0.2.1.
pub const BLOCK_LEN: usize = 0x68;

/// Where a column's value holds the offset of its out-of-line array from the value's own address: +0
/// for the array columns, `COL_HASHES` and `COL_BLOCKS`, +4 for `COL_EA2E`.
pub fn array_field(col: u64) -> Option<usize> {
    if ARRAY_COLUMNS.contains(&col) || col == COL_HASHES || col == COL_BLOCKS {
        Some(0)
    } else {
        (col == COL_EA2E).then_some(4)
    }
}

#[derive(Clone, Debug)]
pub struct Cipher {
    pub key: u32,
    pub iv: [u8; 16],
    /// head, enc, skip, tail: see crypto::stripes
    pub stripes: [u64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub stored: u32,
    pub pad: u32,
    pub size: u32,
    pub codec: u8,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: u64,
    /// joaat of the same name (resources and typed files; see crate::hash)
    pub hash32: Option<u32>,
    /// file type: an index into the executable's extension table (0 = nested archive)
    pub ty: Option<u8>,
    pub offset: u64,
    pub stored: u64,
    pub size: u64,
    pub cipher: Option<Cipher>,
    pub chunks: Vec<Chunk>, // empty: stored as is
    /// the chunk table's descriptor format (2, 3 or 4; 0 without a table)
    pub chunk_fmt: u8,
    /// trailer column 0xB6F5BDB2C66DA2E9
    pub digest: Option<u64>,
    /// Resources: bytes of the virtual block, which the physical block (pixels, vertices) follows in
    /// the decoded entry. 0 for other entries.
    pub virt: u64,
    /// r7z: the two size words of a resource, flags included.
    pub head: Option<[u32; 2]>,
}

pub struct Header {
    pub raw: [u8; 0x40],
}

impl Header {
    fn u16(&self, o: usize) -> u16 {
        u16::from_le_bytes([self.raw[o], self.raw[o + 1]])
    }
    fn u32(&self, o: usize) -> u32 {
        u32::from_le_bytes(self.raw[o..o + 4].try_into().unwrap())
    }
    pub fn toc_size(&self) -> u32 { self.u32(4) }
    pub fn toc_end(&self) -> u32 { self.u32(8) }
    pub fn id(&self) -> u64 { u64::from_le_bytes(self.raw[0x10..0x18].try_into().unwrap()) }
    pub fn chunk_dir_len(&self) -> u16 { self.u16(0x1A) }
    pub fn chunk_data_len(&self) -> u32 { self.u32(0x1C) }
    pub fn columns(&self) -> u16 { self.u16(0x20) }
    pub fn trailer_columns(&self) -> u16 { self.u16(0x22) }
    pub fn entries(&self) -> u32 { self.u32(0x24) }
    pub fn index_width(&self) -> u8 { self.raw[0x2C] }
    pub fn crypt(&self) -> u8 { self.raw[0x2E] }
    pub fn digest_len(&self) -> u32 { self.u32(0x30) }
}

pub struct Archive {
    pub path: PathBuf,   // the file the bytes live in (empty for other sources)
    pub src: Arc<dyn Source>,
    pub base: u64,       // where this archive starts in it (nested archives)
    pub label: String,   // shown path, e.g. levels.rpf/0123456789abcdef.rpf
    pub header: Header,
    pub entries: Vec<Entry>,
    pub columns: Vec<(u64, u32, u16)>, // hash, distinct values, stride
    pub len: u64,                      // bytes the archive spans (the file, or the parent's entry)
    /// TOC chunks (section B) by id, decrypted: 1 = key of the rest, 6 = signature, ...
    pub toc_chunks: Vec<(u16, Vec<u8>)>,
    /// The platform named by header byte +0x19.
    pub platform: &'static Platform,
}

pub fn rd16(b: &[u8], o: usize) -> u16 { u16::from_le_bytes([b[o], b[o + 1]]) }
pub fn rd32(b: &[u8], o: usize) -> u32 { u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) }
pub fn rd64(b: &[u8], o: usize) -> u64 { u64::from_le_bytes(b[o..o + 8].try_into().unwrap()) }
pub fn align(x: usize, a: usize) -> usize { x.div_ceil(a) * a }

/// One chunk descriptor (0x14550DB40), by the chunk table's format byte.
pub fn chunk_desc(d: u64, fmt: u8) -> Result<Chunk> {
    let (lo, hi, top) = (d as u32, (d >> 32) as u32, (d >> 56) as u8);
    Ok(match fmt {
        2 => {
            let (pad, total) = ((hi >> 26) & 0xF, ((d >> 28) as u32) & 0xFFF_FFF0);
            Chunk { stored: total - pad, pad, size: (lo & 0xFF_FFFF) << 4, codec: top >> 6 }
        }
        3 => {
            let stored = 0x10000 - ((d >> 16) as u32 & 0xFFFF);
            Chunk { stored, pad: (d >> 16) as u32 & 0xF, size: 0x10000 - (lo & 0xFFFF), codec: (top >> 4) & 3 }
        }
        4 => {
            let (pad, total) = ((hi >> 20) & 0xF, ((d >> 24) as u32) & 0xFFF_FFF0);
            Chunk { stored: total - pad, pad, size: lo & 0xFFF_FFFF, codec: top & 3 }
        }
        _ => bail!("unknown chunk table format {fmt}"),
    })
}


/// The whole 16-byte blocks of zeros `data` starts with: an unchunked deflate entry's lead (no deflate stream starts
/// with 16 zeros).
/// The zero lead of a stored entry of `size` bytes whose stored `data` is longer: at most its excess, in whole 16s.
fn stored_lead(data: &[u8], size: u64) -> usize {
    zero_lead(data).min(data.len().saturating_sub(size as usize) & !15)
}

fn zero_lead(data: &[u8]) -> usize {
    let mut pos = 0;
    while data.get(pos..pos + 16).is_some_and(|b| b.iter().all(|&x| x == 0)) {
        pos += 16;
    }
    pos
}

impl Archive {


    /// The archive at `base` (`len` bytes) of `src`; `path` names the file, if it is one.
    pub fn open_source(exe: &Exe, src: Arc<dyn Source>, path: &Path, base: u64, len: u64, label: String) -> Result<Archive> {
        let raw: [u8; 0x40] = src.read_at(base, 0x40).with_context(|| format!("reading the header of {label}"))?.try_into().map_err(|_| anyhow::anyhow!("short header"))?;
        ensure!(&raw[..4] == b"9FPR", "{label} is not an RPF9 archive");
        // The u16 0x7A00 in all 4,373 archives of Xbox Series 1.0.2.1; 'z' (0x7A), byte +0x19, is the first
        // letter of that executable's resource extensions. That it names the platform is vicerpf's reading: a
        // search of the executable for a compare of it with 0x7A found none, and no archive of another
        // platform was seen (docs/FORMAT.md, Platforms).
        let platform = crate::platform::by_letter(raw[0x19]).with_context(|| format!("{label}: header byte +0x19"))?;
        ensure!(raw[0x18] == 0, "{label}: header +0x18 is 0x{:02X}{:02X}, not 0x{:02X}00 as in every {} archive seen", raw[0x19], raw[0x18], raw[0x19], platform.name);
        ensure!(std::ptr::eq(platform, exe.platform), "{label} is an archive for {}, the executable is for {}", platform.name, exe.platform.name);
        let header = Header { raw };
        let size = header.toc_size() as usize;
        ensure!((0x40..1 << 28).contains(&size), "{label}: implausible TOC size 0x{size:X}");
        let mut buf = src.read_at(base, size).with_context(|| format!("reading the TOC of {label}"))?;
        decrypt_toc(exe, &header, &mut buf).with_context(|| format!("decrypting the TOC of {label}"))?;
        let (entries, columns) = parse_toc(&header, &buf).with_context(|| format!("parsing the TOC of {label}"))?;
        let toc_chunks = toc_chunks(&header, &buf);
        Ok(Archive { path: path.to_path_buf(), src, base, label, header, entries, columns, len, toc_chunks, platform })
    }






    /// The entry's bytes: decrypted and decompressed.
    pub fn read(&self, exe: &Exe, e: &Entry) -> Result<Vec<u8>> {
        ensure!(e.offset.checked_add(e.stored).is_some_and(|end| end <= self.len), "{:016x} runs past the archive", e.name);
        let mut data = self.src.read_at(self.base + e.offset, e.stored as usize)?;
        // Some entries carry zero bytes ahead of their chunks (16 in those seen): the chunks end the stored
        // data, and the cipher's stripes and counter start with them.
        let chunked: usize = e.chunks.iter().map(|c| c.stored as usize + c.pad as usize).sum();
        let mut pos = if e.chunks.is_empty() { 0 } else { data.len().checked_sub(chunked).context("chunks larger than the stored data")? };
        // An unchunked deflate entry may lead with zero bytes too (16 on PS5: 598,184 of them in 01.002.001; none on
        // Xbox): a deflate stream can't start with 16 zeros (a stored block whose length and its complement are both
        // 0), so whole zero blocks at the start are the lead, and the stream and the cipher's counter start after it.
        if e.chunks.is_empty() && e.size > e.stored {
            pos = zero_lead(&data);
        }
        // A stored (not deflated) entry leads with them too on PS5: it shows as 16 or more stored bytes past the
        // size, where padding to 16 leaves fewer. The lead can't be longer than that excess.
        if e.chunks.is_empty() && e.stored >= e.size + 16 {
            pos = stored_lead(&data, e.size);
        }
        if let Some(c) = &e.cipher {
            let key = exe.key(c.key, MAGIC_ENC)?;
            if let Some(first) = e.chunks.first().filter(|c| c.codec == 3) {
                // the first encrypted zlib entry settles which tables encrypt
                let span = pos..pos + first.stored as usize;
                exe.settle_enc(|t| {
                    let mut d = data[span.clone()].to_vec();
                    crypto::ctr_stripes(t, key, &c.iv, &mut d, c.stripes);
                    std::io::copy(&mut flate2::read::ZlibDecoder::new(&d[..]), &mut std::io::sink()).is_ok()
                });
            }
            crypto::ctr_stripes(exe.enc(), key, &c.iv, &mut data[pos..], c.stripes);
        }
        if e.chunks.is_empty() {
            if e.size > e.stored {
                // One raw deflate stream. The game tells these by the byte after the type byte of the
                // location (0x1400F62E0), which is 1 on exactly the 161 entries whose size exceeds their
                // stored bytes; the Entry does not carry that byte, so the size tells them here.
                ensure!(e.size <= inflated_at_most(e.stored), "deflate entry of {} bytes says it holds {}, more than deflate can", e.stored, e.size);
                let mut out = room(e.size)?;
                flate2::read::DeflateDecoder::new(&data[pos..]).take(e.size + 1).read_to_end(&mut out).context("deflate entry")?;
                ensure!(out.len() as u64 == e.size, "deflate entry inflated to {} bytes, not {}", out.len(), e.size);
                return Ok(out);
            }
            data.drain(..pos);
            data.truncate(e.size as usize); // stored sizes are padded to 16
            return Ok(data);
        }
        // what the chunks can hold, whatever sizes the table gives them
        let mut out = room(e.chunks.iter().map(|c| (c.size as u64).min(if c.codec == 3 { inflated_at_most(c.stored as u64) } else { c.stored as u64 })).sum())?;
        for c in &e.chunks {
            let piece = data.get(pos..pos + c.stored as usize).context("chunk past the stored data")?;
            match c.codec {
                0 => out.extend_from_slice(&piece[..(c.size as usize).min(piece.len())]),
                3 => {
                    let before = out.len();
                    flate2::read::ZlibDecoder::new(piece).take(c.size as u64 + 1).read_to_end(&mut out).with_context(|| {
                        format!("zlib chunk at +{pos} ({} -> {} bytes)", c.stored, c.size)
                    })?;
                    ensure!(out.len() - before == c.size as usize, "zlib chunk inflated to another size");
                }
                // shortcut: other codecs (seen as BCPack-style texture chunks) are kept as stored; decode them once identified.
                _ => bail!("chunk codec {} is not supported yet", c.codec),
            }
            pos += c.stored as usize + c.pad as usize;
        }
        ensure!(out.len() as u64 == e.size, "decodes to {} bytes, not {}", out.len(), e.size);
        Ok(out)
    }


}

/// The most bytes a deflate stream of `stored` bytes can hold: deflate packs at most 1032 to 1.
fn inflated_at_most(stored: u64) -> u64 {
    stored.saturating_mul(1032).saturating_add(64)
}

/// An empty Vec with room for `n` bytes, an error where that much memory is not to be had.
fn room(n: u64) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(usize::try_from(n)?).with_context(|| format!("no memory for {n} bytes"))?;
    Ok(v)
}


/// The chunks of section B: each runs from its offset to the next one's (or the end of B).
fn toc_chunks(h: &Header, buf: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let n = h.chunk_dir_len() as usize;
    let b = 0x40 + align(n * 8, 16);
    let b_len = h.chunk_data_len() as usize;
    let dir: Vec<(u16, usize)> = (0..n).map(|i| (rd16(buf, 0x40 + i * 8), rd32(buf, 0x40 + i * 8 + 4) as usize)).collect();
    dir.iter()
        .filter_map(|&(id, off)| {
            let end = dir.iter().map(|d| d.1).filter(|&o| o > off).min().unwrap_or(b_len);
            buf.get(b + off..b + end.min(b_len)).map(|c| (id, c.to_vec()))
        })
        .collect()
}

fn decrypt_toc(exe: &Exe, h: &Header, buf: &mut [u8]) -> Result<()> {
    decrypt_toc_streams(exe, h, buf, true)
}

/// `rest` false: only the first stream (header to section B), as the game holds the TOC when it checks
/// the signature.
fn decrypt_toc_streams(exe: &Exe, h: &Header, buf: &mut [u8], rest: bool) -> Result<()> {
    let crypt = h.crypt();
    if crypt == 0 {
        return Ok(());
    }
    // 0x140A34890: header +0x2E >> 1 picks the key and fixed IV (0x140A349A0), bit 0 set = the A and B
    // spans as one stream
    let key = match crypt >> 1 {
        4 => 0x1000_0001,
        // the PS5's archives (its eboot.bin's key table has 0x10000005, as ViceViewerVI's notes say)
        3 => 0x1000_0005,
        1 => 1,
        other => bail!("TOC cipher type {other} is not known"),
    };
    ensure!(crypt & 1 == 1, "TOC cipher mode {} is not known", crypt & 1);
    ensure!(buf.len() >= 0x50, "TOC too short");
    let k = exe.key(key, MAGIC_DEC)?;
    let iv = &exe.toc_iv(crypt >> 1, k, buf[0x40..0x50].try_into().unwrap())?;
    let a_end = 0x40 + align(h.chunk_dir_len() as usize * 8, 16);
    let ab_end = (a_end + h.chunk_data_len() as usize).checked_sub(h.digest_len() as usize).context("TOC spans out of range")?;
    let end = h.toc_end() as usize;
    ensure!(a_end <= ab_end && ab_end <= end && end <= buf.len() && (ab_end - 0x40) % 16 == 0, "TOC spans out of range");
    crypto::cbc_decrypt(exe.dec(), k, iv, &mut buf[0x40..ab_end]);
    if !rest {
        return Ok(());
    }
    // chunk 1 = { u32 key, u16 alg, iv[16] } for the rest of the TOC (0x1406BD040)
    let n = h.chunk_dir_len() as usize;
    if let Some(i) = (0..n).find(|i| rd16(buf, 0x40 + i * 8) == 1) {
        let at = a_end + rd32(buf, 0x40 + i * 8 + 4) as usize;
        let c = buf.get(at..at + 22).context("the TOC's key chunk is out of range")?;
        let (key, iv) = (rd32(c, 0), <[u8; 16]>::try_from(&c[6..22]).unwrap());
        ensure!((end - ab_end) % 16 == 0 && (buf.len() - end) % 16 == 0, "TOC rest is not whole blocks");
        crypto::cbc_decrypt(exe.dec(), exe.key(key, MAGIC_DEC)?, &iv, &mut buf[ab_end..end]);
        // the trailer is a second stream with the same key and IV (0x1408EC360)
        crypto::cbc_decrypt(exe.dec(), exe.key(key, MAGIC_DEC)?, &iv, &mut buf[end..]);
    }
    Ok(())
}

type Columns = Vec<(u64, u32, u16)>;

/// Where the column descriptors, main indices, main values, trailer indices and trailer values start:
/// the layout 0x14087AFF0 computes.
fn sections(h: &Header) -> Result<(usize, usize, usize, usize, usize)> {
    let (ncol, ntr, count, w) = (h.columns() as usize, h.trailer_columns() as usize, h.entries() as usize, h.index_width() as usize);
    ensure!(matches!(w, 1 | 2 | 4) && ntr <= ncol, "unexpected column layout");
    // shortcut: only the 16-byte section alignment every 1.0.2.1 archive uses (header +0x2D bit 0)
    ensure!(h.raw[0x2D] & 1 == 1, "section alignment flag 0 is not supported");
    let desc = align(0x40 + align(h.chunk_dir_len() as usize * 8, 16) + h.chunk_data_len() as usize, 16);
    let idx = align(desc + ncol * 24, w);
    let data = align(idx + (ncol - ntr) * count * w, 8);
    let tidx = align(h.toc_end() as usize, w);
    Ok((desc, idx, data, tidx, align(tidx + ntr * count * w, 8)))
}






pub(crate) fn parse_toc(h: &Header, buf: &[u8]) -> Result<(Vec<Entry>, Columns)> {
    let (ncol, ntr, count, w) = (h.columns() as usize, h.trailer_columns() as usize, h.entries() as usize, h.index_width() as usize);
    let (desc, idx, data, tidx, tdata) = sections(h)?;
    let nmain = ncol - ntr;
    let end = h.toc_end() as usize;
    ensure!(tdata <= buf.len() && data <= end, "TOC sections out of range");
    let cols: Vec<(u64, u32, u32, u16)> =
        (0..ncol).map(|j| { let o = desc + j * 24; (rd64(buf, o), rd32(buf, o + 8), rd32(buf, o + 12), rd16(buf, o + 16)) }).collect();
    ensure!(ncol > 0 || count == 0, "{count} entries and no columns");
    for c in &cols {
        let least = match c.0 {
            COL_LOC => 24,
            COL_LOC_RSC => 0x11,
            COL_LOC_ALT => 0xF,
            COL_NAME | COL_DIGEST | COL_CHUNKS => 8,
            COL_HASH32 => 4,
            COL_CIPHER => 0x38,
            x => array_field(x).map_or(0, |k| k + 4),
        };
        ensure!(c.3 >= least as u16, "column {:016x} has values of {} bytes, not {least}", c.0, c.3);
    }
    let find = |hash: u64| cols.iter().position(|c| c.0 == hash);
    let null = if w == 4 { u32::MAX as usize } else { (1usize << (8 * w)) - 1 };
    // where entry e's value of column j lives (0x140038300), None when absent
    let value = |e: usize, j: usize| -> Option<usize> {
        let (ib, vb, nc, jj) = if j < nmain { (idx, data, nmain, j) } else { (tidx, tdata, ntr, j - nmain) };
        let o = ib + (e * nc + jj) * w;
        let i = match w { 1 => buf[o] as usize, 2 => rd16(buf, o) as usize, _ => rd32(buf, o) as usize };
        let at = vb + cols[j].2 as usize + i * cols[j].3 as usize;
        (i != null && at + cols[j].3 as usize <= buf.len()).then_some(at)
    };
    let (name, hash32, cipher, chunks) = (find(COL_NAME), find(COL_HASH32), find(COL_CIPHER), find(COL_CHUNKS));
    let (loc, rsc, alt, digest) = (find(COL_LOC), find(COL_LOC_RSC), find(COL_LOC_ALT), find(COL_DIGEST));
    let mut entries = Vec::with_capacity(count);
    // r7z: chunk tables may overlap in a crafted archive; together they cannot be larger than the TOC allows
    let mut budget = buf.len() / 8 * 2 + 1024;
    ensure!(count <= buf.len() / 8, "more entries than the TOC can hold");
    for e in 0..count {
        let get = |c: Option<usize>| c.and_then(|j| value(e, j));
        // location: 0x1400C6950 (offset), 0x141330AD0 (stored), 0x141331670 (size); type byte: 0x14056ED70
        let mut virt = 0;
        let mut head = None;
        let (offset, stored, size, ty) = if let Some(o) = get(rsc) {
            virt = (rd32(buf, o) & 0x7FFF_FFF0) as u64;
            head = Some([rd32(buf, o), rd32(buf, o + 4)]);
            ((rd32(buf, o + 12) as u64) << 4, (rd32(buf, o + 8) as u64) << 4,
             (rd32(buf, o + 4) & 0xFFFF_FFF0) as u64 + virt, buf[o + 0x10])
        } else if let Some(o) = get(loc) {
            ((rd64(buf, o) & 0xFF_FFFF_FFFF) << 4, (rd64(buf, o + 8) & 0xFF_FFFF_FFFF) << 4, rd64(buf, o + 16) & 0xFFF_FFFF_FFFF, buf[o + 5])
        } else if let Some(o) = get(alt) {
            ((rd32(buf, o + 4) as u64) << 4, (rd32(buf, o) as u64) << 4, rd64(buf, o + 8) & 0xFFFF_FFFF_FFFF, buf[o + 0xE])
        } else {
            bail!("entry {e} has no location");
        };
        let cipher = match get(cipher) {
            Some(o) => {
                let (key, alg) = (rd32(buf, o), rd16(buf, o + 4));
                ensure!(alg == 0x11, "entry {e}: file cipher alg 0x{alg:X} is not known");
                Some(Cipher { key, iv: buf[o + 6..o + 22].try_into().unwrap(), stripes: std::array::from_fn(|i| rd64(buf, o + 0x18 + i * 8)) })
            }
            None => None,
        };
        let (chunks, chunk_fmt) = match get(chunks) {
            Some(o) => {
                let (rel, n, fmt) = (rd32(buf, o) as usize, rd16(buf, o + 4) as usize, buf[o + 7]);
                let t = o + rel;
                ensure!(t + n * 8 <= buf.len(), "entry {e}: chunk table out of range");
                budget = budget.checked_sub(n).context("chunk tables overlap")?;
                ((0..n).map(|k| chunk_desc(rd64(buf, t + k * 8), fmt)).collect::<Result<_>>()?, fmt)
            }
            None => (Vec::new(), 0),
        };
        entries.push(Entry {
            name: get(name).map(|o| rd64(buf, o)).unwrap_or(e as u64),
            hash32: get(hash32).map(|o| rd32(buf, o)),
            ty: (ty != 0xFF).then_some(ty),
            offset,
            stored,
            size,
            cipher,
            chunks,
            chunk_fmt,
            digest: get(digest).map(|o| rd64(buf, o)),
            virt,
            head,
        });
    }
    Ok((entries, cols.iter().map(|c| (c.0, c.1, c.3)).collect()))
}

