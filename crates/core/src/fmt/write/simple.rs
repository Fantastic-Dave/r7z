//! PAK, WAD, GRP, IMG, PCK, VPK and Fallout's DAT.
use super::*;
use md5::{Digest, Md5};

/// Writes all files one after the other: place and length of each.
fn all(o: &mut Out, v: &[File]) -> Result<Vec<(u64, u64)>> {
    v.iter().map(|f| Ok((o.at, o.store(f, &mut |_| {})?))).collect()
}
pub fn pak(o: &mut Out, v: Vec<File>) -> Result<()> {
    let names = v.iter().map(|f| fixed(&f.path, 55)).collect::<Result<Vec<_>>>()?;
    o.zeros(12)?;
    let at = all(o, &v)?;
    let dir = o.at;
    for (n, a) in names.iter().zip(at) {
        o.put(n)?;
        o.put(&[0])?;
        o.put(&n32(a.0)?)?;
        o.put(&n32(a.1)?)?;
    }
    o.patch(0, &[&b"PACK"[..], &n32(dir)?, &n32(v.len() as u64 * 64)?].concat())
}
pub fn wad(o: &mut Out, v: Vec<File>) -> Result<()> {
    let kind = o.o.get("ver").map(|v| v.to_uppercase().into_bytes()).unwrap_or(if o.head().is_empty() { b"PWAD".to_vec() } else { o.head().to_vec() });
    if !crate::fmt::games::is_wad(&[&kind[..], &[0; 9]].concat()) || kind.len() != 4 {
        return msg("a WAD is IWAD, PWAD, WAD2 or WAD3");
    }
    let quake = kind[0] == b'W';
    let mut recs = vec![];
    for f in &v {
        let old = o.record(f).filter(|r| (r.len() == 32) == quake);
        let mut r = vec![0; 8];
        if let Some(x) = old.filter(|_| f.same) {
            r.extend(&x[8..]);
        } else {
            let n = base(&f.path);
            let n = n.split_once('.').map_or(n, |x| x.0);
            if quake {
                r.extend(match old {
                    Some(x) => x[8..16].to_vec(),
                    // A texture of Half-Life, a picture of Quake.
                    None => vec![0, 0, 0, 0, if kind[3] == b'3' { 67 } else { 68 }, 0, 0, 0],
                });
                r.extend(fixed(n, 16)?);
            } else {
                r.extend(fixed(&n.to_uppercase(), 8)?);
            }
        }
        recs.push(r);
    }
    o.zeros(12)?;
    let at = all(o, &v)?;
    let dir = o.at;
    for (r, a) in recs.iter_mut().zip(at) {
        r[..4].copy_from_slice(&n32(a.0)?);
        r[4..8].copy_from_slice(&n32(a.1)?);
        if quake {
            // Unpacked is as long as packed: nothing is.
            r[8..12].copy_from_slice(&n32(a.1)?);
            r[13] = 0;
        }
        o.put(r)?;
    }
    o.patch(0, &[&kind[..], &n32(v.len() as u64)?, &n32(dir)?].concat())
}
pub fn grp(o: &mut Out, v: Vec<File>) -> Result<()> {
    o.put(b"KenSilverman")?;
    o.put(&n32(v.len() as u64)?)?;
    let t = o.at;
    o.zeros(v.len() as u64 * 16)?;
    let at = all(o, &v)?;
    let mut b = vec![];
    for (f, a) in v.iter().zip(at) {
        b.extend(fixed(&base(&f.path).to_uppercase(), 12)?);
        b.extend(n32(a.1)?);
    }
    o.patch(t, &b)
}
pub fn img(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = 8 + v.len() as u64 * 32;
    o.zeros(head)?;
    // The game adds files of its own while it runs only if there is room.
    let mut b = b"VER2".to_vec();
    b.extend(n32(v.len() as u64)?);
    for f in &v {
        o.align(2048)?;
        let at = o.at / 2048;
        let n = o.store(f, &mut |_| {})?.div_ceil(2048);
        b.extend(n32(at)?);
        b.extend(u16::try_from(n).map_err(|_| Error::Msg(format!("{}: 128 MB is the most an IMG file can hold in one piece", f.path)))?.to_le_bytes());
        b.extend([0; 2]);
        b.extend(fixed(base(&f.path), 24)?);
    }
    o.align(2048)?;
    o.patch(0, &b)
}
pub fn pck(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = o.head();
    let ver = o.version((head.len() >= 88).then(|| le32(head, 4)), 2, &[1, 2, 3])?;
    let mut h = b"GDPC".to_vec();
    h.extend(ver.to_le_bytes());
    // Godot's own version, which has to match the format's.
    h.extend(if head.len() >= 88 && le32(head, 4) == ver { head[8..20].to_vec() } else { words(&[[3, 5, 0], [4, 2, 0], [4, 5, 0]][ver as usize - 1]) });
    let mut names = vec![];
    for f in &v {
        let b = if f.same { o.record(f) } else { None };
        names.push(match b {
            Some(r) => r[..r.len() - if le32(head, 4) > 1 { 36 } else { 32 }].to_vec(),
            None => {
                let mut n = if ver == 3 { f.path.clone() } else { format!("res://{}", f.path) }.into_bytes();
                n.resize(n.len().next_multiple_of(4), 0);
                n
            }
        });
    }
    let each = if ver > 1 { 36 } else { 32 };
    let dir_len = 4 + names.iter().map(|n| 4 + n.len() as u64 + each).sum::<u64>();
    let dir = [20 + 64, 32 + 64, 40 + 64][ver as usize - 1];
    o.zeros(if ver == 3 { dir } else { dir + dir_len })?;
    o.align(32)?;
    let start = o.at;
    let mut d = n32(v.len() as u64)?.to_vec();
    for (f, n) in v.iter().zip(&names) {
        o.align(32)?;
        let at = o.at;
        let mut m = Md5::new();
        let len = o.store(f, &mut |b| m.update(b))?;
        d.extend(n32(n.len() as u64)?);
        d.extend(n);
        d.extend((if ver > 1 { at - start } else { at }).to_le_bytes());
        d.extend(len.to_le_bytes());
        d.extend(m.finalize());
        if ver > 1 {
            d.extend([0; 4]);
        }
    }
    if ver > 1 {
        h.extend([0; 4]);
        h.extend(start.to_le_bytes());
    }
    if ver == 3 {
        o.align(32)?;
        h.extend(o.at.to_le_bytes());
        o.put(&d)?;
    } else {
        h.resize(dir as usize, 0);
        h.extend(d);
    }
    o.patch(0, &h)
}
pub fn vpk(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = o.head();
    let ver = o.version((head.len() >= 8).then(|| le32(head, 4)), 1, &[1, 2])?;
    // By type, then folder, then name.
    let mut tree: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Vec<(String, usize)>>> = Default::default();
    for (i, f) in v.iter().enumerate() {
        let (dir, name) = cut(&f.path);
        let (name, ext) = name.rsplit_once('.').filter(|x| !x.0.is_empty()).unwrap_or((name, " "));
        let dir = if dir.is_empty() { " " } else { dir };
        tree.entry(ext.to_lowercase()).or_default().entry(dir.to_lowercase()).or_default().push((name.to_lowercase(), i));
    }
    let mut t = vec![];
    let mut slot = vec![0; v.len()];
    for (ext, dirs) in &tree {
        t.extend([ext.as_bytes(), &[0]].concat());
        for (dir, files) in dirs {
            t.extend([dir.as_bytes(), &[0]].concat());
            for (name, i) in files {
                t.extend([name.as_bytes(), &[0]].concat());
                slot[*i] = t.len();
                // Files in the numbered parts stay where they are.
                match o.raw(&v[*i]) {
                    Some(r) => t.extend(&r.x),
                    None => t.extend([&[0; 6][..], &[0xff, 0x7f], &[0; 8], &[0xff, 0xff]].concat()),
                }
            }
            t.push(0);
        }
        t.push(0);
    }
    t.push(0);
    let start = if ver == 1 { 12 } else { 28 } + t.len() as u64;
    o.zeros(start)?;
    for (f, s) in v.iter().zip(slot) {
        let at = n32(o.at - start)?;
        match o.raw(f) {
            Some(r) if r.code != 0x7fff => {}
            Some(r) => {
                o.p.start(&f.path);
                o.copy(&r.src)?;
                t[s + 8..s + 12].copy_from_slice(&at);
            }
            None => {
                let mut c = crc32fast::Hasher::new();
                let n = o.store(f, &mut |b| c.update(b))?;
                t[s..s + 4].copy_from_slice(&c.finalize().to_le_bytes());
                t[s + 8..s + 12].copy_from_slice(&at);
                t[s + 12..s + 16].copy_from_slice(&n32(n)?);
            }
        }
    }
    let mut h = words(&[0x55aa_1234, ver, t.len() as u32]);
    if ver == 2 {
        h.extend(n32(o.at - start)?);
        // No checksums of the parts, those of the tables, no signature.
        h.extend(words(&[0, 48, 0]));
        o.put(&Md5::digest(&t))?;
        o.put(&Md5::digest(b""))?;
        // Over all of the file, which would have to be read again: left out.
        o.zeros(16)?;
    }
    o.patch(0, &h)?;
    o.patch(h.len() as u64, &t)
}

