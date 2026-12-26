//! Ren'Py, RPG Maker, Larian, The Witcher 3, Cyberpunk 2077, RE Engine,
//! Blizzard's MPQ and Unity's web data.
use super::*;
use crate::fmt::{games2, mpq as mq};
use sha1::{Digest, Sha1};

pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    match kind {
        "RenPy" => rpa(o, v),
        "RpgMaker" => rgss(o, v),
        "Larian" => lspk(o, v),
        "Witcher" => witcher(o, v),
        "Cyberpunk" => rdar(o, v),
        "REEngine" => kpka(o, v),
        "Mpq" => mpq(o, v),
        "UnityWebData" => web(o, v),
        _ => unsup(format!("creating {kind} archives")),
    }
}
/// Contents that gain nothing from being packed again.
fn dense(p: &str) -> bool {
    let p = p.to_lowercase();
    [".wem", ".bnk", ".bk2", ".mp3", ".ogg", ".opus", ".mp4", ".webm", ".jpg", ".png", ".pck", ".sbnk"].iter().any(|x| p.ends_with(x))
}
/// Stores a file whole, packed by `f` if that makes it shorter: length in the
/// archive, length unpacked, and whether it is packed.
fn squeeze(o: &mut Out, f: &File, on: bool, pack: impl FnOnce(&[u8]) -> Result<Vec<u8>>) -> Result<(u64, u64, bool)> {
    if !on || !o.pack() || dense(&f.path) {
        let n = o.store(f, &mut |_| {})?;
        return Ok((n, n, false));
    }
    let d = o.load(f)?;
    let z = if d.is_empty() { vec![] } else { pack(&d)? };
    let good = z.len() < d.len();
    o.put(if good { &z } else { &d })?;
    Ok((z.len().min(d.len()) as u64, d.len() as u64, good))
}
fn rpa(o: &mut Out, v: Vec<File>) -> Result<()> {
    let line = if o.head().is_empty() {
        match o.o.get("ver").unwrap_or("3.0") {
            "2.0" | "2" => "RPA-2.0 0000000000000000".into(),
            "3.0" | "3" => "RPA-3.0 0000000000000000 42424242".to_string(),
            v => return msg(format!("Ren'Py archives have version 2.0 or 3.0, not {v}")),
        }
    } else {
        text(o.head())
    };
    let mut w: Vec<String> = line.split_whitespace().map(String::from).collect();
    let key = games2::rpa_key(&w)?;
    o.zeros(line.len() as u64 + 1)?;
    let mut p = b"\x80\x02}(".to_vec();
    let num = |p: &mut Vec<u8>, n: u64| {
        let mut b = (n ^ key).to_le_bytes().to_vec();
        b.push(0);
        while b.len() > 1 && b[b.len() - 1] == 0 && b[b.len() - 2] < 128 {
            b.pop();
        }
        p.extend([0x8a, b.len() as u8]);
        p.extend(b);
    };
    for f in &v {
        let at = o.at;
        let n = o.store(f, &mut |_| {})?;
        p.push(b'X');
        p.extend(n32(f.path.len() as u64)?);
        p.extend(f.path.as_bytes());
        p.push(b']');
        num(&mut p, at);
        num(&mut p, n);
        p.extend(b"\x86a");
    }
    p.extend(b"u.");
    w[1] = format!("{:01$x}", o.at, w[1].len());
    let z = zlib(&p, 9)?;
    o.put(&z)?;
    let l = w.join(" ") + "\n";
    if l.len() != line.len() + 1 {
        return Err(Error::Data("Ren'Py header".into()));
    }
    o.patch(0, l.as_bytes())
}
fn rgss(o: &mut Out, v: Vec<File>) -> Result<()> {
    use games2::rgss_step as step;
    let head = o.head();
    let ver = o.version(head.get(7).map(|v| *v as u32), 3, &[1, 3])?;
    o.put(&[&b"RGSSAD\0"[..], &[ver as u8]].concat())?;
    fn hide(o: &mut Out, f: &File, mut k: u32) -> Result<u64> {
        o.store(f, &mut |b| {
            for w in b.chunks_mut(4) {
                w.iter_mut().zip(k.to_le_bytes()).for_each(|(b, k)| *b ^= k);
                k = games2::rgss_step(k);
            }
        })
    }
    let name = |f: &File| f.path.replace('/', "\\").into_bytes();
    if ver == 1 {
        let mut k = 0xdead_cafeu32;
        for f in &v {
            let mut n = name(f);
            o.put(&(n.len() as u32 ^ k).to_le_bytes())?;
            k = step(k);
            for c in &mut n {
                *c ^= k as u8;
                k = step(k);
            }
            o.put(&n)?;
            let at = o.at;
            o.put(&[0; 4])?;
            let size = hide(o, f, step(k))?;
            o.patch(at, &(u32::from_le_bytes(n32(size)?) ^ k).to_le_bytes())?;
            k = step(k);
        }
        return Ok(());
    }
    let seed = if head.len() == 12 && head[7] == 3 { le32(head, 8) } else { 0x0b5e_a1d5 };
    let k = seed.wrapping_mul(9).wrapping_add(3);
    let mut t = seed.to_le_bytes().to_vec();
    let len = 4 + v.iter().map(|f| 16 + f.path.len() as u64).sum::<u64>() + 4;
    o.zeros(len)?;
    for f in &v {
        let mut n = name(f);
        let own = crc32fast::hash(&n);
        let at = o.at;
        let size = hide(o, f, own)?;
        for x in [u32::from_le_bytes(n32(at)?), u32::from_le_bytes(n32(size)?), own, n.len() as u32] {
            t.extend((x ^ k).to_le_bytes());
        }
        n.iter_mut().enumerate().for_each(|(i, c)| *c ^= k.to_le_bytes()[i & 3]);
        t.extend(n);
    }
    t.extend(k.to_le_bytes());
    o.patch(8, &t)
}
fn web(o: &mut Out, v: Vec<File>) -> Result<()> {
    let len = 20 + v.iter().map(|f| 12 + f.path.len() as u64).sum::<u64>();
    o.zeros(len)?;
    let mut t = b"UnityWebData1.0\0".to_vec();
    t.extend(n32(len)?);
    for f in &v {
        let at = o.at;
        let n = o.store(f, &mut |_| {})?;
        t.extend(n32(at)?);
        t.extend(n32(n)?);
        t.extend(n32(f.path.len() as u64)?);
        t.extend(f.path.as_bytes());
    }
    o.patch(0, &t)
}

