//! Formats that hold one compressed stream: gz, bz2, xz, lzma, Z, zst, and
//! small oddities (mslz, base64, ihex, ppmd).
use super::xz;
use crate::arc::*;
use crate::codec::{bzip2, deflate, lzma_dec::*, lzma_enc, ppmd, zstd};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read, Write};

type Opener = Box<dyn Fn(&Source) -> Result<Rd> + Send + Sync>;
pub struct Single {
    kind: &'static str,
    src: Source,
    items: Vec<Entry>,
    open: Opener,
    props: Vec<(String, String)>,
}
impl Archive for Single {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn stream(&self, _: usize) -> Result<Rd> {
        (self.open)(&self.src)
    }
    fn inner(&self) -> Option<usize> {
        self.items[0].path.ends_with(".tar").then_some(0)
    }
}
/// Name for the contents: `a.tgz` -> `a.tar`, `a.xz` -> `a`.
pub fn inner_name(name: &str, exts: &[(&str, &str)]) -> String {
    let l = name.to_ascii_lowercase();
    for (e, r) in exts {
        if l.len() > e.len() && l.ends_with(e) {
            return format!("{}{}", &name[..name.len() - e.len()], r);
        }
    }
    if name.is_empty() { "data".into() } else { format!("{name}~") }
}
fn mk(kind: &'static str, src: Source, mut e: Entry, method: &str, open: Opener) -> Single {
    e.packed = Some(src.len());
    e.method = method.into();
    Single { kind, src, items: vec![e], open, props: vec![] }
}

// ------------------------------------------------------------------ gzip

struct GzHead {
    name: Vec<u8>,
    time: u32,
}
fn gz_head(b: &mut ByteIn) -> io::Result<GzHead> {
    let mut h = [0u8; 10];
    b.read_exact(&mut h)?;
    if h[..3] != [0x1f, 0x8b, 8] || h[3] & 0xe0 != 0 {
        return Err(Error::NotArchive.into());
    }
    let f = h[3];
    if f & 4 != 0 {
        let n = b.byte()? as u64 | (b.byte()? as u64) << 8;
        b.skip(n)?;
    }
    let mut z = || -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        loop {
            match b.byte()? {
                0 => return Ok(v),
                c if v.len() < 65536 => v.push(c),
                _ => return Err(bad("gzip header")),
            }
        }
    };
    let name = if f & 8 != 0 { z()? } else { vec![] };
    if f & 16 != 0 {
        z()?;
    }
    if f & 2 != 0 {
        b.skip(2)?;
    }
    Ok(GzHead { name, time: le32(&h, 4) })
}
/// All members of a gzip file.
pub struct GzReader {
    d: Option<deflate::Inflate>,
    h: crc32fast::Hasher,
    n: u32,
    done: bool,
}
impl GzReader {
    pub fn new(mut b: ByteIn) -> io::Result<Self> {
        gz_head(&mut b)?;
        Ok(GzReader { d: Some(deflate::Inflate::new(b, false)), h: Default::default(), n: 0, done: false })
    }
}
impl Read for GzReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while !self.done {
            let n = self.d.as_mut().unwrap().read(out)?;
            if n > 0 {
                self.h.update(&out[..n]);
                self.n = self.n.wrapping_add(n as u32);
                return Ok(n);
            }
            let mut b = self.d.take().unwrap().into_input();
            let mut t = [0u8; 8];
            b.read_exact(&mut t)?;
            let ok = std::mem::take(&mut self.h).finalize() == le32(&t, 0) && self.n == le32(&t, 4);
            self.n = 0;
            self.done = true;
            if !ok {
                return Err(Error::Crc.into());
            }
            // Zero padding is common on tapes and is ignored.
            while !b.at_end()? && b.peek(1)?[0] == 0 {
                b.pos += 1;
            }
            if b.peek(3)? == [0x1f, 0x8b, 8] {
                gz_head(&mut b)?;
                self.d = Some(deflate::Inflate::new(b, false));
                self.done = false;
            } else if !b.at_end()? {
                return Err(bad("There are some data after the end of the payload data"));
            }
        }
        Ok(0)
    }
}
pub fn open_gz(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut b = ByteIn::new(Box::new(src.reader(0, src.len())));
    let h = gz_head(&mut b)?;
    let mut e = Entry::default();
    let n = text(&h.name).replace('\\', "/");
    let n = n.rsplit('/').next().unwrap_or("").to_string();
    e.path = if n.is_empty() { inner_name(&o.name, &[(".tgz", ".tar"), (".tpz", ".tar"), (".svgz", ".svg"), (".gz", ""), (".gzip", "")]) } else { n };
    if h.time != 0 {
        e.mtime = Some(from_unix(h.time as i64, 0));
    }
    if src.len() >= 18 {
        // The trailer only knows the size modulo 4 GiB.
        let t = le32(&src.get(src.len() - 4, 4)?, 0) as u64;
        if t + (1 << 20) >= src.len() || src.len() < 1 << 22 {
            e.size = Some(t);
        }
    }
    Ok(Box::new(mk("gzip", src, e, "Deflate", Box::new(|s| Ok(Box::new(GzReader::new(ByteIn::new(Box::new(s.reader(0, s.len()))))?))))))
}

