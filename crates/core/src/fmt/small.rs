//! Simple containers: ar/deb, cpio, rpm, arj, lzh, ihex, base64, split
//! universal binaries.
use crate::arc::*;
use crate::codec::lzh::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read};
use std::sync::Arc;

fn dec(b: &[u8], radix: u32) -> Option<u64> {
    let s = std::str::from_utf8(b).ok()?.trim_matches([' ', '\0']);
    if s.is_empty() { Some(0) } else { u64::from_str_radix(s, radix).ok() }
}

// -------------------------------------------------------------------- ar

pub fn open_ar(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 8)?;
    let thin = &h == b"!<thin>\n";
    if &h != b"!<arch>\n" && !thin {
        return Err(Error::NotArchive);
    }
    let mut a = Ranges::new("Ar");
    let mut long: Vec<u8> = vec![];
    let mut p = 8u64;
    let mut deb = false;
    let mut seen: std::collections::HashMap<String, u32> = Default::default();
    while p + 60 <= src.len() {
        let h = src.get(p, 60)?;
        if h[58..60] != *b"`\n" {
            return if a.items.is_empty() { Err(Error::NotArchive) } else { data("ar header") };
        }
        let mut size = dec(&h[48..58], 10).ok_or(Error::Data("ar header".into()))?;
        p += 60;
        let raw = text(&h[..16]);
        let raw = raw.trim_end();
        let next = p + if thin && raw != "/" && raw != "//" { 0 } else { size.next_multiple_of(2) };
        let mut at = p;
        let mut name = raw.to_string();
        if raw == "//" {
            long = src.get(p, size.min(1 << 26) as usize)?;
            p = next;
            continue;
        }
        if raw == "/" || raw == "/SYM64/" || raw.starts_with("__.SYMDEF") {
            a.head = b"index".to_vec();
            p = next;
            continue;
        }
        if let Some(n) = raw.strip_prefix("#1/").and_then(|n| n.parse::<u64>().ok()) {
            name = text(cstr(&src.get(p, n.min(4096) as usize)?));
            at += n;
            size = size.checked_sub(n).ok_or(Error::Data("ar header".into()))?;
            if name.starts_with("__.SYMDEF") {
                a.head = b"index".to_vec();
                p = next;
                continue;
            }
        } else if let Some(o) = raw.strip_prefix('/').and_then(|n| n.parse::<usize>().ok()) {
            let r = long.get(o..).unwrap_or(b"");
            let e = r.iter().position(|c| *c == b'\n' || *c == 0).unwrap_or(r.len());
            name = text(&r[..e]);
        }
        name = name.trim_end_matches('/').to_string();
        if a.items.is_empty() && name == "debian-binary" {
            deb = true;
        }
        // Static libraries may repeat member names.
        let c = seen.entry(name.clone()).or_default();
        *c += 1;
        if *c > 1 {
            name = format!("{c}/{name}");
        }
        let mut e = Entry::file(name, size);
        e.mtime = dec(&h[16..28], 10).filter(|t| *t > 0).map(|t| from_unix(t as i64, 0));
        e.mode = dec(&h[40..48], 8).filter(|m| *m > 0).map(|m| m as u32);
        let id = |r: std::ops::Range<usize>| dec(&h[r], 10).unwrap_or(0) as u32;
        let x = [id(28..34), id(34..40), 0, 0, 0].iter().flat_map(|v| v.to_le_bytes()).collect();
        a.raw.insert(a.items.len(), Raw { src: section(&src, at, size), size, code: 0, x });
        a.add(e, if thin { None } else { Some(section(&src, at, size)) });
        p = next;
    }
    if deb {
        a.main = a.items.iter().position(|e| e.path.starts_with("data.tar"));
    }
    a.props.push(("SubType".into(), if deb { "deb" } else { "a" }.into()));
    a.done()
}

// ------------------------------------------------------------------ cpio

