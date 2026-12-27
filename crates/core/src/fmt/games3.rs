//! More archives of games: Nintendo's, CRI's, Total War, The Sims, Kirikiri,
//! FromSoftware, League of Legends, Minecraft, PlayStation's PSARC and PBP,
//! Switch and 3DS containers, Wwise and FMOD banks, id Tech and FFXIV.
use super::games::{part, table, Files, Mixed, Opener};
use super::rpf::find_names;
use crate::arc::*;
use crate::codec::{deflate::Inflate, lz4, lzma_dec::LzmaDecoder, zstd};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
pub(super) fn u32e(b: &[u8], o: usize, big: bool) -> u32 {
    if big { be32(b, o) } else { le32(b, o) }
}
pub(super) fn u16e(b: &[u8], o: usize, big: bool) -> u16 {
    if big { be16(b, o) } else { le16(b, o) }
}
fn name_at(b: &[u8], o: usize) -> String {
    text(cstr(b.get(o..).unwrap_or(b"")))
}
fn zlib(d: Rd) -> Rd {
    let mut b = ByteIn::new(d);
    let _ = b.skip(2);
    Box::new(Inflate::new(b, false))
}
fn whole(s: &Source) -> Result<Vec<u8>> {
    check_mem(s.len())?;
    Ok(s.get(0, s.len() as usize)?)
}
/// Opens something that is made in memory as a whole.
fn made(f: impl Fn() -> Result<Vec<u8>> + Send + Sync + 'static) -> Opener {
    Box::new(move || Ok(Box::new(Cursor::new(super::calm(&f)?))))
}

// ---------------------------------------------------------------- Nintendo

pub(super) fn sarc_hash(n: &str, k: u32) -> u32 {
    n.bytes().fold(0u32, |h, c| h.wrapping_mul(k).wrapping_add(c as i8 as i32 as u32))
}
pub fn is_sarc(h: &[u8]) -> bool {
    h.starts_with(b"SARC") && h.len() > 24
}
pub fn open_sarc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if !is_sarc(&h) {
        return Err(Error::NotArchive);
    }
    let big = h[6] == 0xfe;
    let data = u32e(&h, 12, big) as u64;
    let n = u16e(&h, 0x1a, big) as u64;
    let key = u32e(&h, 0x1c, big);
    let t = table(&s, 0x20, n, 16)?;
    let at = 0x20 + n * 16 + 8;
    let names = s.get(at, data.saturating_sub(at).min(s.len().saturating_sub(at)) as usize)?;
    let mut f = Files::new("Sarc");
    let mut align = 4096u64;
    for e in t.chunks(16) {
        let (hash, a, b, c) = (u32e(e, 0, big), u32e(e, 4, big), u32e(e, 8, big) as u64, u32e(e, 12, big) as u64);
        let l = c.checked_sub(b).ok_or_else(|| dat("SARC file"))?;
        let name = if a >> 24 != 0 { name_at(&names, (a & 0xffff) as usize * 4) } else { format!("{hash:08x}") };
        if (data + b) != 0 {
            align = align.min(1 << (data + b).trailing_zeros().min(13));
        }
        let src = part(&s, data + b, l);
        f.add(&name, l, src.clone());
        f.raw(src, 0, &[&hash.to_le_bytes()[..], &[(a >> 24 != 0) as u8]].concat());
    }
    f.a.head = [&[big as u8][..], &key.to_le_bytes(), &(align as u32).to_le_bytes()].concat();
    f.a.props.push(("Byte order".into(), if big { "big endian" } else { "little endian" }.into()));
    f.a.done()
}
/// The table of names of NARC archives and DS cartridges: file number, path.
fn ds_names(t: &[u8]) -> Result<Vec<(u16, String)>> {
    let mut out = vec![];
    let mut todo = vec![(0usize, String::new())];
    let dirs = if t.len() >= 8 { le16(t, 6) as usize } else { 0 };
    let mut seen = vec![false; dirs.min(4096)];
    while let Some((d, at)) = todo.pop() {
        if d >= seen.len() || std::mem::replace(&mut seen[d], true) {
            continue;
        }
        let e = t.get(d * 8..d * 8 + 8).ok_or_else(|| dat("table of names"))?;
        let (mut p, mut id) = (le32(e, 0) as usize, le16(e, 4));
        while let Some(&l) = t.get(p) {
            let n = (l & 127) as usize;
            if l == 0 {
                break;
            }
            let nm = text(t.get(p + 1..p + 1 + n).ok_or_else(|| dat("table of names"))?).replace(['/', '\\'], "_");
            p += 1 + n;
            if l & 128 != 0 {
                let k = t.get(p..p + 2).ok_or_else(|| dat("table of names"))?;
                todo.push(((le16(k, 0) & 0xfff) as usize, format!("{at}{nm}/")));
                p += 2;
            } else {
                out.push((id, format!("{at}{nm}")));
                id = id.wrapping_add(1);
            }
        }
    }
    out.sort();
    Ok(out)
}
pub fn open_narc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 28)?;
    if !h.starts_with(b"NARC") {
        return Err(Error::NotArchive);
    }
    let mut p = le16(&h, 12) as u64;
    let mut c = HashMap::new();
    for _ in 0..le16(&h, 14).min(8) {
        let e = s.get(p, 8)?;
        let l = le32(&e, 4) as u64;
        c.insert(e[..4].to_vec(), (p + 8, l.saturating_sub(8)));
        p += l.max(8);
    }
    let get = |k: &[u8]| c.get(k).copied().ok_or_else(|| dat("NARC"));
    let (fat, _) = get(b"BTAF")?;
    let n = le16(&s.get(fat, 4)?, 0) as u64;
    let t = table(&s, fat + 4, n, 8)?;
    let (at, l) = get(b"BTNF")?;
    let names: HashMap<u16, String> = ds_names(&s.get(at, l.min(1 << 24) as usize)?)?.into_iter().collect();
    let img = get(b"GMIF")?.0;
    let mut f = Files::new("Narc");
    for (i, e) in t.chunks(8).enumerate() {
        let (a, b) = (le32(e, 0) as u64, le32(e, 4) as u64);
        let l = b.checked_sub(a).ok_or_else(|| dat("NARC file"))?;
        f.add(&names.get(&(i as u16)).cloned().unwrap_or(format!("{i:04}")), l, part(&s, img + a, l));
    }
    f.a.head = vec![names.is_empty() as u8];
    f.a.done()
}
pub fn is_nds(h: &[u8]) -> bool {
    // The logo's checksum is the same on every cartridge.
    h.len() > 0x160 && le16(h, 0x15c) == 0xcf56 && le32(h, 0x84) >= 0x200
}
pub fn open_nds(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x200)?;
    if !is_nds(&h) {
        return Err(Error::NotArchive);
    }
    let w = |o| le32(&h, o) as u64;
    let mut f = Files::new("Nds");
    f.whole(&s);
    f.add("header.bin", 0x200, section(&s, 0, 0x200));
    for (n, o, l) in [("arm9.bin", 0x20, 0x2c), ("arm7.bin", 0x30, 0x3c), ("arm9ovt.bin", 0x50, 0x54), ("arm7ovt.bin", 0x58, 0x5c)] {
        if w(l) > 0 {
            f.add(n, w(l), part(&s, w(o), w(l)));
        }
    }
    if w(0x68) > 0 {
        f.add("banner.bin", 0x840, part(&s, w(0x68), 0x840));
    }
    let names: HashMap<u16, String> = ds_names(&s.get(w(0x40), w(0x44).min(1 << 24) as usize)?)?.into_iter().collect();
    for (i, e) in table(&s, w(0x48), w(0x4c) / 8, 8)?.chunks(8).enumerate() {
        let (a, b) = (le32(e, 0) as u64, le32(e, 4) as u64);
        let l = b.checked_sub(a).ok_or_else(|| dat("cartridge file"))?;
        f.add(&names.get(&(i as u16)).map_or(format!("overlay/{i:04}.bin"), |n| format!("data/{n}")), l, part(&s, a, l));
        f.slot(w(0x48) + i as u64 * 8, w(0x48) + i as u64 * 8 + 4, 2, 1);
    }
    f.a.props.push(("Title".into(), text(cstr(&h[..12]))));
    f.a.done()
}
pub fn open_u8(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if !h.starts_with(&[0x55, 0xaa, 0x38, 0x2d]) {
        return Err(Error::NotArchive);
    }
    let (root, size) = (be32(&h, 4) as u64, be32(&h, 8) as usize);
    let t = s.get(root, size)?;
    let mut f = Files::new("U8");
    gc_tree(&t, &mut f, &|a, l| part(&s, a, l), 0)?;
    f.a.done()
}
/// The tree of files that U8 archives and GameCube and Wii discs share.
pub(super) fn gc_tree(t: &[u8], f: &mut Files, src: &dyn Fn(u64, u64) -> Source, shift: u32) -> Result<()> {
    if t.len() < 12 {
        return Err(dat("table of files"));
    }
    let n = be32(t, 8) as usize;
    let names = n.checked_mul(12).filter(|n| *n <= t.len()).ok_or_else(|| dat("table of files"))?;
    let mut dirs: Vec<(usize, String)> = vec![(n, String::new())];
    for i in 1..n {
        while dirs.len() > 1 && dirs.last().unwrap().0 <= i {
            dirs.pop();
        }
        let e = &t[i * 12..i * 12 + 12];
        let nm = name_at(&t[names..], be32(e, 0) as usize & 0xffffff).replace(['/', '\\'], "_");
        let p = format!("{}{nm}", dirs.last().unwrap().1);
        if e[0] == 1 {
            if dirs.len() > 64 {
                return Err(dat("table of files"));
            }
            if !matches!(&*nm, "." | "") {
                f.a.add(Entry::dir(p.clone()), None);
                dirs.push((be32(e, 8) as usize, p + "/"));
            } else {
                let up = dirs.last().unwrap().1.clone();
                dirs.push((be32(e, 8) as usize, up));
            }
        } else {
            let l = be32(e, 8) as u64;
            f.add(&p, l, src((be32(e, 4) as u64) << shift, l));
        }
    }
    Ok(())
}
pub fn open_rarc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x40)?;
    if !h.starts_with(b"RARC") {
        return Err(Error::NotArchive);
    }
    let data = be32(&h, 12) as u64 + 0x20;
    let (nn, no, en, eo, sl, so) = (be32(&h, 0x20) as u64, be32(&h, 0x24) as u64 + 0x20, be32(&h, 0x28) as u64, be32(&h, 0x2c) as u64 + 0x20, be32(&h, 0x30), be32(&h, 0x34) as u64 + 0x20);
    let (nodes, ents) = (table(&s, no, nn, 16)?, table(&s, eo, en, 20)?);
    let names = s.get(so, sl as usize)?;
    let mut f = Files::new("Rarc");
    f.whole(&s);
    let mut todo = vec![(0usize, String::new())];
    let mut seen = vec![false; nn as usize];
    while let Some((i, at)) = todo.pop() {
        if i >= seen.len() || std::mem::replace(&mut seen[i], true) {
            continue;
        }
        let n = &nodes[i * 16..i * 16 + 16];
        for k in 0..be16(n, 10) as usize {
            let Some(e) = ents.get((be32(n, 12) as usize + k) * 20..).and_then(|e| e.get(..20)) else { return Err(dat("RARC")) };
            let nm = name_at(&names, be32(e, 4) as usize & 0xffffff);
            if e[4] & 2 != 0 {
                if nm != "." && nm != ".." {
                    todo.push((be32(e, 8) as usize, format!("{at}{nm}/")));
                }
            } else {
                let l = be32(e, 12) as u64;
                f.add(&format!("{at}{nm}"), l, part(&s, data + be32(e, 8) as u64, l));
                let p = eo + (be32(n, 12) as u64 + k as u64) * 20;
                f.slot(p + 8, p + 12, 0, 1);
            }
        }
    }
    f.a.done()
}
/// Yaz0, Yay0, MIO0 and the DS's LZ77 (types 10 and 11).
pub(super) fn yaz0(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let e = || dat("Yaz0");
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(140)));
    let mut p = 0;
    while o.len() < size {
        let c = *d.get(p).ok_or_else(e)?;
        p += 1;
        for i in 0..8 {
            if o.len() >= size {
                break;
            }
            if c << i & 128 != 0 {
                o.push(*d.get(p).ok_or_else(e)?);
                p += 1;
            } else {
                let x = d.get(p..p + 2).ok_or_else(e)?;
                p += 2;
                let dist = ((x[0] as usize & 15) << 8 | x[1] as usize) + 1;
                let n = match x[0] >> 4 {
                    0 => {
                        p += 1;
                        *d.get(p - 1).ok_or_else(e)? as usize + 0x12
                    }
                    n => n as usize + 2,
                };
                if dist > o.len() {
                    return Err(e());
                }
                let k = n.min(size - o.len());
                lz4::repeat(&mut o, dist, k);
            }
        }
    }
    Ok(o)
}
fn yay0(d: &[u8]) -> Result<Vec<u8>> {
    let e = || dat("Yay0");
    if d.len() < 16 {
        return Err(e());
    }
    let (size, mut m, mut l) = (be32(d, 4) as usize, be32(d, 8) as usize, be32(d, 12) as usize);
    let mio = d.starts_with(b"MIO0");
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(140)));
    let (mut p, mut bits, mut left) = (16, 0u8, 0);
    while o.len() < size {
        if left == 0 {
            bits = *d.get(p).ok_or_else(e)?;
            p += 1;
            left = 8;
        }
        if bits & 128 != 0 {
            o.push(*d.get(l).ok_or_else(e)?);
            l += 1;
        } else {
            let x = d.get(m..m + 2).ok_or_else(e)?;
            m += 2;
            let dist = ((x[0] as usize & 15) << 8 | x[1] as usize) + 1;
            let n = match x[0] >> 4 {
                n if mio => n as usize + 3,
                0 => {
                    l += 1;
                    *d.get(l - 1).ok_or_else(e)? as usize + 0x12
                }
                n => n as usize + 2,
            };
            if dist > o.len() {
                return Err(e());
            }
            let k = n.min(size - o.len());
                lz4::repeat(&mut o, dist, k);
        }
        bits <<= 1;
        left -= 1;
    }
    Ok(o)
}
pub fn is_yaz(h: &[u8]) -> bool {
    h.len() > 16 && (h.starts_with(b"Yaz0") || h.starts_with(b"Yay0") || h.starts_with(b"MIO0"))
}
pub fn open_yaz(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    if !is_yaz(&s.upto(0, 20)?) {
        return Err(Error::NotArchive);
    }
    let size = be32(&h, 4) as u64;
    // A copy makes at most 273 bytes of three.
    if size > s.len().saturating_mul(100) {
        return Err(dat("Yaz0 size"));
    }
    let mut m = Mixed::new("Yaz0");
    let mut head = vec![0; 4];
    let peek = if h[..4] == *b"Yaz0" { yaz0(&s.upto(16, 64)?, 4.min(size as usize)).ok() } else { None };
    if let Some(p) = peek.filter(|p| p.len() == 4) {
        head = p;
    }
    let ext = match &head[..] {
        b"SARC" => ".sarc",
        b"RARC" => ".arc",
        [0x55, 0xaa, 0x38, 0x2d] => ".arc",
        _ => "",
    };
    let stem = o.name.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = stem.strip_suffix(".szs").or(stem.strip_suffix(".yaz0")).or(stem.strip_suffix(".szp")).unwrap_or(stem);
    let n = if stem == o.name { format!("{stem}{}", if ext.is_empty() { ".bin" } else { ext }) } else if stem.contains('.') { stem.into() } else { format!("{stem}{ext}") };
    let k = text(&h[..4]);
    let src = s.clone();
    m.packed(&n, size, s.len(), &k, made(move || {
        let d = whole(&src)?;
        if d.starts_with(b"Yaz0") { yaz0(&d[16..], size as usize) } else { yay0(&d) }
    }));
    m.done()
}

