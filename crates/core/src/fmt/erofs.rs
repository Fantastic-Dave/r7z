//! EROFS, the read-only file system of Android and container images.
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzma_dec::LzmaDecoder, zstd};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashSet;
use std::io::{self, Read};
use std::sync::{Arc, Mutex, OnceLock};

fn bad() -> Error {
    Error::Data("EROFS".into())
}
struct Fs {
    src: Source,
    bs: u64,
    meta: u64,
    time: i64,
    big: bool,
    dict: u32,
    packed: u64,
    /// The file that holds the ends of other files.
    frags: OnceLock<Option<Source>>,
}
struct Inode {
    mode: u32,
    size: u64,
    layout: u16,
    addr: u32,
    after: u64,
    time: (i64, u32),
    ino: u32,
    links: u32,
    ids: (u32, u32),
}
pub fn open(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let b = src.get(1024, 128)?;
    if le32(&b, 0) != 0xe0f5e1e2 || !(9..=16).contains(&b[12]) {
        return Err(Error::NotArchive);
    }
    let bs = 1u64 << b[12];
    let incompat = le32(&b, 80);
    let mut dict = 0;
    if incompat & 2 != 0 {
        let mut p = 1024 + 128 + 16 * b[13] as u64;
        for alg in (0..16).filter(|i| le16(&b, 84) >> i & 1 != 0) {
            let l = le16(&src.get(p, 2)?, 0) as u64;
            if alg == 1 && l >= 4 {
                dict = le32(&src.get(p + 2, 4)?, 0);
            }
            p += 2 + l;
        }
    }
    let fs = Arc::new(Fs {
        bs,
        meta: le32(&b, 40) as u64 * bs,
        time: le64(&b, 24) as i64,
        big: incompat & 2 != 0,
        dict,
        packed: if incompat & 0x20 != 0 { le64(&b, 96) } else { 0 },
        frags: OnceLock::new(),
        src,
    });
    let mut a = Ranges::new("EROFS");
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let v = text(cstr(&b[64..80]));
    if !v.is_empty() {
        a.props.push(("Volume Name".into(), v));
    }
    let mut dirs = vec![(le16(&b, 14) as u64, String::new())];
    let mut seen = HashSet::from([dirs[0].0]);
    let mut first = std::collections::HashMap::new();
    let mut n = 0;
    while let Some((nid, pre)) = dirs.pop() {
        let d = fs.inode(nid)?;
        if d.mode >> 12 != 4 {
            return Err(bad());
        }
        check_mem(d.size)?;
        if d.size > 1 << 28 {
            return Err(bad());
        }
        let raw = fs.data(&d)?.get(0, d.size as usize)?;
        let mut subs = vec![];
        for k in raw.chunks(bs as usize) {
            for (name, id) in names(k)? {
                n += 1;
                if n > 10_000_000 {
                    return Err(bad());
                }
                let i = fs.inode(id)?;
                let mut e = Entry::file(format!("{pre}{name}"), i.size);
                e.mode = Some(i.mode);
                e.mtime = Some(from_unix(i.time.0, i.time.1));
                e.user = i.ids.0.to_string();
                e.group = i.ids.1.to_string();
                match i.mode >> 12 {
                    4 => {
                        e.is_dir = true;
                        e.size = Some(0);
                        if seen.insert(id) {
                            subs.push((id, format!("{}/", e.path)));
                        }
                        a.add(e, None);
                    }
                    10 => {
                        if i.size > 65536 {
                            return Err(bad());
                        }
                        e.symlink = Some(text(&fs.data(&i)?.get(0, i.size as usize)?));
                        a.add(e, None);
                    }
                    8 => {
                        if i.links > 1 {
                            match first.entry(i.ino) {
                                std::collections::hash_map::Entry::Occupied(o) => e.hardlink = Some(String::clone(o.get())),
                                std::collections::hash_map::Entry::Vacant(v) => {
                                    v.insert(e.path.clone());
                                }
                            }
                        }
                        let s = if i.size == 0 { None } else { Some(Arc::new(Lazy { fs: fs.clone(), size: i.size, i, d: OnceLock::new() }) as Source) };
                        a.add(e, s);
                    }
                    _ => {
                        e.size = Some(0);
                        a.add(e, None);
                    }
                }
            }
        }
        subs.reverse();
        dirs.extend(subs);
        if dirs.iter().rev().take(1).any(|d| d.1.len() > 1 << 16) {
            return Err(bad());
        }
    }
    a.done()
}
fn names(b: &[u8]) -> Result<Vec<(String, u64)>> {
    if b.len() < 12 {
        return Err(bad());
    }
    let first = le16(b, 8) as usize;
    if first == 0 || first % 12 != 0 || first > b.len() {
        return Err(bad());
    }
    let mut v = vec![];
    for i in 0..first / 12 {
        let at = le16(b, i * 12 + 8) as usize;
        let end = if i + 1 < first / 12 { le16(b, i * 12 + 20) as usize } else { b.len() };
        let n = cstr(b.get(at..end).ok_or_else(bad)?);
        if n != b"." && n != b".." && !n.is_empty() {
            v.push((text(n).replace('/', "_"), le64(b, i * 12)));
        }
    }
    Ok(v)
}
/// The map of a file is only read when the file is.
struct Lazy {
    fs: Arc<Fs>,
    i: Inode,
    size: u64,
    d: OnceLock<std::result::Result<Source, String>>,
}
impl ReadAt for Lazy {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self.d.get_or_init(|| self.fs.data(&self.i).map_err(|e| e.to_string())) {
            Ok(s) => s.read_at(off, buf),
            Err(e) => Err(Error::Data(e.clone()).into()),
        }
    }
    fn len(&self) -> u64 {
        self.size
    }
}
impl Fs {
    fn inode(&self, nid: u64) -> Result<Inode> {
        let at = nid.checked_mul(32).and_then(|x| x.checked_add(self.meta)).filter(|x| *x < self.src.len()).ok_or_else(bad)?;
        let h = self.src.get(at, 32)?;
        let f = le16(&h, 0);
        let x = le16(&h, 2) as u64;
        let xattr = if x == 0 { 0 } else { 12 + (x - 1) * 4 };
        let mut i = Inode {
            mode: le16(&h, 4) as u32,
            size: le32(&h, 8) as u64,
            layout: f >> 1 & 7,
            addr: le32(&h, 16),
            after: at + 32 + xattr,
            time: (self.time, 0),
            ino: le32(&h, 20),
            links: le16(&h, 6) as u32,
            ids: (le16(&h, 24) as u32, le16(&h, 26) as u32),
        };
        if f & 1 != 0 {
            let h = self.src.get(at, 64)?;
            i.size = le64(&h, 8);
            i.ids = (le32(&h, 24), le32(&h, 28));
            i.time = (le64(&h, 32) as i64, le32(&h, 40));
            i.links = le32(&h, 44);
            i.after += 32;
        }
        Ok(i)
    }
    fn data(self: &Arc<Self>, i: &Inode) -> Result<Source> {
        let (src, bs) = (&self.src, self.bs);
        if i.size >> 52 != 0 {
            return Err(bad());
        }
        match i.layout {
            0 | 2 => {
                let whole = if i.layout == 2 { i.size / bs * bs } else { i.size };
                let mut v = vec![];
                if whole > 0 {
                    v.push((0, whole, Some(i.addr as u64 * bs)));
                }
                if whole < i.size {
                    v.push((whole, i.size - whole, Some(i.after)));
                }
                Ok(Extents::new(src, v, i.size))
            }
            4 => {
                let f = i.addr as u16;
                let cs = bs << (f & 31);
                let u = if f & 32 != 0 { 8 } else { 4 };
                let n = i.size.div_ceil(cs);
                if n * u > src.len() {
                    return Err(bad());
                }
                let m = src.get(i.after.next_multiple_of(u), (n * u) as usize)?;
                let mut v: Vec<(u64, u64, Option<u64>)> = vec![];
                for (k, c) in m.chunks(u as usize).enumerate() {
                    let at = le32(c, u as usize - 4);
                    if u == 8 && le16(c, 2) != 0 && at != !0 {
                        return unsup("EROFS data on another device");
                    }
                    let lo = k as u64 * cs;
                    v.push((lo, cs.min(i.size - lo), (at != !0).then(|| at as u64 * bs)));
                }
                Ok(Extents::new(src, v, i.size))
            }
            1 | 3 => self.packed(i),
            _ => unsup("EROFS data layout"),
        }
    }
    fn fragments(self: &Arc<Self>) -> Result<Source> {
        if self.packed == 0 {
            return Err(bad());
        }
        let load = || {
            let i = self.inode(self.packed).ok()?;
            // The packed file cannot itself have its end in the packed file.
            if matches!(i.layout, 1 | 3) {
                let h = self.src.get(i.after.next_multiple_of(8), 8).ok()?;
                if h[7] & 0x80 != 0 || le16(&h, 4) & 0x20 != 0 {
                    return None;
                }
            }
            self.data(&i).ok()
        };
        self.frags.get_or_init(load).clone().ok_or_else(bad)
    }
    fn packed(self: &Arc<Self>, i: &Inode) -> Result<Source> {
        let (src, bs) = (&self.src, self.bs);
        let pos = i.after.next_multiple_of(8);
        let h = src.get(pos, 8)?;
        if h[7] & 0x80 != 0 {
            // All of it is in the packed file.
            let at = le64(&h, 0) & !(1 << 63);
            let f = self.fragments()?;
            if at.checked_add(i.size).is_none_or(|x| x > f.len()) {
                return Err(bad());
            }
            return Ok(section(&f, at, i.size));
        }
        let (idata, advise, algo) = (le16(&h, 2) as u64, le16(&h, 4), [h[6] & 15, h[6] >> 4]);
        let lb = bs.trailing_zeros() + (h[7] & 7) as u32;
        let compact = i.layout == 3;
        if !compact && advise & 1 != 0 {
            return unsup("EROFS extent records");
        }
        let big = advise & 6 != 0;
        if big && !self.big || lb > 24 {
            return Err(bad());
        }
        let total = i.size.div_ceil(1 << lb);
        // An index entry takes two bytes at least.
        if total * 2 > src.len() {
            return Err(bad());
        }
        let base = pos + if compact { 8 } else { 16 };
        let mut v: Vec<Ext> = vec![];
        let end = if compact { self.compact(base, total, lb, advise, &mut v)? } else { self.full(base, total, lb, big, &mut v)? };
        // Past the end there can be one more, marking it.
        while v.last().is_some_and(|x| x.at >= i.size) {
            v.pop();
        }
        if v.first().is_none_or(|x| x.at != 0) || v.windows(2).any(|w| w[0].at >= w[1].at) {
            return Err(bad());
        }
        for e in &mut v {
            e.algo = algo[(e.kind == 3) as usize];
            if if e.kind == 1 { advise & 2 == 0 } else { advise & 4 == 0 } {
                e.blocks = 1;
            }
            e.pa *= bs;
            e.plen = e.blocks * bs;
        }
        let l = v.last_mut().unwrap();
        if advise & 0x20 != 0 {
            l.kind = FRAG;
            l.pa = le32(&h, 0) as u64 | if compact { 0 } else { (l.raw as u64) << 32 };
            self.fragments()?;
        } else if advise & 8 != 0 && idata != 0 {
            // The last piece lies behind the index.
            (l.pa, l.plen, l.tail, l.hole) = (end, idata, true, false);
        }
        Ok(Arc::new(ZFile { fs: self.clone(), v, size: i.size, interlaced: advise & 16 != 0, cur: Mutex::new((usize::MAX, Arc::new(vec![]))) }))
    }
    fn full(&self, base: u64, total: u64, lb: u32, big: bool, v: &mut Vec<Ext>) -> Result<u64> {
        let b = self.src.get(base, total as usize * 8)?;
        for (l, e) in b.chunks(8).enumerate() {
            let kind = (le16(e, 0) & 3) as u8;
            if kind == 2 {
                let d = le16(e, 4) as u64;
                if d & 0x800 != 0 && big {
                    let n = v.last_mut().ok_or_else(bad)?;
                    n.blocks = d & 0x7ff;
                }
                continue;
            }
            v.push(Ext::new(((l as u64) << lb) + le16(e, 2) as u64, kind, le32(e, 4)));
        }
        Ok(base + total * 8)
    }
    /// Entries packed by two or sixteen, with one block number per pack.
    fn compact(&self, base: u64, total: u64, lb: u32, advise: u16, v: &mut Vec<Ext>) -> Result<u64> {
        let big = advise & 6 != 0;
        let a4 = ((32 - base % 32) / 4 & 7).min(total);
        let a2 = if advise & 1 != 0 { (total - a4) / 16 * 16 } else { 0 };
        let (mut pos, mut l) = (base, 0);
        while l < total {
            let two = l >= a4 && l < a4 + a2;
            let (cnt, len) = if two { (16usize, 32usize) } else { (2, 8) };
            if two && lb > 12 || pos % len as u64 != 0 && two {
                return Err(bad());
            }
            // The first pack may begin before the index does.
            let start = pos / len as u64 * len as u64;
            let skip = (pos - start) as usize / (if two { 2 } else { 4 });
            let mut b = self.src.get(start, len)?;
            let pb = le32(&b, len - 4) as u64;
            b.extend_from_slice(&[0; 4]);
            let (bits, lo) = ((len - 4) * 8 / cnt, lb.max(12));
            let ent = |k: usize| {
                let w = le32(&b, k * bits / 8) >> (k * bits % 8);
                ((w & ((1 << lo) - 1)) as u64, (w >> lo & 3) as u8)
            };
            let mut blk = pb + if big { 0 } else { 1 };
            for k in 0..cnt {
                let (d, kind) = ent(k);
                let mine = k >= skip && l < total;
                if kind == 2 {
                    if big && d & 0x800 != 0 {
                        blk += d & 0x7ff;
                        if mine {
                            v.last_mut().ok_or_else(bad)?.blocks = d & 0x7ff;
                        }
                    }
                } else {
                    if mine {
                        v.push(Ext::new((l << lb) + d, kind, blk.min(u32::MAX as u64) as u32));
                    }
                    let n = (k + 1 < cnt).then(|| ent(k + 1));
                    if !(big && n.is_some_and(|(d, t)| t == 2 && d & 0x800 != 0)) {
                        blk += 1;
                    }
                }
                l += mine as u64;
            }
            pos = start + len as u64;
        }
        Ok(pos)
    }
}
const FRAG: u8 = 9;
#[derive(Clone)]
struct Ext {
    at: u64,
    kind: u8,
    algo: u8,
    raw: u32,
    pa: u64,
    plen: u64,
    blocks: u64,
    hole: bool,
    tail: bool,
}
impl Ext {
    fn new(at: u64, kind: u8, blk: u32) -> Self {
        Ext { at, kind, algo: 0, raw: blk, pa: blk as u64, plen: 0, blocks: 1, hole: blk == !0, tail: false }
    }
}
struct ZFile {
    fs: Arc<Fs>,
    v: Vec<Ext>,
    size: u64,
    interlaced: bool,
    cur: Mutex<(usize, Arc<Vec<u8>>)>,
}
impl ZFile {
    fn load(&self, k: usize, n: u64) -> Result<Vec<u8>> {
        let e = &self.v[k];
        check_mem(n)?;
        if e.hole && e.kind != FRAG || e.plen == 0 && e.kind != FRAG {
            return Ok(vec![0; n as usize]);
        }
        if e.kind == 0 {
            if n > e.plen {
                return Err(bad());
            }
            let first = if self.interlaced && !e.tail { (self.fs.bs - e.at % self.fs.bs).min(n) } else { 0 };
            let mut o = self.fs.src.get(e.pa + e.plen - first, first as usize)?;
            o.extend(self.fs.src.get(e.pa, (n - first) as usize)?);
            return Ok(o);
        }
        // What is packed stands at the end of its blocks.
        let b = self.fs.src.get(e.pa, e.plen as usize)?;
        let mut b = b[b.iter().position(|x| *x != 0).ok_or_else(bad)?..].to_vec();
        if e.algo == 0 {
            return lz4_part(&b, n as usize);
        }
        let c = |b: Vec<u8>| ByteIn::new(Box::new(io::Cursor::new(b)));
        let mut r: Rd = match e.algo {
            1 => {
                // The first byte is the properties, inverted, where LZMA has a zero.
                let mut p = [!b[0]; 5];
                b[0] = 0;
                p[1..].copy_from_slice(&if self.fs.dict == 0 { 8 << 20 } else { self.fs.dict }.min(n.max(4096) as u32).to_le_bytes());
                Box::new(LzmaDecoder::new(c(b), &p, Some(n))?)
            }
            2 => Box::new(Inflate::new(c(b), false)),
            3 => Box::new(zstd::ZstdDecoder::new(c(b))),
            _ => return unsup("EROFS compression"),
        };
        let mut o = vec![];
        (&mut r).take(n).read_to_end(&mut o)?;
        if o.len() as u64 != n { Err(bad()) } else { Ok(o) }
    }
}
/// The first `n` bytes of an LZ4 block, which may hold more.
pub fn lz4_part(b: &[u8], n: usize) -> Result<Vec<u8>> {
    let bad = || Error::Data("LZ4".into());
    if n == 0 {
        return Ok(vec![]);
    }
    // Nothing in LZ4 grows more than 255 times.
    let mut o = Vec::with_capacity(n.min(b.len().saturating_mul(256)));
    let mut i = 0;
    let mut next = || {
        i += 1;
        b.get(i - 1).copied().ok_or_else(bad)
    };
    loop {
            let t = next()?;
            let long = |x: u8, next: &mut dyn FnMut() -> Result<u8>| -> Result<usize> {
                let mut l = x as usize;
                while x == 15 {
                    let c = next()?;
                    l += c as usize;
                    if c != 255 {
                        break;
                    }
                }
                Ok(l)
            };
            let lits = long(t >> 4, &mut next)?;
            for _ in 0..lits {
                o.push(next()?);
                if o.len() == n {
                    return Ok(o);
                }
            }
            let d = next()? as usize | (next()? as usize) << 8;
            let l = (long(t & 15, &mut next)? + 4).min(n - o.len());
            if d == 0 || d > o.len() {
                return Err(bad());
            }
            crate::codec::lz4::repeat(&mut o, d, l);
            if o.len() == n {
                return Ok(o);
            }
    }
}
impl ReadAt for ZFile {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let k = self.v.partition_point(|e| e.at <= off) - 1;
        let (at, end) = (self.v[k].at, self.v.get(k + 1).map_or(self.size, |e| e.at));
        if self.v[k].kind == FRAG {
            let n = buf.len().min((end - off) as usize);
            let n = self.fs.fragments()?.read_at(self.v[k].pa.checked_add(off - at).ok_or_else(bad)?, &mut buf[..n])?;
            return if n == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(n) };
        }
        let hit = Some(self.cur.lock().unwrap().clone()).filter(|c| c.0 == k);
        let d = match hit {
            Some(c) => c.1,
            None => {
                let d = Arc::new(self.load(k, end - at)?);
                *self.cur.lock().unwrap() = (k, d.clone());
                d
            }
        };
        let o = (off - at) as usize;
        let n = buf.len().min(d.len() - o);
        buf[..n].copy_from_slice(&d[o..o + n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.size
    }
}
