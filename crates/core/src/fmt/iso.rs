//! ISO 9660 with Joliet, Rock Ridge and El Torito; and UDF.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashSet;

fn dtime(b: &[u8]) -> Option<FileTime> {
    if b.len() < 7 || b[1] == 0 {
        return None;
    }
    let s = unix_from_civil(1900 + b[0] as i64, b[1] as u32, b[2] as u32, b[3] as u32, b[4] as u32, b[5] as u32);
    Some(from_unix(s - (b[6] as i8 as i64) * 900, 0))
}
pub fn is_iso(h: &[u8]) -> bool {
    h.get(0x8001..0x8006) == Some(b"CD001")
}
#[derive(Default)]
struct Rock {
    name: Option<String>,
    link: Option<String>,
    mode: Option<u32>,
    mtime: Option<FileTime>,
    child: Option<u32>,
    relocated: bool,
}
fn rock(src: &Source, mut su: Vec<u8>, skip: usize, out: &mut Rock) {
    let mut p = skip;
    let mut hops = 0;
    let mut name = String::new();
    let mut link = String::new();
    let mut open = false; // component continues in the next record
    loop {
        let mut ce = None;
        while p + 4 <= su.len() {
            let n = su[p + 2] as usize;
            if n < 4 || p + n > su.len() {
                break;
            }
            let d = &su[p + 4..p + n];
            match &su[p..p + 2] {
                b"NM" if d.len() > 1 && d[0] & 6 == 0 => name += &text(&d[1..]),
                b"PX" if d.len() >= 4 => out.mode = Some(le32(d, 0)),
                b"SL" if !d.is_empty() => {
                    let mut q = 1;
                    while q + 2 <= d.len() {
                        let (f, l) = (d[q], d[q + 1] as usize);
                        if !open && !link.is_empty() && !link.ends_with('/') {
                            link.push('/');
                        }
                        match f & 0xe {
                            2 => link += ".",
                            4 => link += "..",
                            8 => link = "/".into(),
                            _ => link += &text(d.get(q + 2..q + 2 + l).unwrap_or(b"")),
                        }
                        open = f & 1 != 0;
                        q += 2 + l;
                    }
                }
                b"TF" if !d.is_empty() => {
                    let f = d[0];
                    let w = if f & 0x80 != 0 { 17 } else { 7 };
                    if f & 2 != 0 && w == 7 {
                        let o = 1 + (f & 1) as usize * w;
                        out.mtime = d.get(o..o + 7).and_then(dtime);
                    }
                }
                b"CL" if d.len() >= 4 => out.child = Some(le32(d, 0)),
                b"RE" => out.relocated = true,
                b"CE" if d.len() >= 24 => ce = Some((le32(d, 0), le32(d, 8), le32(d, 16))),
                b"ST" => break,
                _ => {}
            }
            p += n;
        }
        hops += 1;
        match ce {
            Some((b, o, l)) if hops < 32 && l < 1 << 16 => {
                let Ok(v) = src.get(b as u64 * 2048 + o as u64, l as usize) else { break };
                su = v;
                p = 0;
            }
            _ => break,
        }
    }
    if !name.is_empty() {
        out.name = Some(name);
    }
    if !link.is_empty() {
        out.link = Some(link);
    }
}

