//! CASC, how Blizzard's newer games (and Call of Duty from Battle.net) keep
//! their files: many small tables and `data.000` files in the game's folder.
//!
//! Opened by the `.build.info` file at the top of the folder, or one of the
//! index files. Written after the layout described by CascLib (MIT, Ladislav
//! Zezula) and wowdev.wiki. Only what is on the disk is shown; parts of a game
//! that were not downloaded are left out.
use super::keys;
use super::rpf::find_names;
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzh::lz4};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use md5::{Digest, Md5};
use std::collections::{HashMap, HashSet};
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn dat(s: &str) -> Error {
    Error::Data(format!("CASC {s}"))
}
type Key = [u8; 16];
/// Encoded keys are kept by their first nine bytes everywhere.
type EKey = [u8; 9];
fn ekey(b: &[u8]) -> EKey {
    b[..9].try_into().unwrap()
}
fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() < N * 2 || !s.is_ascii() {
        return None;
    }
    let mut o = [0; N];
    for (i, b) in o.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(o)
}

// ----------------------------------------------------------------- frames

/// Salsa20 with a key of 16 bytes.
fn salsa20(key: &[u8; 16], iv: &[u8; 8], d: &mut [u8]) {
    let mut s = [0u32; 16];
    for (i, c) in [(0, b"expa"), (5, b"nd 1"), (10, b"6-by"), (15, b"te k")] {
        s[i] = u32::from_le_bytes(*c);
    }
    for i in 0..4 {
        s[1 + i] = le32(key, i * 4);
        s[11 + i] = le32(key, i * 4);
    }
    s[6] = le32(iv, 0);
    s[7] = le32(iv, 4);
    for (n, b) in d.chunks_mut(64).enumerate() {
        s[8] = n as u32;
        s[9] = (n as u64 >> 32) as u32;
        let mut x = s;
        for _ in 0..10 {
            for [a, b, c, d] in [[0, 4, 8, 12], [5, 9, 13, 1], [10, 14, 2, 6], [15, 3, 7, 11], [0, 1, 2, 3], [5, 6, 7, 4], [10, 11, 8, 9], [15, 12, 13, 14]] {
                x[b] ^= x[a].wrapping_add(x[d]).rotate_left(7);
                x[c] ^= x[b].wrapping_add(x[a]).rotate_left(9);
                x[d] ^= x[c].wrapping_add(x[b]).rotate_left(13);
                x[a] ^= x[d].wrapping_add(x[c]).rotate_left(18);
            }
        }
        for (i, b) in b.iter_mut().enumerate() {
            *b ^= x[i / 4].wrapping_add(s[i / 4]).to_le_bytes()[i % 4];
        }
    }
}
/// Keys of encrypted files, by name. Not in this program: a person who has
/// them puts them in a list (`keys/casc.txt`, or the community's `WoW.txt`).
type Secrets = HashMap<u64, [u8; 16]>;
fn secrets() -> Secrets {
    let mut m = HashMap::new();
    for d in keys::dirs("keys") {
        for f in ["casc.txt", "WoW.txt"] {
            let p = d.join(f);
            if p.metadata().is_ok_and(|x| x.len() < 16 << 20) {
                for l in std::fs::read_to_string(p).unwrap_or_default().lines() {
                    let mut w = l.split(|c: char| !c.is_ascii_hexdigit()).filter(|x| !x.is_empty());
                    if let (Some(n), Some(k)) = (w.next().filter(|n| n.len() == 16).and_then(|n| u64::from_str_radix(n, 16).ok()), w.next().filter(|k| k.len() == 32).and_then(hex)) {
                        m.insert(n, k);
                    }
                }
            }
        }
    }
    m
}
/// One frame, whose first byte says how it is packed.
fn frame(b: Vec<u8>, size: Option<u64>, nr: u32, keys: &Secrets, deep: u32, max: u64) -> Result<Vec<u8>> {
    let e = || dat("frame");
    let kind = *b.first().ok_or_else(e)?;
    let most = size.unwrap_or(max).min(max);
    match kind {
        b'N' => Ok(b[1..].to_vec()),
        b'Z' => {
            let mut o = vec![];
            // Checked by zlib's own sum, or by the caller through the size.
            Inflate::new(ByteIn::new(Box::new(Cursor::new(b.get(3..).ok_or_else(e)?.to_vec()))), false).take(most + 1).read_to_end(&mut o)?;
            Ok(o)
        }
        b'4' => {
            // Version, size of a block as a power of two, then the blocks.
            let h = b.get(1..11).ok_or_else(e)?;
            let (n, sh) = (be64(h, 1), h[9] as u32);
            if h[0] != 1 || !(5..=30).contains(&sh) || n > most {
                return Err(e());
            }
            let (mut o, mut p) = (vec![], 11usize);
            while (o.len() as u64) < n {
                let l = be32(b.get(p..p + 4).ok_or_else(e)?, 0) as usize;
                let c = b.get(p + 4..(p + 4).saturating_add(l)).ok_or_else(e)?;
                let want = (n - o.len() as u64).min(1 << sh) as usize;
                let x = lz4(c, want)?;
                if x.len() != want {
                    return Err(e());
                }
                o.extend(x);
                p += 4 + l;
            }
            Ok(o)
        }
        b'E' => {
            let kn = *b.get(1).ok_or_else(e)? as usize;
            let k = b.get(2..2 + kn).ok_or_else(e)?;
            let vn = *b.get(2 + kn).ok_or_else(e)? as usize;
            let v = b.get(3 + kn..3 + kn + vn).ok_or_else(e)?;
            let how = *b.get(3 + kn + vn).ok_or_else(e)?;
            if kn != 8 || !(vn == 4 || vn == 8) || deep > 4 {
                return Err(e());
            }
            if how != b'S' {
                return unsup("CASC encryption of an old kind");
            }
            let name = le64(k, 0);
            let Some(key) = keys.get(&name) else {
                return msg(format!("Encrypted with key {name:016X}, which is not in keys/casc.txt"));
            };
            let mut iv = [0u8; 8];
            iv[..vn].copy_from_slice(v);
            for (x, y) in iv.iter_mut().zip(nr.to_le_bytes()) {
                *x ^= y;
            }
            let mut d = b[4 + kn + vn..].to_vec();
            salsa20(key, &iv, &mut d);
            frame(d, size, nr, keys, deep + 1, max)
        }
        b'F' if deep < 4 => {
            let mut o = vec![];
            Blte::new(Arc::new(b[1..].to_vec()), Arc::new(HashMap::new()), max, deep + 1)?.take(most + 1).read_to_end(&mut o)?;
            Ok(o)
        }
        _ => Err(dat("frame of an unknown kind")),
    }
}
/// The files themselves: a header and frames, unpacked one at a time.
struct Blte {
    src: Source,
    keys: Arc<Secrets>,
    /// (packed size, size, checksum)
    frames: Vec<(u32, u32, Key)>,
    next: usize,
    at: u64,
    cur: Vec<u8>,
    pos: usize,
    max: u64,
    deep: u32,
}
impl Blte {
    fn new(src: Source, keys: Arc<Secrets>, max: u64, deep: u32) -> Result<Self> {
        let e = || dat("file header");
        let h = src.upto(0, 12)?;
        if h.len() < 8 || !h.starts_with(b"BLTE") {
            return Err(e());
        }
        let hs = be32(&h, 4) as u64;
        let mut frames = vec![];
        let mut at = 8;
        if hs != 0 {
            let n = (be32(h.get(8..12).ok_or_else(e)?, 0) & 0xffffff) as u64;
            let each = match h[8] {
                0x0f => 24u64,
                0x10 => 40,
                _ => return Err(e()),
            };
            if n == 0 || hs != 12 + n * each {
                return Err(e());
            }
            frames = src.get(12, (n * each) as usize)?.chunks(each as usize).map(|f| (be32(f, 0), be32(f, 4), f[8..24].try_into().unwrap())).collect();
            at = hs;
        }
        Ok(Blte { src, keys, frames, next: 0, at, cur: vec![], pos: 0, max, deep })
    }
    fn size(&self) -> u64 {
        self.frames.iter().map(|f| f.1 as u64).sum()
    }
    fn load(&mut self) -> Result<bool> {
        let (n, size, sum) = match self.frames.get(self.next) {
            Some(f) => (f.0 as u64, Some(f.1 as u64), Some(f.2)),
            None if self.frames.is_empty() && self.next == 0 => (self.src.len() - self.at, None, None),
            None => return Ok(false),
        };
        // No game has frames near this; it bounds the memory.
        if n > 1 << 30 || size.is_some_and(|s| s > 1 << 30) || n > self.src.len().saturating_sub(self.at) {
            return Err(dat("frame"));
        }
        let b = self.src.get(self.at, n as usize)?;
        if sum.is_some_and(|s| !cfg!(r7z_fuzz) && s != [0; 16] && Md5::digest(&b)[..] != s) {
            return Err(Error::Crc);
        }
        self.cur = super::calm(|| frame(b, size, self.next as u32, &self.keys, self.deep, self.max.min(1 << 30)))?;
        if size.is_some_and(|s| s != self.cur.len() as u64) {
            return Err(dat("frame size"));
        }
        self.pos = 0;
        self.at += n;
        self.next += 1;
        Ok(true)
    }
}
impl Read for Blte {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.cur.len() {
            if !self.load()? {
                return Ok(0);
            }
        }
        let n = b.len().min(self.cur.len() - self.pos);
        b[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

// ---------------------------------------------------------------- storage

/// Where something is: number of the data file, offset, packed size.
type Place = (u32, u64, u32);
struct Store {
    /// Folder of the `data.000` files.
    data: PathBuf,
    /// Diablo II on Steam names and numbers them differently, and has no
    /// index: places are part of the keys.
    fixed: bool,
    index: HashMap<EKey, Place>,
    keys: Arc<Secrets>,
    open: Mutex<HashMap<u32, Source>>,
}
impl Store {
    fn piece(&self, p: Place) -> Result<Source> {
        let s = {
            let mut m = self.open.lock().unwrap_or_else(|e| e.into_inner());
            match m.get(&p.0) {
                Some(s) => s.clone(),
                None => {
                    let n = if self.fixed { format!("{:02}-{:08x}.data", p.0 >> 8, p.0 & 255) } else { format!("data.{:03}", p.0) };
                    let s = FileSource::open(&self.data.join(&n)).map_err(|_| Error::Msg(format!("{n} is missing")))?;
                    m.insert(p.0, s.clone());
                    s
                }
            }
        };
        // A header of 30 bytes that some games leave empty comes first.
        let skip = if s.get(p.1, 4).is_ok_and(|b| b == b"BLTE") { 0 } else { 30 };
        if p.2 < skip + 8 || p.1.saturating_add(p.2 as u64) > s.len() {
            return Err(dat("file goes over the end of its data file"));
        }
        Ok(section(&s, p.1 + skip as u64, (p.2 - skip) as u64))
    }
    fn blte(&self, p: Place, max: u64) -> Result<Blte> {
        Blte::new(self.piece(p)?, self.keys.clone(), max, 0)
    }
    fn whole(&self, p: Place, max: u64) -> Result<Vec<u8>> {
        let mut v = vec![];
        self.blte(p, max)?.take(max + 1).read_to_end(&mut v)?;
        if v.len() as u64 > max {
            return Err(dat("table too large"));
        }
        Ok(v)
    }
}
/// Reads one index file.
fn index(b: &[u8], m: &mut HashMap<EKey, Place>) -> Result<()> {
    let e = || dat("index");
    if b.len() < 0x20 {
        return Err(e());
    }
    let (at, n) = if le16(b, 0) == 5 && b.len() >= 0x24 {
        // The first kind: no size, entries up to the end.
        (0x24, b.len() - 0x24)
    } else {
        if le16(b, 8) != 7 || b[12] != 4 || b[13] != 5 || b[14] != 9 {
            return Err(e());
        }
        let at = (8 + le32(b, 0) as usize).min(b.len()).next_multiple_of(16);
        let n = le32(b.get(at..at + 8).ok_or_else(e)?, 0) as usize;
        (at + 8, n)
    };
    for x in b.get(at..).ok_or_else(e)?.chunks_exact(18).take(n / 18) {
        let w = (x[9] as u64) << 32 | be32(x, 10) as u64;
        if x[..9] != [0; 9] {
            m.insert(ekey(x), ((w >> 30) as u32, w & 0x3fff_ffff, le32(x, 14)));
        }
    }
    Ok(())
}
fn read_file(p: &Path, max: u64) -> Result<Vec<u8>> {
    let s = FileSource::open(p)?;
    if s.len() > max {
        return Err(dat("file too large"));
    }
    Ok(s.get(0, s.len() as usize)?)
}
/// The value of a line `name = value` of a configuration.
fn conf<'a>(t: &'a str, k: &str) -> Option<&'a str> {
    t.lines().find_map(|l| l.split_once('=').filter(|x| x.0.trim() == k).map(|x| x.1.trim()))
}
pub fn is_casc(h: &[u8]) -> bool {
    let l = &h[..h.len().min(4096)];
    let l = l.split(|b| *b == b'\n').next().unwrap_or(b"");
    let has = |w: &[u8]| l.windows(w.len()).any(|x| x == w);
    has(b"!STRING:0|") && has(b"Build Key!HEX:16") || h.starts_with(b"# Build Configuration") && h.windows(9).take(8192).any(|w| w == b"vfs-root ") || h.len() > 40 && le32(h, 0) == 16 && le16(h, 8) == 7 && h[12..15] == [4, 5, 9]
}
/// The storage a file belongs to: the text that tells its version, and the
/// folder with its data.
fn find(from: &Path) -> Option<(PathBuf, PathBuf)> {
    for d in std::path::absolute(from).ok()?.ancestors().take(6) {
        let i = d.join(".build.info");
        if i.is_file() {
            // Overwatch's is deeper than the others'.
            for s in ["data/casc", "Data", "data", "SC2Data", "HeroesData", "BNTData"] {
                let x = d.join(s);
                if x.join("config").is_dir() && x.join("data").is_dir() {
                    return Some((i, x));
                }
            }
        }
        for c in [d.join(".build.config"), d.join("data/.build.config"), d.join("Data/.build.config")] {
            if c.is_file() {
                let x = c.parent()?.to_path_buf();
                return Some((c, x));
            }
        }
    }
    None
}
fn build_key(t: &str) -> Option<String> {
    let mut l = t.lines();
    let head: Vec<&str> = l.next()?.split('|').map(|c| c.split('!').next().unwrap_or("")).collect();
    let col = |n: &str| head.iter().position(|h| *h == n);
    let (k, a) = (col("Build Key")?, col("Active"));
    let rows: Vec<Vec<&str>> = l.map(|l| l.trim().split('|').collect()).filter(|r: &Vec<&str>| r.len() > k).collect();
    // Several games or languages may be listed; one is in use.
    let r = rows.iter().find(|r| a.is_some_and(|a| r.get(a) == Some(&"1"))).or(rows.first())?;
    hex::<16>(r[k]).map(|_| r[k][..32].to_lowercase())
}

