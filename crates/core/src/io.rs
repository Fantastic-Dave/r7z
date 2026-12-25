//! Random access sources, buffered byte input and small helpers.
use crate::error::*;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

/// Positional reads that can be shared between threads. Disk images, volumes
/// and sections of files are all expressed as this.
pub trait ReadAt: Send + Sync {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize>;
    fn len(&self) -> u64;
}
pub type Source = Arc<dyn ReadAt>;
pub type Rd = Box<dyn Read + Send>;

pub struct FileSource {
    f: File,
    len: u64,
}
impl FileSource {
    pub fn open(p: &std::path::Path) -> io::Result<Source> {
        let f = File::open(p)?;
        Self::from_file(f)
    }
    pub fn from_file(mut f: File) -> io::Result<Source> {
        let mut len = f.metadata()?.len();
        if len == 0 {
            // Block devices report zero in metadata.
            len = f.seek(SeekFrom::End(0)).unwrap_or(0);
        }
        Ok(Arc::new(FileSource { f, len }))
    }
}
impl ReadAt for FileSource {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        return std::os::unix::fs::FileExt::read_at(&self.f, buf, off);
        #[cfg(windows)]
        return std::os::windows::fs::FileExt::seek_read(&self.f, buf, off);
    }
    fn len(&self) -> u64 {
        self.len
    }
}

impl ReadAt for Vec<u8> {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let off = off.min(self.as_slice().len() as u64) as usize;
        let n = buf.len().min(self.as_slice().len() - off);
        buf[..n].copy_from_slice(&self[off..off + n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.as_slice().len() as u64
    }
}

/// A window onto another source.
pub struct Section {
    pub src: Source,
    pub off: u64,
    pub len: u64,
}
impl ReadAt for Section {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.len {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(self.len - off) as usize;
        self.src.read_at(self.off.saturating_add(off), &mut buf[..n])
    }
    fn len(&self) -> u64 {
        self.len
    }
}
pub fn section(src: &Source, off: u64, len: u64) -> Source {
    Arc::new(Section { src: src.clone(), off, len })
}

/// Several sources back to back (split volumes).
pub struct Concat {
    parts: Vec<(u64, Source)>,
    len: u64,
}
impl Concat {
    pub fn new(v: Vec<Source>) -> Source {
        let mut len = 0;
        let mut parts = Vec::new();
        for s in v {
            let l = s.len();
            parts.push((len, s));
            len += l;
        }
        Arc::new(Concat { parts, len })
    }
}
impl ReadAt for Concat {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let i = self.parts.partition_point(|p| p.0 <= off) - 1;
        let (st, s) = &self.parts[i];
        let n = (buf.len() as u64).min(st + s.len() - off) as usize;
        s.read_at(off - st, &mut buf[..n])
    }
    fn len(&self) -> u64 {
        self.len
    }
}

/// A file made of extents; `None` is a hole that reads as zeros.
pub struct Extents {
    pub src: Source,
    /// (logical start, length, physical offset)
    pub ext: Vec<(u64, u64, Option<u64>)>,
    pub len: u64,
}
impl Extents {
    pub fn new(src: &Source, mut ext: Vec<(u64, u64, Option<u64>)>, len: u64) -> Source {
        ext.sort_by_key(|e| e.0);
        Arc::new(Extents { src: src.clone(), ext, len })
    }
}
impl ReadAt for Extents {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.len || buf.is_empty() {
            return Ok(0);
        }
        let mut n = (buf.len() as u64).min(self.len - off);
        let i = self.ext.partition_point(|e| e.0 <= off);
        if i > 0 {
            let (st, l, ph) = self.ext[i - 1];
            if off - st < l {
                n = n.min(l - (off - st));
                let b = &mut buf[..n as usize];
                return match ph {
                    Some(p) => self.src.read_at(p.saturating_add(off - st), b),
                    None => {
                        b.fill(0);
                        Ok(b.len())
                    }
                };
            }
        }
        if let Some(e) = self.ext.get(i) {
            n = n.min(e.0 - off);
        }
        buf[..n as usize].fill(0);
        Ok(n as usize)
    }
    fn len(&self) -> u64 {
        self.len
    }
}

