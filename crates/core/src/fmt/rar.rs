//! RAR 1.5 - 7 archives (reading only).
use crate::arc::*;
use crate::codec::rar::{Rar, Ver};
use crate::crypto::*;
use crate::error::*;
use crate::hash::Blake2sp;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read};

const SIG4: &[u8] = b"Rar!\x1a\x07\0";
const SIG5: &[u8] = b"Rar!\x1a\x07\x01\0";

#[derive(Clone)]
enum Enc {
    None,
    Old,
    V3(Option<[u8; 8]>),
    V5 { lg: u32, salt: [u8; 16], iv: [u8; 16], check: Option<[u8; 8]>, mac: bool },
}
struct Item {
    parts: Vec<Source>,
    method: u8, // 0 = store
    ver: u32,
    dict: u64,
    solid: bool,
    enc: Enc,
    crc: Option<u32>,
    blake: Option<[u8; 32]>,
    /// Continues in the next volume that we do not have.
    broken: bool,
}
pub struct RarArc {
    items: Vec<Entry>,
    data: Vec<Item>,
    kind: &'static str,
    opts: OpenOpts,
    solid: bool,
    comment: Vec<u8>,
    warn: Vec<String>,
    volumes: usize,
    phys: u64,
    head_enc: bool,
}

pub fn is_rar(h: &[u8]) -> bool {
    h.starts_with(SIG4) || h.starts_with(SIG5)
}
/// `x.part1.rar` -> `x.part2.rar`; `x.rar` -> `x.r00` -> `x.r01`.
fn next_name(n: &str, new_style: bool) -> Option<String> {
    let b = n.as_bytes();
    if new_style {
        let stem = &n[..n.rfind('.')?];
        let e = stem.trim_end_matches(|c: char| !c.is_ascii_digit()).len();
        let s = stem[..e].rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
        if s == e {
            return None;
        }
        let v: u64 = n[s..e].parse().ok()?;
        return Some(format!("{}{:0w$}{}", &n[..s], v + 1, &n[e..], w = e - s));
    }
    let dot = n.rfind('.')?;
    let ext = &n[dot + 1..];
    if ext.len() == 3 && b[dot + 2..].iter().all(|c| c.is_ascii_digit()) {
        let v: u32 = ext[1..].parse().ok()?;
        let c = ext.as_bytes()[0];
        return Some(if v < 99 { format!("{}.{}{:02}", &n[..dot], c as char, v + 1) } else { format!("{}.{}00", &n[..dot], (c + 1) as char) });
    }
    Some(format!("{}.{}00", &n[..dot], if ext.starts_with('R') { 'R' } else { 'r' }))
}

