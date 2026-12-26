//! Rockstar's archives: RPF0, 2, 3, 4, 6, 7, 8 and 9, and IMG 1 and 3.
//!
//! Resources come out the way the modding tools of each game expect them:
//! RPF7 as RSC7 files, RPF8 and RPF9 as unpacked RSC8 files, older ones as
//! they are stored. Layouts follow rpf-archive (Unlicense), vicerpf (MIT) and
//! the notes of Swage. Each table is parsed into plain records first, so a
//! writer can later start from the same ones.
use super::games::Files;
use super::keys::{self, joaat, Aes, Ecb, Game, Ng, NgKey, Plain, Tfit};
use crate::arc::*;
use crate::arc_basics;
use crate::codec::{deflate::Inflate, msft::Lzx, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
enum Pack {
    Stored,
    /// Raw deflate.
    Deflate,
    /// Packed or not packed: sizes that are equal do not tell.
    Maybe,
    /// By the first bytes: zstd, zlib, LZX or raw deflate.
    Auto,
    Lzx(u32),
    Rdr2(Entry8),
    Gta6(usize),
}
struct Rec {
    src: Source,
    size: u64,
    pack: Pack,
}
struct Rpf {
    kind: &'static str,
    items: Vec<Entry>,
    recs: Vec<Option<Rec>>,
    props: Vec<(String, String)>,
    tfit: Option<Arc<Tfit>>,
    nine: Option<Nine>,
    raw: HashMap<usize, Raw>,
}
/// Version of an archive, and its files as they are stored.
pub(super) fn stored(a: &dyn Archive) -> Option<(&'static str, &HashMap<usize, Raw>)> {
    a.as_any().downcast_ref::<Rpf>().map(|r| (r.kind, &r.raw))
}
impl Archive for Rpf {
    arc_basics!("Rpf");
    fn info(&self) -> Vec<(String, String)> {
        let mut p = vec![("Version".into(), self.kind.into())];
        p.extend(self.props.clone());
        p
    }
    fn source(&self, i: usize) -> Option<Source> {
        self.recs[i].as_ref().filter(|r| matches!(r.pack, Pack::Stored)).map(|r| r.src.clone())
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some(r) = &self.recs[i] else { return Ok(Box::new(io::empty())) };
        let raw = |skip: u64| ByteIn::new(Box::new(r.src.reader(skip, r.src.len().saturating_sub(skip))) as Rd);
        let whole = |s: Rd| -> Result<Rd> { Ok(Box::new(Exact { r: s, left: r.size })) };
        match &r.pack {
            Pack::Stored => whole(Box::new(r.src.reader(0, r.src.len()))),
            Pack::Deflate => whole(Box::new(Inflate::new(raw(0), false))),
            Pack::Maybe => {
                check_mem(r.size)?;
                let mut o = vec![];
                let ok = Inflate::new(raw(0), false).take(r.size + 1).read_to_end(&mut o).is_ok();
                if ok && o.len() as u64 == r.size { Ok(Box::new(io::Cursor::new(o))) } else { whole(Box::new(r.src.reader(0, r.src.len()))) }
            }
            Pack::Auto => {
                let h = r.src.upto(0, 4)?;
                match h[..] {
                    [a, 0xb5, 0x2f, 0xfd] if a & 0xf0 == 0x20 => whole(Box::new(ZstdDecoder::new(raw(0)))),
                    [0x0f, 0xf5, 0x12, 0xf1] => whole(Box::new(XLzx::new(&r.src, 8, 17, r.size)?)),
                    [0x78, b, ..] if (0x7800 + b as u32) % 31 == 0 => whole(Box::new(Inflate::new(raw(2), false))),
                    _ => whole(Box::new(Inflate::new(raw(0), false))),
                }
            }
            Pack::Lzx(bits) => whole(Box::new(XLzx::new(&r.src, 0, *bits, r.size)?)),
            Pack::Rdr2(e) => Ok(Box::new(io::Cursor::new(e.unpack(&r.src, self.tfit.as_deref())?))),
            Pack::Gta6(k) => Ok(Box::new(io::Cursor::new(self.nine.as_ref().ok_or_else(|| dat("RPF9"))?.unpack(*k)?))),
        }
    }
}
/// LZX as the Xbox 360 stores it: 32 KB pieces, each with its packed size.
struct XLzx {
    src: Source,
    at: u64,
    d: Lzx,
    keep: bool,
    left: u64,
    out: io::Cursor<Vec<u8>>,
}
impl XLzx {
    fn new(src: &Source, at: u64, bits: u32, size: u64) -> Result<Self> {
        Ok(XLzx { src: src.clone(), at, d: Lzx::new(bits, false)?, keep: false, left: size, out: Default::default() })
    }
}
impl Read for XLzx {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.out.read(b)?;
        if n > 0 || b.is_empty() || self.left == 0 {
            return Ok(n);
        }
        let h = self.src.upto(self.at, 5)?;
        let (size, len) = match h[..] {
            [0xff, a, b, c, d] => {
                self.at += 5;
                (u16::from_be_bytes([a, b]) as usize, u16::from_be_bytes([c, d]))
            }
            [a, b, ..] => {
                self.at += 2;
                (32768.min(self.left) as usize, u16::from_be_bytes([a, b]))
            }
            _ => return Err(io::ErrorKind::UnexpectedEof.into()),
        };
        if len == 0 || size == 0 || size > 32768 {
            return Err(bad("LZX"));
        }
        let d = self.src.get(self.at, len as usize)?;
        self.at += len as u64;
        self.out = io::Cursor::new(self.d.chunk(&d, size, self.keep)?);
        self.keep = true;
        self.left = self.left.saturating_sub(size as u64);
        self.out.read(b)
    }
}

