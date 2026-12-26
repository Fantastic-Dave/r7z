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
    /// For writing it anew: flags of the files, and the header.
    marks: Vec<u32>,
    head: Head,
}
struct Head {
    kind: String,
    v: u32,
    player: String,
    engine: String,
    flags: u32,
    /// Whether the data starts on a round place though the version does not say so.
    round: bool,
}
fn bundle(s: &Source) -> Result<Bundle> {
    let h = s.upto(0, 4096)?;
    if !is_bundle(&h) {
        return Err(Error::NotArchive);
    }
    let mut c = Cur::new(&h, true);
    let kind = c.cstr()?;
    let v = c.u32()?;
    let (player, engine) = (c.cstr()?, c.cstr()?);
    let mut head = Head { kind: kind.clone(), v, player, engine: engine.clone(), flags: 0, round: false };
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
        let start = c.u32()? as u64;
        c.u32()?;
        let n = c.count(8)?;
        let mut last = (0, 0);
        for _ in 0..n {
            last = (c.u32()?, c.u32()?);
        }
        let (mut len, size) = last;
        len = len.min(s.len().saturating_sub(start) as u32);
        let mut from = start;
        let all: Source = if kind == "UnityWeb" {
            // An .lzma file: its header has the size as well.
            check_mem(size as u64)?;
            let d = s.get(start, len as usize)?;
            let (p, b) = d.split_at_checked(13).ok_or_else(|| dat("UnityWeb"))?;
            let mut o = vec![];
            LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b.to_vec()))), &p[..5], Some(size as u64))?.take(size as u64).read_to_end(&mut o)?;
            Arc::new(o)
        } else {
            add(&mut from, len, len, 0);
            part(s, start, len as u64)
        };
        let t = all.upto(0, 1 << 20)?;
        let mut c = Cur::new(&t, true);
        for _ in 0..c.count(9)? {
            let n = c.cstr()?;
            let (at, l) = (c.u32()? as u64, c.u32()? as u64);
            files.push((n, part(&all, at, l)));
        }
        return Ok(Bundle { marks: vec![0; files.len()], files, props, head });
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
            head.round = q != p;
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
    head.flags = flags;
    let marks = nodes.iter().map(|n| n.2).collect();
    for (at, l, _, n) in nodes {
        files.push((n, part(&all, at, l)));
    }
    Ok(Bundle { files, props, marks, head })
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
    for (i, (n, f)) in b.files.into_iter().enumerate() {
        m.plain(&n, f.clone());
        m.f.raw(f, i as u64, &note(i, usize::MAX));
        if m.f.a.head.is_empty() {
            m.f.a.head = b"b".to_vec();
        }
    }
    // The archive itself, for writing it anew.
    m.f.a.main = None;
    m.f.a.raw.insert(usize::MAX, Raw { src: s, size: 0, code: 0, x: vec![] });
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
    for (i, (_, s)) in b.files.iter().enumerate() {
        if is_serial(s) {
            records(s, &near, &mut m, i)?;
            used = true;
        }
    }
    m.f.a.raw.insert(usize::MAX, Raw { src: s, size: 0, code: 0, x: vec![] });
    for (i, (n, s)) in b.files.iter().enumerate() {
        // What textures and sounds lie in has been given out with them.
        if !is_serial(s) && !(used && (n.ends_with(".resS") || n.ends_with(".resource"))) {
            m.plain(n, s.clone());
            m.f.raw(s.clone(), 0, &note(i, usize::MAX));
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
    records(&s, &|n| (o.volumes)(n), &mut m, 0)?;
    m.f.a.raw.insert(usize::MAX, Raw { src: s, size: 0, code: 0, x: vec![] });
    m.done()
}
struct Rec {
    id: i64,
    at: u64,
    len: u64,
    class: i32,
    /// Where the table tells its place and length.
    pos: u64,
}
struct Serial {
    v: u32,
    big: bool,
    data: u64,
    engine: String,
    recs: Vec<Rec>,
}
fn note(file: usize, item: usize) -> Vec<u8> {
    [(file as u32).to_le_bytes(), (item as u32).to_le_bytes()].concat()
}
fn serial(s: &Source) -> Result<Serial> {
    let h = s.get(0, 48)?;
    let v = be32(&h, 8);
    let (meta, data, from) = if v >= 22 { (be32(&h, 20) as u64, be64(&h, 32), 48) } else { (be32(&h, 0) as u64, be32(&h, 12) as u64, 20) };
    let big = h[16] != 0;
    // `meta` counts from the end of the header, or from the file's start.
    let t = s.upto(from, meta.saturating_add(16).min(1 << 31) as usize)?;
    let mut c = Cur::new(&t, big);
    let engine = c.cstr()?;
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
        let pos = from + c.p as u64;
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
        recs.push(Rec { id, at: at.saturating_add(data), len, class, pos });
    }
    Ok(Serial { v, big, data, engine, recs })
}
fn records(s: &Source, near: &dyn Fn(&str) -> Option<Source>, m: &mut Mixed, file: usize) -> Result<()> {
    let Serial { v, big, engine, recs, .. } = serial(s)?;
    let ver = numbers(&engine);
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
    for (k, r) in recs.iter().enumerate() {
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
        m.f.raw(s.clone(), 0, &note(file, k));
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
type Out_ = Option<(&'static str, Source)>;
/// Where a sound's record names the file its data is in.
fn far_at(d: &[u8]) -> Option<usize> {
    (0..d.len().saturating_sub(24)).step_by(4).find(|i| {
        let l = le32(d, *i) as usize;
        (4..512).contains(&l) && d.get(i + 4..i + 4 + l).is_some_and(|p| p.ends_with(b".resource") || p.ends_with(b".resS"))
    })
}
fn font_at(d: &[u8]) -> Option<usize> {
    (0..d.len().saturating_sub(12)).step_by(4).find(|i| {
        let l = le32(d, *i) as usize;
        l > 100 && i + 4 + l <= d.len() && (d[i + 4..].starts_with(b"OTTO") || d[i + 4..].starts_with(&[0, 1, 0, 0]))
    })
}
/// The file in a record, for the kinds that have one.
fn convert(r: &Rec, d: &[u8], whole: &Source, ver: (u32, u32), near: &dyn Fn(&str) -> Option<Source>) -> Result<Out_> {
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
            let Some(i) = far_at(d) else { return Ok(None) };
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
            font_at(&d).map(|i| (if d[i + 4] == b'O' { "otf" } else { "ttf" }, section(whole, i as u64 + 4, le32(&d, i) as u64)))
        }
        28 => texture(&mut c, whole, ver, &far)?,
        _ => None,
    })
}
fn texture(c: &mut Cur, whole: &Source, ver: (u32, u32), far: &dyn Fn(&[u8], u64, u64) -> Option<Source>) -> Result<Out_> {
    texture_at(c, whole, ver, far, &mut None)
}
/// Also tells where the length of the picture's data stands, and that length.
fn texture_at(c: &mut Cur, whole: &Source, ver: (u32, u32), far: &dyn Fn(&[u8], u64, u64) -> Option<Source>, spot: &mut Option<(usize, u32)>) -> Result<Out_> {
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
    *spot = Some((c.p, 0));
    let n = c.u32()? as u64;
    *spot = Some((c.p - 4, n as u32));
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
fn ktx(format: u32, w: u32, h: u32, mips: u32, src: &Source) -> Out_ {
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

// ----------------------------------------------------------------- writing

use super::write::{each, lz4_block, n32, File, Out};

pub(super) fn write(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    let Some(r) = o.ranges() else { return msg("Unity files can only be changed, not made: the engine's version has to come from somewhere") };
    let src = r.raw.get(&usize::MAX).ok_or_else(|| dat("Unity"))?.src.clone();
    if kind == "UnityFS" {
        // The inner files, whatever they are.
        let b = bundle(&src)?;
        let mut nodes = vec![];
        for f in &v {
            let old = o.raw(f).or_else(|| r.raw.get(&f.like?));
            let mark = old.map_or(0, |x| b.marks[x.code as usize]);
            let data = match o.raw(f) {
                Some(x) => x.src.clone(),
                None => data_of(o, f)?,
            };
            let mark = if old.is_none() && f.path.contains("CAB-") && is_serial(&data) { 4 } else { mark };
            nodes.push((f.path.clone(), mark, data));
        }
        return pack(o, &b.head, nodes);
    }
    if v.len() != r.items.len() || v.iter().any(|f| !f.same) {
        return msg("in Unity files, objects can be replaced but not added, removed or renamed; -tUnityFS works on the files of a bundle");
    }
    // What is new, by inner file and object.
    let mut news: HashMap<usize, Vec<(usize, &File)>> = HashMap::new();
    for f in v.iter().filter(|f| f.kept.is_none()) {
        let x = o.record(f).ok_or_else(|| dat("Unity"))?;
        news.entry(le32(x, 0) as usize).or_default().push((le32(x, 4) as usize, f));
    }
    if kind == "UnityAssets" {
        let n = news.remove(&0).unwrap_or_default();
        let s = objects(o, &src, n, &mut |_, _| None)?;
        return o.copy(&s).map(|_| ());
    }
    let b = bundle(&src)?;
    let mut files = b.files.clone();
    let mut more: HashMap<String, Vec<Source>> = HashMap::new();
    for (i, n) in news {
        if let [(k, f)] = n[..] {
            if k == u32::MAX as usize {
                files[i].1 = data_of(o, f)?;
                continue;
            }
        }
        // Sounds go to the end of the file that holds the others.
        let mut add = |name: &str, d: Vec<u8>| -> Option<u64> {
            let (n, s) = b.files.iter().find(|x| x.0.rsplit('/').next().is_some_and(|x| x.eq_ignore_ascii_case(name)))?;
            let l = more.entry(n.clone()).or_default();
            let at = s.len() + l.iter().map(|s| s.len()).sum::<u64>();
            let gap = at.next_multiple_of(16) - at;
            l.push(Arc::new(vec![0; gap as usize]));
            l.push(Arc::new(d));
            Some(at + gap)
        };
        files[i].1 = objects(o, &b.files[i].1, n, &mut add)?;
    }
    for (n, s) in &mut files {
        if let Some(l) = more.remove(n) {
            *s = Concat::new([vec![s.clone()], l].concat());
        }
    }
    let nodes = files.into_iter().zip(b.marks).map(|((n, s), m)| (n, m, s)).collect();
    pack(o, &b.head, nodes)
}
/// Large files stay on disk.
fn data_of(o: &mut Out, f: &File) -> Result<Source> {
    if let ItemSrc::File(p) = &f.src {
        o.p.start(&f.path);
        return Ok(FileSource::open(p)?);
    }
    Ok(Arc::new(o.load(f)?))
}
/// An .assets file with some of its objects replaced.
fn objects(o: &mut Out, s: &Source, news: Vec<(usize, &File)>, add: &mut dyn FnMut(&str, Vec<u8>) -> Option<u64>) -> Result<Source> {
    let t = serial(s)?;
    let ver = numbers(&t.engine);
    let mut head = s.get(0, t.data as usize)?;
    let mut order: Vec<usize> = (0..t.recs.len()).collect();
    order.sort_by_key(|i| t.recs[*i].at);
    let mut v: Vec<Source> = vec![Arc::new(vec![])];
    let mut at = 0u64;
    let news: HashMap<usize, &File> = news.into_iter().collect();
    for i in order {
        let r = &t.recs[i];
        let old = section(s, r.at, r.len);
        let d: Source = match news.get(&i) {
            Some(f) if t.big && !f.path.ends_with(".dat") => return msg(format!("{}: files of consoles can only take whole objects", f.path)),
            Some(f) => {
                let new = o.load(f)?;
                Arc::new(object(r, old.get(0, r.len as usize)?, new, &f.path, ver, add)?)
            }
            None => old,
        };
        let gap = at.next_multiple_of(if t.v >= 22 { 16 } else { 8 }) - at;
        if gap > 0 {
            v.push(Arc::new(vec![0; gap as usize]));
            at += gap;
        }
        let (p, l) = (r.pos as usize, d.len());
        let mut put = |p: usize, b: &[u8]| {
            let mut b = b.to_vec();
            if t.big {
                b.reverse();
            }
            if let Some(h) = head.get_mut(p..p.saturating_add(b.len())) {
                h.copy_from_slice(&b);
            }
        };
        if t.v >= 22 {
            put(p, &at.to_le_bytes());
            put(p + 8, &n32(l)?);
        } else {
            put(p, &n32(at)?);
            put(p + 4, &n32(l)?);
        }
        at += l;
        v.push(d);
    }
    let total = t.data + at;
    if t.v >= 22 {
        head[24..32].copy_from_slice(&total.to_be_bytes());
    } else {
        head[4..8].copy_from_slice(&u32::from_le_bytes(n32(total)?).to_be_bytes());
    }
    v[0] = Arc::new(head);
    Ok(Concat::new(v))
}
/// Puts a file back into the object it came from.
fn object(r: &Rec, d: Vec<u8>, new: Vec<u8>, path: &str, ver: (u32, u32), add: &mut dyn FnMut(&str, Vec<u8>) -> Option<u64>) -> Result<Vec<u8>> {
    let ext = path.rsplit('.').next().unwrap_or("");
    if ext == "dat" {
        return Ok(new);
    }
    // Length, bytes, padding in place of those at `p`.
    let swap = |p: usize, len: usize, new: &[u8]| -> Result<Vec<u8>> {
        let mut o = d[..p].to_vec();
        o.extend(n32(new.len() as u64)?);
        o.extend(new);
        o.resize(o.len().next_multiple_of(4), 0);
        o.extend(d.get((p + 4 + len).next_multiple_of(4)..).unwrap_or(b""));
        Ok(o)
    };
    let mut c = Cur::new(&d, false);
    match r.class {
        49 => {
            c.str()?;
            let p = c.p;
            swap(p, le32(&d, p) as usize, &new)
        }
        128 => {
            let p = font_at(&d).ok_or_else(|| dat("Font"))?;
            swap(p, le32(&d, p) as usize, &new)
        }
        83 | 329 => {
            c.p = far_at(&d).ok_or_else(|| dat("AudioClip"))?;
            let name = text(c.str()?).replace('\\', "/");
            let p = c.p;
            let len = new.len() as u64;
            let Some(at) = add(name.rsplit('/').next().unwrap_or(""), new) else { return msg(format!("{path}: its data is in a file of its own, {name}, beside this one")) };
            let mut o = d.clone();
            o.get_mut(p..p + 16).ok_or_else(|| dat("AudioClip"))?.copy_from_slice(&[at.to_le_bytes(), len.to_le_bytes()].concat());
            Ok(o)
        }
        28 => {
            let whole: Source = Arc::new(d.clone());
            // Only the header matters here; it is made of the record.
            let mut spot = None;
            texture_at(&mut c, &whole, ver, &|_, _, _| None, &mut spot)?;
            let (p, n) = spot.ok_or_else(|| dat("Texture2D"))?;
            let old = texture_info(&d, ver)?;
            let bad_ = || Error::Msg(format!("{path}: the new picture has to have the size, format and number of levels of the old one"));
            let body: Vec<u8> = match ext {
                "crn" => new,
                "dds" => {
                    let t = dds_kind(&new).ok_or_else(bad_)?;
                    if t.0 != old.0 || old.1 != Some(t.1) {
                        return Err(bad_());
                    }
                    new[t.2..].to_vec()
                }
                "astc" => {
                    let n = |i: usize| new.get(i..i + 3).map_or(0, |b| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16);
                    if !new.starts_with(&[0x13, 0xab, 0xa1, 0x5c]) || (n(7), n(10)) != (old.0.0, old.0.1) {
                        return Err(bad_());
                    }
                    new[16..].to_vec()
                }
                "ktx" => {
                    if !new.starts_with(b"\xabKTX 11") || new.len() < 64 || (le32(&new, 36), le32(&new, 40)) != (old.0.0, old.0.1) {
                        return Err(bad_());
                    }
                    let mut o = vec![];
                    let mut p = 64 + le32(&new, 60) as usize;
                    while let Some(l) = new.get(p..p + 4).map(|b| le32(b, 0) as usize) {
                        o.extend(new.get(p + 4..p + 4 + l).ok_or_else(bad_)?);
                        p += 4 + l.next_multiple_of(4);
                    }
                    o
                }
                _ => return Err(bad_()),
            };
            // As long as before, or the engine reads past the end.
            if ext != "crn" && body.len() as u64 != old.2 {
                return Err(bad_());
            }
            let mut o = swap(p, n as usize, &body)?;
            if n == 0 && ver >= (5, 3) {
                // It lay in a file of its own; now it is here.
                let k = p + 4 + body.len().next_multiple_of(4);
                o.truncate(k);
                o.extend(vec![0; if ver >= (2020, 1) { 16 } else { 12 }]);
            }
            Ok(o)
        }
        _ => msg(format!("{path}: this object can only be replaced as a whole")),
    }
}
/// Size, a number for the format, and where the picture begins.
fn dds_kind(h: &[u8]) -> Option<((u32, u32), u32, usize)> {
    if let Some(t) = super::write::dds(h) {
        return Some(((t.w, t.h), t.dxgi, t.head));
    }
    // Orders of colours without a number: the masks tell them apart.
    (h.len() >= 128 && h.starts_with(b"DDS ")).then(|| ((le32(h, 16), le32(h, 12)), crc32fast::hash(&h[88..108]) | 1 << 31, 128))
}
/// Size, format (DXGI's number, if it has one) and bytes of a texture.
fn texture_info(d: &[u8], ver: (u32, u32)) -> Result<((u32, u32), Option<u32>, u64)> {
    let whole: Source = Arc::new(d.to_vec());
    let size = std::cell::Cell::new(0);
    let far = |_: &[u8], _: u64, l: u64| -> Option<Source> {
        size.set(l);
        Some(Extents::new(&(Arc::new(vec![]) as Source), vec![(0, l, None)], l))
    };
    let mut c = Cur::new(d, false);
    let mut spot = None;
    let out = texture_at(&mut c, &whole, ver, &far, &mut spot)?;
    let n = spot.map_or(0, |s| s.1 as u64);
    let len = if n > 0 { n } else { size.get() };
    let Some((_, s)) = out else { return Err(dat("Texture2D")) };
    let h = s.upto(0, 148)?;
    if let Some(t) = dds_kind(&h) {
        return Ok((t.0, Some(t.1), len));
    }
    if h.len() < 64 {
        return Ok(((0, 0), None, len));
    }
    let n = |i: usize| h[i] as u32 | (h[i + 1] as u32) << 8 | (h[i + 2] as u32) << 16;
    Ok((if h.starts_with(&[0x13, 0xab, 0xa1, 0x5c]) { (n(7), n(10)) } else if h.starts_with(b"\xabKTX") { (le32(&h, 36), le32(&h, 40)) } else { (0, 0) }, None, len))
}
fn pack(o: &mut Out, h: &Head, nodes: Vec<(String, u32, Source)>) -> Result<()> {
    let be = |v: u64| -> Result<[u8; 4]> { Ok(u32::from_le_bytes(n32(v)?).to_be_bytes()) };
    let mut b = [h.kind.as_bytes(), &[0], &h.v.to_be_bytes(), h.player.as_bytes(), &[0], h.engine.as_bytes(), &[0]].concat();
    if h.kind != "UnityFS" {
        // The list of files, then the files, as one piece.
        let mut t = be(nodes.len() as u64)?.to_vec();
        let mut at = (4 + nodes.iter().map(|n| n.0.len() as u64 + 9).sum::<u64>()).next_multiple_of(4);
        let first = at;
        for n in &nodes {
            t.extend(n.0.as_bytes());
            t.push(0);
            t.extend(be(at)?);
            t.extend(be(n.2.len())?);
            at = (at + n.2.len()).next_multiple_of(4);
        }
        t.resize(first as usize, 0);
        let mut v: Vec<Source> = vec![Arc::new(t)];
        for n in nodes {
            let gap = n.2.len().next_multiple_of(4) - n.2.len();
            v.push(n.2);
            v.push(Arc::new(vec![0; gap as usize]));
        }
        let mut all = Concat::new(v);
        let full = all.len();
        if h.kind == "UnityWeb" {
            check_mem(full)?;
            let d = all.get(0, full as usize)?;
            let p = crate::codec::lzma_enc::LzmaProps::level(o.o.level.clamp(1, 9)).reduce(full);
            let mut z = p.blob().to_vec();
            z.extend(full.to_le_bytes());
            z.extend(crate::codec::lzma_enc::lzma_encode_mem(p, &d));
            all = Arc::new(z);
        }
        if h.v >= 4 {
            b.extend([0; 20]);
        }
        let len = b.len() as u64 + 24 + if h.v >= 2 { 4 } else { 0 } + if h.v >= 3 { 4 } else { 0 };
        let start = len.next_multiple_of(4);
        for x in [start + all.len(), start, 1, 1, all.len(), full] {
            b.extend(be(x)?);
        }
        if h.v >= 2 {
            b.extend(be(start + all.len())?);
        }
        if h.v >= 3 {
            b.extend(be(first)?);
        }
        b.resize(start as usize, 0);
        o.put(&b)?;
        return o.copy(&all).map(|_| ());
    }
    const BLOCK: usize = 1 << 17;
    let mut at = 0u64;
    let mut dir = (nodes.len() as u32).to_be_bytes().to_vec();
    let mut v = vec![];
    for (n, mark, s) in nodes {
        dir.extend(at.to_be_bytes());
        dir.extend(s.len().to_be_bytes());
        dir.extend(mark.to_be_bytes());
        dir.extend(n.as_bytes());
        dir.push(0);
        at += s.len();
        v.push(s);
    }
    let all = Concat::new(v);
    let count = all.len().div_ceil(BLOCK as u64);
    // The list is stored as it is, so its length is known before the blocks'.
    let size = 16 + 4 + count * 10 + dir.len() as u64;
    let place = b.len() as u64;
    let round = h.v >= 7 || h.round;
    let mut p = place + 20;
    if round {
        p = p.next_multiple_of(16);
    }
    let info = p;
    p += size;
    // Room for encryption flags and such is not taken over.
    let flags = 0x40 | h.flags & 0x200;
    if flags & 0x200 != 0 {
        p = p.next_multiple_of(16);
    }
    o.zeros(p)?;
    let mut list = vec![0; 16];
    list.extend((count as u32).to_be_bytes());
    let level = o.o.level;
    let threads = o.o.threads.max(1);
    let mut r = all.reader(0, all.len());
    let mut left = all.len();
    while left > 0 {
        let mut v = vec![];
        while v.len() < threads * 4 && left > 0 {
            let n = left.min(BLOCK as u64);
            let mut d = vec![0; n as usize];
            r.read_exact(&mut d)?;
            left -= n;
            v.push(d);
        }
        let z = each(&v, threads, |d| Ok(if level == 0 { None } else { Some(lz4_block(d, level)).filter(|z| z.len() < d.len()) }))?;
        for (d, z) in v.iter().zip(z) {
            let s = z.as_deref().unwrap_or(d);
            o.put(s)?;
            list.extend((d.len() as u32).to_be_bytes());
            list.extend((s.len() as u32).to_be_bytes());
            list.extend((if z.is_some() { 3u16 } else { 0 }).to_be_bytes());
            o.p.advance(d.len() as u64)?;
        }
    }
    list.extend(dir);
    b.extend(o.at.to_be_bytes());
    b.extend((size as u32).to_be_bytes());
    b.extend((size as u32).to_be_bytes());
    b.extend(flags.to_be_bytes());
    o.patch(0, &b)?;
    o.patch(info, &list)
}
