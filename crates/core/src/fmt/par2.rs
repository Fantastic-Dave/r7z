//! PAR2: checks files, puts damaged ones right, and makes recovery data.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use md5::{Digest, Md5};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, SeekFrom};
use std::sync::{Arc, OnceLock};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
const MAGIC: &[u8] = b"PAR2\0PKT";

// --------------------------------------------- the field of 65536 elements

struct Field {
    exp: Vec<u16>,
    log: Vec<u16>,
}
fn field() -> &'static Field {
    static F: OnceLock<Field> = OnceLock::new();
    F.get_or_init(|| {
        let (mut exp, mut log) = (vec![0u16; 65535 * 2], vec![0u16; 65536]);
        let mut x = 1u32;
        for i in 0..65535 {
            exp[i] = x as u16;
            exp[i + 65535] = x as u16;
            log[x as usize] = i as u16;
            x <<= 1;
            if x > 0xffff {
                x ^= 0x1100b;
            }
        }
        Field { exp, log }
    })
}
fn mul(a: u16, b: u16) -> u16 {
    let f = field();
    if a == 0 || b == 0 { 0 } else { f.exp[f.log[a as usize] as usize + f.log[b as usize] as usize] }
}
fn inv(a: u16) -> u16 {
    let f = field();
    f.exp[65535 - f.log[a as usize] as usize]
}
fn pow(a: u16, e: u32) -> u16 {
    let f = field();
    if a == 0 { 0 } else { f.exp[(f.log[a as usize] as u64 * e as u64 % 65535) as usize] }
}
/// The number that belongs to each piece of the files.
fn bases(n: usize) -> Vec<u16> {
    let f = field();
    (0..65535usize).filter(|i| i % 3 != 0 && i % 5 != 0 && i % 17 != 0 && i % 257 != 0).take(n).map(|i| f.exp[i]).collect()
}
/// o ^= d * k, 16 bits at a time.
fn add(o: &mut [u8], d: &[u8], k: u16) {
    if k == 0 {
        return;
    }
    if k == 1 {
        o.iter_mut().zip(d).for_each(|(o, d)| *o ^= d);
        return;
    }
    let (mut lo, mut hi) = ([0u16; 256], [0u16; 256]);
    for i in 0..256 {
        lo[i] = mul(i as u16, k);
        hi[i] = mul((i as u16) << 8, k);
    }
    for (o, d) in o.chunks_exact_mut(2).zip(d.chunks_exact(2)) {
        let x = lo[d[0] as usize] ^ hi[d[1] as usize];
        o[0] ^= x as u8;
        o[1] ^= (x >> 8) as u8;
    }
}
/// Adds a piece to many rows at once, on several threads.
fn spread(rows: &mut [Vec<u8>], d: &[u8], k: impl Fn(usize) -> u16 + Sync, threads: usize) {
    if rows.len() * d.len() < 1 << 18 || threads < 2 {
        rows.iter_mut().enumerate().for_each(|(i, r)| add(r, d, k(i)));
        return;
    }
    let each = rows.len().div_ceil(threads);
    let k = &k;
    std::thread::scope(|s| {
        for (j, c) in rows.chunks_mut(each).enumerate() {
            s.spawn(move || c.iter_mut().enumerate().for_each(|(i, r)| add(r, d, k(j * each + i))));
        }
    });
}

// ----------------------------------------------------------------- reading