pub fn open_iso(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new("Iso");
    let (mut pvd, mut joliet, mut boot) = (None, None, None);
    for i in 16..128u64 {
        let Ok(b) = src.get(i * 2048, 2048) else { break };
        if &b[1..6] != b"CD001" {
            break;
        }
        match b[0] {
            0 if b[7..30] == *b"EL TORITO SPECIFICATION" => boot = Some(le32(&b, 0x47) as u64),
            1 if pvd.is_none() => pvd = Some(b),
            2 if b[88..90] == *b"%/" && matches!(b[90], b'@' | b'C' | b'E') => joliet = Some(b),
            255 => break,
            _ => {}
        }
    }
    let pvd = pvd.ok_or(Error::NotArchive)?;
    // Rock Ridge announces itself in the first record of the root.
    let root = le32(&pvd, 158) as u64 * 2048;
    let r = src.upto(root, 256)?;
    let mut skip = 0;
    let mut rr = false;
    if r.len() > 40 {
        let n = (r[0] as usize).min(r.len());
        let su = r.get(34..n).unwrap_or(b"");
        if su.get(..2) == Some(b"SP") && su.get(4..6) == Some(&[0xbe, 0xef]) {
            rr = true;
            skip = su[6] as usize;
        }
    }
    let use_j = joliet.is_some() && !rr;
    let vd = if use_j { joliet.as_ref().unwrap() } else { &pvd };
    let label = if use_j { utf16be(&vd[40..72]) } else { text(&vd[40..72]) };
    a.props.push(("Volume".into(), label.trim().to_string()));
    a.props.push(("Extensions".into(), if use_j { "Joliet" } else if rr { "Rock Ridge" } else { "-" }.into()));
    let mut seen = HashSet::new();
    let mut stack = vec![(le32(vd, 158) as u64, le32(vd, 166) as u64, String::new())];
    while let Some((lba, len, pre)) = stack.pop() {
        if !seen.insert(lba) || len > 1 << 28 {
            continue;
        }
        let b = src.upto(lba * 2048, len as usize)?;
        let mut p = 0;
        let mut idx = 0;
        let mut subs = Vec::new();
        let mut parts: Vec<(u64, u64)> = vec![]; // multi-extent files
        while p < b.len() {
            let n = b[p] as usize;
            if n == 0 {
                p = (p / 2048 + 1) * 2048;
                continue;
            }
            if n < 34 || p + n > b.len() {
                break;
            }
            let d = &b[p..p + n];
            p += n;
            idx += 1;
            if idx <= 2 && d[32] == 1 && d[33] <= 1 {
                continue;
            }
            let nl = d[32] as usize;
            let Some(nb) = d.get(33..33 + nl) else { break };
            let mut name = if use_j { utf16be(nb) } else { text(nb) };
            if let Some(i) = name.rfind(';') {
                name.truncate(i);
            }
            if !use_j {
                name = name.trim_end_matches('.').into();
            }
            let mut r = Rock::default();
            if rr {
                rock(&src, d.get(33 + nl + (nl + 1) % 2..).unwrap_or(b"").to_vec(), skip, &mut r);
            }
            if r.relocated {
                continue;
            }
            if let Some(n) = r.name.take() {
                name = n;
            }
            let (mut lba, size, fl) = ((le32(d, 2) + d[1] as u32) as u64, le32(d, 10) as u64, d[25]);
            parts.push((lba * 2048, size));
            if fl & 0x80 != 0 {
                continue;
            }
            let ext = std::mem::take(&mut parts);
            let total = ext.iter().map(|x| x.1).sum();
            let mut e = Entry::file(format!("{pre}{}", name.replace('/', "_")), total);
            e.mtime = r.mtime.or_else(|| dtime(&d[18..25]));
            e.mode = r.mode;
            e.is_dir = fl & 2 != 0;
            e.attrib = Some(if fl & 1 != 0 { 2 } else { 0 });
            e.symlink = r.link;
            let mut dlen = size;
            if let Some(c) = r.child {
                // Relocated deep directory; its own first record has the size.
                e.is_dir = true;
                e.symlink = None;
                lba = c as u64;
                dlen = le32(&src.upto(lba * 2048, 34)?, 10) as u64;
            }
            if e.is_dir {
                e.size = Some(0);
                subs.push((lba, dlen, format!("{}/", e.path)));
                a.add(e, None);
            } else {
                let mut o = 0;
                let x = ext
                    .iter()
                    .map(|&(p, l)| {
                        o += l;
                        (o - l, l, Some(p))
                    })
                    .collect();
                a.add(e, Some(Extents::new(&src, x, total)));
            }
        }
        subs.reverse();
        stack.extend(subs);
    }
    if let Some(b) = boot {
        if let Ok(c) = src.get(b * 2048, 2048) {
            if c[0] == 1 && c[30..32] == [0x55, 0xaa] {
                let mut n = 0;
                let mut o = 32;
                let mut platform = c[1];
                while o + 32 <= c.len() {
                    let e = &c[o..o + 32];
                    o += 32;
                    if matches!(e[0], 0x90 | 0x91) {
                        platform = e[1];
                        continue;
                    }
                    if e[0] != 0x88 && e[0] != 0 || le32(e, 8) == 0 {
                        break;
                    }
                    let (cnt, lba) = (le16(e, 6) as u64, le32(e, 8) as u64);
                    let mut size = match e[1] & 15 {
                        1 => 1200 << 10,
                        2 => 1440 << 10,
                        3 => 2880 << 10,
                        _ => cnt * 512,
                    };
                    // Image loaders list only the first sectors; use the FAT size.
                    if let Ok(h) = src.get(lba * 2048, 512) {
                        if h[510..] == [0x55, 0xaa] && le16(&h, 11) == 512 {
                            let t = if le16(&h, 19) != 0 { le16(&h, 19) as u64 } else { le32(&h, 32) as u64 };
                            size = size.max(t * 512);
                        }
                    }
                    size = size.min(src.len().saturating_sub(lba * 2048));
                    n += 1;
                    a.raw.insert(a.items.len(), Raw { src: section(&src, lba * 2048, size), size, code: 0, x: vec![platform, e[1], e[6], e[7]] });
                    a.add(Entry::file(format!("[BOOT]/{n}-Boot.img"), size), Some(section(&src, lba * 2048, size)));
                }
            }
        }
    }
    a.done()
}

