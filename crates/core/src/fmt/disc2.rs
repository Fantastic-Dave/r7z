//! More disc images: GameCube and Wii (ISO, GCZ, WBFS, WIA, RVZ, TGC), Wii U's
//! WUX, Xbox and Xbox 360, PowerISO, gBurner, MagicISO, Easy CD Creator,
//! WinOnCD, cdrdao, DAX, and images of floppies and virtual disks.
//! The layouts of DAA, GBI, UIF, CIF and C2D follow Aaru (LGPL 2.1).
use super::disc::{is_raw, open_nrg, stride_of, tracks, unzip, Track};
use super::fs::{Blocks, Cached};
use super::games::{part, table, Files};
use super::games3::gc_tree;
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzma_dec::*, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use aes::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use sha1::{Digest, Sha1};
use std::io::{Cursor, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
fn one(kind: &'static str, o: &OpenOpts, ext: &str, method: &str, s: Source, packed: u64) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new(kind);
    let stem = o.name.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = stem.rsplit_once('.').map_or(stem, |x| x.0);
    let mut e = Entry::file(format!("{stem}.{ext}"), s.len());
    e.packed = Some(packed);
    e.method = method.into();
    a.add(e, Some(s));
    a.done()
}

// ----------------------------------------------------------- GameCube, Wii

pub fn is_gc(h: &[u8]) -> bool {
    h.len() > 0x440 && (be32(h, 0x1c) == 0xc2339f3d || be32(h, 0x18) == 0x5d1c9ea3)
}
/// The files of a GameCube disc or of an opened Wii partition.
fn gc_files(s: &Source, f: &mut Files, at: &str, shift: u32, limit: u64) -> Result<()> {
    let h = s.get(0, 0x440)?;
    let w = |o| (be32(&h, o) as u64) << shift;
    let (dol, fst, len) = (w(0x420), w(0x424), w(0x428));
    f.add(&format!("{at}sys/boot.bin"), 0x440, part(s, 0, 0x440));
    f.add(&format!("{at}sys/bi2.bin"), 0x2000, part(s, 0x440, 0x2000));
    let a = s.get(0x2440, 0x20)?;
    let al = (0x20 + be32(&a, 0x14) as u64 + be32(&a, 0x18) as u64).min(4 << 20);
    f.add(&format!("{at}sys/apploader.img"), al, part(s, 0x2440, al));
    let d = s.get(dol, 0x100)?;
    let end = (0..18).map(|i| be32(&d, i * 4) as u64 + be32(&d, 0x90 + i * 4) as u64).max().unwrap_or(0);
    if end < limit {
        f.add(&format!("{at}sys/main.dol"), end, part(s, dol, end));
    }
    if len > 64 << 20 {
        return Err(dat("table of files"));
    }
    f.add(&format!("{at}sys/fst.bin"), len, part(s, fst, len));
    let t = s.get(fst, len as usize)?;
    let mut g = Files::new("");
    gc_tree(&t, &mut g, &|a, l| part(s, a, l), shift)?;
    for (i, (e, d)) in g.a.items.into_iter().zip(g.a.data).enumerate() {
        match d {
            Some(d) => {
                f.add(&format!("{at}files/{}", e.path), d.len(), d);
                // Records are in the same order; the first is the top.
                let r = t.get(12 * (i + 1)..12 * (i + 2)).filter(|r| r[0] == 0 && be32(r, 8) as u64 == e.size.unwrap_or(0));
                if r.is_none() {
                    continue;
                }
                f.slot(fst + 12 * (i as u64 + 1) + 4, fst + 12 * (i as u64 + 1) + 8, 0, 1);
            }
            None => f.a.add(Entry::dir(format!("{at}files/{}", e.path)), None),
        }
    }
    Ok(())
}
struct WiiPart {
    s: Source,
    key: [u8; 16],
    n: u64,
}
fn cbc_dec(key: &[u8; 16], iv: &[u8; 16], b: &mut [u8]) {
    let mut c = cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into());
    for x in b.chunks_exact_mut(16) {
        c.decrypt_block_mut(x.into());
    }
}
fn cbc_enc(key: &[u8; 16], iv: &[u8; 16], b: &mut [u8]) {
    let mut c = cbc::Encryptor::<aes::Aes128>::new(key.into(), iv.into());
    for x in b.chunks_exact_mut(16) {
        c.encrypt_block_mut(x.into());
    }
}
impl Blocks for WiiPart {
    fn block_size(&self) -> u64 {
        0x7c00
    }
    fn len(&self) -> u64 {
        self.n * 0x7c00
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let mut b = self.s.get(i * 0x8000, 0x8000)?;
        let iv = b[0x3d0..0x3e0].try_into().unwrap();
        cbc_dec(&self.key, &iv, &mut b[0x400..]);
        b.drain(..0x400);
        Ok(b)
    }
}
fn wii_keys() -> Vec<[u8; 16]> {
    let mut v = vec![];
    for d in super::keys::dirs("keys") {
        for n in ["wii-common-key.bin", "wii-korean-key.bin", "common-key.bin"] {
            if let Ok(k) = std::fs::read(d.join(n)) {
                if let Ok(k) = k[..].try_into() {
                    v.push(k);
                }
            }
        }
    }
    v
}
pub fn open_gc(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 0x441)?;
    if !is_gc(&h) {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("GameCube");
    f.whole(&s);
    f.a.props.push(("Title".into(), text(cstr(&h[0x20..0x60]))));
    f.a.props.push(("Game".into(), text(&h[..6])));
    if be32(&h, 0x18) != 0x5d1c9ea3 {
        gc_files(&s, &mut f, "", 0, s.len())?;
        return f.a.done();
    }
    f.a.kind = "Wii";
    let keys = wii_keys();
    let t = s.get(0x40000, 32)?;
    let mut shut = false;
    for g in t.chunks(8) {
        let n = be32(g, 0) as u64;
        if n == 0 {
            continue;
        }
        for (i, e) in table(&s, (be32(g, 4) as u64) << 2, n.min(64), 8)?.chunks(8).enumerate() {
            let at = (be32(e, 0) as u64) << 2;
            let name = match be32(e, 4) {
                0 => "DATA".to_string(),
                1 => "UPDATE".into(),
                2 => "CHANNEL".into(),
                t => text(&t.to_be_bytes()),
            };
            let name = if i > 0 && be32(e, 4) == 0 { format!("{name}{i}") } else { name };
            let p = s.get(at, 0x2c0)?;
            let (data, len) = ((be32(&p, 0x2b8) as u64) << 2, (be32(&p, 0x2bc) as u64) << 2);
            let src = part(&s, at + data, len);
            // The key of the title is locked with the console's.
            let mut iv = [0; 16];
            iv[..8].copy_from_slice(&p[0x1dc..0x1e4]);
            let open = keys.iter().find_map(|k| {
                let mut t: [u8; 16] = p[0x1bf..0x1cf].try_into().unwrap();
                cbc_dec(k, &iv, &mut t);
                let c = Cached::new(WiiPart { s: src.clone(), key: t, n: src.len() / 0x8000 });
                c.get(0x18, 4).is_ok_and(|m| be32(&m, 0) == 0x5d1c9ea3).then_some(c)
            });
            match open {
                Some(c) => gc_files(&c, &mut f, &format!("{name}/"), 2, c.len())?,
                None => {
                    shut = true;
                    f.add(&format!("{name}.partition"), src.len(), src);
                }
            }
        }
    }
    if shut {
        f.a.props.push(("Encrypted".into(), "yes; put the console's key into keys/wii-common-key.bin beside r7z to see the files".into()));
    }
    f.a.done()
}
struct Gcz {
    s: Source,
    map: Vec<u64>,
    end: u64,
    data: u64,
    bs: u64,
    size: u64,
}
impl Blocks for Gcz {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let a = self.map[i as usize];
        let at = a & !(1 << 63);
        let to = self.map.get(i as usize + 1).map_or(self.end, |b| b & !(1 << 63));
        let l = to.checked_sub(at).filter(|l| *l <= self.bs * 2).ok_or_else(|| dat("GCZ"))?;
        let b = self.s.get(self.data + at, l as usize)?;
        let mut o = if a >> 63 != 0 { b } else { unzip(b, self.bs as usize, true)? };
        o.resize(self.bs as usize, 0);
        Ok(o)
    }
}
pub fn open_gcz(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if le32(&h, 0) != 0xb10bc001 {
        return Err(Error::NotArchive);
    }
    let (end, size, bs, n) = (le64(&h, 8), le64(&h, 16), le32(&h, 24) as u64, le32(&h, 28) as u64);
    if !bs.is_power_of_two() || !(512..=16 << 20).contains(&bs) || size.div_ceil(bs) != n {
        return Err(dat("GCZ header"));
    }
    let map = table(&s, 32, n, 8)?.chunks(8).map(|b| le64(b, 0)).collect();
    one("Gcz", o, "iso", "Deflate", Cached::new(Gcz { s: s.clone(), map, end, data: 32 + n * 12, bs, size }), s.len())
}
pub fn open_wbfs(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 512)?;
    if !h.starts_with(b"WBFS") || !(9..=12).contains(&h[8]) || !(15..=28).contains(&h[9]) {
        return Err(Error::NotArchive);
    }
    // More than 4 GB lie in .wbf1, .wbf2 ...
    let mut v = vec![s.clone()];
    if let Some(stem) = o.name.strip_suffix(".wbfs") {
        for i in 1..10 {
            match (o.volumes)(&format!("{stem}.wbf{i}")) {
                Some(s) => v.push(s),
                None => break,
            }
        }
    }
    let s = if v.len() > 1 { Concat::new(v) } else { s };
    let (hd, bs) = (1u64 << h[8], 1u64 << h[9]);
    let n = (143432 * 2 * 0x8000u64).div_ceil(bs);
    let info = (0x100 + n * 2).next_multiple_of(hd);
    let mut a = Ranges::new("Wbfs");
    for (i, _) in h[12..].iter().enumerate().filter(|x| *x.1 != 0) {
        let d = s.get(hd + i as u64 * info, (0x100 + n * 2) as usize)?;
        let ext: Vec<_> = d[0x100..].chunks(2).enumerate().filter(|x| be16(x.1, 0) != 0).map(|(i, b)| (i as u64 * bs, bs, Some(be16(b, 0) as u64 * bs))).collect();
        let last = ext.iter().map(|e| e.0 + bs).max().unwrap_or(0);
        // As long as the discs are.
        let size = [143432 * 0x8000u64, 143432 * 2 * 0x8000].into_iter().find(|s| *s >= last).unwrap_or(last);
        let name = format!("{} [{}].iso", text(cstr(&d[0x20..0x60])).trim().replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_"), text(&d[..6]));
        let mut e = Entry::file(name, size);
        e.packed = Some(ext.len() as u64 * bs);
        a.add(e, Some(Extents::new(&s, ext, size)));
    }
    a.done()
}
/// Nintendo's generator of padding; RVZ keeps its seeds.
struct Junk {
    b: [u32; 521],
    at: usize,
}
impl Junk {
    fn new(seed: &[u8]) -> Junk {
        let mut b = [0u32; 521];
        for (x, s) in b.iter_mut().zip(seed.chunks_exact(4)) {
            *x = be32(s, 0);
        }
        for i in 17..521 {
            b[i] = b[i - 17] << 23 ^ b[i - 16] >> 9 ^ b[i - 1];
        }
        for x in &mut b {
            *x = *x & 0xff00ffff | *x >> 2 & 0x00ff0000;
        }
        let mut j = Junk { b, at: 0 };
        (0..4).for_each(|_| j.next());
        j
    }
    fn next(&mut self) {
        for i in 0..32 {
            self.b[i] ^= self.b[i + 489];
        }
        for i in 32..521 {
            self.b[i] ^= self.b[i - 32];
        }
    }
    fn skip(&mut self, n: usize) {
        self.at += n;
        while self.at >= 521 * 4 {
            self.next();
            self.at -= 521 * 4;
        }
    }
    fn put(&mut self, o: &mut Vec<u8>, n: usize) {
        for _ in 0..n {
            o.push(self.b[self.at / 4].to_be_bytes()[self.at % 4]);
            self.skip(1);
        }
    }
}
/// WIA and RVZ: groups of data, packed one by one.
struct Wia {
    s: Source,
    rvz: bool,
    comp: u32,
    props: Vec<u8>,
    chunk: u64,
    size: u64,
    head: Vec<u8>,
    parts: Vec<WiaPart>,
    /// place, length, first group, groups
    raws: Vec<(u64, u64, u32, u32)>,
    /// place, packed size with flag, size inside RVZ's own packing
    groups: Vec<(u64, u32, u32)>,
}
struct WiaPart {
    key: [u8; 16],
    /// first sector, sectors, first group, groups
    d: [(u32, u32, u32, u32); 2],
}
impl Wia {
    fn stream(&self, d: Vec<u8>, size: Option<u64>) -> Result<Rd> {
        stream(self.comp, &self.props, d, size)
    }
    /// One group as it was, with the changed hashes before it.
    fn group(&self, i: u32, want: usize, lists: usize, at: u64) -> Result<(Vec<Vec<(u16, [u8; 20])>>, Vec<u8>)> {
        let &(off, z, packed) = self.groups.get(i as usize).ok_or_else(|| dat("WIA group"))?;
        let (flag, z) = if self.rvz { (z >> 31 != 0, z & 0x7fffffff) } else { (self.comp > 1, z) };
        if z == 0 {
            return Ok((vec![vec![]; lists], vec![0; want]));
        }
        let d = self.s.get(off, z as usize)?;
        let raw = !flag || self.comp < 2;
        let mut p = 0;
        let mut b = d;
        let inner = if self.rvz && packed != 0 { packed as usize } else { want };
        if !raw {
            let mut o = vec![];
            let cap = inner as u64 + lists as u64 * (2 + 22 * 3328) + 4;
            self.stream(std::mem::take(&mut b), None)?.take(cap).read_to_end(&mut o)?;
            b = o;
        }
        let mut ex = vec![];
        for _ in 0..lists {
            let n = b.get(p..p + 2).map(|x| be16(x, 0)).ok_or_else(|| dat("WIA hashes"))? as usize;
            p += 2;
            let l = b.get(p..p + n * 22).ok_or_else(|| dat("WIA hashes"))?;
            ex.push(l.chunks(22).map(|c| (be16(c, 0), c[2..].try_into().unwrap())).collect());
            p += n * 22;
        }
        if lists > 0 && raw {
            p = p.next_multiple_of(4);
        }
        let mut b = b.split_off(p.min(b.len()));
        if self.comp == 1 && !self.rvz {
            // "Purge": only the parts that are not zero, then a checksum.
            let mut o = vec![0; want];
            let mut p = 0;
            while p + 28 <= b.len() {
                let (a, l) = (be32(&b, p) as usize, be32(&b, p + 4) as usize);
                p += 8;
                let to = a.checked_add(l).and_then(|e| o.get_mut(a..e)).ok_or_else(|| dat("WIA segment"))?;
                to.copy_from_slice(b.get(p..p + l).ok_or_else(|| dat("WIA segment"))?);
                p += l;
            }
            b = o;
        }
        if self.rvz && packed != 0 {
            let mut o = Vec::with_capacity(want);
            let mut p = 0;
            while o.len() < want && p + 4 <= b.len() {
                let n = be32(&b, p);
                p += 4;
                let l = (n & 0x7fffffff) as usize;
                if l > want - o.len() {
                    return Err(dat("RVZ piece"));
                }
                if n >> 31 != 0 {
                    let mut j = Junk::new(b.get(p..p + 68).ok_or_else(|| dat("RVZ seed"))?);
                    p += 68;
                    j.skip(((at + o.len() as u64) % 0x8000) as usize);
                    j.put(&mut o, l);
                } else {
                    o.extend(b.get(p..p + l).ok_or_else(|| dat("RVZ piece"))?);
                    p += l;
                }
            }
            b = o;
        }
        if b.len() < want {
            return Err(dat("WIA group"));
        }
        b.truncate(want);
        Ok((ex, b))
    }
    /// Two megabytes of a Wii partition, with hashes made anew, locked again.
    fn partition(&self, k: &WiaPart, d: usize, first: u64) -> Result<Vec<u8>> {
        // All data of the partition counts from its first sector.
        let (fs, n, g0, ng) = k.d[d];
        let rel = first - fs as u64;
        let have = (n as u64 - rel).min(64) as usize;
        let per = (self.chunk / 0x8000).max(1);
        let base = (fs - k.d[0].0) as u64;
        let mut ex: Vec<(usize, usize, [u8; 20])> = vec![];
        let mut data = vec![0u8; 64 * 0x7c00];
        if self.chunk >= 0x200000 {
            // One group holds several times 64 sectors.
            let times = (self.chunk / 0x200000) as usize;
            let gi = rel / per;
            if gi >= ng as u64 {
                return Err(dat("WIA partition"));
            }
            let want = ((n as u64 - gi * per).min(per) * 0x7c00) as usize;
            let (l, b) = self.group(g0 + gi as u32, want, times, (base + gi * per) * 0x7c00)?;
            let inner = ((rel % per) / 64) as usize;
            let from = inner * 64 * 0x7c00;
            data[..have * 0x7c00].copy_from_slice(b.get(from..from + have * 0x7c00).ok_or_else(|| dat("WIA partition"))?);
            ex.extend(l[inner].iter().map(|x| (x.0 as usize / 0x400, x.0 as usize % 0x400, x.1)));
        } else {
            for c in 0..(have as u64).div_ceil(per) {
                let gi = rel / per + c;
                if gi >= ng as u64 {
                    return Err(dat("WIA partition"));
                }
                let m = (have as u64 - c * per).min(per) as usize;
                let (l, b) = self.group(g0 + gi as u32, m * 0x7c00, 1, (base + gi * per) * 0x7c00)?;
                let from = (c * per) as usize;
                data[from * 0x7c00..(from + m) * 0x7c00].copy_from_slice(&b);
                ex.extend(l[0].iter().map(|x| (from + x.0 as usize / 0x400, x.0 as usize % 0x400, x.1)));
            }
        }
        // H0 of each kilobyte, H1 of each sector, H2 of eight sectors.
        let sha = |b: &[u8]| -> [u8; 20] { Sha1::digest(b).into() };
        let mut hs = vec![[0u8; 0x400]; 64];
        for (h, d) in hs.iter_mut().zip(data.chunks(0x7c00)) {
            for i in 0..31 {
                h[i * 20..i * 20 + 20].copy_from_slice(&sha(&d[i * 0x400..i * 0x400 + 0x400]));
            }
        }
        for g in hs.chunks_mut(8) {
            let h1: Vec<[u8; 20]> = g.iter().map(|h| sha(&h[..31 * 20])).collect();
            for h in g {
                for (i, x) in h1.iter().enumerate() {
                    h[0x280 + i * 20..0x280 + i * 20 + 20].copy_from_slice(x);
                }
            }
        }
        let h2: Vec<[u8; 20]> = hs.chunks(8).map(|g| sha(&g[0][0x280..0x280 + 160])).collect();
        for h in &mut hs {
            for (i, x) in h2.iter().enumerate() {
                h[0x340 + i * 20..0x340 + i * 20 + 20].copy_from_slice(x);
            }
        }
        for (s, o, x) in ex {
            if let Some(t) = hs.get_mut(s).and_then(|h| h.get_mut(o..o + 20)) {
                t.copy_from_slice(&x);
            }
        }
        let mut out = Vec::with_capacity(have * 0x8000);
        for i in 0..have {
            cbc_enc(&k.key, &[0; 16], &mut hs[i]);
            let iv: [u8; 16] = hs[i][0x3d0..0x3e0].try_into().unwrap();
            let d = &mut data[i * 0x7c00..(i + 1) * 0x7c00];
            cbc_enc(&k.key, &iv, d);
            out.extend(&hs[i]);
            out.extend(&*d);
        }
        Ok(out)
    }
}
/// Decompression as WIA numbers it.
fn stream(comp: u32, props: &[u8], d: Vec<u8>, size: Option<u64>) -> Result<Rd> {
    let b = ByteIn::new(Box::new(Cursor::new(d.clone())));
    Ok(match comp {
        2 => Box::new(Bzip2Decoder::new(b, 1)),
        3 => Box::new(LzmaDecoder::new(b, props, size)?),
        4 => Box::new(Lzma2Decoder::new(b, *props.first().ok_or_else(|| dat("WIA"))?, None)?),
        5 => Box::new(ZstdDecoder::new(b)),
        0 | 1 => Box::new(Cursor::new(d)),
        _ => return Err(Error::Unsupported("this compression of WIA".into())),
    })
}
impl Blocks for Wia {
    fn block_size(&self) -> u64 {
        0x200000
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let from = i * 0x200000;
        let to = (from + 0x200000).min(self.size);
        let mut o = vec![0u8; (to - from) as usize];
        // Copies what overlaps this window.
        let mut paste = |at: u64, b: &[u8]| {
            let (a, z) = (at.max(from), (at + b.len() as u64).min(to));
            if a < z {
                o[(a - from) as usize..(z - from) as usize].copy_from_slice(&b[(a - at) as usize..(z - at) as usize]);
            }
        };
        for &(at, len, g, n) in &self.raws {
            // Raw data starts at whole sectors.
            let skip = at % 0x8000;
            let (at, len) = (at - skip, len + skip);
            if at >= to || at + len <= from {
                continue;
            }
            let first = from.saturating_sub(at) / self.chunk;
            for k in first..n as u64 {
                let p = at + k * self.chunk;
                if p >= to || p >= at + len {
                    break;
                }
                let (_, b) = self.group(g + k as u32, self.chunk.min(at + len - p) as usize, 0, p)?;
                paste(p, &b);
            }
        }
        for p in &self.parts {
            for d in 0..2 {
                let (fs, n, _, _) = p.d[d];
                let (a, z) = (fs as u64 * 0x8000, (fs as u64 + n as u64) * 0x8000);
                if a >= to || z <= from || n == 0 {
                    continue;
                }
                // Sectors hash in groups of 64 from the start of the data.
                let mut g = (from.max(a) - a) / 0x200000 * 64;
                while g < n as u64 && a + g * 0x8000 < to {
                    paste(a + g * 0x8000, &self.partition(p, d, fs as u64 + g)?);
                    g += 64;
                }
            }
        }
        paste(0, &self.head);
        Ok(o)
    }
}
pub fn open_wia(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x48)?;
    let rvz = h.starts_with(b"RVZ\x01");
    if !rvz && !h.starts_with(b"WIA\x01") {
        return Err(Error::NotArchive);
    }
    let size = be64(&h, 0x24);
    let d = s.get(0x48, be32(&h, 12).min(0x400) as usize)?;
    if d.len() < 0xd5 {
        return Err(dat("WIA header"));
    }
    let (comp, chunk) = (be32(&d, 4), be32(&d, 12) as u64);
    if !(0x8000..=64 << 20).contains(&chunk) || chunk % 0x8000 != 0 || comp > 5 || size > 16 << 30 {
        return Err(dat("WIA header"));
    }
    let (np, ps, po) = (be32(&d, 0x90) as u64, be32(&d, 0x94) as u64, be64(&d, 0x98));
    let (nr, ro, rz) = (be32(&d, 0xb4) as u64, be64(&d, 0xb8), be32(&d, 0xc0) as usize);
    let (ng, go, gz) = (be32(&d, 0xc4) as u64, be64(&d, 0xc8), be32(&d, 0xd0) as usize);
    let props = d.get(0xd5..0xd5 + (d[0xd4] as usize).min(7)).unwrap_or(b"").to_vec();
    if ps < 0x30 || np > 64 || nr > 1 << 16 || ng > 1 << 24 {
        return Err(dat("WIA header"));
    }
    let parts = table(&s, po, np, ps)?
        .chunks(ps as usize)
        .map(|p| {
            let r = |o: usize| (be32(p, o), be32(p, o + 4), be32(p, o + 8), be32(p, o + 12));
            WiaPart { key: p[..16].try_into().unwrap(), d: [r(16), r(32)] }
        })
        .collect::<Vec<_>>();
    if parts.iter().any(|p| p.d[1].1 > 0 && p.d[1].0 < p.d[0].0) {
        return Err(dat("WIA partition"));
    }
    let tab = |at: u64, z: usize, want: usize| -> Result<Vec<u8>> {
        let b = s.get(at, z)?;
        if comp == 1 {
            // Purged tables are laid out as segments too.
            let mut o = vec![0; want];
            let mut p = 0;
            while p + 28 <= b.len() {
                let (a, l) = (be32(&b, p) as usize, be32(&b, p + 4) as usize);
                p += 8;
                let (Some(t), Some(f)) = (a.checked_add(l).and_then(|e| o.get_mut(a..e)), b.get(p..p.saturating_add(l))) else { return Err(dat("WIA table")) };
                t.copy_from_slice(f);
                p += l;
            }
            return Ok(o);
        }
        let mut o = vec![];
        stream(comp, &props, b, Some(want as u64).filter(|_| comp == 3))?.take(want as u64).read_to_end(&mut o)?;
        if o.len() != want { Err(dat("WIA table")) } else { Ok(o) }
    };
    let raws = tab(ro, rz, nr as usize * 24)?.chunks(24).map(|b| (be64(b, 0), be64(b, 8), be32(b, 16), be32(b, 20))).collect::<Vec<_>>();
    if raws.iter().any(|r| r.0.checked_add(r.1).map_or(true, |e| e > size + 0x8000)) {
        return Err(dat("WIA table"));
    }
    let each = if rvz { 12 } else { 8 };
    let groups = tab(go, gz, ng as usize * each)?.chunks(each).map(|b| ((be32(b, 0) as u64) << 2, be32(b, 4), if rvz { be32(b, 8) } else { 0 })).collect();
    let w = Wia { s: s.clone(), rvz, comp, props, chunk, size, head: d[16..0x90].to_vec(), parts, raws, groups };
    one(if rvz { "Rvz" } else { "Wia" }, o, "iso", ["Copy", "Purge", "BZip2", "LZMA", "LZMA2", "ZSTD"][comp as usize], Cached::new(w), s.len())
}
pub fn open_tgc(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 64)?;
    if be32(&h, 0) != 0xae0f38a2 {
        return Err(Error::NotArchive);
    }
    let at = be32(&h, 8) as u64;
    one("Tgc", o, "gcm", "", part(&s, at, u64::MAX), s.len())
}
pub fn open_wux(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if le32(&h, 0) != 0x30585557 || le32(&h, 4) != 0x1099d02e {
        return Err(Error::NotArchive);
    }
    let (bs, size) = (le32(&h, 8) as u64, le64(&h, 16));
    if !bs.is_power_of_two() || !(256..=1 << 28).contains(&bs) {
        return Err(dat("WUX header"));
    }
    let n = size.div_ceil(bs);
    let t = table(&s, 32, n, 4)?;
    let data = (32 + n * 4).next_multiple_of(bs);
    let ext = t.chunks(4).enumerate().map(|(i, b)| (i as u64 * bs, bs, Some(data + le32(b, 0) as u64 * bs))).collect();
    one("Wux", o, "wud", "", Extents::new(&s, ext, size), s.len())
}