/// Header bytes, decrypted if the archive hides them.
struct Head {
    src: Source,
    pos: u64,
    key: Option<HeadKey>,
}
enum HeadKey {
    V3(String),
    V5([u8; 32]),
}
impl Head {
    /// Reads `n` bytes of the current header (from its start), returns them
    /// and how many file bytes the full header occupies.
    fn read(&self, cache: &mut Option<(u64, CbcDec, Vec<u8>, u64)>, n: usize) -> Result<Vec<u8>> {
        let Some(k) = &self.key else { return Ok(self.src.upto(self.pos, n)?) };
        if cache.as_ref().map_or(true, |c| c.0 != self.pos) {
            let (d, at) = match k {
                HeadKey::V3(p) => {
                    let s = self.src.get(self.pos, 8)?;
                    let (k, iv) = rar3_key(p, Some(&s));
                    (CbcDec::new(&k, &iv), self.pos + 8)
                }
                HeadKey::V5(k) => {
                    let iv: [u8; 16] = self.src.get(self.pos, 16)?.try_into().unwrap();
                    (CbcDec::new(k, &iv), self.pos + 16)
                }
            };
            *cache = Some((self.pos, d, vec![], at));
        }
        let c = cache.as_mut().unwrap();
        while c.2.len() < n {
            let want = (n - c.2.len()).next_multiple_of(16);
            let mut b = self.src.get(c.3, want)?;
            c.1.run(&mut b);
            c.3 += want as u64;
            c.2.extend(b);
        }
        Ok(c.2[..n].to_vec())
    }
    fn size(&self, n: usize) -> u64 {
        match &self.key {
            None => n as u64,
            Some(HeadKey::V3(_)) => 8 + n.next_multiple_of(16) as u64,
            Some(HeadKey::V5(_)) => 16 + n.next_multiple_of(16) as u64,
        }
    }
}
fn vint(b: &[u8], p: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    for i in 0..10 {
        let x = *b.get(*p).ok_or(Error::Data("RAR header".into()))?;
        *p += 1;
        v |= (x as u64 & 0x7f).checked_shl(7 * i).unwrap_or(0);
        if x & 0x80 == 0 {
            return Ok(v);
        }
    }
    data("RAR header")
}
fn unicode_name(b: &[u8]) -> String {
    let z = b.iter().position(|&c| c == 0);
    let Some(z) = z else { return String::from_utf8(b.to_vec()).unwrap_or_else(|_| cp437(b)) };
    let (asc, e) = (&b[..z], &b[z + 1..]);
    if e.is_empty() {
        return cp437(asc);
    }
    let hi = (e[0] as u16) << 8;
    let mut out: Vec<u16> = Vec::new();
    let (mut p, mut fl, mut bits) = (1, 0u8, 0);
    while p < e.len() && out.len() < 1024 {
        if bits == 0 {
            fl = e[p];
            p += 1;
            bits = 8;
        }
        bits -= 2;
        let g = |i: usize| e.get(i).copied().unwrap_or(0) as u16;
        match fl >> bits & 3 {
            0 => {
                out.push(g(p));
                p += 1;
            }
            1 => {
                out.push(g(p) | hi);
                p += 1;
            }
            2 => {
                out.push(g(p) | g(p + 1) << 8);
                p += 2;
            }
            _ => {
                let n = g(p);
                p += 1;
                let (add, h) = if n & 0x80 != 0 {
                    p += 1;
                    (g(p - 1), hi)
                } else {
                    (0, 0)
                };
                for _ in 0..(n & 0x7f) + 2 {
                    let c = asc.get(out.len()).copied().unwrap_or(0) as u16;
                    out.push((c.wrapping_add(add) & 0xff) | h);
                }
            }
        }
    }
    String::from_utf16_lossy(&out)
}

