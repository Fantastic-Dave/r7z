//! More archives of games: Fallout 1 and 2, Ren'Py, RPG Maker, GameMaker,
//! Larian, The Witcher 3, Cyberpunk 2077 and Capcom's RE Engine.
//!
//! Layouts follow lslib (Norbyte, MIT), ree-pak-rs (Eigeen, MIT), rpgmad-lib
//! (WTFPL) and warpalib (MIT); those of CD Projekt's games were worked out
//! with the help of WolvenKit and w3bundle, whose code is not used.
use super::games::{part, table, Mixed, Packed};
use super::rpf::{find_names, oodle};
use crate::arc::*;
use crate::codec::{deflate::Inflate, mpq, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use num_bigint::BigUint;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, Read};
use std::rc::Rc;
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
fn mem(d: Vec<u8>) -> ByteIn {
    ByteIn::new(Box::new(io::Cursor::new(d)))
}
fn bytes(d: Vec<u8>) -> Result<Rd> {
    Ok(Box::new(io::Cursor::new(d)))
}
/// Reads `len` bytes, with a refusal for sizes no computer has room for.
fn whole(s: &Source, at: u64, len: u64, size: u64) -> Result<Vec<u8>> {
    check_mem(len.saturating_add(size))?;
    Ok(s.get(at, len as usize)?)
}
fn zlib(s: &Source, at: u64, len: u64) -> Rd {
    Box::new(Inflate::new(ByteIn::new(Box::new(s.reader(at.saturating_add(2), len.saturating_sub(2)))), false))
}

// ---------------------------------------------------------- Fallout 1 and 2

pub fn open_fallout(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 24 {
        return Err(Error::NotArchive);
    }
    let end = s.get(s.len() - 8, 8)?;
    let (tree, total) = (le32(&end, 0) as u64, le32(&end, 4) as u64);
    let mut m = Mixed::new("Fallout");
    if total == s.len() && tree >= 4 && tree <= total - 8 {
        let t = s.get(total - 8 - tree, tree as usize)?;
        let n = le32(&t, 0) as usize;
        let mut p = 4;
        for _ in 0..n {
            let l = t.get(p..p + 4).map(|b| le32(b, 0) as usize).filter(|l| *l <= 1024).ok_or_else(|| dat("Fallout"))?;
            let e = t.get(p + 4..p + 4 + l + 13).ok_or_else(|| dat("Fallout"))?;
            p += 4 + l + 13;
            let (name, r) = e.split_at(l);
            let (size, len, at) = (le32(r, 1) as u64, le32(r, 5) as u64, le32(r, 9) as u64);
            if r[0] & 1 == 0 {
                m.plain(&text(name), part(&s, at, size));
                m.f.raw(part(&s, at, size), 0, r);
            } else {
                let src = part(&s, at, len);
                let s = s.clone();
                m.packed(&text(name), size, len, "Deflate", Box::new(move || Ok(zlib(&s, at, len))));
                m.f.raw(src, 1, r);
            }
        }
        m.f.a.head = b"2".to_vec();
        m.f.a.props.push(("Version".into(), "Fallout 2".into()));
        return m.done();
    }
    // Fallout 1: folders first, all numbers the other way round.
    let h = s.get(0, 16)?;
    let n = be32(&h, 0) as usize;
    if n == 0 || n > 10000 || be32(&h, 8) != 0 {
        return Err(Error::NotArchive);
    }
    let mut r = io::BufReader::new(s.reader(16, s.len() - 16));
    let mut take = |n: usize| -> Result<Vec<u8>> {
        let mut b = vec![0; n];
        r.read_exact(&mut b)?;
        Ok(b)
    };
    let mut dirs = vec![];
    for _ in 0..n {
        let l = take(1)?[0] as usize;
        let d = take(l)?;
        if l == 0 || d.iter().any(|b| *b < 32) {
            return Err(Error::NotArchive);
        }
        dirs.push(text(&d));
    }
    for d in dirs {
        let k = be32(&take(16)?, 0);
        for _ in 0..k {
            let l = take(1)?[0] as usize;
            let name = text(&take(l)?);
            let e = take(16)?;
            let (at, size, len) = (be32(&e, 4) as u64, be32(&e, 8) as u64, be32(&e, 12) as u64);
            if size > 0 && at >= s.len() || l == 0 {
                return Err(Error::NotArchive);
            }
            let name = if d == "." { name } else { format!("{d}/{name}") };
            if be32(&e, 0) & 0x40 == 0 || len == 0 {
                m.plain(&name, part(&s, at, size));
                m.f.raw(part(&s, at, size), 0, &e);
            } else {
                let src = part(&s, at, len);
                let s = s.clone();
                m.packed(&name, size, len, "LZSS", Box::new(move || bytes(mpq::fallout(&whole(&s, at, len, size)?, size as usize)?)));
                m.f.raw(src, 1, &e);
            }
        }
    }
    m.f.a.head = b"1".to_vec();
    m.f.a.props.push(("Version".into(), "Fallout 1".into()));
    m.done()
}

// ------------------------------------------------------------------ Ren'Py