// --------------------------------------------------------------------- Xbox

const XDVD: &[u8] = b"MICROSOFT*XBOX*MEDIA";
pub fn open_xiso(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    // Images of whole discs have a video part in front.
    let base = [0u64, 0x18300000, 0x2080000, 0xfd90000, 0x89d80000].into_iter().find(|b| s.get(b + 0x10000, 20).is_ok_and(|h| h == XDVD)).ok_or(Error::NotArchive)?;
    let h = s.get(base + 0x10000, 36)?;
    let mut f = Files::new("Xiso");
    let mut todo = vec![(le32(&h, 20) as u64, le32(&h, 24) as usize, String::new())];
    let mut seen = std::collections::HashSet::new();
    let mut left = 1usize << 20;
    while let Some((sec, size, at)) = todo.pop() {
        if size == 0 || !seen.insert(sec) {
            continue;
        }
        let t = s.get(base + sec * 2048, size)?;
        let mut look = vec![0usize];
        let mut met = std::collections::HashSet::new();
        while let Some(p) = look.pop() {
            left = left.checked_sub(1).ok_or_else(|| dat("Xbox folder"))?;
            let Some(e) = t.get(p..p + 14) else { continue };
            if le16(e, 0) == 0xffff || !met.insert(p) {
                continue;
            }
            for k in [2, 0] {
                if le16(e, k) != 0 {
                    look.push(le16(e, k) as usize * 4);
                }
            }
            let n = text(t.get(p + 14..p + 14 + e[13] as usize).ok_or_else(|| dat("Xbox folder"))?).replace(['/', '\\'], "_");
            let (sec, l) = (le32(e, 4) as u64, le32(e, 8) as u64);
            if n.is_empty() || n == "." || n == ".." {
                continue;
            }
            if e[12] & 16 != 0 {
                f.a.add(Entry::dir(format!("{at}{n}")), None);
                todo.push((sec, l as usize, format!("{at}{n}/")));
            } else {
                f.add(&format!("{at}{n}"), l, part(&s, base + sec * 2048, l));
            }
        }
    }
    f.a.done()
}
pub fn is_stfs(h: &[u8]) -> bool {
    h.len() > 0x400 && (h.starts_with(b"CON ") || h.starts_with(b"LIVE") || h.starts_with(b"PIRS")) && be32(h, 0x3a9) == 0
}
/// Packages of the Xbox 360: saves, games and add-ons.
pub fn open_stfs(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x971a.min(s.len()) as usize)?;
    if !is_stfs(&h) || h.len() < 0x500 {
        return Err(Error::NotArchive);
    }
    let first = be32(&h, 0x340).next_multiple_of(0x1000) as u64;
    // Two tables of hashes for each group, or one.
    let twice = h[0x37b] & 1 == 0;
    let tab = if twice { 2u64 } else { 1 };
    let at = |b: u64| {
        let mut n = b;
        n += (b / 170 + 1) * tab;
        if b >= 170 {
            n += (b / 28900 + 1) * tab;
        }
        if b >= 28900 {
            n += tab;
        }
        first + n * 0x1000
    };
    // Where the table is that tells what follows block b.
    let hash = |b: u64| -> u64 {
        let g = b / 170;
        let mut n = g * (170 + tab);
        if g > 0 {
            n += (g / 170 + 1) * tab;
        }
        if g / 170 > 0 {
            n += tab;
        }
        first + n * 0x1000 + (b % 170) * 24
    };
    let next = |b: u64| -> Result<u64> { Ok((be32(&s.get(hash(b) + 20, 4)?, 0) & 0xffffff) as u64) };
    let run = |mut b: u64, n: u64, flat: bool| -> Result<Vec<(u64, u64, Option<u64>)>> {
        let mut v: Vec<(u64, u64, Option<u64>)> = vec![];
        if n > s.len() / 0x1000 {
            return Err(dat("package"));
        }
        for i in 0..n {
            let p = at(b);
            match v.last_mut() {
                Some(l) if l.2 == Some(p.wrapping_sub(l.1)) => l.1 += 0x1000,
                _ => v.push((i * 0x1000, 0x1000, Some(p))),
            }
            if i + 1 < n {
                b = if flat { b + 1 } else { next(b)? };
                if b == 0xffffff {
                    return Err(dat("package"));
                }
            }
        }
        Ok(v)
    };
    let (n, start) = (le16(&h, 0x37c) as u64, h[0x37e] as u64 | (h[0x37f] as u64) << 8 | (h[0x380] as u64) << 16);
    let t = Extents::new(&s, run(start, n, false)?, n * 0x1000);
    let t = t.get(0, (n * 0x1000) as usize)?;
    let mut names: Vec<String> = vec![];
    let mut f = Files::new("Stfs");
    f.a.props.push(("Title".into(), utf16be(&h[0x411..0x491]).trim_end_matches('\0').into()));
    let recs: Vec<&[u8]> = t.chunks(64).take_while(|e| e[0] != 0).collect();
    for (i, e) in recs.iter().enumerate() {
        let nm = text(&e[..(e[40] & 63).min(40) as usize]).replace(['/', '\\'], "_");
        let up = be16(e, 50);
        names.push(if up == 0xffff || up as usize >= i { nm } else { format!("{}/{nm}", names[up as usize]) });
    }
    for (e, name) in recs.iter().zip(&names) {
        if e[40] & 128 != 0 {
            f.a.add(Entry::dir(name.clone()), None);
            continue;
        }
        let u24 = |o: usize| e[o] as u64 | (e[o + 1] as u64) << 8 | (e[o + 2] as u64) << 16;
        let l = be32(e, 52) as u64;
        let src = Extents::new(&s, run(u24(47), l.div_ceil(0x1000), e[40] & 64 != 0)?, l);
        let x = f.add(name, l, src);
        let d = be32(e, 56);
        x.mtime = (d != 0).then(|| from_dos(d));
    }
    f.a.done()
}