// ------------------------------------------------------------- CRI's CPK

#[derive(Clone, PartialEq)]
pub(super) enum Cell {
    Int(u64),
    Text(String),
    Data(Vec<u8>),
}
impl Cell {
    pub fn int(&self) -> u64 {
        if let Cell::Int(n) = self { *n } else { 0 }
    }
}
/// A table of CRI's: columns are (name, flags with type, value for all rows).
#[derive(Clone, Default)]
pub(super) struct Utf {
    pub name: String,
    /// 0 for Shift-JIS, 1 for UTF-8.
    pub enc: u16,
    pub cols: Vec<(String, u8, Option<Cell>)>,
    pub rows: Vec<Vec<Cell>>,
}
impl Utf {
    pub fn parse(b: &[u8]) -> Result<Utf> {
        let e = || dat("CRI table");
        let mut b = b.to_vec();
        if b.len() < 32 {
            return Err(e());
        }
        if !b.starts_with(b"@UTF") {
            let mut m = 0x655fu32;
            for x in &mut b {
                *x ^= m as u8;
                m = m.wrapping_mul(0x4115);
            }
            if !b.starts_with(b"@UTF") {
                return Err(e());
            }
        }
        let b = &b[8..];
        let (ro, so, dof) = (be16(b, 2) as usize, be32(b, 4) as usize, be32(b, 8) as usize);
        let (nc, rl, nr) = (be16(b, 16) as usize, be16(b, 18) as usize, be32(b, 20) as usize);
        if nr.checked_mul(rl.max(1)).map_or(true, |n| n > b.len()) || nr.checked_mul(nc).map_or(true, |n| n > 1 << 24) {
            return Err(e());
        }
        let enc = be16(b, 0);
        let st = |o: u32| {
            let c = cstr(b.get(so.saturating_add(o as usize)..).unwrap_or(b""));
            if enc == 0 && std::str::from_utf8(c).is_err() { encoding_rs::SHIFT_JIS.decode_without_bom_handling(c).0.into_owned() } else { text(c) }
        };
        let get = |p: &mut usize, t: u8| -> Result<Cell> {
            let n = match t & 15 {
                0 | 1 => 1,
                2 | 3 => 2,
                4 | 5 | 8 | 10 => 4,
                6 | 7 | 9 | 11 => 8,
                _ => return Err(e()),
            };
            let x = b.get(*p..*p + n).ok_or_else(e)?;
            *p += n;
            Ok(match t & 15 {
                10 => Cell::Text(st(be32(x, 0))),
                11 => {
                    let a = dof.saturating_add(be32(x, 0) as usize);
                    Cell::Data(if be32(x, 4) == 0 { vec![] } else { b.get(a..a.saturating_add(be32(x, 4) as usize)).ok_or_else(e)?.to_vec() })
                }
                _ => Cell::Int(x.iter().fold(0, |a, b| a << 8 | *b as u64)),
            })
        };
        let mut u = Utf { name: st(be32(b, 12)), enc, ..Default::default() };
        let mut p = 24;
        for _ in 0..nc {
            let c = b.get(p..p + 5).ok_or_else(e)?;
            p += 5;
            let v = if c[0] & 0x20 != 0 { Some(get(&mut p, c[0])?) } else { None };
            u.cols.push((st(be32(c, 1)), c[0], v));
        }
        for r in 0..nr {
            let mut p = ro + r * rl;
            let mut v = Vec::with_capacity(nc);
            for c in &u.cols {
                v.push(if c.1 & 0x40 != 0 { get(&mut p, c.1)? } else { c.2.clone().unwrap_or(Cell::Int(0)) });
            }
            u.rows.push(v);
        }
        Ok(u)
    }
    pub fn col(&self, n: &str) -> Option<usize> {
        self.cols.iter().position(|c| c.0 == n)
    }
    pub fn get(&self, r: usize, n: &str) -> Option<&Cell> {
        self.rows.get(r)?.get(self.col(n)?)
    }
    pub fn num(&self, r: usize, n: &str) -> u64 {
        self.get(r, n).map_or(0, |c| c.int())
    }
    pub fn str(&self, r: usize, n: &str) -> String {
        if let Some(Cell::Text(s)) = self.get(r, n) { s.clone() } else { String::new() }
    }
    /// As CRI's own tool does it: a column that is the same in all rows is
    /// kept once.
    pub fn fold(&mut self) {
        let n = self.rows.len();
        for c in 0..self.cols.len() {
            if n > 1 && self.cols[c].1 & 0x40 != 0 && self.rows.iter().all(|r| r[c] == self.rows[0][c]) {
                self.cols[c].1 = self.cols[c].1 & 15 | 0x30;
                self.cols[c].2 = Some(self.rows[0][c].clone());
            }
        }
    }
    pub fn write(&self) -> Vec<u8> {
        let mut st = b"<NULL>\0".to_vec();
        let mut known: HashMap<String, u32> = HashMap::new();
        let mut put = |s: &str| {
            if s.is_empty() {
                return 6;
            } else if s == "<NULL>" {
                return 0;
            }
            *known.entry(s.into()).or_insert_with(|| {
                let o = st.len() as u32;
                if self.enc == 0 {
                    st.extend(&*encoding_rs::SHIFT_JIS.encode(s).0);
                } else {
                    st.extend(s.bytes());
                }
                st.push(0);
                o
            })
        };
        let mut blob = vec![];
        let mut cell = |c: &Cell, t: u8, o: &mut Vec<u8>, put: &mut dyn FnMut(&str) -> u32| match c {
            Cell::Text(s) => o.extend(put(s).to_be_bytes()),
            Cell::Data(d) => {
                while blob.len() % 16 != 0 {
                    blob.push(0);
                }
                o.extend((blob.len() as u32).to_be_bytes());
                o.extend((d.len() as u32).to_be_bytes());
                blob.extend(d);
            }
            Cell::Int(n) => {
                let k = [1, 1, 2, 2, 4, 4, 8, 8, 4, 8, 4, 8][(t & 15).min(11) as usize];
                o.extend(&n.to_be_bytes()[8 - k..]);
            }
        };
        let name = put(&self.name);
        let mut cols = vec![];
        for c in &self.cols {
            cols.push(c.1);
            cols.extend(put(&c.0).to_be_bytes());
            if let Some(v) = &c.2 {
                cell(v, c.1, &mut cols, &mut put);
            }
        }
        let mut rows = vec![];
        for r in &self.rows {
            for (c, v) in self.cols.iter().zip(r) {
                if c.1 & 0x40 != 0 {
                    cell(v, c.1, &mut rows, &mut put);
                }
            }
        }
        let ro = 24 + cols.len();
        let so = ro + rows.len();
        while (so + st.len() + 8) % 16 != 0 {
            st.push(0);
        }
        let dof = so + st.len();
        while (dof + blob.len()) % 8 != 0 {
            blob.push(0);
        }
        let mut o = b"@UTF".to_vec();
        o.extend(((dof + blob.len()) as u32).to_be_bytes());
        o.extend(self.enc.to_be_bytes());
        o.extend((ro as u16).to_be_bytes());
        for v in [so as u32, dof as u32, name] {
            o.extend(v.to_be_bytes());
        }
        o.extend((self.cols.len() as u16).to_be_bytes());
        o.extend((rows.len().checked_div(self.rows.len()).unwrap_or(0) as u16).to_be_bytes());
        o.extend((self.rows.len() as u32).to_be_bytes());
        for x in [cols, rows, st, blob] {
            o.extend(x);
        }
        o
    }
}
/// CRILAYLA is read from its end.
fn layla(d: &[u8]) -> Result<Vec<u8>> {
    let e = || dat("CRILAYLA");
    if !d.starts_with(b"CRILAYLA") || d.len() < 0x110 {
        return Err(e());
    }
    let (size, z) = (le32(d, 8) as usize, le32(d, 12) as usize);
    let head = d.get(16 + z..16 + z + 256).ok_or_else(e)?;
    if size > d.len().saturating_mul(2000) {
        return Err(e());
    }
    check_mem(size as u64)?;
    let mut o = vec![0u8; size + 256];
    o[..256].copy_from_slice(head);
    let (mut p, mut pool, mut left) = (16 + z, 0u32, 0u32);
    let mut bits = |n: u32| -> Result<usize> {
        while left < n {
            if p <= 16 {
                return Err(e());
            }
            p -= 1;
            pool = pool << 8 | d[p] as u32;
            left += 8;
        }
        left -= n;
        Ok((pool >> left & ((1 << n) - 1)) as usize)
    };
    let mut at = size + 256;
    while at > 256 {
        if bits(1)? == 0 {
            at -= 1;
            o[at] = bits(8)? as u8;
            continue;
        }
        let from = bits(13)? + 3;
        let mut n = 3;
        let mut full = true;
        for k in [2, 3, 5] {
            let x = bits(k)?;
            n += x;
            if x != (1 << k) - 1 {
                full = false;
                break;
            }
        }
        while full {
            let x = bits(8)?;
            n += x;
            full = x == 255;
        }
        for _ in 0..n {
            if at == 256 {
                break;
            }
            at -= 1;
            o[at] = *o.get(at + from).ok_or_else(e)?;
        }
    }
    Ok(o)
}
/// One of the tables of a CPK: a header of 16 bytes, then the table.
pub(super) fn cpk_table(s: &Source, at: u64, magic: &[u8]) -> Result<Utf> {
    let h = s.get(at, 16)?;
    if !h.starts_with(magic) {
        return Err(dat("CPK table"));
    }
    Utf::parse(&s.get(at + 16, usize::try_from(le64(&h, 8)).map_err(|_| dat("CPK table"))?)?)
}
pub fn open_cpk(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !s.upto(0, 4)?.starts_with(b"CPK ") {
        return Err(Error::NotArchive);
    }
    let h = cpk_table(&s, 0, b"CPK ")?;
    let (toc, content) = (h.num(0, "TocOffset"), h.num(0, "ContentOffset"));
    let mut m = Mixed::new("Cpk");
    let put = |m: &mut Mixed, name: &str, at: u64, z: u64, size: u64, id: u64| {
        let p = part(&s, at, z);
        if z == size || !p.upto(0, 8).is_ok_and(|b| b == b"CRILAYLA") {
            m.plain(name, p.clone());
        } else {
            let q = p.clone();
            m.packed(name, size, z, "CRILAYLA", made(move || layla(&whole(&q)?)));
        }
        m.f.raw(p, size, &id.to_le_bytes());
    };
    if toc > 0 {
        let t = cpk_table(&s, toc, b"TOC ")?;
        let base = if content == 0 { toc } else { toc.min(content) }.min(if content == 0 { 0x800 } else { content.max(0x800) });
        for i in 0..t.rows.len() {
            let (d, n) = (t.str(i, "DirName"), t.str(i, "FileName"));
            let name = if d.is_empty() || d == "<NULL>" { n } else { format!("{d}/{n}") };
            put(&mut m, &name, base.wrapping_add(t.num(i, "FileOffset")), t.num(i, "FileSize"), t.num(i, "ExtractSize"), t.num(i, "ID"));
        }
        m.f.a.head = vec![1];
        // Dates are in a table of their own, in the same order.
        if let Some(d) = Some(h.num(0, "EtocOffset")).filter(|n| *n > 0).and_then(|n| cpk_table(&s, n, b"ETOC").ok()) {
            for (i, e) in m.f.a.items.iter_mut().enumerate() {
                let n = |k: u32| (d.num(i, "UpdateDateTime") >> k & 255) as u32;
                if n(40) > 0 {
                    e.mtime = Some(crate::util::from_unix(crate::util::unix_from_civil((d.num(i, "UpdateDateTime") >> 48) as i64, n(40).min(12), n(32).clamp(1, 31), n(24).min(23), n(16).min(59), n(8).min(59)), 0));
                }
            }
        }
    } else if h.num(0, "ItocOffset") > 0 {
        // Files with numbers only.
        let t = cpk_table(&s, h.num(0, "ItocOffset"), b"ITOC")?;
        let mut v = vec![];
        for k in ["DataL", "DataH"] {
            if let Some(Cell::Data(d)) = t.get(0, k) {
                if d.len() > 32 {
                    let u = Utf::parse(d)?;
                    v.extend((0..u.rows.len()).map(|i| (u.num(i, "ID"), u.num(i, "FileSize"), u.num(i, "ExtractSize"))));
                }
            }
        }
        v.sort();
        let al = h.num(0, "Align").clamp(1, 1 << 20);
        let mut at = content;
        for (id, z, size) in v {
            put(&mut m, &format!("{id:05}"), at, z, if size == 0 { z } else { size }, id);
            at = at.saturating_add(z).checked_next_multiple_of(al).ok_or_else(|| dat("CPK"))?;
        }
        m.f.a.head = vec![0];
    } else {
        return Err(dat("CPK without a list of files"));
    }
    let tv = h.str(0, "Tvers");
    if !tv.is_empty() {
        m.f.a.props.push(("Made by".into(), tv));
    }
    // The header goes along for writing.
    m.f.a.head.extend(h.write());
    m.done()
}

