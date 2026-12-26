//! Writers for the formats of `games3.rs`.
use super::*;
use crate::fmt::games3::{self as g3, Cell, Utf};
use std::collections::HashMap;

pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    match kind {
        "Sarc" => sarc(o, v),
        "Narc" => narc(o, v),
        "U8" => u8_(o, v),
        "Cpk" => cpk(o, v),
        "Xp3" => xp3(o, v),
        "Dbpf" => dbpf(o, v),
        "TotalWar" => tw(o, v),
        "Riot" => riot(o, v),
        "FromSoft" => bnd(o, v),
        "Minecraft" => mca(o, v),
        "Psarc" => psarc(o, v),
        "Pbp" => pbp(o, v),
        "Nsp" => nsp(o, v),
        "Xiso" => xiso(o, v),
        "Yaz0" => yaz(o, v),
        "Dcx" => dcx(o, v),
        _ => unsup(kind),
    }
}
fn w32(x: u32, big: bool) -> [u8; 4] {
    if big { x.to_be_bytes() } else { x.to_le_bytes() }
}
fn w16(x: u16, big: bool) -> [u8; 2] {
    if big { x.to_be_bytes() } else { x.to_le_bytes() }
}
fn plain(o: &mut Out, f: &File) -> Result<u64> {
    o.store(f, &mut |_| {})
}
fn dup() -> Error {
    Error::Msg("two files have the same name".into())
}
/// A folder and what it holds, for formats that keep trees.
#[derive(Default)]
struct Tree {
    dirs: std::collections::BTreeMap<String, Tree>,
    files: Vec<(String, usize)>,
}
fn tree(v: &[File]) -> Tree {
    let mut t = Tree::default();
    for (i, f) in v.iter().enumerate() {
        let (d, n) = cut(&f.path);
        let mut at = &mut t;
        for p in d.split('/').filter(|p| !p.is_empty()) {
            at = at.dirs.entry(p.into()).or_default();
        }
        at.files.push((n.into(), i));
    }
    t
}

// ---------------------------------------------------------------- Nintendo