// ----------------------------------------------------- packed CD images

struct Daa {
    s: Vec<(u64, Source)>,
    /// place, length, kind
    map: Vec<(u64, u32, u8)>,
    bs: u64,
    size: u64,
}
impl Blocks for Daa {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let &(at, l, k) = self.map.get(i as usize).ok_or_else(|| dat("chunk"))?;
        let want = self.bs.min(self.size - i * self.bs) as usize;
        // A chunk does not cross from one part to the next.
        let p = self.s.iter().rev().find(|p| p.0 <= at).ok_or_else(|| dat("chunk"))?;
        let mut b = p.1.upto(at - p.0, l as usize)?;
        let mut o = vec![];
        match k {
            0 => {
                b.resize(want, 0);
                return Ok(b);
            }
            1 => {
                Inflate::new(ByteIn::new(Box::new(Cursor::new(b))), false).take(want as u64).read_to_end(&mut o)?;
            }
            _ => {
                let pr = b.get(..5).ok_or_else(|| dat("chunk"))?.to_vec();
                LzmaDecoder::new(ByteIn::new(Box::new(Cursor::new(b.split_off(5)))), &pr, Some(want as u64))?.read_to_end(&mut o)?;
            }
        }
        if o.len() != want { Err(dat("chunk")) } else { Ok(o) }
    }
}
pub fn is_daa(h: &[u8]) -> bool {
    h.len() > 76 && (h.starts_with(b"DAA\0\0\0\0\0") || h.starts_with(b"GBI\0\0\0\0\0"))
}
/// PowerISO's DAA and gBurner's GBI.
pub fn open_daa(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 77)?;
    if !is_daa(&h) {
        return Err(Error::NotArchive);
    }
    let gbi = h[0] == b'G';
    let w = |o| le32(&h, o);
    let (tab, ver, mut data, size) = (w(16) as u64, w(20), w(24) as u64, le64(&h, 40));
    let two = match ver {
        0x100 => false,
        0x110 => true,
        _ => return Err(Error::Unsupported("this version of DAA".into())),
    };
    let f = w(36);
    let mut bs = f as u64;
    if two {
        data &= 0xffffff;
        bs = ((f & 0xfff) as u64) << 14;
    }
    if bs == 0 || bs > 64 << 20 || size > 1 << 40 {
        return Err(dat("DAA header"));
    }
    let (mut parts, mut how, mut p) = (1usize, 0, 76u64);
    while p + 8 <= tab {
        let d = s.get(p, 8)?;
        let l = le32(&d, 4) as u64;
        match le32(&d, 0) {
            1 => {
                let n = s.get(p + 8, 4)?;
                parts = le32(&n, 0) as usize + 1;
                how = match l.saturating_sub(16) / 5 {
                    99 => 1,
                    512 => 2,
                    101 => 3,
                    _ => return Err(dat("DAA parts")),
                };
            }
            3 => return Err(Error::Unsupported("encrypted DAA images".into())),
            _ => {}
        }
        p += l.max(8);
    }
    let mut t = s.get(tab, data.checked_sub(tab).ok_or_else(|| dat("DAA table"))? as usize)?;
    if two && f & 0x4000 != 0 {
        let mut v = vec![];
        Inflate::new(ByteIn::new(Box::new(Cursor::new(t.split_off(2.min(t.len()))))), false).take(256 << 20).read_to_end(&mut v)?;
        t = v;
    }
    if gbi {
        let k = (size / 4) as u8;
        let mut c = 0u8;
        for b in &mut t {
            // CRC-8 as the 1-Wire bus has it.
            c ^= *b;
            for _ in 0..8 {
                c = c >> 1 ^ if c & 1 != 0 { 0x8c } else { 0 };
            }
            *b = b.wrapping_sub(c) ^ k;
        }
    } else if two && f & 0x8000000 != 0 {
        let n = size / 2048;
        let (a, mut c) = ((n >> 8) as u8, n as u8);
        for b in &mut t {
            *b = b.wrapping_sub(c);
            c = c.wrapping_add(a);
        }
    }
    let n = size.div_ceil(bs) as usize;
    let mut map = Vec::with_capacity(n.min(t.len() * 8));
    let mut at = 0u64;
    if two {
        let (ty, mut len) = ((h[61] & 7) as u32, (h[61] >> 3) as u32);
        if len != 0 {
            len += 10;
        } else {
            let mut l = bs as u32;
            while l > ty {
                len += 1;
                l >>= 1;
            }
        }
        let swap = if f & 0x20000 != 0 { ((if gbi { size / 4 } else { size / 2048 }) & 15) as usize + 5 } else { 0 };
        let mut pos = 0usize;
        let mut bits = |n: u32| -> Result<u32> {
            let mut r = 0;
            for i in 0..n {
                r |= (*t.get(pos >> 3).ok_or_else(|| dat("DAA table"))? as u32 >> (pos & 7) & 1) << i;
                pos += 1;
            }
            Ok(r)
        };
        for i in 0..n {
            let mut l = bits(len)?.wrapping_add(5);
            let mut k = bits(ty)?;
            if swap > 0 && ty > 0 && i % swap < ty as usize {
                k ^= 1 << (i % swap);
            }
            let mut k = match k {
                0 => 2,
                1 => 1,
                _ => 0,
            };
            if l as u64 >= bs {
                (k, l) = (0, bs as u32);
            }
            map.push((at, l, k));
            at += l as u64;
        }
    } else {
        for b in t.chunks_exact(3).take(n) {
            let l = (b[0] as u32) << 16 | (b[2] as u32) << 8 | b[1] as u32;
            map.push((at, l, (l as u64 <= bs - 1) as u8));
            at += l as u64;
        }
    }
    if map.len() < n {
        return Err(dat("DAA table"));
    }
    let mut v = vec![(0, part(&s, data, u64::MAX))];
    let mut from = s.len() - data.min(s.len());
    let (stem, ext) = o.name.rsplit_once('.').unwrap_or((&o.name, "daa"));
    for i in 1..parts.min(600) {
        let nm = match how {
            3 => format!("{stem}.{}{:02}", &ext[..ext.chars().next().map_or(0, |c| c.len_utf8())], i - 1),
            k => {
                let Some(p) = stem.to_lowercase().rfind("part").filter(|p| stem.is_char_boundary(*p + 4)) else { return Err(dat("DAA parts")) };
                if k == 1 { format!("{}{:02}.{ext}", &stem[..p + 4], i + 1) } else { format!("{}{:03}.{ext}", &stem[..p + 4], i + 1) }
            }
        };
        let x = (o.volumes)(&nm).ok_or_else(|| Error::Msg(format!("{nm} is missing beside this file")))?;
        let off = (le32(&x.get(0, 40)?, 16) & 0xffffff) as u64;
        let l = x.len().saturating_sub(off);
        v.push((from, part(&x, off, l)));
        from += l;
    }
    let img = Cached::new(Daa { s: v, map, bs, size });
    one(if gbi { "Gbi" } else { "Daa" }, o, "iso", "Deflate", img, s.len())
}
struct Uif {
    s: Source,
    /// first sector, sectors, place, packed size, kind
    map: Vec<(u64, u64, u64, u32, u32)>,
    ss: u64,
    size: u64,
    bs: u64,
}
impl Uif {
    fn piece(&self, m: &(u64, u64, u64, u32, u32)) -> Result<Vec<u8>> {
        let want = (m.1 * self.ss) as usize;
        Ok(match m.4 {
            1 => {
                let mut b = self.s.get(m.2, (m.3 as usize).min(want))?;
                b.resize(want, 0);
                b
            }
            5 => unzip(self.s.get(m.2, m.3 as usize)?, want, true)?,
            _ => vec![0; want],
        })
    }
}
impl Blocks for Uif {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let (a, b) = (i * self.bs, ((i + 1) * self.bs).min(self.size));
        let mut o = vec![0; (b - a) as usize];
        let k = self.map.partition_point(|m| (m.0 + m.1) * self.ss <= a);
        for m in self.map[k..].iter().take_while(|m| m.0 * self.ss < b) {
            let at = m.0 * self.ss;
            let d = self.piece(m)?;
            let (x, y) = (at.max(a), (at + d.len() as u64).min(b));
            if x < y {
                o[(x - a) as usize..(y - a) as usize].copy_from_slice(&d[(x - at) as usize..(y - at) as usize]);
            }
        }
        Ok(o)
    }
}
pub fn is_uif(t: &[u8]) -> bool {
    t.starts_with(b"bbis")
}
pub fn open_uif(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 64 {
        return Err(Error::NotArchive);
    }
    let h = s.get(s.len() - 64, 64)?;
    if !is_uif(&h) {
        return Err(Error::NotArchive);
    }
    let (kind, n, ss, at) = (le16(&h, 10), le32(&h, 16) as u64, le32(&h, 20) as u64, le64(&h, 28));
    let b = s.get(at, 16)?;
    if b.starts_with(b"bsdr") {
        return Err(Error::Unsupported("encrypted UIF images".into()));
    }
    if !b.starts_with(b"blhr") || !(1..=4096).contains(&ss) {
        return Err(dat("UIF list"));
    }
    let (z, k) = (le32(&b, 4) as usize, le32(&b, 12) as usize);
    if k > 1 << 24 {
        return Err(dat("UIF list"));
    }
    let t = unzip(s.get(at + 16, z.saturating_sub(8))?, k * 24, true)?;
    let mut map: Vec<_> = t.chunks(24).map(|e| (le32(e, 12) as u64, le32(e, 16) as u64, le64(e, 0), le32(e, 8), le32(e, 20))).collect();
    map.sort();
    let big = map.iter().map(|m| m.1 * ss).max().unwrap_or(0);
    if big > 64 << 20 {
        return Err(dat("UIF list"));
    }
    let bs = big.max(1 << 18).next_power_of_two();
    let img = Cached::new(Uif { s: s.clone(), map, ss, size: n * ss, bs });
    // Mixed discs are Nero images inside.
    if kind == 9 {
        if let Ok(a) = open_nrg(img.clone(), o) {
            return Ok(a);
        }
        return one("Uif", o, "nrg", "Deflate", img, s.len());
    }
    one("Uif", o, "iso", "Deflate", img, s.len())
}
struct Dax {
    s: Source,
    map: Vec<(u32, u16)>,
    size: u64,
}
impl Blocks for Dax {
    fn block_size(&self) -> u64 {
        0x2000
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let (a, l) = self.map[i as usize];
        let n = 0x2000.min(self.size - i * 0x2000) as usize;
        let b = self.s.upto(a as u64, l as usize)?;
        if l as usize >= 0x2000 {
            return Ok(b);
        }
        let mut o = unzip(b, n, true).or_else(|_| -> Result<Vec<u8>> { Ok(self.s.get(a as u64, n)?) })?;
        o.truncate(n);
        Ok(o)
    }
}
pub fn open_dax(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 32)?;
    if !h.starts_with(b"DAX\0") {
        return Err(Error::NotArchive);
    }
    let size = le32(&h, 4) as u64;
    let n = size.div_ceil(0x2000);
    let (a, b) = (table(&s, 32, n, 4)?, table(&s, 32 + n * 4, n, 2)?);
    let nc = le32(&h, 12) as u64;
    let mut map: Vec<(u32, u16)> = a.chunks(4).zip(b.chunks(2)).map(|(a, b)| (le32(a, 0), le16(b, 0))).collect();
    // Areas that are not compressed.
    for e in table(&s, 32 + n * 6, nc.min(4096), 8)?.chunks(8) {
        for m in map.iter_mut().skip(le32(e, 0) as usize).take(le32(e, 4) as usize) {
            m.1 = 0x2000;
        }
    }
    one("Dax", o, "iso", "Deflate", Cached::new(Dax { s: s.clone(), map, size }), s.len())
}

