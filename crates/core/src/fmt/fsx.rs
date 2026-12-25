//! File systems beyond those of the original program: exFAT, ROMFS, UFS,
//! littlefs, ZealFS and ZFS.
use super::fs::{Blocks, Cached};
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzh::lz4};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
const MAX: usize = 10_000_000;
/// Names come from the image; a slash in one would make up a folder.
fn nm(b: &[u8]) -> String {
    text(cstr(b)).replace('/', "_")
}
fn join(p: &str, n: &str) -> String {
    if p.is_empty() { n.into() } else { format!("{p}/{n}") }
}

// ---------------------------------------------------------------- exFAT

pub fn open_exfat(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 512)?;
    if &h[3..11] != b"EXFAT   " {
        return Err(Error::NotArchive);
    }
    let (bs, sc) = (h[108] as u32, h[109] as u32);
    if !(9..=12).contains(&bs) || bs + sc > 25 {
        return data("exFAT header");
    }
    let cs = 1u64 << (bs + sc);
    let (fat, heap, n) = ((le32(&h, 80) as u64) << bs, (le32(&h, 88) as u64) << bs, le32(&h, 92) as u64);
    let chain = |first: u32, len: u64, flat: bool| -> Result<Source> {
        let k = len.div_ceil(cs);
        let mut ext: Vec<(u64, u64, Option<u64>)> = vec![];
        if first < 2 || k == 0 {
            return Ok(Extents::new(&src, ext, if k == 0 { 0 } else { len }));
        }
        let ok = |c: u32| c >= 2 && (c as u64) < n + 2;
        let at = |c: u32| heap + (c as u64 - 2) * cs;
        if k > n {
            return data("exFAT file size");
        }
        if flat {
            if !ok(first) || first as u64 + k > n + 2 {
                return data("exFAT cluster");
            }
            ext.push((0, k * cs, Some(at(first))));
        } else {
            let mut c = first;
            for i in 0..k {
                if !ok(c) {
                    return data("exFAT cluster chain");
                }
                match ext.last_mut() {
                    Some(e) if e.2.is_some_and(|p| p + e.1 == at(c)) => e.1 += cs,
                    _ => ext.push((i * cs, cs, Some(at(c)))),
                }
                c = le32(&src.get(fat + c as u64 * 4, 4)?, 0);
            }
        }
        Ok(Extents::new(&src, ext, len))
    };
    // The root folder has no size: follow its chain to the end.
    let root = le32(&h, 96);
    let (mut c, mut k) = (root, 0);
    while c >= 2 && (c as u64) < n + 2 && k <= n.min(4096) {
        k += 1;
        c = le32(&src.get(fat + c as u64 * 4, 4)?, 0);
    }
    let mut a = Ranges::new("exFAT");
    a.props.push(("Cluster Size".into(), cs.to_string()));
    let time = |t: u32, ms: u8, tz: u8| -> Option<FileTime> {
        if t >> 21 & 15 == 0 {
            return None;
        }
        let d = unix_from_civil(1980 + (t >> 25) as i64, t >> 21 & 15, t >> 16 & 31, t >> 11 & 31, t >> 5 & 63, (t & 31) * 2);
        // Offsets are signed quarters of an hour; without one it is local.
        let off = if tz & 0x80 != 0 { ((tz << 1) as i8 >> 1) as i64 * 900 } else { local_offset(d, true) };
        Some(from_unix(d - off + (ms / 100) as i64, (ms % 100) as u32 * 10_000_000))
    };
    let mut stack = vec![(chain(root, k * cs, false)?, String::new(), 0)];
    let mut seen = HashSet::new();
    while let Some((d, path, depth)) = stack.pop() {
        if d.len() > 256 << 20 || depth > 255 {
            return data("exFAT folder");
        }
        let b = d.get(0, d.len() as usize)?;
        let r: Vec<&[u8]> = b.chunks_exact(32).collect();
        let mut i = 0;
        while i < r.len() && r[i][0] != 0 {
            let f = r[i];
            i += 1;
            if f[0] == 0x83 && depth == 0 {
                a.props.push(("Volume Name".into(), utf16le(&f[2..2 + 2 * f[1].min(11) as usize])));
            }
            if f[0] != 0x85 {
                continue;
            }
            let sub = r.get(i..i + f[1] as usize).unwrap_or(&[]);
            i += sub.len();
            let Some(s) = sub.first().filter(|s| s[0] == 0xc0) else { continue };
            let mut name = vec![];
            for x in sub.iter().filter(|x| x[0] == 0xc1) {
                name.extend_from_slice(&x[2..]);
            }
            name.truncate(s[3] as usize * 2);
            let p = join(&path, &utf16le(&name).replace('/', "_"));
            let (attr, first, valid, len) = (le16(f, 4) as u32, le32(s, 20), le64(s, 8), le64(s, 24));
            let dir = attr & 16 != 0;
            let mut e = if dir { Entry::dir(&*p) } else { Entry::file(&*p, len) };
            e.attrib = Some(attr);
            e.ctime = time(le32(f, 8), f[20], f[22]);
            e.mtime = time(le32(f, 12), f[21], f[23]);
            e.atime = time(le32(f, 16), 0, f[24]);
            let c = chain(first, len, s[1] & 2 != 0)?;
            if dir {
                if first >= 2 && seen.insert(first) {
                    stack.push((c, p, depth + 1));
                }
                a.add(e, None);
            } else {
                // Beyond the valid length the disk holds old data.
                let c = if valid < len { Extents::new(&c, vec![(0, valid, Some(0))], len) } else { c };
                a.add(e, Some(c));
            }
            if a.items.len() > MAX {
                return data("exFAT folder");
            }
        }
    }
    a.done()
}

