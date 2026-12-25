//! rzip, lrzip, pbzx, LZFSE, Mozilla updates, web archives, and what is
//! packed behind programs by PyInstaller and AppImage.
use super::games::Files;
use super::{fs, single};
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzh::lzo1x, lzma_dec::LzmaDecoder, zpaq};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}

// ------------------------------------------------------------- rzip, lrzip

/// Both find repeats at any distance first and pack what is left in two
/// streams: the instructions, and the bytes that did not repeat.
struct Rzip {
    src: Source,
    pos: u64,
    lr: bool,
    props: [u8; 5],
    total: u64,
    md5: bool,
    out: Vec<u8>,
    at: usize,
    done: u64,
    run: Option<Chunk>,
    sum: md5::Md5,
    end: bool,
}
struct Chunk {
    base: u64,
    w: usize,
    /// Of both streams: place of the next block, data, place in it.
    s: [(u64, Vec<u8>, usize); 2],
    most: u64,
    crc: crc32fast::Hasher,
    /// All of this chunk so far, which matches refer to.
    hist: Vec<u8>,
}
fn num(b: &[u8]) -> u64 {
    b.iter().rev().fold(0, |a, x| a << 8 | *x as u64)
}
impl Rzip {
    fn fill(&self, c: &mut Chunk, k: usize) -> Result<()> {
        let head = c.base.checked_add(c.s[k].0).ok_or_else(|| dat("stream"))?;
        let h = self.src.get(head, 1 + 3 * c.w)?;
        let (z, u, next) = (num(&h[1..1 + c.w]), num(&h[1 + c.w..1 + 2 * c.w]), num(&h[1 + 2 * c.w..]));
        let from = head + h.len() as u64;
        check_mem(u.max(z))?;
        if u > 1 << 40 || next != 0 && next <= c.s[k].0 {
            return Err(dat("stream"));
        }
        let b = self.src.get(from, z as usize)?;
        c.most = c.most.max(from + z);
        let inp = |b: Vec<u8>| ByteIn::new(Box::new(io::Cursor::new(b)));
        let n = u as usize;
        let mut o = vec![];
        match (h[0], self.lr) {
            (3, _) => o = b,
            (4, _) => drop(Bzip2Decoder::new(inp(b), 1).take(u).read_to_end(&mut o)?),
            (5, true) => o = lzo1x(&b, n)?,
            (6, true) => drop(LzmaDecoder::new(inp(b), &self.props, Some(u))?.read_to_end(&mut o)?),
            (7, true) => drop(Inflate::new(inp(b.get(2..).unwrap_or(b"").to_vec()), false).take(u).read_to_end(&mut o)?),
            (8, true) => {
                let s: Source = Arc::new(b);
                let mut p = 0;
                while let Some(mut d) = zpaq::next_block(&s, p)? {
                    while d.segment()?.is_some() {
                        o.extend(d.read(n.saturating_sub(o.len()), usize::MAX)?.0);
                    }
                    p = d.inp.pos;
                }
            }
            (t, _) => return unsup(format!("method {t}")),
        }
        if o.len() != n {
            return Err(dat("block"));
        }
        c.s[k] = (next, o, 0);
        Ok(())
    }
    fn grab(&self, c: &mut Chunk, k: usize, n: usize, o: &mut Vec<u8>) -> Result<()> {
        let end = o.len() + n;
        while o.len() < end {
            if c.s[k].2 == c.s[k].1.len() {
                if c.s[k].0 == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
                }
                self.fill(c, k)?;
                if c.s[k].1.is_empty() {
                    return Err(dat("empty block"));
                }
            }
            let (_, d, p) = &mut c.s[k];
            let m = (end - o.len()).min(d.len() - *p);
            o.extend_from_slice(&d[*p..*p + m]);
            *p += m;
        }
        Ok(())
    }
    fn val(&self, c: &mut Chunk, n: usize) -> Result<u64> {
        let mut o = vec![];
        self.grab(c, 0, n, &mut o)?;
        Ok(num(&o))
    }
    fn start(&mut self) -> Result<Option<Chunk>> {
        let more = if self.total > 0 || !self.lr { self.done < self.total } else { self.pos + 16 < self.src.len() };
        if !more {
            return Ok(None);
        }
        let mut w = 4;
        if self.lr {
            let h = self.src.get(self.pos, 2)?;
            w = h[0] as usize;
            if !(1..=8).contains(&w) {
                return Err(dat("chunk"));
            }
            self.pos += 2 + w as u64;
        }
        let base = self.pos;
        let mut c = Chunk { base, w, s: Default::default(), most: base, crc: crc32fast::Hasher::new_with_initial(if self.lr { 0 } else { !0 }), hist: vec![] };
        for k in 0..2 {
            let h = self.src.get(base + (k * (1 + 3 * w)) as u64, 1 + 3 * w)?;
            c.s[k].0 = num(&h[1 + 2 * w..]);
        }
        c.most = base + 2 * (1 + 3 * w as u64);
        Ok(Some(c))
    }
    fn step(&mut self) -> Result<()> {
        use md5::Digest;
        if self.run.is_none() {
            self.run = self.start()?;
            if self.run.is_none() {
                self.end = true;
                if self.md5 && self.src.get(self.pos, 16)? != self.sum.clone().finalize()[..] && !cfg!(r7z_fuzz) {
                    return Err(Error::Crc);
                }
                return Ok(());
            }
        }
        let mut c = self.run.take().unwrap();
        self.out.clear();
        self.at = 0;
        while self.out.len() < 1 << 16 {
            let (t, n) = (self.val(&mut c, 1)?, self.val(&mut c, 2)? as usize);
            if n == 0 {
                let crc = self.val(&mut c, 4)? as u32;
                c.crc.update(&self.out);
                // rzip leaves out the usual inversions.
                let have = c.crc.clone().finalize() ^ if self.lr { 0 } else { !0 };
                if crc != have && !self.md5 && !cfg!(r7z_fuzz) {
                    return Err(Error::Crc);
                }
                self.pos = c.most;
                self.done += self.out.len() as u64;
                self.sum.update(&self.out);
                return Ok(());
            }
            let from = c.hist.len();
            if t == 0 {
                let mut h = std::mem::take(&mut c.hist);
                self.grab(&mut c, 1, n, &mut h)?;
                c.hist = h;
            } else {
                let w = c.w;
                let d = self.val(&mut c, w)?;
                if d == 0 || d > from as u64 {
                    return Err(dat("distance"));
                }
                crate::codec::lz4::repeat(&mut c.hist, d as usize, n);
            }
            if c.hist.len() & 0xffffff < n {
                check_mem(c.hist.len() as u64 * 2)?;
            }
            self.out.extend_from_slice(&c.hist[from..]);
        }
        c.crc.update(&self.out);
        self.done += self.out.len() as u64;
        self.sum.update(&self.out);
        self.run = Some(c);
        Ok(())
    }
}
impl Read for Rzip {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.at == self.out.len() && !self.end && !b.is_empty() {
            self.step()?;
        }
        let n = b.len().min(self.out.len() - self.at);
        b[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
pub fn open_rzip(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 24)?;
    let lr = &h[..4] == b"LRZI";
    if !lr && &h[..4] != b"RZIP" {
        return Err(Error::NotArchive);
    }
    if lr && (h[4] != 0 || h[5] < 6 || h[5] > 12) {
        return unsup(format!("lrzip {}.{}", h[4], h[5]));
    }
    if lr && h[22] != 0 {
        return unsup("encrypted lrzip file");
    }
    // Newer versions made the header shorter and moved its fields.
    if lr && h[5] > 11 {
        return unsup("lrzip 0.12");
    }
    let total = if lr { le64(&h, 6) } else { be32(&h, 6) as u64 };
    let props: [u8; 5] = h[16..21].try_into().unwrap();
    let md5 = lr && h[21] == 1;
    let mut e = Entry::file(single::inner_name(&o.name, &[(".tlrz", ".tar"), (".lrz", ""), (".rz", "")]), total);
    if lr && total == 0 {
        e.size = None;
    }
    Ok(Box::new(single::mk(
        if lr { "lrzip" } else { "rzip" },
        s,
        e,
        "",
        Box::new(move |s| Ok(Box::new(Rzip { src: s.clone(), pos: 24, lr, props, total, md5, out: vec![], at: 0, done: 0, run: None, sum: Default::default(), end: false }))),
    )))
}

// ------------------------------------------------------------ pbzx, LZFSE

struct Pbzx {
    src: Source,
    pos: u64,
    cur: Option<Rd>,
}
impl Read for Pbzx {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some(r) = &mut self.cur {
                let n = r.read(b)?;
                if n > 0 || b.is_empty() {
                    return Ok(n);
                }
                self.cur = None;
            }
            if self.pos + 16 > self.src.len() {
                return Ok(0);
            }
            let h = self.src.get(self.pos, 16)?;
            let (u, n) = (be64(&h, 0), be64(&h, 8));
            self.pos += 16;
            if n > self.src.len() - self.pos {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let s = section(&self.src, self.pos, n);
            self.pos += n;
            self.cur = Some(if s.upto(0, 6)? == [0xfd, b'7', b'z', b'X', b'Z', 0] { Box::new(super::xz::XzReader::new(ByteIn::new(Box::new(s.reader(0, n))))) } else { Box::new(s.reader(0, n.min(u))) });
        }
    }
}
pub fn open_pbzx(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.upto(0, 4)? != b"pbzx" {
        return Err(Error::NotArchive);
    }
    let mut e = Entry::file(single::inner_name(&o.name, &[(".pbzx", "")]), 0);
    e.size = None;
    Ok(Box::new(single::mk("pbzx", s, e, "LZMA2", Box::new(|s| Ok(Box::new(Pbzx { src: s.clone(), pos: 12, cur: None }))))))
}
pub fn open_lzfse(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut e = Entry::file(single::inner_name(&o.name, &[(".lzfse", ""), (".lzvn", "")]), 0);
    e.size = None;
    Ok(Box::new(single::mk(
        "LZFSE",
        s,
        e,
        "LZFSE",
        Box::new(|s| {
            check_mem(s.len())?;
            let mut o = vec![];
            lzfse_rust::decode_bytes(&s.get(0, s.len() as usize)?, &mut o).map_err(|_| dat("LZFSE"))?;
            Ok(Box::new(io::Cursor::new(o)))
        }),
    )))
}