// ------------------------------------------------------------ collecting

/// Gathers entries, keeping every path once.
struct Build {
    f: Files,
    recs: Vec<Option<Rec>>,
    raw: HashMap<usize, Raw>,
}
impl Build {
    /// Keeps the last file's record and stored form: 1 packed, 2 a resource.
    fn keep(&mut self, code: u64, x: &[u32]) {
        let i = self.recs.len() - 1;
        if let Some(Some(r)) = self.recs.last() {
            self.raw.insert(i, Raw { src: r.src.clone(), size: r.size, code, x: x.iter().flat_map(|x| x.to_le_bytes()).collect() });
        }
    }
    fn new() -> Self {
        Build { f: Files::new("Rpf"), recs: vec![], raw: HashMap::new() }
    }
    fn file(&mut self, path: &str, size: u64, src: Source, packed: u64, pack: Pack) -> &mut Entry {
        self.recs.push(Some(Rec { src, size, pack }));
        let m = match &self.recs.last().unwrap().as_ref().unwrap().pack {
            Pack::Stored | Pack::Maybe => "",
            Pack::Deflate => "Deflate",
            Pack::Auto => "",
            Pack::Lzx(_) => "LZX",
            Pack::Rdr2(e) => ["", "Deflate", "Oodle"].get(e.packer() as usize).copied().unwrap_or("?"),
            Pack::Gta6(_) => "Deflate",
        };
        let e = self.f.add(path, size, Arc::new(vec![]));
        e.packed = Some(packed);
        e.method = m.into();
        e
    }
    fn dir(&mut self, path: String) {
        self.f.a.add(Entry::dir(path), None);
        self.recs.push(None);
    }
    fn done(self, kind: &'static str, props: Vec<(String, String)>) -> Rpf {
        Rpf { kind, items: self.f.a.items, recs: self.recs, props, tfit: None, nine: None, raw: self.raw }
    }
}
/// What every version with folders boils down to.
struct Node {
    name: String,
    /// First child and number of children.
    dir: Option<(u32, u32)>,
}
/// Paths of all nodes under the first one; each node is used once.
fn walk(n: &[Node], mut f: impl FnMut(usize, String) -> Result<()>) -> Result<()> {
    let mut seen = vec![false; n.len()];
    let Some(Node { dir: Some(root), .. }) = n.first() else { return Err(dat("the archive has no root folder")) };
    seen[0] = true;
    let mut todo = vec![(root.0, root.1, String::new(), 0)];
    while let Some((at, count, path, depth)) = todo.pop() {
        for i in at as usize..(at as usize).saturating_add(count as usize).min(n.len()) {
            if std::mem::replace(&mut seen[i], true) || depth > 60 {
                return Err(dat("folders form a loop"));
            }
            let name = n[i].name.replace(['/', '\\'], "_");
            let p = if path.is_empty() { name } else { format!("{path}/{name}") };
            if p.len() > 4096 {
                return Err(dat("path too long"));
            }
            if let Some((a, c)) = n[i].dir {
                todo.push((a, c, p.clone(), depth + 1));
            }
            f(i, p)?;
        }
    }
    Ok(())
}
fn table(s: &Source, at: u64, n: u64, each: u64) -> Result<Vec<u8>> {
    let l = n.checked_mul(each).filter(|l| *l <= s.len()).ok_or_else(|| dat("the table does not fit in the archive"))?;
    Ok(s.get(at, l as usize)?)
}
fn name_at(names: &[u8], at: usize) -> String {
    let b = cstr(names.get(at..).unwrap_or(b""));
    text(&b[..b.len().min(512)])
}
/// Part of the archive; shorter if the archive ends before it.
fn part(s: &Source, at: u64, len: u64) -> Source {
    section(s, at, len.min(s.len().saturating_sub(at)))
}
/// Finds the AES key whose decryption of the first block passes `ok`.
fn rage_key(o: &OpenOpts, first: &[u8], times: u32, ok: impl Fn(&[u8]) -> bool) -> Result<Arc<dyn Ecb>> {
    keys::find(o, Game::Rage, |p| {
        keys::rage(&keys::secrets(p, Game::Rage)).into_iter().find_map(|k| {
            let c = Aes::new(k, times).ok()?;
            let mut b = first.to_vec();
            c.all(&mut b);
            ok(&b).then(|| Arc::new(c) as Arc<dyn Ecb>)
        })
    })
}

// ------------------------------------------- names for archives of hashes

