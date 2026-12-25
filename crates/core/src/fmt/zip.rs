//! Zip, including Zip64, every method 7-Zip reads, and both encryptions.
use crate::arc::*;
use crate::arc_basics;
use crate::codec::{bzip2, deflate, legacy, lzma_dec::*, lzma_enc, ppmd, zstd};
use crate::crypto::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read, SeekFrom, Write};

#[derive(Clone)]
pub struct Raw {
    pub flags: u16,
    pub method: u16,
    pub time: u32,
    pub crc: u32,
    pub pack: u64,
    pub size: u64,
    pub offset: u64,
    pub aes: Option<(u8, u8, u16)>, // version, strength, real method
    pub made: u16,
    pub ext_attr: u32,
    pub extra: Vec<u8>,
    pub name: Vec<u8>,
}
pub struct Zip {
    src: Source,
    pub items: Vec<Entry>,
    pub raw: Vec<Raw>,
    pub comment: Vec<u8>,
    opts: OpenOpts,
    warn: Vec<String>,
    overlap: std::collections::HashSet<usize>,
    phys: u64,
}

fn method_name(m: u16) -> String {
    match m {
        0 => "Store",
        1 => "Shrink",
        2..=5 => return format!("Reduce{}", m - 1),
        6 => "Implode",
        8 => "Deflate",
        9 => "Deflate64",
        12 => "BZip2",
        14 => "LZMA",
        93 | 20 => "zstd",
        95 => "xz",
        98 => "PPMd",
        99 => "AES",
        _ => return m.to_string(),
    }
    .into()
}

fn extra_fields(mut x: &[u8]) -> Vec<(u16, &[u8])> {
    let mut v = Vec::new();
    while x.len() >= 4 {
        let n = le16(x, 2) as usize;
        if n + 4 > x.len() {
            break;
        }
        v.push((le16(x, 0), &x[4..4 + n]));
        x = &x[4 + n..];
    }
    v
}

fn build(mut r: Raw, comment: &[u8]) -> (Entry, Raw) {
    let mut e = Entry::default();
    let mut name = if r.flags & 0x800 != 0 { String::from_utf8_lossy(&r.name).into_owned() } else { text(&r.name) };
    let host = r.made >> 8;
    let fields = r.extra.clone();
    for (t, d) in extra_fields(&fields) {
        match t {
            1 => {
                let mut o = 0;
                let mut next = |v: &mut u64| {
                    if *v == 0xffffffff && o + 8 <= d.len() {
                        *v = le64(d, o);
                        o += 8;
                    }
                };
                next(&mut r.size);
                next(&mut r.pack);
                next(&mut r.offset);
            }
            0x9901 if d.len() >= 7 => r.aes = Some((d[0], d[4], le16(d, 5))),
            0x7075 if d.len() > 5 && le32(d, 1) == crc32fast::hash(&r.name) => name = String::from_utf8_lossy(&d[5..]).into_owned(),
            0x000a if d.len() >= 32 && le16(d, 4) == 1 && le16(d, 6) >= 24 => {
                e.mtime = Some(le64(d, 8));
                e.atime = Some(le64(d, 16));
                e.ctime = Some(le64(d, 24));
            }
            0x5455 if d.len() >= 5 && e.mtime.is_none() && d[0] & 1 != 0 => e.mtime = Some(from_unix(le32(d, 1) as i32 as i64, 0)),
            _ => {}
        }
    }
    if host == 0 || host == 10 || host == 11 || name.contains('\\') && !name.contains('/') && host != 3 {
        name = name.replace('\\', "/");
    }
    e.is_dir = name.ends_with('/');
    if host == 3 || host == 19 {
        let m = r.ext_attr >> 16;
        if m != 0 {
            e.mode = Some(m);
            e.is_dir |= m & 0o170000 == 0o040000;
        }
        e.attrib = Some(r.ext_attr & 0x3f);
    } else if matches!(host, 0 | 10 | 11 | 14) {
        e.attrib = Some(r.ext_attr & 0xffff);
        e.is_dir |= r.ext_attr & 0x10 != 0 && r.size == 0;
    }
    e.path = name.trim_end_matches('/').to_string();
    if e.mtime.is_none() && r.time != 0 {
        e.mtime = Some(from_dos(r.time));
    }
    e.size = Some(r.size);
    e.packed = Some(r.pack);
    e.crc = if r.aes.map_or(false, |a| a.0 == 2) { None } else { Some(r.crc) };
    e.encrypted = r.flags & 1 != 0;
    let real = r.aes.map_or(r.method, |a| a.2);
    e.method = match (e.encrypted, r.aes) {
        (_, Some(a)) => format!("AES-{} {}", 64 + 64 * a.1 as u32, method_name(real)),
        (true, None) => format!("ZipCrypto {}", method_name(real)),
        _ => method_name(real),
    };
    e.comment = text(comment);
    (e, r)
}