// ------------------------------------------------------------------ rest

pub fn open_bz2(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 10)?;
    if h[..3] != *b"BZh" || !matches!(h[4..10], [0x31, 0x41, 0x59, 0x26, 0x53, 0x59] | [0x17, 0x72, 0x45, 0x38, 0x50, 0x90]) {
        return Err(Error::NotArchive);
    }
    let e = Entry { path: inner_name(&o.name, &[(".tbz2", ".tar"), (".tbz", ".tar"), (".bz2", ""), (".bzip2", ""), (".bz", "")]), ..Default::default() };
    let t = o.threads;
    Ok(Box::new(mk("bzip2", src, e, "BZip2", Box::new(move |s| Ok(Box::new(bzip2::Bzip2Decoder::new(ByteIn::new(Box::new(s.reader(0, s.len()))), t)))))))
}
pub fn open_xz(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.get(0, 6)? != [0xfd, b'7', b'z', b'X', b'Z', 0] {
        return Err(Error::NotArchive);
    }
    let mut e = Entry { path: inner_name(&o.name, &[(".txz", ".tar"), (".xz", "")]), ..Default::default() };
    let ix = xz::read_index(&src).ok();
    let mut props = vec![];
    let mut m = String::from("LZMA2");
    if let Some(i) = &ix {
        e.size = Some(i.blocks.iter().map(|b| b.2).fold(0, u64::saturating_add));
        m = i.method.clone();
        props.push(("Blocks".into(), i.blocks.len().to_string()));
        props.push(("Check".into(), ["None", "CRC32", "?", "?", "CRC64", "?", "?", "?", "?", "?", "SHA256"].get(i.check as usize).unwrap_or(&"?").to_string()));
    }
    let t = o.threads;
    let mut s = mk(
        "xz",
        src,
        e,
        &m,
        Box::new(move |s| {
            if let Some(m) = ix.as_ref().and_then(|i| xz::XzMt::new(s, i, t)) {
                return Ok(Box::new(m));
            }
            Ok(Box::new(xz::XzReader::new(ByteIn::new(Box::new(s.reader(0, s.len()))))))
        }),
    );
    s.props = props;
    Ok(Box::new(s))
}
pub fn is_lzma(h: &[u8]) -> bool {
    if h.len() < 14 || h[0] >= 225 || h[13] != 0 {
        return false;
    }
    let d = le32(h, 1);
    let s = le64(h, 5);
    (d == !0 || (12..32).any(|i| d == 1 << i || d == 3 << (i - 1) || d == (1u64 << (i + 1)).wrapping_sub(1) as u32)) && (s == !0 || s < 1 << 56)
}
pub fn open_lzma(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 14)?;
    if !is_lzma(&h) {
        return Err(Error::NotArchive);
    }
    let size = Some(le64(&h, 5)).filter(|s| *s != !0);
    let e = Entry { path: inner_name(&o.name, &[(".tlz", ".tar"), (".lzma", "")]), size, ..Default::default() };
    let m = format!("LZMA:{}", 31 - le32(&h, 1).leading_zeros());
    Ok(Box::new(mk(
        "lzma",
        src,
        e,
        &m,
        Box::new(move |s| {
            let h = s.get(0, 13)?;
            Ok(Box::new(LzmaDecoder::new(ByteIn::new(Box::new(s.reader(13, s.len() - 13))), &h[..5], size)?))
        }),
    )))
}
pub fn open_zst(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 18)?;
    if h.len() < 5 || le32(&h, 0) != 0xfd2fb528 && le32(&h, 0) & 0xfffffff0 != 0x184d2a50 {
        return Err(Error::NotArchive);
    }
    let mut e = Entry { path: inner_name(&o.name, &[(".tzst", ".tar"), (".tzstd", ".tar"), (".zst", ""), (".zstd", "")]), ..Default::default() };
    if le32(&h, 0) == 0xfd2fb528 {
        let d = h[4];
        let o = 5 + if d & 0x20 != 0 { 0 } else { 1 } + [0, 1, 2, 4][d as usize & 3];
        e.size = match (d >> 6, d & 0x20 != 0) {
            (0, true) => h.get(o).map(|x| *x as u64),
            (1, _) => Some(le16(&h, o) as u64 + 256),
            (2, _) => Some(le32(&h, o) as u64),
            (3, _) => Some(le64(&h, o)),
            _ => None,
        };
    }
    Ok(Box::new(mk("zstd", src, e, "ZSTD", Box::new(|s| Ok(Box::new(zstd::ZstdDecoder::new(ByteIn::new(Box::new(s.reader(0, s.len()))))))))))
}