pub fn is_cpio(h: &[u8]) -> bool {
    h.starts_with(b"070701") || h.starts_with(b"070702") || h.starts_with(b"070707") || (h.len() > 26 && (le16(h, 0) == 0o070707 || be16(h, 0) == 0o070707) && {
        let n = if le16(h, 0) == 0o070707 { le16(h, 20) } else { be16(h, 20) } as usize;
        n > 0 && n < 4096 && h.get(26 + n - 1) == Some(&0)
    })
}
pub fn open_cpio(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new("Cpio");
    let mut p = 0u64;
    let mut links: std::collections::HashMap<(u64, u64), String> = Default::default();
    let mut kind = "";
    loop {
        let h = src.upto(p, 110)?;
        if h.len() < 26 {
            if a.items.is_empty() {
                return Err(Error::NotArchive);
            }
            break;
        }
        let (ino, mode, nl, mtime, size, nsz, hs, al);
        if h.starts_with(b"07070") && (h[5] == b'1' || h[5] == b'2') && h.len() >= 110 {
            let f = |i: usize| dec(&h[6 + i * 8..14 + i * 8], 16).ok_or(Error::Data("cpio header".into()));
            (ino, mode, nl, mtime, size, nsz) = ((f(0)?, f(7)? << 32 | f(8)?), f(1)?, f(4)?, f(5)?, f(6)?, f(11)?);
            (hs, al) = (110, 4);
            kind = if h[5] == b'1' { "New ASCII" } else { "New CRC" };
        } else if h.starts_with(b"070707") && h.len() >= 76 {
            let f = |a: usize, n: usize| dec(&h[a..a + n], 8).ok_or(Error::Data("cpio header".into()));
            (ino, mode, nl, mtime, nsz, size) = ((f(12, 6)?, f(6, 6)?), f(18, 6)?, f(36, 6)?, f(48, 11)?, f(59, 6)?, f(65, 11)?);
            (hs, al) = (76, 1);
            kind = "Portable ASCII";
        } else if le16(&h, 0) == 0o070707 || be16(&h, 0) == 0o070707 {
            let be = be16(&h, 0) == 0o070707;
            let g = |o: usize| if be { be16(&h, o) } else { le16(&h, o) } as u64;
            (ino, mode, nl, mtime, nsz, size) = ((g(4), g(2)), g(6), g(12), g(16) << 16 | g(18), g(20), g(22) << 16 | g(24));
            (hs, al) = (26, 2);
            kind = "Binary";
        } else {
            if a.items.is_empty() {
                return Err(Error::NotArchive);
            }
            return data("cpio header");
        }
        if nsz == 0 || nsz > 1 << 16 {
            return if a.items.is_empty() { Err(Error::NotArchive) } else { data("cpio header") };
        }
        let name = text(cstr(&src.get(p + hs, nsz as usize)?));
        let d = p + (hs + nsz).next_multiple_of(al);
        p = d.checked_add(size).and_then(|x| x.checked_next_multiple_of(al)).ok_or(Error::Data("cpio header".into()))?;
        if name == "TRAILER!!!" {
            break;
        }
        let mut e = Entry::file(name.trim_start_matches("./").trim_end_matches('/'), size);
        if e.path.is_empty() || e.path == "." {
            continue;
        }
        e.is_dir = mode & 0o170000 == 0o040000;
        e.mode = Some(mode as u32);
        e.mtime = Some(from_unix(mtime as i64, 0));
        if mode & 0o170000 == 0o120000 && size < 1 << 16 {
            e.symlink = Some(text(&src.get(d, size as usize)?));
        }
        if nl > 1 && !e.is_dir {
            // The data comes with the last link; the others are empty.
            if size > 0 {
                let me = e.path.clone();
                let n = a.items.len();
                for (i, x) in a.items.iter_mut().enumerate() {
                    let _ = (i, n);
                    if links.get(&ino) == Some(&x.path) {
                        x.size = Some(size);
                        a.data[i] = Some(section(&src, d, size));
                    }
                }
                let _ = me;
            } else {
                links.entry(ino).or_insert(e.path.clone());
            }
        }
        let s = section(&src, d, size);
        let dir = e.is_dir;
        // Owner, group and device, for a new version of the archive
        let own: [u32; 5] = if al == 4 {
            let f = |i: usize| dec(&h[6 + i * 8..14 + i * 8], 16).unwrap_or(0) as u32;
            [f(2), f(3), f(9), f(10), 0]
        } else if al == 1 {
            let f = |a: usize| dec(&h[a..a + 6], 8).unwrap_or(0) as u32;
            [f(24), f(30), f(42) >> 8, f(42) & 255, 0]
        } else {
            let g = |o: usize| if be16(&h, 0) == 0o070707 { be16(&h, o) } else { le16(&h, o) } as u32;
            [g(8), g(10), g(14) >> 8, g(14) & 255, 0]
        };
        a.raw.insert(a.items.len(), Raw { src: s.clone(), size, code: 0, x: own.iter().flat_map(|v| v.to_le_bytes()).collect() });
        a.add(e, if dir { None } else { Some(s) });
    }
    a.props.push(("SubType".into(), kind.into()));
    a.done()
}

