//! Windows Imaging (wim, esd, swm): reading, and plain uncompressed or
//! hard-link deduplicated writing.
use crate::arc::*;
use crate::arc_basics;
use crate::codec::msft::*;
use crate::error::*;
use crate::io::*;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::io::{self, Read, SeekFrom};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Comp {
    None,
    Xpress,
    Lzx,
    Lzms,
}
#[derive(Clone, Copy, Debug, Default)]
struct Res {
    pack: u64,
    off: u64,
    size: u64,
    flags: u8,
}
fn res(b: &[u8]) -> Res {
    let v = le64(b, 0);
    Res { pack: v & ((1 << 56) - 1), flags: (v >> 56) as u8, off: le64(b, 8), size: le64(b, 16) }
}
#[derive(Clone)]
struct Vol {
    src: Source,
    comp: Comp,
    chunk: u32,
}
/// A blob: where it is and, for solid packs, its place inside.
#[derive(Clone, Copy)]
enum Loc {
    Plain(u16, Res),
    Solid(usize, u64, u64),
}
struct Solid {
    vol: u16,
    comp: Comp,
    chunk: u32,
    size: u64,
    /// (offset, packed size) of each chunk
    chunks: Vec<(u64, u32)>,
}
pub struct Wim {
    items: Vec<Entry>,
    hash: Vec<[u8; 20]>,
    vols: Vec<Vol>,
    blobs: HashMap<[u8; 20], Loc>,
    solids: Arc<Vec<Solid>>,
    props: Vec<(String, String)>,
    warn: Vec<String>,
    phys: u64,
}
fn unpack(c: Comp, bits: u32, b: &[u8], size: usize) -> Result<Vec<u8>> {
    if b.len() == size {
        return Ok(b.to_vec());
    }
    match c {
        Comp::None => data("WIM chunk"),
        Comp::Xpress => xpress_huff(b, size),
        Comp::Lzx => Lzx::new(bits, true)?.chunk(b, size, false),
        Comp::Lzms => lzms(b, size),
    }
}
struct ChunkRead {
    src: Source,
    comp: Comp,
    chunk: u32,
    chunks: Vec<(u64, u32)>,
    size: u64,
    i: usize,
    cur: Vec<u8>,
    at: usize,
}
impl Read for ChunkRead {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        while self.at == self.cur.len() {
            let Some(&(off, pk)) = self.chunks.get(self.i) else { return Ok(0) };
            let n = (self.size - self.i as u64 * self.chunk as u64).min(self.chunk as u64) as usize;
            let b = self.src.get(off, pk as usize)?;
            self.cur = unpack(self.comp, self.chunk.ilog2(), &b, n)?;
            self.at = 0;
            self.i += 1;
        }
        let n = o.len().min(self.cur.len() - self.at);
        o[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Wim {
    pub fn is(h: &[u8]) -> bool {
        h.starts_with(b"MSWIM\0\0\0") || h.starts_with(b"WLPWM\0\0\0")
    }
    fn vol(s: &Source) -> Result<(Vec<u8>, Vol)> {
        let h = s.get(0, 0xd0)?;
        if !Self::is(&h) {
            return Err(Error::NotArchive);
        }
        let fl = le32(&h, 0x10);
        let comp = if fl & 2 == 0 {
            Comp::None
        } else if fl & 0x20000 != 0 {
            Comp::Xpress
        } else if fl & 0x40000 != 0 {
            Comp::Lzx
        } else if fl & 0x80000 != 0 {
            Comp::Lzms
        } else {
            return unsup("WIM compression");
        };
        let mut chunk = le32(&h, 0x14);
        if chunk == 0 {
            chunk = 1 << 15;
        }
        if !chunk.is_power_of_two() || !(1 << 12..=1 << 28).contains(&chunk) {
            return unsup("WIM chunk size");
        }
        Ok((h, Vol { src: s.clone(), comp, chunk }))
    }
    pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
        let (h, v) = Self::vol(&src)?;
        let parts = le16(&h, 0x2a);
        let mut w = Wim { items: vec![], hash: vec![], vols: vec![v], blobs: HashMap::new(), solids: Arc::new(vec![]), props: vec![], warn: vec![], phys: src.len() };
        w.props.push(("Method".into(), format!("{:?}:{}", w.vols[0].comp, w.vols[0].chunk.ilog2())));
        let mut tables = vec![res(&h[0x30..])];
        let stem = o.name.rsplit_once('.').unwrap_or((&o.name, "swm"));
        for i in 2..=parts {
            let n = format!("{}{i}.{}", stem.0, stem.1);
            match (o.volumes)(&n) {
                Some(s) => {
                    let (h, v) = Self::vol(&s)?;
                    tables.push(res(&h[0x30..]));
                    w.vols.push(v);
                }
                None => {
                    w.warn.push(format!("Missing volume : {n}"));
                    break;
                }
            }
        }
        let images = le32(&h, 0x2c);
        let mut solids = Vec::new();
        let mut meta: Vec<Loc> = Vec::new();
        for (vi, t) in tables.iter().enumerate() {
            let b = w.read_all(Loc::Plain(vi as u16, *t))?;
            let mut run: Vec<usize> = vec![]; // solid packs in the current run
            let mut prev_solid = false;
            for e in b.chunks_exact(50) {
                let r = res(e);
                let hash: [u8; 20] = e[30..50].try_into().unwrap();
                if r.flags & 0x10 != 0 {
                    if !prev_solid {
                        run.clear();
                    }
                    prev_solid = true;
                    if r.size == 0x1_0000_0000 {
                        run.push(solids.len());
                        solids.push(Self::solid(&w.vols[vi].src, vi as u16, r)?);
                        continue;
                    }
                    // Position counts through all packs of the run.
                    let mut off = r.off;
                    let Some(&k) = run.iter().find(|k| {
                        if off < solids[**k].size {
                            return true;
                        }
                        off -= solids[**k].size;
                        false
                    }) else {
                        return data("WIM solid resource");
                    };
                    let l = Loc::Solid(k, off, r.pack);
                    if r.flags & 2 != 0 {
                        meta.push(l);
                    }
                    w.blobs.insert(hash, l);
                    continue;
                }
                prev_solid = false;
                let l = Loc::Plain(vi as u16, r);
                if r.flags & 2 != 0 {
                    meta.push(l);
                } else {
                    w.blobs.insert(hash, l);
                }
            }
        }
        w.solids = Arc::new(solids);
        w.props.push(("Images".into(), images.to_string()));
        for (i, m) in meta.iter().enumerate() {
            let b = w.read_all(*m)?;
            let pre = if meta.len() > 1 { format!("{}/", i + 1) } else { String::new() };
            if meta.len() > 1 {
                w.items.push(Entry::dir((i + 1).to_string()));
                w.hash.push([0; 20]);
            }
            let sec = le32(&b, 0) as usize;
            w.dir(&b, sec.max(8).next_multiple_of(8), &pre, 0)?;
        }
        Ok(Box::new(w))
    }
    fn solid(s: &Source, vol: u16, r: Res) -> Result<Solid> {
        let h = s.get(r.off, 16)?;
        let (size, chunk) = (le64(&h, 0), le32(&h, 8));
        let comp = match le32(&h, 12) {
            0 => Comp::None,
            1 => Comp::Xpress,
            2 => Comp::Lzx,
            3 => Comp::Lzms,
            _ => return unsup("WIM compression"),
        };
        if !chunk.is_power_of_two() || !(1 << 12..=1 << 28).contains(&chunk) {
            return data("WIM solid resource");
        }
        let n = size.div_ceil(chunk as u64) as usize;
        let t = s.get(r.off + 16, n.checked_mul(4).ok_or(Error::Data("WIM".into()))?)?;
        let mut p = r.off + 16 + n as u64 * 4;
        let chunks = t
            .chunks_exact(4)
            .map(|c| {
                let k = le32(c, 0);
                p += k as u64;
                (p - k as u64, k)
            })
            .collect();
        Ok(Solid { vol, comp, chunk, size, chunks })
    }
    fn blob(&self, l: Loc) -> Result<Rd> {
        match l {
            Loc::Plain(v, r) => {
                let v = &self.vols[v as usize];
                if r.flags & 4 == 0 {
                    return Ok(Box::new(Exact { r: v.src.reader(r.off, r.pack), left: r.size }));
                }
                let n = r.size.div_ceil(v.chunk as u64);
                if n == 0 {
                    return Ok(Box::new(io::empty()));
                }
                let w = if r.size > 0xffffffff { 8 } else { 4 };
                let t = v.src.get(r.off, ((n - 1) * w) as usize)?;
                let base = r.off + (n - 1) * w;
                let mut c = Vec::with_capacity(n as usize);
                let mut prev = 0u64;
                for i in 0..n as usize {
                    let next = if i + 1 == n as usize { r.pack.saturating_sub((n - 1) * w) } else if w == 8 { le64(&t, i * 8) } else { le32(&t, i * 4) as u64 };
                    let k = next.checked_sub(prev).filter(|k| *k <= v.chunk as u64).ok_or(Error::Data("WIM chunk table".into()))?;
                    c.push((base + prev, k as u32));
                    prev = next;
                }
                Ok(Box::new(ChunkRead { src: v.src.clone(), comp: v.comp, chunk: v.chunk, chunks: c, size: r.size, i: 0, cur: vec![], at: 0 }))
            }
            Loc::Solid(k, off, size) => {
                let s = &self.solids[k];
                let i = (off / s.chunk as u64) as usize;
                let mut r = ChunkRead { src: self.vols[s.vol as usize].src.clone(), comp: s.comp, chunk: s.chunk, chunks: s.chunks.clone(), size: s.size, i, cur: vec![], at: 0 };
                // Neighbouring blobs share chunks, so the last one is kept.
                let skip = (off % s.chunk as u64) as usize;
                if size > 0 {
                    r.cur = self.cached(k, i, &mut r)?;
                    r.i = i + 1;
                    r.at = skip.min(r.cur.len());
                }
                Ok(Box::new(Exact { r, left: size }))
            }
        }
    }
    fn cached(&self, k: usize, i: usize, r: &mut ChunkRead) -> Result<Vec<u8>> {
        type Slot = Option<(usize, usize, usize, Vec<u8>)>;
        static C: Mutex<Slot> = Mutex::new(None);
        let id = Arc::as_ptr(&self.solids) as usize;
        let mut c = C.lock().unwrap();
        if let Some(x) = c.as_ref().filter(|x| (x.0, x.1, x.2) == (id, k, i)) {
            return Ok(x.3.clone());
        }
        let &(off, pk) = r.chunks.get(i).ok_or(Error::Data("WIM solid resource".into()))?;
        let n = (r.size - i as u64 * r.chunk as u64).min(r.chunk as u64) as usize;
        let v = unpack(r.comp, r.chunk.ilog2(), &r.src.get(off, pk as usize)?, n)?;
        *c = Some((id, k, i, v.clone()));
        Ok(v)
    }
    fn read_all(&self, l: Loc) -> Result<Vec<u8>> {
        let n = match l {
            Loc::Plain(_, r) => r.size,
            Loc::Solid(_, _, n) => n,
        };
        if n > 1 << 30 {
            return data("WIM metadata");
        }
        slurp(&mut self.blob(l)?, n)
    }
    fn dir(&mut self, b: &[u8], mut p: usize, pre: &str, depth: usize) -> Result<()> {
        if depth > 256 {
            return data("WIM directory loop");
        }
        while p + 8 <= b.len() {
            let len = le64(b, p) as usize;
            if len == 0 {
                break;
            }
            if len < 102 || p.checked_add(len).map_or(true, |e| e > b.len()) || self.items.len() > 20_000_000 {
                return data("WIM directory");
            }
            let d = &b[p..p + len];
            let attr = le32(d, 8);
            let sub = le64(d, 16) as usize;
            let (streams, sn, fnl) = (le16(d, 96), le16(d, 98) as usize, le16(d, 100) as usize);
            let name = utf16le(d.get(102..102 + fnl).ok_or(Error::Data("WIM directory".into()))?);
            let mut e = Entry { path: format!("{pre}{name}"), ..Default::default() };
            e.ctime = Some(le64(d, 40));
            e.atime = Some(le64(d, 48));
            e.mtime = Some(le64(d, 56));
            e.attrib = Some(attr & 0x7fff);
            e.is_dir = attr & 0x10 != 0;
            let mut hash: [u8; 20] = d[64..84].try_into().unwrap();
            let _ = sn;
            p += len.next_multiple_of(8);
            let mut ads = Vec::new();
            for _ in 0..streams {
                let l = le64(b, p) as usize;
                if l < 38 || p.checked_add(l).map_or(true, |e| e > b.len()) {
                    return data("WIM streams");
                }
                let s = &b[p..p + l];
                let h: [u8; 20] = s[16..36].try_into().unwrap();
                let nl = le16(s, 36) as usize;
                if nl == 0 {
                    if h != [0; 20] {
                        hash = h;
                    }
                } else {
                    ads.push((utf16le(s.get(38..38 + nl).unwrap_or(b"")), h));
                }
                p += l.next_multiple_of(8);
            }
            let root = name.is_empty() && depth == 0;
            let path = e.path.clone();
            let size = |w: &Self, h: &[u8; 20]| match w.blobs.get(h) {
                Some(Loc::Plain(_, r)) => (r.size, r.pack),
                Some(Loc::Solid(_, _, n)) => (*n, 0),
                None => (0, 0),
            };
            if !root {
                let (s, k) = size(self, &hash);
                e.size = Some(if e.is_dir { 0 } else { s });
                e.packed = Some(if e.is_dir { 0 } else { k });
                if attr & ATTR_REPARSE != 0 && hash != [0; 20] {
                    if let Some(l) = self.blobs.get(&hash) {
                        if let Ok(b) = self.read_all(*l) {
                            e.symlink = reparse(&b, le32(d, 88));
                            if e.symlink.is_some() {
                                e.is_dir = false;
                            }
                        }
                    }
                }
                self.items.push(e.clone());
                self.hash.push(hash);
            }
            for (n, h) in ads {
                if root {
                    continue;
                }
                let (s, _) = size(self, &h);
                self.items.push(Entry { mtime: e.mtime, ..Entry::file(format!("{path}:{n}"), s) });
                self.hash.push(h);
            }
            if attr & 0x10 != 0 && attr & ATTR_REPARSE == 0 && sub != 0 {
                let np = if root { pre.to_string() } else { format!("{path}/") };
                self.dir(b, sub, &np, depth + 1)?;
            }
        }
        Ok(())
    }
}
/// Target of a symlink or junction from its reparse data.
pub fn reparse(b: &[u8], tag: u32) -> Option<String> {
    let base = match tag {
        0xa000000c => 12,
        0xa0000003 => 8,
        _ => return None,
    };
    let (so, sl, po, pl) = (le16(b, 0) as usize, le16(b, 2) as usize, le16(b, 4) as usize, le16(b, 6) as usize);
    let g = |o: usize, l: usize| b.get(base + o..base + o + l).map(utf16le);
    let mut s = g(po, pl).filter(|s| !s.is_empty()).or_else(|| g(so, sl))?;
    if let Some(r) = s.strip_prefix("\\??\\") {
        s = r.to_string();
    }
    Some(s.replace('\\', "/"))
}
struct ShaCheck {
    r: Rd,
    h: Sha1,
    want: Option<[u8; 20]>,
}
impl Read for ShaCheck {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.h.update(&b[..n]);
        if n == 0 && !b.is_empty() {
            if let Some(w) = self.want.take() {
                if self.h.clone().finalize()[..] != w {
                    return Err(Error::Crc.into());
                }
            }
        }
        Ok(n)
    }
}
impl Archive for Wim {
    arc_basics!("wim");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        Some(self.phys)
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let h = self.hash[i];
        if h == [0; 20] {
            return Ok(Box::new(io::empty()));
        }
        let l = *self.blobs.get(&h).ok_or(Error::Data("the data is missing from the WIM".into()))?;
        Ok(Box::new(ShaCheck { r: self.blob(l)?, h: Sha1::new(), want: Some(h) }))
    }
}