// ------------------------------------------------------------- MAR, WARC

pub fn open_mar(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 8)?;
    let at = be32(&h, 4) as u64;
    if &h[..4] != b"MAR1" || at + 4 > s.len() {
        return Err(Error::NotArchive);
    }
    let n = be32(&s.get(at, 4)?, 0) as usize;
    if n as u64 > s.len() {
        return Err(dat("MAR"));
    }
    let t = s.get(at + 4, n)?;
    let mut f = Files::new("Mar");
    let mut p = 0;
    while p + 13 <= t.len() {
        let (o, l, m) = (be32(&t, p) as u64, be32(&t, p + 4) as u64, be32(&t, p + 8));
        let name = cstr(&t[p + 12..]);
        p += 13 + name.len();
        f.add(&text(name), l, section(&s, o, l)).mode = Some(m & 0o777 | 0o100000);
    }
    f.a.done()
}
pub fn open_warc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut f = Files::new("Warc");
    let mut p = 0u64;
    while p < s.len() {
        let b = s.upto(p, 1 << 16)?;
        let skip = b.iter().take_while(|c| matches!(c, b'\r' | b'\n')).count();
        let b = &b[skip..];
        if b.is_empty() {
            break;
        }
        if !b.starts_with(b"WARC/") {
            return if p == 0 { Err(Error::NotArchive) } else { Err(dat("WARC record")) };
        }
        let e = b.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| dat("WARC record"))?;
        let head = text(&b[..e]);
        let get = |k: &str| head.lines().find_map(|l| l.split_once(':').filter(|x| x.0.eq_ignore_ascii_case(k)).map(|x| x.1.trim().to_string()));
        let mut l = get("Content-Length").and_then(|x| x.parse::<u64>().ok()).ok_or_else(|| dat("WARC record"))?;
        let mut at = p + (skip + e + 4) as u64;
        p = at.checked_add(l).ok_or_else(|| dat("WARC record"))?;
        let ty = get("WARC-Type").unwrap_or_default();
        let uri = get("WARC-Target-URI").unwrap_or_default();
        let uri = uri.trim_matches(['<', '>']);
        let mut name = uri.split_once("://").map_or(uri, |x| x.1).to_string();
        if ty == "response" && uri.starts_with("http") {
            // What the server said comes before the file.
            let b = s.upto(at, l.min(1 << 16) as usize)?;
            let k = b.windows(4).position(|w| w == b"\r\n\r\n").map_or(0, |k| k as u64 + 4);
            at += k;
            l -= k;
        } else if !matches!(&*ty, "resource" | "conversion") {
            name = format!("[{ty}]/{name}");
        }
        if name.is_empty() || name.ends_with('/') {
            name += "index.html";
        }
        let name: String = name.chars().map(|c| if matches!(c, '?' | '*' | ':' | '"' | '<' | '>' | '|') || c < ' ' { '_' } else { c }).collect();
        let x = f.add(&name, l, section(&s, at, l));
        x.mtime = get("WARC-Date").and_then(|d| {
            let v: Vec<u64> = d.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect();
            super::zpaq::date(v.first()? * 10_000_000_000 + v.get(1)? * 100_000_000 + v.get(2)? * 1_000_000 + v.get(3)? * 10_000 + v.get(4)? * 100 + v.get(5)?)
        });
        if f.a.items.len() > 1 << 22 {
            return Err(dat("too many records"));
        }
    }
    f.a.done()
}