fn sarc(o: &mut Out, v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let big = match o.o.get("kind").map(str::to_lowercase).as_deref() {
        Some("big" | "wiiu") => true,
        Some("little" | "switch" | "3ds") => false,
        Some(k) => return msg(format!("a SARC is big or little endian, not {k}")),
        None => h.first() == Some(&1),
    };
    let key = if h.len() > 8 { le32(&h, 1) } else { 0x65 };
    let align = if h.len() > 8 { le32(&h, 5).clamp(4, 8192) as u64 } else { 128 };
    let mut list: Vec<(u32, usize, bool)> = v
        .iter()
        .enumerate()
        .map(|(i, f)| match o.record(f).filter(|r| f.same && r[4] == 0) {
            Some(r) => (le32(r, 0), i, false),
            None => (g3::sarc_hash(&f.path, key), i, true),
        })
        .collect();
    list.sort();
    if list.windows(2).any(|w| w[0].0 == w[1].0) {
        return msg("two names have the same checksum, which a SARC cannot hold");
    }
    if v.len() > 0x3fff {
        return msg("a SARC holds 16383 files at most");
    }
    let mut names = vec![];
    let at: Vec<Option<u32>> = list
        .iter()
        .map(|l| {
            l.2.then(|| {
                let a = names.len() as u32 / 4;
                names.extend(v[l.1].path.bytes());
                names.push(0);
                names.resize(names.len().next_multiple_of(4), 0);
                a
            })
        })
        .collect();
    if names.len() > 0x3fffc {
        return msg("the names are too long for a SARC");
    }
    let data = (0x28 + list.len() as u64 * 16 + names.len() as u64).next_multiple_of(align);
    o.zeros(data)?;
    let mut t = vec![];
    for (l, a) in list.iter().zip(at) {
        o.align(align)?;
        let from = o.at - data;
        let n = plain(o, &v[l.1])?;
        t.extend(w32(l.0, big));
        t.extend(w32(a.map_or(0, |a| a | 0x0100_0000), big));
        t.extend(w32(le32(&n32(from)?, 0), big));
        t.extend(w32(le32(&n32(from + n)?, 0), big));
    }
    let mut b = b"SARC".to_vec();
    b.extend(w16(20, big));
    b.extend(w16(0xfeff, big));
    b.extend(w32(le32(&n32(o.at)?, 0), big));
    b.extend(w32(data as u32, big));
    b.extend(w16(0x100, big));
    b.extend([0, 0]);
    b.extend(b"SFAT");
    b.extend(w16(12, big));
    b.extend(w16(list.len() as u16, big));
    b.extend(w32(key, big));
    b.extend(t);
    b.extend(b"SFNT");
    b.extend(w16(8, big));
    b.extend([0, 0]);
    b.extend(names);
    o.patch(0, &b)
}
/// Order of files and their table of names, as NARC archives have it.
fn narc(o: &mut Out, v: Vec<File>) -> Result<()> {
    let numbers = o.head().first() == Some(&1);
    let mut order: Vec<usize> = vec![];
    let mut fnt = vec![];
    if numbers {
        if v.iter().any(|f| !f.same) {
            return msg("this NARC has no names, only an order: files can be replaced but not added, removed or renamed");
        }
        order = (0..v.len()).collect();
        fnt.extend([4, 0, 0, 0, 0, 0, 1, 0]);
    } else {
        let t = tree(&v);
        // Breadth first: number, parent, folder.
        let mut all: Vec<(&Tree, u16)> = vec![(&t, 0)];
        let mut subs = vec![];
        let mut i = 0;
        while i < all.len() {
            let (d, _) = all[i];
            let first = order.len() as u16;
            let mut b = vec![];
            for (n, k) in &d.files {
                if n.len() > 127 {
                    return msg(format!("{n}: the name is too long"));
                }
                b.push(n.len() as u8);
                b.extend(n.bytes());
                order.push(*k);
            }
            for (n, s) in &d.dirs {
                if n.len() > 127 {
                    return msg(format!("{n}: the name is too long"));
                }
                b.push(n.len() as u8 | 128);
                b.extend(n.bytes());
                b.extend((0xf000 + all.len() as u16).to_le_bytes());
                all.push((s, i as u16));
            }
            b.push(0);
            subs.push((first, b));
            i += 1;
            if all.len() > 4095 {
                return msg("too many folders");
            }
        }
        let mut at = all.len() * 8;
        for (i, (first, b)) in subs.iter().enumerate() {
            fnt.extend((at as u32).to_le_bytes());
            fnt.extend(first.to_le_bytes());
            fnt.extend(if i == 0 { all.len() as u16 } else { 0xf000 + all[i].1 }.to_le_bytes());
            at += b.len();
        }
        for (_, b) in subs {
            fnt.extend(b);
        }
    }
    if v.len() > 0xf000 {
        return msg("too many files for a NARC");
    }
    fnt.resize(fnt.len().next_multiple_of(4), 0xff);
    let n = v.len() as u64;
    let img = 16 + 12 + n * 8 + 8 + fnt.len() as u64;
    o.zeros(img + 8)?;
    let mut fat = vec![];
    for k in order {
        o.align(4)?;
        let a = o.at - img - 8;
        let l = plain(o, &v[k])?;
        fat.extend(n32(a)?);
        fat.extend(n32(a + l)?);
    }
    o.align(4)?;
    let mut b = b"NARC\xfe\xff\0\x01".to_vec();
    b.extend(n32(o.at)?);
    b.extend([16, 0, 3, 0]);
    b.extend(b"BTAF");
    b.extend(n32(12 + n * 8)?);
    b.extend(n32(n)?);
    b.extend(fat);
    b.extend(b"BTNF");
    b.extend(n32(8 + fnt.len() as u64)?);
    b.extend(fnt);
    b.extend(b"GMIF");
    b.extend(n32(o.at - img)?);
    o.patch(0, &b)
}
fn u8_(o: &mut Out, v: Vec<File>) -> Result<()> {
    struct N {
        dir: bool,
        name: u32,
        a: u32,
        b: u32,
        file: usize,
    }
    fn walk(t: &Tree, up: u32, l: &mut Vec<N>, names: &mut Vec<u8>) {
        let add = |n: &str, names: &mut Vec<u8>| {
            let a = names.len() as u32;
            names.extend(n.bytes());
            names.push(0);
            a
        };
        for (n, k) in &t.files {
            let name = add(n, names);
            l.push(N { dir: false, name, a: 0, b: 0, file: *k });
        }
        for (n, d) in &t.dirs {
            let name = add(n, names);
            let i = l.len();
            l.push(N { dir: true, name, a: up, b: 0, file: 0 });
            walk(d, i as u32, l, names);
            l[i].b = l.len() as u32;
        }
    }
    let mut names = vec![0];
    let mut l = vec![N { dir: true, name: 0, a: 0, b: 0, file: 0 }];
    walk(&tree(&v), 0, &mut l, &mut names);
    l[0].b = l.len() as u32;
    let size = l.len() as u64 * 12 + names.len() as u64;
    let data = (0x20 + size).next_multiple_of(64);
    o.zeros(data)?;
    for n in l.iter_mut().filter(|n| !n.dir) {
        o.align(32)?;
        n.a = le32(&n32(o.at)?, 0);
        n.b = le32(&n32(plain(o, &v[n.file])?)?, 0);
    }
    let mut b = vec![0x55, 0xaa, 0x38, 0x2d];
    for x in [0x20, size as u32, data as u32, 0, 0, 0, 0] {
        b.extend(x.to_be_bytes());
    }
    for n in &l {
        b.extend((n.name | (n.dir as u32) << 24).to_be_bytes());
        b.extend(n.a.to_be_bytes());
        b.extend(n.b.to_be_bytes());
    }
    b.extend(names);
    o.patch(0, &b)
}
/// Looks back for the longest match; `min` is the shortest worth it.
pub(crate) struct Finder<'a> {
    d: &'a [u8],
    head: HashMap<u32, i32>,
    prev: Vec<i32>,
    window: usize,
    depth: usize,
}
impl<'a> Finder<'a> {
    pub fn new(d: &'a [u8], window: usize, level: u32) -> Self {
        Finder { d, head: HashMap::new(), prev: vec![-1; d.len()], window, depth: [1, 4, 8, 16, 32, 64, 128, 256, 512, 1024][level.min(9) as usize] }
    }
    fn key(&self, p: usize) -> Option<u32> {
        self.d.get(p..p + 3).map(|b| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16)
    }
    pub fn insert(&mut self, p: usize) {
        if let Some(k) = self.key(p) {
            self.prev[p] = self.head.insert(k, p as i32).unwrap_or(-1);
        }
    }
    /// Length and distance.
    pub fn find(&self, p: usize, max: usize) -> (usize, usize) {
        let mut best = (0, 0);
        let Some(k) = self.key(p) else { return best };
        let max = max.min(self.d.len() - p);
        let mut c = self.head.get(&k).copied().unwrap_or(-1);
        for _ in 0..self.depth {
            if c < 0 || p - c as usize > self.window {
                break;
            }
            let c_ = c as usize;
            if self.d.get(c_ + best.0) == self.d.get(p + best.0) {
                let n = (0..max).take_while(|i| self.d[c_ + i] == self.d[p + i]).count();
                if n > best.0 {
                    best = (n, p - c_);
                    if n == max {
                        break;
                    }
                }
            }
            c = self.prev[c_];
        }
        best
    }
}
pub(crate) fn yaz0_pack(d: &[u8], level: u32) -> Vec<u8> {
    let mut f = Finder::new(d, 4096, level);
    let mut o = vec![];
    let mut p = 0;
    let (mut at, mut bit) = (0, 0u32);
    while p < d.len() {
        if bit == 0 {
            at = o.len();
            o.push(0);
            bit = 8;
        }
        bit -= 1;
        let (mut n, dist) = f.find(p, 273);
        f.insert(p);
        // One byte later there may be a better one.
        if n >= 3 && n < 273 && level > 3 && f.find(p + 1, 273).0 > n + 1 {
            n = 0;
        }
        if n >= 3 {
            let k = dist - 1;
            if n >= 18 {
                o.extend([(k >> 8) as u8, k as u8, (n - 18) as u8]);
            } else {
                o.extend([((n - 2) << 4 | k >> 8) as u8, k as u8]);
            }
            for i in 1..n {
                f.insert(p + i);
            }
            p += n;
        } else {
            o[at] |= 1 << bit;
            o.push(d[p]);
            p += 1;
        }
    }
    o
}
fn one<'a>(v: &'a [File], kind: &str) -> Result<&'a File> {
    if let [f] = v { Ok(f) } else { msg(format!("{kind} archives can contain only one file")) }
}
fn yaz(o: &mut Out, v: Vec<File>) -> Result<()> {
    let d = o.load(one(&v, "Yaz0")?)?;
    o.put(b"Yaz0")?;
    o.put(&u32::try_from(d.len()).map_err(|_| Error::Msg("this format cannot hold more than 4 GB".into()))?.to_be_bytes())?;
    o.put(&[0; 8])?;
    let z = yaz0_pack(&d, o.o.level);
    o.put(&z)
}

// --------------------------------------------------------------------- CPK