struct Item {
    name: String,
    size: u64,
    md5: [u8; 16],
    sums: Vec<u32>,
    first: usize,
    src: Option<Source>,
}
struct Set {
    slice: usize,
    items: Vec<Item>,
    /// Exponent and data.
    blocks: BTreeMap<u32, Source>,
    total: usize,
    threads: usize,
    /// Pieces that had to be computed.
    made: OnceLock<std::result::Result<HashMap<usize, Vec<u8>>, String>>,
}
impl Set {
    fn piece(&self, f: &Item, i: usize) -> Vec<u8> {
        let mut b = f.src.as_ref().and_then(|s| s.upto(i as u64 * self.slice as u64, self.slice).ok()).unwrap_or_default();
        b.resize(self.slice, 0);
        b
    }
    fn good(&self, f: &Item, i: usize, b: &[u8]) -> bool {
        f.sums.get(i).is_some_and(|s| *s == crc32fast::hash(b))
    }
    fn fix(&self) -> Result<&HashMap<usize, Vec<u8>>> {
        self.made.get_or_init(|| self.solve().map_err(|e| e.to_string())).as_ref().map_err(|e| Error::Data(e.clone()))
    }
    /// Finds what is missing, then computes it from the recovery data.
    fn solve(&self) -> Result<HashMap<usize, Vec<u8>>> {
        let mut lost = vec![];
        for f in &self.items {
            for i in 0..f.sums.len() {
                if f.src.is_none() || !self.good(f, i, &self.piece(f, i)) {
                    lost.push(f.first + i);
                }
            }
        }
        let m = lost.len();
        if m == 0 {
            return Ok(HashMap::new());
        }
        if m > self.blocks.len() {
            return Err(dat(&format!("{m} blocks are damaged or missing, but there are only {} recovery blocks", self.blocks.len())));
        }
        check_mem((m * self.slice) as u64 * 2)?;
        let base = bases(self.total);
        let mut exps = vec![];
        let mut rows = vec![];
        for (e, s) in self.blocks.iter() {
            if rows.len() == m {
                break;
            }
            exps.push(*e);
            rows.push(s.get(0, self.slice)?);
        }
        let gone: std::collections::HashSet<usize> = lost.iter().copied().collect();
        for f in &self.items {
            for i in 0..f.sums.len() {
                let k = f.first + i;
                if !gone.contains(&k) {
                    spread(&mut rows, &self.piece(f, i), |r| pow(base[k], exps[r]), self.threads);
                }
            }
        }
        // Gauss: what is left are the lost pieces, mixed.
        let mut a: Vec<Vec<u16>> = exps.iter().map(|e| lost.iter().map(|k| pow(base[*k], *e)).collect()).collect();
        for c in 0..m {
            let p = (c..m).find(|r| a[*r][c] != 0).ok_or_else(|| dat("the recovery blocks do not suffice"))?;
            a.swap(c, p);
            rows.swap(c, p);
            let k = inv(a[c][c]);
            a[c].iter_mut().for_each(|x| *x = mul(*x, k));
            let mut row = vec![0; self.slice];
            add(&mut row, &rows[c], k);
            rows[c] = vec![];
            let line = a[c].clone();
            let f: Vec<u16> = (0..m).map(|r| if r == c { 0 } else { a[r][c] }).collect();
            for r in (0..m).filter(|r| *r != c && f[*r] != 0) {
                for (x, y) in a[r].iter_mut().zip(&line) {
                    *x ^= mul(*y, f[r]);
                }
            }
            spread(&mut rows, &row, |r| f[r], self.threads);
            rows[c] = row;
        }
        Ok(lost.into_iter().zip(rows).collect())
    }
}
struct Par2 {
    items: Vec<Entry>,
    s: Arc<Set>,
    props: Vec<(String, String)>,
}
pub fn is_par2(h: &[u8]) -> bool {
    h.starts_with(MAGIC)
}
pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_par2(&src.upto(0, 8)?) {
        return Err(Error::NotArchive);
    }
    // All volumes of the set lie side by side: name.par2, name.vol00+01.par2
    let mut srcs = vec![src];
    let low = o.name.to_lowercase();
    let stem = low.strip_suffix(".par2").unwrap_or(&low);
    let stem = stem.rfind(".vol").filter(|i| stem[i + 4..].bytes().all(|b| b.is_ascii_digit() || b == b'+' || b == b'-')).map_or(stem, |i| &stem[..i]).to_string();
    if let Some(d) = &o.dir {
        for e in std::fs::read_dir(if d.as_os_str().is_empty() { std::path::Path::new(".") } else { d }).into_iter().flatten().flatten().take(100_000) {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n != low && n.ends_with(".par2") && n.starts_with(&stem) && srcs.len() < 2000 {
                srcs.extend(FileSource::open(&e.path()).ok());
            }
        }
    }
    let mut set: Option<[u8; 16]> = None;
    let mut main: Option<Vec<u8>> = None;
    let (mut desc, mut sums, mut blocks) = (HashMap::new(), HashMap::new(), BTreeMap::new());
    let mut creator = String::new();
    let mut bad = 0;
    for s in &srcs {
        let mut p = 0u64;
        while p + 64 <= s.len() {
            let h = s.get(p, 64)?;
            let l = le64(&h, 8);
            if !h.starts_with(MAGIC) || l < 64 || l % 4 != 0 || p.checked_add(l).map_or(true, |e| e > s.len()) {
                // Damaged: look for the next one.
                let b = s.upto(p + 1, 1 << 16)?;
                match b.windows(8).position(|w| w == MAGIC) {
                    Some(k) => p += 1 + k as u64,
                    None if b.len() < 1 << 16 => break,
                    None => p += b.len() as u64 - 7,
                }
                continue;
            }
            let id: [u8; 16] = h[32..48].try_into().unwrap();
            let ty = &h[48..64];
            let at = p + 64;
            let body = section(s, at, l - 64);
            p += l;
            if *set.get_or_insert(id) != id {
                continue;
            }
            let mut m = Md5::new();
            io::copy(&mut s.reader(at - 32, l - 32), &mut m)?;
            if !cfg!(r7z_fuzz) && m.finalize()[..] != h[16..32] {
                bad += 1;
                continue;
            }
            if ty == b"PAR 2.0\0RecvSlic" {
                blocks.entry(le32(&body.get(0, 4)?, 0)).or_insert(section(&body, 4, body.len().saturating_sub(4)));
                continue;
            }
            if l > 256 << 20 {
                continue;
            }
            let b = body.get(0, body.len() as usize)?;
            match &ty[8..] {
                b"Main\0\0\0\0" if main.is_none() => main = Some(b),
                b"FileDesc" if b.len() >= 56 => {
                    desc.insert(b[..16].to_vec(), b);
                }
                b"IFSC\0\0\0\0" if b.len() >= 16 => {
                    sums.insert(b[..16].to_vec(), b[16..].chunks_exact(20).map(|c| le32(c, 16)).collect::<Vec<u32>>());
                }
                b"Creator\0" => creator = text(cstr(&b)),
                _ => {}
            }
        }
    }
    let main = main.filter(|m| m.len() >= 12).ok_or_else(|| dat("PAR2 without its main packet"))?;
    let slice = le64(&main, 0);
    if slice == 0 || slice % 4 != 0 || slice > 1 << 32 {
        return Err(dat("PAR2 block size"));
    }
    let slice = slice as usize;
    let n = le32(&main, 8) as usize;
    let mut items: Vec<Item> = vec![];
    let mut total = 0;
    for id in main[12..].chunks_exact(16).take(n) {
        let d = desc.get(id).ok_or_else(|| dat("PAR2 without a file's description"))?;
        let name = text(cstr(&d[56..])).replace('\\', "/");
        let size = le64(d, 48);
        let s = sums.remove(id).unwrap_or_default();
        if s.len() as u64 != size.div_ceil(slice as u64) {
            return Err(dat("PAR2 without a file's checksums"));
        }
        let plain = !name.split('/').any(|p| p == ".." || p.contains(':')) && !name.starts_with('/');
        let src = o.dir.as_ref().filter(|_| plain && !cfg!(r7z_fuzz)).and_then(|d| FileSource::open(&d.join(&name)).ok());
        total += s.len();
        items.push(Item { name, size, md5: d[16..32].try_into().unwrap(), first: total - s.len(), sums: s, src });
    }
    if total > 32768 {
        return Err(dat("PAR2 blocks"));
    }
    blocks.retain(|_, b| b.len() == slice as u64);
    let mut props = vec![("Block size".into(), slice.to_string()), ("Blocks".into(), total.to_string()), ("Recovery blocks".into(), blocks.len().to_string())];
    if !creator.is_empty() {
        props.push(("Made by".into(), creator));
    }
    if bad > 0 {
        props.push(("Damaged packets".into(), bad.to_string()));
    }
    let list = items
        .iter()
        .map(|f| {
            let mut e = Entry::file(f.name.clone(), f.size);
            e.method = match &f.src {
                None => "missing",
                Some(s) if s.len() != f.size => "other size",
                _ => "",
            }
            .into();
            e
        })
        .collect();
    let s = Set { slice, items, blocks, total, threads: o.threads, made: OnceLock::new() };
    Ok(Box::new(Par2 { items: list, s: Arc::new(s), props }))
}
/// One file, with bad pieces put right on the way.
struct Mend {
    s: Arc<Set>,
    f: usize,
    i: usize,
    b: Vec<u8>,
    at: usize,
    m: Md5,
}
impl Read for Mend {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        let f = &self.s.items[self.f];
        if self.at == self.b.len() {
            if self.i == f.sums.len() {
                if !self.b.is_empty() || f.sums.is_empty() {
                    self.b = vec![];
                    self.at = 0;
                    if !cfg!(r7z_fuzz) && self.m.finalize_reset()[..] != f.md5 {
                        return Err(Error::Crc.into());
                    }
                }
                return Ok(0);
            }
            let mut b = self.s.piece(f, self.i);
            if f.src.is_none() || !self.s.good(f, self.i, &b) {
                b = self.s.fix()?.get(&(f.first + self.i)).cloned().unwrap_or(b);
            }
            b.truncate((f.size - self.i as u64 * self.s.slice as u64).min(self.s.slice as u64) as usize);
            self.m.update(&b);
            self.b = b;
            self.at = 0;
            self.i += 1;
        }
        let n = o.len().min(self.b.len() - self.at);
        o[..n].copy_from_slice(&self.b[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Archive for Par2 {
    crate::arc_basics!("Par2");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        Ok(Box::new(Mend { s: self.s.clone(), f: i, i: 0, b: vec![], at: 0, m: Md5::new() }))
    }
}

// ----------------------------------------------------------------- writing

fn packet(set: &[u8; 16], ty: &[u8], body: &[u8]) -> Vec<u8> {
    let mut b = MAGIC.to_vec();
    b.extend((64 + body.len() as u64).to_le_bytes());
    b.extend([0; 16]);
    b.extend(set);
    b.extend(b"PAR 2.0\0");
    b.extend(ty);
    b.resize(64, 0);
    b.extend(body);
    let h = Md5::digest(&b[32..]);
    b[16..32].copy_from_slice(&h);
    b
}
pub fn create(items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, p: &mut dyn Progress) -> Result<()> {
    if old.is_some() {
        return msg("recovery data cannot be changed; make it anew");
    }
    let files: Vec<&NewItem> = items.iter().filter(|i| !i.e.is_dir).collect();
    let mut srcs = vec![];
    for f in &files {
        let ItemSrc::File(path) = &f.src else { return msg("recovery data can only be made for files on a disk") };
        srcs.push(FileSource::open(path)?);
    }
    let total: u64 = srcs.iter().map(|s| s.len()).sum();
    if total == 0 {
        return msg("there is nothing to protect");
    }
    let part = |k: &str, d: f64| -> Result<f64> {
        match o.get(k) {
            None => Ok(d),
            Some(v) => v.trim_end_matches('%').parse().ok().filter(|x| *x > 0.0).ok_or_else(|| Error::Msg(format!("Incorrect value: {v}"))),
        }
    };
    let percent = part("red", 10.0)?;
    let blocks = part("blocks", 2000.0)?.clamp(1.0, 32768.0) as u64;
    // Few blocks for little data, and never more than the format holds.
    let mut slice = total.div_ceil(blocks).next_multiple_of(4).max(4096);
    while srcs.iter().map(|s| s.len().div_ceil(slice)).sum::<u64>() > 32768 {
        slice = (slice * 2).next_multiple_of(4);
    }
    // Identity of each file: the first 16 KB, length and name.
    let mut l: Vec<([u8; 16], [u8; 16], usize)> = vec![];
    for (i, (f, s)) in files.iter().zip(&srcs).enumerate() {
        let h: [u8; 16] = Md5::digest(s.upto(0, 16384)?).into();
        let mut m = Md5::new();
        m.update(h);
        m.update(s.len().to_le_bytes());
        m.update(f.e.path.as_bytes());
        l.push((m.finalize().into(), h, i));
    }
    // Ids are ordered as numbers, whose last byte weighs most.
    l.sort_by(|a, b| a.0.iter().rev().cmp(b.0.iter().rev()));
    let count: usize = srcs.iter().map(|s| s.len().div_ceil(slice) as usize).sum();
    let rec = ((count as f64 * percent / 100.0).ceil() as usize).clamp(1, 32768);
    check_mem(rec as u64 * slice)?;
    let mut main = slice.to_le_bytes().to_vec();
    main.extend((files.len() as u32).to_le_bytes());
    l.iter().for_each(|x| main.extend(x.0));
    let set: [u8; 16] = Md5::digest(&main).into();
    let base = bases(count);
    let mut rows = vec![vec![0u8; slice as usize]; rec];
    let mut packets = vec![packet(&set, b"Main\0\0\0\0", &main)];
    let mut k = 0;
    for (id, h16, i) in &l {
        let s = &srcs[*i];
        p.start(&files[*i].e.path);
        let mut m = Md5::new();
        let mut sums = id.to_vec();
        for j in 0..s.len().div_ceil(slice) {
            let mut b = s.upto(j * slice, slice as usize)?;
            if b.len() as u64 != slice.min(s.len() - j * slice) {
                return msg(format!("{}: changed while it was read", files[*i].e.path));
            }
            m.update(&b);
            p.advance(b.len() as u64)?;
            b.resize(slice as usize, 0);
            sums.extend(Md5::digest(&b));
            sums.extend(crc32fast::hash(&b).to_le_bytes());
            spread(&mut rows, &b, |r| pow(base[k], r as u32), o.threads);
            k += 1;
        }
        let mut d = id.to_vec();
        d.extend(m.finalize());
        d.extend(h16);
        d.extend(s.len().to_le_bytes());
        d.extend(files[*i].e.path.as_bytes());
        d.resize(d.len().next_multiple_of(4), 0);
        packets.push(packet(&set, b"FileDesc", &d));
        packets.push(packet(&set, b"IFSC\0\0\0\0", &sums));
    }
    packets.push(packet(&set, b"Creator\0", b"r7z\0"));
    // The descriptions stand at both ends, as they are what must not be lost.
    for x in &packets {
        w.write_all(x)?;
    }
    for (e, r) in rows.iter().enumerate() {
        let mut b = (e as u32).to_le_bytes().to_vec();
        b.extend(r);
        w.write_all(&packet(&set, b"RecvSlic", &b))?;
    }
    for x in &packets {
        w.write_all(x)?;
    }
    w.seek(SeekFrom::Current(0))?;
    Ok(())
}