/// Unix compress.
pub struct Unlzw {
    b: ByteIn,
    acc: u32,
    n: u32,
    max: u32,
    block: bool,
    parent: Vec<u16>,
    suffix: Vec<u8>,
    bits: u32,
    free: usize,
    prev: Option<usize>,
    first: u8,
    stack: Vec<u8>,
    group: u32, // codes read since the width changed
    err: bool,
}
impl Unlzw {
    pub fn new(mut b: ByteIn) -> Result<Self> {
        let mut h = [0; 3];
        b.read_exact(&mut h)?;
        let max = (h[2] & 0x1f) as u32;
        if h[..2] != [0x1f, 0x9d] || !(9..=16).contains(&max) || h[2] & 0x60 != 0 {
            return Err(Error::NotArchive);
        }
        let block = h[2] & 0x80 != 0;
        Ok(Unlzw { b, acc: 0, n: 0, max, block, parent: vec![0; 1 << 16], suffix: vec![0; 1 << 16], bits: 9, free: if block { 257 } else { 256 }, prev: None, first: 0, stack: vec![], group: 0, err: false })
    }
    fn code(&mut self) -> io::Result<Option<usize>> {
        while self.n < self.bits {
            if self.b.at_end()? {
                return Ok(None);
            }
            self.acc |= (self.b.byte()? as u32) << self.n;
            self.n += 8;
        }
        let c = self.acc & ((1 << self.bits) - 1);
        self.acc >>= self.bits;
        self.n -= self.bits;
        self.group = (self.group + 1) & 7;
        Ok(Some(c as usize))
    }
    /// Codes travel in groups of eight; a width change skips the remainder.
    fn regroup(&mut self) -> io::Result<()> {
        while self.group != 0 {
            if self.code()?.is_none() {
                break;
            }
        }
        self.acc = 0;
        self.n = 0;
        Ok(())
    }
}
impl Read for Unlzw {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut k = 0;
        while k < out.len() {
            if let Some(c) = self.stack.pop() {
                out[k] = c;
                k += 1;
                continue;
            }
            if self.err {
                break;
            }
            if self.free >= 1 << self.bits && self.bits < self.max {
                self.regroup()?;
                self.bits += 1;
            }
            let Some(code) = self.code()? else { break };
            if self.block && code == 256 {
                self.regroup()?;
                self.bits = 9;
                self.free = 257;
                self.prev = None;
                continue;
            }
            let Some(prev) = self.prev else {
                if code > 255 {
                    self.err = true;
                    return Err(bad("LZW"));
                }
                self.first = code as u8;
                self.stack.push(code as u8);
                self.prev = Some(code);
                continue;
            };
            let mut c = code;
            if c >= self.free {
                if c > self.free {
                    self.err = true;
                    return Err(bad("LZW"));
                }
                self.stack.push(self.first);
                c = prev;
            }
            while c > 255 {
                self.stack.push(self.suffix[c]);
                c = self.parent[c] as usize;
            }
            self.first = c as u8;
            self.stack.push(c as u8);
            if self.free < 1 << self.max {
                self.parent[self.free] = prev as u16;
                self.suffix[self.free] = self.first;
                self.free += 1;
            }
            self.prev = Some(code);
        }
        Ok(k)
    }
}
pub fn open_z(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    Unlzw::new(ByteIn::new(Box::new(src.reader(0, src.len()))))?;
    let e = Entry { path: inner_name(&o.name, &[(".taz", ".tar"), (".z", "")]), ..Default::default() };
    Ok(Box::new(mk("Z", src, e, "LZW", Box::new(|s| Ok(Box::new(Unlzw::new(ByteIn::new(Box::new(s.reader(0, s.len()))))?))))))
}