// ---------------------------------------------------------------- ROMFS

pub fn open_romfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 64)?;
    if !h.starts_with(b"-rom1fs-") {
        return Err(Error::NotArchive);
    }
    let size = be32(&h, 8) as u64;
    let name = |p: u64| -> Result<(String, u64)> {
        let mut v = vec![];
        loop {
            let b = src.get(p + v.len() as u64, 16)?;
            v.extend_from_slice(&b);
            if b.contains(&0) || v.len() > 4096 {
                return Ok((nm(&v), p + v.len() as u64));
            }
        }
    };
    let (vol, first) = name(16)?;
    let mut a = Ranges::new("ROMFS");
    a.props.push(("Volume Name".into(), vol));
    let mut stack = vec![(first, String::new(), 0)];
    let mut seen = HashSet::new();
    // Where each file starts, for hard links.
    let mut at = HashMap::new();
    let mut links = vec![];
    while let Some((mut p, path, depth)) = stack.pop() {
        while p != 0 && p < size && seen.insert(p) {
            let b = src.get(p, 16)?;
            let (next, info, len) = (be32(&b, 0), be32(&b, 4) as u64, be32(&b, 8) as u64);
            let (n, d) = name(p + 16)?;
            let me = p;
            p = (next & !15) as u64;
            if n == "." || n == ".." || depth > 200 {
                continue;
            }
            let full = join(&path, &n);
            let x = if next & 8 != 0 { 0o111 } else { 0 };
            at.insert(me, full.clone());
            match next & 7 {
                0 => {
                    links.push((a.items.len(), info));
                    a.add(Entry::file(full, 0), None);
                }
                1 => {
                    a.add(Entry { mode: Some(0o40644 | x), ..Entry::dir(&*full) }, None);
                    stack.push((info, full, depth + 1));
                }
                2 => {
                    a.add(Entry { mode: Some(0o100644 | x), ..Entry::file(full, len) }, Some(section(&src, d, len)));
                }
                3 => a.add(Entry { symlink: Some(text(&src.get(d, len.min(4096) as usize)?)), mode: Some(0o120777), ..Entry::file(full, 0) }, None),
                t => a.add(Entry { mode: Some([0o60644, 0o20644, 0o140644, 0o10644][t as usize - 4]), ..Entry::file(full, 0) }, None),
            }
        }
    }
    for (i, to) in links {
        a.items[i].hardlink = at.get(&to).cloned();
    }
    a.done()
}

// ------------------------------------------------------------------ UFS

