//! Unreal Engine: .pak files (all versions) and IoStore containers
//! (.utoc with .ucas). Layouts follow repak and retoc (Truman Kilen and
//! others, MIT/Apache-2.0).
use super::games::Files;
use super::keys::{self, Aes, Ecb};
use super::rpf::oodle;
use crate::arc::*;
use crate::arc_basics;
use crate::codec::{deflate::Inflate, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use sha1::{Digest, Sha1};
use std::io::{self, Read};
use std::sync::{Arc, OnceLock};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// Reads the fields of a table one after the other.
struct Cur<'a>(&'a [u8]);
impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(|| dat("the index ends early"))?;
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(le32(self.take(4)?, 0))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(le64(self.take(8)?, 0))
    }
    /// A length, then text; negative lengths count UTF-16 units.
    fn str(&mut self) -> Result<String> {
        let n = self.u32()? as i32;
        if n.unsigned_abs() > 1 << 16 {
            return Err(dat("the index has a bad name"));
        }
        if n < 0 {
            let s = utf16le(self.take(n.unsigned_abs() as usize * 2)?);
            return Ok(s.split('\0').next().unwrap_or("").into());
        }
        Ok(String::from_utf8_lossy(cstr(self.take(n as usize)?)).into_owned())
    }
    /// How many records can follow at most.
    fn count(&mut self, each: usize) -> Result<usize> {
        let n = self.u32()? as usize;
        if n > self.0.len() / each { Err(dat("the index ends early")) } else { Ok(n) }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Comp {
    Zlib,
    Gzip,
    Zstd,
    Lz4,
    Oodle,
    Other,
}
impl Comp {
    fn of(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "zlib" => Comp::Zlib,
            "gzip" => Comp::Gzip,
            "zstd" => Comp::Zstd,
            "lz4" => Comp::Lz4,
            "oodle" => Comp::Oodle,
            _ => Comp::Other,
        }
    }
    fn unpack(self, d: Vec<u8>, size: usize) -> Result<Vec<u8>> {
        check_mem(size as u64)?;
        let mut o = vec![];
        let len = d.len();
        let mut r: Rd = match self {
            Comp::Oodle => return oodle(&d, size),
            Comp::Lz4 => {
                o = super::erofs::lz4_part(&d, size)?;
                return if o.len() == size { Ok(o) } else { Err(dat("LZ4")) };
            }
            Comp::Zlib => Box::new(Inflate::new(from(d, 2), false)),
            Comp::Gzip => {
                // Ten bytes, then what the flags say.
                let f = *d.get(3).ok_or_else(|| dat("Gzip"))?;
                let mut at = 10;
                if f & 4 != 0 && len > 12 {
                    at += 2 + le16(&d, 10) as usize;
                }
                for bit in [8, 16] {
                    if f & bit != 0 {
                        at += cstr(d.get(at..).unwrap_or(b"")).len() + 1;
                    }
                }
                at += (f & 2) as usize;
                Box::new(Inflate::new(from(d, at), false))
            }
            Comp::Zstd => Box::new(ZstdDecoder::new(from(d, 0))),
            Comp::Other => return unsup("the game's own compression"),
        };
        o.reserve(size.min(len.saturating_mul(1100)));
        (&mut r).take(size as u64).read_to_end(&mut o)?;
        if o.len() == size { Ok(o) } else { Err(dat("a block ends early")) }
    }
}
fn from(d: Vec<u8>, at: usize) -> ByteIn {
    let mut c = io::Cursor::new(d);
    c.set_position(at as u64);
    ByteIn::new(Box::new(c))
}

// ------------------------------------------------------------------- keys

const HINT: &str = "This Unreal Engine archive is encrypted. Enter the game's AES key (64 hexadecimal digits, or Base64) as the password.";
fn key(s: &str) -> Option<Vec<u8>> {
    let t: String = s.trim().chars().filter(|c| !c.is_whitespace()).collect();
    let h = t.strip_prefix("0x").or(t.strip_prefix("0X")).unwrap_or(&t);
    if h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return (0..32).map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect();
    }
    let v = |b: u8| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    };
    let b: Vec<u8> = t.trim_end_matches('=').bytes().map(v).collect::<Option<_>>()?;
    if b.len() != 43 {
        return None;
    }
    let mut o: Vec<u8> = b.chunks(4).flat_map(|c| {
        let n = c.iter().enumerate().fold(0u32, |n, (i, x)| n | (*x as u32) << (18 - 6 * i));
        [(n >> 16) as u8, (n >> 8) as u8, n as u8]
    }).collect();
    o.truncate(32);
    Some(o)
}
/// A key that `ok` accepts: from `keys/unreal.txt`, or asked for.
fn find_key(o: &OpenOpts, ok: impl Fn(&dyn Ecb) -> bool) -> Result<Arc<dyn Ecb>> {
    for d in keys::dirs("keys") {
        for l in std::fs::read_to_string(d.join("unreal.txt")).unwrap_or_default().lines().take(10000) {
            // Anything around the key, such as the game's name, is skipped.
            for k in l.split([' ', '\t', '=', ',', ';', '"']).filter_map(key).chain(key(l)) {
                let c = Aes::new(&k, 1)?;
                if ok(&c) {
                    return Ok(Arc::new(c));
                }
            }
        }
    }
    *keys::HINT.lock().unwrap_or_else(|e| e.into_inner()) = Some(HINT.into());
    let p = (o.password)();
    *keys::HINT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let Some(p) = p else { return msg(HINT) };
    let c = Aes::new(&key(&p).ok_or(Error::WrongPassword)?, 1)?;
    if ok(&c) { Ok(Arc::new(c)) } else { Err(Error::WrongPassword) }
}

// -------------------------------------------------------------------- pak