impl Zip {
    pub fn is(h: &[u8]) -> bool {
        h.len() >= 4 && matches!(&h[..4], b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08" | b"PK00")
    }
    pub fn open(src: Source, opts: &OpenOpts) -> Result<Box<dyn Archive>> {
        let mut z = Zip { src: src.clone(), items: vec![], raw: vec![], comment: vec![], opts: opts.clone(), warn: vec![], overlap: Default::default(), phys: src.len() };
        match z.central() {
            Ok(()) => {
                z.find_overlaps();
                Ok(Box::new(z))
            }
            Err(e) => {
                // The directory is missing or damaged: walk the local headers.
                z.items.clear();
                z.raw.clear();
                z.scan()?;
                if z.items.is_empty() {
                    return Err(e);
                }
                z.warn.push("The central directory is damaged; items were found by scanning".into());
                Ok(Box::new(z))
            }
        }
    }
    /// Zip bombs reach extreme ratios by letting many items share the same
    /// packed bytes. Real archives never do that; only the first item of
    /// such a group can be extracted.
    fn find_overlaps(&mut self) {
        let mut v: Vec<(u64, u64, usize)> = self.raw.iter().enumerate().filter(|(_, r)| r.pack > 0).map(|(i, r)| (r.offset, r.offset.saturating_add(30 + r.name.len() as u64).saturating_add(r.pack), i)).collect();
        v.sort_unstable();
        let mut end = 0;
        for (a, b, i) in v {
            if a < end {
                self.overlap.insert(i);
            }
            end = end.max(b);
        }
        if !self.overlap.is_empty() {
            self.warn.push(format!("{} items share data with others (possible zip bomb) and will not be extracted", self.overlap.len()));
        }
    }
    fn central(&mut self) -> Result<()> {
        let len = self.src.len();
        let n = len.min(65557 + 20) as usize;
        let tail = self.src.get(len - n as u64, n)?;
        let mut p = None;
        for i in (0..=tail.len().checked_sub(22).ok_or(Error::NotArchive)?).rev() {
            if tail[i..i + 4] == *b"PK\x05\x06" && i + 22 + le16(&tail, i + 20) as usize <= tail.len() {
                p = Some(i);
                break;
            }
        }
        let p = p.ok_or(Error::NotArchive)?;
        let eocd = &tail[p..];
        let eocd_at = len - n as u64 + p as u64;
        let mut count = le16(eocd, 10) as u64;
        let mut size = le32(eocd, 12) as u64;
        let mut off = le32(eocd, 16) as u64;
        self.comment = eocd[22..22 + le16(eocd, 20) as usize].to_vec();
        self.phys = eocd_at + 22 + self.comment.len() as u64;
        let mut cd_end = eocd_at;
        if eocd_at >= 20 {
            let l = self.src.get(eocd_at - 20, 20)?;
            if l[..4] == *b"PK\x06\x07" {
                let mut at = le64(&l, 8);
                let mut h = self.src.upto(at, 56)?;
                if h.get(..4) != Some(b"PK\x06\x06") && eocd_at >= 76 {
                    at = eocd_at - 76;
                    h = self.src.get(at, 56)?;
                }
                if h.get(..4) != Some(b"PK\x06\x06") {
                    return data("Zip64 directory");
                }
                count = le64(&h, 32);
                size = le64(&h, 40);
                off = le64(&h, 48);
                cd_end = at;
            }
        }
        // Data in front of the archive (self-extractors) shifts all offsets.
        let base = cd_end.checked_sub(size).and_then(|x| x.checked_sub(off)).unwrap_or(0);
        if count > 0 && self.src.upto(off + base, 4)? != b"PK\x01\x02" {
            return data("Zip directory");
        }
        let mut r = io::BufReader::with_capacity(1 << 16, self.src.reader(off + base, cd_end.saturating_sub(off + base)));
        let mut h = [0u8; 46];
        for _ in 0..count {
            r.read_exact(&mut h)?;
            if h[..4] != *b"PK\x01\x02" {
                return data("Zip directory");
            }
            let (nl, xl, cl) = (le16(&h, 28) as usize, le16(&h, 30) as usize, le16(&h, 32) as usize);
            let mut v = vec![0; nl + xl + cl];
            r.read_exact(&mut v)?;
            let raw = Raw {
                made: le16(&h, 4),
                flags: le16(&h, 8),
                method: le16(&h, 10),
                time: le32(&h, 12),
                crc: le32(&h, 16),
                pack: le32(&h, 20) as u64,
                size: le32(&h, 24) as u64,
                offset: le32(&h, 42) as u64,
                ext_attr: le32(&h, 38),
                aes: None,
                name: v[..nl].to_vec(),
                extra: v[nl..nl + xl].to_vec(),
            };
            let (e, mut raw) = build(raw, &v[nl + xl..]);
            raw.offset = raw.offset.wrapping_add(base);
            self.items.push(e);
            self.raw.push(raw);
        }
        Ok(())
    }
    fn scan(&mut self) -> Result<()> {
        let mut at = 0u64;
        loop {
            let h = self.src.upto(at, 30)?;
            if h.len() < 30 || h[..4] != *b"PK\x03\x04" {
                break;
            }
            let (nl, xl) = (le16(&h, 26) as usize, le16(&h, 28) as usize);
            let v = self.src.upto(at + 30, nl + xl)?;
            if v.len() < nl + xl {
                break;
            }
            let raw = Raw {
                made: 0,
                flags: le16(&h, 6),
                method: le16(&h, 8),
                time: le32(&h, 10),
                crc: le32(&h, 14),
                pack: le32(&h, 18) as u64,
                size: le32(&h, 22) as u64,
                offset: at,
                ext_attr: 0,
                aes: None,
                name: v[..nl].to_vec(),
                extra: v[nl..].to_vec(),
            };
            let desc = raw.flags & 8 != 0;
            let (mut e, mut raw) = build(raw, b"");
            raw.offset = at;
            let start = at + 30 + (nl + xl) as u64;
            if desc && raw.pack == 0 {
                // Sizes come after the data; look for the descriptor.
                let Some((n, d)) = self.find_desc(start)? else {
                    self.items.push(e);
                    raw.pack = self.src.len() - start;
                    self.raw.push(raw);
                    break;
                };
                raw.pack = n;
                raw.crc = le32(&d, 4);
                raw.size = le32(&d, 12) as u64;
                e.crc = Some(raw.crc);
                e.size = Some(raw.size);
                e.packed = Some(n);
                at = start + n + 16;
            } else {
                at = start.saturating_add(raw.pack) + if desc { 16 } else { 0 };
            }
            self.items.push(e);
            self.raw.push(raw);
        }
        self.phys = at;
        Ok(())
    }
    fn find_desc(&self, start: u64) -> Result<Option<(u64, Vec<u8>)>> {
        let mut at = start;
        loop {
            let b = self.src.upto(at, 1 << 16)?;
            for i in 0..b.len().saturating_sub(15) {
                if b[i..i + 4] == *b"PK\x07\x08" && le32(&b, i + 8) as u64 == at + i as u64 - start {
                    return Ok(Some((at + i as u64 - start, b[i..i + 16].to_vec())));
                }
            }
            if b.len() < 1 << 16 {
                return Ok(None);
            }
            at += (1 << 16) - 15;
        }
    }
    fn data_at(&self, r: &Raw) -> Result<u64> {
        let h = self.src.get(r.offset, 30)?;
        if h[..4] != *b"PK\x03\x04" {
            return data("Zip local header");
        }
        Ok(r.offset + 30 + le16(&h, 26) as u64 + le16(&h, 28) as u64)
    }
    /// The packed bytes, for copying to an updated archive.
    pub fn packed(&self, i: usize) -> Result<Source> {
        let r = &self.raw[i];
        Ok(section(&self.src, self.data_at(r)?, r.pack))
    }
}

pub fn decoder(method: u16, flags: u16, r: Rd, size: Option<u64>, threads: usize) -> Result<Rd> {
    let i = || ByteIn::new(Box::new(io::empty()));
    let _ = i;
    Ok(match method {
        0 => r,
        1 => Box::new(legacy::Unshrink::new(r, size.unwrap_or(u64::MAX))),
        2..=5 => Box::new(legacy::Unreduce::new(r, method as u8 - 1, size.unwrap_or(u64::MAX))),
        6 => Box::new(legacy::Explode::new(r, flags & 2 != 0, flags & 4 != 0, size.unwrap_or(u64::MAX))?),
        8 => Box::new(deflate::Inflate::new(ByteIn::new(r), false)),
        9 => Box::new(deflate::Inflate::new(ByteIn::new(r), true)),
        12 => Box::new(bzip2::Bzip2Decoder::new(ByteIn::new(r), threads)),
        14 => {
            let mut b = ByteIn::new(r);
            let mut h = [0; 4];
            b.read_exact(&mut h)?;
            let mut p = vec![0; le16(&h, 2) as usize];
            b.read_exact(&mut p)?;
            Box::new(LzmaDecoder::new(b, &p, if flags & 2 != 0 { None } else { size })?)
        }
        93 | 20 => Box::new(zstd::ZstdDecoder::new(ByteIn::new(r))),
        95 => Box::new(super::xz::XzReader::new(ByteIn::new(r))),
        98 => Box::new(ppmd::Ppmd8Decoder::new(ByteIn::new(r), size)?),
        m => return unsup(method_name(m)),
    })
}

impl Archive for Zip {
    arc_basics!("zip");
    fn info(&self) -> Vec<(String, String)> {
        let mut v = vec![];
        if !self.comment.is_empty() {
            v.push(("Comment".into(), text(&self.comment)));
        }
        v
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        Some(self.phys)
    }
    fn source(&self, i: usize) -> Option<Source> {
        let r = &self.raw[i];
        if r.method == 0 && r.flags & 1 == 0 { self.packed(i).ok() } else { None }
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        if self.overlap.contains(&i) {
            return data("overlaps another item, possible zip bomb");
        }
        let r = &self.raw[i];
        let at = self.data_at(r)?;
        let mut m = r.method;
        let mut rd: Rd = Box::new(Exact { r: self.src.reader(at, r.pack), left: r.pack });
        let mut want = Some(r.crc);
        if r.flags & 1 != 0 {
            if r.flags & 0x40 != 0 {
                return unsup("PKWARE strong encryption");
            }
            let pw = self.opts.pw()?;
            // Archivers disagree on the byte encoding of the password.
            let mut tries = vec![pw.clone().into_bytes()];
            let dos: Option<Vec<u8>> = pw.chars().map(|c| if (c as u32) < 128 { Some(c as u8) } else { (128..=255u8).find(|&b| cp437(&[b]).starts_with(c)) }).collect();
            if let Some(d) = dos.filter(|d| *d != tries[0]) {
                tries.push(d);
            }
            if let Some((ver, st, real)) = r.aes {
                if !(1..=3).contains(&st) {
                    return unsup("AES strength");
                }
                let sl = 4 + 4 * st as usize;
                let mut h = vec![0; sl + 2];
                rd.read_exact(&mut h)?;
                let left = r.pack.checked_sub(sl as u64 + 12).ok_or(Error::Data("AES item".into()))?;
                let a = tries.iter().map(|p| WzAes::new(p, &h[..sl], st)).find(|a| a.verify == h[sl..]).ok_or(Error::WrongPassword)?;
                rd = Box::new(WzReader { r: rd, left, a: Some(a) });
                m = real;
                if ver == 2 {
                    want = None;
                }
            } else {
                let mut h = [0; 12];
                rd.read_exact(&mut h)?;
                let chk = if r.flags & 8 != 0 { (r.time >> 8) as u8 } else { (r.crc >> 24) as u8 };
                let z = tries
                    .iter()
                    .find_map(|p| {
                        let mut z = ZipCrypto::new(p);
                        let mut t = h;
                        z.dec(&mut t);
                        (t[11] == chk).then_some(z)
                    })
                    .ok_or(Error::WrongPassword)?;
                rd = Box::new(ZipCryptoReader { r: rd, z });
            }
        }
        let d = decoder(m, r.flags, rd, Some(r.size), self.opts.threads)?;
        Ok(Box::new(CrcCheck::new(Drain { r: d, left: r.size }, want)))
    }
}
/// Stops at `left` bytes but lets the decoder see its end, so trailing checks
/// (AES authentication) still run. Extra output is an error.
pub struct Drain {
    pub r: Rd,
    pub left: u64,
}
impl Read for Drain {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            let mut x = [0; 1];
            return if self.r.read(&mut x)? == 0 { Ok(0) } else { Err(bad("item is larger than recorded")) };
        }
        let n = (b.len() as u64).min(self.left) as usize;
        let n = self.r.read(&mut b[..n])?;
        if n == 0 && !b.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        Ok(n)
    }
}