/// The few kinds of values an index is made of.
#[derive(Clone)]
enum Val {
    Mark,
    None,
    Int(i64),
    Str(Rc<Vec<u8>>),
    /// Lists, tuples and dictionaries (as pairs), with how deep they go.
    List(Rc<(RefCell<Vec<Val>>, Cell<u8>)>),
}
/// Reads a Python pickle without running anything in it.
fn pickle(d: &[u8]) -> Result<Val> {
    let e = || dat("Ren'Py index");
    let mut p = 0usize;
    let mut st: Vec<Val> = vec![];
    let mut memo: HashMap<u32, Val> = HashMap::new();
    let mut take = |n: usize| -> Result<&[u8]> {
        let b = d.get(p..p.saturating_add(n)).ok_or_else(e)?;
        p += n;
        Ok(b)
    };
    let list = |v: Vec<Val>| -> Result<Val> {
        let l = Val::List(Rc::new((RefCell::new(vec![]), Cell::new(0))));
        put(&l, v)?;
        Ok(l)
    };
    // Items are kept shallow: dropping a deep one would use up the stack.
    fn put(l: &Val, v: Vec<Val>) -> Result<()> {
        let Val::List(r) = l else { return Err(dat("Ren'Py index")) };
        for x in &v {
            if let Val::List(y) = x {
                r.1.set(r.1.get().max(y.1.get() + 1));
            }
        }
        if r.1.get() > 8 {
            return Err(dat("Ren'Py index"));
        }
        r.0.borrow_mut().extend(v);
        Ok(())
    }
    let long = |b: &[u8]| -> i64 {
        let neg = b.last().is_some_and(|x| *x > 127);
        b.iter().take(8).enumerate().fold(if neg && b.len() < 8 { -1i64 << (8 * b.len()) } else { 0 }, |n, (i, x)| n | (*x as i64) << (8 * i))
    };
    loop {
        let op = take(1)?[0];
        let mut line = || -> Result<Vec<u8>> {
            let mut v = vec![];
            loop {
                match take(1)?[0] {
                    b'\n' => return Ok(v),
                    b => v.push(b),
                }
            }
        };
        fn since(st: &mut Vec<Val>) -> Result<Vec<Val>> {
            let i = st.iter().rposition(|v| matches!(v, Val::Mark)).ok_or_else(|| dat("Ren'Py index"))?;
            let v = st.split_off(i + 1);
            st.pop();
            Ok(v)
        }
        let v = match op {
            0x80 => {
                take(1)?;
                continue;
            }
            0x95 => {
                take(8)?;
                continue;
            }
            b'(' => Val::Mark,
            b'N' => Val::None,
            0x88 | 0x89 => Val::Int((op == 0x88) as i64),
            b'}' | b']' | b')' => list(vec![])?,
            b'J' => Val::Int(le32(take(4)?, 0) as i32 as i64),
            b'K' => Val::Int(take(1)?[0] as i64),
            b'M' => Val::Int(le16(take(2)?, 0) as i64),
            0x8a => {
                let n = take(1)?[0] as usize;
                Val::Int(long(take(n)?))
            }
            0x8b => {
                let n = le32(take(4)?, 0) as usize;
                Val::Int(long(take(n)?))
            }
            b'I' | b'L' => {
                let l = line()?;
                Val::Int(String::from_utf8_lossy(&l).trim_end_matches('L').trim().parse().map_err(|_| e())?)
            }
            b'X' | b'B' | b'T' => {
                let n = le32(take(4)?, 0) as usize;
                Val::Str(Rc::new(take(n)?.to_vec()))
            }
            0x8c | b'C' | b'U' => {
                let n = take(1)?[0] as usize;
                Val::Str(Rc::new(take(n)?.to_vec()))
            }
            b'V' => Val::Str(Rc::new(line()?)),
            b'S' => {
                let l = line()?;
                Val::Str(Rc::new(l.get(1..l.len().max(2) - 1).unwrap_or(b"").to_vec()))
            }
            b'c' => {
                line()?;
                line()?;
                Val::None
            }
            b'R' => {
                // _codecs.encode(text, "latin1"), how Python 3 writes bytes.
                let a = st.pop().ok_or_else(e)?;
                st.pop();
                let Val::List(a) = a else { return Err(e()) };
                let a = a.0.borrow();
                match a.first() {
                    Some(Val::Str(s)) => Val::Str(Rc::new(String::from_utf8_lossy(s).chars().map(|c| c as u32 as u8).collect())),
                    _ => Val::Str(Rc::new(vec![])),
                }
            }
            b't' | b'l' | b'd' => list(since(&mut st)?)?,
            0x85..=0x87 => {
                let k = op as usize - 0x84;
                let i = st.len().checked_sub(k).ok_or_else(e)?;
                list(st.split_off(i))?
            }
            b'a' | b's' => {
                let i = st.len().checked_sub(if op == b's' { 2 } else { 1 }).ok_or_else(e)?;
                let v = st.split_off(i);
                put(st.last().ok_or_else(e)?, v)?;
                continue;
            }
            b'e' | b'u' => {
                let v = since(&mut st)?;
                put(st.last().ok_or_else(e)?, v)?;
                continue;
            }
            b'q' | b'r' | b'p' | 0x94 => {
                let k = match op {
                    b'q' => take(1)?[0] as u32,
                    b'r' => le32(take(4)?, 0),
                    b'p' => String::from_utf8_lossy(&line()?).trim().parse().map_err(|_| e())?,
                    _ => memo.len() as u32,
                };
                memo.insert(k, st.last().ok_or_else(e)?.clone());
                continue;
            }
            b'h' | b'j' | b'g' => {
                let k = match op {
                    b'h' => take(1)?[0] as u32,
                    b'j' => le32(take(4)?, 0),
                    _ => String::from_utf8_lossy(&line()?).trim().parse().map_err(|_| e())?,
                };
                memo.get(&k).ok_or_else(e)?.clone()
            }
            b'0' => {
                st.pop();
                continue;
            }
            b'.' => return st.pop().ok_or_else(e),
            _ => return Err(e()),
        };
        st.push(v);
    }
}
pub fn is_rpa(h: &[u8]) -> bool {
    h.starts_with(b"RPA-2.0 ") || h.starts_with(b"RPA-3.0 ") || h.starts_with(b"RPA-3.2 ")
}
/// What the numbers in the index are combined with.
pub(super) fn rpa_key(w: &[impl AsRef<str>]) -> Result<u64> {
    let from = match w[0].as_ref() {
        "RPA-2.0" => return Ok(0),
        "RPA-3.2" => 3,
        _ => 2,
    };
    w.iter().take(16).skip(from).try_fold(0, |k, x| Ok(k ^ u64::from_str_radix(x.as_ref(), 16).map_err(|_| dat("Ren'Py header"))?))
}
pub fn open_rpa(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 256)?;
    if !is_rpa(&h) {
        return Err(Error::NotArchive);
    }
    let l = text(h.split(|b| *b == b'\n').next().unwrap_or(b""));
    let w: Vec<&str> = l.split_whitespace().collect();
    let at = w.get(1).and_then(|x| u64::from_str_radix(x, 16).ok()).ok_or_else(|| dat("Ren'Py header"))?;
    let key = rpa_key(&w)?;
    let mut d = vec![];
    zlib(&s, at, s.len().saturating_sub(at)).take(256 << 20).read_to_end(&mut d)?;
    let Val::List(top) = pickle(&d)? else { return Err(dat("Ren'Py index")) };
    let top = top.0.borrow();
    let mut m = Mixed::new("RenPy");
    let n = |v: &Val| if let Val::Int(i) = v { Ok(*i as u64 ^ key) } else { Err(dat("Ren'Py index")) };
    let mut budget = d.len();
    for kv in top.chunks(2) {
        let [Val::Str(name), Val::List(parts)] = kv else { return Err(dat("Ren'Py index")) };
        let mut v: Vec<Source> = vec![];
        for p in parts.0.borrow().iter() {
            let Val::List(p) = p else { return Err(dat("Ren'Py index")) };
            let p = p.0.borrow();
            if p.len() < 2 {
                return Err(dat("Ren'Py index"));
            }
            // The first bytes of the file may stand in the index.
            let first = if let Some(Val::Str(b)) = p.get(2) { b.to_vec() } else { vec![] };
            budget = budget.checked_sub(first.len() + 1).ok_or_else(|| dat("Ren'Py index"))?;
            let rest = part(&s, n(&p[0])?, n(&p[1])?.saturating_sub(first.len() as u64));
            if !first.is_empty() {
                v.push(Arc::new(first));
            }
            v.push(rest);
        }
        m.plain(&text(name), if v.len() == 1 { v.remove(0) } else { Concat::new(v) });
    }
    m.f.a.head = l.trim_end().as_bytes().to_vec();
    m.f.a.props.push(("Version".into(), w[0][4..].into()));
    m.done()
}