// ------------------------------------------------------------------- rpm

pub fn open_rpm(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.get(0, 4)? != [0xed, 0xab, 0xee, 0xdb] {
        return Err(Error::NotArchive);
    }
    let mut p = 96u64;
    let mut tags: Vec<(u32, String)> = vec![];
    let mut mtime = None;
    for pass in 0..2 {
        let h = src.get(p, 16)?;
        if h[..4] != [0x8e, 0xad, 0xe8, 1] {
            return data("RPM header");
        }
        let (n, sz) = (be32(&h, 8) as u64, be32(&h, 12) as u64);
        let end = p + 16 + n * 16 + sz;
        if pass == 1 && n < 1 << 16 && sz < 1 << 26 {
            let ix = src.get(p + 16, n as usize * 16)?;
            let st = src.get(p + 16 + n * 16, sz as usize)?;
            for e in ix.chunks(16) {
                let (t, ty, o) = (be32(e, 0), be32(e, 4), be32(e, 8) as usize);
                if ty == 6 || ty == 9 {
                    tags.push((t, text(cstr(st.get(o..).unwrap_or(b"")))));
                } else if t == 1006 && ty == 4 {
                    mtime = Some(from_unix(be32(&st, o) as i64, 0));
                }
            }
        }
        p = if pass == 0 { end.next_multiple_of(8) } else { end };
    }
    let g = |t: u32| tags.iter().find(|x| x.0 == t).map_or("", |x| &x.1);
    let m = src.upto(p, 6)?;
    let ext = match &m[..] {
        [0x1f, 0x8b, ..] => ".gz",
        [b'B', b'Z', ..] => ".bz2",
        [0xfd, b'7', ..] => ".xz",
        [0x28, 0xb5, ..] => ".zst",
        [0x5d, ..] => ".lzma",
        _ => "",
    };
    let mut a = Ranges::new("Rpm");
    let f = if g(1124).is_empty() { "cpio" } else { g(1124) };
    let mut e = Entry::file(format!("{}-{}-{}.{}.{f}{ext}", g(1000), g(1001), g(1002), g(1022)), src.len().saturating_sub(p));
    e.mtime = mtime;
    a.add(e, Some(section(&src, p, src.len().saturating_sub(p))));
    a.main = Some(0);
    for (t, n) in [(1000, "Name"), (1001, "Version"), (1002, "Release"), (1022, "CPU"), (1004, "Summary"), (1014, "License")] {
        if !g(t).is_empty() {
            a.props.push((n.into(), g(t).into()));
        }
    }
    a.done()
}

// ------------------------------------------------------------ arj and lzh

enum Pk {
    Store,
    Lzh(u32),
    Lh1,
    Arj4,
    No(String),
}
pub struct Packed {
    kind: &'static str,
    items: Vec<Entry>,
    data: Vec<(Source, Pk, Chk)>,
    props: Vec<(String, String)>,
    warn: Vec<String>,
}
#[derive(Clone, Copy)]
enum Chk {
    None,
    Crc32(u32),
    Crc16(u16),
}
impl Archive for Packed {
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
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (s, p, c) = &self.data[i];
        let e = &self.items[i];
        if e.encrypted {
            return unsup(format!("{} encryption", self.kind));
        }
        let n = e.size.unwrap_or(0);
        let r: Rd = Box::new(s.reader(0, s.len()));
        let r: Rd = match p {
            Pk::Store => r,
            Pk::Lzh(b) => Box::new(Lzh::new(r, *b, n)),
            Pk::Lh1 => Box::new(Lh1::new(r, n)),
            Pk::Arj4 => Box::new(Arj4::new(r, n)),
            Pk::No(m) => return unsup(m.clone()),
        };
        let r = Exact { r, left: n };
        Ok(match *c {
            Chk::None => Box::new(r),
            Chk::Crc32(c) => Box::new(CrcCheck::new(r, Some(c))),
            Chk::Crc16(c) => Box::new(Crc16Check { r, c: 0, want: Some(c) }),
        })
    }
}
pub(crate) fn crc16(mut c: u16, b: &[u8]) -> u16 {
    static T: std::sync::OnceLock<[u16; 256]> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        std::array::from_fn(|i| {
            let mut r = i as u16;
            for _ in 0..8 {
                r = r >> 1 ^ (0xA001 & 0u16.wrapping_sub(r & 1));
            }
            r
        })
    });
    for &x in b {
        c = c >> 8 ^ t[(c as u8 ^ x) as usize];
    }
    c
}
struct Crc16Check<R> {
    r: R,
    c: u16,
    want: Option<u16>,
}
impl<R: Read> Read for Crc16Check<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.c = crc16(self.c, &b[..n]);
        if n == 0 && !b.is_empty() && self.want.take().map_or(false, |w| w != self.c) {
            return Err(Error::Crc.into());
        }
        Ok(n)
    }
}

