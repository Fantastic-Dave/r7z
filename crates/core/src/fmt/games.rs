//! Archives of games: PAK, WAD, GRP, VPK, IMG, PCK, BSA and BA2.
use crate::arc::*;
use crate::codec::{deflate::Inflate, lz4};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// Collects files, giving a second one of the same name another.
pub struct Files {
    pub a: Ranges,
    seen: Unique,
}
impl Files {
    pub fn new(kind: &'static str) -> Self {
        Files { a: Ranges::new(kind), seen: Unique::default() }
    }
    pub fn add(&mut self, name: &str, size: u64, s: Source) -> &mut Entry {
        let name = name.replace('\\', "/").split('/').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("/");
        let n = self.seen.name(&name);
        self.a.add(Entry::file(n, size), Some(s));
        self.a.items.last_mut().unwrap()
    }
    /// How the last item is stored, for writing the archive anew.
    /// Where the archive notes place and size of the item added last. `kind`:
    /// 0 place and size big-endian, 1 the same little-endian, 2 start and end.
    /// Places are counted in `unit`.
    pub fn slot(&mut self, at: u64, len: u64, kind: u8, unit: u64) {
        let src = self.a.data.last().cloned().flatten().unwrap_or_else(|| std::sync::Arc::new(vec![]));
        let mut x = len.to_le_bytes().to_vec();
        x.extend(unit.to_le_bytes());
        x.push(kind);
        self.raw(src, at, &x);
    }
    /// The archive itself, for formats whose files are replaced in it.
    pub fn whole(&mut self, s: &Source) {
        self.a.raw.insert(usize::MAX, Raw { src: s.clone(), size: s.len(), code: 0, x: vec![] });
    }
    pub fn raw(&mut self, src: Source, code: u64, x: &[u8]) {
        let i = self.a.items.len() - 1;
        let size = self.a.items[i].size.unwrap_or(0);
        self.a.raw.insert(i, Raw { src, size, code, x: x.to_vec() });
    }
}
/// How to get at an item that is not simply a range of the archive.
pub type Opener = Box<dyn Fn() -> Result<Rd> + Send + Sync>;
/// Like `Files`, for archives whose items each have a way of their own.
pub struct Mixed {
    pub f: Files,
    pub how: HashMap<usize, Opener>,
}
impl Mixed {
    pub fn new(kind: &'static str) -> Self {
        Mixed { f: Files::new(kind), how: HashMap::new() }
    }
    /// An item that lies in the archive as it is.
    pub fn plain(&mut self, name: &str, s: Source) -> &mut Entry {
        self.f.add(name, s.len(), s)
    }
    pub fn packed(&mut self, name: &str, size: u64, packed: u64, method: &str, how: Opener) -> &mut Entry {
        self.how.insert(self.f.a.items.len(), how);
        let e = self.f.add(name, size, Arc::new(vec![]));
        e.packed = Some(packed);
        e.method = method.into();
        e
    }
    pub fn done(self) -> Result<Box<dyn Archive>> {
        Ok(Box::new(self))
    }
}
impl Archive for Mixed {
    fn kind(&self) -> &'static str {
        self.f.a.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.f.a.items
    }
    fn info(&self) -> Vec<(String, String)> {
        self.f.a.props.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        match self.how.get(&i) {
            Some(f) => Ok(Box::new(Exact { r: f()?, left: self.f.a.items[i].size.unwrap_or(0) })),
            None => self.f.a.stream(i),
        }
    }
    fn source(&self, i: usize) -> Option<Source> {
        if self.how.contains_key(&i) { None } else { self.f.a.source(i) }
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
/// Part of the archive; shorter if the archive ends before it.
pub fn part(s: &Source, at: u64, len: u64) -> Source {
    section(s, at, len.min(s.len().saturating_sub(at)))
}
pub(crate) fn table(s: &Source, at: u64, n: u64, each: u64) -> Result<Vec<u8>> {
    let l = n.checked_mul(each).filter(|l| *l <= s.len()).ok_or_else(|| dat("table"))?;
    Ok(s.get(at, l as usize)?)
}
pub fn open_pak(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 12)?;
    let (at, n) = (le32(&h, 4) as u64, le32(&h, 8) as u64);
    if &h[..4] != b"PACK" || n % 64 != 0 || at + n > s.len() {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("Pak");
    for e in table(&s, at, n / 64, 64)?.chunks(64) {
        let (o, l) = (le32(e, 56) as u64, le32(e, 60) as u64);
        f.add(&text(cstr(&e[..56])), l, section(&s, o, l));
    }
    f.a.done()
}
pub fn is_wad(h: &[u8]) -> bool {
    h.len() > 12 && matches!(&h[..4], b"IWAD" | b"PWAD" | b"WAD2" | b"WAD3")
}
pub fn open_wad(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 12)?;
    let (n, at) = (le32(&h, 4) as u64, le32(&h, 8) as u64);
    let quake = h[0] == b'W';
    let each = if quake { 32 } else { 16 };
    if at + n * each > s.len() {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("Wad");
    f.a.head = h[..4].to_vec();
    for e in table(&s, at, n, each)?.chunks(each as usize) {
        let (o, l) = (le32(e, 0) as u64, le32(e, 4) as u64);
        let name = text(cstr(if quake { &e[16..32] } else { &e[8..16] })).replace(['\\', '/'], "_");
        let l = if l == 0 { 0 } else { l };
        f.add(if name.is_empty() { "_" } else { &name }, l, section(&s, if l == 0 { 0 } else { o }, l));
        f.raw(section(&s, if l == 0 { 0 } else { o }, l), 0, e);
    }
    f.a.done()
}
pub fn open_grp(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    let n = le32(&h, 12) as u64;
    if &h[..12] != b"KenSilverman" {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("Grp");
    let mut at = 16 + n * 16;
    for e in table(&s, 16, n, 16)?.chunks(16) {
        let l = le32(e, 12) as u64;
        f.add(&text(cstr(&e[..12])), l, section(&s, at, l));
        at += l;
    }
    f.a.done()
}
pub fn open_img(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 8)?;
    if &h[..4] != b"VER2" {
        return Err(Error::NotArchive);
    }
    let mut f = Files::new("GtaImg");
    for e in table(&s, 8, le32(&h, 4) as u64, 32)?.chunks(32) {
        let l = if le16(e, 6) != 0 { le16(e, 6) } else { le16(e, 4) } as u64 * 2048;
        f.add(&text(cstr(&e[8..32])), l, section(&s, le32(e, 0) as u64 * 2048, l));
        f.raw(section(&s, le32(e, 0) as u64 * 2048, l), 0, e);
    }
    f.a.done()
}
pub fn open_pck(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 4096)?;
    let v = le32(&h, 4);
    if !h.starts_with(b"GDPC") || h.len() < 88 {
        return Err(Error::NotArchive);
    }
    if !(1..=3).contains(&v) {
        return unsup(format!("Godot package version {v}"));
    }
    let flags = if v > 1 { le32(&h, 20) } else { 0 };
    if flags & 1 != 0 {
        return unsup("encrypted Godot package");
    }
    let base = if v > 1 { le64(&h, 24) } else { 0 };
    let mut p = match v {
        1 => 20 + 64,
        2 => 32 + 64,
        _ => le64(&h, 32),
    };
    let n = le32(&s.get(p, 4)?, 0) as u64;
    p += 4;
    let mut f = Files::new("Pck");
    f.a.head = h[..88].to_vec();
    let tail = if v > 1 { 36 } else { 32 };
    if n * tail > s.len() {
        return Err(dat("Godot package"));
    }
    let mut r = io::BufReader::new(s.reader(p, s.len().saturating_sub(p)));
    for _ in 0..n {
        let mut l = [0; 4];
        r.read_exact(&mut l)?;
        let l = u32::from_le_bytes(l) as usize;
        if l > 1 << 16 {
            return Err(dat("Godot package"));
        }
        let mut b = vec![0; l + tail as usize];
        r.read_exact(&mut b)?;
        let name = text(cstr(&b[..l]));
        let (o, z) = (le64(&b, l).saturating_add(base), le64(&b, l + 8));
        let enc = v > 1 && le32(&b, l + 32) & 1 != 0;
        f.add(name.trim_start_matches("res://").trim_start_matches("user://"), z, section(&s, o, z)).encrypted = enc;
        f.raw(section(&s, o, z), 0, &b);
    }
    f.a.done()
}
pub fn open_vpk(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 12)?;
    let v = le32(&h, 4);
    if le32(&h, 0) != 0x55aa1234 || !matches!(v, 1 | 2) {
        return Err(Error::NotArchive);
    }
    let start = if v == 1 { 12 } else { 28 };
    let tl = le32(&h, 8) as u64;
    let t = table(&s, start, tl, 1)?;
    let stem = o.name.strip_suffix(".vpk").and_then(|x| x.strip_suffix("_dir")).map(|x| x.to_string());
    let mut p = 0;
    let word = |t: &[u8], p: &mut usize| -> Result<String> {
        let r = t.get(*p..).ok_or_else(|| dat("VPK"))?;
        let c = cstr(r);
        *p += c.len() + 1;
        Ok(text(c))
    };
    let mut vols: std::collections::HashMap<u16, Option<Source>> = Default::default();
    let mut f = Files::new("Vpk");
    f.a.head = h[..8].to_vec();
    let mut missing = false;
    loop {
        let ext = word(&t, &mut p)?;
        if ext.is_empty() {
            break;
        }
        loop {
            let dir = word(&t, &mut p)?;
            if dir.is_empty() {
                break;
            }
            loop {
                let name = word(&t, &mut p)?;
                if name.is_empty() {
                    break;
                }
                let e = t.get(p..p + 18).ok_or_else(|| dat("VPK"))?;
                let (pre, k, off, len) = (le16(e, 4) as usize, le16(e, 6), le32(e, 8) as u64, le32(e, 12) as u64);
                let small = t.get(p + 18..p + 18 + pre).ok_or_else(|| dat("VPK"))?.to_vec();
                p += 18 + pre;
                let mut v: Vec<Source> = vec![Arc::new(small)];
                if len > 0 {
                    let vol = if k == 0x7fff { Some(section(&s, start + tl, s.len().saturating_sub(start + tl))) } else { vols.entry(k).or_insert_with(|| (o.volumes)(&format!("{}_{k:03}.vpk", stem.as_deref()?))).clone() };
                    match vol {
                        Some(x) => v.push(section(&x, off, len)),
                        None => missing = true,
                    }
                }
                let path = format!("{}/{name}{}", dir.trim(), if ext == " " { String::new() } else { format!(".{ext}") });
                let crc = le32(e, 0);
                let far = v.get(1).cloned().unwrap_or_else(|| Arc::new(vec![]));
                f.add(&path, pre as u64 + len, Concat::new(v)).crc = Some(crc);
                f.raw(far, k as u64, &t[p - 18 - pre..p]);
            }
        }
    }
    if missing {
        f.a.props.push(("Warning".into(), "some of the numbered .vpk files are missing".into()));
    }
    f.a.done()
}
/// Something small that is unpacked whole when it is read.
pub(crate) struct Packed {
    src: Source,
    at: u64,
    len: u64,
    size: u64,
    lz4: bool,
    d: std::sync::OnceLock<std::result::Result<Vec<u8>, String>>,
}
impl Packed {
    pub(crate) fn new(src: &Source, at: u64, len: u64, size: u64, lz4: bool) -> Source {
        Arc::new(Packed { src: src.clone(), at, len, size, lz4, d: Default::default() })
    }
    fn load(&self) -> Result<Vec<u8>> {
        check_mem(self.size)?;
        let b = self.src.get(self.at, self.len as usize)?;
        let mut o = vec![];
        let want = self.size;
        if self.lz4 && b.starts_with(&[4, 0x22, 0x4d, 0x18]) {
            lz4::FrameDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b))), lz4::Kind::Lz4).take(want).read_to_end(&mut o)?;
        } else if self.lz4 {
            o.extend(super::erofs::lz4_part(&b, want as usize)?);
        } else {
            Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false).take(want).read_to_end(&mut o)?;
        }
        if (o.len() as u64) < want { Err(dat("packed file")) } else { Ok(o) }
    }
}
impl ReadAt for Packed {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self.d.get_or_init(|| self.load().map_err(|e| e.to_string())) {
            Ok(d) => {
                let d = d.get(off as usize..).unwrap_or(b"");
                let n = d.len().min(buf.len());
                buf[..n].copy_from_slice(&d[..n]);
                Ok(n)
            }
            Err(e) => Err(dat(e).into()),
        }
    }
    fn len(&self) -> u64 {
        self.size
    }
}
pub fn packed(src: &Source, at: u64, len: u64, size: u64) -> Source {
    Packed::new(src, at, len, size, false)
}
pub fn open_bsa(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 36)?;
    let mut f = Files::new("Bsa");
    if le32(&h, 0) == 0x100 {
        // Morrowind
        let (ho, n) = (le32(&h, 4) as u64, le32(&h, 8) as u64);
        if n * 12 > ho || 12 + ho + n * 8 > s.len() {
            return Err(Error::NotArchive);
        }
        let t = table(&s, 12, ho, 1)?;
        let data = 12 + ho + n * 8;
        f.a.head = h[..12].to_vec();
        let names = t.get(n as usize * 12..).ok_or_else(|| dat("BSA"))?;
        for i in 0..n as usize {
            let (l, o) = (le32(&t, i * 8) as u64, le32(&t, i * 8 + 4) as u64);
            let k = le32(&t, n as usize * 8 + i * 4) as usize;
            f.add(&text(cstr(names.get(k..).unwrap_or(b""))), l, section(&s, data + o, l));
        }
        return f.a.done();
    }
    let v = le32(&h, 4);
    if &h[..4] != b"BSA\0" || !(103..=105).contains(&v) {
        return Err(Error::NotArchive);
    }
    f.a.head = h.clone();
    let (fl, nd, nf) = (le32(&h, 12), le32(&h, 16) as u64, le32(&h, 20) as u64);
    let each = if v == 105 { 24 } else { 16 };
    let dirs = table(&s, le32(&h, 8) as u64, nd, each)?;
    let mut p = le32(&h, 8) as u64 + nd * each;
    let len = nd * 257 + nf * 16 + le32(&h, 28) as u64;
    let t = s.upto(p, len.min(s.len()) as usize)?;
    p = 0;
    let mut recs = vec![];
    for d in dirs.chunks(each as usize) {
        let mut dir = String::new();
        if fl & 1 != 0 {
            let l = *t.get(p as usize).ok_or_else(|| dat("BSA"))? as u64;
            dir = text(cstr(t.get(p as usize + 1..(p + 1 + l) as usize).ok_or_else(|| dat("BSA"))?));
            p += 1 + l;
        }
        for _ in 0..le32(d, 8) {
            let r = t.get(p as usize..p as usize + 16).ok_or_else(|| dat("BSA"))?;
            recs.push((dir.clone(), le32(r, 8), le32(r, 12) as u64, le64(r, 0)));
            p += 16;
        }
    }
    let mut names = t.get(p as usize..).unwrap_or(b"");
    for (dir, size, at, hash) in recs {
        let name = if fl & 2 != 0 {
            let c = cstr(names);
            names = names.get(c.len() + 1..).unwrap_or(b"");
            text(c)
        } else {
            format!("{hash:016x}")
        };
        let zip = (size >> 30 & 1 != 0) != (fl & 4 != 0);
        let (mut at, mut l) = (at, (size & 0x3fffffff) as u64);
        if fl & 0x100 != 0 && v >= 104 {
            // The name once more, before the data.
            let k = 1 + s.get(at, 1)?[0] as u64;
            at += k;
            l = l.saturating_sub(k);
        }
        // Files outside of any folder are kept in one named ".".
        let path = if dir == "." || dir.is_empty() { name } else { format!("{dir}/{name}") };
        if zip {
            let size = le32(&s.get(at, 4)?, 0) as u64;
            let e = f.add(&path, size, Packed::new(&s, at + 4, l.saturating_sub(4), size, v == 105));
            (e.packed, e.method) = (Some(l), if v == 105 { "LZ4" } else { "Deflate" }.into());
            f.raw(section(&s, at, l), 1, &hash.to_le_bytes());
        } else {
            f.add(&path, l, section(&s, at, l));
            f.raw(section(&s, at, l), 0, &hash.to_le_bytes());
        }
    }
    f.a.done()
}
pub fn open_ba2(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 24)?;
    let v = le32(&h, 4);
    if &h[..4] != b"BTDX" {
        return Err(Error::NotArchive);
    }
    let (n, no) = (le32(&h, 12) as u64, le64(&h, 16));
    let mut p = 24 + match v {
        2 => 8,
        3 => 12,
        _ => 0,
    };
    let lz = v == 3 && le32(&s.get(32, 4)?, 0) == 3;
    if n * 24 > s.len() {
        return Err(dat("BA2"));
    }
    let mut names = vec![];
    if no > 0 {
        let mut r = io::BufReader::new(s.reader(no, s.len().saturating_sub(no)));
        for _ in 0..n {
            let mut l = [0; 2];
            r.read_exact(&mut l)?;
            let mut b = vec![0; u16::from_le_bytes(l) as usize];
            r.read_exact(&mut b)?;
            names.push(text(&b));
        }
    }
    let mut f = Files::new("Ba2");
    f.a.head = s.get(0, p as usize)?;
    for i in 0..n as usize {
        let name = names.get(i).cloned().unwrap_or_else(|| format!("{i:06}"));
        if &h[8..12] == b"GNRL" {
            let e = s.get(p, 36)?;
            p += 36;
            let (o, z, l) = (le64(&e, 16), le32(&e, 24) as u64, le32(&e, 28) as u64);
            if z == 0 {
                f.add(&name, l, section(&s, o, l));
            } else {
                let x = f.add(&name, l, Packed::new(&s, o, z, l, lz));
                (x.packed, x.method) = (Some(z), if lz { "LZ4" } else { "Deflate" }.into());
            }
            f.raw(section(&s, o, if z == 0 { l } else { z }), z, &e);
            continue;
        }
        if !matches!(&h[8..12], b"DX10") {
            return unsup("BA2 of this kind");
        }
        // Textures: parts of a DDS file, whose header is made up.
        let e = s.get(p, 24)?;
        p += 24;
        let rec = s.get(p - 24, 24 + e[13] as usize * 24)?;
        let mut v: Vec<Source> = vec![Arc::new(dds(le16(&e, 16) as u32, le16(&e, 18) as u32, e[20], e[21], e[22]))];
        let (mut size, mut packed) = (148, 0);
        for _ in 0..e[13] {
            let c = s.get(p, 24)?;
            p += 24;
            let (o, z, l) = (le64(&c, 0), le32(&c, 8) as u64, le32(&c, 12) as u64);
            v.push(if z == 0 { section(&s, o, l) } else { Packed::new(&s, o, z, l, lz) });
            size += l;
            packed += if z == 0 { l } else { z };
        }
        f.add(&name, size, Concat::new(v)).packed = Some(packed);
        f.raw(s.clone(), 0, &rec);
    }
    f.a.done()
}
pub(crate) fn dds(h: u32, w: u32, mips: u8, format: u8, cube: u8) -> Vec<u8> {
    let mut b = b"DDS ".to_vec();
    let cube = cube & 1 != 0;
    for x in [124u32, 0x0a1007, h, w, 0, 1, mips as u32] {
        b.extend(x.to_le_bytes());
    }
    b.extend([0; 44]);
    b.extend(32u32.to_le_bytes());
    b.extend(4u32.to_le_bytes());
    b.extend(b"DX10");
    b.extend([0; 20]);
    for x in [0x401008, if cube { 0xfe00 } else { 0 }, 0, 0, 0, format as u32, 3, if cube { 4 } else { 0 }, 1, 0u32] {
        b.extend(x.to_le_bytes());
    }
    b
}