// ----------------------------------------------------- PyInstaller, AppImage

/// A Python program packed into one file.
pub fn pyinstaller(s: &Source) -> Option<Box<dyn Archive>> {
    let n = s.len().min(1 << 16);
    let t = s.get(s.len() - n, n as usize).ok()?;
    let k = t.windows(8).rposition(|w| w == b"MEI\x0c\x0b\x0a\x0b\x0e")?;
    let c = t.get(k..k + 24)?;
    // The mark is followed by a file name since version 2.1.
    let size = if t.get(k + 24..k + 88).is_some_and(|x| cstr(x).len() > 5 && cstr(x).is_ascii()) { 88 } else { 24 };
    let end = s.len() - n + k as u64 + size;
    let (len, toc, tl) = (be32(c, 8) as u64, be32(c, 12) as u64, be32(c, 16) as u64);
    let base = end.checked_sub(len)?;
    if toc.checked_add(tl)? > len || tl > 1 << 28 {
        return None;
    }
    let t = s.get(base + toc, tl as usize).ok()?;
    let mut f = Files::new("PyInstaller");
    let mut p = 0;
    while p + 18 < t.len() {
        let l = be32(&t, p) as usize;
        let e = t.get(p..p + l).filter(|_| l >= 19)?;
        p += l;
        let (at, z, u) = (base + be32(e, 4) as u64, be32(e, 8) as u64, be32(e, 12) as u64);
        let mut name = text(cstr(&e[18..]));
        match e[17] {
            b's' | b'm' | b'M' => name += ".pyc",
            b'z' | b'Z' if !name.contains('.') => name += ".pyz",
            b'o' | b'd' => continue, // options, no file
            _ => {}
        }
        let d = section(s, at, z);
        let x = if e[16] != 0 { f.add(&name, u, zlib(d, u)) } else { f.add(&name, z, d) };
        (x.packed, x.method) = (Some(z), if e[16] != 0 { "Deflate" } else { "Copy" }.into());
    }
    if f.a.items.is_empty() { None } else { f.a.done().ok() }
}
fn zlib(s: Source, size: u64) -> Source {
    super::games::packed(&s, 0, s.len(), size)
}
/// The file system behind a Linux program.
pub fn appimage(s: &Source, h: &[u8], o: &OpenOpts) -> Option<Box<dyn Archive>> {
    if !h.starts_with(b"\x7fELF") || h.len() < 64 || h[5] != 1 {
        return None;
    }
    let end = if h[4] == 2 { le64(h, 40).checked_add(le16(h, 58) as u64 * le16(h, 60) as u64)? } else { le32(h, 32) as u64 + le16(h, 46) as u64 * le16(h, 48) as u64 };
    for at in [end, end.next_multiple_of(4096)] {
        if at + 96 > s.len() {
            return None;
        }
        let x = section(s, at, s.len() - at);
        let h = x.upto(0, 4096).ok()?;
        if fs::is_squash(&h) {
            return fs::open_squash(x, o).ok();
        }
        if le32(&h, 1024) == 0xe0f5e1e2 {
            return super::erofs::open(x, o).ok();
        }
    }
    None
}
