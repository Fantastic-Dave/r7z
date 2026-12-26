//! Rockstar's RPF 0, 2, 3, 4, 6 and 7 and IMG 3, all without encryption.
use super::*;
use crate::fmt::{keys::joaat, rpf};
use std::collections::BTreeMap;

#[derive(Default)]
struct Dir {
    dirs: BTreeMap<String, (String, Dir)>,
    files: Vec<(String, usize)>,
}
/// A folder with its children's first number and count, or a file.
struct Node {
    name: String,
    dir: Option<(u32, u32)>,
    file: usize,
}
/// Folders first come, first served; children lie side by side.
fn flat(v: &[File], by: &dyn Fn(&str, Option<usize>) -> (u32, String)) -> Vec<Node> {
    let mut root = Dir::default();
    for (i, f) in v.iter().enumerate() {
        let (d, n) = cut(&f.path);
        let mut at = &mut root;
        for p in d.split('/').filter(|p| !p.is_empty()) {
            at = &mut at.dirs.entry(p.to_lowercase()).or_insert_with(|| (p.into(), Dir::default())).1;
        }
        at.files.push((n.into(), i));
    }
    let mut out = vec![Node { name: String::new(), dir: Some((0, 0)), file: 0 }];
    let mut todo = std::collections::VecDeque::from([(0, root)]);
    while let Some((me, d)) = todo.pop_front() {
        let mut kids: Vec<(String, Option<Dir>, usize)> = d.dirs.into_values().map(|(n, d)| (n, Some(d), 0)).collect();
        kids.extend(d.files.into_iter().map(|(n, i)| (n, None, i)));
        kids.sort_by_cached_key(|k| by(&k.0, k.1.is_none().then_some(k.2)));
        out[me].dir = Some((out.len() as u32, kids.len() as u32));
        for (name, d, file) in kids {
            out.push(Node { name, dir: d.as_ref().map(|_| (0, 0)), file });
            if let Some(d) = d {
                todo.push_back((out.len() - 1, d));
            }
        }
    }
    out
}
/// Streams and archives inside have to be there as they are.
fn never(p: &str) -> bool {
    let p = p.to_lowercase();
    [".rpf", ".awc", ".bik", ".bk2", ".img", ".ivf"].iter().any(|x| p.ends_with(x))
}
/// The hash of a name, or the one a name was made of.
fn hash(n: &str) -> u32 {
    if n.len() == 8 && n.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)) {
        return u32::from_str_radix(n, 16).unwrap_or(0);
    }
    joaat(n.to_lowercase().as_bytes())
}
pub fn write(o: &mut Out, v: Vec<File>) -> Result<()> {
    let old = o.old.and_then(rpf::stored);
    let was = old.map(|x| x.0);
    let ver = match o.o.get("ver").map(|v| if v.eq_ignore_ascii_case("img3") { "IMG3".into() } else { format!("RPF{v}") }).or(was.map(String::from)).unwrap_or("RPF7".into()).as_str() {
        "RPF0" => 0,
        "RPF2" => 2,
        "RPF3" => 3,
        "RPF4" => 4,
        "RPF6" => 6,
        "RPF7" => 7,
        "IMG3" => 13,
        "RPF8" | "RPF9" => return msg("archives of Red Dead Redemption 2 and GTA VI are signed by Rockstar, so the games refuse changed ones; extract the files and use a mod loader"),
        "IMG1" => return msg("this .img has its list of files in a .dir file beside it, which r7z does not write"),
        k => return msg(format!("{k} cannot be written; possible versions are 0, 2, 3, 4, 6 and 7")),
    };
    let same = old.filter(|x| x.0.ends_with(&ver.to_string()) && ver != 13 || ver == 13 && x.0 == "IMG3").map(|x| x.1);
    let raw = |f: &File| f.kept.and_then(|k| same?.get(&k));
    let rec = |f: &File| f.like.and_then(|k| same?.get(&k));
    match ver {
        7 => rpf7(o, &v, &raw),
        13 => img3(o, &v, &raw, &rec),
        _ => older(o, &v, ver, &raw, &rec),
    }
}
type Find<'a, 'b> = &'b dyn Fn(&File) -> Option<&'a Raw>;