// ------------------------------------------------------------------- udf

pub fn is_udf(h: &[u8]) -> bool {
    (16..20).any(|i| h.get(i * 2048 + 1..i * 2048 + 6).map_or(false, |x| x == b"NSR02" || x == b"NSR03")) || h.get(0x8001..0x8006) == Some(b"BEA01")
}
struct Udf {
    src: Source,
    bs: u64,
    /// Partition reference -> (physical start, optional virtual/metadata map)
    parts: Vec<(u64, Option<Source>)>,
}
fn dstr(b: &[u8]) -> String {
    match b.first() {
        Some(8) => b[1..].iter().map(|c| *c as char).collect(),
        Some(16) => utf16be(&b[1..]),
        _ => String::new(),
    }
}
fn ustamp(b: &[u8]) -> Option<FileTime> {
    let tz = le16(b, 0);
    let y = le16(b, 2) as i16 as i64;
    if y == 0 {
        return None;
    }
    let off = ((tz & 0xfff) as i64) << 52 >> 52;
    let off = if tz >> 12 == 1 && off != -2047 { off * 60 } else { 0 };
    Some(from_unix(unix_from_civil(y, b[4] as u32, b[5] as u32, b[6] as u32, b[7] as u32, b[8] as u32) - off, b[9] as u32 * 10_000_000 + b[10] as u32 * 100_000 + b[11] as u32 * 1000))
}
struct Fe {
    kind: u8,
    size: u64,
    data: Source,
    mtime: Option<FileTime>,
}
impl Udf {
    fn at(&self, part: usize, block: u64) -> Result<(Source, u64)> {
        let p = self.parts.get(part).ok_or(Error::Data("UDF partition".into()))?;
        Ok(match &p.1 {
            Some(m) => (m.clone(), block * self.bs),
            None => (self.src.clone(), (p.0 + block) * self.bs),
        })
    }
    fn fe(&self, part: usize, block: u64) -> Result<Fe> {
        let (s, o) = self.at(part, block)?;
        let b = s.get(o, self.bs as usize)?;
        let tag = le16(&b, 0);
        let (ea, ad, base, mt) = match tag {
            261 => (le32(&b, 168), le32(&b, 172), 176, 84),
            266 => (le32(&b, 208), le32(&b, 212), 216, 92),
            _ => return data("UDF file entry"),
        };
        let size = le64(&b, 56);
        let fl = le16(&b, 34);
        let st = base + ea as usize;
        let ads = b.get(st..st.saturating_add(ad as usize)).ok_or(Error::Data("UDF file entry".into()))?.to_vec();
        let data: Source = if fl & 7 == 3 {
            std::sync::Arc::new(ads)
        } else {
            let mut x = Vec::new();
            let mut lo = 0u64;
            let mut ads = ads;
            let mut hops = 0;
            'l: loop {
                let w = if fl & 7 == 0 { 8 } else { 16 };
                for a in ads.clone().chunks_exact(w) {
                    let l = le32(a, 0);
                    let n = (l & 0x3fffffff) as u64;
                    if n == 0 {
                        break 'l;
                    }
                    let (pb, pr) = (le32(a, 4) as u64, if w == 8 { part } else { le16(a, 8) as usize });
                    match l >> 30 {
                        0 => {
                            // Metadata partitions are remapped piecewise.
                            let (s, o) = self.at(pr, pb)?;
                            if std::sync::Arc::ptr_eq(&s, &self.src) {
                                x.push((lo, n, Some(o)));
                            } else {
                                return Ok(Fe { kind: b[27], size, data: section(&s, o, size), mtime: ustamp(&b[mt..]) });
                            }
                            lo += n;
                        }
                        3 => {
                            hops += 1;
                            let (s, o) = self.at(pr, pb)?;
                            let c = s.get(o, self.bs as usize)?;
                            if le16(&c, 0) != 258 || hops > 1000 {
                                return data("UDF extent");
                            }
                            ads = c.get(24..24 + le32(&c, 20) as usize).ok_or(Error::Data("UDF extent".into()))?.to_vec();
                            continue 'l;
                        }
                        _ => {
                            x.push((lo, n, None));
                            lo += n;
                        }
                    }
                }
                break;
            }
            Extents::new(&self.src, x, size)
        };
        Ok(Fe { kind: b[27], size, data, mtime: ustamp(&b[mt..]) })
    }
}
pub fn open_udf(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut found = None;
    for bs in [2048u64, 512, 4096] {
        for at in [256, 512, (src.len() / bs).saturating_sub(1), (src.len() / bs).saturating_sub(257)] {
            if let Ok(b) = src.get(at * bs, 512) {
                if le16(&b, 0) == 2 && le32(&b, 12) as u64 == at {
                    found = Some((bs, le32(&b, 20) as u64, le32(&b, 16) as u64));
                }
            }
        }
        if found.is_some() {
            break;
        }
    }
    let (bs, vat, vlen) = found.ok_or(Error::NotArchive)?;
    let mut u = Udf { src: src.clone(), bs, parts: vec![] };
    let mut pd: Vec<(u16, u64)> = vec![];
    let mut lvd = None;
    for i in 0..(vlen / bs).min(256) {
        let b = src.get((vat + i) * bs, bs as usize)?;
        match le16(&b, 0) {
            5 => pd.push((le16(&b, 22), le32(&b, 188) as u64)),
            6 => lvd = Some(b),
            8 => break,
            _ => {}
        }
    }
    let lvd = lvd.ok_or(Error::Data("UDF volume".into()))?;
    let n = le32(&lvd, 268);
    let mut p = 440;
    for _ in 0..n.min(64) {
        let (t, l) = (lvd.get(p).copied().unwrap_or(0), lvd.get(p + 1).copied().unwrap_or(0) as usize);
        let m = lvd.get(p..p + l.max(6)).ok_or(Error::Data("UDF volume".into()))?;
        p += l.max(1);
        let f = |n: u16| pd.iter().find(|x| x.0 == n).map(|x| x.1).ok_or(Error::Data("UDF partition".into()));
        if t == 1 {
            u.parts.push((f(le16(m, 4))?, None));
        } else if m.get(5..28).map_or(false, |x| x.starts_with(b"*UDF Metadata Partition")) {
            let st = f(le16(m, 38))?;
            let k = u.parts.len();
            u.parts.push((st, None));
            // The metadata file maps this partition's blocks.
            let fe = u.fe(k, le32(m, 40) as u64)?;
            u.parts[k].1 = Some(fe.data);
        } else {
            return unsup("UDF partition map");
        }
    }
    let mut a = Ranges::new("Udf");
    a.props.push(("Volume".into(), dstr(&lvd[84..84 + 127])));
    // Root: logical volume contents use -> file set -> root directory.
    let (s, o) = u.at(le16(&lvd, 256) as usize, le32(&lvd, 252) as u64)?;
    let fsd = s.get(o, 512)?;
    if le16(&fsd, 0) != 256 {
        return data("UDF file set");
    }
    let mut seen = HashSet::new();
    let mut st = vec![(le16(&fsd, 408) as usize, le32(&fsd, 404) as u64, String::new())];
    while let Some((part, blk, pre)) = st.pop() {
        if !seen.insert((part, blk)) {
            continue;
        }
        let d = u.fe(part, blk)?;
        let b = d.data.get(0, d.size.min(1 << 28) as usize)?;
        let mut p = 0;
        let mut subs = vec![];
        while p + 38 <= b.len() {
            if le16(&b, p) != 257 {
                break;
            }
            let (fc, nl, iu) = (b[p + 18], b[p + 19] as usize, le16(&b, p + 36) as usize);
            let (pb, pr) = (le32(&b, p + 24) as u64, le16(&b, p + 28) as usize);
            let name = dstr(b.get(p + 38 + iu..p + 38 + iu + nl).unwrap_or(b""));
            p += (38 + iu + nl).next_multiple_of(4);
            if fc & 0xc != 0 || name.is_empty() {
                continue;
            }
            let f = u.fe(pr, pb)?;
            let mut e = Entry::file(format!("{pre}{}", name.replace('/', "_")), f.size);
            e.mtime = f.mtime;
            if fc & 2 != 0 || f.kind == 4 {
                e.is_dir = true;
                e.size = Some(0);
                subs.push((pr, pb, format!("{}/", e.path)));
                a.add(e, None);
            } else {
                a.add(e, Some(f.data));
            }
        }
        subs.reverse();
        st.extend(subs);
    }
    a.done()
}