// --------------------------------------------------------- lists of files

struct Item {
    /// Pieces, each with its place and size.
    parts: Vec<(Place, u64)>,
}
struct Casc {
    st: Arc<Store>,
    list: Vec<Entry>,
    items: Vec<Item>,
    seen: HashSet<u64>,
    props: Vec<(String, String)>,
    warn: Vec<String>,
    absent: usize,
}
impl Casc {
    fn add(&mut self, name: &str, parts: Vec<(Place, u64)>) {
        let name = name.replace(['\\', ':'], "/");
        let name = name.split('/').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("/");
        let mut n = name.clone();
        let mut k = 2;
        while !self.seen.insert(xxhash_rust::xxh3::xxh3_64(n.to_lowercase().as_bytes())) {
            n = match name.rsplit_once('.').filter(|x| !x.1.contains('/')) {
                Some((a, b)) => format!("{a}~{k}.{b}"),
                None => format!("{name}~{k}"),
            };
            k += 1;
            if k > 1000 {
                return;
            }
        }
        let mut e = Entry::file(n, parts.iter().map(|p| p.1).sum());
        e.packed = Some(parts.iter().map(|p| p.0 .2 as u64).sum());
        e.method = "BLTE".into();
        self.list.push(e);
        self.items.push(Item { parts });
    }
}
impl Archive for Casc {
    fn kind(&self) -> &'static str {
        "CASC"
    }
    fn entries(&self) -> &[Entry] {
        &self.list
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (st, p) = (self.st.clone(), self.items[i].parts.clone());
        let mut left = p.into_iter();
        let mut cur: Option<Rd> = None;
        let next = move |b: &mut [u8]| -> io::Result<usize> {
            loop {
                if let Some(r) = &mut cur {
                    let n = r.read(b)?;
                    if n > 0 {
                        return Ok(n);
                    }
                }
                let Some((p, size)) = left.next() else { return Ok(0) };
                cur = Some(Box::new(Exact { r: Box::new(st.blte(p, size)?), left: size }));
            }
        };
        Ok(Box::new(Fun(next)))
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
struct Fun<F>(F);
impl<F: FnMut(&mut [u8]) -> io::Result<usize>> Read for Fun<F> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() { Ok(0) } else { (self.0)(b) }
    }
}
/// Content keys of files that are here.
type Have = HashMap<Key, (Place, u64)>;
fn encoding(b: &[u8], ix: &HashMap<EKey, Place>) -> Result<Have> {
    let e = || dat("encoding table");
    if b.len() < 22 || !b.starts_with(b"EN") || b[2] != 1 || b[3] != 16 || b[4] != 16 {
        return Err(e());
    }
    let (kb, n, spec) = (be16(b, 5) as usize * 1024, be32(b, 9) as usize, be32(b, 18) as usize);
    let at = n.checked_mul(32).and_then(|x| x.checked_add(22 + spec)).ok_or_else(e)?;
    let pages = b.get(at..n.checked_mul(kb).and_then(|x| x.checked_add(at)).ok_or_else(e)?).ok_or_else(e)?;
    let mut m = HashMap::with_capacity(ix.len());
    for p in pages.chunks(kb.max(1)) {
        let mut o = 0;
        while o + 38 <= p.len() && p[o] != 0 {
            let c = p[o] as usize;
            let size = (p[o + 1] as u64) << 32 | be32(p, o + 2) as u64;
            let k: Key = p[o + 6..o + 22].try_into().unwrap();
            let l = p.get(o + 22..o + 22 + 16 * c).ok_or_else(e)?;
            if let Some(q) = l.chunks(16).find_map(|k| ix.get(&ekey(k))) {
                m.insert(k, (*q, size));
            }
            o += 22 + 16 * c;
        }
    }
    Ok(m)
}