pub trait SourceExt {
    fn exact(&self, off: u64, buf: &mut [u8]) -> io::Result<()>;
    /// Read `n` bytes at `off`; refuses sizes that go past the end so a
    /// damaged header cannot make us allocate gigabytes.
    fn get(&self, off: u64, n: usize) -> io::Result<Vec<u8>>;
    /// Like `get` but returns what is there.
    fn upto(&self, off: u64, n: usize) -> io::Result<Vec<u8>>;
    fn reader(&self, off: u64, len: u64) -> SrcReader;
}
impl SourceExt for Source {
    fn exact(&self, mut off: u64, mut buf: &mut [u8]) -> io::Result<()> {
        while !buf.is_empty() {
            let n = self.read_at(off, buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            off += n as u64;
            buf = &mut buf[n..];
        }
        Ok(())
    }
    fn get(&self, off: u64, n: usize) -> io::Result<Vec<u8>> {
        if off.checked_add(n as u64).map_or(true, |e| e > self.len()) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if n > 1 << 26 {
            // Virtual disks can claim any size.
            crate::util::check_mem(n as u64)?;
        }
        if n > 1 << 20 {
            // So can a window; its last byte shows whether the data is there.
            self.exact(off + n as u64 - 1, &mut [0])?;
        }
        let mut v = vec![0; n];
        self.exact(off, &mut v)?;
        Ok(v)
    }
    fn upto(&self, off: u64, n: usize) -> io::Result<Vec<u8>> {
        let n = (n as u64).min(self.len().saturating_sub(off)) as usize;
        self.get(off, n)
    }
    fn reader(&self, off: u64, len: u64) -> SrcReader {
        SrcReader { src: self.clone(), start: off, pos: off, end: off.saturating_add(len) }
    }
}

/// `Read + Seek` over part of a source. Positions are relative to the part.
#[derive(Clone)]
pub struct SrcReader {
    src: Source,
    start: u64,
    pos: u64,
    end: u64,
}
impl Read for SrcReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.end - self.pos.min(self.end)) as usize;
        if n == 0 {
            return Ok(0);
        }
        let n = self.src.read_at(self.pos, &mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for SrcReader {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        let np = match p {
            SeekFrom::Start(n) => self.start as i64 + n as i64,
            SeekFrom::Current(n) => self.pos as i64 + n,
            SeekFrom::End(n) => self.end as i64 + n,
        };
        if np < self.start as i64 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.pos = np as u64;
        Ok(self.pos - self.start)
    }
}

/// Turns any reader into a source by loading it; used for small nested items.
pub fn slurp(r: &mut dyn Read, limit: u64) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    r.take(limit + 1).read_to_end(&mut v)?;
    if v.len() as u64 > limit {
        return data("item is larger than expected");
    }
    Ok(v)
}

/// Exactly `n` bytes, or UnexpectedEof.
pub struct Exact<R> {
    pub r: R,
    pub left: u64,
}
impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(self.left) as usize;
        let n = self.r.read(&mut buf[..n])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// Checks a CRC-32 when the stream ends.
pub struct CrcCheck<R> {
    pub r: R,
    pub h: crc32fast::Hasher,
    pub want: Option<u32>,
}
impl<R: Read> CrcCheck<R> {
    pub fn new(r: R, want: Option<u32>) -> Self {
        CrcCheck { r, h: crc32fast::Hasher::new(), want }
    }
}
impl<R: Read> Read for CrcCheck<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = self.r.read(buf)?;
        if n == 0 {
            if let Some(w) = self.want.take() {
                if self.h.clone().finalize() != w {
                    return Err(Error::Crc.into());
                }
            }
        }
        self.h.update(&buf[..n]);
        Ok(n)
    }
}