// ----------------------------------------------------------------- Fallout

pub fn fallout(o: &mut Out, v: Vec<File>) -> Result<()> {
    let old = match o.head() {
        b"1" => Some(1),
        b"2" => Some(2),
        _ => None,
    };
    if o.version(old, 2, &[1, 2])? == 1 {
        return fallout1(o, v, old == Some(1));
    }
    let mut t = n32(v.len() as u64)?.to_vec();
    for f in &v {
        let at = o.at;
        let (pack, size, len) = match o.raw(f).filter(|_| old == Some(2)) {
            Some(r) => {
                o.p.start(&f.path);
                (r.code as u8, r.size, o.copy(&r.src)?)
            }
            None if !o.pack() => {
                let n = o.store(f, &mut |_| {})?;
                (0, n, n)
            }
            None => {
                let d = o.load(f)?;
                let z = zlib(&d, o.o.level)?;
                let good = z.len() < d.len();
                o.put(if good { &z } else { &d })?;
                (good as u8, d.len() as u64, z.len().min(d.len()) as u64)
            }
        };
        let n = f.path.replace('/', "\\");
        t.extend(n32(n.len() as u64)?);
        t.extend(n.as_bytes());
        t.push(pack);
        for x in [size, len, at] {
            t.extend(n32(x)?);
        }
    }
    o.put(&t)?;
    let total = o.at + 8;
    o.put(&n32(t.len() as u64)?)?;
    o.put(&n32(total)?)
}
fn fallout1(o: &mut Out, v: Vec<File>, same: bool) -> Result<()> {
    let mut dirs: Vec<(String, Vec<usize>)> = vec![];
    for (i, f) in v.iter().enumerate() {
        let d = cut(&f.path).0;
        let mut d = if d.is_empty() { ".".into() } else { d.replace('/', "\\") };
        if !f.same {
            d = d.to_uppercase();
        }
        match dirs.iter_mut().find(|x| x.0.eq_ignore_ascii_case(&d)) {
            Some(x) => x.1.push(i),
            None => dirs.push((d, vec![i])),
        }
    }
    let big = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let name = |s: &str| -> Result<Vec<u8>> {
        let n = u8::try_from(s.len()).map_err(|_| Error::Msg(format!("{s}: the name is too long")))?;
        Ok([&[n], s.as_bytes()].concat())
    };
    let n = dirs.len() as u32;
    let mut t = big(&[n, n, 0, 0]);
    for d in &dirs {
        t.extend(name(&d.0)?);
    }
    let mut slot = vec![0; v.len()];
    for d in &dirs {
        let k = d.1.len() as u32;
        t.extend(big(&[k, k, 16, 0]));
        for i in &d.1 {
            let n = cut(&v[*i].path).1;
            t.extend(name(&if v[*i].same { n.to_string() } else { n.to_uppercase() })?);
            slot[*i] = t.len();
            t.extend([0; 16]);
        }
    }
    o.zeros(t.len() as u64)?;
    for (f, s) in v.iter().zip(slot) {
        let at = o.at;
        let (attr, size, len) = match o.raw(f).filter(|_| same) {
            Some(r) => {
                o.p.start(&f.path);
                (if r.code == 1 { 0x40 } else { 0x20 }, r.size, o.copy(&r.src)?)
            }
            None if !o.pack() => (0x20, o.store(f, &mut |_| {})?, 0),
            None => {
                let d = o.load(f)?;
                let z = crate::codec::mpq::fallout_pack(&d);
                let good = z.len() < d.len();
                o.put(if good { &z } else { &d })?;
                (if good { 0x40 } else { 0x20 }, d.len() as u64, if good { z.len() as u64 } else { 0 })
            }
        };
        let len = if attr == 0x20 { 0 } else { len };
        let w = |x: u64| n32(x).map(u32::from_le_bytes);
        t[s..s + 16].copy_from_slice(&big(&[attr, w(at)?, w(size)?, w(len)?]));
    }
    o.patch(0, &t)
}