impl RarArc {
    pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
        Self::open_at(src, 0, o)
    }
    pub fn open_at(src: Source, base: u64, o: &OpenOpts) -> Result<Box<dyn Archive>> {
        let h = src.upto(base, 8)?;
        let v5 = h.starts_with(SIG5);
        if !v5 && !h.starts_with(SIG4) {
            return Err(Error::NotArchive);
        }
        let mut a = RarArc {
            items: vec![],
            data: vec![],
            kind: if v5 { "Rar5" } else { "Rar" },
            opts: o.clone(),
            solid: false,
            comment: vec![],
            warn: vec![],
            volumes: 1,
            phys: 0,
            head_enc: false,
        };
        let mut cur = src;
        let mut at = base;
        let mut name = o.name.clone();
        loop {
            // Some(new naming style) when more volumes follow.
            let more = if v5 { a.volume5(&cur, at)? } else { a.volume4(&cur, at)? };
            let Some(style) = more else { break };
            let Some(n) = next_name(&name, style) else { break };
            let Some(s) = (o.volumes)(&n) else {
                a.warn.push(format!("Missing volume : {n}"));
                if let Some(d) = a.data.last_mut().filter(|d| d.broken) {
                    d.broken = true;
                }
                break;
            };
            let h = s.upto(0, 8)?;
            if !h.starts_with(if v5 { SIG5 } else { SIG4 }) {
                a.warn.push(format!("Not a RAR volume : {n}"));
                break;
            }
            a.volumes += 1;
            cur = s;
            at = 0;
            name = n;
        }
        Ok(Box::new(a))
    }
    fn add_part(&mut self, e: Entry, it: Item, before: bool) {
        if before {
            if let (Some(l), Some(le)) = (self.data.last_mut(), self.items.last_mut()) {
                if l.broken && le.path == e.path {
                    l.parts.extend(it.parts);
                    l.broken = it.broken;
                    // The last part has the checksum of the whole file.
                    l.crc = it.crc;
                    l.blake = it.blake;
                    le.crc = e.crc;
                    le.packed = Some(le.packed.unwrap_or(0) + e.packed.unwrap_or(0));
                    return;
                }
            }
            self.warn.push(format!("The first volume is missing for {}", e.path));
        }
        self.items.push(e);
        self.data.push(it);
    }

    fn volume4(&mut self, src: &Source, base: u64) -> Result<Option<bool>> {
        let mut h = Head { src: src.clone(), pos: base + 7, key: None };
        let mut cache = None;
        let (mut vol, mut style) = (false, false);
        let mut first = true;
        let mut split = false;
        loop {
            self.phys = h.pos;
            let b = match h.read(&mut cache, 7) {
                Ok(b) if b.len() == 7 => b,
                _ => break,
            };
            let (ty, fl, size) = (b[2], le16(&b, 3), le16(&b, 5) as usize);
            let enc_err = |h: &Head| if h.key.is_some() { Error::WrongPassword } else { Error::Data("RAR header".into()) };
            if size < 7 || !(0x72..=0x7b).contains(&ty) {
                if first || h.key.is_some() {
                    return Err(enc_err(&h));
                }
                self.warn.push("Headers Error".into());
                break;
            }
            let b = h.read(&mut cache, size)?;
            if b.len() < size {
                self.warn.push("Unexpected end of archive".into());
                break;
            }
            if ty != 0x72 && !same(crc32fast::hash(&b[2..size]) & 0xffff, le16(&b, 0) as u32) && !(ty == 0x74 && fl & 8 != 0) {
                if first || h.key.is_some() {
                    return Err(enc_err(&h));
                }
                self.warn.push("Headers Error".into());
                break;
            }
            first = false;
            let mut add = if fl & 0x8000 != 0 { le32(&b, 7) as u64 } else { 0 };
            let next = h.pos + h.size(size);
            match ty {
                0x73 => {
                    vol = fl & 1 != 0;
                    style = fl & 0x10 != 0;
                    self.solid |= fl & 8 != 0;
                    if fl & 0x80 != 0 {
                        self.head_enc = true;
                        h.key = Some(HeadKey::V3(self.opts.pw()?));
                    }
                    add = 0;
                }
                0x74 | 0x7a => {
                    if size < 32 {
                        return data("RAR header");
                    }
                    let mut pack = le32(&b, 7) as u64;
                    let mut unp = le32(&b, 11) as u64;
                    let mut p = 32;
                    if fl & 0x100 != 0 {
                        pack |= (le32(&b, 32) as u64) << 32;
                        unp |= (le32(&b, 36) as u64) << 32;
                        p = 40;
                    }
                    add = pack;
                    let nl = le16(&b, 26) as usize;
                    let nb = b.get(p..p + nl).ok_or(Error::Data("RAR header".into()))?;
                    p += nl;
                    let mut salt = None;
                    if fl & 0x400 != 0 {
                        salt = b.get(p..p + 8).map(|s| s.try_into().unwrap());
                        p += 8;
                    }
                    let host = b[15];
                    let mut e = Entry { path: if fl & 0x200 != 0 { unicode_name(nb) } else { text(nb) }, ..Default::default() };
                    e.path = e.path.replace('\\', "/").trim_end_matches('/').into();
                    e.is_dir = fl & 0xe0 == 0xe0;
                    let ver = b[24] as u32;
                    if ver < 20 && b[28] & 0x10 != 0 {
                        e.is_dir = true;
                    }
                    e.size = Some(unp);
                    e.packed = Some(pack);
                    e.crc = Some(le32(&b, 16));
                    let at = le32(&b, 28);
                    if host == 3 || host == 5 {
                        e.mode = Some(at & 0xffff);
                    } else {
                        e.attrib = Some(at & 0x7fff);
                    }
                    let mut t = [Some(from_dos(le32(&b, 20))), None, None];
                    if fl & 0x1000 != 0 && p + 2 <= size {
                        let f = le16(&b, p);
                        p += 2;
                        for (i, x) in t.iter_mut().enumerate() {
                            let r = f >> (12 - 4 * i) & 15;
                            if r & 8 == 0 {
                                continue;
                            }
                            if i > 0 {
                                *x = Some(from_dos(le32(&b, p)));
                                p += 4;
                            }
                            let n = (r & 3) as usize;
                            let mut v = 0u64;
                            for j in 0..n {
                                v |= (*b.get(p + j).unwrap_or(&0) as u64) << ((j + 3 - n) * 8);
                            }
                            p += n;
                            if r & 4 != 0 {
                                v += 10_000_000;
                            }
                            *x = x.map(|x| x + v);
                        }
                    }
                    [e.mtime, e.ctime, e.atime] = t;
                    let m = b[25];
                    e.encrypted = fl & 4 != 0;
                    let dict = 0x10000u64 << (fl >> 5 & 7);
                    e.method = format!("m{}:{}k v{ver}", m.wrapping_sub(0x30), dict >> 10);
                    let it = Item {
                        parts: vec![section(src, next, pack)],
                        method: m.wrapping_sub(0x30),
                        ver,
                        dict,
                        solid: if ver < 20 { self.solid } else { fl & 0x10 != 0 },
                        enc: if fl & 4 == 0 {
                            Enc::None
                        } else if ver >= 29 {
                            Enc::V3(salt)
                        } else {
                            Enc::Old
                        },
                        crc: e.crc,
                        blake: None,
                        broken: fl & 2 != 0,
                    };
                    split = fl & 2 != 0;
                    if ty == 0x74 {
                        self.add_part(e, it, fl & 1 != 0);
                    } else {
                        if e.path == "CMT" && fl & 4 == 0 {
                            let mut r = Rar::new();
                            if r.start(Box::new(it.parts[0].reader(0, pack)), unp, 0, false, Ver::V3).is_ok() && m != 0x30 {
                                let _ = r.take(1 << 20).read_to_end(&mut self.comment);
                            } else if m == 0x30 {
                                self.comment = it.parts[0].upto(0, 1 << 20)?;
                            }
                        }
                        split = false;
                    }
                }
                0x7b => {
                    self.phys = next;
                    return Ok(if fl & 1 != 0 { Some(style) } else { None });
                }
                _ => {}
            }
            h.pos = next.checked_add(add).ok_or(Error::Data("RAR header".into()))?;
            if h.pos > src.len() {
                self.warn.push("Unexpected end of archive".into());
                break;
            }
        }
        Ok(if vol && split { Some(style) } else { None })
    }

    fn volume5(&mut self, src: &Source, base: u64) -> Result<Option<bool>> {
        let mut h = Head { src: src.clone(), pos: base + 8, key: None };
        let mut cache = None;
        let mut first = true;
        loop {
            self.phys = h.pos;
            let b = h.read(&mut cache, 7).unwrap_or_default();
            if b.len() < 7 {
                break;
            }
            let mut p = 4;
            let r = vint(&b, &mut p);
            let hs = r.unwrap_or(0) as usize;
            let total = p + hs;
            let good = hs > 0 && hs <= 1 << 21;
            let b = if good { h.read(&mut cache, total).unwrap_or_default() } else { vec![] };
            if b.len() < total || !good || !same(crc32fast::hash(&b[4..]), le32(&b, 0)) {
                if h.key.is_some() {
                    return Err(Error::WrongPassword);
                }
                if first {
                    return data("RAR header");
                }
                self.warn.push("Headers Error".into());
                break;
            }
            first = false;
            let ty = vint(&b, &mut p)?;
            let fl = vint(&b, &mut p)?;
            let xs = if fl & 1 != 0 { vint(&b, &mut p)? as usize } else { 0 };
            let ds = if fl & 2 != 0 { vint(&b, &mut p)? } else { 0 };
            let next = h.pos + h.size(total);
            let end = total.checked_sub(xs).ok_or(Error::Data("RAR header".into()))?;
            match ty {
                1 => {
                    let af = vint(&b, &mut p)?;
                    self.solid |= af & 4 != 0;
                }
                2 | 3 => {
                    let ff = vint(&b, &mut p)?;
                    let unp = vint(&b, &mut p)?;
                    let attr = vint(&b, &mut p)?;
                    let mut e = Entry::default();
                    if ff & 2 != 0 {
                        e.mtime = Some(from_unix(le32(&b, p) as i64, 0));
                        p += 4;
                    }
                    if ff & 4 != 0 {
                        e.crc = Some(le32(&b, p));
                        p += 4;
                    }
                    let ci = vint(&b, &mut p)?;
                    let host = vint(&b, &mut p)?;
                    let nl = vint(&b, &mut p)? as usize;
                    let nb = b.get(p..p.saturating_add(nl)).filter(|_| p + nl <= end).ok_or(Error::Data("RAR header".into()))?;
                    e.path = String::from_utf8_lossy(nb).trim_end_matches('/').to_string();
                    e.is_dir = ff & 1 != 0;
                    e.size = if ff & 8 != 0 { None } else { Some(unp) };
                    e.packed = Some(ds);
                    if host == 1 {
                        e.mode = Some(attr as u32);
                    } else {
                        e.attrib = Some(attr as u32 & 0x7fff);
                    }
                    let algo = ci & 63;
                    let mut dict = (128u64 << 10) << (ci >> 10 & if algo == 0 { 15 } else { 31 });
                    if algo == 1 {
                        dict += dict / 32 * (ci >> 15 & 31);
                    }
                    let method = (ci >> 7 & 7) as u8;
                    let mut enc = Enc::None;
                    let mut blake = None;
                    let mut x = end;
                    while x < total {
                        let n = vint(&b, &mut x)? as usize;
                        let e2 = x.checked_add(n).filter(|e| *e <= total).ok_or(Error::Data("RAR header".into()))?;
                        let r = &b[..e2];
                        let t = vint(r, &mut x)?;
                        match t {
                            1 => {
                                let _ver = vint(r, &mut x)?;
                                let f = vint(r, &mut x)?;
                                let d = r.get(x..x + 33).ok_or(Error::Data("RAR header".into()))?;
                                enc = Enc::V5 {
                                    lg: d[0] as u32,
                                    salt: d[1..17].try_into().unwrap(),
                                    iv: d[17..33].try_into().unwrap(),
                                    check: if f & 1 != 0 { r.get(x + 33..x + 41).map(|c| c.try_into().unwrap()) } else { None },
                                    mac: f & 2 != 0,
                                };
                                e.encrypted = true;
                            }
                            2 => {
                                if vint(r, &mut x)? == 0 {
                                    blake = r.get(x..x + 32).map(|h| h.try_into().unwrap());
                                }
                            }
                            3 => {
                                let f = vint(r, &mut x)?;
                                let unix = f & 1 != 0;
                                for (bit, slot) in [(2, 0), (4, 1), (8, 2)] {
                                    if f & bit == 0 {
                                        continue;
                                    }
                                    let v = if unix { from_unix(le32(r, x) as i64, 0) } else { le64(r, x) };
                                    x += if unix { 4 } else { 8 };
                                    *[&mut e.mtime, &mut e.ctime, &mut e.atime][slot] = Some(v);
                                }
                                if unix && f & 16 != 0 {
                                    for (bit, slot) in [(2, 0), (4, 1), (8, 2)] {
                                        if f & bit != 0 {
                                            let n = (le32(r, x) & 0x3fffffff) as u64 / 100;
                                            x += 4;
                                            let s = [&mut e.mtime, &mut e.ctime, &mut e.atime];
                                            if let Some(t) = s[slot] {
                                                *t += n;
                                            }
                                        }
                                    }
                                }
                            }
                            5 => {
                                let k = vint(r, &mut x)?;
                                vint(r, &mut x)?;
                                let n = vint(r, &mut x)? as usize;
                                let t = String::from_utf8_lossy(r.get(x..x.saturating_add(n)).unwrap_or(b"")).into_owned();
                                match k {
                                    1..=3 => e.symlink = Some(t),
                                    4 | 5 => e.hardlink = Some(t),
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                        x = e2;
                    }
                    e.method = format!("v{}:m{method}:{}", if algo == 0 { 6 } else { 7 }, if dict % (1 << 20) == 0 { format!("{}M", dict >> 20) } else { format!("{}K", dict >> 10) });
                    let it = Item {
                        parts: vec![section(src, next, ds)],
                        method,
                        ver: if algo == 0 { 50 } else { 70 },
                        dict,
                        solid: ci & 64 != 0,
                        enc,
                        crc: e.crc,
                        blake,
                        broken: fl & 16 != 0,
                    };
                    if algo > 1 {
                        return unsup(format!("RAR algorithm {algo}"));
                    }
                    if ty == 2 {
                        self.add_part(e, it, fl & 8 != 0);
                    } else if e.path == "CMT" && method == 0 {
                        self.comment = src.upto(next, ds.min(1 << 20) as usize)?;
                    }
                }
                4 => {
                    vint(&b, &mut p)?;
                    let f = vint(&b, &mut p)?;
                    let d = b.get(p..p + 17).ok_or(Error::Data("RAR header".into()))?;
                    if d[0] > 24 {
                        return unsup("RAR key strength");
                    }
                    self.head_enc = true;
                    let (k, _, c) = rar5_keys(&self.opts.pw()?, &d[1..], d[0] as u32);
                    if f & 1 != 0 && b.get(p + 17..p + 25).map_or(false, |x| *x != c) {
                        return Err(Error::WrongPassword);
                    }
                    h.key = Some(HeadKey::V5(k));
                }
                5 => {
                    let f = vint(&b, &mut p)?;
                    self.phys = next;
                    return Ok(if f & 1 != 0 { Some(true) } else { None });
                }
                _ => {}
            }
            h.pos = next.checked_add(ds).ok_or(Error::Data("RAR header".into()))?;
            if h.pos > src.len() {
                self.warn.push("Unexpected end of archive".into());
                break;
            }
        }
        Ok(None)
    }

    /// Raw (decrypted) input of an item and its checks.
    fn input(&self, i: usize, keys: &mut Keys) -> Result<(Rd, Option<[u8; 32]>)> {
        let d = &self.data[i];
        let mut r: Rd = Box::new(io::empty());
        let n: u64 = d.parts.iter().map(|p| p.len()).sum();
        if d.parts.len() == 1 {
            r = Box::new(d.parts[0].reader(0, n));
        } else if d.parts.len() > 1 {
            r = Box::new(Concat::new(d.parts.clone()).reader(0, n));
        }
        match &d.enc {
            Enc::None => Ok((r, None)),
            Enc::Old => {
                // Passwords of that time are single bytes.
                let pw = oem(&self.opts.pw()?);
                Ok((if d.ver < 20 { Box::new(Rar15Reader::new(r, &pw)) } else { Box::new(Rar20Reader::new(r, &pw)) }, None))
            }
            Enc::V3(salt) => {
                let pw = self.opts.pw()?;
                let id = salt.map_or(vec![], |s| s.to_vec());
                let k = match keys.v3.iter().find(|k| k.0 == id) {
                    Some(k) => (k.1, k.2),
                    None => {
                        let (a, b) = rar3_key(&pw, salt.as_ref().map(|s| &s[..]));
                        keys.v3.push((id, a, b));
                        (a, b)
                    }
                };
                Ok((Box::new(CbcReader::new(r, &k.0, &k.1)), None))
            }
            Enc::V5 { lg, salt, iv, check, mac } => {
                if *lg > 24 {
                    return unsup("RAR key strength");
                }
                let k = match keys.v5.iter().find(|k| k.0 == *salt && k.1 == *lg) {
                    Some(k) => k.2,
                    None => {
                        let k = rar5_keys(&self.opts.pw()?, salt, *lg);
                        keys.v5.push((*salt, *lg, k));
                        k
                    }
                };
                if check.map_or(false, |c| c != k.2) {
                    return Err(Error::WrongPassword);
                }
                Ok((Box::new(CbcReader::new(r, &k.0, iv)), if *mac { Some(k.1) } else { None }))
            }
        }
    }
    /// Prepare the decoder for item `i`. Stored items bypass it.
    fn begin(&self, i: usize, dec: &mut Rar, keys: &mut Keys) -> Result<(Option<Rd>, Check)> {
        let d = &self.data[i];
        if d.broken {
            return data("the item continues in a missing volume");
        }
        let (r, mac) = self.input(i, keys)?;
        let size = self.items[i].size.unwrap_or(u64::MAX);
        let chk = Check { crc: d.crc.filter(|_| d.blake.is_none()), blake: d.blake.map(|b| (Box::new(Blake2sp::default()), b)), mac, h: Default::default(), wrong: !matches!(d.enc, Enc::None) };
        if d.method == 0 {
            return Ok((Some(Box::new(Exact { r, left: size })), chk));
        }
        let ver = match d.ver {
            13..=15 => Ver::V1,
            20 | 26 => Ver::V2,
            29 | 36 => Ver::V3,
            50 => Ver::V5,
            70 => Ver::V7,
            v => return unsup(format!("RAR version {}.{}", v / 10, v % 10)),
        };
        dec.start(r, size, d.dict, d.solid, ver)?;
        Ok((None, chk))
    }
    fn has_data(&self, i: usize) -> bool {
        let e = &self.items[i];
        !e.is_dir && !(self.kind == "Rar5" && (e.symlink.is_some() || e.hardlink.is_some()))
    }
}
#[derive(Default)]
struct Keys {
    v3: Vec<(Vec<u8>, [u8; 16], [u8; 16])>,
    #[allow(clippy::type_complexity)]
    v5: Vec<([u8; 16], u32, ([u8; 32], [u8; 32], [u8; 8]))>,
}
struct Check {
    crc: Option<u32>,
    blake: Option<(Box<Blake2sp>, [u8; 32])>,
    mac: Option<[u8; 32]>,
    h: crc32fast::Hasher,
    wrong: bool,
}
impl Check {
    fn end(&mut self) -> io::Result<()> {
        let mut c = std::mem::take(&mut self.h).finalize();
        let mut ok = true;
        if let Some((h, want)) = self.blake.take() {
            let mut d = h.finish();
            if let Some(k) = &self.mac {
                d = hmac_sha256(k, &d);
            }
            ok = d == want;
        }
        if let Some(want) = self.crc.take() {
            if let Some(k) = &self.mac {
                let m = hmac_sha256(k, &c.to_le_bytes());
                c = (0..8).fold(0, |a, i| a ^ le32(&m, i * 4));
            }
            ok = c == want;
        }
        if !ok {
            return Err(if self.wrong { Error::WrongPassword } else { Error::Crc }.into());
        }
        Ok(())
    }
}
struct Checked<R> {
    r: R,
    c: Check,
}
impl<R: Read> Read for Checked<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b).map_err(|e| {
            let e: Error = e.into();
            if self.c.wrong && matches!(e, Error::Data(_)) { io::Error::from(Error::WrongPassword) } else { e.into() }
        })?;
        if n == 0 && !b.is_empty() {
            self.c.end()?;
        }
        self.c.h.update(&b[..n]);
        if let Some(h) = &mut self.c.blake {
            h.0.update(&b[..n]);
        }
        Ok(n)
    }
}