// -------------------------------------------------------------- writing

struct Done {
    raw: Raw,
    comment: Vec<u8>,
    version: u16,
}
fn local(d: &Done, zip64: bool) -> Vec<u8> {
    let r = &d.raw;
    let mut x = Vec::new();
    if zip64 {
        x.extend_from_slice(&[1, 0, 16, 0]);
        x.extend_from_slice(&r.size.to_le_bytes());
        x.extend_from_slice(&r.pack.to_le_bytes());
    }
    for (t, f) in extra_fields(&r.extra) {
        if matches!(t, 0x9901 | 0x7075) {
            x.extend_from_slice(&t.to_le_bytes());
            x.extend_from_slice(&(f.len() as u16).to_le_bytes());
            x.extend_from_slice(f);
        }
    }
    let mut h = b"PK\x03\x04".to_vec();
    h.extend_from_slice(&if zip64 { d.version.max(45) } else { d.version }.to_le_bytes());
    h.extend_from_slice(&r.flags.to_le_bytes());
    h.extend_from_slice(&r.method.to_le_bytes());
    h.extend_from_slice(&r.time.to_le_bytes());
    h.extend_from_slice(&r.crc.to_le_bytes());
    let c = |v: u64| if zip64 { !0 } else { v as u32 };
    h.extend_from_slice(&c(r.pack).to_le_bytes());
    h.extend_from_slice(&c(r.size).to_le_bytes());
    h.extend_from_slice(&(r.name.len() as u16).to_le_bytes());
    h.extend_from_slice(&(x.len() as u16).to_le_bytes());
    h.extend_from_slice(&r.name);
    h.extend(x);
    h
}

