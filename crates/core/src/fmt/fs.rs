//! File systems: SquashFS, CramFS, ext2/3/4, FAT, NTFS, HFS+.
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzh, lzma_dec::*, msft::lznt1, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

fn e<T>(s: &str) -> Result<T> {
    data(s)
}

// -------------------------------------------------------------- squashfs

pub fn is_squash(h: &[u8]) -> bool {
    [&b"hsqs"[..], b"sqsh", b"shsq", b"qshs"].iter().any(|m| h.starts_with(m)) && (1..=4).contains(&le16(h, 28).min(be16(h, 28)))
}
struct Sq {
    src: Source,
    comp: u16,
    bs: usize,
    /// Versions 1 to 3, which came in both byte orders.
    old: bool,
    be: bool,
    check: bool,
    frags: Vec<(u64, u32)>,
    cache: Mutex<Option<(u64, Arc<Vec<u8>>)>>,
}
impl Sq {
    fn unpack(&self, b: &[u8], max: usize) -> Result<Vec<u8>> {
        if self.old && b.len() > 5 && (b[0] == 0x5d || b[0] == 0 && b[1] == 0x5d) {
            // LZMA patches for old versions: with a normal header, or with
            // only a marker byte in front of the data.
            let std = |b: &[u8]| -> Result<Vec<u8>> {
                let n = Some(le64(b, 5)).filter(|x| *x != !0);
                let mut v = vec![];
                LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b.get(13..).unwrap_or(b"").to_vec()))), b, n)?.take(max as u64 + 1).read_to_end(&mut v)?;
                Ok(v)
            };
            for x in [b, &b[1..]] {
                if let Ok(v) = std(x) {
                    if v.len() <= max && !v.is_empty() {
                        return Ok(v);
                    }
                }
            }
            let mut v = vec![];
            LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b[1..].to_vec()))), &[0x5d, 0, 0, 0x80, 0], None)?.take(max as u64).read_to_end(&mut v)?;
            return Ok(v);
        }
        let c = || io::Cursor::new(b.to_vec());
        let mut v = Vec::new();
        let r: Rd = match self.comp {
            1 => Box::new(Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false)),
            2 => Box::new(LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b.get(13..).unwrap_or(b"").to_vec()))), b.get(..5).unwrap_or(b""), Some(le64(b, 5)).filter(|x| *x != !0))?),
            3 => return lzh::lzo1x(b, max),
            4 => Box::new(super::xz::XzReader::new(ByteIn::new(Box::new(c())))),
            5 => return lzh::lz4(b, max),
            6 => Box::new(ZstdDecoder::new(ByteIn::new(Box::new(c())))),
            x => return unsup(format!("SquashFS compression {x}")),
        };
        r.take(max as u64 + 1).read_to_end(&mut v)?;
        if v.len() > max {
            return e("SquashFS block");
        }
        Ok(v)
    }
    /// Metadata block: returns contents and the position after it.
    fn meta(&self, p: u64) -> Result<(Vec<u8>, u64)> {
        let h = self.src.get(p, 2)?;
        let h = if self.be { be16(&h, 0) } else { le16(&h, 0) };
        let mut n = (h & 0x7fff) as usize;
        if n == 0 {
            n = 0x8000;
        }
        // Checked images carry a marker byte before each block.
        let p = p + 2 + self.check as u64;
        let b = self.src.get(p, n)?;
        Ok((if h & 0x8000 != 0 { b } else { self.unpack(&b, 8192)? }, p + n as u64))
    }
    fn table(&self, from: u64, to: u64) -> Result<(Vec<u8>, HashMap<u64, usize>)> {
        let (mut v, mut m, mut p) = (vec![], HashMap::new(), from);
        while p < to {
            m.insert(p - from, v.len());
            let (b, n) = self.meta(p)?;
            v.extend(b);
            p = n;
        }
        m.insert(p - from, v.len());
        Ok((v, m))
    }
    fn data(&self, off: u64, w: u32, max: usize) -> Result<Vec<u8>> {
        let b = self.src.get(off, (w & 0xffffff) as usize)?;
        if w & 0x1000000 != 0 { Ok(b) } else { self.unpack(&b, max) }
    }
}
struct SqFile {
    fs: Arc<Sq>,
    size: u64,
    /// (file offset or None for a hole, size word)
    blocks: Vec<(u64, u32)>,
    frag: Option<(usize, usize)>,
}
/// Block devices made of compressed blocks share this cached reader.
pub trait Blocks: Send + Sync {
    fn block_size(&self) -> u64;
    fn len(&self) -> u64;
    fn load(&self, i: u64) -> Result<Vec<u8>>;
}
pub struct Cached<B> {
    pub b: B,
    #[allow(clippy::type_complexity)]
    cur: Mutex<Vec<(u64, Arc<Vec<u8>>)>>,
}
impl<B: Blocks + 'static> Cached<B> {
    pub fn new(b: B) -> Source {
        Arc::new(Cached { b, cur: Mutex::new(vec![]) })
    }
}
impl<B: Blocks> ReadAt for Cached<B> {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.b.len() || buf.is_empty() {
            return Ok(0);
        }
        let bs = self.b.block_size();
        let i = off / bs;
        let hit = self.cur.lock().unwrap().iter().find(|c| c.0 == i).map(|c| c.1.clone());
        let d = match hit {
            Some(d) => d,
            None => {
                let d = Arc::new(self.b.load(i)?);
                let mut c = self.cur.lock().unwrap();
                if c.len() >= 8 {
                    c.remove(0);
                }
                c.push((i, d.clone()));
                d
            }
        };
        let o = (off % bs) as usize;
        let n = buf.len().min(d.len().saturating_sub(o)).min((self.b.len() - off) as usize);
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf[..n].copy_from_slice(&d[o..o + n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.b.len()
    }
}
impl Blocks for SqFile {
    fn block_size(&self) -> u64 {
        self.fs.bs as u64
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let n = (self.size - i * self.fs.bs as u64).min(self.fs.bs as u64) as usize;
        if let Some(&(off, w)) = self.blocks.get(i as usize) {
            return if w & 0xffffff == 0 { Ok(vec![0; n]) } else { self.fs.data(off, w, self.fs.bs) };
        }
        let (f, o) = self.frag.ok_or(Error::Data("SquashFS file".into()))?;
        let &(off, w) = self.fs.frags.get(f).ok_or(Error::Data("SquashFS fragment".into()))?;
        let hit = self.fs.cache.lock().unwrap().as_ref().filter(|c| c.0 == off).map(|c| c.1.clone());
        let d = match hit {
            Some(d) => d,
            None => {
                let d = Arc::new(self.fs.data(off, w, self.fs.bs)?);
                *self.fs.cache.lock().unwrap() = Some((off, d.clone()));
                d
            }
        };
        Ok(d.get(o..o + n).ok_or(Error::Data("SquashFS fragment".into()))?.to_vec())
    }
}
pub fn open_squash(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 96)?;
    if !is_squash(&h) {
        return Err(Error::NotArchive);
    }
    if &h[..4] != b"hsqs" || le16(&h, 28) != 4 {
        return old_squash(src);
    }
    let bs = le32(&h, 12) as usize;
    if !bs.is_power_of_two() || bs > 1 << 20 {
        return e("SquashFS header");
    }
    let mut fs = Sq { src: src.clone(), comp: le16(&h, 20), bs, old: false, be: false, check: false, frags: vec![], cache: Mutex::new(None) };
    let (root, used) = (le64(&h, 32), le64(&h, 40));
    let (it, dt, ft) = (le64(&h, 64), le64(&h, 72), le64(&h, 80));
    let nf = le32(&h, 16) as usize;
    let mut dend = used;
    if nf > 0 && ft != !0 {
        let k = nf.div_ceil(512);
        let ptr = src.get(ft, k * 8)?;
        for i in 0..k {
            let (b, _) = fs.meta(le64(&ptr, i * 8))?;
            for f in b.chunks_exact(16) {
                fs.frags.push((le64(f, 0), le32(f, 8)));
            }
        }
        dend = le64(&ptr, 0);
    } else {
        for v in [le64(&h, 80), le64(&h, 88), le64(&h, 48)] {
            if v != !0 && v > dt {
                // Without fragments the next table's first block bounds it.
                dend = dend.min(v);
            }
        }
    }
    let (inodes, im) = fs.table(it, dt)?;
    // The directory table ends where the fragment blocks begin.
    let mut dirs = vec![];
    let mut dm = HashMap::new();
    let mut p = dt;
    while p < dend {
        dm.insert(p - dt, dirs.len());
        match fs.meta(p) {
            Ok((b, n)) => {
                dirs.extend(b);
                p = n;
            }
            Err(_) => break,
        }
    }
    // Owners; an image is readable without them.
    let mut ids = vec![];
    if let Ok(ptr) = src.get(le64(&h, 48), (le16(&h, 26) as usize).div_ceil(2048) * 8) {
        for c in ptr.chunks_exact(8) {
            let Ok((b, _)) = fs.meta(le64(c, 0)) else { break };
            ids.extend(b.chunks_exact(4).map(|c| le32(c, 0)));
        }
    }
    let fs = Arc::new(fs);
    let mut a = Ranges::new("SquashFS");
    if le64(&h, 56) != !0 {
        a.props.push(("Extended Attributes".into(), "+".into()));
    }
    a.props.push(("Method".into(), ["?", "ZLIB", "LZMA", "LZO", "XZ", "LZ4", "ZSTD"].get(fs.comp as usize).unwrap_or(&"?").to_string()));
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let ipos = |r: u64| im.get(&(r >> 16)).map(|b| b + (r & 0xffff) as usize).ok_or(Error::Data("SquashFS inode".into()));
    let mut stack = vec![(ipos(root)?, String::new(), 0)];
    while let Some((ip, path, depth)) = stack.pop() {
        let i = inodes.get(ip..).ok_or(Error::Data("SquashFS inode".into()))?;
        if i.len() < 32 || depth > 1000 {
            return e("SquashFS inode");
        }
        let ty = le16(i, 0);
        let mut en = Entry { path: path.clone(), mtime: Some(from_unix(le32(i, 8) as i64, 0)), ..Default::default() };
        let own = |o: usize| ids.get(le16(i, o) as usize).map_or(String::new(), |n| n.to_string());
        (en.user, en.group) = (own(4), own(6));
        let perm = le16(i, 2) as u32;
        let mode = |t: u32| Some(perm | t);
        match ty {
            1 | 8 => {
                let (blk, sz, off) = if ty == 1 { (le32(i, 16), le16(i, 24) as u32, le16(i, 26)) } else { (le32(i, 24), le32(i, 20), le16(i, 34)) };
                en.is_dir = true;
                en.mode = mode(0o040000);
                if !path.is_empty() {
                    a.add(en, None);
                }
                if sz <= 3 {
                    continue;
                }
                let st = dm.get(&(blk as u64)).ok_or(Error::Data("SquashFS directory".into()))? + off as usize;
                let d = dirs.get(st..st + sz as usize - 3).ok_or(Error::Data("SquashFS directory".into()))?;
                let mut p = 0;
                let mut subs = vec![];
                while p + 12 <= d.len() {
                    let (c, s) = (le32(d, p) + 1, le32(d, p + 4) as u64);
                    p += 12;
                    for _ in 0..c {
                        let n = le16(d, p + 6) as usize + 1;
                        let nm = text(d.get(p + 8..p + 8 + n).ok_or(Error::Data("SquashFS directory".into()))?);
                        let o = le16(d, p) as u64;
                        p += 8 + n;
                        subs.push((ipos(s << 16 | o)?, if path.is_empty() { nm } else { format!("{path}/{nm}") }, depth + 1));
                    }
                }
                if a.items.len() + subs.len() > 10_000_000 {
                    return e("SquashFS directory loop");
                }
                subs.reverse();
                stack.extend(subs);
            }
            2 | 9 => {
                let (st, size, fr, fo, bl) = if ty == 2 {
                    (le32(i, 16) as u64, le32(i, 28) as u64, le32(i, 20), le32(i, 24), 32)
                } else {
                    (le64(i, 16), le64(i, 24), le32(i, 44), le32(i, 48), 56)
                };
                let n = if fr == !0 { size.div_ceil(bs as u64) } else { size / bs as u64 } as usize;
                let l = i.get(bl..bl + n * 4).ok_or(Error::Data("SquashFS inode".into()))?;
                let mut p = st;
                let mut pk = 0;
                let blocks = l
                    .chunks_exact(4)
                    .map(|w| {
                        let w = le32(w, 0);
                        p += (w & 0xffffff) as u64;
                        pk += (w & 0xffffff) as u64;
                        (p - (w & 0xffffff) as u64, w)
                    })
                    .collect();
                en.size = Some(size);
                en.packed = Some(pk);
                en.mode = mode(0o100000);
                let f = SqFile { fs: fs.clone(), size, blocks, frag: if fr == !0 { None } else { Some((fr as usize, fo as usize)) } };
                a.add(en, Some(Cached::new(f)));
            }
            3 | 10 => {
                let n = le32(i, 20) as usize;
                en.symlink = Some(text(i.get(24..24 + n).ok_or(Error::Data("SquashFS inode".into()))?));
                en.mode = mode(0o120000);
                a.add(en, None);
            }
            _ => {
                en.mode = mode(match ty {
                    4 | 11 => 0o060000,
                    5 | 12 => 0o020000,
                    6 | 13 => 0o010000,
                    _ => 0o140000,
                });
                en.size = Some(0);
                a.add(en, None);
            }
        }
    }
    a.done()
}