fn rpf7(o: &mut Out, v: &[File], raw: Find) -> Result<()> {
    let nodes = flat(v, &|n, _| (0, n.to_lowercase()));
    // Places of names have 16 bits; with many they count in steps.
    let mut shift = 0;
    let (names, at) = loop {
        let mut b: Vec<u8> = vec![];
        let mut seen: std::collections::HashMap<&str, u32> = Default::default();
        let mut v = vec![];
        for n in &nodes {
            let k = *seen.entry(&n.name).or_insert_with(|| {
                b.resize(b.len().next_multiple_of(1 << shift), 0);
                let k = b.len() as u32;
                b.extend(n.name.as_bytes());
                b.push(0);
                k
            });
            v.push(k >> shift);
        }
        if v.iter().all(|k| *k <= 0xffff) {
            b.resize(b.len().next_multiple_of(16), 0);
            break (b, v);
        }
        shift += 1;
        if shift > 7 {
            return msg("too many names for one RPF archive");
        }
    };
    o.zeros(16 + nodes.len() as u64 * 16 + names.len() as u64)?;
    let mut t = vec![];
    for (n, name) in nodes.iter().zip(at) {
        if let Some((a, b)) = n.dir {
            t.extend((name as u64 | 0x7f_ffff << 40).to_le_bytes());
            t.extend(words(&[a, b]));
            continue;
        }
        let f = &v[n.file];
        o.align(512)?;
        let at = o.at;
        if at >> 9 >= 0x7f_ffff {
            return msg("an RPF archive cannot be larger than 4 GB");
        }
        let mut start = vec![];
        if raw(f).is_none() {
            open_src(&f.src, o.old)?.take(16).read_to_end(&mut start)?;
        }
        let (len, x, y, res) = match raw(f) {
            Some(r) => {
                o.p.start(&f.path);
                let mut n = o.copy(&r.src)?;
                if r.code == 0 {
                    n = 0;
                }
                (n, le32(&r.x, 0), if r.code == 2 { le32(&r.x, 4) } else { 0 }, r.code == 2)
            }
            None if start.len() == 16 && start.starts_with(b"RSC7") => (o.store(f, &mut |_| {})?, le32(&start, 8), le32(&start, 12), true),
            None if never(&f.path) || !o.pack() => {
                let n = o.store(f, &mut |_| {})?;
                (0, u32::from_le_bytes(n32(n)?), 0, false)
            }
            None => {
                let d = o.load(f)?;
                let mut z = vec![];
                raw_deflate(&d, o.o.level, &mut z)?;
                let good = z.len() < d.len() && z.len() < 0xff_ffff;
                o.put(if good { &z } else { &d })?;
                (if good { z.len() as u64 } else { 0 }, u32::from_le_bytes(n32(d.len() as u64)?), 0, false)
            }
        };
        let mut field = len;
        if len >= 0xff_ffff {
            if !res {
                return msg(format!("{}: too large to stay packed", f.path));
            }
            // Its size is spread over its own header.
            let l = n32(len)?;
            for (p, b) in [7, 14, 5, 2].into_iter().zip(l) {
                o.patch(at + p, &[b])?;
            }
            field = 0xff_ffff;
        } else if res {
            // A header that told the size once is a plain one again.
            o.patch(at, b"RSC7")?;
            o.patch(at + 4, &words(&[(x >> 28) << 4 | y >> 28, x, y]))?;
        }
        t.extend((name as u64 | field << 16 | (at >> 9) << 40 | (res as u64) << 63).to_le_bytes());
        t.extend(words(&[x, y]));
    }
    o.align(512)?;
    let mut h = b"7FPR".to_vec();
    h.extend(words(&[nodes.len() as u32, names.len() as u32 | shift << 28]));
    h.extend(b"OPEN");
    h.extend(t);
    h.extend(names);
    o.patch(0, &h)
}
/// The first words of a resource file before GTA V: type and flags.
fn resource(h: &[u8]) -> Option<(u32, u32, u32)> {
    if h.len() < 12 {
        return None;
    }
    // "RSC", then the version; the other way round on big-endian consoles.
    match (h[0], h[1], h[2], h[3]) {
        (b'R', b'S', b'C', 5..=6) => Some((le32(h, 4), le32(h, 8), 0)),
        (0x05 | 0x06, b'C', b'S', b'R') => Some((be32(h, 4), be32(h, 8), 0)),
        (0x85 | 0x86, b'C', b'S', b'R') if h.len() >= 16 => Some((be32(h, 4), be32(h, 8), be32(h, 12))),
        _ => None,
    }
}
fn older(o: &mut Out, v: &[File], ver: u32, raw: Find, rec: Find) -> Result<()> {
    let hashed = ver == 3 || ver == 6;
    // A file keeps the hash it had: its name may only be a guess.
    let id = |n: &str, i: Option<usize>| i.and_then(|i| rec(&v[i]).filter(|_| v[i].same).map(|r| le32(&r.x, 0))).unwrap_or_else(|| hash(n));
    let nodes = flat(v, &|n, i| if hashed { (id(n, i), String::new()) } else { (0, n.to_lowercase()) });
    let mut names = vec![];
    let mut place = vec![];
    for n in &nodes {
        place.push(names.len() as u32);
        names.extend(if n.name.is_empty() && ver != 6 { b"/" } else { n.name.as_bytes() });
        names.push(0);
    }
    let count = nodes.len() as u64;
    let each = if ver == 6 { 20 } else { 16 };
    let front = if ver == 6 { 16 } else { 0x800 };
    let own = if hashed { 0 } else { names.len().next_multiple_of(16) };
    o.zeros(front + (count * each).next_multiple_of(16) + own as u64)?;
    let shift = if ver == 4 || ver == 6 { 3 } else { 0 };
    let mut e: Vec<[u32; 5]> = vec![];
    let mut times = vec![];
    for (n, name) in nodes.iter().zip(&place) {
        let key = if hashed { id(&n.name, n.dir.is_none().then_some(n.file)) } else { *name };
        times.push(0u32);
        if let Some((a, b)) = n.dir {
            e.push(match ver {
                0 => [key | 1 << 31, a, b, b, 0],
                _ => [if hashed && e.is_empty() { 0 } else { key }, 0, a | 1 << 31, b, 0],
            });
            continue;
        }
        let f = &v[n.file];
        // The kind of a resource stands in the low bits of its place.
        o.align(2048)?;
        let at = o.at;
        let w = u32::from_le_bytes(n32(at >> shift)?);
        if w >> 31 != 0 {
            return msg("the archive gets too large for this version");
        }
        if ver == 6 {
            if let Some(t) = f.e.mtime {
                times.pop();
                times.push((to_unix(t).0 - 946_684_800).clamp(0, u32::MAX as i64) as u32);
            }
        }
        if let Some(r) = raw(f) {
            o.p.start(&f.path);
            let len = u32::from_le_bytes(n32(o.copy(&r.src)?)?);
            let x = |i: usize| le32(&r.x, i * 4);
            e.push(match (ver, r.code) {
                (0, _) => [key, w, len, x(3), 0],
                (_, 2) => [key, x(1), w | x(2) & 0xff, x(3), if ver == 6 { x(4) } else { 0 }],
                (6, _) => [key, len, w, x(3), x(4)],
                _ => [key, x(1), w, x(3), 0],
            });
            continue;
        }
        let mut start = vec![];
        open_src(&f.src, o.old)?.take(16).read_to_end(&mut start)?;
        let res = if ver == 0 || ver == 3 && rec(f).is_none_or(|r| r.code != 2) { None } else { resource(&start) };
        if let Some((kind, a, b)) = res {
            let len = u32::from_le_bytes(n32(o.store(f, &mut |_| {})?)?);
            e.push([key, len, w | kind & 0xff, a | 1 << 31, b]);
            continue;
        }
        let (len, size, packed) = if o.pack() && ver != 6 && !never(&f.path) {
            let d = o.load(f)?;
            let mut z = vec![];
            raw_deflate(&d, o.o.level, &mut z)?;
            let good = z.len() < d.len();
            o.put(if good { &z } else { &d })?;
            (z.len().min(d.len()) as u64, d.len() as u64, good)
        } else {
            let n = o.store(f, &mut |_| {})?;
            (n, n, false)
        };
        let (len, size) = (u32::from_le_bytes(n32(len)?), u32::from_le_bytes(n32(size)?));
        if size >> 30 != 0 {
            return msg(format!("{}: files of 1 GB and more do not fit", f.path));
        }
        e.push(match ver {
            0 => [key, w, len, size, 0],
            6 => [key, len, w, size, 0],
            _ => [key, size, w, if packed { len | 1 << 30 } else { 0 }, 0],
        });
    }
    if ver == 6 {
        // Names and dates follow at the end; the game does without them.
        o.align(2048)?;
        let at = o.at;
        for (p, t) in place.iter().zip(times) {
            o.put(&p.to_be_bytes())?;
            o.put(&t.to_be_bytes())?;
        }
        o.put(&names)?;
        o.align(16)?;
        let mut h = b"RPF6".to_vec();
        for x in [count as u32, (at >> 3) as u32, 0] {
            h.extend(x.to_be_bytes());
        }
        h.extend(e.iter().flatten().flat_map(|x| x.to_be_bytes()));
        return o.patch(0, &h);
    }
    let mut t: Vec<u8> = e.iter().flat_map(|e| e[..4].iter().flat_map(|x| x.to_le_bytes())).collect();
    if !hashed {
        names.resize(own, 0);
        t.extend(names);
    }
    let mut h = format!("RPF{ver}").into_bytes();
    h.extend(words(&[t.len() as u32, count as u32, 0, 0, 0]));
    o.patch(0, &h)?;
    o.patch(0x800, &t)
}
fn img3(o: &mut Out, v: &[File], raw: Find, rec: Find) -> Result<()> {
    let mut names = vec![];
    for f in v {
        names.extend(base(&f.path).as_bytes());
        names.push(0);
    }
    let len = v.len() * 16 + names.len();
    o.zeros(20 + len as u64)?;
    let first = v.iter().find_map(rec).map_or((3, 0xe9), |r| (le32(&r.x, 8), le32(&r.x, 12)));
    let mut h = words(&[0xa94e_2a52, first.0, v.len() as u32, len as u32]);
    h.extend(16u16.to_le_bytes());
    h.extend((first.1 as u16).to_le_bytes());
    for f in v {
        o.align(2048)?;
        let at = o.at >> 11;
        let (n, a, b) = match raw(f) {
            Some(r) => {
                o.p.start(&f.path);
                (o.copy(&r.src)?, le32(&r.x, 0), le32(&r.x, 4))
            }
            None => {
                let mut start = vec![];
                open_src(&f.src, o.old)?.take(16).read_to_end(&mut start)?;
                let n = o.store(f, &mut |_| {})?;
                // Flags of a resource, the size of any other file.
                match resource(&start) {
                    Some((kind, fl, _)) => (n, fl, kind),
                    None => (n, u32::from_le_bytes(n32(n)?), rec(f).map_or(0, |r| le32(&r.x, 4))),
                }
            }
        };
        let blocks = u16::try_from(n.div_ceil(2048)).map_err(|_| Error::Msg(format!("{}: too large for an IMG file", f.path)))?;
        let gap = (blocks as u64 * 2048 - n) as u16;
        h.extend(words(&[a, b, at as u32]));
        h.extend(blocks.to_le_bytes());
        h.extend(gap.to_le_bytes());
    }
    o.align(2048)?;
    h.extend(names);
    o.patch(0, &h)
}