fn ufs_magic(b: &[u8]) -> Option<(bool, bool)> {
    let m = b.get(1372..1376)?;
    match (le32(m, 0), be32(m, 0)) {
        (0x011954, _) => Some((false, false)),
        (_, 0x011954) => Some((false, true)),
        (0x19540119, _) => Some((true, false)),
        (_, 0x19540119) => Some((true, true)),
        _ => None,
    }
}
pub fn is_ufs(h: &[u8]) -> bool {
    [8192, 65536, 0].iter().any(|o| h.get(*o..).and_then(ufs_magic).is_some())
}
pub fn open_ufs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let (sb, (v2, be)) = [65536u64, 8192, 0, 262144].iter().find_map(|o| src.get(*o, 1376).ok().and_then(|b| ufs_magic(&b).map(|m| (b, m)))).ok_or(Error::NotArchive)?;
    let g2 = move |b: &[u8], o: usize| if be { be16(b, o) } else { le16(b, o) };
    let g4 = move |b: &[u8], o: usize| if be { be32(b, o) } else { le32(b, o) };
    let g8 = move |b: &[u8], o: usize| if be { be64(b, o) } else { le64(b, o) };
    let f = |o: usize| g4(&sb, o) as u64;
    let (iblk, cgo, cgm, bs, fs, frag, inopb, ipg, fpg, ncg) = (f(16), f(24), f(28), f(48), f(52), f(56), f(120), f(184), f(188), f(44));
    if !bs.is_power_of_two() || !fs.is_power_of_two() || !(512..=65536).contains(&fs) || bs > 65536 || bs / fs != frag || inopb == 0 || ipg == 0 || fpg == 0 {
        return data("UFS superblock");
    }
    let is = if v2 { 256 } else { 128 };
    let inode = |i: u32| -> Result<Vec<u8>> {
        let (cg, r) = (i as u64 / ipg, i as u64 % ipg);
        if cg >= ncg {
            return data("UFS inode");
        }
        let start = fpg * cg + if v2 { 0 } else { cgo * (cg & !cgm & 0xffff_ffff) };
        Ok(src.get((start + iblk + r / inopb * frag) * fs + r % inopb * is, is as usize)?)
    };
    let pw = if v2 { 8 } else { 4 };
    let ptr = |b: &[u8], i: usize| if v2 { g8(b, i * 8) } else { g4(b, i * 4) as u64 };
    let per = bs / pw;
    // Data of an inode as extents.
    let body = |n: &[u8], size: u64| -> Result<Source> {
        let k = size.div_ceil(bs);
        if k > src.len() / fs + (1 << 32) || k > 1 << 34 {
            return data("UFS file size");
        }
        let p = &n[if v2 { 112 } else { 40 }..];
        let mut ext: Vec<(u64, u64, Option<u64>)> = vec![];
        let put = |i: u64, a: u64, ext: &mut Vec<(u64, u64, Option<u64>)>| {
            if a == 0 {
                return;
            }
            let (l, a) = (i * bs, a * fs);
            match ext.last_mut() {
                Some(e) if e.0 + e.1 == l && e.2 == Some(a.wrapping_sub(e.1)) => e.1 += bs,
                _ => ext.push((l, bs, Some(a))),
            }
        };
        for i in 0..k.min(12) {
            put(i, ptr(p, i as usize), &mut ext);
        }
        // (block, level, first index) of indirect blocks, in file order.
        let mut st = vec![];
        let (mut first, mut span) = (12, per);
        for l in 0..3u32 {
            if first < k {
                st.push((ptr(p, 12 + l as usize), l, first));
            }
            first += span;
            span = span.saturating_mul(per);
        }
        st.reverse();
        let mut reads = 0u64;
        while let Some((a, l, first)) = st.pop() {
            if a == 0 {
                continue;
            }
            reads += 1;
            if reads > src.len() / bs + 16 {
                return data("UFS block map");
            }
            let b = src.get(a * fs, bs as usize)?;
            if l == 0 {
                for i in 0..per.min(k.saturating_sub(first)) {
                    put(first + i, ptr(&b, i as usize), &mut ext);
                }
            } else {
                let sp = per.pow(l);
                for i in (0..per).rev().filter(|i| first + i * sp < k) {
                    st.push((ptr(&b, i as usize), l - 1, first + i * sp));
                }
            }
        }
        Ok(Extents::new(&src, ext, size))
    };
    let mut a = Ranges::new(if v2 { "UFS2" } else { "UFS1" });
    a.props.push(("Cluster Size".into(), bs.to_string()));
    let mut stack = vec![(2u32, String::new(), 0)];
    let mut seen: HashMap<u32, String> = HashMap::new();
    while let Some((i, path, depth)) = stack.pop() {
        let n = inode(i)?;
        let mode = g2(&n, 0) as u32;
        let (size, uid, gid, mt) = if v2 { (g8(&n, 16), g4(&n, 4), g4(&n, 8), (g8(&n, 40) as i64, g4(&n, 68))) } else { (g8(&n, 8), g4(&n, 112), g4(&n, 116), (g4(&n, 24) as i32 as i64, g4(&n, 28))) };
        let ty = mode & 0o170000;
        let mut e = Entry { mode: Some(mode), user: uid.to_string(), group: gid.to_string(), mtime: Some(from_unix(mt.0, mt.1.min(999_999_999))), ..Entry::file(&*path, size) };
        if ty != 0o040000 && g2(&n, 2) > 1 {
            if let Some(p) = seen.get(&i) {
                e.hardlink = Some(p.clone());
                e.size = Some(0);
                a.add(e, None);
                continue;
            }
            seen.insert(i, path.clone());
        }
        match ty {
            0o040000 => {
                if depth > 500 || depth > 0 && seen.insert(i, path.clone()).is_some() || size > 1 << 30 {
                    return data("UFS folder");
                }
                if depth > 0 {
                    e = Entry { size: None, packed: None, is_dir: true, ..e };
                    a.add(e, None);
                }
                let b = body(&n, size)?.get(0, size as usize)?;
                let mut p = 0;
                let mut subs = vec![];
                while p + 8 <= b.len() {
                    let (ino, rl, nl) = (g4(&b, p), g2(&b, p + 4) as usize, b[p + 7] as usize);
                    if rl < 8 || p + rl > b.len() || nl + 8 > rl {
                        return data("UFS folder");
                    }
                    let nn = &b[p + 8..p + 8 + nl];
                    if ino != 0 && nn != b"." && nn != b".." {
                        subs.push((ino, join(&path, &nm(nn)), depth + 1));
                    }
                    p += rl;
                }
                if a.items.len() + subs.len() > MAX {
                    return data("UFS folder");
                }
                subs.reverse();
                stack.extend(subs);
            }
            0o120000 => {
                let o = if v2 { 112 } else { 40 };
                let t = if size < if v2 { 120 } else { 60 } { n[o..o + size as usize].to_vec() } else { body(&n, size)?.get(0, size.min(65536) as usize)? };
                e.symlink = Some(text(&t));
                e.size = Some(0);
                a.add(e, None);
            }
            0o100000 => {
                let s = body(&n, size)?;
                a.add(e, Some(s));
            }
            _ => {
                e.size = Some(0);
                a.add(e, None);
            }
        }
    }
    a.done()
}

// ------------------------------------------------------------- littlefs