/// COMPRESS.EXE from old Microsoft installers.
pub fn open_mslz(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 14)?;
    if h[..9] != *b"SZDD\x88\xf0\x27\x33A" {
        return Err(Error::NotArchive);
    }
    let size = le32(&h, 10) as u64;
    let mut name = o.name.clone();
    if name.ends_with('_') {
        name.pop();
        if h[9] != 0 {
            name.push(h[9] as char);
        }
    } else {
        name = inner_name(&name, &[]);
    }
    let e = Entry { path: name, size: Some(size), ..Default::default() };
    Ok(Box::new(mk(
        "MsLZ",
        src,
        e,
        "LZ",
        Box::new(move |s| {
            let b = s.get(14, (s.len() - 14).min(1 << 30) as usize)?;
            let mut out = Vec::new();
            let mut win = [b' '; 4096];
            let mut p = 4096 - 16;
            let mut i = 0;
            'l: while (out.len() as u64) < size {
                let Some(&f) = b.get(i) else { break };
                i += 1;
                for k in 0..8 {
                    if out.len() as u64 == size {
                        break 'l;
                    }
                    let Some(&x) = b.get(i) else { break 'l };
                    i += 1;
                    if f >> k & 1 == 1 {
                        out.push(x);
                        win[p] = x;
                        p = (p + 1) & 4095;
                    } else {
                        let Some(&y) = b.get(i) else { break 'l };
                        i += 1;
                        let at = x as usize | (y as usize & 0xf0) << 4;
                        for j in 0..(y & 15) as usize + 3 {
                            let c = win[(at + j) & 4095];
                            out.push(c);
                            win[p] = c;
                            p = (p + 1) & 4095;
                        }
                    }
                }
            }
            Ok(Box::new(Exact { r: io::Cursor::new(out), left: size }))
        }),
    )))
}
pub fn open_ppmd(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 16)?;
    if le32(&h, 0) != 0x84acaf8f {
        return Err(Error::NotArchive);
    }
    let v = le16(&h, 8);
    let nl = (le16(&h, 10) & 0x1fff) as usize;
    let name = src.get(16, nl)?;
    let e = Entry { path: if nl > 0 { text(&name) } else { inner_name(&o.name, &[(".pmd", "")]) }, mtime: Some(from_dos(le32(&h, 12).rotate_left(16))), ..Default::default() };
    if v >> 12 != 8 {
        return unsup("PPMd variant");
    }
    Ok(Box::new(mk(
        "Ppmd",
        src,
        e,
        "PPMdI",
        Box::new(move |s| {
            let r = io::Cursor::new(v_fix(v)).chain(s.reader(16 + nl as u64, s.len()));
            Ok(Box::new(ppmd::Ppmd8Decoder::new(ByteIn::new(Box::new(r)), None)?))
        }),
    )))
}
fn v_fix(v: u16) -> Vec<u8> {
    // Same packing as zip except that the top bits name the variant.
    (v & 0x0fff | (v >> 14 & 3) << 12 & 0x1000).to_le_bytes().to_vec()
}