/// The columns of a header as CRI's tool has written them for years, with the
/// type, and whether there is a value.
const CPK_HEAD: &[(&str, u8, bool, u64)] = &[
    ("UpdateDateTime", 6, true, 1),
    ("FileSize", 6, false, 0),
    ("ContentOffset", 6, true, 0),
    ("ContentSize", 6, true, 0),
    ("TocOffset", 6, true, 0),
    ("TocSize", 6, true, 0),
    ("TocCrc", 4, false, 0),
    ("HtocOffset", 6, false, 0),
    ("HtocSize", 6, false, 0),
    ("EtocOffset", 6, true, 0),
    ("EtocSize", 6, true, 0),
    ("ItocOffset", 6, true, 0),
    ("ItocSize", 6, true, 0),
    ("ItocCrc", 4, false, 0),
    ("GtocOffset", 6, false, 0),
    ("GtocSize", 6, false, 0),
    ("GtocCrc", 4, false, 0),
    ("HgtocOffset", 6, false, 0),
    ("HgtocSize", 6, false, 0),
    ("EnabledPackedSize", 6, true, 0),
    ("EnabledDataSize", 6, true, 0),
    ("TotalDataSize", 6, false, 0),
    ("Tocs", 4, false, 0),
    ("Files", 4, true, 0),
    ("Groups", 4, true, 0),
    ("Attrs", 4, true, 0),
    ("TotalFiles", 4, false, 0),
    ("Directories", 4, false, 0),
    ("Updates", 4, false, 0),
    ("Version", 2, true, 7),
    ("Revision", 2, true, 14),
    ("Align", 2, true, 2048),
    ("Sorted", 2, true, 1),
    ("EnableFileName", 2, true, 1),
    ("EID", 2, true, 1),
    ("CpkMode", 4, true, 2),
    ("Tvers", 10, true, 0),
    ("Comment", 10, false, 0),
    ("Codec", 4, true, 0),
    ("DpkItoc", 4, true, 0),
    ("EnableTocCrc", 2, true, 0),
    ("EnableFileCrc", 2, true, 0),
    ("CrcMode", 4, true, 0),
    ("CrcTable", 11, true, 0),
];
fn cpk(o: &mut Out, v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let ascii = v.iter().all(|f| f.path.is_ascii());
    let mut hd = match h.split_first() {
        Some((_, b)) => Utf::parse(b)?,
        None => {
            let cell = |c: &(&str, u8, bool, u64)| match c.1 {
                10 => Cell::Text(if c.2 { "r7z" } else { "" }.into()),
                11 => Cell::Data(vec![]),
                _ => Cell::Int(c.3),
            };
            Utf { name: "CpkHeader".into(), enc: !ascii as u16, cols: CPK_HEAD.iter().map(|c| (c.0.to_string(), c.1 | if c.2 { 0x50 } else { 0x10 }, None)).collect(), rows: vec![CPK_HEAD.iter().map(cell).collect()] }
        }
    };
    if h.first() == Some(&0) {
        return msg("this CPK has only numbers for its files; such ones are not written");
    }
    if hd.rows.is_empty() {
        return data("CPK header");
    }
    let enc = hd.enc;
    if enc == 0 && !ascii && v.iter().any(|f| encoding_rs::SHIFT_JIS.encode(&f.path).2) {
        return msg("this CPK keeps names in Shift-JIS, which cannot spell all of these");
    }
    let align = match hd.num(0, "Align") {
        0 => 2048,
        n => n.min(1 << 20),
    };
    // Sorted by path, as the engine searches it: capitals before `_`.
    let mut v = v;
    v.sort_by_cached_key(|f| f.path.to_ascii_uppercase());
    if v.windows(2).any(|w| w[0].path.eq_ignore_ascii_case(&w[1].path)) {
        return Err(dup());
    }
    let table = |n: &str, c: &[(&str, u8)]| Utf { name: n.into(), enc, cols: c.iter().map(|c| (c.0.to_string(), c.1 | 0x50, None)).collect(), rows: vec![] };
    let mut t = table("CpkTocInfo", &[("DirName", 10), ("FileName", 10), ("FileSize", 4), ("ExtractSize", 4), ("FileOffset", 6), ("ID", 4), ("UserString", 10)]);
    // Numbers that a game may ask for stay as they were.
    let old: Vec<Option<u64>> = v.iter().map(|f| o.record(f).filter(|_| f.same).map(|r| le32(r, 0) as u64)).collect();
    let mut seen = std::collections::HashSet::new();
    let mut next = old.iter().flatten().max().map_or(0, |n| n + 1);
    let ids: Vec<u64> = old
        .iter()
        .map(|i| match i {
            Some(i) if seen.insert(*i) => *i,
            _ => {
                next += 1;
                next - 1
            }
        })
        .collect();
    if next > i32::MAX as u64 {
        return msg("too many numbers in this CPK");
    }
    for (f, id) in v.iter().zip(&ids) {
        let (d, n) = cut(&f.path);
        t.rows.push(vec![Cell::Text(d.into()), Cell::Text(n.into()), Cell::Int(0), Cell::Int(0), Cell::Int(0), Cell::Int(*id), Cell::Text("<NULL>".into())]);
    }
    // In the archive the files follow each other by number.
    let mut order: Vec<usize> = (0..v.len()).collect();
    order.sort_by_key(|i| ids[*i]);
    let wrap = |m: &[u8], mut t: Utf| {
        t.fold();
        let b = t.write();
        [m, &0xffu32.to_le_bytes(), &(b.len() as u64).to_le_bytes(), &b].concat()
    };
    let toc = 2048u64;
    let room = t.write().len() as u64 + 16;
    let itoc = (hd.num(0, "CpkMode") != 1).then(|| {
        let mut x = table("CpkExtendId", &[("ID", 5), ("TocIndex", 5)]);
        x.rows = order.iter().map(|i| vec![Cell::Int(ids[*i]), Cell::Int(*i as u64)]).collect();
        ((toc + room).next_multiple_of(align), wrap(b"ITOC", x))
    });
    let content = itoc.as_ref().map_or(toc + room, |i| i.0 + i.1.len() as u64).next_multiple_of(align);
    o.zeros(content)?;
    let (mut packed, mut total) = (0, 0);
    for &i in &order {
        let f = &v[i];
        o.align(align)?;
        let at = o.at;
        let (z, n) = match o.raw(f) {
            Some(r) => (o.copy(&r.src)?, r.size),
            None => plain(o, f).map(|n| (n, n))?,
        };
        packed += z;
        total += n;
        for (c, x) in [(2, le32(&n32(z)?, 0) as u64), (3, le32(&n32(n)?, 0) as u64), (4, at - toc)] {
            t.rows[i][c] = Cell::Int(x);
        }
    }
    o.align(align)?;
    let end = o.at;
    let mut x = table("CpkEtocInfo", &[("UpdateDateTime", 6), ("LocalDir", 10)]);
    for f in &v {
        let s = f.e.mtime.map_or(1577836800i64, |t| crate::util::to_unix(t).0);
        let (y, m, d) = crate::util::civil(s.div_euclid(86400));
        let s = s.rem_euclid(86400) as u64;
        let n = (y.clamp(1980, 9999) as u64) << 48 | (m as u64) << 40 | (d as u64) << 32 | (s / 3600) << 24 | (s / 60 % 60) << 16 | (s % 60) << 8;
        x.rows.push(vec![Cell::Int(n), Cell::Text(cut(&f.path).0.into())]);
    }
    x.rows.push(vec![Cell::Int(0), Cell::Text("".into())]);
    let etoc = wrap(b"ETOC", x);
    o.put(&etoc)?;
    let b = wrap(b"TOC ", t);
    o.patch(toc, &b)?;
    let dirs: std::collections::HashSet<_> = v.iter().map(|f| cut(&f.path).0.to_lowercase()).collect();
    let mut set = |n: &str, x: u64| {
        if let Some(c) = hd.col(n) {
            // A column without a value stays so if it may.
            if x != 0 || hd.cols[c].1 & 0xe0 != 0 {
                hd.cols[c].1 = hd.cols[c].1 & 0x1f | 0x50;
                hd.cols[c].2 = None;
                hd.rows[0][c] = Cell::Int(x);
            }
        }
    };
    let mode = if itoc.is_some() { 2 } else { 1 };
    let (io, il) = itoc.as_ref().map_or((0, 0), |i| (i.0, i.1.len() as u64));
    for (n, x) in [
        ("FileSize", 0),
        ("ContentOffset", content),
        ("ContentSize", end - content),
        ("TocOffset", toc),
        ("TocSize", b.len() as u64),
        ("TocCrc", 0),
        ("EtocOffset", end),
        ("EtocSize", etoc.len() as u64),
        ("ItocOffset", io),
        ("ItocSize", il),
        ("ItocCrc", 0),
        ("GtocOffset", 0),
        ("GtocSize", 0),
        ("GtocCrc", 0),
        ("HtocOffset", 0),
        ("HtocSize", 0),
        ("HgtocOffset", 0),
        ("HgtocSize", 0),
        // These two look mixed up, but it is what CRI's tool writes.
        ("EnabledPackedSize", 2 * total),
        ("EnabledDataSize", packed + total),
        ("Files", v.len() as u64),
        ("Align", align),
        ("Sorted", 1),
        ("EnableTocCrc", 0),
        ("EnableFileCrc", 0),
        ("CpkMode", mode),
    ] {
        set(n, x);
    }
    if hd.num(0, "Directories") != 0 {
        set_dirs(&mut hd, dirs.len() as u64);
    }
    let mut one = b"CPK ".to_vec();
    let b = hd.write();
    one.extend(0xffu32.to_le_bytes());
    one.extend((b.len() as u64).to_le_bytes());
    one.extend(b);
    if one.len() > 0x7fa {
        return msg("the header of this CPK is too large");
    }
    o.patch(0, &one)?;
    if let Some((at, b)) = itoc {
        o.patch(at, &b)?;
    }
    o.patch(0x7fa, b"(c)CRI")
}
fn set_dirs(h: &mut Utf, n: u64) {
    if let Some(c) = h.col("Directories") {
        h.rows[0][c] = Cell::Int(n);
    }
}