enum Meth {
    Store,
    Deflate(deflate::DeflateProps),
    Bzip2(u32),
    Lzma(lzma_enc::LzmaProps),
    Ppmd(u32, u32, u32),
    Xz(lzma_enc::LzmaProps),
}
fn method(o: &WriteOpts) -> Result<Meth> {
    use super::sevenz_w::{lzma_props, param, parse_size};
    let Some(m) = o.methods.first() else {
        return Ok(if o.level == 0 { Meth::Store } else { Meth::Deflate(deflate::DeflateProps::level(o.level, false)) });
    };
    let n = m.name.to_ascii_lowercase();
    let g = |k: &str| param(m, k).and_then(|v| v.parse::<u32>().ok());
    let level = g("x").unwrap_or(o.level);
    Ok(match n.as_str() {
        "copy" | "store" => Meth::Store,
        "deflate" | "deflate64" => {
            let mut p = deflate::DeflateProps::level(level, n == "deflate64");
            if let Some(v) = g("fb") {
                p.fb = v.clamp(3, 258) as usize;
            }
            if let Some(v) = g("pass") {
                p.passes = v.clamp(1, 15);
            }
            Meth::Deflate(p)
        }
        "bzip2" => Meth::Bzip2(level),
        "lzma" => Meth::Lzma(lzma_props(level, &m.params)?),
        "xz" => Meth::Xz(lzma_props(level, &m.params)?),
        "ppmd" => {
            let l = level.clamp(1, 9);
            let mem = param(m, "mem").map(|v| parse_size(v, true)).transpose()?.map_or(1 << (l - 1), |v| (v >> 20).clamp(1, 256) as u32);
            Meth::Ppmd(g("o").unwrap_or(3 + l).clamp(2, 16), mem.min(256), if l >= 7 { 1 } else { 0 })
        }
        _ => return unsup(format!("{} (zip)", m.name)),
    })
}