pub const PAD: usize = 64;
/// Buffered input for the decoders. `buf` is always followed by at least
/// `PAD` readable zero bytes at end of input, so hot loops can read ahead
/// without checking each byte and test for overrun afterwards.
pub struct ByteIn {
    r: Rd,
    pub buf: Vec<u8>,
    pub pos: usize,
    pub end: usize,
    pub eof: bool,
    /// Bytes of the stream that precede `buf[0]`.
    base: u64,
}
const INBUF: usize = 1 << 17;
impl ByteIn {
    pub fn new(r: Rd) -> Self {
        ByteIn { r, buf: vec![0; INBUF + PAD], pos: 0, end: 0, eof: false, base: 0 }
    }
    /// Make `n` (<= 32) bytes readable from `pos`, zero padded at the end.
    #[inline]
    pub fn ensure(&mut self, n: usize) -> io::Result<()> {
        if self.end.wrapping_sub(self.pos) >= n && self.pos <= self.end || self.eof && self.pos <= self.end {
            return Ok(());
        }
        self.refill(n)
    }
    #[cold]
    fn refill(&mut self, n: usize) -> io::Result<()> {
        if self.pos > self.end {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        // Bit readers may hand back up to 8 bytes, so those stay in place.
        let keep = self.pos.min(8);
        let cut = self.pos - keep;
        self.buf.copy_within(cut..self.end, 0);
        self.base += cut as u64;
        self.end -= cut;
        self.pos = keep;
        while self.end - self.pos < n && !self.eof {
            match self.r.read(&mut self.buf[self.end..INBUF]) {
                Ok(0) => {
                    self.eof = true;
                    let e = self.end;
                    self.buf[e..].fill(0);
                }
                Ok(k) => self.end += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    #[inline]
    pub fn byte(&mut self) -> io::Result<u8> {
        if self.pos >= self.end {
            self.ensure(1)?;
            if self.pos >= self.end {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        self.pos += 1;
        Ok(self.buf[self.pos - 1])
    }
    /// Error if a decoder consumed padding.
    #[inline]
    pub fn check(&self) -> io::Result<()> {
        if self.pos > self.end {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
    pub fn at_end(&mut self) -> io::Result<bool> {
        self.ensure(1)?;
        Ok(self.pos >= self.end)
    }
    pub fn consumed(&self) -> u64 {
        self.base + self.pos as u64
    }
    pub fn peek(&mut self, n: usize) -> io::Result<&[u8]> {
        self.ensure(n)?;
        Ok(&self.buf[self.pos..self.end.min(self.pos + n)])
    }
    pub fn skip(&mut self, mut n: u64) -> io::Result<()> {
        while n > 0 {
            if self.at_end()? {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let k = n.min((self.end - self.pos) as u64);
            self.pos += k as usize;
            n -= k;
        }
        Ok(())
    }
}
impl Read for ByteIn {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        self.ensure(1)?;
        let n = out.len().min(self.end.saturating_sub(self.pos));
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// LZ output window. Decoders write between `pos` and `limit`, the reader
/// drains `start..pos`.
pub struct Win {
    pub buf: Vec<u8>,
    /// Size the buffer may reach; it starts small and grows with the data,
    /// so a huge declared dictionary costs nothing by itself.
    cap: usize,
    pub pos: usize,
    pub start: usize,
    pub limit: usize,
    /// The buffer has wrapped, so every byte of it is valid history.
    pub full: bool,
    /// Part of a match that did not fit.
    pub rem: usize,
    pub dist: usize,
}
impl Win {
    pub fn new(size: usize) -> Self {
        // Short matches are copied 16 bytes at a time, which may scribble on
        // the oldest history; the slack keeps that outside the dictionary.
        let cap = size.max(4096) + 32;
        Win { buf: vec![0; cap.min(1 << 20)], cap, pos: 0, start: 0, limit: 0, full: false, rem: 0, dist: 0 }
    }
    /// Start a new fill of at most `want` bytes.
    pub fn begin(&mut self, want: usize) -> io::Result<()> {
        if self.pos == self.buf.len() {
            if self.pos < self.cap && !self.full {
                let n = (self.pos + (self.pos / 2).max(1 << 20)).min(self.cap);
                crate::util::check_mem(n as u64)?;
                self.buf.try_reserve_exact(n - self.pos).map_err(|_| Error::Msg("Not enough memory".into()))?;
                self.buf.resize(n, 0);
            } else {
                self.pos = 0;
                self.full = true;
            }
        }
        self.start = self.pos;
        self.limit = self.buf.len().min(self.pos.saturating_add(want));
        if self.rem > 0 {
            let (d, l) = (self.dist, self.rem);
            self.rem = 0;
            self.copy(d, l);
        }
        Ok(())
    }
    #[inline]
    pub fn has(&self, dist: usize) -> bool {
        dist <= self.pos || (self.full && dist <= self.buf.len())
    }
    #[inline]
    pub fn put(&mut self, b: u8) {
        self.buf[self.pos] = b;
        self.pos += 1;
    }
    #[inline]
    pub fn back(&self, dist: usize) -> u8 {
        let i = if dist <= self.pos { self.pos - dist } else { (self.pos + self.buf.len()).wrapping_sub(dist) };
        self.buf.get(i).copied().unwrap_or(0)
    }
    /// Copy a match; `dist` must have been validated with `has`.
    #[inline]
    pub fn copy(&mut self, dist: usize, len: usize) {
        let room = self.limit - self.pos;
        let n = if len > room {
            self.rem = len - room;
            self.dist = dist;
            room
        } else {
            len
        };
        copy_match(&mut self.buf, &mut self.pos, dist, n);
    }
    pub fn room(&self) -> usize {
        self.limit - self.pos
    }
    pub fn drain(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.pos - self.start);
        out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        n
    }
}
#[inline]
pub fn copy_match(buf: &mut [u8], pos: &mut usize, dist: usize, mut n: usize) {
    let mut p = *pos;
    *pos += n;
    if dist > p {
        // Source is at the far end of the ring.
        let mut s = p + buf.len() - dist;
        while n > 0 && s < buf.len() {
            buf[p] = buf[s];
            p += 1;
            s += 1;
            n -= 1;
        }
        s = 0;
        while n > 0 {
            buf[p] = buf[s];
            p += 1;
            s += 1;
            n -= 1;
        }
        return;
    }
    let s = p - dist;
    if dist >= n {
        if n <= 16 && p + 16 <= buf.len() && dist >= 16 {
            let t: [u8; 16] = buf[s..s + 16].try_into().unwrap();
            buf[p..p + 16].copy_from_slice(&t);
        } else {
            buf.copy_within(s..s + n, p);
        }
    } else if dist == 1 {
        let b = buf[s];
        buf[p..p + n].fill(b);
    } else {
        let w = &mut buf[s..p + n];
        for i in dist..w.len() {
            w[i] = w[i - dist];
        }
    }
}

/// Implements `Read` for a decoder with fields `win` and method
/// `fill(&mut self) -> io::Result<()>` that decodes into the window. A fill
/// that adds nothing means end of stream. Errors are held back until the bytes
/// decoded before them have been delivered.
#[macro_export]
macro_rules! lz_read {
    ($t:ident) => {
        impl std::io::Read for $t {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if out.is_empty() {
                    return Ok(0);
                }
                loop {
                    let n = self.win.drain(out);
                    if n > 0 {
                        return Ok(n);
                    }
                    if let Some(e) = self.err.take() {
                        return Err(e);
                    }
                    if self.done && self.win.rem == 0 {
                        return Ok(0);
                    }
                    if let Err(e) = self.win.begin(1 << 18) {
                        self.done = true;
                        self.win.rem = 0;
                        return Err(e);
                    }
                    if self.done {
                        continue;
                    }
                    if let Err(e) = self.fill() {
                        self.err = Some(e);
                        self.done = true;
                        self.win.rem = 0;
                    }
                }
            }
        }
    };
}

/// Counts bytes and CRC on the way through to a writer.
pub struct CountW<W> {
    pub w: W,
    pub n: u64,
    pub h: crc32fast::Hasher,
}
impl<W: Write> CountW<W> {
    pub fn new(w: W) -> Self {
        CountW { w, n: 0, h: crc32fast::Hasher::new() }
    }
    pub fn crc(&self) -> u32 {
        self.h.clone().finalize()
    }
}
impl<W: Write> Write for CountW<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.w.write(b)?;
        self.h.update(&b[..n]);
        self.n += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// Read until `buf` is full or the input ends.
pub fn read_full(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}
/// Up to `n` bytes without reserving them all before we know they exist.
pub fn read_chunk(r: &mut dyn Read, n: usize) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    r.take(n as u64).read_to_end(&mut v)?;
    Ok(v)
}

pub fn le16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes(s.try_into().unwrap()))
}
pub fn le32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes(s.try_into().unwrap()))
}
pub fn le64(b: &[u8], o: usize) -> u64 {
    b.get(o..o + 8).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap()))
}
pub fn be16(b: &[u8], o: usize) -> u16 {
    le16(b, o).swap_bytes()
}
pub fn be32(b: &[u8], o: usize) -> u32 {
    le32(b, o).swap_bytes()
}
pub fn be64(b: &[u8], o: usize) -> u64 {
    le64(b, o).swap_bytes()
}
pub fn utf16le(b: &[u8]) -> String {
    let v: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&v)
}
pub fn utf16be(b: &[u8]) -> String {
    let v: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    String::from_utf16_lossy(&v)
}
/// Bytes up to the first NUL.
pub fn cstr(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())]
}