/// A tree of names, as most games have it now.
struct Tvfs<'a> {
    b: &'a [u8],
    path: &'a [u8],
    vfs: &'a [u8],
    cft: &'a [u8],
    key: usize,
}
impl<'a> Tvfs<'a> {
    fn new(b: &'a [u8]) -> Result<Self> {
        let e = || dat("TVFS header");
        if b.len() < 38 || !b.starts_with(b"TVFS") || b[4] != 1 || b[5] < 38 || !(b[6] == 9 || b[6] == 16) {
            return Err(e());
        }
        let t = |o: usize| {
            let at = be32(b, o) as usize;
            b.get(at..at.checked_add(be32(b, o + 4) as usize)?)
        };
        Ok(Tvfs { b, path: t(12).ok_or_else(e)?, vfs: t(20).ok_or_else(e)?, cft: t(28).ok_or_else(e)?, key: b[6] as usize })
    }
    /// Pieces of a file: key, size packed, size.
    fn spans(&self, at: u32) -> Result<Vec<(&'a [u8], u32, u32)>> {
        let e = || dat("TVFS table");
        let n = *self.vfs.get(at as usize).ok_or_else(e)? as usize;
        if !(1..=224).contains(&n) {
            // Deleted, or something else than a file.
            return Ok(vec![]);
        }
        let w = match self.cft.len() {
            0..=0xff => 1,
            0x100..=0xffff => 2,
            0x10000..=0xffffff => 3,
            _ => 4,
        };
        let s = self.vfs.get(at as usize + 1..at as usize + 1 + n * (8 + w)).ok_or_else(e)?;
        s.chunks(8 + w)
            .map(|x| {
                let c = x[8..].iter().fold(0usize, |a, b| a << 8 | *b as usize);
                let t = self.cft.get(c..c + self.key + 4).ok_or_else(e)?;
                Ok((&t[..self.key], be32(t, self.key), be32(x, 4)))
            })
            .collect()
    }
    fn walk(&self, mut p: usize, end: usize, name: &mut Vec<u8>, deep: u32, f: &mut dyn FnMut(&[u8], u32) -> Result<()>) -> Result<()> {
        let e = || dat("TVFS names");
        let b = self.path.get(..end).ok_or_else(e)?;
        if deep > 200 {
            return Err(e());
        }
        // Names of files begin anew here after each one; pieces without a
        // value stay for the next.
        let base = name.len();
        while p < end {
            if b[p] == 0 {
                if !name.is_empty() {
                    name.push(b'/');
                }
                p += 1;
            }
            if p < end && b[p] != 0xff {
                let n = b[p] as usize;
                name.extend(b.get(p + 1..p + 1 + n).ok_or_else(e)?);
                p += 1 + n;
            }
            let mut slash = false;
            if p < end && b[p] == 0 {
                slash = true;
                p += 1;
            }
            let mut val = None;
            if p < end {
                if b[p] == 0xff {
                    val = Some(be32(b.get(p + 1..p + 5).ok_or_else(e)?, 0));
                    p += 5;
                } else {
                    slash = true;
                }
            }
            if slash {
                name.push(b'/');
            }
            if name.len() > 4096 {
                return Err(e());
            }
            if let Some(v) = val {
                if v >> 31 != 0 {
                    let to = (p + (v & 0x7fff_ffff) as usize).checked_sub(4).filter(|t| *t >= p && *t <= end).ok_or_else(e)?;
                    self.walk(p, to, name, deep + 1, f)?;
                    p = to;
                } else {
                    f(name, v)?;
                }
                name.truncate(base);
            }
        }
        Ok(())
    }
    fn all(&self, name: &mut Vec<u8>, f: &mut dyn FnMut(&[u8], u32) -> Result<()>) -> Result<()> {
        let (mut p, mut end) = (0, self.path.len());
        if self.path.len() > 5 && self.path[0] == 0xff {
            let v = be32(self.path, 1);
            end = 1 + (v & 0x7fff_ffff) as usize;
            p = 5;
            if v >> 31 == 0 || end < 5 || end > self.path.len() {
                return Err(dat("TVFS names"));
            }
        }
        self.walk(p, end, name, 0, f)
    }
}
/// World of Warcraft's names in such a tree are only numbers.
fn wow_name(n: &[u8]) -> bool {
    matches!(n.len(), 52 | 53 | 57) && matches!(n.iter().position(|c| *c == b':'), Some(12 | 16)) && n.iter().all(|c| c.is_ascii_hexdigit() || *c == b':')
}
/// Errors as "not this kind of list" when it is World of Warcraft's.
fn tvfs(a: &mut Casc, b: &[u8], subs: &HashSet<EKey>, base: &mut Vec<u8>, deep: u32, left: &mut u64) -> Result<bool> {
    let t = Tvfs::new(b)?;
    let mut wow = false;
    let mut inner = vec![];
    let r = t.all(base, &mut |n, at| {
        *left = left.checked_sub(1).ok_or_else(|| dat("TVFS with too many files"))?;
        if wow_name(n) {
            wow = true;
            return Err(dat("numbers"));
        }
        let s = t.spans(at)?;
        if s.is_empty() {
            return Ok(());
        }
        if s.len() == 1 && deep < 4 && subs.contains(&ekey(s[0].0)) {
            inner.push((n.to_vec(), s[0].0.to_vec(), s[0].1, s[0].2));
            return Ok(());
        }
        let mut v = Vec::with_capacity(s.len());
        for (k, packed, size) in s {
            match a.place(k, packed) {
                Some(p) => v.push((p, size as u64)),
                None => {
                    a.absent += 1;
                    return Ok(());
                }
            }
        }
        a.add(&text(n), v);
        Ok(())
    });
    if wow {
        return Ok(true);
    }
    r?;
    for (n, k, packed, size) in inner {
        let Some(p) = a.place(&k, packed) else {
            a.absent += 1;
            continue;
        };
        let st = a.st.clone();
        let b = st.table(p, size)?;
        if b.starts_with(b"TVFS") {
            let mut n = n;
            n.push(b':');
            if tvfs(a, &b, subs, &mut n, deep + 1, left)? {
                return Ok(true);
            }
        } else {
            a.add(&text(&n), vec![(p, size as u64)]);
        }
    }
    Ok(false)
}
const TABLE: u64 = 1 << 30;
impl Store {
    /// A table; in Diablo II on Steam they may be plain zlib.
    fn table(&self, p: Place, size: u32) -> Result<Vec<u8>> {
        if self.fixed {
            let s = FileSource::open(&self.data.join(format!("{:02}-{:08x}.data", p.0 >> 8, p.0 & 255)))?;
            let h = s.upto(p.1, 2)?;
            if h.first() == Some(&0x78) {
                let mut v = vec![];
                Inflate::new(ByteIn::new(Box::new(s.reader(p.1 + 2, s.len().saturating_sub(p.1 + 2)))), false).take((size as u64).min(TABLE)).read_to_end(&mut v)?;
                return Ok(v);
            }
        }
        self.whole(p, TABLE)
    }
}
impl Casc {
    fn place(&self, k: &[u8], packed: u32) -> Option<Place> {
        if !self.st.fixed {
            return self.st.index.get(&ekey(k)).copied();
        }
        fixed(k, packed)
    }
}
/// Diablo II on Steam: the last seven bytes of a key are the place.
fn fixed(k: &[u8], size: u32) -> Option<Place> {
    let v = k.get(9..16)?.iter().fold(0u64, |a, b| a << 8 | *b as u64);
    Some(((v >> 40) as u32, v & 0xff_ffff_ffff, size))
}