pub fn is_lfs(h: &[u8]) -> bool {
    h.get(8..16) == Some(b"littlefs")
}
#[derive(Default, Clone)]
struct LfsItem {
    ty: u32,
    name: String,
    /// Structure type and its data.
    st: Option<(u32, Vec<u8>)>,
}
struct Lfs {
    src: Source,
    bs: u64,
}
impl Lfs {
    /// Replays the log of one block; returns revision, items and next pair.
    #[allow(clippy::type_complexity)]
    fn block(&self, n: u32) -> Option<(u32, Vec<LfsItem>, Option<(bool, u32, u32)>)> {
        let b = self.src.get((n as u64).checked_mul(self.bs)?, self.bs as usize).ok()?;
        let rev = le32(&b, 0);
        let mut crc = Lcrc(!0);
        crc.up(&b[..4]);
        let (mut p, mut last) = (4usize, !0u32);
        let (mut items, mut tail): (Vec<LfsItem>, _) = (vec![], None);
        let mut good = None;
        while p + 4 <= b.len() {
            let tag = be32(&b, p) ^ last;
            if tag >> 31 == 1 {
                break;
            }
            let (ty, id, len) = (tag >> 20 & 0x7ff, (tag >> 10 & 0x3ff) as usize, tag & 0x3ff);
            let n = if len == 0x3ff { 0 } else { len as usize };
            let d = b.get(p + 4..p + 4 + n)?;
            last = tag;
            if ty >> 8 == 5 && ty != 0x5ff {
                // End of a commit: only now does what came before count.
                crc.up(&b[p..p + 4]);
                if d.len() < 4 || le32(d, 0) != crc.0 && !cfg!(r7z_fuzz) {
                    break;
                }
                last ^= (ty & 1) << 31;
                crc = Lcrc(!0);
                good = Some((rev, items.clone(), tail));
                p += 4 + n;
                continue;
            }
            crc.up(&b[p..p + 4 + n]);
            p += 4 + n;
            match ty >> 8 {
                0 => {
                    if id >= items.len() {
                        items.resize(id + 1, LfsItem::default());
                    }
                    items[id].ty = ty;
                    items[id].name = nm(d);
                }
                2 => {
                    if id >= items.len() {
                        items.resize(id + 1, LfsItem::default());
                    }
                    items[id].st = Some((ty, d.to_vec()));
                }
                4 if ty == 0x401 && id <= items.len() => items.insert(id, LfsItem::default()),
                4 if ty == 0x4ff && id < items.len() => drop(items.remove(id)),
                6 if d.len() >= 8 => tail = Some((ty & 1 != 0, le32(d, 0), le32(d, 4))),
                _ => {}
            }
        }
        good
    }
    fn pair(&self, a: u32, b: u32) -> Result<(Vec<LfsItem>, Option<(bool, u32, u32)>)> {
        let (x, y) = (self.block(a), self.block(b));
        // Revisions wrap around, so compare their distance.
        let r = match (x, y) {
            (Some(x), Some(y)) => if (y.0.wrapping_sub(x.0) as i32) > 0 { y } else { x },
            (Some(x), None) | (None, Some(x)) => x,
            _ => return data("littlefs metadata"),
        };
        Ok((r.1, r.2))
    }
    fn file(&self, head: u32, size: u64) -> Result<Source> {
        // Blocks form a list from the last to the first; block n starts
        // with one pointer per trailing zero bit of n, plus one.
        let ptrs = |i: u64| if i == 0 { 0 } else { (i.trailing_zeros() as u64 + 1) * 4 };
        let (mut i, mut pos) = (0u64, 0u64);
        if size > self.src.len() {
            return data("littlefs file size");
        }
        while pos + self.bs - ptrs(i) < size {
            pos += self.bs - ptrs(i);
            i += 1;
        }
        let mut ext = vec![];
        let mut b = head as u64;
        loop {
            ext.push((pos, self.bs - ptrs(i), Some(b * self.bs + ptrs(i))));
            if i == 0 {
                break;
            }
            b = le32(&self.src.get(b * self.bs, 4)?, 0) as u64;
            i -= 1;
            pos -= self.bs - ptrs(i);
        }
        Ok(Extents::new(&self.src, ext, size))
    }
}
/// CRC-32 without the final inversion.
struct Lcrc(u32);
impl Lcrc {
    fn up(&mut self, b: &[u8]) {
        let mut h = crc32fast::Hasher::new_with_initial(!self.0);
        h.update(b);
        self.0 = !h.finalize();
    }
}
pub fn open_lfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 64)?;
    if !is_lfs(&h) {
        return Err(Error::NotArchive);
    }
    let (ver, bs) = (le32(&h, 20), le32(&h, 24) as u64);
    if ver >> 16 != 2 {
        return unsup(format!("littlefs version {}", ver >> 16));
    }
    if !(128..=1 << 26).contains(&bs) || bs > src.len() {
        return data("littlefs superblock");
    }
    let fs = Lfs { src: src.clone(), bs };
    let mut a = Ranges::new("littlefs");
    a.props = vec![("Version".into(), format!("{}.{}", ver >> 16, ver & 0xffff)), ("Cluster Size".into(), bs.to_string())];
    let mut stack = vec![((0u32, 1u32), String::new(), 0)];
    let mut seen = HashSet::new();
    while let Some((p, path, depth)) = stack.pop() {
        let mut p = p;
        loop {
            if !seen.insert(p) || depth > 500 {
                return data("littlefs folder loop");
            }
            let (items, tail) = fs.pair(p.0, p.1)?;
            for x in items {
                let Some((st, d)) = x.st else { continue };
                let full = join(&path, &x.name);
                match (x.ty, st) {
                    (2, 0x200) if d.len() >= 8 => {
                        a.add(Entry::dir(&*full), None);
                        stack.push(((le32(&d, 0), le32(&d, 4)), full, depth + 1));
                    }
                    (1, 0x201) => a.add(Entry::file(full, d.len() as u64), Some(Arc::new(d))),
                    (1, 0x202) if d.len() >= 8 => {
                        let n = le32(&d, 4) as u64;
                        a.add(Entry::file(full, n), Some(fs.file(le32(&d, 0), n)?));
                    }
                    _ => {}
                }
            }
            match tail {
                Some((true, x, y)) => p = (x, y),
                _ => break,
            }
        }
    }
    a.done()
}