// ------------------------------------------------------------------ Larian

fn lspk(o: &mut Out, v: Vec<File>) -> Result<()> {
    // The reader leaves: version, parts, flags, priority.
    let head = o.head();
    let old = (head.len() == 8).then(|| le32(head, 0));
    let ver = o.version(old, 18, &[7, 9, 10, 13, 15, 16, 18])?;
    let parts = if head.len() == 8 { le16(head, 4) as u32 } else { 1 };
    // Never one stream for all: that could not be changed file by file.
    let (flags, prio) = if head.len() == 8 { (head[6] & !4, head[7]) } else { (0, 0) };
    let each = match ver {
        7 | 9 | 18 => 272,
        10 | 13 => 280,
        _ => 296,
    };
    let front = match ver {
        7 | 9 => (21 + v.len() as u64 * each).next_multiple_of(4096),
        10 => (24 + v.len() as u64 * each).next_multiple_of(64),
        13 => 0,
        15 => 38,
        _ => 40,
    };
    let base_ = if ver <= 10 { front } else { 0 };
    o.zeros(front)?;
    let level = o.o.level;
    let mut t = vec![];
    for f in &v {
        let n = fixed(&f.path, 255)?;
        t.extend(n);
        t.push(0);
        let (at, len, size, method, part) = match o.raw(f) {
            // What lies in another part of the package stays there.
            Some(r) if le32(&r.x, 0) > 0 => (le64(&r.x, 4), le64(&r.x, 12), r.size, r.code, le32(&r.x, 0)),
            Some(r) => {
                o.p.start(&f.path);
                let at = o.at;
                (at - base_, o.copy(&r.src)?, r.size, r.code, 0)
            }
            None => {
                let at = o.at;
                let (len, size, packed) = squeeze(o, f, true, |d| if ver < 10 { zlib(d, level) } else { Ok(lz4_block(d, level)) })?;
                (at - base_, len, size, if !packed { 0 } else if ver < 10 { 1 } else { 2 }, 0)
            }
        };
        if part == 0 {
            // Each file starts on a round place, counted after the header.
            let to = if ver <= 9 { 4096 } else { 64 };
            let k = if ver >= 16 { 40 } else { 0 };
            let gap = (o.at - k).next_multiple_of(to) + k - o.at;
            o.put(&vec![0xad; gap as usize])?;
        }
        let full = if method == 0 { 0 } else { size };
        let fl = method as u32 | if method != 0 && ver >= 13 { 0x20 } else { 0 };
        match ver {
            7 | 9 => {
                for x in [at, len, full, part as u64] {
                    t.extend(n32(x)?);
                }
            }
            10 | 13 => {
                for x in [at, len, full, part as u64, fl as u64, 0] {
                    t.extend(n32(x)?);
                }
            }
            18 => {
                t.extend(&at.to_le_bytes()[..6]);
                t.extend([part as u8, fl as u8]);
                t.extend(n32(len)?);
                t.extend(n32(full)?);
            }
            _ => {
                for x in [at, len, full] {
                    t.extend(x.to_le_bytes());
                }
                t.extend(words(&[part, fl, 0, 0]));
            }
        }
    }
    let n = n32(v.len() as u64)?;
    if ver <= 10 {
        let mut h = if ver == 10 { b"LSPK".to_vec() } else { vec![] };
        h.extend(ver.to_le_bytes());
        h.extend(n32(front)?);
        if ver == 10 {
            h.extend(n32(t.len() as u64)?);
            h.extend((parts as u16).to_le_bytes());
            h.extend([flags, prio]);
        } else {
            h.extend(parts.to_le_bytes());
            h.extend(n32(t.len() as u64)?);
            h.push(0);
        }
        h.extend(n);
        h.extend(t);
        return o.patch(0, &h);
    }
    let list = o.at;
    let z = if t.is_empty() { vec![0] } else { lz4_block(&t, 5) };
    o.put(&n)?;
    if ver > 13 {
        o.put(&n32(z.len() as u64)?)?;
    }
    o.put(&z)?;
    let mut h = ver.to_le_bytes().to_vec();
    if ver == 13 {
        h.extend(n32(list)?);
        h.extend(n32(z.len() as u64 + 4)?);
        h.extend((parts as u16).to_le_bytes());
        h.extend([flags, prio]);
        h.extend([0; 16]);
        o.put(&h)?;
        o.put(&n32(h.len() as u64 + 8)?)?;
        return o.put(b"LSPK");
    }
    h.extend(list.to_le_bytes());
    h.extend(n32(o.at - list)?);
    h.extend([flags, prio]);
    h.extend([0; 16]);
    if ver > 15 {
        h.extend((parts as u16).to_le_bytes());
    }
    o.patch(0, &[&b"LSPK"[..], &h].concat())
}