// --------------------------------------------------------------- Kirikiri

pub(super) const XP3: &[u8] = b"XP3\r\n \n\x1a\x8b\x67\x01";
pub fn open_xp3(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let e = || dat("XP3 index");
    if !s.upto(0, 11)?.starts_with(XP3) {
        return Err(Error::NotArchive);
    }
    let mut at = le64(&s.get(11, 8)?, 0);
    let mut m = Mixed::new("Xp3");
    for _ in 0..1000 {
        let flag = s.get(at, 1)?[0];
        let h = s.upto(at + 1, 16)?;
        if h.len() < 8 {
            return Err(e());
        }
        let (z, mut next) = (le64(&h, 0), None);
        let t = if flag & 7 == 1 {
            let size = le64(&s.get(at + 9, 8)?, 0);
            next = at.checked_add(17).and_then(|a| a.checked_add(z));
            let mut v = vec![];
            zlib(Box::new(s.reader(at + 17, z))).take(size.min(1 << 30)).read_to_end(&mut v)?;
            v
        } else {
            if z > 0 {
                next = at.checked_add(9).and_then(|a| a.checked_add(z));
            }
            s.get(at + 9, usize::try_from(z).map_err(|_| e())?)?
        };
        let mut p = 0;
        while p + 12 <= t.len() {
            let l = usize::try_from(le64(&t, p + 4)).map_err(|_| e())?;
            let b = t.get(p + 12..).and_then(|x| x.get(..l)).ok_or_else(e)?;
            let k = &t[p..p + 4];
            p += 12 + l;
            if k != b"File" {
                continue;
            }
            let (mut name, mut size, mut segs, mut time, mut lock, mut q) = (String::new(), 0, vec![], None, false, 0);
            while q + 12 <= b.len() {
                let l = usize::try_from(le64(b, q + 4)).map_err(|_| e())?;
                let c = b.get(q + 12..).and_then(|x| x.get(..l)).ok_or_else(e)?;
                match &b[q..q + 4] {
                    b"info" if l >= 22 => {
                        lock = le32(c, 0) >> 31 != 0;
                        size = le64(c, 4);
                        name = utf16le(c.get(22..22 + le16(c, 20) as usize * 2).ok_or_else(e)?);
                    }
                    b"segm" => segs = c.chunks_exact(28).map(|x| (le32(x, 0), le64(x, 4), le64(x, 12), le64(x, 20))).collect(),
                    b"time" if l >= 8 => time = Some(le64(c, 0)),
                    _ => {}
                }
                q += 12 + l;
            }
            let packed: u64 = segs.iter().map(|x| x.3).fold(0, u64::saturating_add);
            let x = m.f.a.items.len();
            if segs.iter().all(|x| x.0 & 7 == 0) {
                let v: Vec<Source> = segs.iter().map(|x| part(&s, x.1, x.3)).collect();
                m.plain(&name, if v.len() == 1 { v[0].clone() } else { Concat::new(v) });
            } else {
                let (s, segs) = (s.clone(), segs.clone());
                m.packed(&name, size, packed, "Deflate", Box::new(move || {
                    let mut r: Rd = Box::new(std::io::empty());
                    for x in &segs {
                        let d: Rd = Box::new(s.reader(x.1, x.3));
                        r = Box::new(r.chain(if x.0 & 7 == 1 { zlib(d).take(x.2) } else { d.take(x.2) }));
                    }
                    Ok(r)
                }));
            }
            // One piece can be carried over as it is.
            if let [g] = segs[..] {
                m.f.raw(part(&s, g.1, g.3), (g.0 & 7) as u64, &[]);
            }
            let it = &mut m.f.a.items[x];
            // Milliseconds since 1970.
            it.mtime = time.and_then(|t| i64::try_from(t / 1000).ok()).filter(|t| *t < 1 << 36).map(|t| from_unix(t, 0));
            if lock {
                it.method += " (marked as protected)";
            }
        }
        match next.filter(|_| flag & 128 != 0) {
            // A cushion: the real index is elsewhere.
            _ if flag & 128 != 0 && z == 0 => at = le64(&s.get(at + 9, 8)?, 0),
            Some(n) => at = n,
            None => break,
        }
    }
    m.done()
}

