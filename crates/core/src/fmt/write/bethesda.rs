//! Bethesda's BSA (Morrowind to Skyrim) and BA2 (Fallout 4, Starfield).
use super::*;

pub fn bsa(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = o.head();
    let old = (head.len() >= 12).then(|| if le32(head, 0) == 0x100 { 100 } else { le32(head, 4) });
    let ver = o.version(old, 105, &[100, 103, 104, 105])?;
    if ver == 100 {
        return morrowind(o, v);
    }
    let old = old == Some(ver);
    // Names of folders and files, and whether files are packed.
    let mut fl = if old { le32(head, 12) | 3 } else { 3 | if o.pack() { 4 } else { 0 } };
    if !old && ver == 103 {
        fl |= 0x700;
    }
    if o.o.level == 0 && !old {
        fl &= !4;
    }
    let mut kinds = if old { le32(head, 32) } else { 0 };
    let mut dirs: std::collections::BTreeMap<u64, (String, Vec<(u64, usize)>)> = Default::default();
    for (i, f) in v.iter().enumerate() {
        let (d, n) = cut(&f.path);
        let (d, n) = (d.replace('/', "\\").to_lowercase(), n.to_lowercase());
        let d = if d.is_empty() { ".".to_string() } else { d };
        if d.len() > 254 || n.len() > 255 {
            return msg(format!("{}: the name is too long", f.path));
        }
        kinds |= kind(&n);
        dirs.entry(hash(&d, false)).or_insert((d, vec![])).1.push((hash(&n, true), i));
    }
    for d in dirs.values_mut() {
        d.1.sort();
        if d.1.windows(2).any(|w| w[0].0 == w[1].0) {
            return msg("two files of a folder have the same name, or names too much alike for a BSA");
        }
    }
    let each = if ver == 105 { 24 } else { 16 };
    let names: u64 = v.iter().map(|f| cut(&f.path).1.len() as u64 + 1).sum();
    let dir_names: u64 = dirs.values().map(|d| d.0.len() as u64 + 1).sum();
    let blocks = 36 + dirs.len() as u64 * each;
    let data = blocks + dir_names + dirs.len() as u64 + v.len() as u64 * 16 + names;
    o.zeros(data)?;
    let mut h = b"BSA\0".to_vec();
    h.extend(words(&[ver, 36, fl, dirs.len() as u32, v.len() as u32]));
    h.extend(n32(dir_names)?);
    h.extend(n32(names)?);
    h.extend(kinds.to_le_bytes());
    let (mut recs, mut list) = (vec![], vec![]);
    for (hd, (d, files)) in &dirs {
        h.extend(hd.to_le_bytes());
        h.extend(n32(files.len() as u64)?);
        let at = blocks + recs.len() as u64 + names;
        if ver == 105 {
            h.extend([0; 4]);
            h.extend(at.to_le_bytes());
        } else {
            h.extend(n32(at)?);
        }
        recs.push(d.len() as u8 + 1);
        recs.extend(d.as_bytes());
        recs.push(0);
        for (hf, i) in files {
            let f = &v[*i];
            list.extend(cut(&f.path).1.to_lowercase().bytes());
            list.push(0);
            let at = o.at;
            if fl & 0x100 != 0 && ver >= 104 {
                let n = f.path.replace('/', "\\");
                o.put(&[n.len().min(255) as u8])?;
                o.put(&n.as_bytes()[..n.len().min(255)])?;
            }
            let packed = match o.raw(f).filter(|_| old) {
                Some(r) => {
                    o.p.start(&f.path);
                    o.copy(&r.src)?;
                    r.code == 1
                }
                None if fl & 4 == 0 || !o.pack() || sound(&f.path) => {
                    o.store(f, &mut |_| {})?;
                    false
                }
                None => {
                    let d = o.load(f)?;
                    o.put(&n32(d.len() as u64)?)?;
                    if ver == 105 {
                        let mut z = vec![];
                        lz4::encode(lz4::Kind::Lz4, o.o.level, o.o.threads, &mut &d[..], &mut z)?;
                        o.put(&z)?;
                    } else {
                        o.put(&zlib(&d, o.o.level)?)?;
                    }
                    true
                }
            };
            let n = o.at - at;
            if n >= 1 << 30 {
                return msg(format!("{}: a BSA cannot hold files of 1 GB and more", f.path));
            }
            let flip = packed != (fl & 4 != 0);
            recs.extend(hf.to_le_bytes());
            recs.extend((n as u32 | (flip as u32) << 30).to_le_bytes());
            recs.extend(u32::try_from(at).ok().filter(|a| *a < 1 << 31).ok_or_else(|| Error::Msg("a BSA cannot be larger than 2 GB; make several".into()))?.to_le_bytes());
        }
    }
    h.extend(recs);
    h.extend(list);
    o.patch(0, &h)
}
/// The game streams these and wants them as they are.
fn sound(p: &str) -> bool {
    let p = p.to_lowercase();
    [".wav", ".mp3", ".ogg", ".xwm", ".fuz", ".lip", ".bik", ".bk2"].iter().any(|x| p.ends_with(x))
}
fn kind(n: &str) -> u32 {
    match n.rsplit('.').next().unwrap_or("") {
        "nif" | "tri" | "egm" | "egt" | "btr" | "bto" | "btt" => 1,
        "dds" => 2,
        "xml" | "swf" | "gfx" => 4,
        "wav" | "xwm" => 8,
        "mp3" | "ogg" | "lip" | "fuz" => 16,
        "txt" | "htm" | "bat" | "scc" => 32,
        "spt" => 64,
        "tex" | "fnt" => 128,
        _ => 256,
    }
}
fn hash(n: &str, file: bool) -> u64 {
    let (stem, ext) = match n.rfind('.').filter(|_| file) {
        Some(i) => n.split_at(i),
        None => (n, ""),
    };
    let b = stem.as_bytes();
    let sum = |b: &[u8]| b.iter().fold(0u32, |h, c| h.wrapping_mul(0x1003f).wrapping_add(*c as u32));
    let mut lo = 0u32;
    let mut hi = 0;
    if let (Some(first), Some(last)) = (b.first(), b.last()) {
        lo = *last as u32 | if b.len() > 2 { (b[b.len() - 2] as u32) << 8 } else { 0 } | (b.len() as u32 & 255) << 16 | (*first as u32) << 24;
        if b.len() > 3 {
            hi = sum(&b[1..b.len() - 2]);
        }
    }
    lo |= match ext {
        ".kf" => 0x80,
        ".nif" => 0x8000,
        ".dds" => 0x8080,
        ".wav" => 0x8000_0000,
        _ => 0,
    };
    (hi.wrapping_add(sum(ext.as_bytes())) as u64) << 32 | lo as u64
}
fn hash3(n: &str) -> u64 {
    let (a, b) = n.as_bytes().split_at(n.len() / 2);
    let lo = a.iter().enumerate().fold(0u32, |h, (i, c)| h ^ (*c as u32) << (i * 8 & 31));
    let hi = b.iter().enumerate().fold(0u32, |h, (i, c)| {
        let t = (*c as u32) << (i * 8 & 31);
        (h ^ t).rotate_right(t & 31)
    });
    (lo as u64) << 32 | hi as u64
}
fn morrowind(o: &mut Out, v: Vec<File>) -> Result<()> {
    let mut l: Vec<(u64, String, &File)> = v.iter().map(|f| (f.path.replace('/', "\\").to_lowercase(), f)).map(|(n, f)| (hash3(&n), n, f)).collect();
    l.sort_by(|a, b| a.0.cmp(&b.0));
    let names: usize = l.iter().map(|x| x.1.len() + 1).sum();
    let n = l.len();
    let data = (12 + n * 20 + names) as u64;
    o.zeros(data)?;
    let (mut a, mut b, mut c, mut d) = (vec![], vec![], vec![], vec![]);
    for (h, name, f) in &l {
        let at = o.at - data;
        let len = o.store(f, &mut |_| {})?;
        a.extend(n32(len)?);
        a.extend(n32(at)?);
        b.extend((c.len() as u32).to_le_bytes());
        c.extend(name.as_bytes());
        c.push(0);
        d.extend(((h >> 32) as u32).to_le_bytes());
        d.extend((*h as u32).to_le_bytes());
    }
    let mut h = words(&[0x100, (n * 12 + names) as u32, n as u32]);
    for x in [a, b, c, d] {
        h.extend(x);
    }
    o.patch(0, &h)
}