/// Lists of names, one a line (plain or .zst), in the `names` folders.
/// Only those that are wanted are kept.
pub(crate) fn find_names(files: &[&str], extra: Option<std::path::PathBuf>, mut hit: impl FnMut(&str)) {
    let mut v: Vec<_> = keys::dirs("names").iter().flat_map(|d| files.iter().flat_map(move |f| [d.join(f), d.join(format!("{f}.zst"))])).collect();
    v.extend(extra);
    for p in v {
        let Ok(s) = FileSource::open(&p) else { continue };
        let r: Rd = if p.extension().is_some_and(|x| x == "zst") { Box::new(ZstdDecoder::new(ByteIn::new(Box::new(s.reader(0, s.len()))))) } else { Box::new(s.reader(0, s.len())) };
        let mut r = io::BufReader::with_capacity(1 << 16, r.take(1 << 30));
        let mut l = vec![];
        while io::BufRead::read_until(&mut r, b'\n', &mut l).is_ok_and(|n| n > 0) {
            let t = l.split(|b| matches!(b, b'\t' | b'\r' | b'\n')).next().unwrap_or(b"");
            if t.len() <= 512 && !t.is_empty() {
                hit(&String::from_utf8_lossy(t));
            }
            l.clear();
        }
    }
}
/// Names of 32-bit hashes. Also tried without the last extension.
fn names32(want: impl Iterator<Item = u32>) -> HashMap<u32, String> {
    let mut m: HashMap<u32, String> = want.map(|h| (h, String::new())).collect();
    if m.is_empty() || keys::dirs("names").is_empty() {
        return m;
    }
    find_names(&["rdr2.txt", "rdr1.txt", "rage.txt"], None, |n| {
        let n = n.to_lowercase().replace('\\', "/");
        for n in [Some(&n[..]), n.rsplit_once('.').map(|x| x.0)].into_iter().flatten() {
            if let Some(x) = m.get_mut(&joaat(n.as_bytes())) {
                if x.is_empty() {
                    *x = n.into();
                }
            }
        }
    });
    m
}

// ----------------------------------------------------- RPF 0, 2, 3, 4, IMG

pub fn is_old(h: &[u8]) -> bool {
    h.len() > 24 && matches!(&h[..4], b"RPF0" | b"RPF2" | b"RPF3" | b"RPF4") || le32(h, 0) == 0xa94e_2a52
}
pub fn open_old(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 24)?;
    if h.len() < 24 || !is_old(&[&h[..], &[0]].concat()) {
        return Err(Error::NotArchive);
    }
    if le32(&h, 0) == 0xa94e_2a52 {
        return img3(s, h, None);
    }
    let v = h[3] - b'0';
    let (toc, n) = (le32(&h, 4) as u64, le32(&h, 8) as u64);
    if n == 0 || n * 16 > toc {
        return Err(dat("RPF header"));
    }
    let mut t = table(&s, 0x800, toc, 1)?;
    let mut props = vec![];
    let mut key = None;
    if v > 0 && le32(&h, 16) != 0 {
        let k = rage_key(o, &t[..16], 16, |b| le32(b, 8) >> 31 == 1 && (le32(b, 8) & 0x7fff_ffff) as u64 + (le32(b, 12) & 0x3fff_ffff) as u64 <= n)?;
        // Entries and names are two streams.
        let (a, b) = t.split_at_mut(n as usize * 16);
        k.all(a);
        k.all(b);
        props.push(("Encryption".into(), "AES-256 (table)".into()));
        key = Some(k);
    }
    // GTA IV's game.rpf also encrypts its files.
    let files = key.filter(|_| v == 2 && le32(&h, 20) != 0);
    let (e, names) = t.split_at(n as usize * 16);
    let e: Vec<[u32; 4]> = e.chunks(16).map(|e| std::array::from_fn(|i| le32(e, i * 4))).collect();
    let hash = if v == 3 { names32(e.iter().map(|e| e[0])) } else { HashMap::new() };
    let nodes: Vec<Node> = e
        .iter()
        .map(|e| {
            let dir = if v == 0 { (e[0] >> 31 != 0).then_some((e[1], e[2])) } else { (e[2] >> 31 != 0).then_some((e[2] & 0x7fff_ffff, e[3] & 0x3fff_ffff)) };
            let name = match hash.get(&e[0]) {
                Some(n) if !n.is_empty() => n.clone(),
                Some(_) => format!("{:08X}", e[0]),
                None => name_at(names, (e[0] & if v == 0 { 0x7fff_ffff } else { !0 }) as usize),
            };
            Node { name, dir }
        })
        .collect();
    let shift = if v == 4 { 3 } else { 0 };
    let mut b = Build::new();
    walk(&nodes, |i, p| {
        let e = e[i];
        if nodes[i].dir.is_some() {
            b.dir(p);
            return Ok(());
        }
        let (at, len, size, pack) = if v == 0 {
            (e[1] as u64, e[2] as u64, e[3] as u64, if e[2] != e[3] { Pack::Deflate } else { Pack::Stored })
        } else if e[3] >> 31 != 0 {
            (((e[2] & 0x7fff_ff00) as u64) << shift, e[1] as u64, e[1] as u64, Pack::Stored)
        } else {
            let packed = e[3] >> 30 & 1 != 0;
            let l = (e[3] & 0x3fff_ffff) as u64;
            (((e[2] & 0x7fff_ffff) as u64) << shift, if packed { l } else { e[1] as u64 }, e[1] as u64, if packed { Pack::Deflate } else { Pack::Stored })
        };
        let mut src = part(&s, at, len);
        if let Some(k) = &files {
            src = Arc::new(Plain { src, key: k.clone() });
        }
        let code = if matches!(pack, Pack::Deflate) { 1 } else if v > 0 && e[3] >> 31 != 0 { 2 } else { 0 };
        b.file(&p, size, src, len, pack).encrypted = files.is_some();
        b.keep(code, &e);
        Ok(())
    })?;
    Ok(Box::new(b.done(["RPF0", "", "RPF2", "RPF3", "RPF4"][v as usize], props)))
}
fn img3(s: Source, mut h: Vec<u8>, key: Option<Arc<dyn Ecb>>) -> Result<Box<dyn Archive>> {
    if let Some(k) = &key {
        k.all(&mut h[..16]);
    }
    let (n, len) = (le32(&h, 8) as u64, le32(&h, 12) as u64);
    let each = le16(&h, 16).max(16) as u64;
    if le32(&h, 0) != 0xa94e_2a52 || n * each > len {
        return Err(Error::NotArchive);
    }
    let mut t = table(&s, 20, len, 1)?;
    if let Some(k) = &key {
        let (a, b) = t.split_at_mut((n * each) as usize);
        k.all(a);
        k.all(b);
    }
    let (e, names) = t.split_at((n * each) as usize);
    let mut names = names.split(|b| *b == 0);
    let mut b = Build::new();
    for e in e.chunks(each as usize) {
        let l = ((le16(e, 12) as u64) << 11).saturating_sub((le16(e, 14) & 0x7ff) as u64);
        let name = names.next().ok_or_else(|| dat("IMG3 names"))?;
        b.file(&text(&name[..name.len().min(512)]), l, part(&s, (le32(e, 8) as u64) << 11, l), l, Pack::Stored);
        b.keep(0, &[le32(e, 0), le32(e, 4), le32(&h, 4), le16(&h, 18) as u32]);
    }
    let props = if key.is_some() { vec![("Encryption".into(), "AES-256 (table)".into())] } else { vec![] };
    Ok(Box::new(b.done("IMG3", props)))
}
/// .img files whose beginning says nothing: GTA III's and Vice City's, which
/// have their table in a .dir file, and GTA IV's encrypted ones.
pub fn open_img(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let stem = &o.name[..o.name.len().saturating_sub(4)];
    let d = ["dir", "DIR"].iter().find_map(|x| (o.volumes)(&format!("{stem}.{x}")));
    if let Some(d) = d.filter(|d| d.len() > 0 && d.len() % 32 == 0 && d.len() < 64 << 20) {
        let t = d.get(0, d.len() as usize)?;
        let ok = t.chunks(32).all(|e| (le32(e, 0) as u64 + le32(e, 4) as u64) << 11 <= s.len() && e[8] > 32);
        if ok {
            let mut b = Build::new();
            for e in t.chunks(32) {
                let l = (le32(e, 4) as u64) << 11;
                b.file(&text(cstr(&e[8..32])), l, part(&s, (le32(e, 0) as u64) << 11, l), l, Pack::Stored);
            }
            return Ok(Box::new(b.done("IMG1", vec![])));
        }
    }
    let h = s.upto(0, 24)?;
    // Only look; an unknown .img is no reason to ask for a key.
    let quiet = OpenOpts { password: Arc::new(|| None), ..o.clone() };
    if h.len() < 24 || le16(&h, 16) != 16 {
        return Err(Error::NotArchive);
    }
    let k = rage_key(&quiet, &h[..16], 16, |b| le32(b, 0) == 0xa94e_2a52).map_err(|_| Error::NotArchive)?;
    img3(s, h, Some(k))
}