// ----------------------------------------------------- The Sims, SimCity 4

/// EA's RefPack.
pub(super) fn refpack(d: &[u8]) -> Result<Vec<u8>> {
    let e = || dat("RefPack");
    let mut p = 0;
    if d.len() < 6 {
        return Err(e());
    }
    // The packed size may stand in front.
    if d[1] != 0xfb && d.get(5) == Some(&0xfb) {
        p = 4;
    }
    let f = d[p];
    if d.get(p + 1) != Some(&0xfb) {
        return Err(e());
    }
    p += 2;
    let w = if f & 0x80 != 0 { 4 } else { 3 };
    if f & 1 != 0 {
        p += w;
    }
    let size = d.get(p..p + w).ok_or_else(e)?.iter().fold(0usize, |a, b| a << 8 | *b as usize);
    p += w;
    if size > d.len().saturating_mul(400) {
        return Err(e());
    }
    let mut o = Vec::with_capacity(size);
    loop {
        let a = *d.get(p).ok_or_else(e)? as usize;
        let x = |i: usize| d.get(p + i).map(|b| *b as usize).ok_or_else(e);
        let (step, lit, dist, n) = match a {
            0..=0x7f => (2, a & 3, ((a & 0x60) << 3) + x(1)? + 1, ((a & 0x1c) >> 2) + 3),
            0x80..=0xbf => (3, x(1)? >> 6, ((x(1)? & 0x3f) << 8) + x(2)? + 1, (a & 0x3f) + 4),
            0xc0..=0xdf => (4, a & 3, ((a & 0x10) << 12) + (x(1)? << 8) + x(2)? + 1, ((a & 0xc) << 6) + x(3)? + 5),
            0xe0..=0xfb => (1, ((a & 0x1f) << 2) + 4, 0, 0),
            _ => (1, a & 3, 0, 0),
        };
        p += step;
        o.extend(d.get(p..p + lit).ok_or_else(e)?);
        p += lit;
        if a >= 0xfc || o.len() > size {
            break;
        }
        if n > 0 {
            if dist > o.len() {
                return Err(e());
            }
            lz4::repeat(&mut o, dist, n);
        }
    }
    if o.len() != size {
        return Err(e());
    }
    Ok(o)
}
fn dbpf_ext(t: u32, sims4: bool) -> &'static str {
    match t {
        0x6534284a => "fsh",
        0x5ad0e817 => "s3d",
        0x6534284 => "exmp",
        0xca63e2a3 => "lua",
        0x2026960b => "ltext",
        0x856ddbac => "img",
        0x42434f4e => "bcon",
        0x42484156 => "bhav",
        0x1c4a276c => "txtr",
        0xac4f8687 => "gmdc",
        0x49596978 => "txmt",
        0x00b2d882 => "dds",
        0x0333406c => "xml",
        0x220557da => "stbl",
        0x034aeecb if sims4 => "casp",
        0x319e4f1d => "objd",
        0x015a1849 => "geom",
        0x03b33ddf | 0x7df2169c | 0x0c772e27 | 0xcb5fddc7 => "xml",
        0x545ac67a => "simdata",
        0x073faa07 => "s3sa",
        0xe86b1eef => "dir",
        _ => "bin",
    }
}
pub fn open_dbpf(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 96)?;
    if !h.starts_with(b"DBPF") {
        return Err(Error::NotArchive);
    }
    let (maj, min) = (le32(&h, 4), le32(&h, 8));
    let (n, size) = (le32(&h, 36) as usize, le32(&h, 44) as usize);
    let (at, two) = if maj >= 2 { (if le32(&h, 64) != 0 { le32(&h, 64) as u64 } else { le32(&h, 40) as u64 }, true) } else { (le32(&h, 40) as u64, false) };
    let t = s.get(at, size)?;
    let mut m = Mixed::new("Dbpf");
    let mut p = 0;
    let mut same = [None; 4];
    let flags = if two && size >= 4 { le32(&t, 0) } else { 0 };
    if two {
        p = 4;
        for (i, x) in same.iter_mut().enumerate() {
            if flags >> i & 1 != 0 {
                *x = Some(le32(t.get(p..p + 4).ok_or_else(|| dat("DBPF index"))?, 0));
                p += 4;
            }
        }
    }
    let wide = !two && le32(&h, 32) == 7 && le32(&h, 60) >= 2;
    for _ in 0..n {
        let mut w = || -> Result<u32> {
            p += 4;
            Ok(le32(t.get(p - 4..p).ok_or_else(|| dat("DBPF index"))?, 0))
        };
        let (ty, gr, hi, lo, o, z, mem, comp);
        if two {
            let mut k = [0; 4];
            for (k, s) in k.iter_mut().zip(same) {
                *k = match s {
                    Some(v) => v,
                    None => w()?,
                };
            }
            [ty, gr, hi, lo] = k;
            o = w()?;
            let c = w()?;
            z = c & 0x7fffffff;
            mem = w()?;
            comp = if c >> 31 != 0 { w()? as u16 } else { 0 };
        } else {
            (ty, gr) = (w()?, w()?);
            lo = w()?;
            hi = if wide { w()? } else { 0 };
            (o, z) = (w()?, w()?);
            (mem, comp) = (z, 1);
        }
        if comp == 0xffe0 {
            continue; // deleted
        }
        let src = part(&s, o as u64, z as u64);
        let hd = src.upto(0, 9)?;
        let ref_ = hd.len() == 9 && comp != 0 && comp != 0x5a42 && ty != 0xe86b1eef && (hd[1] == 0xfb && hd[0] & 0x2e == 0 && hd[0] & 0x10 != 0 || hd[4] & 0x3e == 0x10 && hd[5] == 0xfb && le32(&hd, 0) == z);
        let name = if two || wide { format!("{ty:08X}-{gr:08X}-{hi:08X}{lo:08X}.{}", dbpf_ext(ty, maj == 2 && min == 1)) } else { format!("{ty:08X}-{gr:08X}-{lo:08X}.{}", dbpf_ext(ty, false)) };
        let c2 = src.clone();
        if comp == 0x5a42 {
            m.packed(&name, mem as u64, z as u64, "Deflate", Box::new(move || Ok(zlib(Box::new(c2.reader(0, c2.len()))))));
        } else if ref_ {
            let k = if hd[1] == 0xfb { 0 } else { 4 };
            let b = |a: usize, n: usize| hd.get(a..a + n).map_or(0, |x| x.iter().fold(0u64, |a, b| a << 8 | *b as u64));
            let size = if hd[k] & 0x80 != 0 { b(k + 2, 4) } else { b(k + 2, 3) };
            m.packed(&name, size, z as u64, "RefPack", made(move || refpack(&whole(&c2)?)));
        } else {
            m.plain(&name, src.clone());
        }
        m.f.raw(src, comp as u64 | (ref_ as u64) << 16 | (mem as u64) << 32, &[]);
    }
    m.f.a.head = h;
    m.f.a.head.push(wide as u8);
    m.f.a.props.push(("Version".into(), format!("{maj}.{min}")));
    m.done()
}

// ------------------------------------------------------------- Total War