// --------------------------------------------------------------- RPG Maker

pub(super) use step as rgss_step;
pub(super) fn step(k: u32) -> u32 {
    k.wrapping_mul(7).wrapping_add(3)
}
/// The key after `n` steps.
fn jump(k: u32, mut n: u64) -> u32 {
    let (mut a, mut b, mut c, mut d) = (1u32, 0u32, 7u32, 3u32);
    while n > 0 {
        if n & 1 != 0 {
            a = a.wrapping_mul(c);
            b = b.wrapping_mul(c).wrapping_add(d);
        }
        d = d.wrapping_mul(c).wrapping_add(d);
        c = c.wrapping_mul(c);
        n >>= 1;
    }
    k.wrapping_mul(a).wrapping_add(b)
}
struct Rgss {
    src: Source,
    key: u32,
}
impl ReadAt for Rgss {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        let n = self.src.read_at(off, b)?;
        let mut k = jump(self.key, off / 4);
        for (i, b) in b[..n].iter_mut().enumerate() {
            let j = (off as usize + i) & 3;
            if j == 0 && i > 0 {
                k = step(k);
            }
            *b ^= k.to_le_bytes()[j];
        }
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.src.len()
    }
}
pub fn is_rgss(h: &[u8]) -> bool {
    h.starts_with(b"RGSSAD\0") && matches!(h.get(7), Some(1 | 3))
}
pub fn open_rgss(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 12.min(s.len() as usize))?;
    if !is_rgss(&h) || h.len() < 12 {
        return Err(Error::NotArchive);
    }
    let mut m = Mixed::new("RpgMaker");
    m.f.a.head = h.clone();
    let add = |m: &mut Mixed, name: &[u8], at: u64, len: u64, key: u32| {
        m.plain(&text(name), Arc::new(Rgss { src: part(&s, at, len), key })).encrypted = true;
    };
    if h[7] == 1 {
        let mut k = 0xdead_cafeu32;
        let mut p = 8;
        while p < s.len() {
            let l = le32(&s.get(p, 4)?, 0) ^ k;
            k = step(k);
            if l > 4096 {
                return Err(dat("RPG Maker archive"));
            }
            let mut b = s.get(p + 4, l as usize + 4)?;
            for c in &mut b[..l as usize] {
                *c ^= k as u8;
                k = step(k);
            }
            let size = le32(&b, l as usize) ^ k;
            k = step(k);
            p += 8 + l as u64;
            add(&mut m, &b[..l as usize], p, size as u64, k);
            p += size as u64;
        }
    } else {
        let k = le32(&h, 8).wrapping_mul(9).wrapping_add(3);
        let mut r = io::BufReader::new(s.reader(12, s.len() - 12));
        loop {
            let mut e = [0; 16];
            r.read_exact(&mut e[..4])?;
            let at = le32(&e, 0) ^ k;
            if at == 0 {
                break;
            }
            r.read_exact(&mut e[4..])?;
            let (size, key, l) = (le32(&e, 4) ^ k, le32(&e, 8) ^ k, le32(&e, 12) ^ k);
            if l > 4096 {
                return Err(dat("RPG Maker archive"));
            }
            let mut b = vec![0; l as usize];
            r.read_exact(&mut b)?;
            for (i, c) in b.iter_mut().enumerate() {
                *c ^= k.to_le_bytes()[i & 3];
            }
            add(&mut m, &b, at as u64, size as u64, key);
        }
    }
    m.f.a.props.push(("Version".into(), if h[7] == 1 { "XP or VX" } else { "VX Ace" }.into()));
    m.done()
}