// -------------------------------------------- RPF6: Red Dead Redemption

pub fn is_rpf6(h: &[u8]) -> bool {
    h.starts_with(b"RPF6")
}
pub fn open_rpf6(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    if !is_rpf6(&h) {
        return Err(Error::NotArchive);
    }
    let (n, dbg, tag) = (be32(&h, 4) as u64, be32(&h, 8) as u64 * 8, be32(&h, 12));
    if n == 0 {
        return Err(dat("RPF6 header"));
    }
    let mut t = table(&s, 16, (n * 20).next_multiple_of(16), 1)?;
    let mut d = if dbg > 0 && dbg < s.len() { table(&s, dbg, s.len() - dbg, 1).unwrap_or_default() } else { vec![] };
    let mut props = vec![];
    if tag != 0 {
        let k = rage_key(o, &t[..16], 16, |b| be32(b, 8) >> 31 == 1 && (be32(b, 8) & 0x7fff_ffff) as u64 + (be32(b, 12) & 0x3fff_ffff) as u64 <= n)?;
        k.all(&mut t);
        k.all(&mut d);
        props.push(("Encryption".into(), "AES-256 (table)".into()));
    }
    let e: Vec<[u32; 5]> = t.chunks_exact(20).take(n as usize).map(|e| std::array::from_fn(|i| be32(e, i * 4))).collect();
    let (de, names) = d.split_at_checked(n as usize * 8).unwrap_or((b"", b""));
    let hash = if names.is_empty() { names32(e.iter().map(|e| e[0])) } else { HashMap::new() };
    let nodes: Vec<Node> = e
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut name = if names.is_empty() { hash.get(&e[0]).cloned().unwrap_or_default() } else { name_at(names, be32(de, i * 8) as usize) };
            if name.is_empty() {
                name = format!("{:08X}", e[0]);
            }
            Node { name, dir: (e[2] >> 31 != 0).then_some((e[2] & 0x7fff_ffff, e[3] & 0x3fff_ffff)) }
        })
        .collect();
    let mut b = Build::new();
    walk(&nodes, |i, p| {
        let e = e[i];
        if nodes[i].dir.is_some() {
            b.dir(p);
            return Ok(());
        }
        let len = (e[1] & 0x7fff_ffff) as u64;
        let time = if names.is_empty() { 0 } else { be32(de, i * 8 + 4) };
        let x = if e[3] >> 31 != 0 {
            b.file(&p, len, part(&s, ((e[2] & 0x7fff_ff00) as u64) << 3, len), len, Pack::Stored)
        } else {
            let packed = e[3] >> 30 & 1 != 0;
            let size = if packed { (e[3] & 0x3fff_ffff) as u64 } else { len };
            b.file(&p, size, part(&s, ((e[2] & 0x7fff_ffff) as u64) << 3, len), len, if packed { Pack::Auto } else { Pack::Stored })
        };
        if time != 0 {
            x.mtime = Some(from_unix(time as i64 + 12_591_158_400 - 11_644_473_600, 0));
        }
        b.keep(if e[3] >> 31 != 0 { 2 } else { (e[3] >> 30 & 1) as u64 }, &[&e[..], &[time]].concat());
        Ok(())
    })?;
    Ok(Box::new(b.done("RPF6", props)))
}