// ---------------------------------------------------------------- writing

pub fn write(kind: &str, items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, prog: &mut dyn Progress) -> Result<()> {
    use super::sevenz_w::{lzma_props, param};
    let files: Vec<_> = items.iter().filter(|i| !i.e.is_dir).collect();
    if files.len() != 1 || items.len() != 1 {
        return msg(format!("{kind} archives can contain only one file"));
    }
    let it = files[0];
    prog.start(&it.e.path);
    let mut r = ProgRead { r: open_src(&it.src, old)?, p: prog };
    let m = o.methods.first().cloned().unwrap_or_default();
    let level = param(&m, "x").and_then(|v| v.parse().ok()).unwrap_or(o.level);
    match kind {
        "gzip" => {
            let name = it.e.path.rsplit('/').next().unwrap_or("");
            let mut h = vec![0x1f, 0x8b, 8, if name.is_empty() { 0 } else { 8 }];
            let t = it.e.mtime.filter(|_| o.keep_mtime).map_or(0, |t| to_unix(t).0.clamp(0, u32::MAX as i64) as u32);
            h.extend_from_slice(&t.to_le_bytes());
            h.push(if level >= 7 { 2 } else if level <= 2 { 4 } else { 0 });
            h.push(if cfg!(windows) { 0 } else { 3 });
            if !name.is_empty() {
                h.extend_from_slice(name.as_bytes());
                h.push(0);
            }
            w.write_all(&h)?;
            let mut c = CrcTee { r: &mut r, h: Default::default(), n: 0 };
            let mut p = deflate::DeflateProps::level(level, false);
            if let Some(v) = param(&m, "pass").and_then(|v| v.parse().ok()) {
                p.passes = v;
            }
            deflate::deflate(p, o.threads, &mut c, w)?;
            w.write_all(&c.h.finalize().to_le_bytes())?;
            w.write_all(&(c.n as u32).to_le_bytes())?;
        }
        "bzip2" => bzip2::bzip2_encode(bzip2::Bzip2Props::level(level), o.threads, &mut r, w)?,
        "xz" => {
            let f = match o.filter.as_deref().map(str::to_ascii_lowercase).as_deref() {
                Some("bcj") | Some("x86") => Some(crate::codec::filters::Branch::X86),
                Some("arm64") => Some(crate::codec::filters::Branch::Arm64),
                _ => None,
            };
            let mut p = lzma_props(level, &m.params)?;
            if let Some(s) = it.e.size {
                p = p.reduce(s);
            }
            xz::write_xz(p, o.threads, &o.check, f, &mut r, w)?
        }
        "lzma" => {
            let mut p = lzma_props(level, &m.params)?;
            p.end_marker = it.e.size.is_none();
            w.write_all(&p.blob())?;
            w.write_all(&it.e.size.unwrap_or(!0).to_le_bytes())?;
            lzma_enc::lzma_encode(p, &mut r, w)?;
        }
        _ => return unsup(kind),
    }
    w.flush()?;
    Ok(())
}
struct CrcTee<'a, 'b> {
    r: &'a mut ProgRead<'b>,
    h: crc32fast::Hasher,
    n: u64,
}
impl Read for CrcTee<'_, '_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.h.update(&b[..n]);
        self.n += n as u64;
        Ok(n)
    }
}