// --------------------------------------------------------------- Kirikiri

fn xp3(o: &mut Out, v: Vec<File>) -> Result<()> {
    o.put(g3::XP3)?;
    o.put(&[0; 8])?;
    let mut t = vec![];
    let chunk = |k: &[u8], b: &[u8]| [k, &(b.len() as u64).to_le_bytes(), b].concat();
    for f in &v {
        let at = o.at;
        let (z, size, flag, sum) = match o.raw(f) {
            Some(r) => {
                let n = o.copy(&r.src)?;
                let mut a = 1u32;
                let mut rd = open_src(&f.src, o.old)?;
                let mut b = vec![0; 1 << 16];
                loop {
                    let k = read_full(&mut rd, &mut b)?;
                    if k == 0 {
                        break;
                    }
                    a = adler_more(a, &b[..k]);
                }
                (n, r.size, r.code as u32, a)
            }
            None => {
                let d = o.load(f)?;
                let z = if o.pack() { zlib(&d, o.o.level)? } else { vec![] };
                let k = o.pack() && z.len() < d.len();
                o.put(if k { &z } else { &d })?;
                (o.at - at, d.len() as u64, k as u32, adler32(&d))
            }
        };
        let name: Vec<u8> = f.path.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
        let mut i = 0u32.to_le_bytes().to_vec();
        i.extend(size.to_le_bytes());
        i.extend(z.to_le_bytes());
        i.extend(((name.len() / 2) as u16).to_le_bytes());
        i.extend(name);
        i.extend([0, 0]);
        let mut g = flag.to_le_bytes().to_vec();
        for x in [at, size, z] {
            g.extend(x.to_le_bytes());
        }
        let mut b = chunk(b"info", &i);
        b.extend(chunk(b"segm", &g));
        b.extend(chunk(b"adlr", &sum.to_le_bytes()));
        if let Some(m) = f.e.mtime {
            b.extend(chunk(b"time", &(to_unix(m).0.max(0) as u64 * 1000).to_le_bytes()));
        }
        t.extend(chunk(b"File", &b));
    }
    let at = o.at;
    let z = zlib(&t, 6)?;
    o.put(&[1])?;
    o.put(&(z.len() as u64).to_le_bytes())?;
    o.put(&(t.len() as u64).to_le_bytes())?;
    o.put(&z)?;
    o.patch(11, &at.to_le_bytes())
}
fn adler_more(a: u32, b: &[u8]) -> u32 {
    let (mut x, mut y) = (a & 0xffff, a >> 16);
    for c in b.chunks(5552) {
        for v in c {
            x += *v as u32;
            y += x;
        }
        x %= 65521;
        y %= 65521;
    }
    y << 16 | x
}

// ----------------------------------------------------- The Sims, SimCity 4