struct Enc<'a> {
    w: &'a mut dyn Write,
    a: Option<WzAes>,
    z: Option<ZipCrypto>,
}
impl Write for Enc<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.a.is_none() && self.z.is_none() {
            return self.w.write(b);
        }
        let mut t = b.to_vec();
        if let Some(a) = &mut self.a {
            a.xor(&mut t);
            hmac::Mac::update(&mut a.mac, &t);
        }
        if let Some(z) = &mut self.z {
            z.enc(&mut t);
        }
        self.w.write_all(&t)?;
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Compress one item. Returns (method, flags, bytes read, crc) and leaves the
/// packed bytes in `w`.
fn pack(m: &Meth, src: &mut dyn Read, w: &mut dyn Write, threads: usize) -> Result<(u16, u16)> {
    Ok(match m {
        Meth::Store => {
            io::copy(src, w)?;
            (0, 0)
        }
        Meth::Deflate(p) => {
            deflate::deflate(*p, threads, src, w)?;
            (if p.d64 { 9 } else { 8 }, 0)
        }
        Meth::Bzip2(l) => {
            bzip2::bzip2_encode(bzip2::Bzip2Props::level(*l), threads, src, w)?;
            (12, 0)
        }
        Meth::Lzma(p) => {
            let mut p = *p;
            p.end_marker = true;
            w.write_all(&[26, 1, 5, 0])?;
            w.write_all(&p.blob())?;
            lzma_enc::lzma_encode(p, src, w)?;
            (14, 2)
        }
        Meth::Xz(p) => {
            super::xz::write_xz(*p, threads, "CRC32", None, src, w)?;
            (95, 0)
        }
        Meth::Ppmd(o, mem, r) => {
            ppmd::ppmd8_encode(*o, *mem, *r, src, w)?;
            (98, 0)
        }
    })
}

struct CrcRead<R> {
    r: R,
    n: u64,
    h: crc32fast::Hasher,
}
impl<R: Read> Read for CrcRead<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.h.update(&b[..n]);
        self.n += n as u64;
        Ok(n)
    }
}