/// Versions 1 to 3: packed inodes in either byte order.
fn old_squash(src: Source) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 0x77)?;
    let be = matches!(&h[..4], b"sqsh" | b"shsq") && be16(&h, 28) < 4;
    let g2 = |b: &[u8], o: usize| if be { be16(b, o) } else { le16(b, o) };
    let g4 = |b: &[u8], o: usize| if be { be32(b, o) } else { le32(b, o) };
    let g8 = |b: &[u8], o: usize| if be { be64(b, o) } else { le64(b, o) };
    let bad = |w: &str| Error::Data(format!("SquashFS {w}"));
    let ver = g2(&h, 28);
    if !(1..=3).contains(&ver) {
        return unsup(format!("SquashFS version {ver}"));
    }
    let v3 = ver == 3;
    let bs = if ver == 1 { g2(&h, 0x20) as usize } else { g4(&h, 0x33) as usize };
    if !bs.is_power_of_two() || !(4096..=1 << 20).contains(&bs) {
        return e("SquashFS header");
    }
    let lg = bs.trailing_zeros();
    let g = |a: usize, b: usize| if v3 { g8(&h, b) } else { g4(&h, a) as u64 };
    let (uids, it, dt) = (g(0xc, 0x47), g(0x14, 0x57), g(0x18, 0x5f));
    let gids = g(0x10, 0x4f);
    let ft = if ver == 1 { uids } else { g(0x3b, 0x67) };
    let nf = if ver == 1 { 0 } else { g4(&h, 0x37) as usize };
    let mut fs = Sq { src: src.clone(), comp: 1, bs, old: true, be, check: h[0x24] & 4 != 0, frags: vec![], cache: Mutex::new(None) };
    let mut dend = ft;
    if nf > 0 {
        let (es, ps) = if v3 { (16, 8) } else { (8, 4) };
        let k = nf.div_ceil(8192 / es);
        let ptr = src.get(ft, k * ps)?;
        for i in 0..k {
            let at = if v3 { g8(&ptr, i * 8) } else { g4(&ptr, i * 4) as u64 };
            if i == 0 {
                dend = at;
            }
            for f in fs.meta(at)?.0.chunks_exact(es) {
                fs.frags.push(if v3 { (g8(f, 0), g4(f, 8)) } else { (g4(f, 0) as u64, g4(f, 4)) });
            }
        }
    }
    if it >= dt || dt > dend || dend > src.len() {
        return e("SquashFS header");
    }
    let (inodes, im) = fs.table(it, dt)?;
    let (dirs, dm) = fs.table(dt, dend)?;
    let ids = |at: u64, n: u8| -> Vec<u32> { src.upto(at, n as usize * 4).unwrap_or_default().chunks_exact(4).map(|c| g4(c, 0)).collect() };
    let (uids, gids) = (ids(uids, h[0x25]), ids(gids, h[0x26]));
    let fs = Arc::new(fs);
    let mut a = Ranges::new("SquashFS");
    a.props.push(("Version".into(), format!("{ver}.{}", g2(&h, 30))));
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let ipos = |b: u64, o: u64| im.get(&b).map(|b| b + o as usize).ok_or(bad("inode"));
    let root = g8(&h, 0x2b);
    let mut stack = vec![(ipos(root >> 16 & 0xffff_ffff, root & 0xffff)?, String::new(), 0)];
    while let Some((ip, path, depth)) = stack.pop() {
        let mut i = inodes.get(ip..).ok_or(bad("inode"))?.to_vec();
        i.truncate(64);
        let short = i.len();
        i.resize(64, 0);
        if short < 4 || depth > 1000 {
            return Err(bad("inode"));
        }
        let t = g2(&i, 0) as u32;
        let (mut ty, perm) = if be { (t >> 12, t & 0xfff) } else { (t & 15, t >> 4) };
        let (mut u, gi) = if ver > 1 { (i[2] as usize, i[3] as usize) } else if be { ((i[2] >> 4) as usize, (i[2] & 15) as usize) } else { ((i[2] & 15) as usize, (i[2] >> 4) as usize) };
        if ver == 1 {
            if ty == 0 {
                ty = if be { i[3] >> 4 } else { i[3] & 15 } as u32;
            } else {
                u += (ty as usize - 1) / 5 * 16;
                ty = (ty - 1) % 5 + 1;
            }
        }
        // Where the time stamp of each kind sits.
        let mt = match (ver, ty) {
            (3, _) => Some(4),
            (2, 2) => Some(4),
            (2, 1) => Some(8),
            (2, 8) => Some(9),
            (1, 2) => Some(3),
            (1, 1) => Some(7),
            _ => None,
        };
        let mut en = Entry { path: path.clone(), mtime: mt.map(|o| from_unix(g4(&i, o) as i64, 0)), ..Default::default() };
        if let Some(u) = uids.get(u) {
            en.user = u.to_string();
        }
        en.group = if gi == if ver == 1 { 15 } else { 255 } { en.user.clone() } else { gids.get(gi).map_or(String::new(), |g| g.to_string()) };
        let mode = |t: u32| Some(perm | t);
        match ty {
            1 | 8 => {
                let long = ty == 8;
                let (so, bo) = match (ver, long) {
                    (1, _) => (3, 10),
                    (2, false) => (4, 11),
                    (2, true) => (4, 12),
                    (_, false) => (16, 20),
                    (_, true) => (16, 21),
                };
                let t = g4(&i, so);
                let (sz, off) = match (long, be) {
                    (false, true) => (t >> 13, t & 0x1fff),
                    (false, false) => (t & 0x7ffff, t >> 19),
                    (true, true) => (t >> 5, g2(&i, so + 3) as u32 & 0x1fff),
                    (true, false) => (t & 0x7ffffff, g2(&i, so + 3) as u32 >> 3),
                };
                let mut blk = g4(&i, bo);
                if !v3 {
                    blk = if be { blk & 0xffffff } else { blk >> 8 };
                }
                en.is_dir = true;
                en.mode = mode(0o040000);
                if !path.is_empty() {
                    a.add(en, None);
                }
                let sz = (sz as usize).saturating_sub(if v3 { 3 } else { 0 });
                if sz == 0 {
                    continue;
                }
                let st = dm.get(&(blk as u64)).ok_or(bad("directory"))? + off as usize;
                let d = dirs.get(st..st + sz).ok_or(bad("directory"))?;
                let (mut p, mut subs) = (0, vec![]);
                let hl = if v3 { 9 } else { 4 };
                while p + hl <= d.len() {
                    let c = d[p] as usize + 1;
                    let s = if v3 { g4(d, p + 1) } else if be { be32(d, p) & 0xffffff } else { le32(d, p) >> 8 };
                    p += hl;
                    for _ in 0..c {
                        let q = d.get(p..p + 3).ok_or(bad("directory"))?;
                        let o = if be { be16(q, 0) >> 3 } else { le16(q, 0) & 0x1fff };
                        let n = q[2] as usize + 1;
                        p += if v3 { 5 } else { 3 };
                        let nm = text(cstr(d.get(p..p + n).ok_or(bad("directory"))?));
                        p += n;
                        subs.push((ipos(s as u64, o as u64)?, if path.is_empty() { nm } else { format!("{path}/{nm}") }, depth + 1));
                    }
                }
                if a.items.len() + subs.len() > 10_000_000 {
                    return e("SquashFS directory loop");
                }
                subs.reverse();
                stack.extend(subs);
            }
            2 | 9 => {
                let (st, size, fr, fo, bl) = match (ver, ty) {
                    (1, _) => (g4(&i, 7) as u64, g4(&i, 11) as u64, !0, 0, 15),
                    (2, _) => (g4(&i, 8) as u64, g4(&i, 20) as u64, g4(&i, 12), g4(&i, 16), 24),
                    (_, 2) => (g8(&i, 12), g4(&i, 28) as u64, g4(&i, 20), g4(&i, 24), 32),
                    _ => (g8(&i, 16), g8(&i, 32), g4(&i, 24), g4(&i, 28), 40),
                };
                let n = if fr == !0 { size.div_ceil(bs as u64) } else { size >> lg } as usize;
                let w = if ver == 1 { 2 } else { 4 };
                let l = inodes.get(ip + bl..).and_then(|x| x.get(..n.checked_mul(w)?)).ok_or(bad("inode"))?;
                let (mut p, mut pk) = (st, 0);
                let blocks = l
                    .chunks_exact(w)
                    .map(|c| {
                        // Version 1 has 16-bit sizes with the flag on top.
                        let v = if w == 2 {
                            let v = g2(c, 0) as u32;
                            let k = v & 0x7fff;
                            (if k == 0 { 0x8000 } else { k }) | (v >> 15) << 24
                        } else {
                            g4(c, 0)
                        };
                        let k = (v & 0xffffff) as u64;
                        p += k;
                        pk += k;
                        (p - k, v)
                    })
                    .collect();
                en.size = Some(size);
                en.packed = Some(pk);
                en.mode = mode(0o100000);
                a.add(en, Some(Cached::new(SqFile { fs: fs.clone(), size, blocks, frag: (fr != !0).then_some((fr as usize, fo as usize)) })));
            }
            3 | 10 => {
                let o = [3, 4, 16][ver as usize - 1];
                let n = g2(&i, o) as usize;
                en.symlink = Some(text(inodes.get(ip + o + 2..ip + o + 2 + n).ok_or(bad("inode"))?));
                en.mode = mode(0o120000);
                a.add(en, None);
            }
            _ => {
                en.mode = mode(match ty {
                    4 | 11 => 0o060000,
                    5 | 12 => 0o020000,
                    6 | 13 => 0o010000,
                    _ => 0o140000,
                });
                en.size = Some(0);
                a.add(en, None);
            }
        }
    }
    a.done()
}