fn dbpf(o: &mut Out, v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let (maj, min, wide) = match h.get(96) {
        Some(w) => (le32(&h, 4), le32(&h, 8), *w == 1),
        None => match o.o.get("ver").unwrap_or("2.1") {
            "2.1" => (2, 1, false),
            "2.0" => (2, 0, false),
            "1.1" => (1, 1, true),
            "1.0" => (1, 0, false),
            x => return msg(format!("DBPF {x} cannot be written; possible are 2.1 (Sims 4), 2.0 (Sims 3), 1.1 (Sims 2) and 1.0 (SimCity 4)")),
        },
    };
    let mut head = if h.len() > 96 { h[..96].to_vec() } else { vec![0; 96] };
    head[..4].copy_from_slice(b"DBPF");
    o.zeros(96)?;
    let mut t = vec![];
    let mut packed = vec![];
    let mut n = 0u32;
    for f in &v {
        // The name is the file's number: type, group, instance.
        let b = base(&f.path);
        let k: Vec<u64> = b.split('.').next().unwrap_or("").split('-').filter_map(|x| u64::from_str_radix(x, 16).ok()).collect();
        let [ty, gr, id] = k[..] else { return msg(format!("{b}: the name has to be type-group-instance in hexadecimal, such as 0333406C-00000000-0123456789ABCDEF.xml")) };
        if ty > u32::MAX as u64 || gr > u32::MAX as u64 {
            return msg(format!("{b}: type and group have 8 digits"));
        }
        if ty == 0xe86b1eef && maj < 2 {
            continue; // made anew
        }
        let at = o.at;
        let (z, mem, comp, rf) = match o.raw(f) {
            Some(r) => (o.copy(&r.src)?, if maj >= 2 { r.code >> 32 } else { f.e.size.unwrap_or(0) }, r.code as u16, r.code >> 16 & 1 != 0),
            None => {
                let d = o.load(f)?;
                let z = if o.pack() && (maj, min) == (2, 1) { zlib(&d, o.o.level)? } else { vec![] };
                let k = !z.is_empty() && z.len() < d.len();
                o.put(if k { &z } else { &d })?;
                (o.at - at, d.len() as u64, if k { 0x5a42 } else { 0 }, false)
            }
        };
        n += 1;
        if maj >= 2 {
            t.extend(words(&[ty as u32, gr as u32, (id >> 32) as u32, id as u32]));
            t.extend(n32(at)?);
            t.extend((z as u32 | 1 << 31).to_le_bytes());
            t.extend(n32(mem)?);
            t.extend(comp.to_le_bytes());
            t.extend([1, 0]);
        } else {
            let mut k = words(&[ty as u32, gr as u32, id as u32]);
            if wide {
                k.extend(((id >> 32) as u32).to_le_bytes());
            }
            t.extend(&k);
            t.extend(n32(at)?);
            t.extend(n32(z)?);
            if rf {
                packed.extend(k);
                packed.extend(n32(mem)?);
            }
        }
    }
    if maj < 2 && !packed.is_empty() {
        // Lists what is compressed.
        t.extend(words(&[0xe86b1eef, 0xe86b1eef, 0x286b1f03]));
        if wide {
            t.extend([0; 4]);
        }
        t.extend(n32(o.at)?);
        t.extend(n32(packed.len() as u64)?);
        o.put(&packed)?;
        n += 1;
    }
    let at = o.at;
    let mut size = t.len() as u64;
    if maj >= 2 {
        o.put(&[0; 4])?;
        size += 4;
    }
    o.put(&t)?;
    let iminor = if h.len() > 96 { le32(&h, 60) } else { [3, 2, 0][if maj >= 2 { 0 } else { 2 - wide as usize }] };
    for (i, x) in [(4, maj), (8, min), (36, n), (44, le32(&n32(size)?, 0)), (48, 0), (52, 0), (56, 0), (60, iminor)] {
        head[i..i + 4].copy_from_slice(&x.to_le_bytes());
    }
    if maj >= 2 {
        head[40..44].copy_from_slice(&[0; 4]);
        head[64..72].copy_from_slice(&at.to_le_bytes());
    } else {
        head[32..36].copy_from_slice(&7u32.to_le_bytes());
        head[40..44].copy_from_slice(&n32(at)?);
    }
    o.patch(0, &head)
}

// ------------------------------------------------------------- Total War

fn tw(o: &mut Out, mut v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let mut head = h.clone();
    if h.is_empty() {
        let ver = o.version(None, 5, &[0, 3, 4, 5])?;
        head = format!("PFH{ver}").into_bytes();
        // A mod, without dates.
        head.extend(words(&[3, 0, 0, 0, 0]));
        let t = f_time();
        match ver {
            0 => {}
            3 => head.extend((t * 10_000_000 + 116_444_736_000_000_000).to_le_bytes()),
            _ => head.extend((t as u32).to_le_bytes()),
        }
    }
    let ver = head[3] - b'0';
    let mask = le32(&head, 4);
    v.sort_by_key(|f| f.path.to_lowercase());
    let mut t = vec![];
    // The index comes first, so new files are packed beforehand: sizes now.
    let mut size = 0u64;
    for f in &v {
        size += 4 + if mask & 0x40 != 0 { if ver == 2 || ver == 3 { 8 } else { 4 } } else { 0 } + (ver >= 5) as u64 + f.path.len() as u64 + 1;
    }
    let at = head.len() as u64;
    o.put(&head)?;
    o.zeros(size)?;
    for f in &v {
        let from = o.at;
        let c = match o.raw(f) {
            Some(r) => {
                o.copy(&r.src)?;
                r.code as u8
            }
            None => {
                plain(o, f)?;
                0
            }
        };
        t.extend(n32(o.at - from)?);
        if mask & 0x40 != 0 {
            let old = o.record(f).filter(|_| f.kept.is_some()).map(|r| le64(r, 0));
            let u = f.e.mtime.map_or(0, |m| to_unix(m).0.max(0) as u64);
            if ver == 2 || ver == 3 {
                t.extend(old.unwrap_or(u * 10_000_000 + 116_444_736_000_000_000).to_le_bytes());
            } else {
                t.extend((old.unwrap_or(u) as u32).to_le_bytes());
            }
        }
        if ver >= 5 {
            t.push(c);
        }
        t.extend(f.path.replace('/', "\\").bytes());
        t.push(0);
    }
    o.patch(at, &t)?;
    o.patch(16, &[n32(v.len() as u64)?, n32(size)?].concat())
}
fn f_time() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// ----------------------------------------------------- League of Legends

fn riot(o: &mut Out, v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let (maj, min) = if h.len() > 3 { (3, if h[2] == 3 { h[3] } else { 4 }) } else { (3, 4) };
    if h.len() > 3 && h[2] < 3 {
        return msg("only version 3 of League of Legends' WAD files is written");
    }
    let mut list: Vec<(u64, usize)> = vec![];
    for (i, f) in v.iter().enumerate() {
        let k = match o.record(f).filter(|_| f.same) {
            Some(r) => le64(r, 0),
            // Files without a known name are called by its checksum.
            None => cut(&f.path).1.split('.').next().filter(|n| n.len() == 16 && !f.path.contains('/')).and_then(|n| u64::from_str_radix(n, 16).ok()).unwrap_or(g3::riot_hash(&f.path)),
        };
        list.push((k, i));
    }
    list.sort();
    if list.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(dup());
    }
    // Table of the pieces of files in many frames goes with those files.
    o.zeros(272 + 32 * list.len() as u64)?;
    let mut t = vec![];
    for (k, i) in &list {
        let f = &v[*i];
        let at = o.at;
        let mut e = match o.raw(f) {
            Some(r) => {
                o.copy(&r.src)?;
                r.x.clone()
            }
            None => {
                let d = o.load(f)?;
                let stored = matches!(f.path.rsplit('.').next().unwrap_or(""), "bnk" | "wpk") || !o.pack();
                let z = if stored { vec![] } else { zst(&d, o.o.level)? };
                let b = if !stored && z.len() < d.len() { &z } else { &d };
                o.put(b)?;
                let mut e = vec![0; 32];
                e[12..16].copy_from_slice(&n32(b.len() as u64)?);
                e[16..20].copy_from_slice(&n32(d.len() as u64)?);
                e[20] = if b.len() == d.len() { 0 } else { 3 };
                let sum = if min >= 1 { xxhash_rust::xxh3::xxh3_64(b) } else { le64(&<sha2::Sha256 as sha2::Digest>::digest(b), 0) };
                e[24..].copy_from_slice(&sum.to_le_bytes());
                e
            }
        };
        e[..8].copy_from_slice(&k.to_le_bytes());
        e[8..12].copy_from_slice(&n32(at)?);
        t.extend(e);
    }
    let mut b = vec![b'R', b'W', maj, min];
    // The signature is Riot's alone; loaders of mods do not need it.
    b.resize(268, 0);
    b.extend(n32(list.len() as u64)?);
    b.extend(t);
    o.patch(0, &b)
}