// -------------------------------------------- The Witcher 3, Cyberpunk 2077

fn witcher(o: &mut Out, v: Vec<File>) -> Result<()> {
    let table = v.len() as u64 * 320;
    o.zeros(32 + table)?;
    let level = o.o.level;
    let mut t = vec![];
    for f in &v {
        o.align(4096)?;
        let at = o.at;
        let (len, size, how) = match o.raw(f) {
            Some(r) => {
                o.p.start(&f.path);
                (o.copy(&r.src)?, r.size, r.code as u32)
            }
            None => {
                let (len, size, packed) = squeeze(o, f, true, |d| zlib(d, level))?;
                (len, size, packed as u32)
            }
        };
        let mut e = match o.record(f).filter(|_| f.same) {
            Some(r) => r.to_vec(),
            None => {
                let mut e = fixed(&f.path.replace('/', "\\"), 255)?;
                e.resize(320, 0);
                e
            }
        };
        for (i, x) in [size, len, at].into_iter().enumerate() {
            e[276 + i * 4..280 + i * 4].copy_from_slice(&n32(x)?);
        }
        if f.kept.is_none() {
            // The checksum of the old contents would be wrong.
            e[256..272].fill(0);
            e[312..316].fill(0);
        }
        e[316..320].copy_from_slice(&how.to_le_bytes());
        t.extend(e);
    }
    o.align(4096)?;
    let mut h = b"POTATO70".to_vec();
    h.extend(n32(o.at)?);
    h.extend([0; 4]);
    h.extend(n32(table)?);
    h.extend([3, 0, 1, 0]);
    h.extend(0x1313_1313_1313_1306u64.to_le_bytes());
    h.extend(t);
    o.patch(0, &h)
}
/// Main part of a resource and its buffers: length stored, length unpacked.
fn cr2w(d: &[u8]) -> Option<Vec<(usize, u32)>> {
    if d.len() < 160 || !d.starts_with(b"CR2W") {
        return None;
    }
    let end = le32(d, 24) as usize;
    // Ten tables of place, count and checksum; the sixth is of buffers.
    let (at, n) = (le32(d, 40 + 5 * 12) as usize, le32(d, 44 + 5 * 12) as usize);
    let t = if n == 0 { &[] } else { d.get(at..at.checked_add(n.checked_mul(24)?)?)? };
    let mut v = vec![(end, u32::try_from(end).ok()?)];
    let mut p = end;
    for b in t.chunks(24) {
        let len = le32(b, 12) as usize;
        if le32(b, 8) as usize != p {
            return None;
        }
        p = p.checked_add(len)?;
        v.push((len, le32(b, 16)));
    }
    (p == d.len() && end >= 160).then_some(v)
}
fn rdar(o: &mut Out, v: Vec<File>) -> Result<()> {
    let clean = |p: &str| p.to_lowercase().replace('/', "\\");
    let mut l: Vec<(u64, &File, bool)> = v
        .iter()
        .map(|f| match o.record(f).filter(|_| f.same) {
            Some(r) => (le64(r, 0), f, games2::fnv(&clean(&f.path)) == le64(r, 0)),
            None => match games2::unhash(&f.path) {
                Some(h) => (h, f, false),
                None => (games2::fnv(&clean(&f.path)), f, true),
            },
        })
        .collect();
    l.sort_by_key(|x| x.0);
    if l.windows(2).any(|w| w[0].0 == w[1].0) {
        return msg("two files have the same name");
    }
    // Names of all files that have one, as mods are expected to bring them.
    let mut names = vec![];
    let mut count = 0u32;
    for x in l.iter().filter(|x| x.2) {
        names.extend(clean(&x.1.path).bytes());
        names.push(0);
        count += 1;
    }
    o.zeros(0xac)?;
    if count > 0 {
        let n = u32::from_le_bytes(n32(names.len() as u64)?);
        o.put(b"SRXL")?;
        o.put(&words(&[1, n, n, count]))?;
        o.put(&names)?;
    }
    let own = o.at - 0xac;
    let (mut t, mut segs, mut n) = (vec![], vec![], 0u32);
    for (h, f, _) in &l {
        let low = f.path.to_lowercase();
        if [".bk2", ".bnk", ".opusinfo", ".wem", ".bin", "soundbanks.json"].iter().any(|x| low.ends_with(x)) {
            o.align(4096)?;
        }
        let first = n;
        let (mut time, mut sha) = (f.e.mtime.unwrap_or_else(now), [0u8; 20]);
        let mut inline = 0;
        if let Some(r) = o.raw(f) {
            o.p.start(&f.path);
            for s in r.x[56..].chunks(16) {
                segs.extend(o.at.to_le_bytes());
                segs.extend(&s[8..]);
                o.copy(&section(&r.src, le64(s, 0), le32(s, 8) as u64))?;
                n += 1;
            }
            (time, inline) = (le64(&r.x, 8), le32(&r.x, 16));
            sha.copy_from_slice(&r.x[36..56]);
        } else {
            // Without Oodle's packer the contents are stored; the game takes both.
            let mut hash = Sha1::new();
            let mut start = vec![];
            open_src(&f.src, o.old)?.take(4).read_to_end(&mut start)?;
            let whole = if start == b"CR2W" { Some(o.load(f)?) } else { None };
            match whole.as_deref().and_then(cr2w) {
                Some(p) => {
                    let mut d = &whole.as_deref().unwrap_or_default()[..];
                    hash.update(d);
                    inline = (p.len() as u32 - 1).saturating_sub(1);
                    for (len, full) in p {
                        let (a, b) = d.split_at(len);
                        d = b;
                        segs.extend(o.at.to_le_bytes());
                        segs.extend(words(&[len as u32, full]));
                        o.put(a)?;
                        n += 1;
                    }
                }
                None => {
                    let at = o.at;
                    let len = match whole {
                        Some(d) => {
                            hash.update(&d);
                            o.put(&d)?;
                            d.len() as u64
                        }
                        None => o.store(f, &mut |b| hash.update(b))?,
                    };
                    segs.extend(at.to_le_bytes());
                    segs.extend(n32(len)?);
                    segs.extend(n32(len)?);
                    n += 1;
                }
            }
            sha = hash.finalize().into();
        }
        t.extend(h.to_le_bytes());
        t.extend(time.to_le_bytes());
        t.extend(words(&[inline, first, n, 0, 0]));
        t.extend(sha);
    }
    o.align(4096)?;
    let at = o.at;
    let mut i = words(&[l.len() as u32, n, 0]);
    i.extend(t);
    i.extend(segs);
    let mut c = crate::hash::Crc64::default();
    c.update(&i);
    o.put(&8u32.to_le_bytes())?;
    o.put(&n32(i.len() as u64 + 8)?)?;
    o.put(&c.finish().to_le_bytes())?;
    o.put(&i)?;
    let len = o.at - at;
    o.align(4096)?;
    let mut h = b"RDAR".to_vec();
    h.extend(12u32.to_le_bytes());
    h.extend(at.to_le_bytes());
    h.extend(n32(len)?);
    h.extend([0; 12]);
    h.extend(o.at.to_le_bytes());
    h.extend(own.to_le_bytes());
    o.patch(0, &h)
}