// ---------------------------------------------------------------- cramfs

pub fn is_cram(h: &[u8]) -> bool {
    le32(h, 0) == 0x28cd3d45 && h.get(16..32) == Some(b"Compressed ROMFS")
}
struct CramFile(Source, u64, u64);
impl Blocks for CramFile {
    fn block_size(&self) -> u64 {
        4096
    }
    fn len(&self) -> u64 {
        self.2
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let n = self.2.div_ceil(4096);
        let g = |k: u64| -> Result<u64> { Ok(le32(&self.0.get(self.1 + k * 4, 4)?, 0) as u64) };
        let st = if i == 0 { self.1 + n * 4 } else { g(i - 1)? };
        let en = g(i)?;
        let want = (self.2 - i * 4096).min(4096) as usize;
        if en <= st {
            return Ok(vec![0; want]);
        }
        if en - st > 1 << 14 {
            return e("CramFS block");
        }
        let b = self.0.get(st + 2, (en - st).saturating_sub(2) as usize)?;
        let mut v = vec![];
        Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b))), false).take(4096).read_to_end(&mut v)?;
        Ok(v)
    }
}
pub fn open_cram(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 76)?;
    if !is_cram(&h) {
        return Err(Error::NotArchive);
    }
    if h.len() < 76 {
        return e("CramFS header");
    }
    let mut a = Ranges::new("CramFS");
    let mut st = vec![(h[64..76].to_vec(), String::new())];
    let mut seen = HashSet::new();
    while let Some((i, path)) = st.pop() {
        let mode = le16(&i, 0) as u32;
        let size = (le32(&i, 4) & 0xffffff) as u64;
        let off = (le32(&i, 8) >> 6) as u64 * 4;
        let mut en = Entry::file(path.clone(), size);
        en.mode = Some(mode);
        match mode >> 12 {
            4 => {
                en.is_dir = true;
                en.size = Some(0);
                if !path.is_empty() {
                    a.add(en, None);
                }
                if size == 0 || !seen.insert(off) {
                    continue;
                }
                let d = src.get(off, size as usize)?;
                let mut p = 0;
                let mut subs = vec![];
                while p + 12 <= d.len() {
                    let n = (d[p + 8] & 63) as usize * 4;
                    let nm = text(cstr(d.get(p + 12..p + 12 + n).unwrap_or(b"")));
                    subs.push((d[p..p + 12].to_vec(), if path.is_empty() { nm } else { format!("{path}/{nm}") }));
                    p += 12 + n;
                }
                subs.reverse();
                st.extend(subs);
            }
            10 => {
                let mut v = vec![];
                CramFileRead(Cached::new(CramFile(src.clone(), off, size))).read_to_end(&mut v)?;
                en.symlink = Some(text(&v));
                a.add(en, None);
            }
            8 => a.add(en, Some(Cached::new(CramFile(src.clone(), off, size)))),
            _ => {
                en.size = Some(0);
                a.add(en, None);
            }
        }
    }
    a.done()
}
struct CramFileRead(Source);
impl CramFileRead {
    fn read_to_end(&mut self, v: &mut Vec<u8>) -> Result<()> {
        *v = self.0.get(0, self.0.len().min(1 << 16) as usize)?;
        Ok(())
    }
}