const LOCALES: [(u32, &str); 15] = [(0x2, "enUS"), (0x4, "koKR"), (0x10, "frFR"), (0x20, "deDE"), (0x40, "zhCN"), (0x80, "esES"), (0x100, "zhTW"), (0x200, "enGB"), (0x400, "enCN"), (0x800, "enTW"), (0x1000, "esMX"), (0x2000, "ruRU"), (0x4000, "ptBR"), (0x8000, "itIT"), (0x10000, "ptPT")];
/// World of Warcraft: files have numbers; names come from a list.
fn wow(a: &mut Casc, b: &[u8], have: &Have) -> Result<()> {
    let e = || dat("list of files");
    let new = b.starts_with(b"TSFM");
    let (mut p, mut ver) = (0usize, 0);
    if new {
        let (h, v) = (le32(b.get(..20).ok_or_else(e)?, 4), le32(b, 8));
        if h <= 0x40 && (1..=2).contains(&v) {
            (p, ver) = (h.max(4) as usize, v);
        } else {
            p = 12;
        }
    }
    // (number, language, key), and for older versions a hash of the name.
    let mut v: Vec<(u32, u32, Key)> = vec![];
    let mut hashes: HashMap<u64, Vec<u32>> = HashMap::new();
    while p + 12 <= b.len() {
        let n = le32(b, p) as usize;
        let (flags, loc) = if ver == 2 {
            let h = b.get(p + 4..p + 17).ok_or_else(e)?;
            p += 17;
            (le32(h, 4) | le32(h, 8) | (h[12] as u32) << 17, le32(h, 0))
        } else {
            p += 12;
            (le32(b, p - 8), le32(b, p - 4))
        };
        let ids = b.get(p..p.saturating_add(n.saturating_mul(4))).ok_or_else(e)?;
        p += n * 4;
        let each = if new { 16 } else { 24 };
        let ks = b.get(p..p.saturating_add(n.saturating_mul(each))).ok_or_else(e)?;
        p += n * each;
        let named = !new || flags & 0x1000_0000 == 0;
        let hs = match (new, named) {
            (true, true) => {
                let h = b.get(p..p.saturating_add(n.saturating_mul(8))).ok_or_else(e)?;
                p += n * 8;
                h
            }
            _ => &[],
        };
        let mut id = u32::MAX;
        for i in 0..n {
            id = id.wrapping_add(le32(ids, i * 4)).wrapping_add(1);
            let k: Key = ks[i * each..i * each + 16].try_into().unwrap();
            if !have.contains_key(&k) {
                a.absent += 1;
                continue;
            }
            v.push((id, loc, k));
            if named {
                let h = if new { le64(hs, i * 8) } else { le64(ks, i * each + 16) };
                hashes.entry(h).or_default().push(id);
            }
        }
    }
    let mut names: HashMap<u32, String> = v.iter().map(|x| (x.0, String::new())).collect();
    find_names(&["wow.txt", "community-listfile.csv", "listfile.csv"], None, |l| {
        if let Some((id, n)) = l.split_once(';') {
            if let Some(x) = id.parse().ok().and_then(|i: u32| names.get_mut(&i)) {
                *x = n.into();
            }
        } else if let Some(ids) = hashes.get(&jenkins(l)) {
            for i in ids {
                if let Some(x) = names.get_mut(i) {
                    *x = l.into();
                }
            }
        }
    });
    // The same number with other contents is another language, or version.
    v.sort_by_key(|x| (x.0, x.1 & 0x202 == 0));
    v.dedup_by_key(|x| (x.0, x.2));
    let mut last = None;
    for (id, loc, k) in v {
        let n = match &names[&id] {
            n if n.is_empty() => format!("unnamed/{:03}/{id}", id / 10000),
            n => n.clone(),
        };
        let l = LOCALES.iter().find(|l| loc & l.0 != 0).map_or("other", |l| l.1);
        let n = if last == Some(id) { format!("{l}/{n}") } else { n };
        last = Some(id);
        a.add(&n, vec![have[&k]]);
    }
    if names.values().any(|n| n.is_empty()) {
        a.warn.push("Files without a name are listed by number. Names come from the community's list: save it as community-listfile.csv in r7z's names folder".into());
    }
    Ok(())
}
/// Bob Jenkins' hash of a name, as World of Warcraft had it.
fn jenkins(n: &str) -> u64 {
    let s: Vec<u8> = n.bytes().map(|c| if c == b'/' { b'\\' } else { c.to_ascii_uppercase() }).collect();
    let i = 0xdeadbeefu32.wrapping_add(s.len() as u32);
    let (mut a, mut b, mut c) = (i, i, i);
    let mut k = s.chunks(12).peekable();
    while let Some(x) = k.next() {
        let mut w = [0; 12];
        w[..x.len()].copy_from_slice(x);
        a = a.wrapping_add(le32(&w, 0));
        b = b.wrapping_add(le32(&w, 4));
        c = c.wrapping_add(le32(&w, 8));
        if k.peek().is_some() {
            for (r, t) in [(4, 0), (6, 1), (8, 2), (16, 0), (19, 1), (4, 2)] {
                match t {
                    0 => (a, c) = (a.wrapping_sub(c) ^ c.rotate_left(r), c.wrapping_add(b)),
                    1 => (b, a) = (b.wrapping_sub(a) ^ a.rotate_left(r), a.wrapping_add(c)),
                    _ => (c, b) = (c.wrapping_sub(b) ^ b.rotate_left(r), b.wrapping_add(a)),
                }
            }
        } else {
            c = (c ^ b).wrapping_sub(b.rotate_left(14));
            a = (a ^ c).wrapping_sub(c.rotate_left(11));
            b = (b ^ a).wrapping_sub(a.rotate_left(25));
            c = (c ^ b).wrapping_sub(b.rotate_left(16));
            a = (a ^ c).wrapping_sub(c.rotate_left(4));
            b = (b ^ a).wrapping_sub(a.rotate_left(14));
            c = (c ^ b).wrapping_sub(b.rotate_left(24));
        }
    }
    (c as u64) << 32 | b as u64
}