// --------------------------------------------------------------- GameMaker

pub fn is_gamemaker(h: &[u8]) -> bool {
    h.starts_with(b"FORM") && h.len() > 16 && matches!(&h[8..12], b"GEN8" | b"AUDO")
}
/// Parts of a data file: name, place, length.
pub(super) fn chunks(s: &Source) -> Result<Vec<([u8; 4], u64, u64)>> {
    let mut v = vec![];
    let mut p = 8;
    while p + 8 <= s.len() && v.len() < 1000 {
        let h = s.get(p, 8)?;
        let l = le32(&h, 4) as u64;
        v.push((h[..4].try_into().unwrap(), p + 8, l.min(s.len() - p - 8)));
        p += 8 + l;
    }
    Ok(v)
}
/// A list of pointers.
fn list(s: &Source, at: u64, len: u64) -> Result<Vec<u64>> {
    let n = le32(&s.get(at, 4)?, 0) as u64;
    if n * 4 > len {
        return Err(dat("GameMaker list"));
    }
    Ok(s.get(at + 4, n as usize * 4)?.chunks(4).map(|b| le32(b, 0) as u64).collect())
}
/// Names of the sounds of one group, by their number in it.
fn sounds(s: &Source, group: u32) -> Result<HashMap<u32, String>> {
    let mut m = HashMap::new();
    for (n, at, len) in chunks(s)? {
        if &n != b"SOND" {
            continue;
        }
        for p in list(s, at, len)? {
            let e = s.get(p, 36)?;
            let str = |i: usize| -> String {
                let p = le32(&e, i) as u64;
                let b = s.upto(p, 256).unwrap_or_default();
                text(cstr(&b))
            };
            if le32(&e, 28) == group || group == 0 && le32(&e, 28) == 1 {
                let (n, x) = (str(0), str(8));
                let x = if x.starts_with('.') && x.len() < 6 { x } else { String::new() };
                m.entry(le32(&e, 32)).or_insert(if n.to_lowercase().ends_with(&x) { n } else { n + &x });
            }
        }
    }
    Ok(m)
}
pub fn open_gamemaker(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_gamemaker(&s.upto(0, 32)?) {
        return Err(Error::NotArchive);
    }
    let mut m = Mixed::new("GameMaker");
    // For writing: what it is, where it is pointed to, where it lies.
    let note = |m: &mut Mixed, kind: u8, ptr: u64, at: u64, len: u64| {
        let x = [&[kind][..], &ptr.to_le_bytes(), &at.to_le_bytes(), &len.to_le_bytes()].concat();
        m.f.raw(s.clone(), 0, &x);
    };
    // Other sound groups lie in files of their own, their names do not.
    let g = o.name.to_lowercase().strip_prefix("audiogroup").and_then(|n| n.split('.').next()?.parse().ok()).unwrap_or(0);
    let names = if g == 0 { sounds(&s, 0) } else { ["data.win", "game.unx", "game.ios", "game.droid"].iter().find_map(|n| (o.volumes)(n)).map_or(Ok(HashMap::new()), |d| sounds(&d, g)) }.unwrap_or_default();
    for (n, at, len) in chunks(&s)? {
        match &n {
            b"TXTR" => {
                // The records changed often; the picture's place is the one
                // word in them that points to a picture.
                let l = list(&s, at, len)?;
                let mut v = vec![];
                for (i, p) in l.iter().enumerate() {
                    let k = l.get(i + 1).map_or(40, |n| n.saturating_sub(*p)).clamp(8, 64);
                    let e = s.upto(*p, k as usize)?;
                    let rec = *p;
                    let at = e.chunks_exact(4).enumerate().map(|(i, w)| (rec + i as u64 * 4, le32(w, 0) as u64)).filter(|p| p.1 > at && p.1 < at + len).find_map(|(from, p)| {
                        let h = s.upto(p, 4).ok()?;
                        let x = match h[..] {
                            [0x89, b'P', b'N', b'G'] => "png",
                            [b'f', b'i', b'o', b'q'] => "gmqoi",
                            [b'2', b'z', b'o', b'q'] => "gmqoi.bz2",
                            _ => return None,
                        };
                        Some((p, x, from))
                    });
                    v.push(at);
                }
                let mut ends: Vec<u64> = v.iter().flatten().map(|x| x.0).collect();
                ends.sort();
                ends.push(at + len);
                for (i, x) in v.iter().enumerate() {
                    let Some((p, x, from)) = *x else { continue };
                    let mut l = ends[ends.partition_point(|e| *e <= p).min(ends.len() - 1)] - p;
                    if x == "png" {
                        // Padding follows; the picture says itself where it ends.
                        let mut q = p + 8;
                        while let Ok(h) = s.get(q, 8) {
                            q = q.saturating_add(12 + be32(&h, 0) as u64);
                            if &h[4..] == b"IEND" {
                                l = l.min(q - p);
                                break;
                            }
                            if q >= p + l {
                                break;
                            }
                        }
                    }
                    m.plain(&format!("textures/{i:03}.{x}"), part(&s, p, l));
                    note(&mut m, b'T', from, p, l);
                }
            }
            b"AUDO" => {
                for (i, p) in list(&s, at, len)?.into_iter().enumerate() {
                    let l = le32(&s.get(p, 4)?, 0) as u64;
                    let h = s.upto(p + 4, 4)?;
                    let x = match &h[..] {
                        b"OggS" => ".ogg",
                        b"RIFF" => ".wav",
                        _ => "",
                    };
                    let n = names.get(&(i as u32)).cloned().unwrap_or_else(|| format!("{i:04}{x}"));
                    m.plain(&format!("sounds/{n}"), part(&s, p + 4, l));
                    note(&mut m, b'A', at + 4 + i as u64 * 4, p, l);
                }
            }
            b"STRG" => {
                let mut o = vec![];
                let t = s.get(at, len.min(1 << 30) as usize)?;
                for p in list(&s, at, len)? {
                    let p = p.wrapping_sub(at) as usize;
                    let Some(l) = t.get(p..p.saturating_add(4)).map(|b| le32(b, 0) as usize) else { continue };
                    let Some(b) = t.get(p + 4..(p + 4).saturating_add(l)) else { continue };
                    if o.len() > 2 * t.len() + 1000 {
                        break;
                    }
                    o.extend(String::from_utf8_lossy(b).replace('\\', "\\\\").replace('\r', "\\r").replace('\n', "\\n").bytes());
                    o.push(b'\n');
                }
                m.plain("strings.txt", Arc::new(o));
                note(&mut m, b'S', 0, at, len);
            }
            _ if len > 0 => {
                m.plain(&format!("data/{}.bin", text(&n)), part(&s, at, len));
                note(&mut m, b'D', 0, at, len);
            }
            _ => {}
        }
    }
    m.done()
}