pub fn is_arj(h: &[u8]) -> bool {
    h.len() > 40 && h[0] == 0x60 && h[1] == 0xea && (30..=2600).contains(&le16(h, 2)) && h[4] >= 30 && h[10] == 2
}
pub fn open_arj(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_arj(&src.upto(0, 64)?) {
        return Err(Error::NotArchive);
    }
    let mut a = Packed { kind: "Arj", items: vec![], data: vec![], props: vec![], warn: vec![] };
    let mut p = 0u64;
    let mut first = true;
    loop {
        let h = src.upto(p, 4)?;
        if h.len() < 4 || h[..2] != [0x60, 0xea] {
            a.warn.push("Unexpected end of archive".into());
            break;
        }
        let n = le16(&h, 2) as usize;
        if n == 0 {
            break;
        }
        let b = src.get(p + 4, n + 4)?;
        if !same(crc32fast::hash(&b[..n]), le32(&b, n)) {
            return data("ARJ header");
        }
        p += 8 + n as u64;
        loop {
            let x = le16(&src.get(p, 2)?, 0) as u64;
            p += 2;
            if x == 0 {
                break;
            }
            p += x + 4;
        }
        if n < 30 {
            return data("ARJ header");
        }
        let fs = b[0] as usize;
        let mut nm = b.get(fs..n).unwrap_or(b"").splitn(3, |c| *c == 0);
        let name = nm.next().unwrap_or(b"");
        let comment = nm.next().unwrap_or(b"");
        let host = b[3];
        if first {
            first = false;
            a.props.push(("Archive name".into(), text(name)));
            if !comment.is_empty() {
                a.props.push(("Comment".into(), text(comment)));
            }
            continue;
        }
        let (fl, m, ty) = (b[4], b[5], b[6]);
        let (pk, sz) = (le32(&b, 12) as u64, le32(&b, 16) as u64);
        let mut e = Entry::file(text(name).replace('\\', "/"), sz);
        e.is_dir = ty == 3;
        e.packed = Some(pk);
        let t = le32(&b, 8);
        e.mtime = Some(if host == 2 || host == 8 { from_unix(t as i64, 0) } else { from_dos(t) });
        e.crc = Some(le32(&b, 20));
        let mode = le16(&b, 26) as u32;
        if host == 2 {
            e.mode = Some(mode & 0o7777 | if e.is_dir { 0o040000 } else { 0o100000 });
        } else {
            e.attrib = Some(mode & 0x3f);
        }
        e.encrypted = fl & 1 != 0;
        e.method = format!("{m}");
        e.comment = text(comment);
        let k = match m {
            0 => Pk::Store,
            1..=3 => Pk::Lzh(if m == 3 { 15 } else { 15 }),
            4 => Pk::Arj4,
            _ => Pk::No(format!("ARJ method {m}")),
        };
        if ty <= 1 || ty == 3 {
            let c = e.crc.unwrap();
            a.items.push(e);
            a.data.push((section(&src, p, pk), k, Chk::Crc32(c)));
        }
        p += pk;
    }
    Ok(Box::new(a))
}

