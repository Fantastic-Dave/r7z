//! Unity: asset bundles (UnityFS, and UnityRaw and UnityWeb before it), the
//! .assets files of a built game, and the data files of web builds.
//!
//! What lies in an .assets file are records of the engine, not files. They
//! come out as the nearest thing to a file: textures as .dds, .ktx or .astc, sounds
//! as .fsb, fonts and texts as they are, all else as the record itself.
//! Layouts follow UnityPy (K0lb3, MIT) and AssetStudio (Perfare, MIT).
use super::games::{dds, part, Mixed};
use crate::arc::*;
use crate::codec::lzma_dec::LzmaDecoder;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// Reads fields one after the other.
struct Cur<'a> {
    b: &'a [u8],
    p: usize,
    big: bool,
}
impl<'a> Cur<'a> {
    fn new(b: &'a [u8], big: bool) -> Self {
        Cur { b, p: 0, big }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let r = self.b.get(self.p..self.p.saturating_add(n)).ok_or_else(|| dat("Unity table"))?;
        self.p += n;
        Ok(r)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u32> {
        let b = self.take(2)?;
        Ok(if self.big { be16(b, 0) as u32 } else { le16(b, 0) as u32 })
    }
    fn u32(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(if self.big { be32(b, 0) } else { le32(b, 0) })
    }
    fn u64(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(if self.big { be64(b, 0) } else { le64(b, 0) })
    }
    fn cstr(&mut self) -> Result<String> {
        let b = cstr(&self.b[self.p.min(self.b.len())..]);
        self.take(b.len() + 1)?;
        Ok(text(b))
    }
    fn align(&mut self) {
        self.p = self.p.next_multiple_of(4);
    }
    /// Length, bytes, padding.
    fn str(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        self.align();
        Ok(b)
    }
    /// A number of records of at least `each` bytes.
    fn count(&mut self, each: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > (self.b.len() - self.p) / each { Err(dat("Unity table")) } else { Ok(n) }
    }
}

// ----------------------------------------------------------------- bundles

struct Block {
    at: u64,
    from: u64,
    len: u32,
    size: u32,
    method: u8,
}
/// The unpacked contents of a bundle, whose blocks differ in size.
struct Blocks {
    src: Source,
    v: Vec<Block>,
    size: u64,
    #[allow(clippy::type_complexity)]
    cache: Mutex<Vec<(usize, Arc<Vec<u8>>)>>,
}
fn block(d: Vec<u8>, size: usize, method: u8) -> Result<Vec<u8>> {
    let o = match method {
        0 => d,
        1 => {
            let (p, b) = d.split_at_checked(5).ok_or_else(|| dat("Unity block"))?;
            let mut o = vec![];
            LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b.to_vec()))), p, Some(size as u64))?.take(size as u64).read_to_end(&mut o)?;
            o
        }
        2 | 3 => super::erofs::lz4_part(&d, size)?,
        m => return unsup(format!("Unity compression {m}, which a game may have added itself")),
    };
    if o.len() == size { Ok(o) } else { Err(dat("Unity block")) }
}
impl ReadAt for Blocks {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let i = self.v.partition_point(|b| b.at + b.size as u64 <= off);
        let b = &self.v[i];
        let skip = off - b.at;
        if b.method == 0 {
            let n = buf.len().min((b.size as u64 - skip) as usize);
            return self.src.read_at(b.from + skip, &mut buf[..n]);
        }
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let d = match c.iter().find(|c| c.0 == i) {
            Some(d) => d.1.clone(),
            None => {
                check_mem(b.size as u64)?;
                let d = Arc::new(block(self.src.get(b.from, b.len as usize)?, b.size as usize, b.method)?);
                // Whole bundles can be one block.
                while c.len() >= 16 || !c.is_empty() && c.iter().map(|c| c.1.len()).sum::<usize>() + d.len() > 64 << 20 {
                    c.remove(0);
                }
                c.push((i, d.clone()));
                d
            }
        };
        drop(c);
        let d = &d[skip as usize..];
        let n = d.len().min(buf.len());
        buf[..n].copy_from_slice(&d[..n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.size
    }
}
pub fn is_bundle(h: &[u8]) -> bool {
    h.starts_with(b"UnityFS\0") || h.starts_with(b"UnityRaw\0") || h.starts_with(b"UnityWeb\0")
}
struct Bundle {
    files: Vec<(String, Source)>,
    props: Vec<(String, String)>,
}
fn bundle(s: &Source) -> Result<Bundle> {
    let h = s.upto(0, 4096)?;
    if !is_bundle(&h) {
        return Err(Error::NotArchive);
    }
    let mut c = Cur::new(&h, true);
    let kind = c.cstr()?;
    let v = c.u32()?;
    let (_, engine) = (c.cstr()?, c.cstr()?);
    let props = vec![("Version".into(), format!("{kind} {v}")), ("Unity".into(), engine.clone())];
    let mut files = vec![];
    let mut blocks: Vec<Block> = vec![];
    let mut add = |from: &mut u64, len: u32, size: u32, method: u8| {
        let at = blocks.last().map_or(0, |b| b.at + b.size as u64);
        if size > 0 {
            blocks.push(Block { at, from: *from, len, size, method });
        }
        *from += len as u64;
    };
    if kind != "UnityFS" {
        if v >= 4 {
            c.take(20)?;
        }
        c.u32()?;
        let head = c.u32()? as u64;
        c.u32()?;
        let n = c.count(8)?;
        let mut last = (0, 0);
        for _ in 0..n {
            last = (c.u32()?, c.u32()?);
        }
        let (mut len, size) = last;
        len = len.min(s.len().saturating_sub(head) as u32);
        let mut from = head;
        let all: Source = if kind == "UnityWeb" {
            // An .lzma file: its header has the size as well.
            check_mem(size as u64)?;
            let d = s.get(head, len as usize)?;
            let (p, b) = d.split_at_checked(13).ok_or_else(|| dat("UnityWeb"))?;
            let mut o = vec![];
            LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b.to_vec()))), &p[..5], Some(size as u64))?.take(size as u64).read_to_end(&mut o)?;
            Arc::new(o)
        } else {
            add(&mut from, len, len, 0);
            part(s, head, len as u64)
        };
        let t = all.upto(0, 1 << 20)?;
        let mut c = Cur::new(&t, true);
        for _ in 0..c.count(9)? {
            let n = c.cstr()?;
            let (at, l) = (c.u32()? as u64, c.u32()? as u64);
            files.push((n, part(&all, at, l)));
        }
        return Ok(Bundle { files, props });
    }
    let total = c.u64()?;
    let (len, size, flags) = (c.u32()? as u64, c.u32()? as usize, c.u32()?);
    if flags & 0x1400 != 0 && engine.contains('c') {
        return unsup("Unity bundle encrypted by the Chinese edition");
    }
    let mut p = c.p as u64;
    if v >= 7 {
        p = p.next_multiple_of(16);
    } else {
        // Some late versions of the engine did the same without saying so.
        let q = p.next_multiple_of(16);
        let ver = numbers(&engine);
        if ver >= (2019, 4) && h.get(p as usize..q as usize).is_some_and(|b| b.iter().all(|b| *b == 0)) {
            p = q;
        }
    }
    if size > 256 << 20 {
        return Err(dat("Unity bundle"));
    }
    let at = if flags & 0x80 != 0 { total.min(s.len()).saturating_sub(len) } else { p };
    let info = block(s.get(at, len as usize)?, size, (flags & 63) as u8)?;
    if flags & 0x80 == 0 {
        p += len;
    }
    if flags & 0x200 != 0 {
        p = p.next_multiple_of(16);
    }
    let mut c = Cur::new(&info, true);
    c.take(16)?;
    for _ in 0..c.count(10)? {
        let (size, len, f) = (c.u32()?, c.u32()?, c.u16()?);
        if f & 63 == 0 && size != len {
            return Err(dat("Unity block"));
        }
        add(&mut p, len, size, (f & 63) as u8);
    }
    let n = c.count(21)?;
    let nodes = (0..n).map(|_| Ok((c.u64()?, c.u64()?, c.u32()?, c.cstr()?))).collect::<Result<Vec<_>>>()?;
    let size = blocks.last().map_or(0, |b| b.at + b.size as u64);
    let all: Source = Arc::new(Blocks { src: s.clone(), v: blocks, size, cache: Default::default() });
    for (at, l, _, n) in nodes {
        files.push((n, part(&all, at, l)));
    }
    Ok(Bundle { files, props })
}
/// Year (or major number) and minor number of an engine's version.
fn numbers(v: &str) -> (u32, u32) {
    let mut n = v.split(|c: char| !c.is_ascii_digit()).map(|x| x.parse().unwrap_or(0));
    (n.next().unwrap_or(0), n.next().unwrap_or(0))
}
/// The files of a bundle as they are, for those who want them.
pub fn open_raw(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let b = bundle(&s)?;
    let mut m = Mixed::new("UnityFS");
    for (n, s) in b.files {
        m.plain(&n, s);
    }
    m.f.a.props = b.props;
    m.done()
}
pub fn open(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut m = Mixed::new("Unity");
    let b = bundle(&s)?;
    m.f.a.props = b.props;
    let by: HashMap<String, Source> = b.files.iter().map(|(n, s)| (n.rsplit('/').next().unwrap_or(n).to_lowercase(), s.clone())).collect();
    let near = |n: &str| by.get(&n.to_lowercase()).cloned().or_else(|| (o.volumes)(n));
    let mut used = false;
    for (_, s) in &b.files {
        if is_serial(s) {
            records(s, &near, &mut m)?;
            used = true;
        }
    }
    for (n, s) in &b.files {
        // What textures and sounds lie in has been given out with them.
        if !is_serial(s) && !(used && (n.ends_with(".resS") || n.ends_with(".resource"))) {
            m.plain(n, s.clone());
        }
    }
    m.done()
}