// ------------------------------------------------------------------ Larian

pub fn is_lspk(s: &Source) -> bool {
    let sig = |at: u64| s.get(at, 4).is_ok_and(|b| b == b"LSPK");
    s.len() > 64 && (sig(0) || sig(s.len() - 4))
}
pub fn open_lspk(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 64 {
        return Err(Error::NotArchive);
    }
    let e = || dat("Larian package");
    let h = s.get(0, 64)?;
    let tail = s.get(s.len() - 8, 8)?;
    // Version, parts, flags, entry size; the list, unpacked; where data starts.
    let (v, parts, flags, prio, each, list, data);
    let packed = |at: u64, size: Option<usize>, each: usize| -> Result<Vec<u8>> {
        let n = le32(&s.get(at, 4)?, 0) as usize;
        let (at, len) = match size {
            Some(l) => (at + 4, l.checked_sub(4).ok_or_else(e)?),
            None => (at + 8, le32(&s.get(at + 4, 4)?, 0) as usize),
        };
        // Names are padded to 256 bytes, so the list shrinks a lot.
        let full = n.checked_mul(each).filter(|f| *f <= len.saturating_mul(256)).ok_or_else(e)?;
        check_mem(full as u64)?;
        let d = super::erofs::lz4_part(&s.get(at, len)?, full)?;
        if d.len() == full { Ok(d) } else { Err(e()) }
    };
    if &tail[4..] == b"LSPK" {
        let at = s.len().checked_sub(le32(&tail, 0) as u64).ok_or_else(e)?;
        let h = s.get(at, 32.min((s.len() - at) as usize))?;
        if h.len() < 16 {
            return Err(e());
        }
        (v, parts, flags, prio, each, data) = (le32(&h, 0), le16(&h, 12) as u32, h[14], h[15], 280, 0);
        list = packed(le32(&h, 4) as u64, Some(le32(&h, 8) as usize), each)?;
    } else if &h[..4] == b"LSPK" {
        v = le32(&h, 4);
        match v {
            10 => {
                (parts, flags, prio, each, data) = (le16(&h, 16) as u32, h[18], h[19], 280, le32(&h, 8) as u64);
                list = table(&s, 24, le32(&h, 20) as u64, each as u64)?;
            }
            15 | 16 | 18 => {
                (parts, flags, prio) = (if v == 15 { 1 } else { le16(&h, 38) as u32 }, h[20], h[21]);
                (each, data) = (if v == 18 { 272 } else { 296 }, if v == 15 { 38 } else { 40 });
                list = packed(le64(&h, 8), None, each)?;
            }
            _ => return unsup(format!("Larian package version {v}")),
        }
    } else {
        v = le32(&h, 0);
        if !matches!(v, 7 | 9) || le32(&h, 8) > 1000 {
            return Err(Error::NotArchive);
        }
        (parts, flags, prio, each, data) = (le32(&h, 8), 0, 0, 272, le32(&h, 4) as u64);
        list = table(&s, 21, le32(&h, 17) as u64, each as u64)?;
    }
    let stem = o.name.strip_suffix(".pak").unwrap_or(&o.name);
    let vols: Vec<Option<Source>> = (0..parts.clamp(1, 256)).map(|i| if i == 0 { Some(s.clone()) } else { (o.volumes)(&format!("{stem}_{i}.pak")) }).collect();
    let mut m = Mixed::new("Larian");
    m.f.a.head = [&v.to_le_bytes()[..], &(parts as u16).to_le_bytes(), &[flags, prio]].concat();
    let mut recs = vec![];
    for r in list.chunks_exact(each) {
        let w = |i: usize| le32(r, 256 + i) as u64;
        let (at, len, size, part, method) = match v {
            18 => (w(0) | (le16(r, 260) as u64) << 32, w(8), w(12), r[262] as usize, r[263]),
            15 | 16 => (le64(r, 256), le64(r, 264), le64(r, 272), w(24) as usize, r[256 + 28]),
            7 | 9 => (w(0), w(4), w(8), w(12) as usize, (w(8) > 0) as u8),
            _ => (w(0), w(4), w(8), w(12) as usize, r[256 + 16]),
        };
        if v == 18 && at == 0xbeef_dead_beef || r[0] == 0 {
            continue; // a patch deletes this file
        }
        let at = if v <= 10 && part == 0 { at + data } else { at };
        recs.push((text(cstr(&r[..256])), at, len, if method & 15 == 0 { len } else { size }, part, method & 15));
    }
    if flags & 4 != 0 && !recs.is_empty() {
        // One LZ4 frame holds all files, in the order of the list.
        let end = recs.iter().map(|r| r.1.saturating_add(r.2)).max().unwrap();
        let size = recs.iter().fold(0u64, |n, r| n.saturating_add(r.3));
        let all = Packed::new(&s, data, end.min(s.len()).saturating_sub(data), size, true);
        let mut p = 0u64;
        for r in recs {
            let e = m.plain(&r.0, section(&all, p, r.3));
            (e.packed, e.method) = (Some(r.2), "LZ4".into());
            p = p.saturating_add(r.3);
        }
    } else {
        for (name, at, len, size, k, method) in recs {
            let x = [&(k as u32).to_le_bytes()[..], &at.to_le_bytes(), &len.to_le_bytes()].concat();
            let Some(src) = vols.get(k).cloned().flatten() else {
                m.packed(&name, size, len, "", Box::new(move || msg(format!("part {k} of the package is missing"))));
                m.f.raw(Arc::new(vec![]), method as u64, &x);
                continue;
            };
            let how = match method {
                0 => {
                    m.plain(&name, part(&src, at, len));
                    m.f.raw(part(&src, at, len), 0, &x);
                    continue;
                }
                1 => "Deflate",
                2 => "LZ4",
                3 => "ZSTD",
                _ => "?",
            };
            let raw = part(&src, at, len);
            m.packed(&name, size, len, how, Box::new(move || match method {
                1 => Ok(zlib(&src, at, len)),
                2 => bytes(super::erofs::lz4_part(&whole(&src, at, len, size)?, size as usize)?),
                3 => Ok(Box::new(ZstdDecoder::new(ByteIn::new(Box::new(src.reader(at, len)))))),
                _ => unsup(format!("Larian compression {method}")),
            }));
            m.f.raw(raw, method as u64, &x);
        }
    }
    m.f.a.props.push(("Version".into(), v.to_string()));
    m.done()
}