// --------------------------------------------------------------------- BA2

/// The checksum of a name: CRC-32 without turning the bits round.
fn crc(s: &str) -> u32 {
    s.bytes().fold(0u32, |mut c, b| {
        c ^= b as u32;
        for _ in 0..8 {
            c = c >> 1 ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
        c
    })
}
/// What a texture's record says and what its header takes up.
pub(crate) struct Tex {
    pub w: u32,
    pub h: u32,
    pub mips: u32,
    pub dxgi: u32,
    pub cube: bool,
    pub head: usize,
}
/// Bytes of a texture's level, None for formats not known.
pub(super) fn level(dxgi: u32, w: u32, h: u32) -> Option<u64> {
    let (w, h) = (w.max(1) as u64, h.max(1) as u64);
    let four = w.div_ceil(4) * h.div_ceil(4);
    Some(match dxgi {
        70..=72 | 79..=81 => four * 8,
        73..=78 | 82..=84 | 94..=99 => four * 16,
        1..=4 => w * h * 16,
        5..=8 => w * h * 12,
        9..=22 => w * h * 8,
        23..=47 | 67 | 87..=93 => w * h * 4,
        48..=59 | 85 | 86 | 115 => w * h * 2,
        60..=65 => w * h,
        _ => return None,
    })
}
pub(crate) fn dds(d: &[u8]) -> Option<Tex> {
    if d.len() < 128 || !d.starts_with(b"DDS ") {
        return None;
    }
    let w = |i: usize| le32(d, i);
    let (flags, bits) = (w(80), w(88));
    let mut t = Tex { h: w(12), w: w(16), mips: w(28).max(1), dxgi: 0, cube: w(112) & 0x200 != 0, head: 128 };
    t.dxgi = match &d[84..88] {
        b"DX10" if d.len() >= 148 => {
            t.head = 148;
            t.cube |= w(136) & 4 != 0;
            w(128)
        }
        _ if flags & 4 == 0 => match (bits, w(92), w(104)) {
            (32, 0xff, 0xff00_0000) => 28,
            (32, 0xff_0000, 0xff00_0000) => 87,
            (32, 0xff_0000, _) => 88,
            (16, 0xf800, _) => 85,
            (16, 0x7c00, _) => 86,
            (16, 0xff, _) => 49,
            (8, _, 0xff) => 65,
            (8, _, _) => 61,
            _ => return None,
        },
        b"DXT1" => 71,
        b"DXT2" | b"DXT3" => 74,
        b"DXT4" | b"DXT5" => 77,
        b"ATI1" | b"BC4U" => 80,
        b"BC4S" => 81,
        b"ATI2" | b"BC5U" => 83,
        b"BC5S" => 84,
        _ => match w(84) {
            36 => 11,
            111 => 54,
            112 => 34,
            113 => 10,
            114 => 41,
            115 => 16,
            116 => 2,
            _ => return None,
        },
    };
    (t.w > 0 && t.h > 0 && t.mips <= 16).then_some(t)
}
pub fn ba2(o: &mut Out, v: Vec<File>) -> Result<()> {
    let head = o.head();
    let old = (head.len() >= 24).then(|| le32(head, 4));
    let ver = o.version(old, 1, &[1, 2, 3, 7, 8])?;
    let same = old == Some(ver);
    let tex = match o.o.get("kind").map(str::to_lowercase).as_deref() {
        Some("dx10" | "textures") => true,
        Some("gnrl" | "general") => false,
        Some(k) => return msg(format!("a BA2 is of the kind gnrl or dx10, not {k}")),
        None if old.is_some() => &head[8..12] == b"DX10",
        None => false,
    };
    if old.is_some() && tex != (&head[8..12] == b"DX10") {
        return msg("the kind of a BA2 cannot be changed; make a new one");
    }
    let lz = if same && ver == 3 { le32(head, 32) == 3 } else { false };
    let extra = if same { head[24..].to_vec() } else { match ver { 2 => vec![1, 0, 0, 0, 0, 0, 0, 0], 3 => vec![1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], _ => vec![] } };
    let level_ = o.o.level;
    let squeeze = |d: &[u8]| -> Result<Option<Vec<u8>>> {
        if level_ == 0 {
            return Ok(None);
        }
        let z = if lz { lz4_block(d, level_) } else { zlib(d, level_)? };
        Ok((z.len() < d.len()).then_some(z))
    };
    let start = 24 + extra.len() as u64;
    // How long the table gets is known only once the textures were looked at.
    let mut sizes = vec![];
    if tex {
        for f in &v {
            let k = match o.raw(f) {
                Some(r) => r.x[13] as u64,
                None => {
                    let mut h = vec![];
                    open_src(&f.src, o.old)?.take(148).read_to_end(&mut h)?;
                    let t = dds(&h).filter(|t| level(t.dxgi, 1, 1).is_some()).ok_or_else(|| Error::Msg(format!("{}: only .dds textures of a known format can go into this BA2", f.path)))?;
                    pieces(&t).len() as u64
                }
            };
            sizes.push(k);
        }
    }
    let table = if tex { sizes.iter().map(|k| 24 + k * 24).sum() } else { v.len() as u64 * 36 };
    o.zeros(start + table)?;
    let mut t = vec![];
    for f in &v {
        let p = f.path.replace('/', "\\");
        let low = p.to_lowercase();
        let (dir, name) = low.rsplit_once('\\').unwrap_or(("", &low));
        let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
        let mut key = crc(stem).to_le_bytes().to_vec();
        let mut x = ext.as_bytes().to_vec();
        x.resize(4, 0);
        key.extend(x);
        key.extend(crc(dir).to_le_bytes());
        // Names that are only numbers in the reader were never known.
        if let Some(r) = o.record(f).filter(|_| f.same) {
            key = r[..12].to_vec();
        }
        if !tex {
            let (at, len, size, fl) = match o.raw(f) {
                Some(r) => {
                    o.p.start(&f.path);
                    let at = o.at;
                    let n = o.copy(&r.src)?;
                    (at, if r.code == 0 { 0 } else { n }, r.size, le32(&r.x, 12))
                }
                None => {
                    let at = o.at;
                    if o.pack() && !sound(&f.path) {
                        let d = o.load(f)?;
                        match squeeze(&d)? {
                            Some(z) => {
                                o.put(&z)?;
                                (at, z.len() as u64, d.len() as u64, 0x10_0100)
                            }
                            None => {
                                o.put(&d)?;
                                (at, 0, d.len() as u64, 0x10_0100)
                            }
                        }
                    } else {
                        (at, 0, o.store(f, &mut |_| {})?, 0x10_0100)
                    }
                }
            };
            t.extend(key);
            t.extend(fl.to_le_bytes());
            t.extend(at.to_le_bytes());
            t.extend(n32(len)?);
            t.extend(n32(size)?);
            t.extend(0xbaad_f00du32.to_le_bytes());
            continue;
        }
        if let Some(r) = o.raw(f) {
            o.p.start(&f.path);
            t.extend(key);
            t.extend(&r.x[12..24]);
            for c in r.x[24..].chunks(24) {
                let len = if le32(c, 8) == 0 { le32(c, 12) } else { le32(c, 8) };
                t.extend(o.at.to_le_bytes());
                t.extend(&c[8..]);
                o.copy(&section(&r.src, le64(c, 0), len as u64))?;
            }
            continue;
        }
        let d = o.load(f)?;
        let x = dds(&d).ok_or_else(|| Error::Data(f.path.clone()))?;
        let cuts = pieces(&x);
        t.extend(key);
        t.extend([0, cuts.len() as u8, 24, 0]);
        t.extend((x.h as u16).to_le_bytes());
        t.extend((x.w as u16).to_le_bytes());
        t.extend([x.mips as u8, x.dxgi as u8, x.cube as u8, 8]);
        let mut at = x.head;
        for (a, b, len) in cuts {
            let c = d.get(at..at + len as usize).ok_or_else(|| Error::Msg(format!("{}: the texture ends early", f.path)))?;
            at += len as usize;
            let z = squeeze(c)?;
            t.extend(o.at.to_le_bytes());
            t.extend(n32(z.as_ref().map_or(0, |z| z.len() as u64))?);
            t.extend(n32(len)?);
            t.extend((a as u16).to_le_bytes());
            t.extend((b as u16).to_le_bytes());
            t.extend(0xbaad_f00du32.to_le_bytes());
            o.put(z.as_deref().unwrap_or(c))?;
        }
    }
    let names = o.at;
    for f in &v {
        let n = f.path.replace('/', "\\");
        o.put(&u16::try_from(n.len()).map_err(|_| Error::Msg(format!("{n}: the name is too long")))?.to_le_bytes())?;
        o.put(n.as_bytes())?;
    }
    let mut h = b"BTDX".to_vec();
    h.extend(ver.to_le_bytes());
    h.extend(if tex { b"DX10" } else { b"GNRL" });
    h.extend(n32(v.len() as u64)?);
    h.extend(names.to_le_bytes());
    h.extend(extra);
    h.extend(t);
    o.patch(0, &h)
}
/// Big levels get a piece each, so the game can load them later; the small
/// ones go together. First level, last level, bytes.
fn pieces(t: &Tex) -> Vec<(u32, u32, u64)> {
    let len = |m: u32| level(t.dxgi, t.w >> m, t.h >> m).unwrap_or(0);
    let last = t.mips - 1;
    if t.cube {
        return vec![(0, last, (0..t.mips).map(len).sum::<u64>() * 6)];
    }
    let mut v = vec![];
    let mut m = 0;
    while m < last && v.len() < 3 && len(m) >= 1 << 16 {
        v.push((m, m, len(m)));
        m += 1;
    }
    v.push((m, last, (m..t.mips).map(len).sum()));
    v
}
