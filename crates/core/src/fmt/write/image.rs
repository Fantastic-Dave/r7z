//! Disc images: ISO 9660 with Joliet names, and packed images of discs.
use super::*;
use std::collections::BTreeMap;

pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    match kind {
        "Iso" => iso(o, v),
        _ => packed(kind, o, v),
    }
}

// ---------------------------------------------------------------- ISO 9660

#[derive(Default)]
struct Dir {
    /// Name as it is, number in the list.
    dirs: BTreeMap<String, usize>,
    files: Vec<(String, usize)>,
    time: Option<FileTime>,
    up: usize,
    /// Joliet's names and the short ones.
    names: [Vec<(Vec<u8>, Kid)>; 2],
    at: [u32; 2],
    size: [u32; 2],
}
#[derive(Clone, Copy)]
enum Kid {
    Dir(usize),
    File(usize),
}
fn both32(n: u32) -> [u8; 8] {
    let mut b = [0; 8];
    b[..4].copy_from_slice(&n.to_le_bytes());
    b[4..].copy_from_slice(&n.to_be_bytes());
    b
}
fn both16(n: u16) -> [u8; 4] {
    let (l, b) = (n.to_le_bytes(), n.to_be_bytes());
    [l[0], l[1], b[0], b[1]]
}
fn when(t: FileTime) -> [u8; 7] {
    let (s, _) = to_unix(t);
    let s = s.clamp(-2_208_988_800, 5_869_583_999);
    let (y, m, d) = civil(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    [(y - 1900) as u8, m as u8, d as u8, (r / 3600) as u8, (r / 60 % 60) as u8, (r % 60) as u8, 0]
}
fn long(t: FileTime) -> Vec<u8> {
    let w = when(t);
    let mut b = format!("{:04}{:02}{:02}{:02}{:02}{:02}00", w[0] as u32 + 1900, w[1], w[2], w[3], w[4], w[5]).into_bytes();
    b.push(0);
    b
}
/// A name that every system reads: capitals, digits, underscores.
fn short(n: &str, dir: bool, used: &mut std::collections::HashSet<String>) -> Vec<u8> {
    let f = |s: &str| -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' }).collect() };
    let (a, b) = match n.rsplit_once('.').filter(|x| !dir && !x.0.is_empty()) {
        Some((a, b)) => (f(a), f(b)),
        None => (f(n), String::new()),
    };
    let b: String = b.chars().take(8).collect();
    let room = 30 - if b.is_empty() { 0 } else { b.len() + 1 };
    for i in 0.. {
        let tail = if i == 0 { String::new() } else { format!("_{i}") };
        let a: String = a.chars().take(room - tail.len()).collect();
        let n = format!("{a}{tail}{}{b}", if dir { "" } else { "." });
        if used.insert(n.clone()) {
            return if dir { n.into_bytes() } else { format!("{n};1").into_bytes() };
        }
    }
    unreachable!()
}
/// Length of a record; sound file systems want them even.
fn reclen(name: usize) -> usize {
    33 + name + (name + 1) % 2
}
const MAX: u64 = 0xffff_f800;
fn iso(o: &mut Out, v: Vec<File>) -> Result<()> {
    if let Some(a) = o.old {
        if a.info().iter().any(|p| p.0 == "Extensions" && p.1 == "Rock Ridge") {
            return msg("this image has Unix names and rights (Rock Ridge), which would be lost; extract it and make a new one");
        }
    }
    // Images to start from are not files of the disc.
    let (boot, v): (Vec<File>, Vec<File>) = v.into_iter().partition(|f| f.path.to_ascii_uppercase().starts_with("[BOOT]/"));
    let now = now();
    let mut d = vec![Dir::default()];
    let folders: Vec<(String, Option<FileTime>)> = std::mem::take(&mut o.dirs);
    fn enter(d: &mut Vec<Dir>, p: &str) -> usize {
        let mut at = 0;
        for n in p.split('/').filter(|n| !n.is_empty()) {
            at = match d[at].dirs.get(n) {
                Some(k) => *k,
                None => {
                    let k = d.len();
                    d.push(Dir { up: at, ..Default::default() });
                    d[at].dirs.insert(n.into(), k);
                    k
                }
            };
        }
        at
    }
    for (i, f) in v.iter().enumerate() {
        let (p, n) = cut(&f.path);
        let k = enter(&mut d, p);
        d[k].files.push((n.into(), i));
    }
    for (p, t) in folders {
        if !p.to_ascii_uppercase().starts_with("[BOOT]") {
            let k = enter(&mut d, &p);
            d[k].time = t;
        }
    }
    let sizes: Vec<u64> = v.iter().map(|f| match &f.src {
        ItemSrc::File(p) => std::fs::metadata(p).map_or(0, |m| m.len()),
        _ => f.e.size.unwrap_or(0),
    }).collect();
    let pieces = |n: u64| n.div_ceil(MAX).max(1) as usize;
    for k in 0..d.len() {
        let mut used = std::collections::HashSet::new();
        let mut l: [Vec<(Vec<u8>, Kid)>; 2] = [vec![], vec![]];
        let kids: Vec<(String, Kid)> = d[k].dirs.iter().map(|(n, k)| (n.clone(), Kid::Dir(*k))).chain(d[k].files.iter().map(|(n, i)| (n.clone(), Kid::File(*i)))).collect();
        for (n, kid) in kids {
            let dir = matches!(kid, Kid::Dir(_));
            let clean: String = n.chars().map(|c| if matches!(c, '*' | ':' | ';' | '?' | '\\') || c < ' ' { '_' } else { c }).collect();
            let w: Vec<u16> = clean.encode_utf16().collect();
            if w.len() > 103 {
                return msg(format!("{n}: the name is too long for a disc, 103 letters at most"));
            }
            l[0].push((w.iter().flat_map(|c| c.to_be_bytes()).collect(), kid));
            l[1].push((short(&n, dir, &mut used), kid));
        }
        for l in &mut l {
            l.sort_by(|a, b| a.0.cmp(&b.0));
        }
        if l[0].windows(2).any(|w| w[0].0 == w[1].0) {
            return Err(Error::Msg("two files have the same name".into()));
        }
        for (j, l) in l.iter().enumerate() {
            let mut p = 68usize;
            for (n, kid) in l {
                let r = reclen(n.len());
                let times = if let Kid::File(i) = kid { pieces(sizes[*i]) } else { 1 };
                for _ in 0..times {
                    if p % 2048 + r > 2048 {
                        p = p.next_multiple_of(2048);
                    }
                    p += r;
                }
            }
            d[k].size[j] = p.next_multiple_of(2048) as u32;
        }
        d[k].names = l;
    }
    // Order of the table of paths: by depth, then parent, then name.
    let order = |j: usize| -> Vec<usize> {
        let mut out = vec![0];
        let mut i = 0;
        while i < out.len() {
            let k: usize = out[i];
            out.extend(d[k].names[j].iter().filter_map(|n| if let Kid::Dir(x) = n.1 { Some(x) } else { None }));
            i += 1;
        }
        out
    };
    let ord = [order(0), order(1)];
    if d.len() > 65535 {
        return msg("too many folders for a disc");
    }
    let name_of = |k: usize, j: usize| -> Vec<u8> {
        if k == 0 {
            return vec![0];
        }
        d[d[k].up].names[j].iter().find(|n| matches!(n.1, Kid::Dir(x) if x == k)).unwrap().0.clone()
    };
    let paths = |j: usize| -> Vec<(Vec<u8>, usize, u16)> {
        let place: std::collections::HashMap<usize, u16> = ord[j].iter().enumerate().map(|(i, k)| (*k, i as u16 + 1)).collect();
        ord[j].iter().map(|k| (name_of(*k, j), *k, place[&d[*k].up])).collect()
    };
    let pt = [paths(0), paths(1)];
    let pl = [0, 1].map(|j| pt[j].iter().map(|p| 8 + p.0.len() + p.0.len() % 2).sum::<usize>() as u32);
    // The files named with -mboot= and -mefi=, or the images of the old disc.
    let named = |k: &str| -> Result<Option<usize>> {
        let Some(n) = o.o.get(k) else { return Ok(None) };
        let n = n.replace('\\', "/");
        v.iter().position(|f| f.path.eq_ignore_ascii_case(&n)).map(Some).ok_or_else(|| Error::Msg(format!("{n}, given with -m{k}=, is not among the files")))
    };
    let (bios, efi) = (named("boot")?, named("efi")?);
    let start = !boot.is_empty() || bios.is_some() || efi.is_some();
    // Volume descriptors, then tables, folders, files.
    let mut at = 16 + 3 + start as u32;
    let cat = at;
    at += start as u32;
    let mut pa = [[0u32; 2]; 2];
    for j in 0..2 {
        for x in &mut pa[j] {
            *x = at;
            at += pl[j].div_ceil(2048);
        }
    }
    for j in 0..2 {
        for k in &ord[j] {
            d[*k].at[j] = at;
            at += d[*k].size[j] / 2048;
        }
    }
    o.zeros(at as u64 * 2048)?;
    let lba = |o: &Out| u32::try_from(o.at / 2048).map_err(|_| Error::Msg("too large for a disc image".into()));
    let mut bp = vec![];
    for f in &boot {
        o.align(2048)?;
        let l = lba(o)?;
        let n = o.store(f, &mut |_| {})?;
        bp.push((l, n, o.record(f).map(|r| r.to_vec())));
    }
    let mut place = vec![(0u32, 0u64); v.len()];
    for (i, f) in v.iter().enumerate() {
        o.align(2048)?;
        let l = lba(o)?;
        let n = o.store(f, &mut |_| {})?;
        if pieces(n) != pieces(sizes[i]) {
            return msg(format!("{}: changed while it was read", f.path));
        }
        place[i] = (if n == 0 { 0 } else { l }, n);
    }
    o.align(2048)?;
    // Readers of discs look ahead; burned ones need this much behind.
    o.zeros(150 * 2048)?;
    let total = lba(o)?;
    for (k, dir) in d.iter().enumerate() {
        for j in 0..2 {
            let mut b = vec![0u8; dir.size[j] as usize];
            let rec = |b: &mut Vec<u8>, p: usize, n: &[u8], at: u32, size: u32, flags: u8, t: FileTime| {
                let r = reclen(n.len());
                b[p] = r as u8;
                b[p + 2..p + 10].copy_from_slice(&both32(at));
                b[p + 10..p + 18].copy_from_slice(&both32(size));
                b[p + 18..p + 25].copy_from_slice(&when(t));
                b[p + 25] = flags;
                b[p + 28..p + 32].copy_from_slice(&both16(1));
                b[p + 32] = n.len() as u8;
                b[p + 33..p + 33 + n.len()].copy_from_slice(n);
                p + r
            };
            let up = &d[dir.up];
            let t = dir.time.unwrap_or(now);
            let mut p = rec(&mut b, 0, &[0], dir.at[j], dir.size[j], 2, t);
            p = rec(&mut b, p, &[1], up.at[j], up.size[j], 2, up.time.unwrap_or(now));
            for (n, kid) in &dir.names[j] {
                let mut put = |at: u32, size: u32, fl: u8, t: FileTime| {
                    if p % 2048 + reclen(n.len()) > 2048 {
                        p = p.next_multiple_of(2048);
                    }
                    p = rec(&mut b, p, n, at, size, fl, t);
                };
                match kid {
                    Kid::Dir(x) => put(d[*x].at[j], d[*x].size[j], 2, d[*x].time.unwrap_or(now)),
                    Kid::File(i) => {
                        let (mut at, mut left) = place[*i];
                        let t = v[*i].e.mtime.unwrap_or(now);
                        let hidden = (v[*i].e.attrib.unwrap_or(0) & 2 != 0) as u8;
                        loop {
                            let n = left.min(MAX);
                            left -= n;
                            put(at, n as u32, hidden | if left > 0 { 0x80 } else { 0 }, t);
                            if left == 0 {
                                break;
                            }
                            at += (n / 2048) as u32;
                        }
                    }
                }
            }
            o.patch(dir.at[j] as u64 * 2048, &b)?;
            let _ = k;
        }
    }
    for j in 0..2 {
        for (e, at) in pa[j].iter().enumerate() {
            let mut b = vec![];
            for (n, k, up) in &pt[j] {
                b.push(n.len() as u8);
                b.push(0);
                b.extend(if e == 0 { d[*k].at[j].to_le_bytes() } else { d[*k].at[j].to_be_bytes() });
                b.extend(if e == 0 { up.to_le_bytes() } else { up.to_be_bytes() });
                b.extend(n);
                if n.len() % 2 == 1 {
                    b.push(0);
                }
            }
            o.patch(*at as u64 * 2048, &b)?;
        }
    }
    let label = o.o.get("label").map(String::from).or_else(|| o.old?.info().into_iter().find(|p| p.0 == "Volume").map(|p| p.1)).unwrap_or("DISC".into());
    let volume = |j: usize| -> Vec<u8> {
        let mut b = vec![0u8; 2048];
        b[0] = 1 + (j == 0) as u8;
        b[1..7].copy_from_slice(b"CD001\x01");
        let fill = |b: &mut [u8], s: &str| {
            if j == 0 {
                b.chunks_exact_mut(2).for_each(|c| c.copy_from_slice(&[0, 32]));
                for (c, x) in b.chunks_exact_mut(2).zip(s.encode_utf16()) {
                    c.copy_from_slice(&x.to_be_bytes());
                }
            } else {
                b.fill(32);
                for (c, x) in b.iter_mut().zip(s.chars()) {
                    *c = if x.is_ascii_alphanumeric() || x == ' ' { x.to_ascii_uppercase() as u8 } else { b'_' };
                }
            }
        };
        fill(&mut b[8..40], "");
        fill(&mut b[40..72], &label);
        b[80..88].copy_from_slice(&both32(total));
        if j == 0 {
            b[88..91].copy_from_slice(b"%/E");
        }
        b[120..124].copy_from_slice(&both16(1));
        b[124..128].copy_from_slice(&both16(1));
        b[128..132].copy_from_slice(&both16(2048));
        b[132..140].copy_from_slice(&both32(pl[j]));
        b[140..144].copy_from_slice(&pa[j][0].to_le_bytes());
        b[148..152].copy_from_slice(&pa[j][1].to_be_bytes());
        b[156] = 34;
        b[158..166].copy_from_slice(&both32(d[0].at[j]));
        b[166..174].copy_from_slice(&both32(d[0].size[j]));
        b[174..181].copy_from_slice(&when(now));
        b[181] = 2;
        b[184..188].copy_from_slice(&both16(1));
        b[188] = 1;
        for (x, y, s) in [(190, 318, ""), (318, 446, ""), (446, 574, ""), (574, 702, "r7z"), (702, 739, ""), (739, 776, ""), (776, 813, "")] {
            // An odd byte at the end stays zero.
            let y = if j == 0 { x + (y - x) / 2 * 2 } else { y };
            fill(&mut b[x..y], s);
        }
        let t = long(now);
        b[813..830].copy_from_slice(&t);
        b[830..847].copy_from_slice(&t);
        for x in [847, 864] {
            b[x..x + 16].fill(b'0');
        }
        b[881] = 1;
        b
    };
    let mut s = 16u64;
    o.patch(s * 2048, &volume(1))?;
    s += 1;
    if start {
        let mut b = vec![0u8; 2048];
        b[1..7].copy_from_slice(b"CD001\x01");
        b[7..30].copy_from_slice(b"EL TORITO SPECIFICATION");
        b[0x47..0x4b].copy_from_slice(&cat.to_le_bytes());
        o.patch(s * 2048, &b)?;
        s += 1;
        // platform, medium, sectors of 512 bytes, place
        let mut l: Vec<(u8, u8, u16, u32)> = vec![];
        if let Some(i) = bios {
            // What boot loaders for no emulation expect: four sectors.
            l.push((0, 0, 4, place[i].0));
        }
        if let Some(i) = efi {
            l.push((0xef, 0, place[i].1.div_ceil(512).min(0xffff) as u16, place[i].0));
        }
        for (k, (at, n, rec)) in bp.iter().enumerate() {
            let (pf, m, c) = match rec {
                Some(r) if r.len() >= 4 => (r[0], r[1], le16(r, 2)),
                _ if k > 0 => (0xef, 0, n.div_ceil(512).min(0xffff) as u16),
                _ => (0, 0, 4),
            };
            if !l.iter().any(|x| x.0 == pf) {
                l.push((pf, m, c, *at));
            }
        }
        let mut b = vec![0u8; 2048];
        b[0] = 1;
        b[1] = l[0].0;
        b[4..7].copy_from_slice(b"r7z");
        b[30..32].copy_from_slice(&[0x55, 0xaa]);
        let sum = b[..32].chunks(2).fold(0u16, |a, x| a.wrapping_add(le16(x, 0)));
        b[28..30].copy_from_slice(&0u16.wrapping_sub(sum).to_le_bytes());
        let mut p = 32;
        for (i, x) in l.iter().enumerate() {
            if i > 0 {
                b[p] = if i + 1 == l.len() { 0x91 } else { 0x90 };
                b[p + 1] = x.0;
                b[p + 2] = 1;
                p += 32;
            }
            b[p] = 0x88;
            b[p + 1] = x.1;
            b[p + 6..p + 8].copy_from_slice(&x.2.to_le_bytes());
            b[p + 8..p + 12].copy_from_slice(&x.3.to_le_bytes());
            p += 32;
        }
        o.patch(cat as u64 * 2048, &b)?;
    }
    o.patch(s * 2048, &volume(0))?;
    let mut b = vec![0u8; 2048];
    b[..7].copy_from_slice(b"\xffCD001\x01");
    o.patch((s + 1) * 2048, &b)
}

// --------------------------------------------------- packed images of discs

fn packed(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    let [f] = &v[..] else { return msg(format!("{kind} archives can contain only one file, the image of a disc")) };
    o.p.start(&f.path);
    let size = match &f.src {
        ItemSrc::File(p) => std::fs::metadata(p)?.len(),
        _ => f.e.size.unwrap_or(0),
    };
    let mut r = open_src(&f.src, o.old)?;
    let level = o.o.level;
    let threads = o.o.threads;
    let mut bs = match kind {
        "Cso" => 2048usize,
        "Dax" => 0x2000,
        "Gcz" => 0x4000,
        "Wux" => 0x8000,
        _ => return unsup(kind),
    };
    let sub = o.o.get("kind").map(str::to_lowercase).or_else(|| {
        let i = o.old?.entries().first()?.method.to_lowercase();
        Some(i)
    });
    let zso = kind == "Cso" && sub.as_deref().is_some_and(|s| s == "zso" || s == "lz4");
    let wide = kind == "Cso" && sub.as_deref() == Some("ciso");
    if wide {
        bs = 2 << 20;
    }
    let n = size.div_ceil(bs as u64);
    if n > 1 << 26 || !matches!(kind, "Gcz" | "Wux") && size > u32::MAX as u64 * 2 && !wide {
        return msg("too large for this format");
    }
    if wide {
        // Pieces that are all zeros are left out.
        let mut h = vec![0u8; 0x8000];
        h[..4].copy_from_slice(b"CISO");
        h[4..8].copy_from_slice(&(bs as u32).to_le_bytes());
        if n > 0x7ff8 {
            return msg("too large for this format");
        }
        o.put(&h)?;
        for i in 0..n as usize {
            let mut b = read_chunk(&mut r, bs)?;
            o.p.advance(b.len() as u64)?;
            if b.iter().any(|x| *x != 0) {
                b.resize(bs, 0);
                h[8 + i] = 1;
                o.put(&b)?;
            }
        }
        return o.patch(0, &h);
    }
    if kind == "Wux" {
        // Equal sectors are kept once.
        o.zeros((32 + n * 4).next_multiple_of(bs as u64))?;
        let data = o.at;
        let mut seen = std::collections::HashMap::new();
        let mut t = b"WUX0\x2e\xd0\x99\x10".to_vec();
        t.extend(words(&[bs as u32, 0]));
        t.extend(size.to_le_bytes());
        t.extend([0; 8]);
        for _ in 0..n {
            let mut b = read_chunk(&mut r, bs)?;
            o.p.advance(b.len() as u64)?;
            b.resize(bs, 0);
            let next = ((o.at - data) / bs as u64) as u32;
            let k = *seen.entry(*blake3::hash(&b).as_bytes()).or_insert(next);
            if k == next {
                o.put(&b)?;
            }
            t.extend(k.to_le_bytes());
        }
        return o.patch(0, &t);
    }
    // Large files need places counted in pairs of bytes.
    let shift = if kind == "Cso" && size > 0x7fff_ffff { 1u32 } else { 0 };
    let head = match kind {
        "Cso" => 24 + (n + 1) * 4,
        "Dax" => 32 + n * 6,
        _ => 32 + n * 12,
    };
    o.zeros(head.next_multiple_of(1 << shift))?;
    let data = o.at;
    let mut map: Vec<(u64, u32, bool, u32)> = Vec::with_capacity(n as usize);
    loop {
        let b = read_chunk(&mut r, bs * 256)?;
        if b.is_empty() {
            break;
        }
        let c: Vec<&[u8]> = b.chunks(bs).collect();
        let z = each(&c, threads, |c| {
            let mut full = c.to_vec();
            if kind == "Gcz" {
                full.resize(bs, 0);
            }
            let mut z = vec![];
            if level > 0 {
                match kind {
                    "Cso" if zso => z = lz4_block(&full, level),
                    "Cso" => raw_deflate(&full, level, &mut z)?,
                    _ => z = zlib(&full, level)?,
                }
            }
            // A little gain is not worth the work of unpacking.
            let k = !z.is_empty() && z.len() + z.len() / 64 < full.len();
            Ok((if k { z } else { full }, k))
        })?;
        for (z, k) in z {
            map.push((o.at, z.len() as u32, k, adler32(&z)));
            o.put(&z)?;
            o.align(1 << shift)?;
        }
        o.p.advance(b.len() as u64)?;
    }
    if map.len() as u64 != n {
        return msg("the image changed while it was read");
    }
    let end = o.at;
    let mut h = vec![];
    match kind {
        "Cso" => {
            h.extend(if zso { b"ZISO" } else { b"CISO" });
            h.extend(24u32.to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend((bs as u32).to_le_bytes());
            h.extend([1, shift as u8, 0, 0]);
            for m in &map {
                h.extend(((m.0 >> shift) as u32 | if m.2 { 0 } else { 1 << 31 }).to_le_bytes());
            }
            h.extend(((end >> shift) as u32).to_le_bytes());
        }
        "Dax" => {
            h.extend(b"DAX\0");
            h.extend(n32(size)?);
            h.extend(words(&[0, 0, 0, 0, 0, 0]));
            for m in &map {
                h.extend(n32(m.0)?);
            }
            for m in &map {
                // What did not shrink is as long as it was.
                h.extend((m.1 as u16).to_le_bytes());
            }
        }
        _ => {
            h.extend(words(&[0xb10bc001, 0]));
            h.extend((end - data).to_le_bytes());
            h.extend(size.to_le_bytes());
            h.extend(words(&[bs as u32, n as u32]));
            for m in &map {
                h.extend(((m.0 - data) | if m.2 { 0 } else { 1 << 63 }).to_le_bytes());
            }
            for m in &map {
                h.extend(m.3.to_le_bytes());
            }
        }
    }
    o.patch(0, &h)
}