// ---------------------------------------------------------- FromSoftware

fn bnd(o: &mut Out, v: Vec<File>) -> Result<()> {
    let mut h = o.head().to_vec();
    if h.is_empty() {
        // BND4 as Dark Souls III, Sekiro and Elden Ring have it, or DS1's.
        h = vec![0; 64];
        if o.version(None, 4, &[3, 4])? == 4 {
            h[..4].copy_from_slice(b"BND4");
            h[0x0a] = 1;
            h[0x10] = 0x40;
            h[0x18..0x20].copy_from_slice(b"07D7R6\0\0");
            h[0x30] = 1;
            h[0x31] = 0x74;
            h[0x32] = 4;
        } else {
            h[..12].copy_from_slice(b"BND307D7R6\0\0");
            h[0x0c] = 0x74;
        }
    }
    if h.starts_with(b"BHF") {
        return msg("archives in two files (bhd and bdt) are not written");
    }
    let Some(b) = g3::bnd_head(&h) else { return data("binder") };
    let big = b.big;
    let (names, ids, long, packs) = (b.fmt & 12 != 0, b.fmt & 2 != 0, b.fmt & 16 != 0, b.fmt & 32 != 0);
    if !names && v.iter().any(|f| !f.same) {
        return msg("this binder has no names: files can be replaced but not added, removed or renamed");
    }
    if b.v4 && b.ext == 4 && !b.wide {
        // Hashes are of the text either way.
    }
    let w = |x: u32| w32(x, big);
    let q = |x: u64| if big { x.to_be_bytes() } else { x.to_le_bytes() };
    let each = if b.v4 { 16 + if packs { 8 } else { 0 } + if long { 8 } else { 4 } } else { 8 + if long { 8 } else { 4 } } + if ids { 4 } else { 0 } + if names { 4 } else { 0 } + if !b.v4 && packs { 4 } else { 0 };
    let each = if b.v4 && b.fmt == 4 { each + 8 } else { each };
    let base_ = if b.v4 { 0x40 } else { 0x20u64 };
    let mut st = vec![];
    let mut at = vec![];
    let mut full = vec![];
    let sbase = base_ + v.len() as u64 * each as u64;
    // New files get the drive and folder of their neighbours.
    let lead = v.iter().find_map(|f| o.record(f)).map(|r| text(&r[13..])).filter(|n| n.get(1..3) == Some(":\\")).map(|n| n[..3].to_string()).unwrap_or_default();
    for f in &v {
        let n = match o.record(f).filter(|_| f.same) {
            Some(r) => String::from_utf8_lossy(&r[13..]).into_owned(),
            None => format!("{lead}{}", f.path.replace('/', "\\")),
        };
        at.push(sbase + st.len() as u64);
        if names {
            if b.wide {
                for c in n.encode_utf16().chain([0]) {
                    st.extend(w16(c, big));
                }
            } else {
                st.extend(encoding_rs::SHIFT_JIS.encode(&n).0.iter());
                st.push(0);
            }
        }
        full.push(n);
    }
    let mut hash_at = 0;
    if b.v4 && b.ext == 4 {
        while (sbase + st.len() as u64) % 8 != 0 {
            st.push(0);
        }
        hash_at = sbase + st.len() as u64;
        // Groups of paths by the remainder of their hash.
        let g = (v.len() as u32 / 7 + 1..).find(|p| *p < 4 && *p > 1 || (2..).take_while(|d| d * d <= *p).all(|d| p % d != 0) && *p > 1).unwrap_or(2);
        let mut l: Vec<(u32, u32, u32)> = full.iter().enumerate().map(|(i, n)| {
            let n = n.trim().replace('\\', "/").to_lowercase();
            let n = if n.starts_with('/') { n } else { format!("/{n}") };
            let h = n.encode_utf16().fold(0u32, |a, c| a.wrapping_mul(37).wrapping_add(c as u32));
            (h % g, h, i as u32)
        }).collect();
        l.sort();
        st.extend(q(hash_at + 16 + 8 * g as u64));
        st.extend(w(g));
        st.extend([0x10, 8, 8, 0]);
        let mut from = 0;
        for k in 0..g {
            let n = l.iter().filter(|x| x.0 == k).count() as u32;
            st.extend(w(n));
            st.extend(w(from));
            from += n;
        }
        for x in l {
            st.extend(w(x.1));
            st.extend(w(x.2));
        }
    }
    let end = sbase + st.len() as u64;
    o.zeros(end)?;
    let mut t = vec![];
    let mut next = v.iter().filter_map(|f| o.record(f)).map(|r| le32(r, 1)).filter(|i| *i != u32::MAX).max().map_or(0, |n| n.wrapping_add(1));
    for (i, f) in v.iter().enumerate() {
        o.align(16)?;
        let from = o.at;
        let rec = o.record(f);
        // The first byte: whether it is packed by itself; the rest is unknown.
        let mut flags = rec.map_or(if b.bits { 0x40 } else { 0x02 }, |r| r[0]);
        let id = rec.filter(|_| f.same || f.like.is_some()).map(|r| le32(r, 1)).unwrap_or_else(|| {
            next = next.wrapping_add(1);
            next - 1
        });
        let (z, size) = match o.raw(f) {
            Some(r) => (o.copy(&r.src)?, le64(&r.x, 5)),
            None => {
                flags &= if b.bits { !1 } else { !0x80 };
                plain(o, f).map(|n| (n, n))?
            }
        };
        let z32 = le32(&n32(if b.v4 { 0 } else { z })?, 0);
        t.extend([flags, 0, 0, 0]);
        if b.v4 {
            t.extend(w(u32::MAX));
            t.extend(q(z));
            if packs {
                t.extend(q(size));
            }
        } else {
            t.extend(w(z32));
        }
        if long {
            t.extend(q(from));
        } else {
            t.extend(w(le32(&n32(from)?, 0)));
        }
        if ids {
            t.extend(w(id));
        }
        if names {
            t.extend(w(at[i] as u32));
        }
        if b.v4 && b.fmt == 4 {
            t.extend(w(id));
            t.extend([0; 4]);
        }
        if !b.v4 && packs {
            t.extend(w(size as u32));
        }
    }
    let mut b_ = h[..base_ as usize].to_vec();
    if b.v4 {
        b_[12..16].copy_from_slice(&w(v.len() as u32));
        b_[0x10..0x18].copy_from_slice(&q(0x40));
        b_[0x20..0x28].copy_from_slice(&q(each as u64));
        b_[0x28..0x30].copy_from_slice(&q(end));
        b_[0x38..0x40].copy_from_slice(&q(hash_at));
    } else {
        b_[16..20].copy_from_slice(&w(v.len() as u32));
        b_[20..24].copy_from_slice(&w(end as u32));
    }
    b_.extend(t);
    b_.extend(st);
    o.patch(0, &b_)
}
fn dcx(o: &mut Out, v: Vec<File>) -> Result<()> {
    let d = o.load(one(&v, "DCX")?)?;
    let z = if o.o.get("kind").is_some_and(|k| k.eq_ignore_ascii_case("zstd")) { None } else { Some(zlib(&d, o.o.level.max(1))?) };
    let zs = z.is_none();
    let z = match z {
        Some(z) => z,
        None => zst(&d, o.o.level)?,
    };
    let be = |x: usize| u32::try_from(x).map(|x| x.to_be_bytes()).map_err(|_| Error::Msg("this format cannot hold more than 4 GB".into()));
    let mut b = b"DCX\0".to_vec();
    // Dark Souls III and Sekiro take this kind of deflate, Elden Ring both.
    for x in [0x11000u32, 0x18, 0x24, 0x44, 0x4c] {
        b.extend(x.to_be_bytes());
    }
    b.extend(b"DCS\0");
    b.extend(be(d.len())?);
    b.extend(be(z.len())?);
    b.extend(b"DCP\0");
    b.extend(if zs { b"ZSTD" } else { b"DFLT" });
    b.extend(0x20u32.to_be_bytes());
    b.extend(if zs { [0x15, 0, 0, 0] } else { [9, 0, 0, 0] });
    b.extend([0; 12]);
    b.extend([0, 1, 1, 0]);
    b.extend(b"DCA\0\0\0\0\x08");
    o.put(&b)?;
    o.put(&z)
}

