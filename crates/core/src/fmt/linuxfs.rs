//! File systems of Linux: Btrfs and XFS.
use super::disk::crc32c;
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzh::lzo1x, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, Cursor, Read};
use std::sync::{Arc, Mutex};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// Entries, more than this and it is damage.
const MAX: usize = 20_000_000;
fn join(dir: &str, n: &str) -> String {
    if dir.is_empty() { n.into() } else { format!("{dir}/{n}") }
}

// ----------------------------------------------------------------- btrfs

pub fn is_btrfs(h: &[u8]) -> bool {
    h.len() >= 0x10048 && h[0x10040..0x10048] == *b"_BHRfS_M"
}
struct Chunk {
    len: u64,
    kind: u64,
    /// Copies on this disk.
    at: Vec<u64>,
    copies: usize,
}
struct Btrfs {
    src: Source,
    node: usize,
    sector: usize,
    csum: u16,
    dev: u64,
    chunks: std::collections::BTreeMap<u64, Chunk>,
}
type Key = (u64, u8, u64);
fn key(b: &[u8], o: usize) -> Key {
    (le64(b, o), b[o + 8], le64(b, o + 9))
}
impl Btrfs {
    fn chunk(&mut self, start: u64, b: &[u8]) -> Result<()> {
        let e = || dat("Btrfs chunk");
        if b.len() < 48 {
            return Err(e());
        }
        let n = le16(b, 44) as usize;
        let s = b.get(48..48 + n * 32).ok_or_else(e)?;
        let at = s.chunks_exact(32).filter(|s| le64(s, 0) == self.dev).map(|s| le64(s, 8)).collect();
        self.chunks.insert(start, Chunk { len: le64(b, 0), kind: le64(b, 24), at, copies: n });
        Ok(())
    }
    /// Places on the disk of something at this logical address.
    fn map(&self, l: u64, n: u64) -> Result<Vec<u64>> {
        let (s, c) = self.chunks.range(..=l).next_back().ok_or_else(|| dat("Btrfs address"))?;
        let o = l - s;
        if o >= c.len || n > c.len - o {
            return Err(dat("Btrfs address"));
        }
        // Data split over disks: RAID 0, 10, 5 and 6.
        if c.kind & (8 | 0x40 | 0x80 | 0x100) != 0 && c.copies > 1 {
            return unsup("Btrfs spread over several disks");
        }
        if c.at.is_empty() {
            return unsup("Btrfs with data on another disk");
        }
        Ok(c.at.iter().map(|a| a.saturating_add(o)).collect())
    }
    fn block(&self, l: u64) -> Result<Vec<u8>> {
        let mut bad = dat("Btrfs block");
        for p in self.map(l, self.node as u64)? {
            let b = match self.src.get(p, self.node) {
                Ok(b) => b,
                Err(e) => {
                    bad = e.into();
                    continue;
                }
            };
            if le64(&b, 48) == l && (cfg!(r7z_fuzz) || self.csum != 0 || crc32c(&b[32..]) == le32(&b, 0)) {
                return Ok(b);
            }
        }
        Err(bad)
    }
    /// Calls for all items of a tree, or those of a part of it.
    fn walk(&self, root: u64, level: u8, seen: &mut HashSet<u64>, left: &mut u64, f: &mut dyn FnMut(Key, &[u8]) -> Result<()>) -> Result<()> {
        if !seen.insert(root) || level > 8 {
            return Err(dat("Btrfs tree"));
        }
        *left = left.checked_sub(1).ok_or_else(|| dat("Btrfs tree too large"))?;
        let b = self.block(root)?;
        let n = le32(&b, 96) as usize;
        if b[100] != level || n > (self.node - 101) / if level == 0 { 25 } else { 33 } {
            return Err(dat("Btrfs tree"));
        }
        for i in 0..n {
            if level == 0 {
                let o = 101 + i * 25;
                let (at, l) = (le32(&b, o + 17) as usize, le32(&b, o + 21) as usize);
                f(key(&b, o), b.get(101usize.saturating_add(at)..101usize.saturating_add(at).saturating_add(l)).ok_or_else(|| dat("Btrfs item"))?)?;
            } else {
                self.walk(le64(&b, 101 + i * 33 + 17), level - 1, seen, left, f)?;
            }
        }
        Ok(())
    }
    fn unpack(&self, how: u8, b: &[u8], size: usize) -> Result<Vec<u8>> {
        let mut v = Vec::with_capacity(size);
        match how {
            0 => v.extend(&b[..b.len().min(size)]),
            1 => {
                let r = Inflate::new(ByteIn::new(Box::new(Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false);
                r.take(size as u64).read_to_end(&mut v)?;
            }
            2 => {
                let e = || dat("Btrfs LZO data");
                let end = le32(b.get(..4).ok_or_else(e)?, 0) as usize;
                let mut p = 4;
                while p + 4 <= end.min(b.len()) && v.len() < size {
                    // The length of a piece never goes over the end of a sector.
                    if self.sector - p % self.sector < 4 {
                        p = p.next_multiple_of(self.sector);
                        continue;
                    }
                    let n = le32(b, p) as usize;
                    p += 4;
                    v.extend(lzo1x(b.get(p..p.saturating_add(n)).ok_or_else(e)?, self.sector)?);
                    p += n;
                }
            }
            3 => {
                // What follows the frame is only padding.
                let n = zstd_frame(b).ok_or_else(|| dat("Btrfs Zstandard data"))?;
                let r = ZstdDecoder::new(ByteIn::new(Box::new(Cursor::new(b[..n].to_vec()))));
                r.take(size as u64).read_to_end(&mut v)?;
            }
            n => return unsup(format!("Btrfs compression {n}")),
        }
        v.resize(size, 0);
        Ok(v)
    }
}
/// Length of the Zstandard frame at the start.
pub(crate) fn zstd_frame(b: &[u8]) -> Option<usize> {
    let d = *b.get(4)?;
    let one = d & 0x20 != 0;
    let mut p = 5 + !one as usize + [0, 1, 2, 4][(d & 3) as usize] + [one as usize, 2, 4, 8][(d >> 6) as usize];
    loop {
        let h = b.get(p..p + 3)?;
        let h = h[0] as usize | (h[1] as usize) << 8 | (h[2] as usize) << 16;
        // A block of one repeated byte takes one byte.
        p += 3 + if h >> 1 & 3 == 1 { 1 } else { h >> 3 };
        if h & 1 != 0 {
            p += if d & 4 != 0 { 4 } else { 0 };
            return (p <= b.len()).then_some(p);
        }
    }
}
#[derive(Clone)]
enum Place {
    Here(Vec<u8>),
    Disk(u64, u64),
}
#[derive(Clone)]
struct Piece {
    /// Where in the file, and how much.
    at: u64,
    len: u64,
    /// Start within the data once unpacked, and its size.
    skip: u64,
    size: u64,
    how: u8,
    place: Place,
}
struct BtrFile {
    fs: Arc<Btrfs>,
    ext: Vec<Piece>,
    size: u64,
    cur: Mutex<Vec<(usize, Arc<Vec<u8>>)>>,
}
impl BtrFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize> {
        let mut n = (buf.len() as u64).min(self.size - off);
        let i = self.ext.partition_point(|e| e.at <= off);
        if i > 0 {
            let x = &self.ext[i - 1];
            let o = off - x.at;
            if o < x.len {
                n = n.min(x.len - o);
                let b = &mut buf[..n as usize];
                let from = x.skip.saturating_add(o);
                if let (0, Place::Disk(l, _)) = (x.how, &x.place) {
                    let p = self.fs.map(l.saturating_add(from), 1)?[0];
                    return Ok(self.fs.src.read_at(p, b)?);
                }
                let hit = self.cur.lock().unwrap().iter().find(|c| c.0 == i).map(|c| c.1.clone());
                let d = match hit {
                    Some(d) => d,
                    None => {
                        let raw = match &x.place {
                            Place::Here(v) => v.clone(),
                            Place::Disk(l, n) => self.fs.src.get(self.fs.map(*l, *n)?[0], *n as usize)?,
                        };
                        let d = Arc::new(self.fs.unpack(x.how, &raw, x.size as usize)?);
                        let mut c = self.cur.lock().unwrap();
                        if c.len() >= 4 {
                            c.remove(0);
                        }
                        c.push((i, d.clone()));
                        d
                    }
                };
                let d = d.get(from as usize..).filter(|d| !d.is_empty()).ok_or_else(|| dat("Btrfs data"))?;
                let n = b.len().min(d.len());
                b[..n].copy_from_slice(&d[..n]);
                return Ok(n);
            }
        }
        if let Some(e) = self.ext.get(i) {
            n = n.min(e.at - off);
        }
        buf[..n as usize].fill(0);
        Ok(n as usize)
    }
}
impl ReadAt for BtrFile {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || buf.is_empty() {
            return Ok(0);
        }
        self.read(off, buf).map_err(io::Error::from)
    }
    fn len(&self) -> u64 {
        self.size
    }
}
struct Ino {
    size: u64,
    links: u32,
    mode: u32,
    times: [(i64, u32); 3],
}
#[derive(Default)]
struct Tree {
    inodes: HashMap<u64, Ino>,
    /// (number or tree, whether it is a tree, name) by folder.
    names: HashMap<u64, Vec<(u64, bool, String)>>,
    ext: HashMap<u64, Vec<Piece>>,
}
fn piece(k: Key, b: &[u8]) -> Result<Option<Piece>> {
    let e = || dat("Btrfs extent");
    if b.len() < 21 {
        return Err(e());
    }
    let (size, how) = (le64(b, 8), b[16]);
    if b[17] != 0 || le16(b, 18) != 0 {
        return unsup("Btrfs encoding");
    }
    if how != 0 && size > 1 << 22 {
        return Err(e());
    }
    if b[20] == 0 {
        if size > 1 << 22 {
            return Err(e());
        }
        return Ok(Some(Piece { at: k.2, len: size, skip: 0, size, how, place: Place::Here(b[21..].to_vec()) }));
    }
    let b = b.get(21..53).ok_or_else(e)?;
    let (at, n) = (le64(b, 0), le64(b, 8));
    // Reserved but never written, or a hole.
    if at == 0 {
        return Ok(None);
    }
    if how != 0 && n > 1 << 22 {
        return Err(e());
    }
    Ok(Some(Piece { at: k.2, len: le64(b, 24), skip: le64(b, 16), size, how, place: Place::Disk(at, n) }))
}
pub fn open_btrfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_btrfs(&src.upto(0, 0x10048)?) {
        return Err(Error::NotArchive);
    }
    // The first copy, or a later one if that is damaged or older.
    let mut sb = vec![];
    for at in [0x10000u64, 64 << 20, 256 << 30] {
        let Ok(b) = src.get(at, 4096) else { continue };
        let ok = b[64..72] == *b"_BHRfS_M" && le64(&b, 48) == at && (le16(&b, 196) != 0 || cfg!(r7z_fuzz) || crc32c(&b[32..]) == le32(&b, 0));
        if ok && (sb.is_empty() || le64(&b, 72) > le64(&sb, 72)) {
            sb = b;
        }
    }
    if sb.is_empty() {
        return Err(dat("Btrfs superblock"));
    }
    let (sector, node) = (le32(&sb, 144) as usize, le32(&sb, 148) as usize);
    if !sector.is_power_of_two() || !node.is_power_of_two() || !(512..=65536).contains(&sector) || !(4096..=65536).contains(&node) {
        return Err(dat("Btrfs superblock"));
    }
    let known = 0x3ffffu64; // up to simple quotas; the rest changes the layout
    if le64(&sb, 188) & !known != 0 {
        return unsup("Btrfs features");
    }
    let mut fs = Btrfs { src: src.clone(), node, sector, csum: le16(&sb, 196), dev: le64(&sb, 201), chunks: Default::default() };
    let sys = &sb[811..811 + (le32(&sb, 160) as usize).min(2048)];
    let mut p = 0;
    while p + 17 + 48 <= sys.len() {
        let k = key(sys, p);
        let n = 48 + le16(sys, p + 17 + 44) as usize * 32;
        fs.chunk(k.2, sys.get(p + 17..p + 17 + n).ok_or_else(|| dat("Btrfs superblock"))?)?;
        p += 17 + n;
    }
    // Snapshots share blocks, so more may be read than there are.
    let mut left = (src.len() / node as u64).saturating_mul(256).min(1 << 28) + 1000;
    let mut all = vec![];
    fs.walk(le64(&sb, 88), sb[199], &mut HashSet::new(), &mut left, &mut |k, b| {
        if k.1 == 228 {
            all.push((k.2, b.to_vec()));
        }
        Ok(())
    })?;
    for (k, b) in all {
        fs.chunk(k, &b)?;
    }
    let mut roots: HashMap<u64, (u64, u8, u64)> = HashMap::new();
    let mut parents: HashSet<(u64, u64)> = HashSet::new();
    fs.walk(le64(&sb, 80), sb[198], &mut HashSet::new(), &mut left, &mut |k, b| {
        if k.1 == 132 && b.len() >= 239 {
            roots.insert(k.0, (le64(b, 176), b[238], le64(b, 168)));
        } else if k.1 == 144 {
            parents.insert((k.0, k.2));
        }
        Ok(())
    })?;
    let fs = Arc::new(fs);
    let mut a = Ranges::new("Btrfs");
    let label = text(cstr(&sb[299..299 + 256]));
    if !label.is_empty() {
        a.props.push(("Label".into(), label));
    }
    a.props.push(("Cluster Size".into(), sector.to_string()));
    let mut total = 0;
    let mut trees = vec![(5u64, String::new())];
    let mut done = HashSet::new();
    while let Some((id, base)) = trees.pop() {
        let Some(&(at, level, top)) = roots.get(&id) else {
            return Err(dat("Btrfs without its main tree"));
        };
        if !done.insert(id) {
            continue;
        }
        let mut t = Tree::default();
        fs.walk(at, level, &mut HashSet::new(), &mut left, &mut |k, b| {
            total += 1;
            if total > MAX * 4 {
                return Err(dat("Btrfs with too many items"));
            }
            match k.1 {
                1 if b.len() >= 160 => {
                    let time = |o: usize| (le64(b, o) as i64, le32(b, o + 8).min(999_999_999));
                    t.inodes.insert(k.0, Ino { size: le64(b, 16), links: le32(b, 40), mode: le32(b, 52), times: [time(136), time(112), time(124)] });
                }
                96 if b.len() > 30 => {
                    let l = key(b, 0);
                    let n = b.get(30..30 + le16(b, 27) as usize).ok_or_else(|| dat("Btrfs folder"))?;
                    t.names.entry(k.0).or_default().push((l.0, l.1 == 132, text(n)));
                }
                108 => {
                    if let Some(x) = piece(k, b)? {
                        t.ext.entry(k.0).or_default().push(x);
                    }
                }
                _ => {}
            }
            Ok(())
        })?;
        let mut st = vec![(if top == 0 { 256 } else { top }, base)];
        let mut seen = HashSet::new();
        let mut links: HashMap<u64, String> = HashMap::new();
        while let Some((n, path)) = st.pop() {
            let Some(i) = t.inodes.get(&n) else {
                if path.is_empty() {
                    return Err(dat("Btrfs without a root folder"));
                }
                continue;
            };
            let mut en = Entry::file(path.clone(), i.size);
            en.mode = Some(i.mode);
            [en.mtime, en.atime, en.ctime] = i.times.map(|t| Some(from_unix(t.0, t.1)));
            if a.items.len() > MAX {
                return Err(dat("Btrfs with too many files"));
            }
            match i.mode >> 12 & 15 {
                4 => {
                    en.is_dir = true;
                    en.size = Some(0);
                    if !path.is_empty() {
                        a.add(en, None);
                    }
                    if !seen.insert(n) {
                        continue;
                    }
                    for (k, tree, name) in t.names.get(&n).into_iter().flatten().rev() {
                        if *tree {
                            // In a snapshot, the volumes that were in the
                            // original are empty folders.
                            if parents.contains(&(*k, id)) && roots.contains_key(k) {
                                trees.push((*k, join(&path, name)));
                            } else {
                                a.add(Entry::dir(join(&path, name)), None);
                            }
                        } else {
                            st.push((*k, join(&path, name)));
                        }
                    }
                }
                m => {
                    // Taken out for the last name, copied for others.
                    let mut ext = if i.links > 1 { t.ext.get(&n).cloned() } else { t.ext.remove(&n) }.unwrap_or_default();
                    ext.sort_by_key(|x| x.at);
                    let f: Source = Arc::new(BtrFile { fs: fs.clone(), ext, size: i.size, cur: Mutex::new(vec![]) });
                    match m {
                        8 => {
                            if i.links > 1 {
                                if let Some(f) = links.get(&n) {
                                    en.hardlink = Some(f.clone());
                                } else {
                                    links.insert(n, path);
                                }
                            }
                            a.add(en, Some(f));
                        }
                        10 => {
                            en.symlink = Some(text(&f.get(0, i.size.min(65536) as usize)?));
                            a.add(en, None);
                        }
                        _ => {
                            en.size = Some(0);
                            a.add(en, None);
                        }
                    }
                }
            }
        }
    }
    a.done()
}