// --------------------------------------------------------------- RE Engine

fn kpka(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = o.head();
    let (major, minor) = if head.len() >= 6 { (head[4], head[5]) } else { (4, 0) };
    let old = major == 2 && minor == 0;
    let each = if old { 24 } else { 48 };
    let mut l: Vec<(u64, &File)> = v
        .iter()
        .map(|f| match o.record(f).filter(|_| f.same) {
            Some(r) => (le64(r, if old { 16 } else { 0 }), f),
            None => (games2::unhash(&f.path).unwrap_or_else(|| games2::re_hash(&f.path)), f),
        })
        .collect();
    l.sort_by_key(|x| (x.0 as u32, x.0));
    if l.windows(2).any(|w| w[0].0 == w[1].0) {
        return msg("two files have the same name");
    }
    o.zeros(16 + v.len() as u64 * each)?;
    let level = o.o.level;
    let mut t = vec![];
    for (h, f) in &l {
        o.align(16)?;
        let at = o.at;
        if old {
            let n = o.store(f, &mut |_| {})?;
            t.extend(at.to_le_bytes());
            t.extend(n.to_le_bytes());
            t.extend(h.to_le_bytes());
            continue;
        }
        let (len, size, attr, sum) = match o.raw(f) {
            Some(r) => {
                o.p.start(&f.path);
                (o.copy(&r.src)?, le64(&r.x, 24), le64(&r.x, 32), le64(&r.x, 40))
            }
            None => {
                let (len, size, packed) = squeeze(o, f, true, |d| zst(d, level))?;
                (len, size, if packed { 2 } else { 0 }, 0)
            }
        };
        t.extend(h.to_le_bytes());
        for x in [at, len, size, attr, sum] {
            t.extend(x.to_le_bytes());
        }
    }
    // Neither scrambled nor cut into blocks, which the engine takes as well.
    let mut b = b"KPKA".to_vec();
    b.extend([major, minor, 0, 0]);
    b.extend(n32(v.len() as u64)?);
    b.extend(if head.len() >= 16 { &head[12..16] } else { &[0; 4] });
    b.extend(t);
    o.patch(0, &b)
}