// --------------------------------------------------------------- Minecraft

fn mca(o: &mut Out, v: Vec<File>) -> Result<()> {
    o.zeros(8192)?;
    let mut t = vec![0u8; 8192];
    for f in &v {
        let i = match o.record(f).filter(|_| f.same) {
            Some(r) => le32(r, 0) as usize & 1023,
            None => {
                let k: Vec<i64> = base(&f.path).split('.').filter_map(|x| x.parse().ok()).collect();
                let [x, z] = k[..] else { return msg(format!("{}: files of a region are called chunk.X.Z.nbt", f.path)) };
                (x.rem_euclid(32) + z.rem_euclid(32) * 32) as usize
            }
        };
        if t[i * 4..i * 4 + 4] != [0; 4] {
            return msg(format!("{}: this place in the region is taken twice", f.path));
        }
        let at = o.at;
        o.put(&[0; 5])?;
        let c = match o.raw(f) {
            Some(r) => {
                o.copy(&r.src)?;
                r.code as u8
            }
            None => {
                let d = o.load(f)?;
                if o.pack() {
                    let z = zlib(&d, o.o.level)?;
                    o.put(&z)?;
                    2
                } else {
                    o.put(&d)?;
                    3
                }
            }
        };
        let n = o.at - at;
        if n > 255 * 4096 {
            return msg(format!("{}: too large for a region file", f.path));
        }
        let mut h = ((n - 4) as u32).to_be_bytes().to_vec();
        h.push(c);
        o.patch(at, &h)?;
        o.align(4096)?;
        t[i * 4..i * 4 + 4].copy_from_slice(&(((at / 4096) as u32) << 8 | n.div_ceil(4096) as u32).to_be_bytes());
        t[4096 + i * 4..4100 + i * 4].copy_from_slice(&(f.e.mtime.map_or(0, |m| to_unix(m).0) as u32).to_be_bytes());
    }
    o.patch(0, &t)
}

// ------------------------------------------------------------- PlayStation