pub fn is_tw(h: &[u8]) -> bool {
    h.len() > 28 && h.starts_with(b"PFH") && matches!(h[3], b'0' | b'2'..=b'6')
}
pub fn open_tw(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 40)?;
    if !is_tw(&h) {
        return Err(Error::NotArchive);
    }
    let v = h[3] - b'0';
    let mask = le32(&h, 4);
    if mask & 0x80 != 0 || mask & 0x10 != 0 {
        return Err(Error::Unsupported("encrypted Total War packs".into()));
    }
    let (pl, n, l) = (le32(&h, 12) as u64, le32(&h, 16) as usize, le32(&h, 20) as u64);
    let at = match v {
        0 => 24,
        2 | 3 => 32,
        6 => 28 + 280,
        _ => 28 + if mask & 0x100 != 0 { 20 } else { 0 },
    };
    let t = s.get(at + pl, usize::try_from(l).map_err(|_| dat("pack index"))?)?;
    let mut o = at + pl + l;
    let mut m = Mixed::new("TotalWar");
    let mut p = 0;
    let e = || dat("pack index");
    for _ in 0..n {
        let mut time = 0;
        let z = le32(t.get(p..p + 4).ok_or_else(e)?, 0) as u64;
        p += 4;
        if mask & 0x40 != 0 {
            let k = if v == 2 || v == 3 { 8 } else { 4 };
            let x = t.get(p..p + k).ok_or_else(e)?;
            time = if k == 8 { le64(x, 0) } else { le32(x, 0) as u64 };
            p += k;
        }
        let c = v >= 5 && *t.get(p).ok_or_else(e)? != 0;
        p += (v >= 5) as usize;
        let nm = cstr(&t[p.min(t.len())..]);
        p += nm.len() + 1;
        let src = part(&s, o, z);
        o += z;
        let name = text(nm);
        if c {
            let x = src.upto(0, 9)?;
            if x.len() < 9 {
                return Err(e());
            }
            let size = le32(&x, 0) as u64;
            let k = le32(&x, 4);
            let s2 = src.clone();
            let how = if k == 0xfd2fb528 { "ZSTD" } else if k == 0x184d2204 { "LZ4" } else { "LZMA" };
            m.packed(&name, size, z, how, Box::new(move || {
                let mut b = ByteIn::new(Box::new(s2.reader(4, s2.len())));
                Ok(match k {
                    0xfd2fb528 => Box::new(zstd::ZstdDecoder::new(b)),
                    0x184d2204 => Box::new(lz4::FrameDecoder::new(b, lz4::Kind::Lz4)),
                    _ => {
                        let mut pr = [0; 5];
                        b.read_exact(&mut pr)?;
                        Box::new(LzmaDecoder::new(b, &pr, Some(size))?)
                    }
                })
            }));
        } else {
            m.plain(&name, src.clone());
        }
        m.f.raw(src, c as u64, &time.to_le_bytes());
    }
    m.f.a.head = s.get(0, (at + pl) as usize)?;
    m.f.a.props.push(("Version".into(), text(&h[..4])));
    m.f.a.props.push(("Kind".into(), ["Boot", "Release", "Patch", "Mod", "Movie"].get((mask & 15) as usize).unwrap_or(&"Other").to_string()));
    m.done()
}

// ----------------------------------------------------- League of Legends

pub fn is_riot(h: &[u8]) -> bool {
    h.len() > 12 && h.starts_with(b"RW") && (1..=3).contains(&h[2]) && h[3] < 10
}
pub fn open_riot(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 272)?;
    if !is_riot(&h) {
        return Err(Error::NotArchive);
    }
    let v = h[2];
    let (at, each, n) = match v {
        1 => (le16(&h, 4) as u64, le16(&h, 6) as u64, le32(&h, 8)),
        2 if h.len() >= 104 => (le16(&h, 96) as u64, le16(&h, 98) as u64, le32(&h, 100)),
        3 if h.len() == 272 => (272, 32, le32(&h, 268)),
        _ => return Err(dat("WAD header")),
    };
    if each < 24 || at == 0 {
        return Err(dat("WAD header"));
    }
    let t = table(&s, at, n as u64, each)?;
    let mut names: HashMap<u64, String> = t.chunks(each as usize).map(|e| (le64(e, 0), String::new())).collect();
    find_names(&["lol.txt"], None, |l| {
        let l = l.split_once(' ').filter(|x| x.0.len() == 16).map_or(l, |x| x.1);
        if let Some(n) = names.get_mut(&riot_hash(l)) {
            *n = l.into();
        }
    });
    let mut m = Mixed::new("Riot");
    // The parts that many small zstd frames make up.
    for e in t.chunks(each as usize) {
        let (k, o, z, size, ty) = (le64(e, 0), le32(e, 8) as u64, le32(e, 12) as u64, le32(e, 16) as u64, e[20] & 15);
        let src = part(&s, o, z);
        let name = match &names[&k] {
            n if n.is_empty() => format!("{k:016x}{}", if ty == 0 { guess(&src) } else { "" }),
            n => n.clone(),
        };
        let c = src.clone();
        match ty {
            0 | 2 => {
                m.plain(&name, src.clone());
            }
            1 => {
                m.packed(&name, size, z, "gzip", Box::new(move || {
                    let a = super::single::open_gz(c.clone(), &OpenOpts::default())?;
                    a.stream(0)
                }));
            }
            3 => {
                m.packed(&name, size, z, "ZSTD", Box::new(move || Ok(Box::new(zstd::ZstdDecoder::new(ByteIn::new(Box::new(c.reader(0, c.len()))))))));
            }
            // Pieces of zstd, the first of which may be stored.
            4 => {
                m.packed(&name, size, z, "ZSTD", made(move || {
                    let d = whole(&c)?;
                    let f = d.windows(4).position(|w| le32(w, 0) == 0xfd2fb528).unwrap_or(d.len());
                    let mut o = d[..f].to_vec();
                    zstd::ZstdDecoder::new(ByteIn::new(Box::new(Cursor::new(d[f..].to_vec())))).take(size).read_to_end(&mut o)?;
                    Ok(o)
                }));
            }
            _ => return Err(dat("WAD entry")),
        }
        m.f.raw(src, 0, e);
    }
    m.f.a.head = h[..at.min(h.len() as u64) as usize].to_vec();
    m.f.a.props.push(("Version".into(), format!("{v}.{}", h[3])));
    m.done()
}
pub(super) fn riot_hash(n: &str) -> u64 {
    xxhash_rust::xxh64::xxh64(n.to_ascii_lowercase().as_bytes(), 0)
}
/// An extension for data without a name.
pub(super) fn guess(s: &Source) -> &'static str {
    let h = s.upto(0, 16).unwrap_or_default();
    let is = |m: &[u8]| h.starts_with(m);
    match () {
        _ if is(b"DDS ") => ".dds",
        _ if is(b"\x89PNG") => ".png",
        _ if is(b"OggS") => ".ogg",
        _ if is(b"RIFF") => ".wav",
        _ if is(b"BKHD") => ".bnk",
        _ if is(b"AKPK") => ".wpk",
        _ if is(b"r3d2") => ".r3d2",
        _ if is(b"PROP") || is(b"PTCH") => ".bin",
        _ if is(b"TEX\0") => ".tex",
        _ if is(b"\xff\xd8\xff") => ".jpg",
        _ if is(b"\x1bLua") => ".luac",
        _ if is(b"<?xml") => ".xml",
        _ => "",
    }
}

// ---------------------------------------------------------- FromSoftware