// ----------------------------------------------------- RPF7: GTA V

pub fn is_rpf7(h: &[u8]) -> bool {
    h.starts_with(b"7FPR") || h.starts_with(b"RPF7")
}
const NG: u32 = 0x0fef_ffff;
enum Lock {
    Open,
    Aes(Arc<dyn Ecb>),
    Ng(Arc<Ng>),
}
pub fn open_rpf7(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    if !is_rpf7(&h) {
        return Err(Error::NotArchive);
    }
    // The old consoles wrote it the other way round.
    let be = h[0] == b'R';
    let w = |b: &[u8], i: usize| if be { be32(b, i) } else { le32(b, i) };
    let (n, nl, tag) = (w(&h, 4) as u64, w(&h, 8), w(&h, 12));
    let (names_len, shift, lzx) = ((nl & 0xfff_ffff) as u64, nl >> 28 & 7, nl >> 31 != 0);
    if n == 0 {
        return Err(dat("RPF7 header"));
    }
    let mut t = table(&s, 16, n * 16 + names_len, 1)?;
    let root = |b: &[u8]| (if be { be64(b, 0) } else { le64(b, 0) }) >> 40 & 0x7f_ffff == 0x7f_ffff && w(b, 8) as u64 + w(b, 12) as u64 <= n;
    let (a, b) = t.split_at_mut((n * 16) as usize);
    let (lock, how) = match tag & 0xfff_ffff {
        _ if matches!(tag, 0 | 0x4e45_504f | 0x5058_4643) => (Lock::Open, ""),
        NG => {
            let first: [u8; 16] = a[..16].try_into().unwrap();
            let try_key = |ng: &Arc<Ng>, i: usize| {
                let mut x = first;
                NgKey(ng.clone(), i).block(&mut x);
                root(&x)
            };
            let (ng, i) = keys::find(o, Game::Rage, |p| {
                let sec = keys::secrets(p, Game::Rage);
                let ng = keys::rage(&sec).into_iter().find_map(|k| Ng::new(k).ok())?;
                // The key goes by name and size, which may have been changed since.
                let i = Ng::index(&o.name, s.len() as u32);
                let i = std::iter::once(i).chain(0..101).find(|i| try_key(&ng, *i))?;
                Some((ng, i))
            })?;
            let k = NgKey(ng.clone(), i);
            k.all(a);
            k.all(b);
            (Lock::Ng(ng), "NG")
        }
        0xfff_fff7..=0xfff_fff9 => {
            let k = rage_key(o, &a[..16], 1, root)?;
            k.all(a);
            k.all(b);
            (Lock::Aes(k), "AES-256")
        }
        x => return unsup(format!("RPF7 encryption {x:07X}")),
    };
    let e: Vec<(u64, u32, u32)> = a.chunks(16).map(|e| (if be { be64(e, 0) } else { le64(e, 0) }, w(e, 8), w(e, 12))).collect();
    let nodes: Vec<Node> = e
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut name = name_at(b, ((e.0 & 0xffff) as usize) << shift);
            let dir = (e.0 >> 40 & 0x7f_ffff == 0x7f_ffff && e.0 >> 63 == 0).then_some((e.1, e.2));
            if name.is_empty() && i > 0 {
                name = format!("unnamed_{i}");
            }
            Node { name, dir }
        })
        .collect();
    let mut out = Build::new();
    walk(&nodes, |i, p| {
        let (q, x, y) = e[i];
        if nodes[i].dir.is_some() {
            out.dir(p);
            return Ok(());
        }
        let name = &nodes[i].name;
        let (mut len, mut at) = (q >> 16 & 0xff_ffff, (q >> 40 & 0x7f_ffff) << 9);
        let open = |src: Source, k: u64| -> (Source, bool) {
            match &lock {
                Lock::Open => (src, false),
                Lock::Aes(a) => (Arc::new(Plain { src, key: a.clone() }), true),
                Lock::Ng(n) => (Arc::new(Plain { src, key: Arc::new(NgKey(n.clone(), Ng::index(name, k as u32))) }), true),
            }
        };
        if q >> 63 != 0 {
            if len == 0xff_ffff {
                // Too big for the field: the size is spread over the file's own header.
                let h = s.get(at, 16)?;
                len = u32::from_le_bytes([h[7], h[14], h[5], h[2]]) as u64;
            }
            let body = len.saturating_sub(16);
            let mut src = part(&s, at + 16, body);
            let mut enc = false;
            let l = name.to_lowercase();
            if l.len() > 4 && l.ends_with("sc") && l.as_bytes()[l.len() - 4] == b'.' {
                (src, enc) = open(src, len);
            }
            let mut h = b"RSC7".to_vec();
            for v in [(x >> 28) << 4 | y >> 28, x, y] {
                h.extend(v.to_le_bytes());
            }
            let l = src.len() + 16;
            out.file(&p, body + 16, Concat::new(vec![Arc::new(h), src]), l, Pack::Stored).encrypted = enc;
            if !be {
                out.keep(2, &[x, y]);
            }
            return Ok(());
        }
        let size = x as u64;
        let packed = len != 0;
        if !packed {
            len = size;
        }
        if at > s.len() {
            at = s.len();
        }
        let (src, enc) = if y != 0 { open(part(&s, at, len), size) } else { (part(&s, at, len), false) };
        let pack = match (packed, lzx) {
            (false, _) => Pack::Stored,
            (_, true) => Pack::Lzx(16),
            _ if len == size => Pack::Maybe,
            _ => Pack::Deflate,
        };
        out.file(&p, size, src, len, pack).encrypted = enc;
        if !lzx {
            out.keep(packed as u64, &[x, y]);
        }
        Ok(())
    })?;
    let mut props = vec![];
    if !how.is_empty() {
        props.push(("Encryption".into(), how.into()));
    }
    Ok(Box::new(out.done("RPF7", props)))
}