// --------------------------------------------------------------- ZealFS

pub fn open_zeal(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 64)?;
    if h[0] != b'Z' || !matches!(h[1], 1 | 2) {
        return Err(Error::NotArchive);
    }
    let v2 = h[1] == 2;
    let ps = if v2 { 256usize << h[6].min(8) } else { 256 };
    let pages = if v2 { le16(&h, 2) as usize * 8 } else { h[2] as usize * 8 };
    if pages < 8 || (pages * ps) as u64 > src.len() {
        return data("ZealFS header");
    }
    let img = src.get(0, pages * ps)?;
    // Version 2 chains pages in a table; version 1 in each page.
    let next = |p: usize| -> usize {
        if !v2 {
            img[p * ps] as usize
        } else if ps == 256 {
            img.get(ps + p).map_or(0, |x| *x as usize)
        } else {
            le16(&img, ps + p * 2) as usize
        }
    };
    let time = |b: &[u8]| {
        let d = |i: usize| (b[i] >> 4) as u32 * 10 + (b[i] & 15) as u32;
        let (y, m, da) = ((d(0) * 100 + d(1)) as i64, d(2), d(3));
        if !(1970..=2999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&da) {
            return None;
        }
        let t = unix_from_civil(y, m, da, d(5), d(6), d(7));
        Some(from_unix(t - local_offset(t, true), 0))
    };
    let mut a = Ranges::new("ZealFS");
    a.props.push(("Version".into(), h[1].to_string()));
    let hd = if v2 { (7 + le16(&h, 2) as usize).next_multiple_of(32) } else { 64 };
    let mut stack = vec![(0usize, hd, String::new(), 0)];
    let mut seen = HashSet::from([0]);
    while let Some((mut p, mut off, path, depth)) = stack.pop() {
        loop {
            for r in img[p * ps + off.min(ps)..(p + 1) * ps].chunks_exact(32).filter(|r| r[0] & 0x80 != 0) {
                let full = join(&path, &nm(&r[1..17]));
                let (st, size, t) = if v2 { (le16(r, 17) as usize, le32(r, 19) as usize, &r[23..31]) } else { (r[17] as usize, le16(r, 18) as usize, &r[20..28]) };
                if st >= pages || depth > 100 {
                    return data("ZealFS entry");
                }
                if r[0] & 1 != 0 {
                    if !seen.insert(st) {
                        return data("ZealFS folder loop");
                    }
                    a.add(Entry { ctime: time(t), mtime: time(t), ..Entry::dir(&*full) }, None);
                    stack.push((st, 0, full, depth + 1));
                    continue;
                }
                let mut d = vec![];
                let (mut q, h) = (st, !v2 as usize);
                while d.len() < size && size <= img.len() {
                    if q == 0 || q >= pages {
                        return data("ZealFS page chain");
                    }
                    d.extend_from_slice(&img[q * ps + h..(q + 1) * ps]);
                    q = next(q);
                }
                d.truncate(size);
                a.add(Entry { ctime: time(t), mtime: time(t), ..Entry::file(full, size as u64) }, Some(Arc::new(d)));
            }
            p = if v2 { next(p) } else { 0 };
            off = 0;
            if p == 0 {
                break;
            }
            if p >= pages || !seen.insert(p) {
                return data("ZealFS page chain");
            }
        }
    }
    a.done()
}

// ------------------------------------------------------------------ ZFS