/// The bits of these flags are the other way round in some games.
fn rev(b: u8, big: bool) -> u8 {
    if big { b } else { b.reverse_bits() }
}
pub(super) struct Bnd {
    pub v4: bool,
    pub big: bool,
    pub bits: bool,
    pub wide: bool,
    /// ids 2, names 4 and 8, long offsets 16, compression 32
    pub fmt: u8,
    pub ext: u8,
}
pub(super) fn bnd_head(h: &[u8]) -> Option<Bnd> {
    if h.len() < 0x40 {
        return None;
    }
    if h.starts_with(b"BND4") || h.starts_with(b"BHF4") {
        let bits = h[10] == 0;
        return Some(Bnd { v4: true, big: h[9] != 0, bits, wide: h[0x30] != 0, fmt: rev_fmt(h[0x31], bits), ext: h[0x32] });
    }
    if h.starts_with(b"BND3") || h.starts_with(b"BHF3") {
        let bits = h[14] != 0;
        let fmt = rev_fmt(h[12], bits || h[12] & 1 != 0 && h[12] & 0x80 == 0);
        return Some(Bnd { v4: false, big: h[13] != 0, bits, wide: false, fmt, ext: 0 });
    }
    None
}
fn rev_fmt(b: u8, bits: bool) -> u8 {
    if bits || b & 1 != 0 && b & 0x80 == 0 { b } else { b.reverse_bits() }
}
fn sjis(b: &[u8]) -> String {
    encoding_rs::SHIFT_JIS.decode(cstr(b)).0.into_owned()
}
pub(super) fn wstr(b: &[u8], big: bool) -> String {
    let n = b.chunks_exact(2).position(|c| c == [0, 0]).map_or(b.len() / 2 * 2, |n| n * 2);
    if big { utf16be(&b[..n]) } else { utf16le(&b[..n]) }
}
pub fn is_bnd(h: &[u8]) -> bool {
    h.len() > 0x40 && (h.starts_with(b"BND3") || h.starts_with(b"BND4") || h.starts_with(b"BHF3") || h.starts_with(b"BHF4"))
}
pub fn open_bnd(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 0x44)?;
    let b = bnd_head(&h).ok_or(Error::NotArchive)?;
    // A BHF holds the list only; the data is in the .bdt beside it.
    let data = if h.starts_with(b"BHF") {
        let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
        let ext = o.name.rsplit_once('.').map_or("", |x| x.1);
        let want = [format!("{stem}.{}", ext.to_lowercase().replace("bhd", "bdt")), format!("{stem}.bdt")];
        want.iter().find_map(|n| (o.volumes)(n)).ok_or_else(|| Error::Msg(format!("{} is missing beside this file", want[0])))?
    } else {
        s.clone()
    };
    let w = |b_: &[u8], o| u32e(b_, o, b.big);
    let q = |b_: &[u8], o: usize| if b.big { be64(b_, o) } else { le64(b_, o) };
    let (n, at, each) = if b.v4 {
        (w(&h, 12) as u64, q(&h, 0x10), q(&h, 0x20))
    } else {
        // Records of BND3 have no size field.
        let e = 12 + if b.fmt & 16 != 0 { 4 } else { 0 } + if b.fmt & 2 != 0 { 4 } else { 0 } + if b.fmt & 12 != 0 { 4 } else { 0 } + if b.fmt & 32 != 0 { 4 } else { 0 };
        (w(&h, 16) as u64, 0x20, e)
    };
    if !(8..=64).contains(&each) {
        return Err(dat("binder"));
    }
    let t = table(&s, at, n, each)?;
    let mut m = Mixed::new("FromSoft");
    let bad = || dat("binder");
    for (i, e) in t.chunks(each as usize).enumerate() {
        let flags = rev(e[0], b.bits);
        let mut p = if b.v4 { 8 } else { 4 };
        let mut num = |long: bool| -> Result<u64> {
            let k = if long { 8 } else { 4 };
            let x = e.get(p..p + k).ok_or_else(bad)?;
            p += k;
            Ok(if long { q(x, 0) } else { w(x, 0) as u64 })
        };
        let z = num(b.v4)?;
        let mut size = if b.v4 && b.fmt & 32 != 0 { num(true)? } else { z };
        let off = num(b.fmt & 16 != 0)?;
        let id = if b.fmt & 2 != 0 { num(false)? as u32 } else { u32::MAX };
        let name = if b.fmt & 12 != 0 {
            let no = num(false)? as u64;
            let x = s.upto(no, 1024)?;
            if b.wide { wstr(&x, b.big) } else { sjis(&x) }
        } else {
            String::new()
        };
        if !b.v4 && b.fmt & 32 != 0 {
            size = num(false)?;
        }
        let mut full = name.clone();
        if full.is_empty() {
            full = format!("{:05}", if id == u32::MAX { i as u32 } else { id });
        }
        // N:\GR\data\... names a disk of the developers.
        let short = full.get(1..3).filter(|x| *x == ":\\").map_or(&*full, |_| &full[3..]);
        let src = part(&data, off, z);
        if flags & 1 != 0 {
            let c = src.clone();
            m.packed(short, size, z, "DCX", made(move || dcx(&whole(&c)?).map(|x| x.0)));
        } else {
            m.plain(short, src.clone());
        }
        let mut x = vec![e[0]];
        x.extend(id.to_le_bytes());
        x.extend(size.to_le_bytes());
        x.extend(name.bytes());
        m.f.raw(src, 0, &x);
    }
    m.f.a.head = h[..0x40].to_vec();
    m.f.a.props.push(("Version".into(), format!("{} {}", text(&h[..4]), text(cstr(if b.v4 { &h[0x18..0x20] } else { &h[4..12] })))));
    m.done()
}
/// Contents, and the name of the compression.
pub(super) fn dcx(d: &[u8]) -> Result<(Vec<u8>, String)> {
    let e = || dat("DCX");
    let at = |p: usize, n: usize| d.get(p..p + n).ok_or_else(e);
    let (mut p, size, kind);
    let z;
    if d.starts_with(b"DCP\0") {
        kind = text(at(4, 4)?);
        p = 0x20;
        let s = at(p, 12)?;
        (size, z) = (be32(s, 4) as usize, be32(s, 8) as usize);
        p += 12;
    } else if d.starts_with(b"DCX\0") && d.len() > 0x4c {
        size = be32(d, 0x1c) as usize;
        z = be32(d, 0x20) as usize;
        kind = text(&d[0x28..0x2c]);
        let dca = d.windows(4).position(|w| w == b"DCA\0").ok_or_else(e)?;
        p = dca + be32(at(dca + 4, 4)?, 0) as usize;
        if kind == "EDGE" {
            // Blocks of 64 KB; their list comes before the data.
            let g = d.windows(4).position(|w| w == b"EgdT").ok_or_else(e)?;
            let n = be32(at(g + 0x1c, 4)?, 0) as usize;
            let mut o = Vec::with_capacity(size.min(n << 16));
            for i in 0..n {
                let x = at(g + 0x24 + i * 16, 16)?;
                let c = at(p + be32(x, 4) as usize, be32(x, 8) as usize)?;
                if be32(x, 12) == 1 {
                    let left = size.saturating_sub(o.len()).min(1 << 16) as u64;
                    Inflate::new(ByteIn::new(Box::new(Cursor::new(c.to_vec()))), false).take(left).read_to_end(&mut o)?;
                } else {
                    o.extend(c);
                }
            }
            return if o.len() == size { Ok((o, kind)) } else { Err(e()) };
        }
    } else {
        return Err(e());
    }
    let c = d.get(p..).ok_or_else(e)?;
    let c = &c[..z.min(c.len())];
    check_mem(size as u64)?;
    let mut o = vec![];
    match &*kind {
        "DFLT" => {
            zlib(Box::new(Cursor::new(c.to_vec()))).take(size as u64).read_to_end(&mut o)?;
        }
        "ZSTD" => {
            zstd::ZstdDecoder::new(ByteIn::new(Box::new(Cursor::new(c.to_vec())))).take(size as u64).read_to_end(&mut o)?;
        }
        "KRAK" => o = super::rpf::oodle(c, size)?,
        k => return Err(Error::Unsupported(format!("DCX compression {k}"))),
    }
    if o.len() != size { Err(e()) } else { Ok((o, kind)) }
}
pub fn open_dcx(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 0x30)?;
    let old = h.starts_with(b"DCP\0");
    if h.len() < 0x30 || !old && !h.starts_with(b"DCX\0") {
        return Err(Error::NotArchive);
    }
    let size = be32(&h, if old { 0x24 } else { 0x1c }) as u64;
    if size > s.len().saturating_mul(1100).max(64 << 20) {
        return Err(dat("DCX size"));
    }
    let n = super::single::inner_name(o.name.rsplit(['/', '\\']).next().unwrap_or(""), &[(".dcx", "")]);
    let mut m = Mixed::new("Dcx");
    let k = text(cstr(if old { &h[4..8] } else { &h[0x28..0x2c] }));
    let c = s.clone();
    m.packed(&n, size, s.len(), &k, made(move || dcx(&whole(&c)?).map(|x| x.0)));
    m.f.a.main = Some(0);
    m.done()
}

// --------------------------------------------------------------- Minecraft

pub fn open_mca(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 8192 {
        return Err(Error::NotArchive);
    }
    let t = s.get(0, 8192)?;
    let mut m = Mixed::new("Minecraft");
    // r.<x>.<z>.mca: the place of the region gives those of its chunks.
    let nm = o.name.rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let xz: Vec<i64> = nm.split('.').filter_map(|x| x.parse().ok()).take(2).collect();
    let (rx, rz) = if let [a, b] = xz[..] { (a.clamp(-1 << 20, 1 << 20), b.clamp(-1 << 20, 1 << 20)) } else { (0, 0) };
    for i in 0..1024usize {
        let l = be32(&t, i * 4);
        if l == 0 {
            continue;
        }
        let at = (l >> 8) as u64 * 4096;
        let h = s.upto(at, 5)?;
        if at < 8192 || h.len() < 5 || le32(&h, 0) == 0 {
            return if m.f.a.items.is_empty() { Err(Error::NotArchive) } else { Err(dat("region file")) };
        }
        let (z, c) = (be32(&h, 0) as u64, h[4]);
        if z == 0 || z > (l & 255) as u64 * 4096 {
            return Err(if m.f.a.items.is_empty() { Error::NotArchive } else { dat("region file") });
        }
        let (cx, cz) = (rx * 32 + (i % 32) as i64, rz * 32 + (i / 32) as i64);
        let src = if c & 128 != 0 {
            match (o.volumes)(&format!("c.{cx}.{cz}.mcc")) {
                Some(s) => s,
                None => continue,
            }
        } else {
            part(&s, at + 5, z - 1)
        };
        let k = src.clone();
        let d = move || -> Result<Rd> {
            let r: Rd = Box::new(k.reader(0, k.len()));
            Ok(match c & 127 {
                1 => super::single::open_gz(k.clone(), &OpenOpts::default())?.stream(0)?,
                2 => zlib(r),
                3 => r,
                _ => return Err(Error::Unsupported("this compression of chunks".into())),
            })
        };
        // Its size is not written down anywhere.
        let mut size = 0;
        let mut r = d()?;
        let mut b = vec![0; 1 << 16];
        loop {
            let n = r.read(&mut b)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            if size > 1 << 28 {
                return Err(dat("chunk"));
            }
        }
        let e = m.packed(&format!("chunk.{cx}.{cz}.nbt"), size, z - 1, ["", "gzip", "Deflate", ""][(c & 3) as usize], Box::new(d));
        e.mtime = Some(be32(&t, 4096 + i * 4)).filter(|t| *t > 0).map(|t| from_unix(t as i64, 0));
        m.f.raw(src, (c & 127) as u64, &(i as u32).to_le_bytes());
    }
    if m.f.a.items.is_empty() { Err(Error::NotArchive) } else { m.done() }
}

// ------------------------------------------------------------- PlayStation

struct Psarc {
    s: Source,
    /// Place and packed size of each block.
    b: Vec<(u64, u32)>,
    bs: u64,
    size: u64,
    lzma: bool,
}
impl super::fs::Blocks for Psarc {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let (at, z) = *self.b.get(i as usize).ok_or_else(|| dat("PSARC"))?;
        let want = (self.size - i * self.bs).min(self.bs);
        if z == 0 {
            return Ok(self.s.get(at, want as usize)?);
        }
        let d = self.s.get(at, z as usize)?;
        let mut o = vec![];
        if self.lzma && d.len() > 13 && d[0] == 0x5d {
            LzmaDecoder::new(ByteIn::new(Box::new(Cursor::new(d[13..].to_vec()))), &d[..5], Some(want))?.read_to_end(&mut o)?;
        } else if !self.lzma && d.len() > 2 && d[0] == 0x78 && be16(&d, 0) % 31 == 0 {
            zlib(Box::new(Cursor::new(d.clone()))).take(want).read_to_end(&mut o)?;
        }
        if o.len() as u64 != want {
            if d.len() as u64 != want {
                return Err(dat("PSARC block"));
            }
            o = d;
        }
        Ok(o)
    }
}
pub fn open_psarc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if !h.starts_with(b"PSAR") {
        return Err(Error::NotArchive);
    }
    let (toc, each, n, bs, flags) = (be32(&h, 12) as u64, be32(&h, 16) as u64, be32(&h, 20) as u64, be32(&h, 24), be32(&h, 28));
    if flags & 4 != 0 {
        return Err(Error::Unsupported("encrypted PSARC".into()));
    }
    if each < 30 || !bs.is_power_of_two() || !(1 << 10..=1 << 24).contains(&bs) || n == 0 {
        return Err(dat("PSARC header"));
    }
    let lzma = &h[8..12] == b"lzma";
    let t = table(&s, 32, n, each)?;
    let w = if bs <= 1 << 16 { 2 } else if bs <= 1 << 24 { 3 } else { 4 };
    let bt = 32 + n * each;
    let z = s.get(bt, toc.checked_sub(bt).ok_or_else(|| dat("PSARC header"))? as usize)?;
    let zs: Vec<u32> = z.chunks_exact(w).map(|x| x.iter().fold(0, |a, b| a << 8 | *b as u32)).collect();
    let file = |e: &[u8]| -> Result<(Source, u64)> {
        let num = |o: usize| e[o..o + 5].iter().fold(0u64, |a, b| a << 8 | *b as u64);
        let (first, size, mut at) = (be32(e, 16) as usize, num(20), num(25));
        let k = size.div_ceil(bs as u64) as usize;
        let list = zs.get(first..first.saturating_add(k)).ok_or_else(|| dat("PSARC file"))?;
        let mut b = Vec::with_capacity(k);
        let from = at;
        for (i, z) in list.iter().enumerate() {
            b.push((at, *z));
            at += if *z == 0 { (size - i as u64 * bs as u64).min(bs as u64) } else { *z as u64 };
        }
        Ok((super::fs::Cached::new(Psarc { s: s.clone(), b, bs: bs as u64, size, lzma }), at - from))
    };
    let mut names = vec![];
    file(&t[..each as usize])?.0.reader(0, 1 << 28).read_to_end(&mut names)?;
    let names: Vec<&[u8]> = names.split(|b| *b == b'\n').collect();
    let mut f = Files::new("Psarc");
    for (i, e) in t.chunks(each as usize).enumerate().skip(1) {
        let (src, z) = file(e)?;
        let nm = names.get(i - 1).map_or(format!("{i:05}"), |n| text(n));
        let x = f.add(&nm, src.len(), src);
        x.packed = Some(z);
        x.method = if lzma { "LZMA" } else { "Deflate" }.into();
        let num = |o: usize| e[o..o + 5].iter().fold(0u64, |a, b| a << 8 | *b as u64);
        let k = num(20).div_ceil(bs as u64) as usize;
        let mut rec = e[..16].to_vec();
        for v in &zs[be32(e, 16) as usize..][..k] {
            rec.extend(v.to_le_bytes());
        }
        f.raw(part(&s, num(25), z), 1, &rec);
    }
    f.a.head = h;
    f.a.done()
}
pub(super) const PBP: [&str; 8] = ["PARAM.SFO", "ICON0.PNG", "ICON1.PMF", "PIC0.PNG", "PIC1.PNG", "SND0.AT3", "DATA.PSP", "DATA.PSAR"];
pub fn open_pbp(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 40)?;
    if !h.starts_with(b"\0PBP") {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("Pbp");
    for (i, n) in PBP.iter().enumerate() {
        let a = le32(&h, 8 + i * 4) as u64;
        let b = if i == 7 { s.len() } else { le32(&h, 12 + i * 4) as u64 };
        let l = b.checked_sub(a).ok_or_else(|| dat("PBP header"))?;
        if l > 0 {
            f.add(n, l, part(&s, a, l));
        }
    }
    f.a.head = h[4..8].to_vec();
    f.a.done()
}