// ------------------------------------------------------------------- ext

pub fn is_ext(h: &[u8]) -> bool {
    le16(h, 1080) == 0xef53 && le32(h, 1048) <= 6
}
struct Ext {
    src: Source,
    bs: u64,
    ipg: u64,
    isz: u64,
    desc: Vec<u64>,
}
impl Ext {
    fn inode(&self, n: u64) -> Result<Vec<u8>> {
        let i = n.checked_sub(1).ok_or(Error::Data("ext inode".into()))?;
        let t = *self.desc.get((i / self.ipg) as usize).ok_or(Error::Data("ext inode".into()))?;
        Ok(self.src.get(t * self.bs + i % self.ipg * self.isz, self.isz as usize)?)
    }
    fn size(i: &[u8]) -> u64 {
        le32(i, 4) as u64 | (le32(i, 108) as u64) << 32
    }
    fn tree(&self, n: &[u8], out: &mut Vec<(u64, u64, Option<u64>)>, depth: u32) -> Result<()> {
        if le16(n, 0) != 0xf30a || depth > 6 {
            return e("ext extent tree");
        }
        let leaf = le16(n, 6) == 0;
        for k in 0..le16(n, 2) as usize {
            let x = n.get(12 + k * 12..24 + k * 12).ok_or(Error::Data("ext extent tree".into()))?;
            let lo = le32(x, 0) as u64;
            if leaf {
                let l = le16(x, 4) as u64;
                let ph = (le16(x, 6) as u64) << 32 | le32(x, 8) as u64;
                let (l, ph) = if l > 0x8000 { (l - 0x8000, None) } else { (l, Some(ph * self.bs)) };
                out.push((lo * self.bs, l * self.bs, ph));
            } else {
                let b = le32(x, 4) as u64 | (le16(x, 8) as u64) << 32;
                self.tree(&self.src.get(b * self.bs, self.bs as usize)?, out, depth + 1)?;
            }
        }
        Ok(())
    }
    fn indirect(&self, b: u64, lvl: u32, lo: &mut u64, end: u64, out: &mut Vec<(u64, u64, Option<u64>)>) -> Result<()> {
        if *lo >= end {
            return Ok(());
        }
        let per = self.bs / 4;
        if b == 0 {
            *lo += per.pow(lvl) * self.bs;
            return Ok(());
        }
        if lvl == 0 {
            match out.last_mut() {
                Some(l) if l.0 + l.1 == *lo && l.2 == Some(b * self.bs - l.1) => l.1 += self.bs,
                _ => out.push((*lo, self.bs, Some(b * self.bs))),
            }
            *lo += self.bs;
            return Ok(());
        }
        for c in self.src.get(b * self.bs, self.bs as usize)?.chunks_exact(4) {
            self.indirect(le32(c, 0) as u64, lvl - 1, lo, end, out)?;
        }
        Ok(())
    }
    fn data(&self, i: &[u8]) -> Result<Source> {
        let size = Self::size(i);
        let fl = le32(i, 32);
        if fl & 0x10000000 != 0 {
            // Inline: 60 bytes here, the rest in the "system.data" attribute.
            let mut v = i[40..100].to_vec();
            if size > 60 {
                let x = 128 + le16(i, 128) as usize;
                let mut p = x + 4;
                while p + 16 <= i.len() && i[p] != 0 {
                    let (nl, vo, vs) = (i[p] as usize, le16(i, p + 2) as usize, le32(i, p + 8) as usize);
                    if i[p + 1] == 7 && i.get(p + 16..p + 16 + nl) == Some(b"data") {
                        v.extend_from_slice(i.get(x + 4 + vo..x + 4 + vo + vs).unwrap_or(b""));
                    }
                    p += (16 + nl).next_multiple_of(4);
                }
            }
            // The nominal size may be larger; the rest reads as zeros.
            let n = v.len() as u64;
            return Ok(Extents::new(&(Arc::new(v) as Source), vec![(0, n.min(size), Some(0))], size));
        }
        let mut x = vec![];
        if fl & 0x80000 != 0 {
            self.tree(&i[40..100], &mut x, 0)?;
        } else {
            let mut lo = 0;
            for k in 0..12 {
                self.indirect(le32(i, 40 + k * 4) as u64, 0, &mut lo, size, &mut x)?;
                if le32(i, 40 + k * 4) == 0 {
                    // The zero case above moved a whole block already.
                }
            }
            for k in 0..3 {
                self.indirect(le32(i, 88 + k * 4) as u64, k as u32 + 1, &mut lo, size, &mut x)?;
            }
        }
        Ok(Extents::new(&self.src, x, size))
    }
}
pub fn open_ext(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let s = src.get(1024, 1024)?;
    if le16(&s, 56) != 0xef53 || le32(&s, 24) > 6 {
        return Err(Error::NotArchive);
    }
    let bs = 1024u64 << le32(&s, 24);
    let (inc, rev) = (le32(&s, 96), le32(&s, 76));
    if inc & !(2 | 4 | 0x10 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x2000 | 0x4000 | 0x8000 | 0x10000 | 0x20000) != 0 {
        return unsup("ext features");
    }
    let b64 = inc & 0x80 != 0;
    let dsz = if b64 { le16(&s, 254).max(32) as usize } else { 32 };
    let blocks = le32(&s, 4) as u64 | if b64 { (le32(&s, 336) as u64) << 32 } else { 0 };
    let (bpg, ipg) = (le32(&s, 32) as u64, le32(&s, 40) as u64);
    if bpg == 0 || ipg == 0 || blocks / bpg > 1 << 24 {
        return e("ext superblock");
    }
    let first = le32(&s, 20) as u64;
    let groups = (blocks - first.min(blocks)).div_ceil(bpg) as usize;
    let mut desc = Vec::new();
    let meta_bg = if inc & 0x10 != 0 { le32(&s, 260) as usize } else { usize::MAX };
    let per = bs as usize / dsz;
    if per == 0 {
        return e("ext superblock");
    }
    let mut g = 0;
    while g < groups {
        let k = g / per;
        let at = if k < meta_bg {
            (first + 1 + k as u64) * bs
        } else {
            // Descriptors sit at the start of their own meta group.
            let grp = (k * per) as u64;
            let has_super = grp == 0 || grp == 1 || [3u64, 5, 7].iter().any(|b| (1..20).any(|p| b.pow(p) == grp));
            (first + grp * bpg + has_super as u64) * bs
        };
        let b = src.get(at, bs as usize)?;
        for d in b.chunks_exact(dsz).take(groups - g) {
            desc.push(le32(d, 8) as u64 | if dsz >= 64 { (le32(d, 40) as u64) << 32 } else { 0 });
        }
        g += per;
    }
    let isz = if rev == 0 { 128 } else { le16(&s, 88) as u64 };
    if !(128..=bs).contains(&isz) {
        return e("ext superblock");
    }
    let x = Ext { src: src.clone(), bs, ipg, isz, desc };
    let mut a = Ranges::new("Ext");
    a.props.push(("Label".into(), text(cstr(&s[120..136]))));
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let mut st = vec![(2u64, String::new())];
    let mut seen = HashSet::new();
    let mut links: HashMap<u64, String> = HashMap::new();
    while let Some((n, path)) = st.pop() {
        let i = x.inode(n)?;
        let mode = le16(&i, 0) as u32;
        let size = Ext::size(&i);
        let xt = |o: usize, xo: usize| {
            let mut s = le32(&i, o) as i32 as i64;
            let mut ns = 0;
            if isz > 128 && 128 + le16(&i, 128) as usize >= xo + 4 {
                let v = le32(&i, xo);
                s += ((v & 3) as i64) << 32;
                ns = (v >> 2).min(999_999_999);
            }
            Some(from_unix(s, ns))
        };
        let mut en = Entry::file(path.clone(), size);
        en.mode = Some(mode);
        en.mtime = xt(16, 136);
        en.atime = xt(8, 140);
        en.ctime = xt(12, 132);
        match mode >> 12 {
            4 => {
                en.is_dir = true;
                en.size = Some(0);
                if !path.is_empty() {
                    a.add(en, None);
                }
                if !seen.insert(n) || size > 1 << 28 {
                    continue;
                }
                let inline = le32(&i, 32) & 0x10000000 != 0;
                let s = x.data(&i)?;
                let d = s.get(0, s.len() as usize)?;
                let mut subs = vec![];
                // Inline directories start with the parent's inode number.
                let parts: Vec<&[u8]> = if inline { vec![d.get(4..60).unwrap_or(b""), d.get(60..).unwrap_or(b"")] } else { d.chunks(bs as usize).collect() };
                for b in parts {
                    let mut p = 0;
                    while p + 8 <= b.len() {
                        let (ino, rl, nl) = (le32(b, p) as u64, le16(b, p + 4) as usize, b[p + 6] as usize);
                        if rl < 8 {
                            break;
                        }
                        let nm = b.get(p + 8..p + 8 + nl).unwrap_or(b"");
                        p += rl;
                        if ino == 0 || nm == b"." || nm == b".." || nm.is_empty() {
                            continue;
                        }
                        let nm = text(nm);
                        subs.push((ino, if path.is_empty() { nm } else { format!("{path}/{nm}") }));
                    }
                }
                subs.reverse();
                st.extend(subs);
            }
            10 => {
                let t = if size < 60 && le32(&i, 32) & 0x80000 == 0 { i[40..40 + size as usize].to_vec() } else { x.data(&i)?.get(0, size.min(65536) as usize)? };
                en.symlink = Some(text(&t));
                a.add(en, None);
            }
            8 => {
                if le16(&i, 26) > 1 {
                    if let Some(f) = links.get(&n) {
                        en.hardlink = Some(f.clone());
                    } else {
                        links.insert(n, path);
                    }
                }
                let d = x.data(&i)?;
                a.add(en, Some(d));
            }
            _ => {
                en.size = Some(0);
                a.add(en, None);
            }
        }
    }
    a.done()
}