const MAGIC: u32 = 0x5a6f_12e1;
struct Footer {
    version: u32,
    guid: [u8; 16],
    locked: bool,
    at: u64,
    size: u64,
    hash: [u8; 20],
    frozen: bool,
    /// Names of compression methods; empty before version 8.
    methods: Vec<String>,
}
/// The footer is found by its magic: its size differs between versions, and
/// some games add to it.
fn footer(s: &Source) -> Option<Footer> {
    let n = s.len().min(1024) as usize;
    if n < 44 {
        return None;
    }
    let start = s.len() - n as u64;
    let t = s.get(start, n).ok()?;
    (0..=n - 44).rev().filter(|p| le32(&t, *p) == MAGIC).find_map(|p| {
        let version = le32(&t, p + 4);
        let (at, size) = (le64(&t, p + 8), le64(&t, p + 16));
        if !(1..=20).contains(&version) || at.checked_add(size)? > start + p as u64 || size < 9 {
            return None;
        }
        let mut rest = &t[p + 44..];
        let frozen = version == 9 && rest.first() == Some(&1);
        if version == 9 {
            rest = rest.get(1..)?;
        }
        let methods = if version < 8 { vec![] } else { rest.chunks_exact(32).map(|m| text(cstr(m))).collect() };
        Some(Footer {
            version,
            guid: if version >= 7 && p >= 17 { t[p - 17..p - 1].try_into().ok()? } else { [0; 16] },
            locked: version >= 4 && p > 0 && t[p - 1] == 1,
            at,
            size,
            hash: t[p + 24..p + 44].try_into().ok()?,
            frozen,
            methods,
        })
    })
}
pub fn is_pak(s: &Source) -> bool {
    footer(s).is_some()
}
/// One file, as the index or the record before its data tells it.
#[derive(Clone, Default)]
struct Item {
    at: u64,
    packed: u64,
    size: u64,
    /// 0: not compressed.
    method: u32,
    time: u64,
    hash: Option<[u8; 20]>,
    /// Start and end, from the start of the record.
    blocks: Vec<(u64, u64)>,
    flags: u8,
    block: u32,
}
/// What reading a record needs to know about the file.
#[derive(Clone, Copy)]
struct Ver {
    n: u32,
    /// 4.22 wrote the method as one byte.
    small: bool,
}
impl Ver {
    fn record(self, i: &Item) -> u64 {
        24 + if self.small { 1 } else { 4 } + if self.n < 2 { 8 } else { 0 } + 20 + if self.n >= 3 { 5 + if i.method != 0 { 4 + 16 * i.blocks.len() as u64 } else { 0 } } else { 0 }
    }
    fn item(self, c: &mut Cur) -> Result<Item> {
        let mut i = Item { at: c.u64()?, packed: c.u64()?, size: c.u64()?, ..Default::default() };
        i.method = if self.small { c.u8()? as u32 } else { c.u32()? };
        if self.n < 2 {
            i.time = c.u64()?;
        }
        i.hash = c.take(20)?.try_into().ok();
        if self.n >= 3 {
            if i.method != 0 {
                let n = c.count(16)?;
                for _ in 0..n {
                    i.blocks.push((c.u64()?, c.u64()?));
                }
                if self.n < 5 {
                    // They used to count from the start of the archive.
                    for b in &mut i.blocks {
                        *b = (b.0.checked_sub(i.at).ok_or_else(|| dat("block"))?, b.1.checked_sub(i.at).ok_or_else(|| dat("block"))?);
                    }
                }
            }
            i.flags = c.u8()?;
            i.block = c.u32()?;
        }
        Ok(i)
    }
    /// The bit-packed records of version 10 and later.
    fn small_item(self, c: &mut Cur) -> Result<Item> {
        let b = c.u32()?;
        let block = if b & 63 == 63 { c.u32()? } else { (b & 63) << 11 };
        let mut num = |bit: u32| if b >> bit & 1 != 0 { c.u32().map(|x| x as u64) } else { c.u64() };
        let (at, size) = (num(31)?, num(30)?);
        let method = b >> 23 & 63;
        let packed = if method != 0 { num(29)? } else { size };
        let n = b >> 6 & 0xffff;
        if n > 1 && n as usize > c.0.len() / 4 {
            return Err(dat("the index ends early"));
        }
        let mut i = Item { at, packed, size, method, flags: (b >> 22 & 1) as u8, block, ..Default::default() };
        i.blocks = vec![(0, 0); n as usize];
        let mut p = self.record(&i);
        if n == 1 && i.flags & 1 == 0 {
            i.blocks[0] = (p, p.saturating_add(packed));
        } else {
            for x in &mut i.blocks {
                let l = c.u32()? as u64;
                *x = (p, p + l);
                p += if i.flags & 1 != 0 { l.next_multiple_of(16) } else { l };
            }
        }
        Ok(i)
    }
}
struct Pak {
    src: Source,
    items: Vec<Entry>,
    recs: Vec<Item>,
    ver: Ver,
    methods: Vec<String>,
    key: OnceLock<std::result::Result<Arc<dyn Ecb>, String>>,
    o: OpenOpts,
    props: Vec<(String, String)>,
    /// For writing: mount point, footer's key ID, whether the index is
    /// encrypted, seed of the path hashes, files a patch deletes.
    mount: String,
    guid: [u8; 16],
    locked: bool,
    seed: u64,
    gone: Vec<String>,
}
/// Decrypted (or plain) copy of a part of the archive.
fn index_part(s: &Source, at: u64, len: u64, k: &Option<Arc<dyn Ecb>>) -> Result<Vec<u8>> {
    if len > 1 << 31 {
        return Err(dat("index size"));
    }
    let mut d = s.get(at, len as usize)?;
    if let Some(k) = k {
        k.all(&mut d);
    }
    Ok(d)
}
pub fn open_pak(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let f = footer(&s).ok_or(Error::NotArchive)?;
    if f.version > 12 {
        return unsup(format!("Unreal pak version {}", f.version));
    }
    if f.frozen {
        return unsup("Unreal pak with a frozen index");
    }
    let raw = index_part(&s, f.at, f.size, &None)?;
    let sha = |d: &[u8]| Sha1::digest(d)[..] == f.hash;
    let key = if f.locked {
        Some(find_key(o, |k| {
            let mut d = raw.clone();
            k.all(&mut d);
            // Some games leave the hash out or change it.
            sha(&d) || {
                let mut c = Cur(&d);
                c.str().is_ok_and(|s| s.starts_with("../") && !s.contains(char::REPLACEMENT_CHARACTER)) && c.u32().is_ok_and(|n| n < 1 << 26)
            }
        })?)
    } else {
        None
    };
    let mut d = raw;
    if let Some(k) = &key {
        k.all(&mut d);
    }
    let good = f.hash == [0; 20] || sha(&d);
    let ver = Ver { n: f.version, small: f.version == 8 && f.methods.len() == 4 };
    let mut c = Cur(&d);
    let mount = c.str()?;
    let mut list: Vec<(String, Item)> = vec![];
    let (mut seed, mut gone) = (0, vec![]);
    if f.version < 10 {
        let n = c.count(4 + 48)?;
        for _ in 0..n {
            let name = c.str()?;
            list.push((name, ver.item(&mut c)?));
        }
    } else {
        let n = c.u32()?;
        seed = c.u64()?;
        if c.u32()? != 0 {
            c.take(36)?; // table of path hashes
        }
        let mut tree = None;
        if c.u32()? != 0 {
            tree = Some((c.u64()?, c.u64()?));
            c.take(20)?;
        }
        let small = c.count(1)?;
        let small = c.take(small)?;
        let k = c.count(48)?;
        let big = (0..k).map(|_| ver.item(&mut c)).collect::<Result<Vec<_>>>()?;
        // Names may share a record, but all of them the same long one would
        // take more memory than the archive has bytes.
        let mut budget = d.len() + (1 << 16);
        let mut one = |i: i32| -> Result<Option<Item>> {
            let x = if i >= 0 {
                Some(ver.small_item(&mut Cur(small.get(i as usize..).ok_or_else(|| dat("index"))?))?)
            } else if i == i32::MIN {
                None // deleted
            } else {
                big.get(-(i + 1) as usize).filter(|b| b.blocks.len() <= budget).cloned()
            };
            budget = budget.checked_sub(x.as_ref().map_or(0, |x| x.blocks.len().saturating_sub(1))).ok_or_else(|| dat("the index repeats itself"))?;
            Ok(x)
        };
        match tree {
            Some((at, len)) => {
                let t = index_part(&s, at, len, &key)?;
                let mut c = Cur(&t);
                for _ in 0..c.count(8)? {
                    let dir = c.str()?;
                    for _ in 0..c.count(8)? {
                        let name = c.str()?;
                        if let Some(i) = one(c.u32()? as i32)? {
                            list.push((format!("{dir}/{name}"), i));
                        } else if gone.len() < d.len() {
                            gone.push(format!("{}{name}", dir.trim_start_matches('/')));
                        }
                    }
                }
            }
            None => {
                // Only hashes of the names were kept: number the files.
                let mut c = Cur(small);
                let mut i = 0;
                while c.0.len() >= 12 && i < n {
                    list.push((format!("unnamed/{i:06}"), ver.small_item(&mut c)?));
                    i += 1;
                }
                list.extend(big.iter().enumerate().map(|(j, x)| (format!("unnamed/{:06}", i as usize + j), x.clone())));
            }
        }
    }
    let mut methods = f.methods.clone();
    if methods.is_empty() {
        methods = ["Zlib", "Gzip", "Oodle"].map(String::from).to_vec();
        if f.version < 8 {
            methods.push(String::new()); // 4: a flag for the game's own
        }
    }
    let base = root(&mount);
    let mut files = Files::new("UnrealPak");
    let mut recs = vec![];
    for (name, i) in list {
        if i.flags & 2 != 0 {
            gone.push(name);
            continue; // a patch deletes this file
        }
        let e = files.add(&format!("{base}/{name}"), i.size, Arc::new(vec![]));
        e.packed = Some(i.packed);
        e.encrypted = i.flags & 1 != 0;
        e.method = if i.method == 0 { String::new() } else { methods.get(i.method as usize - 1).filter(|m| !m.is_empty()).cloned().unwrap_or("?".into()) };
        if i.time > 0 {
            e.mtime = Some(ticks(i.time));
        }
        recs.push(i);
    }
    let mut props = vec![("Version".into(), f.version.to_string()), ("Mount point".into(), mount.clone())];
    if f.locked {
        props.push(("Encryption".into(), "AES-256 (index)".into()));
    }
    if f.guid != [0; 16] {
        props.push(("Key ID".into(), hex(&f.guid)));
    }
    if !good {
        props.push(("Warning".into(), "the index does not match its checksum".into()));
    }
    let cell = OnceLock::new();
    if let Some(k) = key {
        let _ = cell.set(Ok(k));
    }
    Ok(Box::new(Pak { src: s, items: files.a.items, recs, ver, methods, key: cell, o: o.clone(), props, mount, guid: f.guid, locked: f.locked, seed, gone }))
}
/// The mount point as a folder inside the archive: without the way up.
fn root(m: &str) -> String {
    m.replace('\\', "/").split('/').filter(|p| !matches!(*p, "" | "." | "..")).collect::<Vec<_>>().join("/")
}
/// .NET ticks: 100 ns since year 1.
fn ticks(t: u64) -> FileTime {
    from_unix((t / 10_000_000) as i64 - 62_135_596_800, (t % 10_000_000) as u32 * 100)
}
impl Pak {
    fn key(&self) -> Result<Arc<dyn Ecb>> {
        self.key
            .get_or_init(|| {
                // Files can be encrypted while the index is not. A compressed
                // one then tells whether the key is right.
                let t = self.recs.iter().filter(|r| r.flags & 1 != 0 && r.method != 0 && !r.blocks.is_empty()).min_by_key(|r| r.size);
                find_key(&self.o, |k| {
                    let Some(r) = t else { return true };
                    let (a, b) = r.blocks[0];
                    let Ok(mut d) = self.src.get(r.at.saturating_add(a), (b.saturating_sub(a).min(1 << 26) as usize).next_multiple_of(16)) else { return true };
                    k.all(&mut d);
                    d.truncate((b - a) as usize);
                    let size = if r.blocks.len() == 1 { r.size } else { r.block as u64 };
                    let m = Comp::of(self.methods.get(r.method as usize - 1).map_or("", |m| m));
                    m == Comp::Other || m.unpack(d, size as usize).is_ok()
                })
                .map_err(|e| e.to_string())
            })
            .clone()
            .map_err(Error::Msg)
    }
}
impl Archive for Pak {
    arc_basics!("UnrealPak");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn source(&self, i: usize) -> Option<Source> {
        let r = &self.recs[i];
        (r.method == 0 && r.flags & 1 == 0).then(|| section(&self.src, r.at.saturating_add(self.ver.record(r)), r.size))
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let mut r = self.recs[i].clone();
        let locked = r.flags & 1 != 0;
        let key = if locked { Some(self.key()?) } else { None };
        let head = self.ver.record(&r);
        // The record before the data has the checksum later indexes leave out.
        let h = self.src.upto(r.at, head.min(1 << 21) as usize)?;
        let own = self.ver.item(&mut Cur(&h)).ok().filter(|o| o.size == r.size && o.packed == r.packed && o.method == r.method);
        let hash = own.and_then(|o| o.hash).or(r.hash).filter(|h| *h != [0; 20]);
        if r.method == 0 {
            // Uncompressed data goes through in pieces.
            if r.at.saturating_add(head).saturating_add(r.size) > self.src.len() {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            r.block = 1 << 17;
            r.blocks = (0..r.size.div_ceil(1 << 17)).map(|i| (head + (i << 17), head + ((i + 1) << 17).min(r.size))).collect();
        } else if r.blocks.is_empty() && r.size > 0 {
            r.blocks = vec![(head, head.saturating_add(r.packed))];
        }
        if r.blocks.len() == 1 {
            r.block = u32::try_from(r.size).map_err(|_| dat("block size"))?;
        }
        if r.method != 0 && r.size > r.blocks.len() as u64 * r.block as u64 {
            return Err(dat("block size"));
        }
        let comp = if r.method == 0 { None } else { Some(self.methods.get(r.method as usize - 1).map_or(Comp::Other, |m| Comp::of(m))) };
        Ok(Box::new(PakRead { src: self.src.clone(), left: r.size, n: 0, comp, key, sha: hash.map(|h| (Sha1::new(), h)), end: head, todo: r.packed, out: Default::default(), r }))
    }
}
struct PakRead {
    src: Source,
    r: Item,
    n: usize,
    left: u64,
    comp: Option<Comp>,
    key: Option<Arc<dyn Ecb>>,
    /// Over the stored data, if its blocks lie one after the other.
    sha: Option<(Sha1, [u8; 20])>,
    end: u64,
    /// Stored bytes the checksum has not seen.
    todo: u64,
    out: io::Cursor<Vec<u8>>,
}
impl PakRead {
    fn next(&mut self) -> Result<Vec<u8>> {
        let &(a, b) = self.r.blocks.get(self.n).ok_or_else(|| dat("blocks are missing"))?;
        self.n += 1;
        let len = b.checked_sub(a).ok_or_else(|| dat("block"))? as usize;
        let at = self.r.at.checked_add(a).ok_or_else(|| dat("block"))?;
        let mut d = self.src.get(at, if self.key.is_some() { len.next_multiple_of(16) } else { len })?;
        if a == self.end {
            // As stored, encryption and all.
            if let Some(s) = &mut self.sha {
                let n = d.len().min(self.todo as usize);
                s.0.update(&d[..n]);
                self.todo -= n as u64;
            }
            self.end = a + d.len() as u64;
        } else {
            self.sha = None;
        }
        if let Some(k) = &self.key {
            k.all(&mut d);
            d.truncate(len);
        }
        let size = self.left.min(self.r.block as u64);
        self.left -= size;
        let d = match self.comp {
            None => d,
            Some(c) => c.unpack(d, size as usize).map_err(|e| if self.key.is_some() && self.n == 1 && matches!(e, Error::Data(_)) { Error::WrongPassword } else { e })?,
        };
        if self.left == 0 {
            if let Some((s, want)) = self.sha.take() {
                if s.finalize()[..] != want && !cfg!(r7z_fuzz) {
                    return Err(Error::Crc);
                }
            }
        }
        Ok(d)
    }
}
impl Read for PakRead {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.out.read(b)?;
            if n > 0 || b.is_empty() || self.left == 0 {
                return Ok(n);
            }
            self.out = io::Cursor::new(self.next()?);
        }
    }
}