pub fn create(items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, prog: &mut dyn Progress) -> Result<()> {
    let m = method(o)?;
    let oldz = old.and_then(|a| a.as_any().downcast_ref::<Zip>());
    let mut done: Vec<Done> = Vec::new();
    let base = w.stream_position()?;
    // Small files are compressed side by side; big ones use threads inside.
    let mut at = 0;
    while at < items.len() {
        let small = |it: &NewItem| matches!(it.src, ItemSrc::File(_)) && it.e.size.map_or(false, |s| s > 0 && s <= 4 << 20);
        let mut e = at;
        let mut sum = 0;
        while e < items.len() && small(&items[e]) && e - at < 1024 && sum < 64 << 20 {
            sum += items[e].e.size.unwrap();
            e += 1;
        }
        if o.threads > 1 && e - at > 1 {
            let next = std::sync::atomic::AtomicUsize::new(at);
            type Slot = Option<Result<(Done, Vec<u8>)>>;
            let res: Vec<std::sync::Mutex<Slot>> = (at..e).map(|_| std::sync::Mutex::new(None)).collect();
            let m = &m;
            std::thread::scope(|s| {
                for _ in 0..o.threads.min(e - at) {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= e {
                            return;
                        }
                        let mut v = Vec::new();
                        let r = open_src(&items[i].src, None).and_then(|r| one(&items[i].e, r, m, o, 1, &mut v));
                        *res[i - at].lock().unwrap() = Some(r.map(|d| (d, v)));
                    });
                }
            });
            for (i, r) in (at..e).zip(res) {
                prog.start(&items[i].e.path);
                match r.into_inner().unwrap().unwrap() {
                    Ok((mut d, v)) => {
                        d.raw.offset = w.stream_position()? - base;
                        prog.advance(d.raw.size)?;
                        w.write_all(&local(&d, false))?;
                        w.write_all(&v)?;
                        done.push(d);
                    }
                    Err(er @ Error::Io(_)) => prog.warn(&items[i].e.path, &er),
                    Err(er) => return Err(er),
                }
            }
            at = e;
            continue;
        }
        let it = &items[at];
        at += 1;
        if it.e.anti {
            continue;
        }
        prog.start(&it.e.path);
        let start = w.stream_position()?;
        if let (ItemSrc::Old(k), Some(z)) = (&it.src, oldz) {
            // Copy as is, renaming if asked.
            let p = z.packed(*k)?;
            let mut raw = z.raw[*k].clone();
            raw.offset = start - base;
            raw.flags &= !8;
            let mut nm = it.e.path.clone();
            if it.e.is_dir {
                nm.push('/');
            }
            if it.e.path != z.items[*k].path {
                raw.name = nm.into_bytes();
                raw.flags |= 0x800;
            }
            // ZipCrypto checks the time instead of the CRC with descriptors.
            if raw.flags & 1 != 0 && raw.aes.is_none() && z.raw[*k].flags & 8 != 0 {
                raw.flags |= 8;
            }
            let keep: Vec<u8> = extra_fields(&raw.extra)
                .into_iter()
                .filter(|f| f.0 != 1)
                .flat_map(|(t, d)| {
                    let mut v = t.to_le_bytes().to_vec();
                    v.extend_from_slice(&(d.len() as u16).to_le_bytes());
                    v.extend_from_slice(d);
                    v
                })
                .collect();
            raw.extra = keep;
            let desc = raw.flags & 8 != 0;
            let d = Done { version: 20, comment: it.e.comment.clone().into_bytes(), raw };
            let z64 = d.raw.size >= 0xffffffff || d.raw.pack >= 0xffffffff;
            w.write_all(&local(&d, z64))?;
            io::copy(&mut p.reader(0, p.len()), w)?;
            if desc {
                w.write_all(b"PK\x07\x08")?;
                w.write_all(&d.raw.crc.to_le_bytes())?;
                w.write_all(&(d.raw.pack as u32).to_le_bytes())?;
                w.write_all(&(d.raw.size as u32).to_le_bytes())?;
            }
            prog.advance(d.raw.size)?;
            done.push(d);
            continue;
        }
        let src = match open_src(&it.src, old) {
            Ok(s) => s,
            Err(e) if !matches!(it.src, ItemSrc::Old(_)) => {
                prog.warn(&it.e.path, &e);
                continue;
            }
            Err(e) => return Err(e),
        };
        // Reserve a header with room for Zip64 sizes when they may be needed.
        let z64 = it.e.size.map_or(true, |s| s >= 0xf0000000);
        let mut e2 = it.e.clone();
        e2.size = it.e.size;
        let pr = ProgReadLocal { r: src, p: prog };
        let probe = header_for(&it.e, o);
        let hl = local(&probe, z64).len() as u64;
        w.write_all(&vec![0; hl as usize])?;
        let mut d = one_stream(&it.e, pr, &m, o, w)?;
        if d.raw.pack > d.raw.size + 12 && d.raw.method != 0 && d.raw.aes.is_none() && matches!(it.src, ItemSrc::File(_)) && d.raw.flags & 1 == 0 {
            // Incompressible: go back and store it.
            w.seek(SeekFrom::Start(start + hl))?;
            let again = open_src(&it.src, old)?;
            d = one_stream(&it.e, again, &Meth::Store, o, w)?;
        }
        let end = w.stream_position()?;
        d.raw.offset = start - base;
        let h = local(&d, z64);
        debug_assert_eq!(h.len() as u64, hl);
        w.seek(SeekFrom::Start(start))?;
        w.write_all(&h)?;
        w.seek(SeekFrom::Start(end))?;
        done.push(d);
    }
    // Central directory
    let cd = w.stream_position()? - base;
    for d in &done {
        let r = &d.raw;
        let mut x = Vec::new();
        for v in [r.size, r.pack, r.offset] {
            if v >= 0xffffffff {
                x.extend_from_slice(&v.to_le_bytes());
            }
        }
        if !x.is_empty() {
            let n = (x.len() as u16).to_le_bytes();
            x.splice(0..0, [1, 0, n[0], n[1]]);
        }
        let ver = if x.is_empty() { d.version } else { 45 };
        x.extend_from_slice(&r.extra);
        let mut h = b"PK\x01\x02".to_vec();
        h.extend_from_slice(&(r.made & 0xff00 | 63).to_le_bytes());
        h.extend_from_slice(&ver.to_le_bytes());
        h.extend_from_slice(&r.flags.to_le_bytes());
        h.extend_from_slice(&r.method.to_le_bytes());
        h.extend_from_slice(&r.time.to_le_bytes());
        h.extend_from_slice(&r.crc.to_le_bytes());
        h.extend_from_slice(&(r.pack.min(0xffffffff) as u32).to_le_bytes());
        h.extend_from_slice(&(r.size.min(0xffffffff) as u32).to_le_bytes());
        h.extend_from_slice(&(r.name.len() as u16).to_le_bytes());
        h.extend_from_slice(&(x.len() as u16).to_le_bytes());
        h.extend_from_slice(&(d.comment.len() as u16).to_le_bytes());
        h.extend_from_slice(&[0; 4]);
        h.extend_from_slice(&r.ext_attr.to_le_bytes());
        h.extend_from_slice(&(r.offset.min(0xffffffff) as u32).to_le_bytes());
        h.extend_from_slice(&r.name);
        h.extend(x);
        h.extend_from_slice(&d.comment);
        w.write_all(&h)?;
    }
    let end = w.stream_position()? - base;
    let (n, size) = (done.len() as u64, end - cd);
    if n >= 0xffff || size >= 0xffffffff || cd >= 0xffffffff {
        let mut h = b"PK\x06\x06".to_vec();
        h.extend_from_slice(&44u64.to_le_bytes());
        h.extend_from_slice(&[63, 0, 45, 0]);
        h.extend_from_slice(&[0; 8]);
        for v in [n, n, size, cd] {
            h.extend_from_slice(&v.to_le_bytes());
        }
        h.extend_from_slice(b"PK\x06\x07\0\0\0\0");
        h.extend_from_slice(&end.to_le_bytes());
        h.extend_from_slice(&1u32.to_le_bytes());
        w.write_all(&h)?;
    }
    let comment = match &o.comment {
        Some(c) => c.clone().into_bytes(),
        None => oldz.map_or(vec![], |z| z.comment.clone()),
    };
    let comment = &comment[..comment.len().min(65535)];
    let mut h = b"PK\x05\x06\0\0\0\0".to_vec();
    h.extend_from_slice(&(n.min(0xffff) as u16).to_le_bytes());
    h.extend_from_slice(&(n.min(0xffff) as u16).to_le_bytes());
    h.extend_from_slice(&(size.min(0xffffffff) as u32).to_le_bytes());
    h.extend_from_slice(&(cd.min(0xffffffff) as u32).to_le_bytes());
    h.extend_from_slice(&(comment.len() as u16).to_le_bytes());
    h.extend_from_slice(comment);
    w.write_all(&h)?;
    w.flush()?;
    Ok(())
}
struct ProgReadLocal<'a> {
    r: Rd,
    p: &'a mut dyn Progress,
}
impl Read for ProgReadLocal<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.p.advance(n as u64)?;
        Ok(n)
    }
}