pub fn is_zfs(h: &[u8]) -> bool {
    h.len() > 0x4100 && h[0x4000] <= 1 && h[0x4001] <= 1 && h[0x4000..0x4080].windows(7).any(|w| w == b"version")
}
#[derive(Clone)]
struct Bp(Vec<u8>);
struct Zfs {
    src: Source,
    be: bool,
}
#[derive(Clone)]
struct Dnode {
    b: Vec<u8>,
    /// Block size, levels, indirect block shift, used blocks.
    bs: u64,
    lv: u32,
    is: u32,
    max: u64,
}
impl Zfs {
    fn u16(&self, b: &[u8], o: usize) -> u16 {
        if self.be { be16(b, o) } else { le16(b, o) }
    }
    fn u32(&self, b: &[u8], o: usize) -> u32 {
        if self.be { be32(b, o) } else { le32(b, o) }
    }
    fn u64(&self, b: &[u8], o: usize) -> u64 {
        if self.be { be64(b, o) } else { le64(b, o) }
    }
    fn hole(&self, p: &[u8]) -> bool {
        p[..48].iter().all(|x| *x == 0)
    }
    fn read(&self, p: &Bp) -> Result<Vec<u8>> {
        let p = &p.0;
        let w = self.u64(p, 48);
        let comp = w >> 32 & 0x7f;
        if w >> 39 & 1 == 1 {
            // Small blocks live inside the pointer itself.
            let (ls, ps) = ((w & 0x1ff_ffff) as usize + 1, (w >> 25 & 0x7f) as usize + 1);
            let mut d = p[..48].to_vec();
            d.extend_from_slice(&p[56..80]);
            d.extend_from_slice(&p[88..128]);
            return self.unpack(d.get(..ps).ok_or(dat("ZFS block"))?, comp, ls);
        }
        let (ls, ps) = (((w & 0xffff) as usize + 1) * 512, ((w >> 16 & 0xffff) as usize + 1) * 512);
        let mut err = dat("ZFS block pointer");
        for i in 0..3 {
            let (a, o) = (self.u64(p, i * 16), self.u64(p, i * 16 + 8));
            if a == 0 && o == 0 {
                continue;
            }
            if a >> 32 & 0xffffff != 0 {
                err = Error::Unsupported("ZFS pool with several devices".into());
                continue;
            }
            if o >> 63 == 1 {
                err = Error::Unsupported("ZFS gang block".into());
                continue;
            }
            match self.src.get((o << 9) + 0x400000, ps).map_err(Error::from).and_then(|b| self.unpack(&b, comp, ls)) {
                Ok(b) => return Ok(b),
                Err(e) => err = e,
            }
        }
        Err(err)
    }
    fn unpack(&self, b: &[u8], comp: u64, n: usize) -> Result<Vec<u8>> {
        if n > 16 << 20 {
            return data("ZFS block size");
        }
        let mut v = match comp {
            2 => b.to_vec(),
            1 | 3 => lzjb(b, n)?,
            4 => vec![],
            5..=13 => {
                let mut v = vec![];
                Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false).take(n as u64).read_to_end(&mut v)?;
                v
            }
            14 => {
                // Runs of zeros only.
                let (mut v, mut i) = (Vec::with_capacity(n), 0);
                while i < b.len() && v.len() < n {
                    let c = b[i] as usize;
                    i += 1;
                    if c < 64 {
                        v.extend_from_slice(b.get(i..i + c + 1).ok_or(dat("ZFS ZLE"))?);
                        i += c + 1;
                    } else {
                        v.resize((v.len() + c - 63).min(n), 0);
                    }
                }
                v
            }
            15 => {
                let k = be32(b.get(..4).ok_or(dat("ZFS LZ4"))?, 0) as usize;
                lz4(b.get(4..k.saturating_add(4)).ok_or(dat("ZFS LZ4"))?, n)?
            }
            16 => {
                let k = be32(b.get(..8).ok_or(dat("ZFS ZSTD"))?, 0) as usize;
                let mut d = vec![0x28, 0xb5, 0x2f, 0xfd];
                d.extend_from_slice(b.get(8..k.saturating_add(8)).ok_or(dat("ZFS ZSTD"))?);
                let mut v = vec![];
                crate::codec::zstd::ZstdDecoder::new(ByteIn::new(Box::new(io::Cursor::new(d)))).take(n as u64).read_to_end(&mut v)?;
                v
            }
            c => return unsup(format!("ZFS compression {c}")),
        };
        if v.len() < n && comp != 2 && comp != 4 && comp != 14 {
            return data("ZFS block");
        }
        v.resize(n, 0);
        Ok(v)
    }
    fn dnode(&self, b: &[u8]) -> Result<Dnode> {
        let d = Dnode { bs: self.u16(b, 8) as u64 * 512, lv: b[2] as u32, is: b[1] as u32, max: self.u64(b, 16), b: b.to_vec() };
        if d.bs == 0 || d.lv == 0 || d.lv > 8 || !(10..=24).contains(&d.is) || !(1..=3).contains(&b[3]) {
            return data("ZFS dnode");
        }
        Ok(d)
    }
    /// Block `i` of an object; `None` is a hole.
    fn block(&self, d: &Dnode, i: u64) -> Result<Option<Vec<u8>>> {
        if i > d.max {
            return Ok(None);
        }
        let sh = d.is - 7;
        let mut l = d.lv - 1;
        let at = |l: u32| i.checked_shr(l * sh).unwrap_or(0);
        let k = at(l) as usize;
        if k >= d.b[3] as usize {
            return data("ZFS block number");
        }
        let mut p = Bp(d.b[64 + k * 128..192 + k * 128].to_vec());
        loop {
            if self.hole(&p.0) {
                return Ok(None);
            }
            let b = self.read(&p)?;
            if l == 0 {
                return Ok(Some(b));
            }
            l -= 1;
            let k = (at(l) & ((1 << sh) - 1)) as usize * 128;
            p = Bp(b.get(k..k + 128).ok_or(dat("ZFS indirect block"))?.to_vec());
        }
    }
    fn object(&self, os: &Dnode, i: u64) -> Result<Dnode> {
        let o = i.checked_mul(512).ok_or(dat("ZFS object"))?;
        let b = self.block(os, o / os.bs)?.ok_or(dat("ZFS object"))?;
        let k = (o % os.bs) as usize;
        // Dnodes can take several slots of 512 bytes.
        let n = (b.get(k + 12).copied().unwrap_or(0) as usize + 1) * 512;
        self.dnode(b.get(k..(k + n).min(b.len())).ok_or(dat("ZFS object"))?)
    }
    fn bonus<'a>(&self, d: &'a Dnode) -> &'a [u8] {
        let o = 64 + d.b[3] as usize * 128;
        d.b.get(o..o + self.u16(&d.b, 10) as usize).unwrap_or(&[])
    }
    fn zap(&self, d: &Dnode) -> Result<Vec<(String, u64)>> {
        let b = self.block(d, 0)?.ok_or(dat("ZFS directory"))?;
        let mut out = vec![];
        match self.u64(&b, 0) {
            0x8000000000000003 => {
                for e in b[64..].chunks_exact(64).filter(|e| e[14] != 0) {
                    out.push((nm(&e[14..]), self.u64(e, 0)));
                }
            }
            0x8000000000000001 => {
                for i in 1..=d.max {
                    if d.max > src_blocks(self.src.len()) {
                        return data("ZFS directory");
                    }
                    let Some(b) = self.block(d, i)? else { continue };
                    if self.u64(&b, 0) != 0x8000000000000000 {
                        continue;
                    }
                    let c0 = 48 + b.len() / 32 * 2;
                    let chunk = |k: u16| b.get(c0 + k as usize * 24..c0 + k as usize * 24 + 24);
                    let array = |mut k: u16, n: usize| -> Vec<u8> {
                        let mut v = vec![];
                        while let Some(c) = chunk(k).filter(|c| c[0] == 251 && v.len() < n) {
                            v.extend_from_slice(&c[1..22]);
                            k = self.u16(c, 22);
                        }
                        v.truncate(n);
                        v
                    };
                    for k in 0..(b.len() - c0) / 24 {
                        let Some(c) = chunk(k as u16).filter(|c| c[0] == 252) else { continue };
                        let v = array(self.u16(c, 8), c[1] as usize * self.u16(c, 10) as usize);
                        let name = array(self.u16(c, 4), self.u16(c, 6) as usize);
                        if v.len() >= 8 && c[1] == 8 {
                            out.push((nm(&name), be64(&v, 0)));
                        }
                    }
                    if out.len() > MAX {
                        return data("ZFS directory");
                    }
                }
            }
            _ => return data("ZFS directory"),
        }
        Ok(out)
    }
    fn stat(&self, d: &Dnode) -> (u32, u64, i64, u32, u32, Vec<u8>) {
        let b = self.bonus(d);
        if d.b[4] == 17 && b.len() >= 264 {
            // The old fixed layout.
            return (self.u64(b, 72) as u32, self.u64(b, 80), self.u64(b, 16) as i64, self.u64(b, 136) as u32, self.u64(b, 144) as u32, b[264..].to_vec());
        }
        if b.len() < 88 || self.u32(b, 0) != 0x2f505a {
            return (0, 0, 0, 0, 0, vec![]);
        }
        // System attributes: the usual ones come first in a fixed order.
        let h = (self.u16(b, 4) >> 10) as usize * 8;
        let a = b.get(h..).unwrap_or(&[]);
        if a.len() < 88 {
            return (0, 0, 0, 0, 0, vec![]);
        }
        (self.u64(a, 0) as u32, self.u64(a, 8), self.u64(a, 72) as i64, self.u64(a, 24) as u32, self.u64(a, 32) as u32, a.get(160..).unwrap_or(&[]).to_vec())
    }
}
fn src_blocks(n: u64) -> u64 {
    n / 512
}
fn lzjb(b: &[u8], n: usize) -> Result<Vec<u8>> {
    let mut o: Vec<u8> = Vec::with_capacity(n);
    let mut i = 0;
    let (mut map, mut bit) = (0u8, 8);
    let g = |i: &mut usize| -> Result<u8> {
        *i += 1;
        b.get(*i - 1).copied().ok_or(dat("ZFS LZJB"))
    };
    while o.len() < n {
        if bit == 8 {
            map = g(&mut i)?;
            bit = 0;
        }
        if map >> bit & 1 == 1 {
            let (x, y) = (g(&mut i)? as usize, g(&mut i)? as usize);
            let (l, d) = ((x >> 2) + 3, (x & 3) << 8 | y);
            if d == 0 || d > o.len() {
                return data("ZFS LZJB");
            }
            let l = l.min(n - o.len());
            crate::codec::lz4::repeat(&mut o, d, l);
        } else {
            o.push(g(&mut i)?);
        }
        bit += 1;
    }
    Ok(o)
}
struct ZfsFile {
    z: Arc<Zfs>,
    d: Dnode,
    size: u64,
}
impl Blocks for ZfsFile {
    fn block_size(&self) -> u64 {
        self.d.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        Ok(self.z.block(&self.d, i)?.unwrap_or_else(|| vec![0; self.d.bs as usize]))
    }
}
pub fn open_zfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_zfs(&src.upto(0, 0x4200)?) {
        return Err(Error::NotArchive);
    }
    let nv = src.get(0x4000, 0x1c000)?;
    let has = |s: &[u8]| nv.windows(s.len()).any(|w| w == s);
    if has(b"raidz") || has(b"draid") {
        return unsup("ZFS RAID-Z");
    }
    // The newest of the root records in the four labels.
    let mut best: Option<(u64, u64, bool, Vec<u8>)> = None;
    let end = src.len() / 0x40000 * 0x40000;
    for l in [0, 0x40000, end.saturating_sub(0x80000), end.saturating_sub(0x40000)] {
        for i in 0..128 {
            let Ok(u) = src.get(l + 0x20000 + i * 1024, 168) else { break };
            let be = match (le64(&u, 0), be64(&u, 0)) {
                (0xbab10c, _) => false,
                (_, 0xbab10c) => true,
                _ => continue,
            };
            let g = |o: usize| if be { be64(&u, o) } else { le64(&u, o) };
            let k = (g(16), g(32));
            if best.as_ref().map_or(true, |b| k > (b.0, b.1)) {
                best = Some((k.0, k.1, be, u[40..168].to_vec()));
            }
        }
    }
    let (_, _, be, root) = best.ok_or(dat("ZFS root record"))?;
    let z = Arc::new(Zfs { src: src.clone(), be });
    let mos = z.dnode(&z.read(&Bp(root))?[..512])?;
    let find = |d: &Dnode, n: &str| -> Result<u64> { z.zap(d)?.into_iter().find(|x| x.0 == n).map(|x| x.1).ok_or(dat("ZFS directory")) };
    let first = find(&z.object(&mos, 1)?, "root_dataset")?;
    let mut a = Ranges::new("ZFS");
    let mut dirs = vec![(first, String::new(), 0)];
    let mut seen = HashSet::new();
    let mut any_child = false;
    let mut sets = vec![];
    while let Some((o, path, depth)) = dirs.pop() {
        if depth > 64 || !seen.insert(o) || seen.len() > 100_000 {
            return data("ZFS datasets");
        }
        let d = z.object(&mos, o)?;
        let b = z.bonus(&d);
        if b.len() < 40 {
            return data("ZFS dataset");
        }
        let (head, kids) = (z.u64(b, 8), z.u64(b, 32));
        if head != 0 {
            sets.push((head, path.clone()));
        }
        if kids != 0 {
            for (n, o) in z.zap(&z.object(&mos, kids)?)? {
                // Names with $ are bookkeeping of the pool.
                if !n.starts_with(['$', '%']) {
                    any_child = true;
                    dirs.push((o, join(&path, &n), depth + 1));
                }
            }
        }
    }
    sets.sort_by(|a, b| a.1.cmp(&b.1));
    for (o, base) in sets {
        let r = (|| -> Result<()> {
            let ds = z.object(&mos, o)?;
            let b = z.bonus(&ds);
            let p = b.get(128..256).ok_or(dat("ZFS dataset"))?;
            if z.hole(p) {
                return Ok(());
            }
            let os = z.read(&Bp(p.to_vec()))?;
            let ty = z.u64(&os, 704);
            let meta = z.dnode(&os[..512])?;
            if ty == 3 {
                // A volume: one big file.
                let d = z.object(&meta, 1)?;
                let size = z.zap(&z.object(&meta, 2)?)?.into_iter().find(|x| x.0 == "size").map_or((d.max + 1) * d.bs, |x| x.1);
                a.add(Entry::file(format!("{}.img", if base.is_empty() { "volume" } else { &base }), size), Some(Cached::new(ZfsFile { z: z.clone(), d, size })));
                return Ok(());
            }
            if ty != 2 {
                return Ok(());
            }
            if any_child && !base.is_empty() {
                a.add(Entry::dir(&*base), None);
            }
            let top = find(&z.object(&meta, 1)?, "ROOT")?;
            let mut stack = vec![(top, base.clone(), 0)];
            let mut seen = HashSet::from([top]);
            while let Some((o, path, depth)) = stack.pop() {
                for (n, v) in z.zap(&z.object(&meta, o)?)? {
                    let (ty, id) = (v >> 60, v & 0xffff_ffff_ffff);
                    let full = join(&path, &n);
                    let d = z.object(&meta, id)?;
                    let (mode, size, mt, uid, gid, tail) = z.stat(&d);
                    let mut e = Entry { mode: Some(mode & 0xffff), mtime: Some(from_unix(mt, 0)), user: uid.to_string(), group: gid.to_string(), ..Entry::file(&*full, size) };
                    match if mode & 0o170000 == 0 { ty as u32 } else { mode >> 12 & 15 } {
                        4 => {
                            (e.is_dir, e.size, e.packed) = (true, None, None);
                            a.add(e, None);
                            if depth < 500 && seen.insert(id) {
                                stack.push((id, full, depth + 1));
                            }
                        }
                        8 => {
                            // Checked against the block map, not trusted.
                            if size > (d.max + 1).saturating_mul(d.bs) {
                                return data("ZFS file size");
                            }
                            a.add(e, Some(Cached::new(ZfsFile { z: z.clone(), d, size })));
                        }
                        10 => {
                            let t = match tail.get(..size as usize) {
                                Some(t) => t.to_vec(),
                                None => z.block(&d, 0)?.unwrap_or_default().into_iter().take(size as usize).collect(),
                            };
                            e.symlink = Some(text(&t));
                            e.size = Some(0);
                            a.add(e, None);
                        }
                        _ => {
                            e.size = Some(0);
                            a.add(e, None);
                        }
                    }
                    if a.items.len() > MAX {
                        return data("ZFS directory");
                    }
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            // One unreadable or encrypted dataset does not hide the others.
            a.props.push(("Warning".into(), format!("{base}: {e}")));
            if !any_child {
                return Err(e);
            }
        }
    }
    a.done()
}