// ------------------------------------------------------------------- fat

pub fn is_fat(h: &[u8]) -> bool {
    // Atari floppies have neither the PC jump nor the boot signature.
    let st = h.len() >= 512 && h[510..512] != [0x55, 0xaa] && (h[0] == 0x60 || h[0] == 0xe9 || h[0] == 0xeb) && le16(h, 11) == 512 && matches!(le16(h, 19), 320..=2880) && h[21] >= 0xf0;
    if h.len() < 512 || !st && (h[510..512] != [0x55, 0xaa] || !(h[0] == 0xeb || h[0] == 0xe9)) {
        return false;
    }
    let bps = le16(h, 11);
    matches!(bps, 512 | 1024 | 2048 | 4096) && h[13].is_power_of_two() && le16(h, 14) > 0 && (1..=2).contains(&h[16]) && (h[21] >= 0xf0) && (le16(h, 22) != 0 || le32(h, 36) != 0)
}
pub fn open_fat(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 512)?;
    if !is_fat(&h) {
        return Err(Error::NotArchive);
    }
    let bps = le16(&h, 11) as u64;
    let cs = bps * h[13] as u64;
    let fat = le16(&h, 14) as u64 * bps;
    let fsz = if le16(&h, 22) != 0 { le16(&h, 22) as u64 } else { le32(&h, 36) as u64 } * bps;
    let rents = le16(&h, 17) as u64;
    let total = if le16(&h, 19) != 0 { le16(&h, 19) as u64 } else { le32(&h, 32) as u64 } * bps;
    let rdir = fat + fsz * h[16] as u64;
    let dat = rdir + (rents * 32).next_multiple_of(bps);
    if dat > total || total > src.len().saturating_add(1 << 20) {
        return e("FAT header");
    }
    let n = (total - dat) / cs;
    let bits = if le16(&h, 22) == 0 { 32 } else if n < 4085 { 12 } else { 16 };
    let ft = src.get(fat, fsz.min((n + 2) * bits / 8 + 2) as usize)?;
    let next = |c: u64| -> u64 {
        let c = c as usize;
        match bits {
            12 => {
                let v = le16(&ft, c + c / 2) as u64;
                let v = if c & 1 == 1 { v >> 4 } else { v & 0xfff };
                if v >= 0xff7 { !0 } else { v }
            }
            16 => {
                let v = le16(&ft, c * 2) as u64;
                if v >= 0xfff7 { !0 } else { v }
            }
            _ => {
                let v = le32(&ft, c * 4) as u64 & 0xfffffff;
                if v >= 0xffffff7 { !0 } else { v }
            }
        }
    };
    let chain = |mut c: u64, size: Option<u64>| -> Result<Source> {
        let mut x: Vec<(u64, u64, Option<u64>)> = vec![];
        let mut lo = 0;
        while (2..n + 2).contains(&c) && size.map_or(true, |s| lo < s) {
            let p = dat + (c - 2) * cs;
            match x.last_mut() {
                Some(l) if l.2 == Some(p - l.1.min(p)) => l.1 += cs,
                _ => x.push((lo, cs, Some(p))),
            }
            lo += cs;
            if lo > (n + 2) * cs {
                return e("FAT cluster loop");
            }
            c = next(c);
        }
        if size.map_or(false, |s| lo < s) {
            return e("FAT cluster chain");
        }
        Ok(Extents::new(&src, x, size.unwrap_or(lo)))
    };
    let mut a = Ranges::new("FAT");
    a.props.push(("File System".into(), format!("FAT{bits}")));
    a.props.push(("Cluster Size".into(), cs.to_string()));
    let root = if bits == 32 { chain(le32(&h, 44) as u64, None)? } else { section(&src, rdir, rents * 32) };
    let mut st = vec![(root, String::new())];
    let mut seen = HashSet::new();
    while let Some((d, pre)) = st.pop() {
        let b = d.get(0, d.len().min(1 << 26) as usize)?;
        let mut lfn: Vec<(u8, Vec<u16>)> = vec![];
        let mut subs = vec![];
        for r in b.chunks_exact(32) {
            if r[0] == 0 {
                break;
            }
            if r[0] == 0xe5 {
                lfn.clear();
                continue;
            }
            if r[11] & 0x3f == 0xf {
                let u: Vec<u16> = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().map(|o| le16(r, *o)).collect();
                lfn.push((r[13], u));
                continue;
            }
            let sum = r[..11].iter().fold(0u8, |s, c| s.rotate_right(1).wrapping_add(*c));
            let long = if !lfn.is_empty() && lfn.iter().all(|l| l.0 == sum) {
                let u: Vec<u16> = lfn.iter().rev().flat_map(|l| l.1.iter().copied()).take_while(|c| *c != 0).collect();
                Some(String::from_utf16_lossy(&u))
            } else {
                None
            };
            lfn.clear();
            if r[11] & 8 != 0 {
                if pre.is_empty() {
                    a.props.push(("Label".into(), text(&r[..11]).trim().into()));
                }
                continue;
            }
            let mut s = r[..11].to_vec();
            if s[0] == 5 {
                s[0] = 0xe5;
            }
            let (mut nm, mut ex) = (cp437(&s[..8]).trim_end().to_string(), cp437(&s[8..]).trim_end().to_string());
            if r[12] & 8 != 0 {
                nm = nm.to_lowercase();
            }
            if r[12] & 16 != 0 {
                ex = ex.to_lowercase();
            }
            if nm == "." || nm == ".." {
                continue;
            }
            let name = long.unwrap_or(if ex.is_empty() { nm } else { format!("{nm}.{ex}") });
            let c = le16(r, 26) as u64 | if bits == 32 { (le16(r, 20) as u64) << 16 } else { 0 };
            let size = le32(r, 28) as u64;
            let mut en = Entry::file(format!("{pre}{name}"), size);
            en.attrib = Some(r[11] as u32);
            en.mtime = Some(from_dos((le16(r, 24) as u32) << 16 | le16(r, 22) as u32));
            en.ctime = Some(from_dos((le16(r, 16) as u32) << 16 | le16(r, 14) as u32) + r[13] as u64 * 100_000).filter(|t| *t > 1 << 40);
            if r[11] & 16 != 0 {
                en.is_dir = true;
                en.size = Some(0);
                if seen.insert(c) {
                    subs.push((chain(c, None)?, format!("{}/", en.path)));
                }
                a.add(en, None);
            } else {
                let d = if size == 0 { None } else { Some(chain(c, Some(size))?) };
                a.add(en, d);
            }
        }
        subs.reverse();
        st.extend(subs);
    }
    a.done()
}