// ------------------------------------- RPF8: Red Dead Redemption 2

pub fn is_rpf8(h: &[u8]) -> bool {
    h.starts_with(b"8FPR")
}
#[derive(Clone, Copy)]
struct Entry8(u64, u64, u64);
impl Entry8 {
    fn tag(&self) -> u8 {
        (self.0 >> 40) as u8
    }
    fn resource(&self) -> bool {
        self.0 >> 56 & 1 != 0
    }
    fn len(&self) -> u64 {
        (self.1 & 0xfff_ffff) << 4
    }
    fn at(&self) -> u64 {
        (self.1 >> 28 & 0x7fff_ffff) << 4
    }
    fn packer(&self) -> u8 {
        (self.1 >> 59) as u8
    }
    fn body(&self) -> u64 {
        if self.resource() { (self.2 & 0xffff_fff0) + (self.2 >> 32 & 0xffff_fff0) } else { self.2 }
    }
    fn size(&self) -> u64 {
        self.body().saturating_add(if self.resource() { 16 } else { 0 })
    }
    fn ext(&self) -> &'static str {
        const A: [&str; 14] = ["rpf", "ymf", "ydr", "yft", "ydd", "ytd", "ybn", "ybd", "ypd", "ybs", "ysd", "ymt", "ysc", "ycs"];
        const B: [&str; 24] = ["mrf", "cut", "gfx", "ycd", "yld", "ypmd", "ypm", "yed", "ypt", "ymap", "ytyp", "ych", "yldb", "yjd", "yad", "ynv", "yhn", "ypl", "ynd", "yvr", "ywr", "ynh", "yfd", "yas"];
        let i = (self.0 >> 48) as u8 as usize;
        A.get(i).or_else(|| B.get(i.wrapping_sub(64))).copied().unwrap_or("bin")
    }
    fn unpack(&self, s: &Source, t: Option<&Tfit>) -> Result<Vec<u8>> {
        let size = self.body();
        check_mem(self.size().saturating_add(s.len()))?;
        let mut d = s.get(0, s.len() as usize)?;
        if self.0 >> 57 & 1 != 0 {
            let n = d.len().checked_sub(256).ok_or_else(|| dat("RPF8"))?;
            d.truncate(n); // a signature
        }
        if self.resource() {
            d.drain(..16.min(d.len()));
        }
        if self.tag() != 255 {
            let step = match (self.resource(), self.packer() != 0) {
                (true, true) => 0x80000,
                (true, false) => size as usize,
                (false, true) => 0x2000,
                _ => 0x1000,
            };
            let r = ranges8((self.0 >> 32) as u8, d.len(), step);
            t.ok_or(Error::PasswordNeeded)?.decrypt(self.tag(), &mut d, &r)?;
        }
        let mut o = vec![];
        if self.resource() {
            o.extend(b"RSC8");
            for v in [(self.2 as u32 & 15) << 4 | (self.2 >> 32) as u32 & 15 | 0x1f00, self.2 as u32, (self.2 >> 32) as u32] {
                o.extend(v.to_le_bytes());
            }
        }
        match self.packer() {
            0 => o.extend(d.get(..size as usize).ok_or_else(|| dat("RPF8"))?),
            1 => {
                let n = o.len();
                Inflate::new(ByteIn::new(Box::new(io::Cursor::new(d))), false).take(size).read_to_end(&mut o)?;
                if (o.len() - n) as u64 != size {
                    return Err(dat("the file ends early"));
                }
            }
            2 => o.extend(oodle(&d, size as usize)?),
            x => return unsup(format!("RPF8 compressor {x}")),
        }
        Ok(o)
    }
}
/// The encrypted parts of a file: its head, a piece of every stride, its tail.
fn ranges8(c: u8, size: usize, step: usize) -> Vec<(usize, usize)> {
    let head = if c & 3 == 0 { 0 } else { 0x400 << ((c & 3) * 2) };
    let l = c >> 2 & 7;
    let (len, stride) = if l == 0 { (0, 0) } else { (0x400 << l, ((c >> 5) as usize + 1) << 16) };
    let tail = size.saturating_sub(0x400);
    let mut v = vec![];
    let mut at = head.min(size);
    if at > 0 {
        v.push((0, at));
    }
    if head < tail {
        if stride != 0 {
            if stride == step && tail < stride && stride < size {
                at = stride;
            } else {
                let mut b = if at != 0 { stride } else { 0 };
                while b + len <= tail {
                    let (x, y) = (b.max(at), (b + len).min(size));
                    if x < y {
                        v.push((x, y));
                        at = y;
                    }
                    b += stride;
                }
            }
        }
        if tail.max(at) < size {
            v.push((tail.max(at), size));
        }
    }
    v
}
/// Oodle's Kraken, Mermaid, Selkie, Leviathan, LZNA, BitKnit and LZB16.
pub fn oodle(d: &[u8], size: usize) -> Result<Vec<u8>> {
    // The strongest of them stores 256 KB of one byte in a few bytes.
    if size > d.len().saturating_mul(1 << 17) {
        return data("Oodle");
    }
    check_mem(size as u64)?;
    let run = |size: usize| {
        super::calm(|| {
            let mut o = vec![0; size];
            match r7z_ooz::Extractor::new().read_from_slice(d, &mut o) {
                Ok(n) if n == size => Ok(o),
                _ => data("Oodle"),
            }
        })
    };
    if size > d.len().saturating_mul(64) {
        // An unlikely size: see that the data goes on before making room for
        // more. Whole blocks of 256 KB can be unpacked on their own.
        let mut n = 64 << 20;
        while n < size {
            run(n)?;
            n *= 4;
        }
    }
    run(size)
}
pub fn open_rpf8(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    if !is_rpf8(&h) {
        return Err(Error::NotArchive);
    }
    let (n, tag, platform) = (le32(&h, 4) as u64, le16(&h, 12), h[14]);
    let first = table(&s, 0x110, n, 24)?;
    let mut t = first.clone();
    let parse = |t: &[u8]| -> Option<Vec<Entry8>> {
        let e: Vec<_> = t.chunks(24).map(|e| Entry8(le64(e, 0), le64(e, 8), le64(e, 16))).collect();
        e.iter().all(|e| e.at() + e.len() <= s.len()).then_some(e)
    };
    let mut tfit = None;
    if tag != 255 && platform != b'y' {
        return unsup("console versions of Red Dead Redemption 2 are encrypted with keys of their own");
    }
    let locate = || {
        keys::find(o, Game::Rdr2, |p| {
            let k = Tfit::new(&keys::secrets(p, Game::Rdr2))?;
            if tag != 255 {
                let mut t = first.clone();
                let all = t.len();
                k.decrypt(tag as u8, &mut t, &[(0, all)]).ok()?;
                parse(&t)?;
            }
            Some(Arc::new(k))
        })
    };
    let mut props = vec![];
    if tag != 255 {
        let k = locate()?;
        let all = t.len();
        k.decrypt(tag as u8, &mut t, &[(0, all)])?;
        props.push(("Encryption".into(), "TFIT2".into()));
        tfit = Some(k);
    }
    let e = parse(&t).ok_or_else(|| dat("RPF8 table"))?;
    if tfit.is_none() && e.iter().any(|e| e.tag() != 255) {
        tfit = locate().ok();
    }
    let names = names32(e.iter().map(|e| e.0 as u32));
    let mut b = Build::new();
    for e in &e {
        let (hash, x) = (e.0 as u32, (e.0 >> 48) as u8);
        let name = match names.get(&hash).filter(|n| !n.is_empty()) {
            Some(n) if x == 255 || n.ends_with(&format!(".{}", e.ext())) => n.clone(),
            Some(n) => format!("{n}.{}", e.ext()),
            None => format!("{hash:08X}.{}", e.ext()),
        };
        let src = section(&s, e.at(), e.len());
        let plain = e.tag() == 255 && e.packer() == 0 && !e.resource() && e.0 >> 57 & 1 == 0 && e.size() <= e.len();
        let r = if plain { b.file(&name, e.size(), section(&s, e.at(), e.size()), e.len(), Pack::Stored) } else { b.file(&name, e.size(), src, e.len(), Pack::Rdr2(*e)) };
        r.encrypted = e.tag() != 255;
    }
    let mut a = b.done("RPF8", props);
    a.tfit = tfit;
    Ok(Box::new(a))
}