// ------------------------------------------------------------ Switch, 3DS

fn pfs(s: &Source, f: &mut Files, at: &str, hash: bool) -> Result<()> {
    let h = s.get(0, 16)?;
    if !h.starts_with(if hash { b"HFS0" } else { b"PFS0" }) {
        return Err(Error::NotArchive);
    }
    let (n, l, each) = (le32(&h, 4) as u64, le32(&h, 8) as u64, if hash { 64 } else { 24 });
    let t = table(s, 16, n, each)?;
    let names = s.get(16 + n * each, l as usize)?;
    let data = 16 + n * each + l;
    for e in t.chunks(each as usize) {
        let (o, l) = (le64(e, 0), le64(e, 8));
        let src = part(s, data.saturating_add(o), l);
        f.add(&format!("{at}{}", name_at(&names, le32(e, 16) as usize)), l, src);
    }
    Ok(())
}
pub fn open_nsp(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut f = Files::new("Nsp");
    pfs(&s, &mut f, "", false)?;
    f.a.done()
}
pub fn is_xci(h: &[u8]) -> bool {
    h.len() > 0x200 && &h[0x100..0x104] == b"HEAD" && le64(h, 0x130) >= 0x200 && le64(h, 0x130) < 1 << 32
}
pub fn open_xci(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x201)?;
    if !is_xci(&h) {
        return Err(Error::NotArchive);
    }
    let mut top = Files::new("");
    let root = le64(&h, 0x130);
    pfs(&part(&s, root, u64::MAX), &mut top, "", true)?;
    let mut f = Files::new("Xci");
    for (e, d) in top.a.items.iter().zip(&top.a.data) {
        let d = d.as_ref().unwrap();
        if d.len() > 16 && pfs(d, &mut f, &format!("{}/", e.path), true).is_err() {
            f.add(&e.path, d.len(), d.clone());
        }
    }
    f.a.done()
}
/// One program of a 3DS title. Encrypted ones come out as they are.
fn ncch(s: &Source, f: &mut Files, at: &str) -> Result<()> {
    let h = s.get(0, 0x200)?;
    if &h[0x100..0x104] != b"NCCH" {
        return Err(dat("NCCH"));
    }
    if h[0x18f] & 4 == 0 {
        f.add(&format!("{at}encrypted.ncch"), s.len(), s.clone());
        return Ok(());
    }
    let w = |o| le32(&h, o) as u64 * 512;
    if le32(&h, 0x180) > 0 {
        f.add(&format!("{at}exheader.bin"), 0x800, part(s, 0x200, 0x800));
    }
    for (n, o) in [("logo.bin", 0x198), ("plain.bin", 0x190)] {
        if w(o + 4) > 0 {
            f.add(&format!("{at}{n}"), w(o + 4), part(s, w(o), w(o + 4)));
        }
    }
    if w(0x1a4) > 0 {
        let x = part(s, w(0x1a0), w(0x1a4));
        for e in x.get(0, 160)?.chunks(16).filter(|e| e[0] != 0) {
            let l = le32(e, 12) as u64;
            f.add(&format!("{at}exefs/{}", text(cstr(&e[..8]))), l, part(&x, 512 + le32(e, 8) as u64, l));
        }
    }
    if w(0x1b4) > 0 {
        let r = part(s, w(0x1b0), w(0x1b4));
        let i = r.get(0, 0x60)?;
        if !i.starts_with(b"IVFC") {
            return Err(dat("RomFS"));
        }
        // Level 3 comes first, after the table of hashes of hashes.
        let l3 = (0x60 + le32(&i, 8) as u64).next_multiple_of(1u64 << le32(&i, 0x4c).min(20));
        romfs3(&part(&r, l3, u64::MAX), f, &format!("{at}romfs/"))?;
    }
    Ok(())
}
fn romfs3(s: &Source, f: &mut Files, at: &str) -> Result<()> {
    let h = s.get(0, 40)?;
    let w = |o| le32(&h, o);
    if w(0) != 40 {
        return Err(dat("RomFS"));
    }
    let (dirs, files) = (s.get(w(12) as u64, w(16) as usize)?, s.get(w(28) as u64, w(32) as usize)?);
    let data = w(36) as u64;
    let nm = |t: &[u8], o: usize| t.get(o..o + 4).map(|n| le32(n, 0) as usize).and_then(|n| t.get(o + 4..(o + 4).checked_add(n)?)).map(utf16le).ok_or_else(|| dat("RomFS"));
    let mut todo = vec![(0usize, at.to_string())];
    let mut left = dirs.len() / 24 + files.len() / 32 + 1;
    while let Some((d, p)) = todo.pop() {
        let e = dirs.get(d..d.saturating_add(24)).ok_or_else(|| dat("RomFS"))?;
        let mut c = le32(e, 8);
        while c != u32::MAX {
            left = left.checked_sub(1).ok_or_else(|| dat("RomFS"))?;
            let x = dirs.get(c as usize..(c as usize).saturating_add(24)).ok_or_else(|| dat("RomFS"))?;
            todo.push((c as usize, format!("{p}{}/", nm(&dirs, c as usize + 20)?)));
            c = le32(x, 4);
        }
        let mut c = le32(e, 12);
        while c != u32::MAX {
            left = left.checked_sub(1).ok_or_else(|| dat("RomFS"))?;
            let x = files.get(c as usize..(c as usize).saturating_add(32)).ok_or_else(|| dat("RomFS"))?;
            let (o, l) = (le64(x, 8), le64(x, 16));
            f.add(&format!("{p}{}", nm(&files, c as usize + 28)?), l, part(s, data.saturating_add(o), l));
            c = le32(x, 4);
        }
    }
    Ok(())
}
pub fn is_3ds(h: &[u8]) -> bool {
    h.len() > 0x200 && (&h[0x100..0x104] == b"NCSD" || &h[0x100..0x104] == b"NCCH")
}
pub fn open_3ds(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x201)?;
    if !is_3ds(&h) {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("3ds");
    if &h[0x100..0x104] == b"NCCH" {
        ncch(&s, &mut f, "")?;
    } else {
        for i in 0..8 {
            let (o, l) = (le32(&h, 0x120 + i * 8) as u64 * 512, le32(&h, 0x124 + i * 8) as u64 * 512);
            if l > 0 {
                ncch(&part(&s, o, l), &mut f, &format!("{}/", ["game", "manual", "download play", "3", "4", "5", "update new 3ds", "update"][i]))?;
            }
        }
    }
    f.a.done()
}
pub fn is_cia(h: &[u8]) -> bool {
    h.len() > 32 && le32(h, 0) == 0x2020 && le16(h, 4) == 0 && le32(h, 8) == 0xa00 && le32(h, 12) == 0x350
}
pub fn open_cia(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x2020)?;
    if !is_cia(&h) {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("Cia");
    let mut at = 0x2040u64;
    let mut tmd = (0, 0);
    for (n, o) in [("cert.bin", 8), ("ticket.bin", 12), ("title.tmd", 16)] {
        let l = le32(&h, o) as u64;
        f.add(n, l, part(&s, at, l));
        tmd = (at, l);
        at = (at + l).next_multiple_of(64);
    }
    // A signature of 4 + 0x100 + 0x3c bytes stands before the title's data.
    let t = s.get(tmd.0, tmd.1 as usize)?;
    let n = t.get(0x1de..0x1e0).map_or(0, |b| be16(b, 0)) as usize;
    for i in 0..n {
        let e = t.get(0xb04 + i * 0x30..0xb04 + i * 0x30 + 0x30).ok_or_else(|| dat("title data"))?;
        let l = be64(e, 8);
        let src = part(&s, at, l);
        at = at.checked_add(l).ok_or_else(|| dat("title data"))?;
        if be16(e, 6) & 1 != 0 || ncch(&src, &mut f, &format!("{:04x}/", be16(e, 4))).is_err() {
            f.add(&format!("{:08x}.app", be32(e, 0)), l, src);
        }
    }
    let l = le32(&h, 20) as u64;
    if l > 0 {
        f.add("meta.bin", l, part(&s, at.next_multiple_of(64), l));
    }
    f.a.done()
}

// ------------------------------------------------------------ Wwise, FMOD