// ----------------------------------------------------------- .assets files

pub fn is_serial(s: &Source) -> bool {
    let Ok(h) = s.upto(0, 48) else { return false };
    if h.len() < 48 {
        return false;
    }
    let v = be32(&h, 8);
    match v {
        9..=21 => be32(&h, 4) as u64 == s.len() && be32(&h, 0) as u64 <= s.len() && be32(&h, 12) as u64 <= s.len() && h[16] < 2,
        22..=40 => be64(&h, 24) == s.len() && be64(&h, 32) <= s.len() && h[16] < 2,
        _ => false,
    }
}
pub fn open_assets(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_serial(&s) {
        return Err(Error::NotArchive);
    }
    let mut m = Mixed::new("UnityAssets");
    records(&s, &|n| (o.volumes)(n), &mut m)?;
    m.done()
}
struct Rec {
    id: i64,
    at: u64,
    len: u64,
    class: i32,
}
fn records(s: &Source, near: &dyn Fn(&str) -> Option<Source>, m: &mut Mixed) -> Result<()> {
    let h = s.get(0, 48)?;
    let v = be32(&h, 8);
    let (meta, data, from) = if v >= 22 { (be32(&h, 20) as u64, be64(&h, 32), 48) } else { (be32(&h, 0) as u64, be32(&h, 12) as u64, 20) };
    let big = h[16] != 0;
    // `meta` counts from the end of the header, or from the file's start.
    let t = s.upto(from, meta.saturating_add(16).min(1 << 31) as usize)?;
    let mut c = Cur::new(&t, big);
    let engine = c.cstr()?;
    let ver = numbers(&engine);
    c.u32()?; // platform
    let trees = v < 13 || c.u8()? != 0;
    let n = c.count(4)?;
    let mut classes = vec![];
    for _ in 0..n {
        let mut class = c.u32()? as i32;
        if v >= 16 {
            c.u8()?;
        }
        if v >= 17 {
            c.u16()?;
        }
        if v >= 13 {
            if v < 16 && class < 0 || v >= 16 && class == 114 {
                c.take(16)?;
            }
            c.take(16)?;
        }
        if v < 16 && class < 0 {
            class = 114;
        }
        classes.push(class);
        if trees {
            tree(&mut c, v)?;
            if v >= 21 {
                let k = c.count(4)?;
                c.take(k * 4)?;
            }
        }
    }
    let wide = v < 14 && c.u32()? != 0;
    let n = c.count(12)?;
    let mut recs = Vec::with_capacity(n);
    for _ in 0..n {
        let id = if wide {
            c.u64()? as i64
        } else if v < 14 {
            c.u32()? as i32 as i64
        } else {
            // Aligned from the file's start; the header is a multiple of 4.
            c.align();
            c.u64()? as i64
        };
        let at = if v >= 22 { c.u64()? } else { c.u32()? as u64 };
        let len = c.u32()? as u64;
        let k = c.u32()? as i32;
        let class = if v < 16 { c.u16()? as i16 as i32 } else { *classes.get(k as usize).ok_or_else(|| dat("Unity record"))? };
        if v < 17 {
            c.u16()?;
        }
        if v == 15 || v == 16 {
            c.u8()?;
        }
        recs.push(Rec { id, at: at.saturating_add(data), len, class });
    }
    if m.f.a.props.is_empty() {
        m.f.a.props.push(("Version".into(), v.to_string()));
        m.f.a.props.push(("Unity".into(), engine));
    }
    // Bundles know the path each asset had in the project.
    let mut paths: HashMap<i64, String> = HashMap::new();
    for r in recs.iter().filter(|r| r.class == 142 && !big) {
        let d = s.get(r.at, r.len.min(256 << 20) as usize)?;
        let _ = container(&d, &mut paths);
    }
    for r in &recs {
        let class = name_of(r.class);
        let folder = class.map_or_else(|| format!("Class{}", r.class), |c| c.0.to_string());
        let d = s.upto(r.at, r.len.min(4096) as usize)?;
        let mut name = String::new();
        if class.is_some_and(|c| c.1) {
            if let Ok(b) = Cur::new(&d, big).str() {
                if b.len() <= 256 && std::str::from_utf8(b).is_ok_and(|s| !s.chars().any(|c| c.is_control())) {
                    name = text(b).replace(['/', '\\', ':'], "_");
                }
            }
        }
        let whole = part(s, r.at, r.len);
        let good = if big { None } else { convert(r, &d, &whole, ver, near).unwrap_or(None) };
        let (ext, src) = good.unwrap_or(("dat", whole));
        let path = match paths.get(&r.id) {
            // Several assets can share a path: a sprite and its texture.
            Some(p) if ext != "dat" => format!("{}.{ext}", p.rsplit_once('.').filter(|x| !x.1.contains('/')).map_or(&p[..], |x| x.0)),
            _ if name.is_empty() => format!("{folder}/{}.{ext}", r.id),
            _ => format!("{folder}/{name}.{ext}"),
        };
        m.plain(&path, src).packed = None;
    }
    Ok(())
}
/// Skips the description of a type.
fn tree(c: &mut Cur, v: u32) -> Result<()> {
    if v >= 12 || v == 10 {
        let (n, l) = (c.u32()? as usize, c.u32()? as usize);
        c.take(n.saturating_mul(if v >= 19 { 32 } else { 24 }))?;
        c.take(l)?;
        return Ok(());
    }
    // Before that, a tree in the order it is walked.
    let mut left = 1usize;
    while left > 0 {
        c.cstr()?;
        c.cstr()?;
        c.take(24)?;
        left = left - 1 + c.count(26)?;
    }
    Ok(())
}
fn container(d: &[u8], paths: &mut HashMap<i64, String>) -> Result<()> {
    let mut c = Cur::new(d, false);
    c.str()?;
    let n = c.count(12)?;
    c.take(n * 12)?;
    for _ in 0..c.count(24)? {
        let p = text(c.str()?);
        c.take(8)?;
        let file = c.u32()?;
        let id = c.u64()? as i64;
        if file == 0 && !p.is_empty() && p.len() < 1024 {
            paths.entry(id).or_insert(p);
        }
    }
    Ok(())
}
type Out = Option<(&'static str, Source)>;
/// The file in a record, for the kinds that have one.
fn convert(r: &Rec, d: &[u8], whole: &Source, ver: (u32, u32), near: &dyn Fn(&str) -> Option<Source>) -> Result<Out> {
    let base = |p: &[u8]| text(p).replace('\\', "/").rsplit('/').next().unwrap_or("").to_string();
    // Big contents lie in a file of their own.
    let far = |p: &[u8], at: u64, len: u64| -> Option<Source> {
        let f = near(&base(p))?;
        (at.checked_add(len)? <= f.len()).then(|| section(&f, at, len))
    };
    let mut c = Cur::new(d, false);
    Ok(match r.class {
        49 => {
            c.str()?;
            let n = c.u32()? as u64;
            if c.p as u64 + n > r.len {
                return Ok(None);
            }
            let s = section(whole, c.p as u64, n);
            let h = s.upto(0, 1024)?;
            let ext = if h.iter().any(|b| *b < 9 || (14..32).contains(b)) { "bytes" } else { "txt" };
            Some((ext, s))
        }
        83 | 329 => {
            // Name of the file, place and size, wherever they stand.
            let i = (0..d.len().saturating_sub(24)).step_by(4).find(|i| {
                let l = le32(d, *i) as usize;
                (4..512).contains(&l) && d.get(i + 4..i + 4 + l).is_some_and(|p| p.ends_with(b".resource") || p.ends_with(b".resS"))
            });
            let Some(i) = i else { return Ok(None) };
            c.p = i;
            let p = c.str()?;
            let (at, len) = (c.u64()?, c.u64()?);
            let Some(f) = far(p, at, len) else { return Ok(None) };
            let ext = match f.upto(0, 12)?[..] {
                [b'F', b'S', b'B', ..] => "fsb",
                [b'O', b'g', b'g', b'S', ..] => "ogg",
                [b'R', b'I', b'F', b'F', ..] => "wav",
                [_, _, _, _, b'f', b't', b'y', b'p', ..] => "mp4",
                [0x1a, 0x45, 0xdf, 0xa3, ..] => "webm",
                _ => "bin",
            };
            Some((ext, f))
        }
        128 => {
            // The font file is the one long array in the record.
            let d = whole.get(0, r.len.min(64 << 20) as usize)?;
            let i = (0..d.len().saturating_sub(12)).step_by(4).find(|i| {
                let l = le32(&d, *i) as usize;
                l > 100 && i + 4 + l <= d.len() && (d[i + 4..].starts_with(b"OTTO") || d[i + 4..].starts_with(&[0, 1, 0, 0]))
            });
            i.map(|i| (if d[i + 4] == b'O' { "otf" } else { "ttf" }, section(whole, i as u64 + 4, le32(&d, i) as u64)))
        }
        28 => texture(&mut c, whole, ver, &far)?,
        _ => None,
    })
}
fn texture(c: &mut Cur, whole: &Source, ver: (u32, u32), far: &dyn Fn(&[u8], u64, u64) -> Option<Source>) -> Result<Out> {
    if ver < (5, 0) {
        return Ok(None);
    }
    c.str()?;
    if ver >= (2017, 3) {
        c.take(if ver >= (2023, 2) { 1 } else if ver >= (2020, 2) { 6 } else { 5 })?;
        c.align();
    }
    let (w, h, _) = (c.u32()?, c.u32()?, c.u32()?);
    if ver >= (2020, 1) {
        c.u32()?;
    }
    let format = c.u32()?;
    let mips = if ver < (5, 3) {
        let m = c.u8()? != 0;
        if m { 32 - w.max(h).leading_zeros() } else { 1 }
    } else {
        c.u32()?
    };
    let flags = 1 + (ver >= (2020, 1)) as usize + (ver >= (2019, 3)) as usize;
    c.take(flags)?;
    if ver >= (2022, 2) {
        c.align();
        c.str()?;
    }
    if ver < (5, 5) {
        c.u8()?;
    }
    if ver >= (2018, 2) {
        c.u8()?;
    }
    c.align();
    if ver >= (2018, 2) {
        c.u32()?;
    }
    let images = c.u32()?;
    c.u32()?; // dimension
    c.take(if ver >= (2017, 1) { 24 } else { 16 })?;
    c.take(8)?; // lightmap format, colour space
    if ver >= (2020, 2) {
        c.str()?;
    }
    let n = c.u32()? as u64;
    if !(1..=16384).contains(&w) || !(1..=16384).contains(&h) || !(1..=15).contains(&mips) || images > 4096 {
        return Ok(None);
    }
    let src = if n > 0 {
        if c.p as u64 + n > whole.len() {
            return Ok(None);
        }
        section(whole, c.p as u64, n)
    } else if ver >= (5, 3) {
        let at = if ver >= (2020, 1) { c.u64()? } else { c.u32()? as u64 };
        let len = c.u32()? as u64;
        match far(c.str()?, at, len) {
            Some(s) => s,
            None => return Ok(None),
        }
    } else {
        return Ok(None);
    };
    // DXGI's number and bytes for a pixel, or for 4 by 4 of them.
    let (dxgi, bytes, four) = match format {
        1 => (65, 1, false),
        4 => (28, 4, false),
        7 => (85, 2, false),
        9 => (56, 2, false),
        14 => (87, 4, false),
        15 => (54, 2, false),
        16 => (34, 4, false),
        17 => (10, 8, false),
        18 => (41, 4, false),
        19 => (16, 8, false),
        20 => (2, 16, false),
        62 => (49, 2, false),
        63 => (61, 1, false),
        10 => (71, 8, true),
        11 => (74, 16, true),
        12 => (77, 16, true),
        24 => (95, 16, true),
        25 => (98, 16, true),
        26 => (80, 8, true),
        27 => (83, 16, true),
        48..=59 | 66..=71 => {
            let b = [4u8, 5, 6, 8, 10, 12][((format - if format >= 66 { 66 } else { 48 }) % 6) as usize];
            let mut t = vec![0x13, 0xab, 0xa1, 0x5c, b, b, 1];
            for x in [w, h, 1] {
                t.extend(&x.to_le_bytes()[..3]);
            }
            let l = (w.div_ceil(b as u32) * h.div_ceil(b as u32)) as u64 * 16;
            if l > src.len() {
                return Ok(None);
            }
            return Ok(Some(("astc", Concat::new(vec![Arc::new(t), section(&src, 0, l)]))));
        }
        // Crunched: a .crn file, whose header the engine changed a little.
        28 | 29 | 64 | 65 => return Ok(Some(("crn", src))),
        30..=34 | 41..=47 | 60 | 61 => return Ok(ktx(format, w, h, mips, &src)),
        2 | 3 | 5 | 13 => (0, if format == 3 { 3 } else if format == 5 { 4 } else { 2 }, false),
        _ => return Ok(None),
    };
    let size = |m: u32| {
        let (w, h) = ((w >> m).max(1) as u64, (h >> m).max(1) as u64);
        if four { w.div_ceil(4) * h.div_ceil(4) * bytes } else { w * h * bytes }
    };
    // As many of the smaller copies as are there.
    let (mut l, mut k) = (0, 0);
    while k < mips && l + size(k) <= src.len() {
        l += size(k);
        k += 1;
    }
    if k == 0 {
        return Ok(None);
    }
    let mut head = dds(h, w, k as u8, dxgi, 0);
    if dxgi == 0 {
        // Orders of colours that only the older header can tell.
        let (bits, m): (u32, [u32; 4]) = match format {
            2 => (16, [0xf00, 0xf0, 0xf, 0xf000]),
            3 => (24, [0xff, 0xff00, 0xff_0000, 0]),
            5 => (32, [0xff00, 0xff_0000, 0xff00_0000, 0xff]),
            _ => (16, [0xf000, 0xf00, 0xf0, 0xf]),
        };
        head.truncate(128);
        let kind = if m[3] == 0 { 0x40 } else { 0x41 };
        for (i, x) in [kind, 0, bits].into_iter().chain(m).enumerate() {
            head[80 + i * 4..84 + i * 4].copy_from_slice(&x.to_le_bytes());
        }
    }
    Ok(Some(("dds", Concat::new(vec![Arc::new(head), section(&src, 0, l)]))))
}
/// The compressed kinds of phones, in the file their makers chose for them.
fn ktx(format: u32, w: u32, h: u32, mips: u32, src: &Source) -> Out {
    let (gl, base, bytes) = match format {
        30 => (0x8c01, 0x1907, 0),
        31 => (0x8c03, 0x1908, 0),
        32 => (0x8c00, 0x1907, 1),
        33 => (0x8c02, 0x1908, 1),
        34 | 60 => (0x8d64, 0x1907, 8),
        41 | 42 => (0x9270 + format - 41, 0x1903, 8),
        43 | 44 => (0x9270 + format - 41, 0x8227, 16),
        45 => (0x9274, 0x1907, 8),
        46 => (0x9276, 0x1908, 8),
        _ => (0x9278, 0x1908, 16),
    };
    let size = |m: u32| {
        let (w, h) = ((w >> m).max(1) as u64, (h >> m).max(1) as u64);
        match bytes {
            0 => w.max(16) * h.max(8) / 4,
            1 => w.max(8) * h.max(8) / 2,
            b => w.div_ceil(4) * h.div_ceil(4) * b,
        }
    };
    let mut v: Vec<Source> = vec![];
    let (mut l, mut k) = (0, 0);
    while k < mips && l + size(k) <= src.len() {
        v.push(Arc::new((size(k) as u32).to_le_bytes().to_vec()));
        v.push(section(src, l, size(k)));
        l += size(k);
        k += 1;
    }
    if k == 0 {
        return None;
    }
    let mut t = b"\xabKTX 11\xbb\r\n\x1a\n".to_vec();
    for x in [0x0403_0201, 0, 1, 0, gl, base, w, h, 0, 0, 1, k, 0] {
        t.extend(x.to_le_bytes());
    }
    v.insert(0, Arc::new(t));
    Some(("ktx", Concat::new(v)))
}
/// Names of the engine's classes, and whether a record starts with its name.
fn name_of(c: i32) -> Option<(&'static str, bool)> {
    const T: &[(i32, &str, bool)] = &[
        (1, "GameObject", false),
        (2, "Component", false),
        (4, "Transform", false),
        (12, "ParticleAnimator", false),
        (20, "Camera", false),
        (21, "Material", true),
        (23, "MeshRenderer", false),
        (25, "Renderer", false),
        (28, "Texture2D", true),
        (33, "MeshFilter", false),
        (43, "Mesh", true),
        (47, "QualitySettings", false),
        (48, "Shader", true),
        (49, "TextAsset", true),
        (54, "Rigidbody", false),
        (64, "MeshCollider", false),
        (65, "BoxCollider", false),
        (72, "ComputeShader", true),
        (74, "AnimationClip", true),
        (81, "AudioListener", false),
        (82, "AudioSource", false),
        (83, "AudioClip", true),
        (84, "RenderTexture", true),
        (86, "CustomRenderTexture", true),
        (89, "Cubemap", true),
        (90, "Avatar", true),
        (91, "AnimatorController", true),
        (95, "Animator", false),
        (98, "DelayedCallManager", false),
        (104, "RenderSettings", false),
        (108, "Light", false),
        (109, "CGProgram", false),
        (111, "Animation", false),
        (114, "MonoBehaviour", false),
        (115, "MonoScript", true),
        (117, "Texture3D", true),
        (120, "LineRenderer", false),
        (121, "Flare", true),
        (124, "FlareLayer", false),
        (128, "Font", true),
        (130, "NamedObject", false),
        (134, "PhysicMaterial", true),
        (135, "SphereCollider", false),
        (137, "SkinnedMeshRenderer", false),
        (141, "BuildSettings", false),
        (142, "AssetBundle", true),
        (147, "ResourceManager", false),
        (150, "PreloadData", true),
        (152, "MovieTexture", true),
        (156, "TerrainData", true),
        (157, "LightmapSettings", false),
        (162, "EditorUserSettings", false),
        (171, "SparseTexture", true),
        (184, "SubstanceArchive", true),
        (185, "ProceduralMaterial", true),
        (187, "Texture2DArray", true),
        (188, "CubemapArray", true),
        (194, "NavMeshObsolete", false),
        (196, "NavMeshSettings", false),
        (198, "ParticleSystem", false),
        (199, "ParticleSystemRenderer", false),
        (205, "LODGroup", false),
        (206, "BlendTree", true),
        (207, "Motion", true),
        (212, "SpriteRenderer", false),
        (213, "Sprite", true),
        (218, "Terrain", false),
        (220, "LightProbeGroup", false),
        (221, "AnimatorOverrideController", true),
        (222, "CanvasRenderer", false),
        (223, "Canvas", false),
        (224, "RectTransform", false),
        (225, "CanvasGroup", false),
        (226, "BillboardAsset", true),
        (227, "BillboardRenderer", false),
        (228, "SpeedTreeWindAsset", false),
        (229, "AnchoredJoint2D", false),
        (238, "NavMeshData", true),
        (240, "AudioMixer", true),
        (241, "AudioMixerController", true),
        (243, "AudioMixerGroupController", true),
        (245, "AudioMixerSnapshotController", true),
        (258, "LightProbes", true),
        (271, "SampleClip", true),
        (272, "AudioMixerSnapshot", true),
        (273, "AudioMixerGroup", true),
        (290, "AssetBundleManifest", true),
        (319, "AvatarMask", true),
        (320, "PlayableDirector", false),
        (328, "VideoPlayer", false),
        (329, "VideoClip", true),
        (331, "SpriteMask", false),
        (363, "OcclusionCullingData", false),
        (156049354, "Grid", false),
        (483693784, "TilemapRenderer", false),
        (687078895, "SpriteAtlas", true),
        (850595691, "LightingSettings", true),
        (1953259897, "TerrainLayer", true),
        (2058629509, "VisualEffectAsset", false),
    ];
    T.binary_search_by_key(&c, |x| x.0).ok().map(|i| (T[i].1, T[i].2))
}

// -------------------------------------------------------------- web builds

pub fn open_web(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 20)?;
    if &h[..16] != b"UnityWebData1.0\0" {
        return Err(Error::NotArchive);
    }
    let t = s.get(0, (le32(&h, 16) as usize).min(64 << 20))?;
    let mut c = Cur::new(&t, false);
    c.p = 20;
    let mut m = Mixed::new("UnityWebData");
    while c.p + 12 <= t.len() {
        let (at, len, n) = (c.u32()? as u64, c.u32()? as u64, c.u32()? as usize);
        let n = text(c.take(n)?);
        m.plain(&n, part(&s, at, len));
    }
    m.done()
}