// ----------------------------------------------------- RPF9: GTA VI

pub fn is_rpf9(h: &[u8]) -> bool {
    h.starts_with(b"9FPR")
}
struct Ours(Source);
impl r7z_rpf9::rpf::Source for Ours {
    fn read_at(&self, off: u64, len: usize) -> anyhow::Result<Vec<u8>> {
        Ok(self.0.get(off, len)?)
    }
}
struct Nine {
    exe: Arc<r7z_rpf9::exe::Exe>,
    a: r7z_rpf9::rpf::Archive,
    /// The size words of a resource, which its loose file starts with.
    heads: Vec<Option<[u8; 16]>>,
}
fn theirs<T>(r: anyhow::Result<T>) -> Result<T> {
    r.map_err(|e| Error::Data(format!("{e:#}")))
}
impl Nine {
    fn unpack(&self, i: usize) -> Result<Vec<u8>> {
        let e = &self.a.entries[i];
        check_mem(e.size.saturating_add(e.stored).saturating_add(e.size))?;
        let d = super::calm(|| theirs(self.a.read(&self.exe, e)))?;
        Ok(match &self.heads[i] {
            Some(h) => [&h[..], &d].concat(),
            None => d,
        })
    }
}
type Exe9 = Arc<r7z_rpf9::exe::Exe>;
static EXES: std::sync::Mutex<Vec<(std::path::PathBuf, u64, Exe9)>> = std::sync::Mutex::new(vec![]);
fn exe9(p: &std::path::Path) -> Option<Exe9> {
    let len = p.metadata().ok()?.len();
    let mut c = EXES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = c.iter().find(|x| x.0 == p && x.1 == len) {
        return Some(x.2.clone());
    }
    check_mem(len).ok()?;
    let e = Arc::new(super::calm(|| theirs(r7z_rpf9::exe::Exe::load(p))).ok()?);
    c.push((p.into(), len, e.clone()));
    Some(e)
}
/// The list vicerpf makes from the user's own game, if there is one.
fn vicerpf_names() -> Option<std::path::PathBuf> {
    let d = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(d.join("vicerpf").join("names.txt")).filter(|p| p.is_file())
}
pub fn open_rpf9(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use r7z_rpf9::rpf::Archive as Theirs;
    let h = s.get(0, 64)?;
    if !is_rpf9(&h) {
        return Err(Error::NotArchive);
    }
    if le32(&h, 4) as u64 > s.len() {
        return Err(dat("RPF9 header"));
    }
    let src: Arc<dyn r7z_rpf9::rpf::Source> = Arc::new(Ours(s.clone()));
    let open = |x: &r7z_rpf9::exe::Exe| super::calm(|| theirs(Theirs::open_source(x, src.clone(), std::path::Path::new(""), 0, s.len(), o.name.clone())));
    let (exe, a) = if h[0x2e] == 0 && h[0x19] == b'z' {
        let x = Arc::new(r7z_rpf9::exe::Exe::empty());
        let a = open(&x)?;
        let locked = a.entries.iter().any(|e| e.cipher.is_some());
        (if locked { keys::find(o, Game::Gta6, exe9).unwrap_or(x) } else { x }, a)
    } else {
        keys::find(o, Game::Gta6, |p| {
            let x = exe9(p)?;
            let a = open(&x).ok()?;
            Some((x, a))
        })?
    };
    // A loose resource starts with its size words.
    let heads: Vec<Option<[u8; 16]>> = a
        .entries
        .iter()
        .map(|e| {
            let [x, y] = e.head?;
            let mut h = *b"RSC8\0\x1f\0\0\0\0\0\0\0\0\0\0";
            h[4] = ((x & 15) << 4 | y & 15) as u8;
            h[8..12].copy_from_slice(&x.to_le_bytes());
            h[12..].copy_from_slice(&y.to_le_bytes());
            Some(h)
        })
        .collect();
    let mut names: HashMap<u64, String> = a.entries.iter().map(|e| (e.name, String::new())).collect();
    if !cfg!(r7z_fuzz) {
        let theirs = vicerpf_names();
        find_names(&["gta6.txt"], theirs, |n| {
            if let Some(x) = names.get_mut(&r7z_rpf9::hash::name64(n)) {
                *x = n.to_string();
            }
        });
    }
    let mut b = Build::new();
    for (i, e) in a.entries.iter().enumerate() {
        let name = names.get(&e.name).filter(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("{:016x}", e.name));
        let ext = match e.ty {
            Some(0) => Some("rpf".to_string()),
            Some(t) => Some(exe.ext(t).map_or(format!("t{t:02x}"), |x| x.into())),
            None => None,
        };
        let name = match ext {
            Some(x) => format!("{name}.{x}"),
            None => name,
        };
        let head = heads[i].map_or(0, |_| 16);
        let plain = e.cipher.is_none() && e.chunks.is_empty() && e.size <= e.stored && e.stored < e.size.saturating_add(16) && head == 0;
        let x = if plain { b.file(&name, e.size, part(&s, e.offset, e.size), e.stored, Pack::Stored) } else { b.file(&name, e.size.saturating_add(head), part(&s, e.offset, e.stored), e.stored, Pack::Gta6(i)) };
        x.encrypted = e.cipher.is_some();
    }
    let unnamed = names.values().filter(|n| n.is_empty()).count();
    let mut props = vec![("Platform".into(), a.platform.name.into())];
    if h[0x2e] != 0 {
        props.push(("Encryption".into(), "AES-256".into()));
    }
    if unnamed > 0 {
        props.push(("Names".into(), format!("{unnamed} of {} known only by hash", names.len())));
    }
    let mut r = b.done("RPF9", props);
    r.nine = Some(Nine { exe, a, heads });
    Ok(Box::new(r))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Worked out for librdr3; the comments there tell where from.
    #[test]
    fn rdr2_ranges() {
        assert!(ranges8(0, 1024, 0x2000).is_empty());
        assert_eq!(ranges8(0, 2048, 0x2000), [(1024, 2048)]);
        assert_eq!(ranges8(1, 512, 0x2000), [(0, 512)]);
        assert_eq!(ranges8(4, 0x30000, 0x2000), [(0, 0x800), (0x10000, 0x10800), (0x20000, 0x20800), (0x2fc00, 0x30000)]);
        assert_eq!(ranges8(4, 0x10010, 0x10000), [(0x10000, 0x10010)]);
    }
}
