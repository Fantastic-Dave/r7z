//! SqPack, the archives of Final Fantasy XIV: an `.index` (or `.index2`) with
//! hashes of names, and `.dat0` to `.dat7` with the files.
//!
//! Written after the layout in ironworks (MIT, ackwell) and the community's
//! notes. Names are not in the archives. They are found in the game's own
//! tables, by the patterns the game builds them with, and in a list
//! (`names/ffxiv.txt`) if there is one.
use super::games::Opener;
use super::rpf::find_names;
use crate::arc::*;
use crate::codec::deflate::Inflate;
use crate::error::*;
use crate::io::*;
use crate::util::text;
use std::collections::{HashMap, HashSet};
use std::io::{self, Cursor, Read};


fn dat(s: &str) -> Error {
    Error::Data(format!("SqPack {s}"))
}
const KINDS: [&str; 20] = ["common", "bgcommon", "bg", "cut", "chara", "shader", "ui", "sound", "vfx", "ui_script", "exd", "game_script", "music", "", "", "", "", "", "sqpack_test", "debug"];

pub fn is_sqpack(h: &[u8]) -> bool {
    h.len() > 1024 && h.starts_with(b"SqPack\0\0") && le32(h, 12) >= 1024
}
fn crc(b: &[u8]) -> u32 {
    !crc32fast::hash(b)
}
/// Hash of the folder and of the name in it; or of both at once.
fn hashes(n: &str) -> (u32, u32) {
    let (d, f) = n.rsplit_once('/').unwrap_or(("", n));
    (crc(d.as_bytes()), crc(f.as_bytes()))
}

// ------------------------------------------------------------------ files