// ------------------------------------------------------- lists of tracks

/// Easy CD Creator.
pub fn open_cif(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 12)?;
    if !h.starts_with(b"RIFF") || &h[8..12] != b"imag" {
        return Err(Error::NotArchive);
    }
    let (mut p, mut disc, mut ofs) = (0u64, vec![], vec![]);
    while p + 12 <= s.len() {
        let h = s.get(p, 12)?;
        if !h.starts_with(b"RIFF") {
            break;
        }
        let l = (le32(&h, 4) as u64).saturating_sub(4);
        match &h[8..] {
            b"disc" => disc = s.get(p + 12, l as usize)?,
            b"ofs " => ofs = s.get(p + 12, l as usize)?,
            _ => {}
        }
        p += 12 + l + (l & 1);
    }
    let e = || dat("CIF");
    let get = |b: &[u8], o: usize| b.get(o..o + 2).map(|b| le16(b, 0)).ok_or_else(e);
    let list: Vec<&[u8]> = ofs.get(10..).unwrap_or(b"").chunks_exact(22).take(get(&ofs, 8)? as usize).collect();
    let mut p = 8usize;
    let sessions = get(&disc, p + 2)?;
    p += get(&disc, p)? as usize;
    let mut v = vec![];
    for _ in 0..sessions {
        let n = get(&disc, p + 2)?;
        p += get(&disc, p)?.max(4) as usize;
        for _ in 0..n {
            let l = get(&disc, p)?.max(14) as usize;
            let sectors = disc.get(p + 4..p + 8).map(|b| le32(b, 0)).ok_or_else(e)? as u64;
            let ty = get(&disc, p + 10)?;
            p += l;
            let x = list.get(v.len()).ok_or_else(e)?;
            let (len, at) = ((le32(x, 4) as u64).saturating_sub(4), le32(x, 12) as u64 + 12);
            let stride = match ty {
                0 => 2352,
                1 => 2048,
                2 => 2056,
                4 => 2332,
                _ => return Err(e()),
            };
            v.push(Track { no: v.len() as u32 + 1, src: s.clone(), at, stride, sectors: sectors.max(300).min(len / stride), audio: ty == 0 });
        }
    }
    tracks("Cif", o, v, false)
}
pub fn is_c2d(h: &[u8]) -> bool {
    h.starts_with(b"Adaptec CeQuadrat VirtualCD File") || h.starts_with(b"Roxio Image File Format 3.0")
}
/// WinOnCD and Roxio.
pub fn open_c2d(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 222)?;
    if !is_c2d(&h) {
        return Err(Error::NotArchive);
    }
    let (n, at) = (le16(&h, 50) as u64, le32(&h, 56) as u64);
    let t = table(&s, at, n, 44)?;
    let mut v: Vec<Track> = vec![];
    let mut last = 0;
    for e in t.chunks(44) {
        if e[41] != 0 {
            return Err(Error::Unsupported("compressed C2D images".into()));
        }
        let (a, b, off, ss, point) = (le32(e, 4) as u64, le32(e, 8) as u64, le64(e, 12), le32(e, 20) as u64, e[38]);
        if point == last {
            // Another index of the same track.
            if let Some(t) = v.last_mut() {
                t.sectors += (b + 1).saturating_sub(a);
            }
            continue;
        }
        last = point;
        v.push(Track { no: point as u32, src: s.clone(), at: off, stride: ss, sectors: (b + 1).saturating_sub(a), audio: matches!(e[40], 0 | 255) });
    }
    tracks("C2d", o, v, false)
}
/// cdrdao's TOC, a text beside the .bin.
pub fn open_toc(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() > 1 << 20 {
        return Err(Error::NotArchive);
    }
    let t = text(&s.get(0, s.len() as usize)?);
    let mut v: Vec<Track> = vec![];
    let (mut mode, mut no) = (None, 0);
    let msf = |x: &str| -> Option<u64> {
        let p: Vec<u64> = x.split(':').filter_map(|p| p.parse().ok()).collect();
        if let [m, s, f] = p[..] { Some((m * 60 + s) * 75 + f) } else { None }
    };
    for l in t.lines() {
        let l = l.split("//").next().unwrap_or("").trim();
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.first().copied() {
            Some("TRACK") => {
                no += 1;
                let sub = if w.len() > 2 { 96 } else { 0 };
                mode = Some(match w.get(1).copied().unwrap_or("") {
                    "AUDIO" => (2352 + sub, true),
                    "MODE1" | "MODE2_FORM1" => (2048, false),
                    "MODE2" | "MODE2_FORM_MIX" => (2336, false),
                    "MODE1_RAW" | "MODE2_RAW" => (2352 + sub, false),
                    _ => return Err(Error::Unsupported("this kind of track".into())),
                });
            }
            Some("DATAFILE" | "FILE" | "AUDIOFILE") => {
                let Some((stride, audio)) = mode else { return Err(Error::NotArchive) };
                let mut q = l.split('"');
                let name = q.nth(1).ok_or(Error::NotArchive)?;
                let rest: Vec<&str> = q.next().unwrap_or("").split_whitespace().collect();
                let src = (o.volumes)(name.rsplit(['/', '\\']).next().unwrap_or(name)).ok_or_else(|| Error::Msg(format!("{name} is missing beside this file")))?;
                let mut at = 0;
                let mut nums = vec![];
                for r in rest {
                    if let Some(x) = r.strip_prefix('#') {
                        at += x.parse::<u64>().unwrap_or(0);
                    } else {
                        // Plain numbers count samples.
                        nums.push(msf(r).unwrap_or_else(|| r.parse::<u64>().unwrap_or(0) / 588));
                    }
                }
                let data = w[0] == "DATAFILE";
                if !data {
                    at += nums.first().copied().unwrap_or(0) * stride;
                }
                let n = if data { nums.first() } else { nums.get(1) }.copied().unwrap_or(u64::MAX / 4096);
                // The bytes of cdrdao's sound are the other way round.
                v.push(Track { no, src, at, stride, sectors: n, audio });
            }
            _ => {}
        }
    }
    if v.is_empty() { Err(Error::NotArchive) } else { tracks("CdrdaoToc", o, v, true) }
}
/// BlindWrite: the list of tracks names only what the data shows itself.
pub fn is_blind(h: &[u8]) -> bool {
    h.starts_with(b"BWT4 STREAM SIGN") || h.starts_with(b"BWT5 STREAM SIGN") || h.starts_with(b"BWT6 STREAM SIGN")
}
pub fn open_blind(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_blind(&s.upto(0, 16)?) {
        return Err(Error::NotArchive);
    }
    let (stem, _) = o.name.rsplit_once('.').unwrap_or((&o.name, ""));
    let d = ["b6i", "b5i", "bwi", "B6I", "B5I", "BWI", "iso", "bin"].iter().find_map(|e| (o.volumes)(&format!("{stem}.{e}"))).ok_or_else(|| Error::Msg(format!("the image itself ({stem}.b5i, .b6i or .bwi) is missing beside this file")))?;
    let raw = is_raw(&d.upto(0, 16)?);
    let mut v = vec![];
    if raw {
        // Data tracks have sync marks, sound has none.
        let stride = stride_of(&d, 0);
        let n = d.len() / stride;
        let data = |i: u64| d.get(i * stride, 12).is_ok_and(|b| b[0] == 0 && b[11] == 0 && b[1..11].iter().all(|x| *x == 255));
        let (mut lo, mut hi) = (0, n);
        while hi - lo > 1 {
            let m = (lo + hi) / 2;
            if data(m) { lo = m } else { hi = m }
        }
        v.push(Track { no: 1, src: d.clone(), at: 0, stride, sectors: hi, audio: false });
        if hi < n {
            v.push(Track { no: 2, src: d, at: hi * stride, stride, sectors: n - hi, audio: true });
        }
    } else {
        let iso = d.get(0x8001, 5).is_ok_and(|b| b == b"CD001" || b == b"BEA01");
        let stride = if iso { 2048 } else { 2352 };
        v.push(Track { no: 1, sectors: d.len() / stride, src: d, at: 0, stride, audio: !iso });
    }
    tracks("BlindWrite", o, v, false)
}