// ---------------------------------------------------------------- Blizzard

fn mpq(o: &mut Out, v: Vec<File>) -> Result<()> {
    // The reader leaves: version, sector shift, size of the table of names,
    // and what stands before the archive.
    let head = o.head();
    let known = head.len() >= 8;
    let ver = o.version(known.then(|| le16(head, 0) as u32 + 1).map(|v| v.min(2)), 1, &[1, 2])? - 1;
    let shift = if known { le16(head, 2) as u32 } else { 3 };
    if shift > 16 {
        return data("MPQ block size");
    }
    let sector = 512usize << shift;
    let front = head.get(8..).unwrap_or(b"");
    o.put(front)?;
    let base_ = o.at;
    let own = |p: &str| ["(listfile)", "(attributes)", "(signature)"].iter().any(|x| p.eq_ignore_ascii_case(x));
    let size = if ver == 0 { 32 } else { 44 };
    o.zeros(size)?;
    struct Block {
        at: u64,
        len: u64,
        size: u64,
        flags: u32,
        crc: u32,
        time: u64,
        ids: (u32, u32, u32),
        slot: u32,
    }
    let mut b: Vec<Block> = vec![];
    let mut lost = false;
    let mut list = String::new();
    for f in v.iter().filter(|f| !own(&f.path)) {
        let at = o.at - base_;
        let rec = o.record(f);
        let name = f.path.replace('/', "\\");
        let nameless = |r: &[u8]| r[20] == 0;
        let ids = match rec.filter(|r| f.same || nameless(r)) {
            Some(r) => (le32(r, 4), le32(r, 8), le32(r, 12)),
            None => (mq::hash(&name, 1), mq::hash(&name, 2), 0),
        };
        let unnamed = f.same && rec.is_some_and(nameless);
        lost |= unnamed;
        if !unnamed {
            // The reader adds the language to the name.
            let n = if f.same && ids.2 & 0xffff != 0 { name.rsplit_once('.').map_or(&*name, |x| x.0) } else { &name };
            if !list.lines().any(|l| l == n) || list.len() > 1 << 16 {
                list += n;
                list += "\r\n";
            }
        }
        let slot = rec.filter(|_| unnamed).map_or(0, |r| le32(r, 0));
        let mut crc = crc32fast::Hasher::new();
        let (len, full, flags) = match o.raw(f) {
            Some(r) => {
                if r.code == u64::MAX {
                    return msg(format!("{}: this file cannot be moved without knowing its name; put a list of names into names/mpq.txt", f.path));
                }
                o.p.start(&f.path);
                (o.copy(&r.src)?, r.size, r.code as u32)
            }
            None => {
                let d = o.load(f)?;
                crc.update(&d);
                let (l, fl) = sectors(o, &d, sector)?;
                (l, d.len() as u64, fl)
            }
        };
        let crc = if f.kept.is_some() { f.e.crc.unwrap_or(0) } else { crc.finalize() };
        b.push(Block { at, len, size: full, flags, crc, time: f.e.mtime.unwrap_or(0), ids, slot });
    }
    let id = |n: &str| (mq::hash(n, 1), mq::hash(n, 2), 0u32);
    if !lost || !list.is_empty() {
        let at = o.at - base_;
        let (len, flags) = sectors(o, list.as_bytes(), sector)?;
        b.push(Block { at, len, size: list.len() as u64, flags, crc: 0, time: 0, ids: id("(listfile)"), slot: 0 });
    }
    // Checksums and dates, for this block as well.
    let mut a = words(&[100, 3]);
    for x in b.iter().map(|b| b.crc).chain([0]) {
        a.extend(x.to_le_bytes());
    }
    for x in b.iter().map(|b| b.time).chain([0]) {
        a.extend(x.to_le_bytes());
    }
    let at = o.at - base_;
    let (len, flags) = sectors(o, &a, sector)?;
    b.push(Block { at, len, size: a.len() as u64, flags, crc: 0, time: 0, ids: id("(attributes)"), slot: 0 });
    // The table of names. Files without one can only keep their place in it.
    let mut n = (b.len() * 4 / 3 + 1).next_power_of_two().max(16) as u32;
    if lost {
        n = le32(head, 4);
        // Blizzard's own limit is 2^20. Other sizes come from damage.
        if !n.is_power_of_two() || n > 1 << 22 || b.iter().any(|b| b.slot >= n) {
            return data("MPQ table of names");
        }
        if b.len() > n as usize {
            return msg("the archive's table of names is full");
        }
    }
    let mut h = vec![0xffu8; n as usize * 16];
    let mut used = vec![false; n as usize];
    let mut set = |i: usize, k: usize, b: &Block| {
        h[i * 16..i * 16 + 4].copy_from_slice(&b.ids.0.to_le_bytes());
        h[i * 16 + 4..i * 16 + 8].copy_from_slice(&b.ids.1.to_le_bytes());
        h[i * 16 + 8..i * 16 + 12].copy_from_slice(&b.ids.2.to_le_bytes());
        h[i * 16 + 12..i * 16 + 16].copy_from_slice(&(k as u32).to_le_bytes());
    };
    let names: Vec<&File> = v.iter().filter(|f| !own(&f.path)).collect();
    let unnamed = |k: usize| names.get(k).is_some_and(|f| f.same && o.record(f).is_some_and(|r| r[20] == 0));
    for (k, x) in b.iter().enumerate().filter(|x| unnamed(x.0)) {
        set(x.slot as usize, k, x);
        used[x.slot as usize] = true;
    }
    for (k, x) in b.iter().enumerate() {
        if unnamed(k) {
            continue;
        }
        let start = match names.get(k) {
            // The place goes by the name without the language.
            Some(f) if f.same && x.ids.2 & 0xffff != 0 => cut_lang(&f.path),
            Some(f) => f.path.clone(),
            None if k + 1 == b.len() => "(attributes)".into(),
            None => "(listfile)".into(),
        };
        let mut i = mq::hash(&start.replace('/', "\\"), 0) & (n - 1);
        while used[i as usize] {
            i = (i + 1) & (n - 1);
        }
        used[i as usize] = true;
        set(i as usize, k, x);
    }
    if lost {
        // "Was used": a search goes on past these.
        for i in (0..n as usize).filter(|i| !used[*i]) {
            h[i * 16 + 12] = 0xfe;
        }
    }
    let mut t = vec![];
    for x in &b {
        t.extend(n32(x.at)?);
        t.extend(n32(x.len)?);
        t.extend(n32(x.size)?);
        t.extend(x.flags.to_le_bytes());
    }
    mq::encrypt(&mut h, mq::hash("(hash table)", 3));
    mq::encrypt(&mut t, mq::hash("(block table)", 3));
    let ha = o.at - base_;
    o.put(&h)?;
    let ba = o.at - base_;
    o.put(&t)?;
    let mut x = b"MPQ\x1a".to_vec();
    x.extend(n32(size)?);
    x.extend(n32(o.at - base_)?);
    x.extend((ver as u16).to_le_bytes());
    x.extend((shift as u16).to_le_bytes());
    x.extend(n32(ha)?);
    x.extend(n32(ba)?);
    x.extend(words(&[n, b.len() as u32]));
    o.patch(base_, &x)
}
fn cut_lang(p: &str) -> String {
    p.rsplit_once('.').map_or(p, |x| x.0).into()
}
const EXISTS: u32 = 0x8000_0000;
/// Packs a file piece by piece: bytes written, flags.
fn sectors(o: &mut Out, d: &[u8], sector: usize) -> Result<(u64, u32)> {
    if d.is_empty() {
        return Ok((0, EXISTS));
    }
    let level = o.o.level;
    if level == 0 {
        o.put(d)?;
        return Ok((d.len() as u64, EXISTS));
    }
    let v: Vec<&[u8]> = d.chunks(sector).collect();
    let z = each(&v, if d.len() > 1 << 18 { o.o.threads } else { 1 }, |c| {
        let mut z = vec![2];
        z.extend(zlib(c, level)?);
        Ok((z.len() < c.len()).then_some(z))
    })?;
    if z.iter().all(|z| z.is_none()) {
        o.put(d)?;
        return Ok((d.len() as u64, EXISTS));
    }
    let mut at = (v.len() as u64 + 1) * 4;
    let mut t = n32(at)?.to_vec();
    for (c, z) in v.iter().zip(&z) {
        at += z.as_ref().map_or(c.len(), |z| z.len()) as u64;
        t.extend(n32(at)?);
    }
    o.put(&t)?;
    for (c, z) in v.iter().zip(&z) {
        o.put(z.as_deref().unwrap_or(c))?;
    }
    Ok((at, EXISTS | 0x200))
}