fn header_for(e: &Entry, o: &WriteOpts) -> Done {
    let mut name = e.path.clone();
    if e.is_dir {
        name.push('/');
    }
    let mut flags = if name.is_ascii() { 0 } else { 0x800 };
    let mut extra = Vec::new();
    if let (true, Some(m)) = (o.keep_mtime, e.mtime) {
        extra.extend_from_slice(&[0x0a, 0, 32, 0, 0, 0, 0, 0, 1, 0, 24, 0]);
        extra.extend_from_slice(&m.to_le_bytes());
        extra.extend_from_slice(&e.atime.unwrap_or(m).to_le_bytes());
        extra.extend_from_slice(&e.ctime.unwrap_or(m).to_le_bytes());
    }
    let mut aes = None;
    if o.password.is_some() && !e.is_dir {
        flags |= 1;
        let st = match o.zip_enc.to_ascii_uppercase().as_str() {
            "AES128" => 1,
            "AES192" => 2,
            "ZIPCRYPTO" => 0,
            _ => 3,
        };
        if st > 0 {
            aes = Some((2, st, 0));
            // The real method is patched in once it is known.
            extra.extend_from_slice(&[1, 0x99, 7, 0, 2, 0, b'A', b'E', st, 0, 0]);
        }
    }
    let host = if e.mode.is_some() { 3u16 } else { 0 };
    let raw = Raw {
        flags,
        method: 0,
        time: if o.keep_mtime { e.mtime.map_or(0x21 << 16, to_dos) } else { 0x21 << 16 },
        crc: 0,
        pack: 0,
        size: 0,
        offset: 0,
        aes,
        made: host << 8 | 63,
        ext_attr: e.mode.map_or(0, |m| m << 16) | e.attrib.unwrap_or(0) & 0xffff | if e.is_dir { 0x10 } else { 0 },
        extra,
        name: name.into_bytes(),
    };
    Done { raw, comment: e.comment.clone().into_bytes(), version: 20 }
}
fn one(e: &Entry, r: Rd, m: &Meth, o: &WriteOpts, threads: usize, v: &mut Vec<u8>) -> Result<Done> {
    let _ = threads;
    let mut all = Vec::with_capacity(e.size.unwrap_or(0) as usize);
    let mut r = r;
    r.read_to_end(&mut all)?;
    let o1 = WriteOpts { threads: 1, ..o.clone() };
    let d = one_stream(e, &all[..], m, &o1, v)?;
    if d.raw.pack >= d.raw.size && d.raw.method != 0 && d.raw.aes.is_none() || all.is_empty() {
        v.clear();
        return one_stream(e, &all[..], &Meth::Store, &o1, v);
    }
    Ok(d)
}
fn one_stream(e: &Entry, r: impl Read, m: &Meth, o: &WriteOpts, w: &mut (impl Write + ?Sized)) -> Result<Done> {
    let mut d = header_for(e, o);
    let mut src = CrcRead { r, n: 0, h: Default::default() };
    // An empty item is always stored.
    let mut first = [0u8; 1];
    let n = read_full(&mut src, &mut first)?;
    let m = if n == 0 { &Meth::Store } else { m };
    let mut cr = CrcRead { r: io::Cursor::new(first[..n].to_vec()).chain(src), n: 0, h: Default::default() };
    let mut out = CountW::new(w);
    let mut enc = Enc { w: &mut out, a: None, z: None };
    if d.raw.flags & 1 != 0 {
        let pw = o.password.as_ref().unwrap();
        if let Some((_, st, _)) = d.raw.aes {
            let mut salt = vec![0; 4 + 4 * st as usize];
            random(&mut salt)?;
            let a = WzAes::new(pw.as_bytes(), &salt, st);
            enc.w.write_all(&salt)?;
            enc.w.write_all(&a.verify)?;
            enc.a = Some(a);
        } else {
            // Without the CRC up front the check byte comes from the time.
            d.raw.flags |= 8;
            let mut h = [0u8; 12];
            random(&mut h)?;
            h[11] = (d.raw.time >> 8) as u8;
            let mut z = ZipCrypto::new(pw.as_bytes());
            z.enc(&mut h);
            enc.w.write_all(&h)?;
            enc.z = Some(z);
        }
    }
    let (method, fl) = pack(m, &mut cr, &mut enc, o.threads)?;
    if let Some(a) = enc.a.take() {
        let t = hmac::Mac::finalize(a.mac).into_bytes();
        enc.w.write_all(&t[..10])?;
    }
    drop(enc);
    d.raw.crc = cr.h.finalize();
    d.raw.size = cr.n;
    d.raw.pack = out.n;
    d.raw.flags |= fl;
    d.version = match method {
        9 => 21,
        12 => 46,
        14 | 95 | 98 => 63,
        _ => 20,
    };
    if d.raw.flags & 8 != 0 {
        let (c, p, s) = (d.raw.crc, d.raw.pack, d.raw.size);
        out.write_all(b"PK\x07\x08")?;
        out.write_all(&c.to_le_bytes())?;
        if p >= 0xffffffff || s >= 0xffffffff {
            out.write_all(&p.to_le_bytes())?;
            out.write_all(&s.to_le_bytes())?;
        } else {
            out.write_all(&(p as u32).to_le_bytes())?;
            out.write_all(&(s as u32).to_le_bytes())?;
        }
    }
    if d.raw.aes.is_some() {
        d.raw.method = 99;
        d.raw.crc = 0;
        d.version = d.version.max(51);
        d.raw.aes = Some((2, d.raw.aes.unwrap().1, method));
        let n = d.raw.extra.len();
        d.raw.extra[n - 2..].copy_from_slice(&method.to_le_bytes());
    } else {
        d.raw.method = method;
    }
    Ok(d)
}