// ---------------------------------------------------------------- IoStore

pub fn is_utoc(h: &[u8]) -> bool {
    h.starts_with(b"-==--==--==--==-")
}
struct Io {
    items: Vec<Entry>,
    /// Offset and length in the unpacked space.
    recs: Vec<(u64, u64, Option<[u8; 20]>)>,
    s: Arc<Store>,
    props: Vec<(String, String)>,
}
struct Store {
    parts: Vec<Option<Source>>,
    part: u64,
    block: u64,
    /// Twelve bytes each: offset, packed size, size, method.
    blocks: Vec<u8>,
    methods: Vec<String>,
    key: Option<Arc<dyn Ecb>>,
}
/// Opened by its .ucas file: the table beside it is what counts.
pub fn open_ucas(_: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut stem = o.name.rsplit_once('.').map_or(&o.name[..], |x| x.0);
    let mut t = (o.volumes)(&format!("{stem}.utoc"));
    if let Some((a, _)) = stem.rsplit_once("_s").filter(|x| t.is_none() && x.1.bytes().all(|b| b.is_ascii_digit())) {
        stem = a;
        t = (o.volumes)(&format!("{stem}.utoc"));
    }
    let Some(t) = t else { return msg(format!("{stem}.utoc, which lists what is in this file, is missing")) };
    let o = OpenOpts { name: format!("{stem}.utoc"), ..o.clone() };
    open_utoc(t, &o)
}
pub fn open_utoc(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 144)?;
    if !is_utoc(&h) {
        return Err(Error::NotArchive);
    }
    let v = h[16];
    let w = |i: usize| le32(&h, i) as u64;
    let (head, n, nb, bs, nm, lm, block, dir, parts) = (w(20), w(24), w(28), w(32), w(36), w(40), w(44), w(48), w(52));
    let flags = h[80];
    if bs != 12 && nb > 0 || lm > 256 || nm > 255 || block == 0 && nb > 0 || head < 144 {
        return Err(dat("IoStore header"));
    }
    if v > 20 {
        return unsup(format!("IoStore version {v}"));
    }
    let mut at = head;
    let mut get = |n: u64, each: u64| -> Result<Vec<u8>> {
        let l = n.checked_mul(each).filter(|l| *l <= s.len()).ok_or_else(|| dat("the table does not fit in the file"))?;
        let d = s.get(at, l as usize)?;
        at += l;
        Ok(d)
    };
    let ids = get(n, 12)?;
    let place = get(n, 10)?;
    get(if v >= 4 { w(84) } else { 0 }, 4)?;
    get(if v >= 5 { w(96) } else { 0 }, 4)?;
    let blocks = get(nb, 12)?;
    let methods: Vec<String> = if lm > 0 { get(nm, lm)?.chunks(lm as usize).map(|m| text(cstr(m))).collect() } else { vec![] };
    if flags & 4 != 0 {
        let k = le32(&get(1, 4)?, 0) as u64;
        get(2, k)?;
        get(nb, 20)?;
    }
    let mut index = get(dir, 1)?;
    let meta = get(n, if v >= 8 { 24 } else { 33 }).unwrap_or_default();
    let mut key = None;
    if flags & 2 != 0 {
        let first = index.clone();
        let k = find_key(o, |k| {
            let mut d = first.clone();
            k.all(&mut d[..first.len().min(4096) & !15]);
            // Without an index nothing tells a wrong key but the data.
            d.is_empty() || {
                let n = le32(&d, 0) as i32;
                n.unsigned_abs() < 1024 && (n == 0 || (n > 0 && d.get(3 + n as usize) == Some(&0) && d[4..].starts_with(b"../")) || n < 0 && d[4..].starts_with(b".\0.\0/\0"))
            }
        })?;
        k.all(&mut index);
        key = Some(k);
    }
    // Files by number, from a tree of folders.
    let mut names: Vec<Option<String>> = vec![None; n as usize];
    let mut mount = String::new();
    if !index.is_empty() {
        let mut c = Cur(&index);
        mount = c.str()?;
        let k = c.count(16)?;
        let d = c.take(k * 16)?;
        let k = c.count(12)?;
        let f = c.take(k * 12)?;
        let k = c.count(4)?;
        let t = (0..k).map(|_| c.str()).collect::<Result<Vec<_>>>()?;
        let name = |i: u32| t.get(i as usize).map(|s| s.as_str()).unwrap_or("");
        let base = root(&mount);
        let mut seen = vec![false; d.len() / 16];
        let mut used = vec![false; f.len() / 12];
        let mut todo = vec![(0u32, base)];
        while let Some((i, path)) = todo.pop() {
            let mut i = i;
            // Brothers one after the other, children later.
            while let Some(e) = d.get(i as usize * 16..i as usize * 16 + 16) {
                if std::mem::replace(&mut seen[i as usize], true) {
                    return Err(dat("folders form a loop"));
                }
                let p = if le32(e, 0) == !0 { path.clone() } else { format!("{path}/{}", name(le32(e, 0))) };
                if p.len() > 4096 {
                    return Err(dat("path too long"));
                }
                let mut j = le32(e, 12);
                while let Some(x) = f.get((j as usize).saturating_mul(12)..(j as usize).saturating_mul(12) + 12) {
                    if std::mem::replace(&mut used[j as usize], true) {
                        return Err(dat("files form a loop"));
                    }
                    if let Some(o) = names.get_mut(le32(x, 8) as usize) {
                        *o = Some(format!("{p}/{}", name(le32(x, 0))));
                    }
                    j = le32(x, 4);
                }
                if le32(e, 4) != !0 {
                    todo.push((le32(e, 4), p));
                }
                i = le32(e, 8);
            }
        }
    }
    let stem = o.name.strip_suffix(".utoc").or(o.name.strip_suffix(".UTOC")).unwrap_or(&o.name);
    let part = if v >= 3 && le64(&h, 88) != 0 { le64(&h, 88) } else { !0 };
    let parts: Vec<_> = (0..parts.clamp(1, 1000)).map(|i| (o.volumes)(&if i == 0 { format!("{stem}.ucas") } else { format!("{stem}_s{i}.ucas") })).collect();
    let missing = parts.iter().filter(|p| p.is_none()).count();
    let st = Store { parts, part, block, blocks, methods, key };
    let mut files = Files::new("IoStore");
    let mut recs = vec![];
    for i in 0..n as usize {
        let p = &place[i * 10..i * 10 + 10];
        let num = |b: &[u8]| b.iter().fold(0u64, |n, b| n << 8 | *b as u64);
        let (at, len) = (num(&p[..5]), num(&p[5..]));
        let id = &ids[i * 12..i * 12 + 12];
        let name = names[i].take().unwrap_or_else(|| format!("chunks/{}.{}", hex(&id[..11]).to_lowercase(), kind(id[11], v)));
        let (a, b) = st.span(at, len);
        let (mut packed, mut m) = (0, 0);
        // Sizes of very many blocks are only worth adding up once.
        for e in st.blocks.get(a as usize * 12..b as usize * 12).unwrap_or(b"").chunks(12) {
            packed += le32(e, 5) as u64 & 0xff_ffff;
            m = m.max(e[11]);
        }
        let e = files.add(&name, len, Arc::new(vec![]));
        e.packed = Some(packed);
        e.encrypted = st.key.is_some();
        e.method = if m == 0 { String::new() } else { st.methods.get(m as usize - 1).cloned().unwrap_or("?".into()) };
        let each = if v >= 8 { 24 } else { 33 };
        let hash: Option<[u8; 20]> = meta.get(i * each..i * each + 20).and_then(|h| h.try_into().ok()).filter(|h| *h != [0; 20]);
        recs.push((at, len, hash));
    }
    let mut props = vec![("Version".into(), v.to_string()), ("Mount point".into(), mount)];
    if st.key.is_some() {
        props.push(("Encryption".into(), "AES-256".into()));
        if h[64..80] != [0; 16] {
            props.push(("Key ID".into(), hex(&h[64..80])));
        }
    }
    if missing > 0 {
        props.push(("Warning".into(), format!("{missing} .ucas file(s) with the data are missing")));
    }
    Ok(Box::new(Io { items: files.a.items, recs, s: Arc::new(st), props }))
}
/// What a piece without a name holds.
fn kind(t: u8, v: u8) -> &'static str {
    const NEW: [&str; 14] = ["bin", "uasset", "ubulk", "uptnl", "m.ubulk", "scriptobjects", "header", "file", "ushaderlib", "ushadercode", "package", "ddc", "editorddc", "resource"];
    const OLD: [&str; 13] = ["bin", "manifest", "uasset", "ubulk", "uptnl", "m.ubulk", "globalmeta", "loadmeta", "names", "namehashes", "header", "ushaderlib", "ushadercode"];
    if v > 4 { NEW.get(t as usize) } else { OLD.get(t as usize) }.copied().unwrap_or("bin")
}
impl Store {
    /// The blocks a piece touches.
    fn span(&self, at: u64, len: u64) -> (u64, u64) {
        if len == 0 || self.block == 0 {
            return (0, 0);
        }
        (at / self.block, at.saturating_add(len).div_ceil(self.block))
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let e = self.blocks.get(i as usize * 12..i as usize * 12 + 12).ok_or_else(|| dat("block number"))?;
        let at = le64(e, 0) & 0xff_ffff_ffff;
        let (packed, size) = (le32(e, 5) as usize & 0xff_ffff, le32(e, 8) as usize & 0xff_ffff);
        let src = self.parts.get((at / self.part) as usize).and_then(|p| p.as_ref()).ok_or_else(|| Error::Msg("the .ucas file with this data is missing".into()))?;
        let mut d = src.get(at % self.part, if self.key.is_some() { packed.next_multiple_of(16) } else { packed })?;
        if let Some(k) = &self.key {
            k.all(&mut d);
            d.truncate(packed);
        }
        match e[11] {
            0 => {
                d.resize(size.min(d.len()), 0);
                Ok(d)
            }
            m => Comp::of(self.methods.get(m as usize - 1).map_or("", |m| m)).unpack(d, size),
        }
    }
}
impl Archive for Io {
    arc_basics!("IoStore");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (at, len, hash) = self.recs[i];
        let sum = hash.filter(|_| !cfg!(r7z_fuzz)).map(|h| (blake3::Hasher::new(), h));
        Ok(Box::new(IoRead { s: self.s.clone(), at, left: len, sum, out: vec![], pos: 0 }))
    }
}
struct IoRead {
    s: Arc<Store>,
    at: u64,
    left: u64,
    sum: Option<(blake3::Hasher, [u8; 20])>,
    out: Vec<u8>,
    pos: usize,
}
impl Read for IoRead {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.out.len() && self.left > 0 {
            let skip = (self.at % self.s.block.max(1)) as usize;
            let mut d = self.s.load(self.at / self.s.block.max(1))?;
            d.truncate((skip as u64).saturating_add(self.left).min(d.len() as u64) as usize);
            if d.len() <= skip {
                return Err(bad("a block ends early"));
            }
            self.out = d;
            self.pos = skip;
            let n = (self.out.len() - skip) as u64;
            self.left -= n;
            self.at += n;
            if let Some(s) = &mut self.sum {
                s.0.update(&self.out[skip..]);
            }
            if self.left == 0 {
                if let Some((s, want)) = self.sum.take() {
                    if s.finalize().as_bytes()[..20] != want {
                        return Err(Error::Crc.into());
                    }
                }
            }
        }
        let n = b.len().min(self.out.len() - self.pos);
        b[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn keys() {
        let k: Vec<u8> = (0..32).collect();
        assert_eq!(super::key("0x000102030405060708090a0b0c0d0e0f101112131415161718191A1B1C1D1E1F"), Some(k.clone()));
        assert_eq!(super::key(" AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8= "), Some(k));
        assert_eq!(super::key("password"), None);
    }
}

// ----------------------------------------------------------------- writing

use super::write::{each, zlib, File, Out};

fn string(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        [&(s.len() as u32 + 1).to_le_bytes(), s.as_bytes(), &[0]].concat()
    } else {
        let w: Vec<u16> = s.encode_utf16().chain([0]).collect();
        [&(-(w.len() as i32)).to_le_bytes()[..], &w.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>()].concat()
    }
}
impl Ver {
    /// The record as the index has it, or before the data.
    fn put(self, i: &Item, index: bool) -> Vec<u8> {
        let mut b = if index { i.at } else { 0 }.to_le_bytes().to_vec();
        b.extend(i.packed.to_le_bytes());
        b.extend(i.size.to_le_bytes());
        if self.small {
            b.push(i.method as u8);
        } else {
            b.extend(i.method.to_le_bytes());
        }
        if self.n < 2 {
            b.extend(i.time.to_le_bytes());
        }
        b.extend(i.hash.unwrap_or_default());
        if self.n >= 3 {
            if i.method != 0 {
                b.extend((i.blocks.len() as u32).to_le_bytes());
                let from = if self.n < 5 { i.at } else { 0 };
                for x in &i.blocks {
                    b.extend((x.0 + from).to_le_bytes());
                    b.extend((x.1 + from).to_le_bytes());
                }
            }
            b.push(i.flags);
            b.extend(i.block.to_le_bytes());
        }
        b
    }
    fn put_small(self, i: &Item) -> Result<Vec<u8>> {
        let k = if i.block & 0x7ff == 0 && i.block >> 11 < 63 { i.block >> 11 } else { 63 };
        let n = if i.method != 0 { i.blocks.len() as u32 } else { 0 };
        if n > 0xffff {
            return msg("a file has too many blocks for this version");
        }
        let fit = |v: u64| (v <= u32::MAX as u64) as u32;
        let mut b = (k | n << 6 | (i.flags as u32 & 1) << 22 | i.method << 23 | fit(i.packed) << 29 | fit(i.size) << 30 | fit(i.at) << 31).to_le_bytes().to_vec();
        if k == 63 {
            b.extend(i.block.to_le_bytes());
        }
        let mut num = |v: u64| b.extend(&v.to_le_bytes()[..if fit(v) == 1 { 4 } else { 8 }]);
        num(i.at);
        num(i.size);
        if i.method != 0 {
            num(i.packed);
            if n > 1 || i.flags & 1 != 0 {
                for x in &i.blocks {
                    b.extend(((x.1 - x.0) as u32).to_le_bytes());
                }
            }
        }
        Ok(b)
    }
}
pub(super) fn write(o: &mut Out, v: Vec<File>) -> Result<()> {
    let old = o.old.and_then(|a| a.as_any().downcast_ref::<Pak>());
    let n = o.version(old.map(|p| p.ver.n), 11, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11])?;
    let same = old.filter(|p| p.ver.n == n);
    let ver = Ver { n, small: same.is_some_and(|p| p.ver.small) };
    // The key: the archive's own, or the password.
    let key: Option<Arc<dyn Ecb>> = match (old, &o.o.password) {
        (Some(p), _) if p.locked || p.recs.iter().any(|r| r.flags & 1 != 0) => Some(p.key()?),
        (_, Some(p)) => Some(Arc::new(Aes::new(&self::key(p).ok_or_else(|| Error::Msg("an Unreal key is 64 hexadecimal digits, or Base64".into()))?, 1)?)),
        _ => None,
    };
    if key.is_some() && n < 3 {
        return msg("encryption needs version 3 or later");
    }
    let lock_index = n >= 4 && old.map_or(key.is_some(), |p| p.locked);
    let lock_files = old.map_or(key.is_some(), |p| p.recs.iter().any(|r| r.flags & 1 != 0));
    let mut mount = o.o.get("mount").map(String::from).or(old.map(|p| p.mount.clone())).unwrap_or("../../../".into()).replace('\\', "/");
    if !mount.ends_with('/') {
        mount.push('/');
    }
    let mut top = root(&mount);
    if o.o.get("mount").is_some() && old.is_none() {
        // The files are named from the mount point on.
        top.clear();
    } else if !top.is_empty() {
        top.push('/');
        if !v.iter().all(|f| f.path.starts_with(&top)) {
            mount = "../../../".into();
            top.clear();
        }
    }
    let mut methods: Vec<String> = match same {
        Some(p) => p.methods.clone(),
        None if n < 8 => ["Zlib", "Gzip", "Oodle"].map(String::from).to_vec(),
        None => vec![],
    };
    let slots = if ver.small { 4 } else { 5 };
    let mut zip = 0;
    if o.pack() {
        zip = match methods.iter().position(|m| m.eq_ignore_ascii_case("zlib")) {
            Some(i) => i as u32 + 1,
            None => {
                let i = methods.iter().position(|m| m.is_empty()).unwrap_or(methods.len());
                if i < slots {
                    methods.resize(methods.len().max(i + 1), String::new());
                    methods[i] = "Zlib".into();
                    i as u32 + 1
                } else {
                    0
                }
            }
        };
    }
    let mut list: Vec<(String, Item)> = vec![];
    for f in &v {
        let name = f.path[top.len()..].to_string();
        let kept = f.kept.and_then(|k| Some((same?, &same?.recs[k])));
        let mut i = Item { at: o.at, ..Default::default() };
        if let Some((p, r)) = kept {
            o.p.start(&f.path);
            let head = ver.record(r);
            let h = p.src.upto(r.at, head.min(1 << 21) as usize)?;
            let own = ver.item(&mut Cur(&h)).ok().and_then(|o| o.hash);
            i = Item { at: o.at, hash: r.hash.or(own), ..r.clone() };
            let len = match r.blocks.iter().map(|b| b.1).max() {
                Some(e) if r.method != 0 => e.saturating_sub(head),
                _ => r.packed,
            };
            let len = if r.flags & 1 != 0 { len.next_multiple_of(16) } else { len };
            o.put(&ver.put(&i, false))?;
            o.copy(&section(&p.src, r.at + head, len))?;
            list.push((name, i));
            continue;
        }
        let lock = key.as_ref().filter(|_| lock_files);
        i.flags = lock.is_some() as u8;
        i.time = if n < 2 { f.e.mtime.map_or(0, |t| t + 504_911_232_000_000_000) } else { 0 };
        let mut sha = Sha1::new();
        let packs = zip > 0 && n >= 3 && f.e.size.unwrap_or(0) > 0;
        let d = if packs || lock.is_some() { Some(o.load(f)?) } else { None };
        let mut z = vec![];
        if let Some(d) = d.as_ref().filter(|d| packs && !d.is_empty()) {
            i.block = 1 << 16;
            let c: Vec<&[u8]> = d.chunks(1 << 16).collect();
            let level = o.o.level;
            z = each(&c, if d.len() > 1 << 18 { o.o.threads } else { 1 }, |c| zlib(c, level))?;
            if z.iter().map(|z| z.len()).sum::<usize>() >= d.len() || z.len() > 0xffff {
                z.clear();
                i.block = 0;
            }
        }
        if !z.is_empty() {
            let d = d.unwrap_or_default();
            i.method = zip;
            i.size = d.len() as u64;
            i.blocks = vec![(0, 0); z.len()];
            let mut p = ver.record(&i);
            for (b, z) in i.blocks.iter_mut().zip(&mut z) {
                *b = (p, p + z.len() as u64);
                if let Some(k) = lock {
                    z.resize(z.len().next_multiple_of(16), 0);
                    k.lock(z)?;
                }
                p += z.len() as u64;
                sha.update(&z);
            }
            i.packed = z.iter().map(|z| z.len() as u64).sum();
            i.hash = Some(sha.finalize().into());
            o.put(&ver.put(&i, false))?;
            for z in z {
                o.put(&z)?;
            }
        } else if let Some(mut d) = d {
            i.size = d.len() as u64;
            i.packed = i.size;
            if let Some(k) = lock {
                d.resize(d.len().next_multiple_of(16), 0);
                k.lock(&mut d)?;
            }
            // Padding is not part of the checksum.
            i.hash = Some(Sha1::digest(&d[..i.size as usize]).into());
            o.put(&ver.put(&i, false))?;
            o.put(&d)?;
        } else {
            let at = o.at;
            o.zeros(ver.record(&i))?;
            i.size = o.store(f, &mut |b| sha.update(b))?;
            i.packed = i.size;
            i.hash = Some(sha.finalize().into());
            o.patch(at, &ver.put(&i, false))?;
        }
        list.push((name, i));
    }
    let gone: Vec<String> = same.map_or(vec![], |p| p.gone.clone()).into_iter().filter(|g| !list.iter().any(|l| l.0.eq_ignore_ascii_case(g))).collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    let at = o.at;
    let shut = |d: &mut Vec<u8>| -> Result<[u8; 20]> {
        let pad = if lock_index { d.len().next_multiple_of(16) } else { d.len() };
        d.resize(pad, 0);
        let h = Sha1::digest(&d).into();
        if let Some(k) = key.as_ref().filter(|_| lock_index) {
            k.lock(d)?;
        }
        Ok(h)
    };
    let mut ix = string(&mount);
    let mut rest: Vec<Vec<u8>> = vec![];
    if n < 10 {
        ix.extend((list.len() as u32 + gone.len() as u32).to_le_bytes());
        for (name, i) in &list {
            ix.extend(string(name));
            ix.extend(ver.put(i, true));
        }
        for name in &gone {
            ix.extend(string(name));
            ix.extend(ver.put(&Item { flags: 2, ..Default::default() }, true));
        }
    } else {
        let seed = same.map_or(0, |p| p.seed);
        ix.extend((list.len() as u32).to_le_bytes());
        ix.extend(seed.to_le_bytes());
        let (mut small, mut places) = (vec![], vec![]);
        for (_, i) in &list {
            places.push(small.len() as u32);
            small.extend(ver.put_small(i)?);
        }
        // Version 10 had a mistake in its hashes; it is content without them.
        let mut hashes = (list.len() as u32 + gone.len() as u32).to_le_bytes().to_vec();
        let fnv = |s: &str| s.to_lowercase().encode_utf16().flat_map(|w| w.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325u64.wrapping_add(seed), |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
        let mut dirs: std::collections::BTreeMap<String, Vec<(&str, u32)>> = Default::default();
        dirs.insert("/".into(), vec![]);
        for (name, at) in list.iter().map(|l| &l.0).zip(&places).chain(gone.iter().map(|g| (g, &0x8000_0000))) {
            hashes.extend(fnv(name).to_le_bytes());
            hashes.extend(at.to_le_bytes());
            let mut from = 0;
            while let Some(i) = name[from..].find('/') {
                from += i + 1;
                dirs.entry(name[..from].into()).or_default();
            }
            let dir = if from == 0 { "/" } else { &name[..from] };
            dirs.entry(dir.into()).or_default().push((&name[from..], *at));
        }
        hashes.extend([0; 4]);
        let mut tree = (dirs.len() as u32).to_le_bytes().to_vec();
        for (d, f) in &dirs {
            tree.extend(string(d));
            tree.extend((f.len() as u32).to_le_bytes());
            for (name, at) in f {
                tree.extend(string(name));
                tree.extend(at.to_le_bytes());
            }
        }
        let own = ix.len() + if n > 10 { 40 } else { 4 } + 40 + 4 + small.len() + 4;
        let mut p = at + if lock_index { own.next_multiple_of(16) } else { own } as u64;
        if n > 10 {
            let h = shut(&mut hashes)?;
            ix.extend(1u32.to_le_bytes());
            ix.extend(p.to_le_bytes());
            ix.extend((hashes.len() as u64).to_le_bytes());
            ix.extend(h);
            p += hashes.len() as u64;
            rest.push(hashes);
        } else {
            ix.extend([0; 4]);
        }
        let h = shut(&mut tree)?;
        ix.extend(1u32.to_le_bytes());
        ix.extend(p.to_le_bytes());
        ix.extend((tree.len() as u64).to_le_bytes());
        ix.extend(h);
        rest.push(tree);
        ix.extend((small.len() as u32).to_le_bytes());
        ix.extend(small);
        ix.extend([0; 4]);
    }
    let hash = shut(&mut ix)?;
    o.put(&ix)?;
    for r in rest {
        o.put(&r)?;
    }
    let mut f = vec![];
    if n >= 7 {
        f.extend(same.map_or([0; 16], |p| p.guid));
    }
    if n >= 4 {
        f.push(lock_index as u8);
    }
    f.extend(MAGIC.to_le_bytes());
    f.extend(n.to_le_bytes());
    f.extend(at.to_le_bytes());
    f.extend((ix.len() as u64).to_le_bytes());
    f.extend(hash);
    if n == 9 {
        f.push(0);
    }
    if n >= 8 {
        methods.resize(slots, String::new());
        for m in methods {
            let mut b = m.into_bytes();
            b.resize(32, 0);
            f.extend(b);
        }
    }
    o.put(&f)
}