// ------------------------------------------------------------------- xfs

pub fn is_xfs(h: &[u8]) -> bool {
    h.len() >= 256 && h.starts_with(b"XFSB") && (9..=16).contains(&h[120]) && (8..=11).contains(&h[122])
}
struct Xfs {
    src: Source,
    bs: u64,
    ag_blocks: u64,
    ags: u64,
    ag_log: u32,
    ino_log: u32,
    per_log: u32,
    v5: bool,
    ftype: bool,
    dir: u64,
}
/// (start in the file, length, place on the disk), in bytes.
type Ext = (u64, u64, Option<u64>);
impl Xfs {
    fn at(&self, block: u64) -> Result<u64> {
        let (ag, b) = (block >> self.ag_log, block & ((1 << self.ag_log) - 1));
        if ag >= self.ags || b >= self.ag_blocks {
            return Err(dat("XFS address"));
        }
        Ok((ag * self.ag_blocks + b) * self.bs)
    }
    fn inode(&self, n: u64) -> Result<Vec<u8>> {
        let l = 1u64 << self.ino_log;
        let b = self.at(n >> self.per_log)? + (n & ((1 << self.per_log) - 1)) * l;
        let i = self.src.get(b, l as usize)?;
        if &i[..2] != b"IN" || !(1..=3).contains(&i[4]) {
            return Err(dat("XFS inode"));
        }
        Ok(i)
    }
    /// The part of an inode that leads to its data.
    fn fork<'a>(&self, i: &'a [u8]) -> &'a [u8] {
        let s = if i[4] == 3 { 176 } else { 100 };
        let n = if i[82] == 0 { i.len() } else { (s + i[82] as usize * 8).min(i.len()) };
        &i[s..n]
    }
    fn records(&self, b: &[u8], n: usize, x: &mut Vec<Ext>) -> Result<()> {
        let b = b.get(..n.saturating_mul(16)).ok_or_else(|| dat("XFS extents"))?;
        for r in b.chunks_exact(16) {
            let (h, l) = (be64(r, 0), be64(r, 8));
            let (o, at, n) = (h >> 9 & ((1 << 54) - 1), (h & 0x1ff) << 43 | l >> 21, l & 0x1fffff);
            // Reserved but never written reads as zeros.
            let p = if h >> 63 != 0 { None } else { Some(self.at(at)?) };
            x.push((o.checked_mul(self.bs).ok_or_else(|| dat("XFS extents"))?, n * self.bs, p));
        }
        Ok(())
    }
    fn tree(&self, block: u64, level: u16, x: &mut Vec<Ext>, left: &mut u64) -> Result<()> {
        *left = left.checked_sub(1).ok_or_else(|| dat("XFS extents"))?;
        let b = self.src.get(self.at(block)?, self.bs as usize)?;
        let (m, h): (&[u8], usize) = if self.v5 { (b"BMA3", 72) } else { (b"BMAP", 24) };
        let n = be16(&b, 6) as usize;
        if &b[..4] != m || be16(&b, 4) != level {
            return Err(dat("XFS extents"));
        }
        if level == 0 {
            return self.records(&b[h..], n, x);
        }
        let max = (b.len() - h) / 16;
        if n > max {
            return Err(dat("XFS extents"));
        }
        for k in 0..n {
            self.tree(be64(&b, h + max * 8 + k * 8), level - 1, x, left)?;
        }
        Ok(())
    }
    fn extents(&self, i: &[u8]) -> Result<Vec<Ext>> {
        let f = self.fork(i);
        let mut x = vec![];
        match i[5] {
            2 => {
                // Large counts have a place of their own.
                let big = i[4] == 3 && be64(i, 120) & 16 != 0;
                let n = if big { be64(i, 24) } else { be32(i, 76) as u64 };
                self.records(f, usize::try_from(n).map_err(|_| dat("XFS extents"))?, &mut x)?;
            }
            3 => {
                let (l, n) = (be16(f, 0), be16(f, 2) as usize);
                let max = (f.len() - 4) / 16;
                if l == 0 || l > 9 || n > max {
                    return Err(dat("XFS extents"));
                }
                let mut left = self.src.len() / self.bs + 1;
                for k in 0..n {
                    self.tree(be64(f, 4 + max * 8 + k * 8), l - 1, &mut x, &mut left)?;
                }
            }
            _ => return Err(dat("XFS inode")),
        }
        Ok(x)
    }
    fn list(&self, i: &[u8]) -> Result<Vec<(u64, String)>> {
        let e = || dat("XFS folder");
        let mut v = vec![];
        if i[5] == 1 {
            let f = self.fork(i);
            let wide = if f[1] > 0 { 8 } else { 4 };
            let mut p = 2 + wide;
            for _ in 0..f[0] {
                let n = *f.get(p).ok_or_else(e)? as usize;
                let name = f.get(p + 3..p + 3 + n).ok_or_else(e)?;
                p += 3 + n + self.ftype as usize;
                let b = f.get(p..p + wide).ok_or_else(e)?;
                v.push((if wide == 8 { be64(b, 0) } else { be32(b, 0) as u64 }, text(name)));
                p += wide;
            }
            return Ok(v);
        }
        // Names come first; tables for searching start at 32 GB.
        let x: Vec<Ext> = self.extents(i)?.into_iter().filter(|x| x.0 < 32 << 30).collect();
        let end = x.iter().map(|x| x.0 + x.1).max().unwrap_or(0);
        if end > self.src.len().saturating_mul(2) {
            return Err(e());
        }
        let starts: Vec<u64> = x.iter().flat_map(|x| (x.0 / self.dir..(x.0 + x.1).div_ceil(self.dir)).map(|k| k * self.dir)).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        let s = Extents::new(&self.src, x, end);
        for at in starts {
            let b = s.upto(at, self.dir as usize)?;
            let one = b.starts_with(b"XD2B") || b.starts_with(b"XDB3");
            if b.len() < 64 || !(one || b.starts_with(b"XD2D") || b.starts_with(b"XDD3")) {
                return Err(e());
            }
            let mut p = if self.v5 { 64 } else { 16 };
            let mut end = b.len();
            if one {
                end = (end - 8).checked_sub(be32(&b, b.len() - 8) as usize * 8).ok_or_else(e)?;
            }
            while p + 12 <= end {
                if be16(&b, p) == 0xffff {
                    p += (be16(&b, p + 2) as usize).max(8);
                    continue;
                }
                let n = b[p + 8] as usize;
                let name = b.get(p + 9..p + 9 + n).ok_or_else(e)?;
                if name != b"." && name != b".." && n > 0 {
                    v.push((be64(&b, p), text(name)));
                }
                p += (11 + n + self.ftype as usize).next_multiple_of(8);
            }
        }
        Ok(v)
    }
    fn target(&self, i: &[u8]) -> Result<String> {
        let n = be64(i, 56) as usize;
        if i[5] == 1 {
            return Ok(text(self.fork(i).get(..n).ok_or_else(|| dat("XFS link"))?));
        }
        if n > 65536 {
            return Err(dat("XFS link"));
        }
        let mut v = vec![];
        for (_, l, p) in self.extents(i)? {
            let b = self.src.get(p.ok_or_else(|| dat("XFS link"))?, l.min(1 << 17) as usize)?;
            if self.v5 {
                b.chunks(self.bs as usize).for_each(|b| v.extend(b.get(56..).unwrap_or(b"")));
            } else {
                v.extend(b);
            }
        }
        v.truncate(n);
        Ok(text(&v))
    }
}
pub fn open_xfs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 512)?;
    if !is_xfs(&h) {
        return Err(Error::NotArchive);
    }
    let (ver, feat) = (be16(&h, 100), be32(&h, 200));
    let v5 = ver & 15 == 5;
    if !v5 && ver & 15 != 4 {
        return unsup(format!("XFS version {}", ver & 15));
    }
    let inc = if v5 { be32(&h, 216) } else { 0 };
    // Names with types, sparse inodes, own id, wide dates, repair, wide counts,
    // exchanged ranges, parent pointers.
    if inc & !0xff != 0 {
        return unsup("XFS features");
    }
    let x = Xfs {
        src: src.clone(),
        bs: 1 << h[120],
        ag_blocks: be32(&h, 84) as u64,
        ags: be32(&h, 88) as u64,
        ag_log: h[124] as u32,
        ino_log: h[122] as u32,
        per_log: h[123] as u32,
        v5,
        ftype: if v5 { inc & 1 != 0 } else { ver & 0x8000 != 0 && feat & 0x200 != 0 },
        dir: 1 << (h[120] as u32 + (h[192] as u32).min(8)),
    };
    if x.ag_log > 32 || x.ag_blocks == 0 || x.ag_blocks > 1 << x.ag_log || x.per_log + x.ino_log != h[120] as u32 {
        return Err(dat("XFS superblock"));
    }
    let mut a = Ranges::new("XFS");
    let label = text(cstr(&h[108..120]));
    if !label.is_empty() {
        a.props.push(("Label".into(), label));
    }
    a.props.push(("Cluster Size".into(), x.bs.to_string()));
    let mut st = vec![(be64(&h, 56), String::new())];
    let mut seen = HashSet::new();
    let mut links: HashMap<u64, String> = HashMap::new();
    while let Some((n, path)) = st.pop() {
        let i = x.inode(n)?;
        let (mode, size) = (be16(&i, 2) as u32, be64(&i, 56));
        let wide = i[4] == 3 && be64(&i, 120) & 8 != 0;
        let time = |o: usize| {
            Some(if wide {
                let t = be64(&i, o);
                from_unix((t / 1_000_000_000) as i64 - (1 << 31), (t % 1_000_000_000) as u32)
            } else {
                from_unix(be32(&i, o) as i32 as i64, be32(&i, o + 4).min(999_999_999))
            })
        };
        let mut en = Entry::file(path.clone(), size);
        en.mode = Some(mode);
        (en.atime, en.mtime, en.ctime) = (time(32), time(40), time(48));
        if a.items.len() > MAX || st.len() > MAX {
            return Err(dat("XFS with too many files"));
        }
        match mode >> 12 {
            4 => {
                en.is_dir = true;
                en.size = Some(0);
                if !path.is_empty() {
                    a.add(en, None);
                }
                if seen.insert(n) {
                    let mut l = x.list(&i)?;
                    l.reverse();
                    st.extend(l.into_iter().map(|(n, s)| (n, join(&path, &s))));
                }
            }
            8 => {
                if i[4] > 1 && be32(&i, 16) > 1 {
                    if let Some(f) = links.get(&n) {
                        en.hardlink = Some(f.clone());
                    } else {
                        links.insert(n, path);
                    }
                }
                if be16(&i, 90) & 1 != 0 {
                    return unsup("XFS with data on a second (realtime) device");
                }
                a.add(en, Some(Extents::new(&src, x.extents(&i)?, size)));
            }
            10 => {
                en.symlink = Some(x.target(&i)?);
                a.add(en, None);
            }
            _ => {
                en.size = Some(0);
                a.add(en, None);
            }
        }
    }
    a.done()
}