impl Archive for RarArc {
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
        let mut v = vec![("Solid".into(), if self.solid { "+" } else { "-" }.into()), ("Volumes".into(), self.volumes.to_string())];
        if self.head_enc {
            v.push(("Encrypted Headers".into(), "+".into()));
        }
        if !self.comment.is_empty() {
            v.push(("Comment".into(), text(&self.comment).trim_end_matches('\0').into()));
        }
        v
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        (self.volumes == 1).then_some(self.phys)
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        if !self.has_data(i) {
            return Ok(Box::new(io::empty()));
        }
        let mut dec = Rar::new();
        let mut keys = Keys::default();
        let mut st = i;
        while st > 0 && self.data[i].method != 0 && (self.data[st].solid || self.data[st].method == 0 || !self.has_data(st)) {
            st -= 1;
        }
        for k in st..i {
            if self.has_data(k) && self.data[k].method != 0 {
                let (_, _) = self.begin(k, &mut dec, &mut keys)?;
                io::copy(&mut dec, &mut io::sink())?;
            }
        }
        let (s, c) = self.begin(i, &mut dec, &mut keys)?;
        Ok(match s {
            Some(r) => Box::new(Checked { r, c }),
            None => Box::new(Checked { r: dec, c }),
        })
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let mut dec = Rar::new();
        let mut keys = Keys::default();
        let last = want.last().copied().unwrap_or(0);
        let mut w = want.iter().peekable();
        for i in 0..=last {
            if want.is_empty() {
                break;
            }
            let wanted = w.peek() == Some(&&i);
            if wanted {
                w.next();
            }
            let e = &self.items[i];
            if !self.has_data(i) {
                if wanted {
                    sink.item(i, e, Ok(&mut io::empty()))?;
                }
                continue;
            }
            if !wanted {
                // Only needed if a later wanted item builds on it.
                let mut j = i + 1;
                while j <= last && (self.data[j].method == 0 || !self.has_data(j)) {
                    j += 1;
                }
                if self.data[i].method == 0 || j > last || !self.data[j].solid {
                    continue;
                }
                if self.begin(i, &mut dec, &mut keys).is_ok() {
                    let _ = io::copy(&mut dec, &mut io::sink());
                }
                continue;
            }
            match self.begin(i, &mut dec, &mut keys) {
                Ok((Some(r), c)) => sink.item(i, e, Ok(&mut Checked { r, c }))?,
                Ok((None, c)) => {
                    sink.item(i, e, Ok(&mut Checked { r: &mut dec, c }))?;
                    let _ = io::copy(&mut dec, &mut io::sink());
                }
                Err(er @ Error::PasswordNeeded) => return Err(er),
                Err(er) => sink.item(i, e, Err(er))?,
            }
        }
        Ok(())
    }
}
fn oem(s: &str) -> Vec<u8> {
    let up: String = (128..=255u8).map(|b| cp437(&[b])).collect();
    s.chars().map(|c| if c.is_ascii() { c as u8 } else { up.chars().position(|u| u == c).map_or(b'?', |p| p as u8 + 128) }).collect()
}