/// A block of at most 16000 bytes, alone or deflated.
fn block(s: &Source, at: u64) -> Result<Vec<u8>> {
    let h = s.get(at, 16)?;
    let (hs, z, n) = (le32(&h, 0) as u64, le32(&h, 8) as usize, le32(&h, 12) as usize);
    if hs < 16 || hs > 1024 || n > 1 << 20 {
        return Err(dat("block"));
    }
    if z >= 32000 {
        return Ok(s.get(at + hs, n)?);
    }
    let mut v = Vec::with_capacity(n);
    Inflate::new(ByteIn::new(Box::new(Cursor::new(s.get(at + hs, z)?))), false).take(n as u64 + 1).read_to_end(&mut v)?;
    if v.len() != n {
        return Err(dat("block size"));
    }
    Ok(v)
}
struct Blocks {
    s: Source,
    at: std::vec::IntoIter<u64>,
    cur: Vec<u8>,
    pos: usize,
}
impl Read for Blocks {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while self.pos == self.cur.len() {
            let Some(a) = self.at.next() else { return Ok(0) };
            self.cur = super::calm(|| block(&self.s, a))?;
            self.pos = 0;
        }
        let n = b.len().min(self.cur.len() - self.pos);
        b[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
/// Contents of the file at this place, and its size.
fn open(s: &Source, at: u64) -> Result<(Rd, u64)> {
    let e = || dat("file");
    let h = s.get(at, 24)?;
    let (hs, kind, size, n) = (le32(&h, 0) as usize, le32(&h, 4), le32(&h, 8) as u64, le32(&h, 20) as usize);
    if !(24..=16 << 20).contains(&hs) {
        return Err(e());
    }
    let h = s.get(at, hs)?;
    let from = at + hs as u64;
    let table = |o: usize, n: usize, each: usize| h.get(o..n.checked_mul(each).and_then(|l| l.checked_add(o)).ok_or_else(e)?).ok_or_else(e);
    match kind {
        // Emptied: only the header is left.
        1 => Ok((Box::new(io::empty()), 0)),
        2 => {
            let at: Vec<u64> = table(24, n, 8)?.chunks(8).map(|b| from + le32(b, 0) as u64).collect();
            Ok((Box::new(Blocks { s: s.clone(), at: at.into_iter(), cur: vec![], pos: 0 }), size))
        }
        3 | 4 => {
            crate::util::check_mem(size)?;
            let v = if kind == 3 { model(s, &h, from, size)? } else { texture(s, &h, from, n, size)? };
            Ok((Box::new(Cursor::new(v)), size))
        }
        _ => Err(e()),
    }
}
/// Pictures: the header as it is, then the sizes of the picture one by one.
fn texture(s: &Source, h: &[u8], from: u64, n: usize, size: u64) -> Result<Vec<u8>> {
    let e = || dat("texture");
    let t = h.get(24..24 + n.min(1 << 16) * 20).ok_or_else(e)?;
    let subs = &h[24 + t.len()..];
    let mut o: Vec<u8> = vec![];
    // Each block has at most 16000 bytes, so a wrong size is seen at once.
    if size > (subs.len() as u64 / 2 + 1) * 16000 + (1 << 20) {
        return Err(e());
    }
    let first = t.get(..4).map_or(0, |t| le32(t, 0) as usize);
    let mut faces = 1;
    let mut starts = vec![];
    if first > 0 {
        o = s.get(from, first.min(size as usize))?;
        if o.len() >= 80 {
            // A cube has six pictures of each size.
            faces = if le32(&o, 0) >> 25 & 1 != 0 { 6 } else { 1 };
            starts = (0..13).map(|i| le32(&o, 28 + i * 4) as usize).collect();
        }
    }
    for (i, l) in t.chunks(20).enumerate() {
        let (mut at, b, c) = (from + le32(l, 0) as u64, le32(l, 12) as usize, le32(l, 16) as usize);
        if let Some(&p) = starts.get(i / faces).filter(|p| i % faces == 0 && **p >= o.len()) {
            if p as u64 > size {
                return Err(e());
            }
            o.resize(p, 0);
        }
        for w in subs.get(b.saturating_mul(2)..b.saturating_add(c).saturating_mul(2)).ok_or_else(e)?.chunks(2) {
            o.extend(block(s, at)?);
            at += le16(w, 0) as u64;
            if o.len() as u64 > size {
                return Err(e());
            }
        }
    }
    o.resize(size as usize, 0);
    Ok(o)
}
/// Models: eleven parts, whose header is made anew from the parts.
fn model(s: &Source, h: &[u8], from: u64, size: u64) -> Result<Vec<u8>> {
    let e = || dat("model");
    // After the usual header: sizes, packed sizes, places (32 bits each),
    // first blocks, numbers of blocks (16 bits each), for each of the parts.
    let t = h.get(24..24 + 11 * 16 + 8).ok_or_else(e)?;
    let sizes = &h[24 + 184..];
    let (off, first, count) = (|i: usize| le32(t, 88 + i * 4) as u64, |i: usize| le16(t, 132 + i * 2) as usize, |i: usize| le16(t, 154 + i * 2) as usize);
    let mut o = vec![0u8; 68];
    let mut part = |i: usize| -> Result<(u32, u32)> {
        let start = o.len();
        let mut at = from + off(i);
        for w in sizes.get(first(i) * 2..(first(i) + count(i)) * 2).ok_or_else(e)?.chunks(2) {
            o.extend(block(s, at)?);
            at += le16(w, 0) as u64;
            if o.len() as u64 > size {
                return Err(e());
            }
        }
        Ok((start as u32, (o.len() - start) as u32))
    };
    let stack = part(0)?.1;
    let run = part(1)?.1;
    let (mut v, mut x) = ([(0, 0); 3], [(0, 0); 3]);
    // Parts lie by kind (2 to 4 corners, 5 to 7 edges, 8 to 10 triangles),
    // the file has them by detail.
    for l in 0..3 {
        if count(2 + l) > 0 {
            v[l] = part(2 + l)?;
        }
        if count(5 + l) > 0 {
            part(5 + l)?;
        }
        if count(8 + l) > 0 {
            x[l] = part(8 + l)?;
        }
    }
    let mut n: Vec<u8> = vec![];
    // The version is where other files have the number of blocks.
    n.extend(&h[20..24]);
    n.extend(stack.to_le_bytes());
    n.extend(run.to_le_bytes());
    n.extend(&t[176..180]);
    for k in [v.map(|p| p.0), x.map(|p| p.0), v.map(|p| p.1), x.map(|p| p.1)] {
        k.iter().for_each(|k| n.extend(k.to_le_bytes()));
    }
    n.extend(&t[180..183]);
    n.push(0);
    o[..68].copy_from_slice(&n);
    if o.len() as u64 != size {
        return Err(e());
    }
    Ok(o)
}

// ------------------------------------------------------------------ index

/// (hash of the folder, hash of the name, number of the data file, place)
type Item = (u32, u32, u8, u64);
struct Index {
    v: Vec<Item>,
    /// `.index2` has one hash for the whole path.
    two: bool,
    /// Names that are given because their hashes clash.
    named: Vec<(String, u8, u64)>,
}
fn index(s: &Source) -> Result<Index> {
    let e = || dat("index");
    let h = s.upto(0, 4096)?;
    if !is_sqpack(&h) || le32(&h, 20) != 2 {
        return Err(e());
    }
    let hs = le32(&h, 12) as u64;
    let x = s.get(hs, 1024)?;
    let two = le32(&x, 300) == 2;
    let place = |d: u32| ((d >> 1 & 7) as u8, (d & !15) as u64 * 8);
    let sect = |o: usize| -> Result<Vec<u8>> { Ok(s.get(le32(&x, o) as u64, le32(&x, o + 4) as usize)?) };
    let each = if two { 8 } else { 16 };
    let mut v = vec![];
    for r in sect(8)?.chunks_exact(each) {
        let d = le32(r, if two { 4 } else { 8 });
        // One bit marks clashes, which have a table of their own.
        if d & 1 == 0 && d != u32::MAX {
            let (n, at) = place(d);
            v.push(if two { (0, le32(r, 0), n, at) } else { (le32(r, 4), le32(r, 0), n, at) });
        }
    }
    let mut named = vec![];
    for r in sect(84)?.chunks_exact(256) {
        let d = le32(r, 8);
        let n = text(cstr(&r[16..]));
        if d != u32::MAX && !n.is_empty() {
            let (k, at) = place(d);
            named.push((n, k, at));
        }
    }
    Ok(Index { v, two, named })
}
/// Looks up names among the hashes.
struct Names {
    two: bool,
    /// Index of the item by both hashes.
    want: HashMap<(u32, u32), u32>,
    /// Folders there are, with their names once known.
    dirs: HashMap<u32, String>,
    found: HashMap<u32, String>,
}
impl Names {
    fn new(x: &Index) -> Self {
        Names { two: x.two, want: x.v.iter().enumerate().map(|(i, e)| ((e.0, e.1), i as u32)).collect(), dirs: x.v.iter().map(|e| (e.0, String::new())).collect(), found: HashMap::new() }
    }
    fn item(&self, n: &str) -> Option<u32> {
        let k = if self.two { (0, crc(n.as_bytes())) } else { hashes(n) };
        self.want.get(&k).copied()
    }
    fn hit(&mut self, n: &str) -> bool {
        let n = n.to_ascii_lowercase();
        if !self.two {
            if let Some(d) = n.rsplit_once('/').and_then(|d| Some((self.dirs.get_mut(&crc(d.0.as_bytes()))?, d.0))) {
                if d.0.is_empty() {
                    *d.0 = d.1.into();
                }
            }
        }
        match self.item(&n) {
            Some(i) => {
                self.found.entry(i).or_insert(n);
                true
            }
            None => false,
        }
    }
    /// Whether to try names in this folder at all.
    fn has(&mut self, d: &str) -> bool {
        self.two || self.dirs.get_mut(&crc(d.as_bytes())).is_some_and(|n| {
            if n.is_empty() {
                *n = d.into();
            }
            true
        })
    }
}
/// The game's own tables, in 0a0000: a list of them, and their pages.
struct Sheets<'a> {
    s: &'a dyn Fn(u8) -> Option<Source>,
    v: &'a [Item],
}
impl Sheets<'_> {
    fn get(&self, i: u32) -> Option<Vec<u8>> {
        let e = &self.v[i as usize];
        let (r, n) = open(&(self.s)(e.2)?, e.3).ok()?;
        let mut v = vec![];
        r.take(n.min(256 << 20)).read_to_end(&mut v).ok()?;
        Some(v)
    }
    /// Finds the names of all pages; those of tables without a language or
    /// in English are given to `f`.
    fn all(&self, n: &mut Names, f: Option<&mut dyn FnMut(&[u8])>) {
        let Some(l) = n.item("exd/root.exl").and_then(|i| self.get(i)) else { return };
        n.hit("exd/root.exl");
        let mut f = f;
        for l in String::from_utf8_lossy(&l).lines().skip(1) {
            let t = l.split(',').next().unwrap_or("").to_ascii_lowercase();
            let p = format!("exd/{t}.exh");
            let Some(h) = n.item(&p).and_then(|i| self.get(i)) else { continue };
            n.hit(&p);
            if h.len() < 32 || !h.starts_with(b"EXHF") {
                continue;
            }
            let (cols, pages, langs) = (be16(&h, 8) as usize, be16(&h, 10) as usize, be16(&h, 12) as usize);
            for k in 0..pages {
                let Some(b) = h.get(32 + cols * 4 + k * 8..32 + cols * 4 + k * 8 + 4) else { break };
                let first = be32(b, 0);
                for j in 0..langs {
                    let Some(&lang) = h.get(32 + cols * 4 + pages * 8 + j * 2) else { break };
                    let e = match lang {
                        0 => "",
                        1 => "_ja",
                        2 => "_en",
                        3 => "_de",
                        4 => "_fr",
                        5 => "_chs",
                        6 => "_cht",
                        7 => "_ko",
                        _ => "_tc",
                    };
                    let p = format!("exd/{t}_{first}{e}.exd");
                    if n.hit(&p) && lang < 3 && lang != 1 {
                        if let Some(f) = &mut f {
                            if let Some(d) = n.item(&p).and_then(|i| self.get(i)) {
                                f(&d);
                            }
                        }
                    }
                }
            }
        }
    }
}
/// Endings of pictures: colour, bumps, and so on, before and since 7.0.
const TEX: [&str; 8] = ["d", "n", "m", "s", "id", "base", "norm", "mask"];
/// Names the game puts together from numbers.
fn patterns(n: &mut Names, kind: &str) {
    match kind {
        "ui" => {
            for k in 0..300 {
                for l in ["", "/en", "/ja", "/de", "/fr", "/hq", "/chs", "/ko"] {
                    let d = format!("ui/icon/{:06}{l}", k * 1000);
                    if !n.has(&d) {
                        continue;
                    }
                    for i in k * 1000..k * 1000 + 1000 {
                        n.hit(&format!("{d}/{i:06}.tex"));
                        n.hit(&format!("{d}/{i:06}_hr1.tex"));
                    }
                }
            }
        }
        // Too many to try without knowing which folders there are.
        "chara" if !n.two => {
            let races: Vec<u32> = (1..=18).flat_map(|r| [r * 100 + 1, r * 100 + 4]).collect();
            for (kind, l, slots) in [("equipment", 'e', ["met", "top", "glv", "dwn", "sho"]), ("accessory", 'a', ["ear", "nek", "wrs", "ril", "rir"])] {
                for i in 0..10_000 {
                    let b = format!("chara/{kind}/{l}{i:04}");
                    if n.has(&b) {
                        n.hit(&format!("{b}/{l}{i:04}.imc"));
                    }
                    let (m, t) = (format!("{b}/model"), format!("{b}/texture"));
                    let (has_m, has_t) = (n.has(&m), n.has(&t));
                    let mats: Vec<u32> = (1..60).filter(|v| n.has(&format!("{b}/material/v{v:04}"))).collect();
                    if !has_m && !has_t && mats.is_empty() {
                        continue;
                    }
                    let mut found: Vec<String> = vec![];
                    for r in &races {
                        for s in slots {
                            let c = format!("c{r:04}{l}{i:04}_{s}");
                            if has_m && n.hit(&format!("{m}/{c}.mdl")) {
                                found.push(c);
                            }
                        }
                    }
                    if found.is_empty() {
                        found = [101, 201].iter().flat_map(|r| slots.map(|s| format!("c{r:04}{l}{i:04}_{s}"))).collect();
                    }
                    // Pictures are mostly for the people there are models for.
                    for c in &found {
                        for v in &mats {
                            for x in ["a", "b", "c", "d"] {
                                n.hit(&format!("{b}/material/v{v:04}/mt_{c}_{x}.mtrl"));
                            }
                        }
                        let mut miss = 0;
                        for v in 1..60 {
                            if !has_t || miss > 6 {
                                break;
                            }
                            let any = TEX.iter().filter(|x| n.hit(&format!("{t}/v{v:02}_{c}_{x}.tex"))).count();
                            miss = if any > 0 { 0 } else { miss + 1 };
                        }
                    }
                }
            }
            for (kind, l) in [("weapon", 'w'), ("monster", 'm')] {
                for i in 0..10_000 {
                    // Bodies follow each other with few gaps.
                    let mut miss = 0;
                    for j in 1..1000 {
                        let b = format!("chara/{kind}/{l}{i:04}/obj/body/b{j:04}");
                        let c = format!("{l}{i:04}b{j:04}");
                        if !n.has(&b) && !n.has(&format!("{b}/model")) {
                            miss += 1;
                            if miss > 12 {
                                break;
                            }
                            continue;
                        }
                        miss = 0;
                        n.hit(&format!("{b}/b{j:04}.imc"));
                        n.hit(&format!("{b}/model/{c}.mdl"));
                        for v in 1..60 {
                            let d = format!("{b}/material/v{v:04}");
                            if n.has(&d) {
                                for x in ["a", "b", "c"] {
                                    n.hit(&format!("{d}/mt_{c}_{x}.mtrl"));
                                }
                            }
                        }
                        if n.has(&format!("{b}/texture")) {
                            for v in 1..40 {
                                for x in TEX {
                                    n.hit(&format!("{b}/texture/v{v:02}_{c}_{x}.tex"));
                                }
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }
}
/// Words that look like paths, in the pages of the tables.
fn words(d: &[u8], n: &mut Names, kind: &str) {
    for w in d.split(|c| !(c.is_ascii_alphanumeric() || matches!(c, b'/' | b'_' | b'.' | b'-'))) {
        if w.len() < 5 || w.len() > 200 || !w.contains(&b'/') {
            continue;
        }
        let w = String::from_utf8_lossy(w).to_ascii_lowercase();
        n.hit(&w);
        match kind {
            // Places: `ffxiv/sea_s1/twn/s1t1/level/s1t1`.
            "bg" => {
                n.hit(&format!("bg/{w}.lvb"));
                if let Some((d, _)) = w.rsplit_once("/level/") {
                    for f in ["bg", "planevent", "planlive", "planmap", "planner", "sound", "vfx"] {
                        n.hit(&format!("bg/{d}/level/{f}.lgb"));
                    }
                    n.hit(&format!("bg/{d}/collision/list.pcb"));
                    n.hit(&format!("bg/{d}/bgplate/terrain.tera"));
                }
            }
            "cut" => {
                n.hit(&format!("cut/{w}.cutb"));
            }
            // Maps: `s1t1/00`.
            "ui" if w.len() < 12 => {
                let f = w.replace('/', "");
                for s in ["_m", "_s", "m_m", "m_s", "d", "_m_hr1"] {
                    n.hit(&format!("ui/map/{w}/{f}{s}.tex"));
                }
            }
            _ => {}
        }
    }
}

struct Sq {
    list: Vec<Entry>,
    at: Vec<(u8, u64)>,
    data: Vec<Option<Source>>,
    props: Vec<(String, String)>,
    warn: Vec<String>,
}
impl Archive for Sq {
    fn kind(&self) -> &'static str {
        "SqPack"
    }
    fn entries(&self) -> &[Entry] {
        &self.list
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (d, at) = self.at[i];
        let s = self.data[d as usize].clone().ok_or_else(|| Error::Msg(format!("The data file .dat{d} is missing")))?;
        let f: Opener = Box::new(move || {
            let (r, n) = open(&s, at)?;
            Ok(Box::new(Exact { r, left: n }))
        });
        super::calm(f)
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
/// The files of a table's folder: `040000.win32.index` gives `040000.win32`.
fn stem(n: &str) -> Option<&str> {
    let (s, e) = n.rsplit_once('.')?;
    let e = e.to_ascii_lowercase();
    (e == "index" || e == "index2" || e.len() == 4 && e.starts_with("dat")).then_some(s)
}
/// Above this only the index is read: sizes are in the data files, and to
/// look at each of hundreds of thousands would take minutes.
const LOOK: usize = 40_000;
pub fn open_sqpack(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 4096)?;
    if !is_sqpack(&h) {
        return Err(Error::NotArchive);
    }
    let st = stem(&o.name).unwrap_or(&o.name).to_string();
    let vol = |e: &str| (o.volumes)(&format!("{st}.{e}"));
    let src = match le32(&h, 20) {
        // The two kinds of index list the same files; one tells more.
        2 if stem(&o.name).is_some() => vol("index").filter(|s| s.upto(0, 4096).is_ok_and(|h| is_sqpack(&h))).unwrap_or(src),
        2 => src,
        1 => vol("index").or_else(|| vol("index2")).ok_or_else(|| Error::Msg(format!("{st}.index is needed to read this file")))?,
        _ => return unsup("SqPack of this kind"),
    };
    let x = index(&src)?;
    let data: Vec<Option<Source>> = (0..8).map(|i| vol(&format!("dat{i}"))).collect();
    let mut n = Names::new(&x);
    let num = |i: usize| st.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok());
    let kind = num(0).and_then(|k| KINDS.get(k as usize)).copied().unwrap_or("");
    let start = format!("{kind}/");
    find_names(&["ffxiv.txt", "CurrentPathList"], None, |l| {
        if l.starts_with(&start) {
            n.hit(l);
        }
    });
    if !cfg!(r7z_fuzz) || x.v.len() < 200 {
        patterns(&mut n, if cfg!(r7z_fuzz) { "" } else { kind });
    }
    if kind == "exd" {
        Sheets { s: &|d| data[d as usize].clone(), v: &x.v }.all(&mut n, None);
    } else if matches!(kind, "music" | "bg" | "cut" | "ui" | "sound" | "vfx") {
        // From the tables beside this archive, or in the main game's folder.
        let near = o.dir.as_ref().and_then(|d| [d.clone(), d.parent()?.join("ffxiv")].into_iter().find(|d| d.join("0a0000.win32.index").is_file()));
        if let Some(d) = near {
            let f = |n: String| FileSource::open(&d.join(n)).ok();
            if let Some(y) = f("0a0000.win32.index".into()).and_then(|s| index(&s).ok()) {
                let dats: Vec<Option<Source>> = (0..8).map(|i| f(format!("0a0000.win32.dat{i}"))).collect();
                let mut m = Names::new(&y);
                Sheets { s: &|d| dats[d as usize].clone(), v: &y.v }.all(&mut m, Some(&mut |d: &[u8]| words(d, &mut n, kind)));
            }
        }
    }
    let mut a = Sq { list: vec![], at: vec![], data, props: vec![], warn: vec![] };
    let known = n.found.len() + x.named.len();
    let mut all: Vec<(String, u8, u64)> = vec![];
    let mut seen = HashSet::new();
    for (i, e) in x.v.iter().enumerate() {
        let name = match n.found.remove(&(i as u32)) {
            Some(n) => n,
            None if x.two => format!("{kind}/unnamed/{:02x}/{:08x}", e.1 >> 24, e.1),
            None => match n.dirs.get(&e.0) {
                Some(d) if !d.is_empty() => format!("{d}/{:08x}", e.1),
                _ => format!("{kind}/unnamed/{:08x}/{:08x}", e.0, e.1),
            },
        };
        all.push((name, e.2, e.3));
    }
    all.extend(x.named);
    let look = all.len() <= LOOK;
    let mut order: Vec<usize> = (0..all.len()).collect();
    // In the order of the data, so a disk need not go back and forth.
    order.sort_by_key(|i| (all[*i].1, all[*i].2));
    let mut facts = vec![(None, None, 0); all.len()];
    if look {
        for i in order {
            let (_, d, at) = &all[i];
            if let Some(h) = a.data[*d as usize].as_ref().and_then(|s| s.get(*at, 24).ok()) {
                let kind = le32(&h, 4);
                facts[i] = (Some(if kind == 1 { 0 } else { le32(&h, 8) as u64 }), Some(le32(&h, 16) as u64 * 128), kind);
            }
        }
    }
    for ((mut name, d, at), (size, packed, kind)) in all.into_iter().zip(facts) {
        if !name.rsplit('/').next().unwrap_or("").contains('.') {
            name += match kind {
                3 => ".mdl",
                4 => ".tex",
                _ => "",
            };
        }
        while !seen.insert(name.clone()) {
            name.push('~');
        }
        let mut e = Entry::file(name, 0);
        (e.size, e.packed) = (size, packed);
        e.method = ["", "Empty", "Deflate", "Model", "Texture"].get(kind as usize).copied().unwrap_or("").into();
        a.list.push(e);
        a.at.push((d, at));
    }
    a.props.push(("Files".into(), a.list.len().to_string()));
    a.props.push(("With a name".into(), known.to_string()));
    if known * 2 < a.list.len() {
        a.warn.push("Most files have no name: the game keeps only hashes. A list of paths saved as ffxiv.txt in r7z's names folder gives them their names".into());
    }
    if a.data.iter().all(|d| d.is_none()) {
        a.warn.push("None of the .dat files are beside the index".into());
    }
    Ok(Box::new(a))
}