// ------------------------------------------------------------------ ntfs

pub fn is_ntfs(h: &[u8]) -> bool {
    h.get(3..11) == Some(b"NTFS    ") && h.get(510..512) == Some(&[0x55, 0xaa])
}
struct NtComp {
    raw: Source,
    unit: u64,
    size: u64,
    /// Cluster runs of the attribute, to know how much of a unit is stored.
    runs: Vec<(u64, u64, Option<u64>)>,
}
impl Blocks for NtComp {
    fn block_size(&self) -> u64 {
        self.unit
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let (st, en) = (i * self.unit, (i + 1) * self.unit);
        let have: u64 = self.runs.iter().filter(|r| r.2.is_some()).map(|r| (r.0 + r.1).min(en).saturating_sub(r.0.max(st))).sum();
        if have == 0 {
            return Ok(vec![0; self.unit as usize]);
        }
        let b = self.raw.get(st, have as usize)?;
        if have == self.unit { Ok(b) } else { lznt1(&b, self.unit as usize) }
    }
}
/// Files packed by Windows itself ("compact /exe"): the data is in the stream
/// "WofCompressedData", a table of chunk ends followed by the chunks.
struct Wof {
    raw: Source,
    unit: u64,
    size: u64,
    lzx: bool,
}
impl Blocks for Wof {
    fn block_size(&self) -> u64 {
        self.unit
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let n = self.size.div_ceil(self.unit);
        let w = if self.size >> 32 != 0 { 8 } else { 4 };
        let end = |k: u64| -> Result<u64> {
            if k == n {
                return Ok(self.raw.len());
            }
            let b = if k == 0 { vec![0; 8] } else { self.raw.get((k - 1) * w, w as usize)? };
            let v = if w == 8 { le64(&b, 0) } else { le32(&b, 0) as u64 };
            v.checked_add((n - 1) * w).ok_or_else(|| bad("NTFS").into())
        };
        let (a, b) = (end(i)?, end(i + 1)?);
        let want = self.unit.min(self.size - i * self.unit) as usize;
        if b < a || b - a > want as u64 {
            return data("NTFS");
        }
        let d = self.raw.get(a, (b - a) as usize)?;
        if d.len() == want {
            Ok(d)
        } else if self.lzx {
            crate::codec::msft::Lzx::new(15, true)?.chunk(&d, want, false)
        } else {
            crate::codec::msft::xpress_huff(&d, want)
        }
    }
}
struct Attr {
    ty: u32,
    name: String,
    vcn: u64,
    res: Option<Vec<u8>>,
    runs: Vec<(u64, u64, Option<u64>)>, // in clusters
    size: u64,
    init: u64,
    cunit: u32,
    flags: u16,
}
fn fixup(b: &mut [u8], ss: usize) -> Result<()> {
    let (o, n) = (le16(b, 4) as usize, le16(b, 6) as usize);
    if n == 0 || o + n * 2 > b.len() || (n - 1) * ss > b.len() {
        return e("NTFS record");
    }
    for k in 1..n {
        let p = k * ss - 2;
        if b[p] != b[o] || b[p + 1] != b[o + 1] {
            return e("NTFS record");
        }
        b[p] = b[o + k * 2];
        b[p + 1] = b[o + k * 2 + 1];
    }
    Ok(())
}
fn attrs(b: &[u8]) -> Vec<Attr> {
    let mut v = vec![];
    let mut p = le16(b, 20) as usize;
    while p + 24 <= b.len() {
        let (ty, l) = (le32(b, p), le32(b, p + 4) as usize);
        if ty == !0 || l < 24 || p + l > b.len() {
            break;
        }
        let a = &b[p..p + l];
        p += l;
        let nl = a[9] as usize * 2;
        let no = le16(a, 10) as usize;
        let mut x = Attr { ty, name: utf16le(a.get(no..no + nl).unwrap_or(b"")), vcn: 0, res: None, runs: vec![], size: 0, init: 0, cunit: 0, flags: le16(a, 12) };
        if a[8] == 0 {
            let (n, o) = (le32(a, 16) as usize, le16(a, 20) as usize);
            x.res = a.get(o..o.saturating_add(n)).map(|r| r.to_vec());
            x.size = n as u64;
        } else {
            x.vcn = le64(a, 16);
            x.cunit = le16(a, 34) as u32;
            x.size = le64(a, 48);
            x.init = le64(a, 56);
            let mut r = le16(a, 32) as usize;
            let (mut vcn, mut lcn) = (x.vcn, 0i64);
            while let Some(&h) = a.get(r).filter(|h| **h != 0) {
                let (ln, on) = ((h & 15) as usize, (h >> 4) as usize);
                r += 1;
                let Some(d) = a.get(r..r + ln + on).filter(|_| ln <= 8 && on <= 8) else { break };
                r += ln + on;
                let n = d[..ln].iter().rev().fold(0u64, |s, c| s << 8 | *c as u64);
                let mut ph = None;
                if on > 0 {
                    let neg = d[ln + on - 1] & 0x80 != 0;
                    let o = d[ln..].iter().rev().fold(if neg { -1i64 } else { 0 }, |s, c| s << 8 | *c as i64);
                    lcn = lcn.wrapping_add(o);
                    ph = Some(lcn as u64);
                }
                x.runs.push((vcn, n, ph));
                vcn = vcn.saturating_add(n);
            }
        }
        v.push(x);
    }
    v
}
pub fn open_ntfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 512)?;
    if !is_ntfs(&h) {
        return Err(Error::NotArchive);
    }
    let ss = le16(&h, 11) as u64;
    let spc = if h[13] > 128 { 1u64 << (256 - h[13] as u32).min(31) } else { h[13] as u64 };
    let cs = ss * spc;
    let rs = (if h[64] as i8 > 0 { h[64] as u64 * cs } else { 1u64 << (-(h[64] as i8 as i32)).min(20) }) as usize;
    if !ss.is_power_of_two() || cs == 0 || cs > 1 << 21 || rs < 512 {
        return e("NTFS header");
    }
    let build = |v: Vec<Attr>| -> Result<(Option<Source>, u64, u64)> {
        // Pieces of one attribute, ordered by VCN.
        let mut v = v;
        v.sort_by_key(|a| a.vcn);
        let f = &v[0];
        if let Some(r) = &f.res {
            return Ok((Some(Arc::new(r.clone())), f.size, f.size));
        }
        let (size, init, cu, fl) = (f.size, f.init.min(f.size), f.cunit, f.flags);
        let runs: Vec<_> = v.iter().flat_map(|a| a.runs.iter()).map(|r| (r.0.saturating_mul(cs), r.1.saturating_mul(cs), r.2.map(|p| p.saturating_mul(cs)))).collect();
        let used = runs.iter().filter(|r| r.2.is_some()).map(|r| r.1).sum();
        if fl & 0x4000 != 0 {
            return Ok((None, size, used));
        }
        let raw = Extents::new(&src, runs.clone(), if cu > 0 { size.next_multiple_of(cs << cu) } else { size });
        let s = if cu > 0 && fl & 1 != 0 { Cached::new(NtComp { raw, unit: cs << cu, size, runs }) } else { raw };
        // Beyond the initialized size the file reads as zeros.
        let s = if init < size { Extents::new(&s, vec![(0, init, Some(0))], size) } else { s };
        Ok((Some(s), size, used))
    };
    let read = |s: &Source, n: u64| -> Result<Vec<u8>> {
        let mut b = s.get(n * rs as u64, rs)?;
        if &b[..4] != b"FILE" {
            return e("NTFS record");
        }
        fixup(&mut b, ss as usize)?;
        Ok(b)
    };
    // The MFT describes itself in record 0.
    let boot = section(&src, le64(&h, 48).saturating_mul(cs), rs as u64);
    let r0 = read(&boot, 0)?;
    let mut md: Vec<Attr> = attrs(&r0).into_iter().filter(|a| a.ty == 0x80).collect();
    if md.is_empty() {
        return e("NTFS MFT");
    }
    if let Some(l) = attrs(&r0).into_iter().find(|a| a.ty == 0x20) {
        let part = build(vec![md.remove(0)])?.0.unwrap();
        let lb = build(vec![l])?.0.unwrap();
        let lb = lb.get(0, lb.len().min(1 << 20) as usize)?;
        md = attrs(&r0).into_iter().filter(|a| a.ty == 0x80).collect();
        for r in alist(&lb).into_iter().filter(|r| r.0 == 0x80 && r.1 != 0) {
            md.extend(attrs(&read(&part, r.1)?).into_iter().filter(|a| a.ty == 0x80));
        }
    }
    let mft = build(md)?.0.ok_or(Error::Unsupported("encrypted MFT".into()))?;
    let count = mft.len() / rs as u64;
    if count > 1 << 28 {
        return e("NTFS MFT");
    }
    struct Rec {
        parent: u64,
        name: String,
        dir: bool,
        e: Entry,
        streams: Vec<(String, Option<Source>, u64, u64)>,
        links: Vec<(u64, String)>,
    }
    let mut recs: HashMap<u64, Rec> = HashMap::new();
    let mut order = vec![];
    for n in 0..count {
        let Ok(b) = read(&mft, n) else { continue };
        if le16(&b, 22) & 1 == 0 || le64(&b, 32) & 0xffffffffffff != 0 {
            continue; // free, or an extension of another record
        }
        let mut at = attrs(&b);
        if let Some(l) = at.iter().position(|a| a.ty == 0x20) {
            let l = at.remove(l);
            if let Ok((Some(lb), ..)) = build(vec![l]) {
                let lb = lb.get(0, lb.len().min(1 << 22) as usize)?;
                let mut more: Vec<u64> = alist(&lb).into_iter().map(|r| r.1).filter(|r| *r != n).collect();
                more.sort();
                more.dedup();
                for m in more {
                    if let Ok(b) = read(&mft, m) {
                        at.extend(attrs(&b));
                    }
                }
            }
        }
        let mut en = Entry::default();
        let mut names: Vec<(u8, u64, String)> = vec![];
        let mut data: Vec<(String, Vec<Attr>)> = vec![];
        let mut wof = None;
        for a in at {
            match (a.ty, &a.res) {
                // Reparse point of a file packed on its own (provider 2).
                (0xc0, Some(r)) if r.len() >= 24 && le32(r, 0) == 0x80000017 && le32(r, 12) == 2 => wof = Some(le32(r, 20)),
                (0x10, Some(r)) if r.len() >= 36 => {
                    en.ctime = Some(le64(r, 0));
                    en.mtime = Some(le64(r, 8));
                    en.atime = Some(le64(r, 24));
                    en.attrib = Some(le32(r, 32) & 0x7fff);
                }
                (0x30, Some(r)) if r.len() >= 66 => {
                    let k = r[64] as usize * 2;
                    names.push((r[65], le64(r, 0) & 0xffffffffffff, utf16le(r.get(66..66 + k).unwrap_or(b""))));
                }
                (0xc0, Some(r)) => en.symlink = super::wim::reparse(r.get(8..).unwrap_or(b""), le32(r, 0)),
                (0x80, _) => match data.iter_mut().find(|d| d.0 == a.name) {
                    Some(d) => d.1.push(a),
                    None => data.push((a.name.clone(), vec![a])),
                },
                _ => {}
            }
        }
        // Prefer long names; a DOS alias (type 2) only if nothing else.
        names.sort_by_key(|x| x.0 == 2);
        let Some(first) = names.first().cloned() else { continue };
        let links = names.iter().skip(1).filter(|x| x.0 != 2).map(|x| (x.1, x.2.clone())).collect();
        let mut streams: Vec<_> = data
            .into_iter()
            .map(|(k, v)| {
                let (s, z, u) = build(v).unwrap_or((None, 0, 0));
                (k, s, z, u)
            })
            .collect();
        if let Some(alg) = wof.filter(|x| *x < 4) {
            let raw = streams.iter().position(|s| s.0 == "WofCompressedData" && s.1.is_some());
            if let (Some(r), Some(m)) = (raw, streams.iter().position(|s| s.0.is_empty())) {
                let unit = [4096, 32768, 8192, 16384][alg as usize];
                streams[m].3 = streams[r].3;
                let (raw, size) = (streams[r].1.clone().unwrap(), streams[m].2);
                if size > 0 {
                    streams[m].1 = Some(Cached::new(Wof { raw, unit, size, lzx: alg == 1 }));
                }
                streams.remove(r);
            }
        }
        order.push(n);
        recs.insert(n, Rec { parent: first.1, name: first.2, dir: le16(&b, 22) & 2 != 0, e: en, streams, links });
    }
    let path = |mut p: u64, name: &str| -> String {
        let mut v = vec![name.to_string()];
        let mut hops = 0;
        while p != 5 {
            match recs.get(&p) {
                Some(r) if hops < 512 => {
                    v.push(r.name.clone());
                    p = r.parent;
                }
                _ => {
                    v.push("[UNKNOWN]".into());
                    break;
                }
            }
            hops += 1;
        }
        v.reverse();
        v.join("/")
    };
    let mut a = Ranges::new("NTFS");
    a.props.push(("Cluster Size".into(), cs.to_string()));
    for n in order {
        if n == 5 {
            continue;
        }
        let r = &recs[&n];
        let mut p = path(r.parent, &r.name);
        if n < 24 || p.starts_with("$Extend/") {
            p = format!("[SYSTEM]/{p}");
        }
        let main = r.streams.iter().find(|s| s.0.is_empty());
        let mut en = r.e.clone();
        en.path = p.clone();
        en.is_dir = r.dir;
        en.size = Some(main.map_or(0, |s| s.2));
        en.packed = Some(main.map_or(0, |s| s.3));
        if en.symlink.is_some() {
            en.is_dir = false;
        }
        en.encrypted = main.map_or(false, |s| s.1.is_none() && s.2 > 0);
        a.add(en.clone(), main.and_then(|s| s.1.clone()));
        for (lp, ln) in &r.links {
            let mut l = en.clone();
            l.path = path(*lp, ln);
            if n < 24 {
                l.path = format!("[SYSTEM]/{}", l.path);
            }
            l.hardlink = Some(p.clone());
            a.add(l, main.and_then(|s| s.1.clone()));
        }
        for s in r.streams.iter().filter(|s| !s.0.is_empty() && n >= 24) {
            let mut x = Entry::file(format!("{p}:{}", s.0), s.2);
            x.mtime = r.e.mtime;
            a.add(x, s.1.clone());
        }
    }
    a.done()
}
/// Entries of an attribute list: (type, record).
fn alist(b: &[u8]) -> Vec<(u32, u64)> {
    let mut v = vec![];
    let mut p = 0;
    while p + 26 <= b.len() {
        let l = le16(b, p + 4) as usize;
        if l < 26 {
            break;
        }
        v.push((le32(b, p), le64(b, p + 16) & 0xffffffffffff));
        p += l;
    }
    v
}