pub fn is_lzh(h: &[u8]) -> bool {
    h.len() > 22 && h[2] == b'-' && h[3] == b'l' && matches!(h[4], b'h' | b'z') && h[6] == b'-' && h[20] <= 3
}
pub fn open_lzh(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_lzh(&src.upto(0, 64)?) {
        return Err(Error::NotArchive);
    }
    let mut a = Packed { kind: "Lzh", items: vec![], data: vec![], props: vec![], warn: vec![] };
    let mut p = 0u64;
    loop {
        let h = src.upto(p, 32)?;
        if h.first().map_or(true, |x| *x == 0) && !(h.len() > 20 && is_lzh(&h) && h[20] == 2) || h.len() < 22 {
            break;
        }
        if !is_lzh(&h) {
            a.warn.push("There are some data after the end of the payload data".into());
            break;
        }
        let lvl = h[20];
        let meth = [h[4], h[5]];
        let mut pk = le32(&h, 7) as u64;
        let sz = le32(&h, 11) as u64;
        let t = le32(&h, 15);
        let mut name = String::new();
        let mut dir = String::new();
        let mut e = Entry::file("", sz);
        let crc;
        let mut ext = 0u64; // offset of the next extended header size
        let mut start;
        let mut wide = 2;
        match lvl {
            0 | 1 => {
                let hs = h[0] as usize + 2;
                let b = src.get(p, hs)?;
                if b[2..].iter().fold(0u8, |a, x| a.wrapping_add(*x)) != b[1] {
                    return data("LZH header");
                }
                let nl = b[21] as usize;
                name = text(b.get(22..22 + nl).ok_or(Error::Data("LZH header".into()))?);
                crc = le16(&b, 22 + nl);
                e.mtime = Some(from_dos(t.rotate_left(0)));
                start = p + hs as u64;
                if lvl == 1 {
                    ext = start - 2;
                }
            }
            2 => {
                crc = le16(&h, 21);
                e.mtime = Some(from_unix(t as i64, 0));
                start = p + le16(&h, 0) as u64;
                ext = p + 24;
            }
            _ => {
                crc = le16(&h, 21);
                e.mtime = Some(from_unix(t as i64, 0));
                start = p + le32(&h, 24) as u64;
                ext = p + 28;
                wide = 4;
            }
        }
        if ext > 0 {
            loop {
                let s = src.get(ext, wide)?;
                let n = if wide == 4 { le32(&s, 0) as usize } else { le16(&s, 0) as usize };
                ext += wide as u64;
                if n == 0 {
                    break;
                }
                if n < wide + 1 || n > 1 << 16 {
                    return data("LZH header");
                }
                if lvl == 1 {
                    pk = pk.checked_sub(n as u64).ok_or(Error::Data("LZH header".into()))?;
                    start += n as u64;
                }
                let x = src.get(ext, n - wide)?;
                let d = &x[1..];
                match x[0] {
                    1 => name = text(d),
                    2 => dir = text(&d.iter().map(|c| if *c == 0xff { b'/' } else { *c }).collect::<Vec<_>>()),
                    0x40 if d.len() >= 2 => e.attrib = Some(le16(d, 0) as u32 & 0x3f),
                    0x41 if d.len() >= 24 => {
                        e.ctime = Some(le64(d, 0));
                        e.mtime = Some(le64(d, 8));
                        e.atime = Some(le64(d, 16));
                    }
                    0x50 if d.len() >= 2 => e.mode = Some(le16(d, 0) as u32),
                    0x54 if d.len() >= 4 => e.mtime = Some(from_unix(le32(d, 0) as i64, 0)),
                    _ => {}
                }
                ext += (n - wide) as u64;
            }
        }
        let mut path = format!("{}{}{}", dir, if dir.is_empty() || dir.ends_with('/') { "" } else { "/" }, name).replace('\\', "/");
        e.is_dir = &meth == b"hd";
        if let Some((n, t)) = path.clone().split_once('|') {
            path = n.to_string();
            e.symlink = Some(t.to_string());
            e.is_dir = false;
        }
        e.path = path.trim_matches('/').to_string();
        e.packed = Some(pk);
        e.method = format!("-l{}{}-", meth[0] as char, meth[1] as char);
        let k = match &meth {
            b"h0" | b"z4" | b"hd" => Pk::Store,
            b"h1" => Pk::Lh1,
            b"h4" => Pk::Lzh(12),
            b"h5" => Pk::Lzh(13),
            b"h6" => Pk::Lzh(15),
            b"h7" => Pk::Lzh(16),
            b"hx" => Pk::Lzh(19),
            _ => Pk::No(e.method.clone()),
        };
        let link = e.symlink.is_some();
        a.items.push(e);
        a.data.push((section(&src, start, pk), k, if link { Chk::None } else { Chk::Crc16(crc) }));
        p = start.checked_add(pk).filter(|n| *n > p).ok_or(Error::Data("LZH header".into()))?;
    }
    Ok(Box::new(a))
}

// ------------------------------------------------------------------ text