fn psarc(o: &mut Out, v: Vec<File>) -> Result<()> {
    let h = o.head().to_vec();
    let keep = h.len() >= 32 && &h[8..12] == b"zlib" && be32(&h, 24) == 65536;
    const BS: usize = 65536;
    let abs = h.len() >= 32 && be32(&h, 28) & 2 != 0;
    let names = v.iter().map(|f| if abs { format!("/{}", f.path) } else { f.path.clone() }).collect::<Vec<_>>().join("\n");
    let mut z: Vec<u16> = vec![];
    // md5 of the name, first block, size, place
    let mut t: Vec<([u8; 16], u32, u64, u64)> = vec![];
    // How many blocks there will be decides where the data starts.
    let count = |n: u64| n.div_ceil(BS as u64);
    let mut total = count(names.len() as u64);
    for f in &v {
        total += match &f.src {
            ItemSrc::File(p) => count(std::fs::metadata(p)?.len()),
            _ => count(f.e.size.unwrap_or(0)),
        };
    }
    let toc = 32 + 30 * (v.len() as u64 + 1) + total * 2;
    o.zeros(toc)?;
    let level = o.o.level;
    let pack = |o: &mut Out, r: &mut dyn Read, z: &mut Vec<u16>| -> Result<u64> {
        let mut n = 0;
        loop {
            let b = read_chunk(r, BS * 16)?;
            if b.is_empty() {
                return Ok(n);
            }
            n += b.len() as u64;
            let c: Vec<&[u8]> = b.chunks(BS).collect();
            let zs = each(&c, o.o.threads, |c| if level == 0 { Ok(vec![]) } else { zlib(c, level) })?;
            for (c, d) in c.iter().zip(&zs) {
                let k = !d.is_empty() && d.len() < c.len();
                let w = if k { &d[..] } else { c };
                o.put(w)?;
                // 0 stands for a full block.
                z.push(w.len() as u16);
            }
            o.p.advance(b.len() as u64)?;
        }
    };
    let at = o.at;
    let n = pack(o, &mut names.as_bytes(), &mut z)?;
    t.push(([0; 16], 0, n, at));
    for (i, f) in v.iter().enumerate() {
        let first = z.len() as u32;
        let at = o.at;
        let nm = if abs { format!("/{}", f.path) } else { f.path.clone() };
        // Upper case, if the archive ignores the case.
        let nm = if h.len() >= 32 && be32(&h, 28) & 1 != 0 { nm.to_uppercase() } else { nm };
        let id: [u8; 16] = <md5::Md5 as md5::Digest>::digest(nm.as_bytes()).into();
        let n = match o.raw(f).filter(|_| keep) {
            Some(r) => {
                o.p.start(&f.path);
                o.copy(&r.src)?;
                z.extend(r.x[16..].chunks_exact(4).map(|c| le32(c, 0) as u16));
                f.e.size.unwrap_or(0)
            }
            None => {
                o.p.start(&f.path);
                let mut r = open_src(&f.src, o.old)?;
                pack(o, &mut r, &mut z)?
            }
        };
        let _ = i;
        t.push((o.record(f).filter(|_| f.same).map_or(id, |r| r[..16].try_into().unwrap()), first, n, at));
    }
    if z.len() as u64 != total {
        return msg("a file changed while it was read");
    }
    let mut b = b"PSAR\0\x01\0\x04zlib".to_vec();
    if keep {
        b[4..8].copy_from_slice(&h[4..8]);
    }
    for x in [toc as u32, 30, t.len() as u32, BS as u32, if h.len() >= 32 { be32(&h, 28) } else { 0 }] {
        b.extend(x.to_be_bytes());
    }
    for (id, first, n, at) in t {
        b.extend(id);
        b.extend(first.to_be_bytes());
        b.extend(&n.to_be_bytes()[3..]);
        b.extend(&at.to_be_bytes()[3..]);
    }
    for x in z {
        b.extend(x.to_be_bytes());
    }
    o.patch(0, &b)
}
fn pbp(o: &mut Out, v: Vec<File>) -> Result<()> {
    if let Some(f) = v.iter().find(|f| !g3::PBP.iter().any(|n| n.eq_ignore_ascii_case(&f.path))) {
        return msg(format!("{}: a PBP holds only {}", f.path, g3::PBP.join(", ")));
    }
    o.zeros(40)?;
    let mut b = b"\0PBP".to_vec();
    b.extend(if o.head().len() == 4 { o.head().to_vec() } else { vec![0, 0, 1, 0] });
    for n in g3::PBP {
        b.extend(n32(o.at)?);
        if let Some(f) = v.iter().find(|f| n.eq_ignore_ascii_case(&f.path)) {
            plain(o, f)?;
        }
    }
    o.patch(0, &b)
}
fn nsp(o: &mut Out, v: Vec<File>) -> Result<()> {
    let mut st = vec![];
    let mut at = vec![];
    for f in &v {
        at.push(st.len() as u32);
        st.extend(f.path.bytes());
        st.push(0);
    }
    let h = 16 + 24 * v.len();
    st.resize((h + st.len()).next_multiple_of(32) - h, 0);
    let data = (h + st.len()) as u64;
    o.zeros(data)?;
    let mut b = b"PFS0".to_vec();
    b.extend(words(&[v.len() as u32, st.len() as u32, 0]));
    for (f, a) in v.iter().zip(at) {
        let from = o.at - data;
        let n = plain(o, f)?;
        b.extend(from.to_le_bytes());
        b.extend(n.to_le_bytes());
        b.extend(words(&[a, 0]));
    }
    b.extend(st);
    o.patch(0, &b)
}
/// The file system of Xbox discs: a sorted tree in every folder.
fn xiso(o: &mut Out, v: Vec<File>) -> Result<()> {
    struct E {
        name: String,
        dir: Option<usize>,
        file: usize,
        sector: u32,
        size: u32,
        at: usize,
    }
    // Every folder with its entries; the root is the first.
    fn walk(t: &Tree, all: &mut Vec<Vec<E>>) -> usize {
        let me = all.len();
        all.push(vec![]);
        let mut l: Vec<E> = t.files.iter().map(|(n, i)| E { name: n.clone(), dir: None, file: *i, sector: 0, size: 0, at: 0 }).collect();
        for (n, d) in &t.dirs {
            let k = walk(d, all);
            l.push(E { name: n.clone(), dir: Some(k), file: 0, sector: 0, size: 0, at: 0 });
        }
        l.sort_by_key(|e| e.name.to_uppercase());
        all[me] = l;
        me
    }
    let mut all = vec![];
    walk(&tree(&v), &mut all);
    let mut size = vec![];
    for l in &mut all {
        let mut at = 0usize;
        for e in l.iter_mut() {
            if e.name.len() > 255 {
                return msg(format!("{}: the name is too long", e.name));
            }
            let n = (14 + e.name.len()).next_multiple_of(4);
            // Entries do not cross sectors.
            if at / 2048 != (at + n - 1) / 2048 {
                at = at.next_multiple_of(2048);
            }
            e.at = at;
            at += n;
        }
        if at > 0x3fffc {
            return msg("a folder has too many files for an Xbox image");
        }
        size.push(at.next_multiple_of(2048));
    }
    let mut place = vec![];
    let mut at = 33u32;
    for s in &size {
        place.push(at);
        at += (*s / 2048).max(1) as u32;
    }
    o.zeros(at as u64 * 2048)?;
    for l in &mut all {
        for e in l.iter_mut().filter(|e| e.dir.is_none()) {
            o.align(2048)?;
            e.sector = (o.at / 2048) as u32;
            e.size = le32(&n32(plain(o, &v[e.file])?)?, 0);
        }
    }
    // The format wants whole blocks of 64 KB.
    o.align(65536)?;
    fn link(l: &[E], a: usize, b: usize, kids: &mut [(u16, u16)]) -> u16 {
        if a >= b {
            return 0;
        }
        let m = (a + b) / 2;
        kids[m] = (link(l, a, m, kids), link(l, m + 1, b, kids));
        (l[m].at / 4) as u16
    }
    for (k, l) in all.iter().enumerate() {
        let mut b = vec![0xffu8; size[k].max(2048)];
        let mut kids = vec![(0, 0); l.len()];
        link(l, 0, l.len(), &mut kids);
        // The search begins with the first entry, which has to be the middle.
        let root = l.len() / 2;
        let mut order: Vec<usize> = (0..l.len()).collect();
        if !l.is_empty() {
            order.remove(root);
            order.insert(0, root);
        }
        let mut pos = vec![0usize; l.len()];
        let mut at = 0;
        for i in &order {
            let n = (14 + l[*i].name.len()).next_multiple_of(4);
            if at / 2048 != (at + n - 1) / 2048 {
                at = at.next_multiple_of(2048);
            }
            pos[*i] = at;
            at += n;
        }
        if at > b.len() {
            b.resize(at.next_multiple_of(2048), 0xff);
            if b.len() > size[k] {
                return msg("a folder has too many files for an Xbox image");
            }
        }
        fn tie(a: usize, b: usize, pos: &[usize], kids: &mut [(u16, u16)]) -> u16 {
            if a >= b {
                return 0;
            }
            let m = (a + b) / 2;
            kids[m] = (tie(a, m, pos, kids), tie(m + 1, b, pos, kids));
            (pos[m] / 4) as u16
        }
        tie(0, l.len(), &pos, &mut kids);
        for (i, e) in l.iter().enumerate() {
            let p = pos[i];
            let (sec, n, at) = match e.dir {
                Some(d) => (place[d], size[d] as u32, 0x10),
                None => (e.sector, e.size, 0x20),
            };
            b[p..p + 2].copy_from_slice(&kids[i].0.to_le_bytes());
            b[p + 2..p + 4].copy_from_slice(&kids[i].1.to_le_bytes());
            b[p + 4..p + 8].copy_from_slice(&sec.to_le_bytes());
            b[p + 8..p + 12].copy_from_slice(&n.to_le_bytes());
            b[p + 12] = at;
            b[p + 13] = e.name.len() as u8;
            b[p + 14..p + 14 + e.name.len()].copy_from_slice(e.name.as_bytes());
        }
        o.patch(place[k] as u64 * 2048, &b)?;
    }
    let mut h = vec![0u8; 2048];
    h[..20].copy_from_slice(b"MICROSOFT*XBOX*MEDIA");
    h[20..24].copy_from_slice(&place[0].to_le_bytes());
    h[24..28].copy_from_slice(&(size[0] as u32).to_le_bytes());
    h[28..36].copy_from_slice(&(f_time() * 10_000_000 + 116_444_736_000_000_000).to_le_bytes());
    h[2028..].copy_from_slice(b"MICROSOFT*XBOX*MEDIA");
    o.patch(32 * 2048, &h)
}