pub fn open_bnk(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !s.upto(0, 4)?.starts_with(b"BKHD") {
        return Err(Error::NotArchive);
    }
    let mut p = 0;
    let (mut idx, mut data) = (None, None);
    let mut f = Files::new("Bnk");
    f.whole(&s);
    while p + 8 <= s.len() {
        let h = s.get(p, 8)?;
        let l = le32(&h, 4) as u64;
        match &h[..4] {
            b"DIDX" => idx = Some((p + 8, l)),
            b"DATA" => data = Some((p + 8, l)),
            k => {
                f.add(&format!("{}.bin", text(k)), l, part(&s, p + 8, l));
            }
        }
        p += 8 + l;
    }
    if let (Some((i, n)), Some((d, _))) = (idx, data) {
        for e in table(&s, i, n / 12, 12)?.chunks(12) {
            let l = le32(e, 8) as u64;
            f.add(&format!("{}.wem", le32(e, 0)), l, part(&s, d + le32(e, 4) as u64, l));
        }
    }
    f.a.done()
}
pub fn open_akpk(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if !h.starts_with(b"AKPK") {
        return Err(Error::NotArchive);
    }
    let big = le32(&h, 8) != 1;
    let w = |b: &[u8], o| u32e(b, o, big);
    let head = w(&h, 4) as usize + 8;
    let ext = w(&h, 12) as usize + w(&h, 16) as usize + w(&h, 20) as usize + 0x10 + 8 < head;
    let t = s.get(0, head)?;
    let mut p = if ext { 0x1c } else { 0x18 };
    let lens = [w(&h, 12) as usize, w(&h, 16) as usize, w(&h, 20) as usize, if ext { w(&h, 24) as usize } else { 0 }];
    let get = |o: usize, n: usize| t.get(o..o.saturating_add(n)).ok_or_else(|| dat("AKPK"));
    let lb = get(p, lens[0])?;
    let mut lang = HashMap::new();
    for i in 0..if lb.len() >= 4 { (w(lb, 0) as usize).min(256) } else { 0 } {
        let Some(e) = lb.get(4 + i * 8..12 + i * 8) else { break };
        let n = lb.get(w(e, 0) as usize..).unwrap_or(b"");
        lang.insert(w(e, 4), if n.get(1) == Some(&0) { wstr(n, false) } else if n.first() == Some(&0) { wstr(n, true) } else { text(cstr(n)) });
    }
    p += lens[0];
    let mut f = Files::new("Akpk");
    f.whole(&s);
    let mut here = if ext { 0x1c } else { 0x18 } + lens[0] as u64;
    for (k, dir) in ["banks", "sounds", "external"].iter().enumerate() {
        let b = get(p, lens[k + 1])?;
        p += lens[k + 1];
        let from = here;
        here += lens[k + 1] as u64;
        if b.len() < 4 {
            continue;
        }
        let each = if k == 2 { 24 } else { 20 };
        for (i, e) in b[4..].chunks_exact(each).take(w(b, 0) as usize).enumerate() {
            let (id, e) = if k == 2 { (if big { be64(e, 0) } else { le64(e, 0) }, &e[4..]) } else { (w(e, 0) as u64, e) };
            let (block, l, at, lg) = (w(e, 4) as u64, w(e, 8) as u64, w(e, 12) as u64, w(e, 16));
            let at = at.saturating_mul(block.max(1));
            let l_ = lang.get(&lg).filter(|_| lg != 0).map_or(String::new(), |l| format!("{l}/"));
            f.add(&format!("{dir}/{l_}{id}.{}", if k == 0 { "bnk" } else { "wem" }), l, part(&s, at, l));
            let q = from + 4 + i as u64 * each as u64 + if k == 2 { 4 } else { 0 };
            f.slot(q + 12, q + 8, !big as u8, block.max(1));
        }
    }
    f.a.done()
}
pub fn is_fsb(h: &[u8]) -> bool {
    h.starts_with(b"FSB5") && h.len() > 60
}
/// Every sample becomes an FSB of its own, which players of FMOD take.
pub fn open_fsb(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 64)?;
    if !is_fsb(&h) {
        return Err(Error::NotArchive);
    }
    let w = |o| le32(&h, o) as u64;
    let head = if w(4) == 0 { 64 } else { 60 };
    let (n, sh, nl, dl) = (w(8), w(12), w(16), w(20));
    let t = s.get(head, sh as usize)?;
    let names = s.get(head + sh, nl as usize)?;
    let data = head + sh + nl;
    let mut v = vec![];
    let mut p = 0;
    let e = || dat("FSB");
    for _ in 0..n {
        let x = le64(t.get(p..p + 8).ok_or_else(e)?, 0);
        let from = p;
        p += 8;
        let mut more = x & 1 != 0;
        while more {
            let c = le32(t.get(p..p + 4).ok_or_else(e)?, 0);
            more = c & 1 != 0;
            p += 4 + (c >> 1 & 0xffffff) as usize;
        }
        v.push((from, p.min(t.len()), (x >> 7 & 0x7ffffff) * 32));
    }
    let codec = ["none", "PCM8", "PCM16", "PCM24", "PCM32", "float", "GC-ADPCM", "IMA-ADPCM", "VAG", "HE-VAG", "XMA", "MPEG", "CELT", "AT9", "xWMA", "Vorbis", "FADPCM", "Opus"].get(w(24) as usize).copied().unwrap_or("?");
    let mut f = Files::new("Fsb");
    for i in 0..v.len() {
        let (a, b, o) = v[i];
        let l = v.get(i + 1).map_or(dl, |x| x.2).checked_sub(o).ok_or_else(e)?;
        let nm = names.get(i * 4..i * 4 + 4).map(|x| name_at(&names, le32(x, 0) as usize)).filter(|x| !x.is_empty()).unwrap_or(format!("{i:04}"));
        let mut rec = t.get(a..b).ok_or_else(e)?.to_vec();
        let x = le64(&rec, 0) & !(0x7ffffff << 7);
        rec[..8].copy_from_slice(&x.to_le_bytes());
        let mut nh = h[..head as usize].to_vec();
        for (o, v) in [(8, 1), (12, rec.len() as u32), (16, 0), (20, l as u32)] {
            nh[o..o + 4].copy_from_slice(&u32::to_le_bytes(v));
        }
        nh.extend(rec);
        let src = Concat::new(vec![Arc::new(nh), part(&s, data + o, l)]);
        f.add(&format!("{nm}.fsb"), src.len(), src).method = codec.into();
    }
    f.a.done()
}

// ---------------------------------------------------------------- id Tech

/// Doom Eternal's archives, and those of later games on its engine.
pub fn open_idcl(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x78)?;
    if !h.starts_with(b"IDCL") {
        return Err(Error::NotArchive);
    }
    let v = le32(&h, 4);
    let w = |o| le32(&h, o) as u64;
    let q = |o| le64(&h, o);
    let (n, spec) = (w(0x20), w(0x28));
    let (so, to) = (q(0x40), q(0x50));
    let t = table(&s, to, n, 0x90)?;
    // Offsets of names, then the names.
    let sn = le64(&s.get(so, 8)?, 0);
    let off = table(&s, so + 8, sn, 8)?;
    let base = so + 8 + sn * 8;
    let names = s.upto(base, 256 << 20)?;
    let idx_at = q(0x48);
    let idx = table(&s, idx_at + w(0x2c) * 4, spec.max(n * 2).min((s.len().saturating_sub(idx_at + w(0x2c) * 4)) / 8), 8)?;
    let mut m = Mixed::new("IdTech");
    for e in t.chunks(0x90) {
        let g = |i: u64| -> Option<String> {
            let k = le64(idx.get(i as usize * 8..)?.get(..8)?, 0) as usize;
            let o = le64(off.get(k * 8..)?.get(..8)?, 0) as usize;
            Some(name_at(&names, o))
        };
        let i = le64(e, 0x20);
        let (ty, nm) = (g(i).unwrap_or_default(), g(i + 1).unwrap_or_default());
        let (o, z, size) = (le64(e, 0x38), le64(e, 0x40), le64(e, 0x48));
        let mode = e[0x70];
        let nm = if nm.is_empty() { format!("{:05}", m.f.a.items.len()) } else { nm };
        let name = format!("{}/{nm}", if ty.is_empty() { "file" } else { &ty });
        let src = part(&s, o, z);
        if z == size || mode == 0 {
            m.plain(&name, src);
        } else {
            m.packed(&name, size, z, if mode == 1 { "Deflate" } else { "Oodle" }, made(move || {
                let mut d = whole(&src)?;
                if mode == 1 {
                    let mut o = vec![];
                    zlib(Box::new(Cursor::new(d))).take(size).read_to_end(&mut o)?;
                    return Ok(o);
                }
                if mode == 4 && d.len() > 12 {
                    d.drain(..12);
                }
                super::rpf::oodle(&d, size as usize)
            }));
        }
    }
    m.f.a.props.push(("Version".into(), v.to_string()));
    m.done()
}
/// Doom (2016): .index beside .resources, big endian.
pub fn open_idindex(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 36)?;
    if !h.starts_with(&[5, b'S', b'E', b'R']) {
        return Err(Error::NotArchive);
    }
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let data = (o.volumes)(&format!("{stem}.resources")).ok_or_else(|| Error::Msg(format!("{stem}.resources is missing beside this file")))?;
    let t = s.get(0, usize::try_from(s.len()).unwrap_or(0).min(1 << 30))?;
    let n = be32(&h, 32);
    let mut p = 36;
    let e = || dat("index");
    let mut m = Mixed::new("IdTech");
    for _ in 0..n {
        let mut take = |k: usize| -> Result<&[u8]> {
            p += k;
            t.get(p - k..p).ok_or_else(e)
        };
        take(4)?;
        let ty = le32(take(4)?, 0) as usize;
        let ty = text(take(ty)?);
        let k = le32(take(4)?, 0) as usize;
        take(k)?;
        let k = le32(take(4)?, 0) as usize;
        let nm = text(take(k)?);
        let x = take(20)?;
        let (at, size, z) = (be64(x, 0), be32(x, 8) as u64, be32(x, 12) as u64);
        let k = be32(x, 16) as usize;
        take(k.checked_mul(4).ok_or_else(e)?)?;
        take(24)?;
        let nm = if nm.is_empty() { ty } else { nm };
        if size == 0 {
            m.plain(&nm, part(&data, 0, 0));
            continue;
        }
        let src = part(&data, at, z);
        if z == size {
            m.plain(&nm, src);
        } else {
            // The stream ends without an end mark.
            m.packed(&nm, size, z, "Deflate", Box::new(move || Ok(Box::new(Inflate::new(ByteIn::new(Box::new(src.reader(0, z).chain(Cursor::new(vec![0; 16])))), false).take(size)))));
        }
    }
    m.done()
}