// -------------------------------------------------------------- writing

const CHUNK: usize = 1 << 15;
fn fs_len(p: &std::path::Path) -> u64 {
    std::fs::metadata(p).map_or(0, |m| m.len())
}
pub fn create(items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, prog: &mut dyn Progress) -> Result<()> {
    let base = w.stream_position()?;
    w.write_all(&[0; 0xd0])?;
    let mut blobs: Vec<([u8; 20], Res, u32)> = Vec::new();
    let mut idx: HashMap<[u8; 20], usize> = HashMap::new();
    let mut hashes = vec![[0u8; 20]; items.len()];
    let (mut files, mut dirs, mut total) = (0u64, 0u64, 0u64);
    let mut packed = false;
    for (i, it) in items.iter().enumerate() {
        if it.e.is_dir {
            dirs += 1;
            continue;
        }
        files += 1;
        prog.start(&it.e.path);
        let mut r = match open_src(&it.src, old) {
            Ok(r) => r,
            Err(e) => {
                prog.warn(&it.e.path, &e);
                continue;
            }
        };
        let off = w.stream_position()?;
        let mut h = Sha1::new();
        let mut n = 0u64;
        // Pieces of 32 KB; a list of their places stands before them.
        let guess = match &it.src {
            ItemSrc::File(p) => fs_len(p),
            _ => it.e.size.unwrap_or(0),
        };
        let pack = o.level > 0 && guess > 0;
        let wide = if guess > u32::MAX as u64 { 8 } else { 4 };
        let room = if pack { (guess.div_ceil(CHUNK as u64) - 1) * wide } else { 0 };
        if pack {
            io::copy(&mut io::repeat(0).take(room), w)?;
        }
        let mut list: Vec<u64> = vec![];
        let mut at = 0u64;
        let mut small = false;
        loop {
            let buf = read_chunk(&mut r, CHUNK * 64)?;
            if buf.is_empty() {
                break;
            }
            h.update(&buf);
            if pack {
                let c: Vec<&[u8]> = buf.chunks(CHUNK).collect();
                let z = super::write::each(&c, o.threads, |c| Ok(crate::codec::msft::xpress_pack(c, o.level)))?;
                for (c, z) in c.iter().zip(&z) {
                    list.push(at);
                    let d = z.as_deref().unwrap_or(c);
                    small |= z.is_some();
                    w.write_all(d)?;
                    at += d.len() as u64;
                }
            } else {
                w.write_all(&buf)?;
            }
            n += buf.len() as u64;
            prog.advance(buf.len() as u64)?;
        }
        let mut res = Res { pack: n, off: off - base, size: n, flags: 0 };
        if pack {
            if n != guess {
                return msg(format!("{}: changed while it was read", it.e.path));
            }
            let end = w.stream_position()?;
            w.seek(SeekFrom::Start(off))?;
            if small && at + room < n {
                for x in &list[1..] {
                    w.write_all(&x.to_le_bytes()[..wide as usize])?;
                }
                w.seek(SeekFrom::Start(end))?;
                res = Res { pack: at + room, off: off - base, size: n, flags: 4 };
            } else {
                // Nothing gained: once more, as it is.
                let mut r = open_src(&it.src, old)?;
                if io::copy(&mut r, w)? != n {
                    return msg(format!("{}: changed while it was read", it.e.path));
                }
            }
        }
        if n == 0 {
            continue;
        }
        total += n;
        let h: [u8; 20] = h.finalize().into();
        hashes[i] = h;
        if let Some(&k) = idx.get(&h) {
            // Same contents already stored: drop the copy just written.
            blobs[k].2 += 1;
            w.seek(SeekFrom::Start(off))?;
        } else {
            idx.insert(h, blobs.len());
            packed |= res.flags != 0;
            blobs.push((h, res, 1));
        }
    }
    // Directory tree -> metadata resource
    #[derive(Default)]
    struct Node {
        item: Option<usize>,
        kids: std::collections::BTreeMap<String, Node>,
    }
    let mut root = Node::default();
    for (i, it) in items.iter().enumerate() {
        let mut n = &mut root;
        for c in it.e.path.split('/').filter(|c| !c.is_empty()) {
            n = n.kids.entry(c.to_string()).or_default();
        }
        n.item = Some(i);
    }
    fn dentry(name: &str, n: &Node, items: &[NewItem], hashes: &[[u8; 20]]) -> Vec<u8> {
        let e = n.item.map(|i| &items[i].e);
        let u: Vec<u8> = name.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let dir = !n.kids.is_empty() || e.map_or(true, |e| e.is_dir);
        let mut d = vec![0u8; 102];
        let mut at = e.and_then(|e| e.attrib).unwrap_or(0) & 0x7fff;
        at = if dir { at & !0x20 | 0x10 } else { at & !0x10 };
        d[8..12].copy_from_slice(&if at == 0 { 0x80 } else { at }.to_le_bytes());
        d[12..16].copy_from_slice(&(!0u32).to_le_bytes());
        let m = e.and_then(|e| e.mtime).unwrap_or(0);
        d[40..48].copy_from_slice(&e.and_then(|e| e.ctime).unwrap_or(m).to_le_bytes());
        d[48..56].copy_from_slice(&e.and_then(|e| e.atime).unwrap_or(m).to_le_bytes());
        d[56..64].copy_from_slice(&m.to_le_bytes());
        if let (false, Some(i)) = (dir, n.item) {
            d[64..84].copy_from_slice(&hashes[i]);
        }
        d[100..102].copy_from_slice(&(u.len() as u16).to_le_bytes());
        d.extend(u);
        if !name.is_empty() {
            d.extend_from_slice(&[0, 0]);
        }
        while d.len() % 8 != 0 {
            d.push(0);
        }
        let l = d.len() as u64;
        d[..8].copy_from_slice(&l.to_le_bytes());
        d
    }
    fn emit(out: &mut Vec<u8>, at: usize, n: &Node, items: &[NewItem], hashes: &[[u8; 20]]) {
        // Children of one directory are contiguous, then their children.
        let p = out.len() as u64;
        out[at + 16..at + 24].copy_from_slice(&p.to_le_bytes());
        let mut subs = Vec::new();
        for (k, c) in &n.kids {
            let dir = !c.kids.is_empty() || c.item.map_or(true, |i| items[i].e.is_dir);
            if dir {
                subs.push((out.len(), c));
            }
            out.extend(dentry(k, c, items, hashes));
        }
        out.extend_from_slice(&[0; 8]);
        for (p, c) in subs {
            emit(out, p, c, items, hashes);
        }
    }
    let mut md = vec![8u8, 0, 0, 0, 0, 0, 0, 0];
    let at = md.len();
    md.extend(dentry("", &root, &items, &hashes));
    md.extend_from_slice(&[0; 8]);
    emit(&mut md, at, &root, &items, &hashes);
    let put = |w: &mut dyn WriteSeek, b: &[u8], flags: u8| -> Result<Res> {
        let off = w.stream_position()? - base;
        w.write_all(b)?;
        Ok(Res { pack: b.len() as u64, off, size: b.len() as u64, flags })
    };
    let mres = put(w, &md, 2)?;
    blobs.push((Sha1::digest(&md).into(), mres, 1));
    let rb = |r: &Res| {
        let mut v = (r.pack | (r.flags as u64) << 56).to_le_bytes().to_vec();
        v.extend_from_slice(&r.off.to_le_bytes());
        v.extend_from_slice(&r.size.to_le_bytes());
        v
    };
    let mut t = Vec::new();
    for (h, r, n) in &blobs {
        t.extend(rb(r));
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&n.to_le_bytes());
        t.extend_from_slice(h);
    }
    let tres = put(w, &t, 2)?;
    let now = crate::util::now();
    let xml = format!(
        "\u{feff}<WIM><TOTALBYTES>{}</TOTALBYTES><IMAGE INDEX=\"1\"><NAME>1</NAME><DIRCOUNT>{dirs}</DIRCOUNT><FILECOUNT>{files}</FILECOUNT><TOTALBYTES>{total}</TOTALBYTES><CREATIONTIME><HIGHPART>0x{:08X}</HIGHPART><LOWPART>0x{:08X}</LOWPART></CREATIONTIME></IMAGE></WIM>",
        tres.off + tres.pack,
        now >> 32,
        now as u32
    );
    let xb: Vec<u8> = xml.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let xres = put(w, &xb, 2)?;
    let end = w.stream_position()?;
    let mut h = b"MSWIM\0\0\0".to_vec();
    h.extend_from_slice(&0xd0u32.to_le_bytes());
    h.extend_from_slice(&0x10d00u32.to_le_bytes());
    // Compressed, with XPRESS, or neither.
    h.extend_from_slice(&if packed { 0x20002u32 } else { 0 }.to_le_bytes());
    h.extend_from_slice(&if packed { CHUNK as u32 } else { 0 }.to_le_bytes());
    let mut guid = [0u8; 16];
    crate::crypto::random(&mut guid)?;
    h.extend_from_slice(&guid);
    h.extend_from_slice(&[1, 0, 1, 0]);
    h.extend_from_slice(&1u32.to_le_bytes());
    h.extend(rb(&tres));
    h.extend(rb(&xres));
    h.extend(rb(&Res::default()));
    h.extend_from_slice(&[0; 4]);
    h.extend(rb(&Res::default()));
    h.resize(0xd0, 0);
    w.seek(SeekFrom::Start(base))?;
    w.write_all(&h)?;
    w.seek(SeekFrom::Start(end))?;
    w.flush()?;
    Ok(())
}