// ------------------------------------------------ floppies, virtual disks

struct Bits {
    v: Vec<Source>,
}
fn joined(b: Bits) -> Source {
    Concat::new(b.v)
}
pub fn open_dc42(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x54)?;
    let (d, t) = (be32(&h, 0x40) as u64, be32(&h, 0x44) as u64);
    if h[0] == 0 || h[0] > 63 || be16(&h, 0x52) != 0x100 || d == 0 || d % 512 != 0 || 0x54 + d + t > s.len() {
        return Err(Error::NotArchive);
    }
    one("DiskCopy", o, "img", "", part(&s, 0x54, d), s.len())
}
pub fn open_imd(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !s.upto(0, 4)?.starts_with(b"IMD ") || s.len() > 64 << 20 {
        return Err(Error::NotArchive);
    }
    let b = s.get(0, s.len() as usize)?;
    let e = || dat("ImageDisk track");
    let mut p = b.iter().position(|c| *c == 0x1a).ok_or_else(e)? + 1;
    let mut all: Vec<(u32, u32, u32, Vec<u8>)> = vec![];
    while p + 5 <= b.len() {
        let (c, h, n, z) = (b[p + 1] as u32, b[p + 2], b[p + 3] as usize, b[p + 4]);
        p += 5;
        if z > 6 {
            return Err(e());
        }
        let ids = b.get(p..p + n).ok_or_else(e)?;
        p += n * (1 + (h >> 7) as usize + (h >> 6 & 1) as usize);
        let size = 128usize << z;
        for id in ids {
            let k = *b.get(p).ok_or_else(e)?;
            p += 1;
            let d = match k {
                0 => vec![0; size],
                k if k % 2 == 1 && k < 9 => {
                    p += size;
                    b.get(p - size..p).ok_or_else(e)?.to_vec()
                }
                k if k < 9 => {
                    p += 1;
                    vec![*b.get(p - 1).ok_or_else(e)?; size]
                }
                _ => return Err(e()),
            };
            all.push((c, h as u32 & 15, *id as u32, d));
        }
        if all.len() > 1 << 16 {
            return Err(e());
        }
    }
    all.sort_by_key(|x| (x.0, x.1, x.2));
    one("ImageDisk", o, "img", "", Arc::new(all.into_iter().flat_map(|x| x.3).collect::<Vec<u8>>()), s.len())
}
pub fn open_d88(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 0x2b0)?;
    let l = le32(&h, 0x1c) as u64;
    if l < 0x2b0 || l > s.len() || !matches!(h[0x1b], 0 | 0x10 | 0x20 | 0x30 | 0x40) || h[0x11..0x1a].iter().any(|b| *b != 0) || !matches!(le32(&h, 0x20), 0x2a0 | 0x2b0 | 0x20) {
        return Err(Error::NotArchive);
    }
    let mut v: Vec<(u8, u8, u8, Source)> = vec![];
    for t in h[0x20..0x2b0].chunks(4).map(|b| le32(b, 0) as u64).filter(|t| *t >= 0x2a0 && *t < l) {
        let mut p = t;
        let n = le16(&s.get(p + 4, 2)?, 0).min(256);
        for _ in 0..n {
            let e = s.get(p, 16)?;
            let k = le16(&e, 14) as u64;
            v.push((e[0], e[1], e[2], part(&s, p + 16, k)));
            p += 16 + k;
        }
    }
    v.sort_by_key(|x| (x.0, x.1, x.2));
    one("D88", o, "img", "", joined(Bits { v: v.into_iter().map(|x| x.3).collect() }), s.len())
}
pub fn is_parallels(h: &[u8]) -> bool {
    h.starts_with(b"WithoutFreeSpace") || h.starts_with(b"WithouFreSpacExt")
}
pub fn open_parallels(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 64)?;
    if !is_parallels(&h) {
        return Err(Error::NotArchive);
    }
    let ext = h.starts_with(b"WithouFreSpacExt");
    let (bs, n) = (le32(&h, 28) as u64 * 512, le32(&h, 32) as u64);
    let size = if ext { le64(&h, 36) } else { le32(&h, 36) as u64 }.saturating_mul(512);
    if bs == 0 || bs > 1 << 30 {
        return Err(dat("Parallels header"));
    }
    let k = if ext { bs } else { 512 };
    let e = table(&s, 64, n, 4)?.chunks(4).enumerate().map(|(i, b)| (i as u64 * bs, bs, Some(le32(b, 0) as u64 * k).filter(|p| *p > 0))).collect();
    one("Parallels", o, "img", "", Extents::new(&s, e, size), s.len())
}
/// The two levels of tables of QEMU's QED.
pub fn open_qed(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 64)?;
    if !h.starts_with(b"QED\0") {
        return Err(Error::NotArchive);
    }
    let (bs, tn, feat, l1, size) = (le32(&h, 4) as u64, le32(&h, 8) as u64, le64(&h, 16), le64(&h, 40), le64(&h, 48));
    if !bs.is_power_of_two() || !(4096..=64 << 20).contains(&bs) || !(1..=16).contains(&tn) {
        return Err(dat("QED header"));
    }
    if feat & 1 != 0 {
        return Err(Error::Unsupported("QED images based on another one".into()));
    }
    let each = tn * bs / 8;
    let mut e = vec![];
    for (i, a) in table(&s, l1, each, 8)?.chunks(8).enumerate() {
        let a = le64(a, 0);
        let from = i as u64 * each * bs;
        if a == 0 || from >= size {
            continue;
        }
        for (j, d) in table(&s, a, each, 8)?.chunks(8).enumerate() {
            let d = le64(d, 0);
            if d > 1 {
                e.push((from + j as u64 * bs, bs, Some(d)));
            }
        }
    }
    one("Qed", o, "img", "", Extents::new(&s, e, size), s.len())
}