/// Folders of Diablo III by number, with the ending of their files.
const D3: [&str; 67] = [
    "", "Actor.acr", "Adventure.adv", "", "", "AmbientSound.ams", "Anim.ani", "Anim2D.an2", "AnimSet.ans", "Appearance.app", "", "Cloth.clt", "Conversation.cnv", "", "EffectGroup.efg", "Encounter.enc", "", "Explosion.xpl", "", "Font.fnt", "GameBalance.gam", "Globals.glo", "LevelArea.lvl", "Light.lit",
    "MarkerSet.mrk", "Monster.mon", "Observer.obs", "Particle.prt", "Physics.phy", "Power.pow", "", "Quest.qst", "Rope.rop", "Scene.scn", "SceneGroup.scg", "", "ShaderMap.shm", "Shaders.shd", "Shakes.shk", "SkillKit.skl", "Sound.snd", "SoundBank.sbk", "StringList.stl", "Surface.srf", "Textures.tex", "Trail.trl",
    "UI.ui", "Weather.wth", "Worlds.wrl", "Recipe.rcp", "", "Condition.cnd", "", "", "", "", "Act.act", "Material.mat", "QuestRange.qsr", "Lore.lor", "Reverb.rev", "PhysMesh.phm", "Music.mus", "Tutorial.tut", "BossEncounter.bos", "", "Accolade.aco",
];
fn diablo3(a: &mut Casc, b: &[u8], have: &Have) -> Result<()> {
    let e = || dat("list of files");
    // (key, name) up to the end.
    let named = |b: &[u8], mut p: usize| -> Result<Vec<(Key, String)>> {
        let n = le32(b.get(p..p + 4).ok_or_else(e)?, 0) as usize;
        p += 4;
        let mut v = vec![];
        for _ in 0..n {
            let k = b.get(p..p + 16).ok_or_else(e)?;
            let s = cstr(&b[p + 16..]);
            p += 17 + s.len();
            v.push((k.try_into().unwrap(), text(s)));
        }
        Ok(v)
    };
    let mut dirs = vec![];
    let mut toc = vec![];
    for (k, n) in named(b, 4)? {
        let Some(&(p, _)) = have.get(&k) else {
            a.absent += 1;
            continue;
        };
        let d = a.st.whole(p, TABLE)?;
        if d.len() < 8 || le32(&d, 0) != 0xeaf1_fe87 {
            a.add(&n, vec![have[&k]]);
            continue;
        }
        let n1 = le32(&d, 4) as usize;
        let at = n1.checked_mul(20).and_then(|x| x.checked_add(8)).filter(|x| x + 4 <= d.len()).ok_or_else(e)?;
        let n2 = le32(&d, at) as usize;
        let to = n2.checked_mul(24).and_then(|x| x.checked_add(at + 4)).filter(|x| x + 4 <= d.len()).ok_or_else(e)?;
        for (k, f) in named(&d, to)? {
            let Some(x) = have.get(&k) else {
                a.absent += 1;
                continue;
            };
            if f.eq_ignore_ascii_case("CoreTOC.dat") && toc.is_empty() {
                toc = a.st.whole(x.0, TABLE)?;
            }
            a.add(&format!("{n}/{f}"), vec![*x]);
        }
        dirs.push((n, d, at, to));
    }
    // Names of the numbered files.
    let mut names: HashMap<u32, (u32, String)> = HashMap::new();
    if toc.len() >= 844 {
        for i in 0..70 {
            let (n, at) = (le32(&toc, i * 4) as usize, le32(&toc, 280 + i * 4) as usize + 844);
            let Some(t) = n.checked_mul(12).and_then(|l| toc.get(at..at.checked_add(l)?)) else { continue };
            for x in t.chunks(12) {
                let s = cstr(toc.get((at + n * 12).saturating_add(le32(x, 8) as usize)..).unwrap_or(b""));
                names.insert(le32(x, 4), (le32(x, 0), text(s)));
            }
        }
    }
    for (n, d, at, to) in dirs {
        let mut one = |k: &[u8], id: u32, sub: Option<u32>| {
            let k: Key = k.try_into().unwrap();
            let Some(x) = have.get(&k) else {
                a.absent += 1;
                return;
            };
            let (kind, name) = names.get(&id).cloned().unwrap_or((0, id.to_string()));
            let (dir, ext) = D3.get(kind as usize).and_then(|s| s.split_once('.')).map_or((format!("Asset{kind:02}"), format!("a{kind:02}")), |x| (x.0.into(), x.1.into()));
            let name = sub.map_or(name.clone(), |s| format!("{name}/{s:04}"));
            a.add(&format!("{n}/{dir}/{name}.{ext}"), vec![*x]);
        };
        for x in d[8..at].chunks(20) {
            one(&x[..16], le32(x, 16), None);
        }
        for x in d[at + 4..to].chunks(24) {
            one(&x[..16], le32(x, 16), Some(le32(x, 20)));
        }
    }
    Ok(())
}
/// Lists as text, a line for each file: StarCraft has name and key, others
/// begin with the names of their columns.
fn lines(a: &mut Casc, b: &[u8], have: &Have) -> bool {
    let t = String::from_utf8_lossy(b);
    let mut l = t.lines().peekable();
    let (mut n, mut k) = (0, 1);
    if let Some(h) = l.peek().and_then(|h| h.strip_prefix('#')) {
        let c: Vec<String> = h.split('|').map(|c| c.split('!').next().unwrap_or("").trim().to_ascii_uppercase()).collect();
        let at = |w: &[&str]| c.iter().position(|c| w.contains(&&**c));
        let (Some(x), Some(y)) = (at(&["FILENAME", "PATH", "NAME"]), at(&["MD5", "CKEY", "CHUNK_ID"])) else { return false };
        (n, k) = (x, y);
        l.next();
    }
    let good = |s: &str| s.len() == 32 && hex::<16>(s).is_some();
    if !l.peek().is_some_and(|x| x.split('|').nth(k).is_some_and(|x| good(x.trim()))) {
        return false;
    }
    for l in l {
        let c: Vec<&str> = l.split('|').map(|x| x.trim()).collect();
        let (Some(name), Some(key)) = (c.get(n), c.get(k).filter(|x| good(x)).and_then(|x| hex::<16>(x))) else { continue };
        match have.get(&key) {
            Some(x) => a.add(name, vec![*x]),
            None => a.absent += 1,
        }
    }
    true
}