// -------------------------------------------- The Witcher 3, Cyberpunk 2077

pub fn open_witcher(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if &h[..8] != b"POTATO70" {
        return Err(Error::NotArchive);
    }
    let mut m = Mixed::new("Witcher");
    for e in table(&s, 32, le32(&h, 16) as u64 / 320, 320)?.chunks(320) {
        let (size, len, at, method) = (le32(e, 276) as u64, le32(e, 280) as u64, le32(e, 284) as u64, le32(e, 316));
        let name = text(cstr(&e[..256]));
        let x = match method {
            0 => {
                m.plain(&name, part(&s, at, size));
                m.f.raw(part(&s, at, size), 0, e);
                continue;
            }
            1 => "Deflate",
            2 => "Snappy",
            3 => "Doboz",
            4 | 5 => "LZ4",
            _ => "?",
        };
        let (s, raw) = (s.clone(), part(&s, at, len));
        m.packed(&name, size, len, x, Box::new(move || {
            if method == 1 {
                return Ok(zlib(&s, at, len));
            }
            let d = whole(&s, at, len, size)?;
            let n = size as usize;
            bytes(match method {
                2 => mpq::snappy(&d, n)?,
                3 => mpq::doboz(&d, n)?,
                4 | 5 => super::erofs::lz4_part(&d, n)?,
                _ => return unsup(format!("Witcher 3 compression {method}")),
            })
        }));
        m.f.raw(raw, method as u64, e);
    }
    m.done()
}
/// The hash in a name the reader made up for a file without one.
pub(super) fn unhash(p: &str) -> Option<u64> {
    let n = p.rsplit('/').next()?.split('.').next()?;
    (n.len() == 16).then(|| u64::from_str_radix(n, 16).ok())?
}
pub(super) fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}
/// A piece of an .archive file: stored, or Oodle behind a small header.
fn kark(s: &Source, at: u64, len: u64, size: u64) -> Result<Vec<u8>> {
    let d = whole(s, at, len, size)?;
    if len == size || !d.starts_with(b"KARK") {
        return Ok(d);
    }
    oodle(d.get(8..).ok_or_else(|| dat("Oodle"))?, le32(&d, 4) as usize)
}
pub fn open_cyberpunk(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 44)?;
    if &h[..4] != b"RDAR" {
        return Err(Error::NotArchive);
    }
    let i = s.get(le64(&h, 8), (le32(&h, 16) as usize).max(28))?;
    let (n, k) = (le32(&i, 16) as usize, le32(&i, 20) as usize);
    let e = || dat("Cyberpunk index");
    let files = i.get(28..28 + n.saturating_mul(56)).ok_or_else(e)?;
    let segs = i.get(28 + n * 56..(28 + n * 56).saturating_add(k.saturating_mul(16))).ok_or_else(e)?;
    let mut names: HashMap<u64, String> = files.chunks(56).map(|f| (le64(f, 0), String::new())).collect();
    let mut hit = |x: &str| {
        let x = x.trim().to_lowercase().replace('/', "\\");
        if let Some(n) = names.get_mut(&fnv(&x)) {
            *n = x;
        }
    };
    // Mods carry a list of their names.
    let own = le32(&h, 40) as u64;
    if own >= 20 {
        if let Ok(l) = s.get(0xac, own.min(64 << 20) as usize) {
            let (size, len) = (le32(&l, 8) as usize, le32(&l, 12) as usize);
            if &l[..4] == b"SRXL" && size < 256 << 20 {
                let d = l.get(20..20usize.saturating_add(len)).unwrap_or(b"");
                let d = if size > len { oodle(d, size).unwrap_or_default() } else { d.to_vec() };
                d.split(|b| *b == 0).for_each(|n| hit(&text(n)));
            }
        }
    }
    find_names(&["cyberpunk.txt"], None, &mut hit);
    let mut m = Mixed::new("Cyberpunk");
    let mut lost = 0;
    let mut budget = k.saturating_mul(4) + 1000;
    for f in files.chunks(56) {
        let hash = le64(f, 0);
        let (a, b) = (le32(f, 20) as usize, le32(f, 24) as usize);
        let v: Vec<(u64, u64, u64)> = segs.get(a.saturating_mul(16)..b.saturating_mul(16)).ok_or_else(e)?.chunks(16).map(|s| (le64(s, 0), le32(s, 8) as u64, le32(s, 12) as u64)).collect();
        budget = budget.checked_sub(v.len()).ok_or_else(e)?;
        let name = match names.get(&hash) {
            Some(n) if !n.is_empty() => n.clone(),
            _ => {
                lost += 1;
                format!("{hash:016x}.bin")
            }
        };
        let Some(&(at, len, size)) = v.first() else { continue };
        // Buffers after the file itself stay packed, as the game's tools have them.
        let rest: u64 = v[1..].iter().map(|s| s.1).sum();
        let rec = [f, segs.get(a * 16..b * 16).unwrap_or(b"")].concat();
        let whole = s.clone();
        let s = s.clone();
        let e = m.packed(&name, size + rest, len + rest, if len == size { "" } else { "Oodle" }, Box::new(move || {
            let first = io::Cursor::new(kark(&s, at, len, size)?);
            let more: Vec<Source> = v[1..].iter().map(|x| section(&s, x.0, x.1)).collect();
            Ok(if more.is_empty() { Box::new(first) } else { Box::new(first.chain(Concat::new(more).reader(0, rest))) })
        }));
        e.mtime = Some(le64(f, 8)).filter(|t| *t != 0);
        m.f.raw(whole, 0, &rec);
    }
    if lost > 0 {
        m.f.a.props.push(("Names".into(), format!("{lost} of {n} known only by hash")));
    }
    m.done()
}