pub fn is_ihex(h: &[u8]) -> bool {
    h.len() > 11 && h[0] == b':' && h[1..11].iter().all(u8::is_ascii_hexdigit) && ihex_line(h.split(|c| *c == b'\n').next().unwrap()).is_some()
}
fn ihex_line(l: &[u8]) -> Option<(u8, u16, Vec<u8>)> {
    let l = l.strip_prefix(b":")?;
    let l = l.strip_suffix(b"\r").unwrap_or(l);
    if l.len() % 2 != 0 {
        return None;
    }
    let b: Option<Vec<u8>> = l.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect();
    let b = b?;
    if b.len() < 5 || b.len() != b[0] as usize + 5 || b.iter().fold(0u8, |a, x| a.wrapping_add(*x)) != 0 {
        return None;
    }
    Some((b[3], be16(&b, 1), b[4..b.len() - 1].to_vec()))
}
pub fn open_ihex(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.len() > 1 << 28 {
        return Err(Error::NotArchive);
    }
    let t = src.get(0, src.len() as usize)?;
    let mut blocks: Vec<(u32, Vec<u8>)> = vec![];
    let mut base = 0u32;
    for l in t.split(|c| *c == b'\n') {
        if l.iter().all(|c| c.is_ascii_whitespace()) {
            continue;
        }
        let (ty, a, d) = ihex_line(l).ok_or(if blocks.is_empty() { Error::NotArchive } else { Error::Data("IHex".into()) })?;
        match ty {
            0 => {
                let at = base.wrapping_add(a as u32);
                match blocks.last_mut().filter(|b| b.0 as u64 + b.1.len() as u64 == at as u64) {
                    Some(b) => b.1.extend(d),
                    None => blocks.push((at, d)),
                }
            }
            1 => break,
            2 => base = (be16(&d, 0) as u32) << 4,
            4 => base = (be16(&d, 0) as u32) << 16,
            _ => {}
        }
    }
    let mut a = Ranges::new("IHex");
    for (o, b) in blocks {
        a.add(Entry::file(format!("{o:08X}"), b.len() as u64), Some(Arc::new(b)));
    }
    a.done()
}
pub fn open_base64(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.len() > 1 << 30 {
        return Err(Error::NotArchive);
    }
    let t = src.get(0, src.len() as usize)?;
    let mut out = Vec::with_capacity(t.len() / 4 * 3);
    let (mut acc, mut n, mut pad) = (0u32, 0, 0);
    for c in t {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            c if c.is_ascii_whitespace() => continue,
            _ => return Err(Error::NotArchive),
        };
        if pad > 0 {
            return Err(Error::NotArchive);
        }
        acc = acc << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((acc >> n) as u8);
        }
    }
    let mut a = Ranges::new("Base64");
    a.add(Entry::file(super::single::inner_name(&o.name, &[(".b64", ""), (".base64", "")]), out.len() as u64), Some(Arc::new(out)));
    a.main = Some(0);
    a.done()
}

/// Mach-O universal binaries.
pub fn is_mub(h: &[u8]) -> bool {
    // Java classes share the magic but have a large "architecture count".
    be32(h, 0) == 0xcafebabe && (1..=20).contains(&be32(h, 4)) || be32(h, 0) == 0xcafebabf && (1..=20).contains(&be32(h, 4))
}
pub fn open_mub(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 8 + 32 * 20)?;
    if !is_mub(&h) {
        return Err(Error::NotArchive);
    }
    let w = h[3] == 0xbf;
    let mut a = Ranges::new("Mub");
    for i in 0..be32(&h, 4) as usize {
        let e = 8 + i * if w { 32 } else { 20 };
        let (o, n) = if w { (be64(&h, e + 8), be64(&h, e + 16)) } else { (be32(&h, e + 8) as u64, be32(&h, e + 12) as u64) };
        let cpu = be32(&h, e);
        let sub = be32(&h, e + 4) & 0xffffff;
        let name = match cpu {
            7 => "x86".into(),
            0x01000007 => "x64".into(),
            12 => format!("arm-{sub}"),
            0x0100000c => if sub == 2 { "arm64e".into() } else { "arm64".into() },
            18 => "ppc".into(),
            0x01000012 => "ppc64".into(),
            c => format!("cpu{c:X}-{sub}"),
        };
        a.add(Entry::file(name, n), Some(section(&src, o, n)));
    }
    a.done()
}