pub fn open_casc(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_casc(&src.upto(0, 72 << 10)?) {
        return Err(Error::NotArchive);
    }
    let Some((info, data)) = o.dir.as_ref().and_then(|d| find(d)) else {
        return msg("This is part of a game that keeps its files in many places (CASC). Open the .build.info file in the game's own folder");
    };
    let fixed_kind = info.file_name().is_some_and(|n| n == ".build.config");
    let t = String::from_utf8_lossy(&read_file(&info, 16 << 20)?).into_owned();
    let cfg = if fixed_kind {
        t
    } else {
        let k = build_key(&t).ok_or_else(|| dat("build information"))?;
        String::from_utf8_lossy(&read_file(&data.join("config").join(&k[..2]).join(&k[2..4]).join(&k), 16 << 20)?).into_owned()
    };
    let mut ix = HashMap::new();
    let at = if fixed_kind { data.clone() } else { data.join("data") };
    let mut warn = vec![];
    if !fixed_kind {
        // The newest of each of the sixteen parts.
        let mut best: HashMap<u8, (u32, PathBuf)> = HashMap::new();
        for f in std::fs::read_dir(&at)?.flatten() {
            let n = f.file_name().to_string_lossy().to_lowercase();
            let k = match n.strip_suffix(".idx") {
                Some(x) if x.len() == 10 => u8::from_str_radix(&x[..2], 16).ok().zip(u32::from_str_radix(&x[2..], 16).ok()),
                _ => n.strip_prefix("data.i").filter(|x| x.len() == 2).and_then(|x| u8::from_str_radix(&x[..1], 16).ok().zip(u32::from_str_radix(&x[1..], 16).ok())),
            };
            if let Some((b, v)) = k {
                if best.get(&b).is_none_or(|x| x.0 < v) {
                    best.insert(b, (v, f.path()));
                }
            }
        }
        for (_, p) in best.into_values() {
            if let Err(e) = read_file(&p, TABLE).and_then(|b| index(&b, &mut ix)) {
                warn.push(format!("{}: {e}", p.file_name().unwrap_or_default().to_string_lossy()));
            }
        }
        if ix.is_empty() {
            return Err(dat("without an index"));
        }
    }
    let st = Arc::new(Store { data: at, fixed: fixed_kind, index: ix, keys: Arc::new(secrets()), open: Default::default() });
    let two = |k: &str| {
        let mut w = conf(&cfg, k)?.split_whitespace();
        Some((hex::<16>(w.next()?)?, w.next().and_then(hex::<16>)))
    };
    let mut a = Casc { st: st.clone(), list: vec![], items: vec![], seen: HashSet::new(), props: vec![], warn, absent: 0 };
    for (k, n) in [("build-name", "Build"), ("build-product", "Game"), ("build-uid", "Product")] {
        if let Some(v) = conf(&cfg, k) {
            a.props.push((n.into(), v.into()));
        }
    }
    let have = if fixed_kind {
        Have::new()
    } else {
        let k = two("encoding").and_then(|k| k.1).ok_or_else(|| dat("without an encoding table"))?;
        encoding(&st.whole(*st.index.get(&ekey(&k)).ok_or_else(|| dat("without its encoding table; let the game's launcher repair it"))?, TABLE)?, &st.index)?
    };
    // Tables of names within others.
    let mut subs = HashSet::new();
    for l in cfg.lines() {
        if let Some((k, v)) = l.split_once('=') {
            if let Some(n) = k.trim().strip_prefix("vfs-") {
                if n.bytes().all(|c| c.is_ascii_digit()) {
                    if let Some(k) = v.split_whitespace().nth(1).and_then(hex::<16>) {
                        subs.insert(ekey(&k));
                    }
                }
            }
        }
    }
    let size = |n: usize| conf(&cfg, "vfs-root-size").and_then(|v| v.split_whitespace().nth(n)?.parse::<u32>().ok()).unwrap_or(1 << 30);
    let top = two("vfs-root").and_then(|(c, k)| if fixed_kind { fixed(&k?, size(1)) } else { k.and_then(|k| st.index.get(&ekey(&k)).copied()).or(have.get(&c).map(|h| h.0)) });
    let mut done = false;
    if let Some(p) = top {
        let b = st.table(p, size(0))?;
        done = !tvfs(&mut a, &b, &subs, &mut vec![], 0, &mut 30_000_000)?;
    }
    if !done {
        (a.list, a.items, a.seen, a.absent) = Default::default();
        let root = two("root").and_then(|k| have.get(&k.0).copied());
        let b = match root {
            Some(p) => st.whole(p.0, TABLE)?,
            None => vec![],
        };
        done = match b.get(..4).map(|m| le32(m, 0)) {
            _ if b.starts_with(b"TVFS") => !tvfs(&mut a, &b, &subs, &mut vec![], 0, &mut 30_000_000)?,
            Some(0x8007_d0c4) => diablo3(&mut a, &b, &have).map(|_| true)?,
            Some(_) if b.starts_with(b"TSFM") => wow(&mut a, &b, &have).map(|_| true)?,
            Some(_) if b.starts_with(b"MNDX") => false,
            Some(_) => lines(&mut a, &b, &have) || wow(&mut a, &b, &have).is_ok(),
            None => false,
        };
    }
    if !done {
        // All that is here, by key.
        (a.list, a.items, a.seen, a.absent) = Default::default();
        let mut v: Vec<_> = have.iter().collect();
        v.sort();
        for (k, x) in v {
            let h: String = k.iter().map(|b| format!("{b:02x}")).collect();
            a.add(&format!("{}/{h}", &h[..2]), vec![*x]);
        }
        a.warn.push("The list of names of this game is of a kind r7z does not know; its files are listed by key".into());
    }
    if a.absent > 0 {
        a.props.push(("Not on this disk".into(), format!("{} files", a.absent)));
    }
    a.seen = HashSet::new();
    Ok(Box::new(a))
}