// ---------------------------------------------------------------- RE Engine

fn murmur(d: impl Iterator<Item = u16>) -> u32 {
    let (mut h, mut n, mut w) = (!0u32, 0u32, 0u32);
    let mix = |w: u32| w.wrapping_mul(0xcc9e_2d51).rotate_left(15).wrapping_mul(0x1b87_3593);
    for u in d {
        w |= (u as u32) << (n % 4 * 8);
        n += 2;
        if n % 4 == 0 {
            h = (h ^ mix(w)).rotate_left(13).wrapping_mul(5).wrapping_add(0xe654_6b64);
            w = 0;
        }
    }
    h ^= mix(w);
    h ^= n;
    h = (h ^ h >> 16).wrapping_mul(0x85eb_ca6b);
    h = (h ^ h >> 13).wrapping_mul(0xc2b2_ae35);
    h ^ h >> 16
}
/// Files are known by the hashes of their name in small and in capital letters.
pub(super) fn re_hash(n: &str) -> u64 {
    (murmur(n.encode_utf16().map(|u| if (65..91).contains(&u) { u + 32 } else { u })) as u64) | (murmur(n.encode_utf16().map(|u| if (97..123).contains(&u) { u - 32 } else { u })) as u64) << 32
}
/// What the engine scrambles its tables with; the same in every game.
const RE_TABLE: &str = "e36b2d353ecf71c61e23f31b95c491b06545cdd3e8e08b35a8b9afe69a59e3ec072074fc26d6624bd2d62db6c4ba7b1c9d4440c471eaad908bb78ced23ac2b0696671706dfe8eb653613938cc0a23ea1a55d89216d01b63950ae8add7b29e7891cd9daee2cabfc2677ba9334d17cf97110d82133d21675d43bfd237cc1f80b7d";
const RE_FILE: (&str, &str) = ("0377d865af025cf0b57736bbd0a0433c7ddf59f8ae78aad710489188899cd713", "01209325f43fdf303083ea1613173a163b2b422e85d7d4c7016a345b1f77c2c0");
fn big(s: &str) -> BigUint {
    BigUint::parse_bytes(s.as_bytes(), 16).unwrap_or_default()
}
fn re_table(d: &mut [u8], key: &[u8]) {
    let mut k = BigUint::from_bytes_le(key).modpow(&BigUint::from(65537u32), &big(RE_TABLE)).to_bytes_le();
    k.resize(k.len().max(32), 0);
    for (i, b) in d.iter_mut().enumerate() {
        *b ^= (i + k[i % 32] as usize * k[i % 29] as usize) as u8;
    }
}
fn re_file(d: &[u8]) -> Result<Vec<u8>> {
    let (m, e) = (big(RE_FILE.0), big(RE_FILE.1));
    let size = d.get(..8).map(|b| le64(b, 0)).ok_or_else(|| dat("RE Engine file"))?;
    // 512-bit numbers for every eight bytes: slow, so all cores help.
    let part = |d: &[u8]| -> Option<Vec<u8>> {
        let mut o = Vec::with_capacity(d.len() / 16);
        for c in d.chunks_exact(128) {
            let k = BigUint::from_bytes_le(&c[..64]).modpow(&e, &m);
            if k == BigUint::ZERO {
                return None;
            }
            let v = BigUint::from_bytes_le(&c[64..]) / k;
            o.extend(v.iter_u64_digits().next().unwrap_or(0).to_le_bytes());
        }
        Some(o)
    };
    let d = &d[8..];
    let n = std::thread::available_parallelism().map_or(1, |n| n.get()).min(16);
    let each = (d.len() / 128).div_ceil(n).max(64) * 128;
    let v: Vec<Option<Vec<u8>>> = std::thread::scope(|s| {
        let t: Vec<_> = d.chunks(each).map(|c| s.spawn(|| part(c))).collect();
        t.into_iter().map(|t| t.join().ok().flatten()).collect()
    });
    let mut o = v.into_iter().collect::<Option<Vec<_>>>().ok_or_else(|| dat("RE Engine file"))?.concat();
    if size > o.len() as u64 {
        return Err(dat("RE Engine file"));
    }
    o.truncate(size as usize);
    Ok(o)
}
/// Newer games cut files into blocks that all of them share.
struct Blocks {
    size: u64,
    t: Vec<u8>,
}
struct BlockRead {
    s: Source,
    b: Arc<Blocks>,
    i: u64,
    left: u64,
    out: io::Cursor<Vec<u8>>,
}
impl Read for BlockRead {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.out.read(b)?;
        if n > 0 || b.is_empty() || self.left == 0 {
            return Ok(n);
        }
        let e = self.b.t.get((self.i as usize).saturating_mul(8)..(self.i as usize).saturating_mul(8).saturating_add(8)).ok_or_else(|| bad("RE Engine block"))?;
        self.i += 1;
        let w = le32(e, 4);
        let d = self.s.get(le32(e, 0) as u64 | (w as u64 & 0x3ff) << 32, (w >> 10) as usize)?;
        let mut o = d;
        if o.len() as u64 != self.b.size {
            let mut r = ZstdDecoder::new(mem(o));
            o = vec![];
            (&mut r).take(self.b.size).read_to_end(&mut o)?;
        }
        if (o.len() as u64) < self.left.min(self.b.size) || o.is_empty() {
            return Err(bad("RE Engine block"));
        }
        self.left -= self.left.min(o.len() as u64);
        self.out = io::Cursor::new(o);
        self.out.read(b)
    }
}
pub fn open_re(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    if &h[..4] != b"KPKA" {
        return Err(Error::NotArchive);
    }
    let (v, minor, flags, n) = (h[4], h[5], le16(&h, 6) as u32, le32(&h, 8) as u64);
    if !matches!(v, 2 | 4) || flags & !0x7c != 0 {
        return unsup(format!("RE Engine package {v}.{minor}, features {flags:X}"));
    }
    let old = v == 2 && minor == 0;
    let each = if old { 24 } else { 48 };
    let mut t = table(&s, 16, n, each)?;
    let mut p = 16 + n * each;
    if flags & 0x10 != 0 {
        p += 4;
    }
    if flags & 4 != 0 {
        p += 9;
    }
    if flags & 0x40 != 0 {
        p = p.saturating_add(8 + le64(&s.get(p, 8)?, 0).saturating_mul(16));
    }
    if flags & 8 != 0 {
        re_table(&mut t, &s.get(p, 128)?);
        p += 128;
    }
    let mut blocks = None;
    if flags & 0x20 != 0 {
        let h = s.get(p, 8)?;
        let size = le32(&h, 0) as u64;
        if size == 0 || size > 1 << 28 {
            return Err(dat("RE Engine blocks"));
        }
        blocks = Some(Arc::new(Blocks { size, t: table(&s, p + 8, le32(&h, 4) as u64, 8)? }));
    }
    let id = |e: &[u8]| le64(e, if old { 16 } else { 0 });
    let mut names: HashMap<u64, String> = t.chunks(each as usize).map(|e| (id(e), String::new())).collect();
    find_names(&["re.txt"], None, |x| {
        let x = x.replace('\\', "/");
        if let Some(n) = names.get_mut(&re_hash(&x)) {
            *n = x;
        }
    });
    let mut m = Mixed::new("REEngine");
    m.f.a.head = h.clone();
    let mut lost = 0;
    for e in t.chunks(each as usize) {
        let hash = id(e);
        let name = match names.get(&hash) {
            Some(n) if !n.is_empty() => n.clone(),
            _ => {
                lost += 1;
                format!("{hash:016x}.bin")
            }
        };
        if old {
            m.plain(&name, part(&s, le64(e, 0), le64(e, 8)));
            m.f.raw(part(&s, le64(e, 0), le64(e, 8)), 0, e);
            continue;
        }
        let (at, len, size, attr) = (le64(e, 8), le64(e, 16), le64(e, 24), le64(e, 32));
        let shared = attr >> 24 & 1 != 0;
        // Blocks have their own compression.
        let (method, locked) = (if shared { 0 } else { attr & 15 }, attr >> 16 & 255 != 0);
        let s = s.clone();
        if !shared && !locked && method == 0 {
            m.plain(&name, part(&s, at, len));
            m.f.raw(part(&s, at, len), 0, e);
            continue;
        }
        let raw = part(&s, if shared { 0 } else { at }, len);
        let x = match method {
            0 if shared => "ZSTD",
            0 => "",
            1 => "Deflate",
            2 => "ZSTD",
            _ => "?",
        };
        let blocks = blocks.clone();
        let size = if size == 0 { len } else { size };
        m.packed(&name, size, len, x, Box::new(move || {
            let mut r: Rd = if shared {
                Box::new(BlockRead { s: s.clone(), b: blocks.clone().ok_or_else(|| dat("RE Engine blocks"))?, i: at, left: size, out: Default::default() })
            } else {
                Box::new(s.reader(at, len))
            };
            if locked {
                let mut d = vec![];
                check_mem(len)?;
                r.read_to_end(&mut d)?;
                r = Box::new(io::Cursor::new(re_file(&d)?));
            }
            Ok(match method {
                0 => r,
                1 => Box::new(Inflate::new(ByteIn::new(r), false)),
                2 => Box::new(ZstdDecoder::new(ByteIn::new(r))),
                _ => return unsup(format!("RE Engine compression {method}")),
            })
        }))
        .encrypted = locked;
        // Shared blocks are not taken over: those files are packed anew.
        if !shared {
            m.f.raw(raw, attr, e);
        }
    }
    m.f.a.props.push(("Version".into(), format!("{v}.{minor}")));
    if lost > 0 {
        m.f.a.props.push(("Names".into(), format!("{lost} of {n} known only by hash")));
    }
    m.done()
}