// ------------------------------------------------------------------ hfs+

pub fn is_hfs(h: &[u8]) -> bool {
    matches!(h.get(1024..1026), Some(b"H+" | b"HX")) && matches!(be16(h, 1026), 4 | 5)
}
const HFS_EPOCH: i64 = -2082844800;
struct HfsComp {
    kind: u32,
    raw: Source,
    size: u64,
    blocks: Vec<(u64, u32)>,
}
impl Blocks for HfsComp {
    fn block_size(&self) -> u64 {
        1 << 16
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let &(o, n) = self.blocks.get(i as usize).ok_or(Error::Data("HFS compressed block".into()))?;
        let want = (self.size - (i << 16)).min(1 << 16) as usize;
        hfs_unpack(self.kind, &self.raw.get(o, n as usize)?, want)
    }
}
fn hfs_unpack(kind: u32, b: &[u8], want: usize) -> Result<Vec<u8>> {
    let mark = match kind {
        3 | 4 => 0x0f,
        7 | 8 => 0x06,
        _ => 0xff,
    };
    if b.first().map_or(true, |c| if mark == 0x0f { c & 15 == 15 } else { *c == mark }) {
        return Ok(b.get(1..).unwrap_or(b"").to_vec());
    }
    let mut v = vec![];
    match kind {
        3 | 4 => {
            Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b[2..].to_vec()))), false).take(want as u64).read_to_end(&mut v)?;
        }
        7 | 8 | 11 | 12 => {
            let b = if kind < 9 {
                // LZVN without the LZFSE wrapper; add one.
                let mut w = b"bvxn".to_vec();
                w.extend_from_slice(&(want as u32).to_le_bytes());
                w.extend_from_slice(&(b.len() as u32).to_le_bytes());
                w.extend_from_slice(b);
                w.extend_from_slice(b"bvx$");
                w
            } else {
                b.to_vec()
            };
            lzfse_rust::decode_bytes(&b, &mut v).map_err(|_| Error::Data("LZFSE".into()))?;
        }
        _ => return unsup(format!("HFS compression {kind}")),
    }
    Ok(v)
}
pub fn open_hfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(1024, 512)?;
    if !matches!(&h[..2], b"H+" | b"HX") {
        return Err(Error::NotArchive);
    }
    let bs = be32(&h, 40) as u64;
    if !bs.is_power_of_two() || bs < 512 {
        return e("HFS header");
    }
    type Ext8 = Vec<(u64, u64)>; // (start block, count)
    let ext8 = |b: &[u8]| -> Ext8 { (0..8).map(|i| (be32(b, i * 8) as u64, be32(b, i * 8 + 4) as u64)).take_while(|x| x.1 > 0).collect() };
    let mk = |x: &Ext8, size: u64| -> Source {
        let mut lo = 0;
        let v = x
            .iter()
            .map(|(s, n)| {
                lo += n * bs;
                (lo - n * bs, n * bs, Some(s * bs))
            })
            .collect();
        Extents::new(&src, v, size)
    };
    // Leaf records of a B-tree as (key, data).
    let leaves = |t: &Source| -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        if t.len() == 0 {
            return Ok(vec![]);
        }
        let h = t.get(0, 512)?;
        let ns = be16(&h, 14 + 18) as u64;
        let mut n = be32(&h, 14 + 10) as u64;
        if !(512..=32768).contains(&ns) {
            return e("HFS B-tree");
        }
        let mut v = vec![];
        let mut left = t.len() / ns;
        while n != 0 && left > 0 {
            left -= 1;
            let b = t.get(n * ns, ns as usize)?;
            if b[8] != 0xff {
                return e("HFS B-tree");
            }
            for i in 0..be16(&b, 10) as usize {
                let o = |i: usize| be16(&b, ns as usize - 2 * (i + 1)) as usize;
                let (s, en) = (o(i), o(i + 1));
                let Some(r) = b.get(s..en) else { return e("HFS B-tree") };
                let k = be16(r, 0) as usize;
                let d = (2 + k).next_multiple_of(2);
                v.push((r.get(2..2 + k).unwrap_or(b"").to_vec(), r.get(d..).unwrap_or(b"").to_vec()));
            }
            n = be32(&b, 0) as u64;
        }
        Ok(v)
    };
    let fork = |b: &[u8]| (be64(b, 0), ext8(&b[16..]), be32(b, 12) as u64);
    let (es, ex, _) = fork(&h[192..]);
    let mut over: HashMap<(u32, u8), Vec<(u32, Ext8)>> = HashMap::new();
    for (k, d) in leaves(&mk(&ex, es))? {
        if k.len() >= 10 && d.len() >= 64 {
            over.entry((be32(&k, 2), k[0])).or_default().push((be32(&k, 6), ext8(&d)));
        }
    }
    let full = |b: &[u8], id: u32, kind: u8| -> (Source, u64, u64) {
        let (size, mut x, blocks) = fork(b);
        if x.iter().map(|x| x.1).sum::<u64>() < blocks {
            if let Some(o) = over.get(&(id, kind)) {
                let mut o: Vec<_> = o.iter().collect();
                o.sort_by_key(|o| o.0);
                x.extend(o.into_iter().flat_map(|o| o.1.iter().copied()));
            }
        }
        (mk(&x, size), size, blocks * bs)
    };
    // Compression info lives in the "com.apple.decmpfs" attribute.
    let mut cmp: HashMap<u32, Vec<u8>> = HashMap::new();
    if be64(&h, 352) > 0 {
        for (k, d) in leaves(&full(&h[352..], 8, 0).0)? {
            if k.len() > 12 && be32(&d, 0) == 0x10 && utf16be(&k[12..]).contains("com.apple.decmpfs") {
                cmp.insert(be32(&k, 2), d.get(16..16 + be32(&d, 12) as usize).unwrap_or(b"").to_vec());
            }
        }
    }
    let mut dirs: HashMap<u32, (u32, String)> = HashMap::new();
    let cat = leaves(&full(&h[272..], 4, 0).0)?;
    let mut recs = vec![];
    for (k, d) in &cat {
        if k.len() < 6 || d.len() < 2 {
            continue;
        }
        let parent = be32(k, 0);
        let name = utf16be(k.get(6..6 + be16(k, 4) as usize * 2).unwrap_or(b"")).replace('/', ":").replace('\0', "");
        match be16(d, 0) {
            1 if d.len() >= 88 => {
                dirs.insert(be32(d, 8), (parent, name.clone()));
                recs.push((parent, name, d));
            }
            2 if d.len() >= 248 => recs.push((parent, name, d)),
            _ => {}
        }
    }
    let path = |mut p: u32, name: &str| {
        let mut v = vec![name.to_string()];
        let mut hops = 0;
        while p > 2 && hops < 1000 {
            let Some(d) = dirs.get(&p) else { break };
            v.push(d.1.clone());
            p = d.0;
            hops += 1;
        }
        v.reverse();
        v.join("/")
    };
    // Hard links point at "iNode<n>" files in a hidden directory.
    let hidden = dirs.iter().find(|d| d.1 .1.contains("HFS+ Private Data") && d.1 .0 == 2).map(|d| *d.0);
    let inodes: HashMap<String, &Vec<u8>> = recs.iter().filter(|r| Some(r.0) == hidden).map(|r| (r.1.clone(), r.2)).collect();
    let mut a = Ranges::new("HFS");
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let t = |v: u32| if v == 0 { None } else { Some(from_unix(v as i64 + HFS_EPOCH, 0)) };
    for (parent, name, d) in &recs {
        if *parent == 1 || Some(*parent) == hidden {
            continue;
        }
        let mut d: &[u8] = d;
        let mut en = Entry { path: path(*parent, name), ..Default::default() };
        if be16(d, 0) == 2 && &d[48..56] == b"hlnkhfs+" {
            if let Some(i) = inodes.get(&format!("iNode{}", be32(d, 44))) {
                d = i;
            }
        }
        en.mode = Some(be16(d, 42) as u32).filter(|m| *m != 0);
        en.ctime = t(be32(d, 12));
        en.mtime = t(be32(d, 16));
        en.atime = t(be32(d, 24));
        if be16(d, 0) == 1 {
            en.is_dir = true;
            if !en.path.contains("HFS+ Private") {
                a.add(en, None);
            }
            continue;
        }
        let id = be32(d, 8);
        let (s, size, used) = full(&d[88..], id, 0);
        en.size = Some(size);
        en.packed = Some(used);
        if en.mode.map_or(false, |m| m >> 12 == 10) {
            en.symlink = Some(text(&s.get(0, size.min(65536) as usize)?));
            a.add(en, None);
            continue;
        }
        let (rs, rsize, rused) = full(&d[168..], id, 0xff);
        let base = en.clone();
        if d[41] & 0x20 != 0 && cmp.contains_key(&id) {
            let c = &cmp[&id];
            let (kind, n) = (le32(c, 4), le64(c, 8));
            en.size = Some(n);
            en.packed = Some(rused);
            en.method = match kind {
                3 | 4 => "ZLIB",
                7 | 8 => "LZVN",
                11 | 12 => "LZFSE",
                _ => "decmpfs",
            }
            .into();
            let s = if kind & 1 == 1 {
                hfs_unpack(kind, &c[16..], n as usize).ok().map(|v| Arc::new(v) as Source)
            } else {
                let mut bl = vec![];
                if kind == 4 {
                    // A resource fork whose data starts with a block table.
                    let o = be32(&rs.get(0, 4)?, 0) as u64 + 4;
                    let k = le32(&rs.get(o, 4)?, 0) as usize;
                    for c in rs.get(o + 4, k.min(1 << 24) * 8)?.chunks_exact(8) {
                        bl.push((o + le32(c, 0) as u64, le32(c, 4)));
                    }
                } else {
                    let k = n.div_ceil(1 << 16) as usize;
                    let t = rs.get(0, (k + 1) * 4)?;
                    for i in 0..k {
                        bl.push((le32(&t, i * 4) as u64, le32(&t, i * 4 + 4).saturating_sub(le32(&t, i * 4))));
                    }
                }
                Some(Cached::new(HfsComp { kind, raw: rs, size: n, blocks: bl }))
            };
            a.add(en, s);
            continue;
        }
        a.add(en, Some(s));
        if rsize > 0 {
            let mut r = base;
            r.path += ":rsrc";
            r.size = Some(rsize);
            r.packed = Some(rused);
            a.add(r, Some(rs));
        }
    }
    a.done()
}
