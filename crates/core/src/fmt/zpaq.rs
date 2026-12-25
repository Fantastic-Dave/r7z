//! ZPAQ archives: journaling ones, where files share deduplicated pieces and
//! old versions are kept, and streaming ones.
use crate::arc::*;
use crate::codec::zpaq::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use sha1::{Digest, Sha1};
use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Mutex};

fn dat(s: &str) -> Error {
    Error::Data(format!("ZPAQ: {s}"))
}
struct Aes {
    src: Source,
    key: [u8; 32],
    iv: [u8; 16],
}
impl ReadAt for Aes {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        use ctr::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
        let n = self.src.read_at(off + 32, buf)?;
        let mut c = ctr::Ctr128BE::<aes::Aes256>::new(&self.key.into(), &self.iv.into());
        c.seek(off + 32);
        c.apply_keystream(&mut buf[..n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.src.len() - 32
    }
}
struct Frag {
    sum: [u8; 20],
    size: u32,
    block: u32,
    at: u64,
}
struct Packed {
    at: u64,
    size: u64,
}
#[derive(Default)]
struct Ver {
    date: u64,
    attr: u64,
    frags: Vec<u32>,
}
type Cache = Mutex<Vec<(u32, Arc<Vec<u8>>)>>;
struct Journal {
    src: Source,
    frags: Vec<Option<Frag>>,
    blocks: Vec<Packed>,
    files: Vec<Vec<u32>>,
    items: Vec<Entry>,
    warn: Vec<String>,
    cache: Cache,
    threads: usize,
    props: Vec<(String, String)>,
}
/// 20261225173000 as a time
pub fn date(d: u64) -> Option<FileTime> {
    let (y, mo, da, h, mi, s) = (d / 10_000_000_000, d / 100_000_000 % 100, d / 1_000_000 % 100, d / 10000 % 100, d / 100 % 100, d % 100);
    if !(1601..3000).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&da) {
        return None;
    }
    // Days from 1970, months counted from March.
    let (y, m) = if mo > 2 { (y as i64, mo as i64 - 3) } else { (y as i64 - 1, mo as i64 + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + da as i64 - 1 - 719468;
    Some(from_unix(days * 86400 + (h * 3600 + mi * 60 + s) as i64, 0))
}
pub fn open(mut src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 32)?;
    let mut encrypted = false;
    if !is_start(&h) {
        // An encrypted archive is noise from its first byte on.
        if !o.name.to_ascii_lowercase().ends_with(".zpaq") || src.len() < 100 {
            return Err(Error::NotArchive);
        }
        let p = o.pw()?;
        let mut key = [0; 32];
        let k = sha2::Sha256::digest(p.as_bytes());
        scrypt::scrypt(&k, &h, &scrypt::Params::new(14, 8, 1, 32).map_err(|_| dat("key"))?, &mut key).map_err(|_| dat("key"))?;
        let mut iv = [0; 16];
        iv[..8].copy_from_slice(&h[..8]);
        src = Arc::new(Aes { src, key, iv });
        if !is_start(&src.get(0, 32)?) {
            return Err(Error::WrongPassword);
        }
        encrypted = true;
    }
    let first = next_block(&src, 0)?.ok_or(Error::NotArchive)?.segment()?.ok_or(Error::NotArchive)?;
    let mut a = if first.1.ends_with(b"jDC\x01") { journal(src, o)? } else { stream(src, o)? };
    if encrypted {
        a.lock();
    }
    Ok(a.done())
}
enum Kind {
    J(Journal),
    S(Stream),
}
impl Kind {
    fn lock(&mut self) {
        let v = match self {
            Kind::J(j) => &mut j.items,
            Kind::S(s) => &mut s.items,
        };
        v.iter_mut().for_each(|e| e.encrypted = !e.is_dir);
    }
    fn done(self) -> Box<dyn Archive> {
        match self {
            Kind::J(j) => Box::new(j),
            Kind::S(s) => Box::new(s),
        }
    }
}
fn checked(b: &mut Block, usize: usize) -> Result<Vec<u8>> {
    let (v, s) = b.read(usize, usize::MAX)?;
    if v.len() != usize {
        return Err(dat("block size"));
    }
    if s.is_some_and(|s| s[..] != Sha1::digest(&v)[..]) && !cfg!(r7z_fuzz) {
        return Err(Error::Crc);
    }
    Ok(v)
}
fn journal(src: Source, o: &OpenOpts) -> Result<Kind> {
    let (mut frags, mut blocks, mut files): (Vec<Option<Frag>>, Vec<Packed>, BTreeMap<Vec<u8>, Ver>) = (vec![], vec![], BTreeMap::new());
    let (mut pos, mut data_at, mut warn, mut versions) = (0u64, 0u64, vec![], 0u32);
    let mut held = 0u64;
    'all: while pos < src.len() {
        let r = (|| -> Result<Option<u64>> {
            let Some(mut b) = next_block(&src, pos)? else { return Ok(None) };
            while let Some((n, c)) = b.segment()? {
                if !c.ends_with(b"jDC\x01") || n.len() != 28 || !n.starts_with(b"jDC") {
                    return Err(dat("mixed archive"));
                }
                let num = |b: &[u8]| std::str::from_utf8(b).ok().and_then(|s| s.parse::<u64>().ok());
                let usize = num(&c[..c.iter().position(|x| !x.is_ascii_digit()).unwrap_or(0)]).unwrap_or(0);
                let id = num(&n[18..28]).ok_or_else(|| dat("name"))?;
                if usize > 1 << 31 {
                    return Err(dat("index size"));
                }
                match n[17] {
                    b'c' => {
                        let v = checked(&mut b, usize as usize)?;
                        if v.len() < 8 {
                            return Err(dat("transaction"));
                        }
                        data_at = b.inp.pos + 1;
                        let jump = le64(&v, 0);
                        if jump >> 63 != 0 {
                            return Ok(None); // a transaction that was cut off
                        }
                        versions += 1;
                        if jump > 0 {
                            return Ok(Some(data_at.checked_add(jump).ok_or_else(|| dat("transaction"))?));
                        }
                    }
                    b'h' => {
                        let v = checked(&mut b, usize as usize)?;
                        let k = v.len() / 24;
                        if v.len() % 24 != 4 || id < 1 || id + k as u64 > (frags.len() as u64 + (1 << 24)).min(u32::MAX as u64) {
                            return Err(dat("table of pieces"));
                        }
                        let mut at = 0;
                        for (i, f) in v[4..].chunks_exact(24).enumerate() {
                            let i = id as usize + i;
                            if frags.len() <= i {
                                frags.resize_with(i + 1, || None);
                            }
                            let size = le32(f, 20);
                            frags[i] = Some(Frag { sum: f[..20].try_into().unwrap(), size, block: blocks.len() as u32, at });
                            at += size as u64;
                        }
                        blocks.push(Packed { at: data_at, size: at });
                        data_at = data_at.saturating_add(le32(&v, 0) as u64);
                    }
                    b'i' => {
                        let v = checked(&mut b, usize as usize)?;
                        let mut p = 0;
                        while p + 9 <= v.len() {
                            let d = le64(&v, p);
                            let l = v[p + 8..].iter().position(|x| *x == 0).ok_or_else(|| dat("index"))?;
                            let name = v[p + 8..p + 8 + l].to_vec();
                            p += 9 + l;
                            if d == 0 {
                                files.remove(&name);
                                continue;
                            }
                            let g = |p: usize| v.get(p..p + 4).map(|b| le32(b, 0) as usize).ok_or_else(|| dat("index"));
                            let na = g(p)?;
                            let at = v.get(p + 4..p + 4 + na).ok_or_else(|| dat("index"))?;
                            let attr = at.iter().take(8).rev().fold(0u64, |a, b| a << 8 | *b as u64);
                            p += 4 + na;
                            let ni = g(p)?;
                            let q = v.get(p + 4..p + 4 + ni * 4).ok_or_else(|| dat("index"))?;
                            p += 4 + ni * 4;
                            held += ni as u64 * 4 + 200;
                            check_mem(held)?;
                            files.insert(name, Ver { date: d, attr, frags: q.chunks(4).map(|b| le32(b, 0)).collect() });
                        }
                    }
                    b'd' => b.skip()?,
                    _ => return Err(dat("kind of block")),
                }
            }
            Ok(Some(b.inp.pos))
        })();
        match r {
            Ok(Some(p)) if p > pos => pos = p,
            Ok(_) => break 'all,
            Err(e) => {
                if files.is_empty() && versions == 0 {
                    return Err(e);
                }
                warn.push(e.to_string());
                pos += 1;
                if warn.len() > 100 {
                    break;
                }
            }
        }
    }
    let (mut items, mut lists) = (vec![], vec![]);
    for (n, v) in files {
        let mut e = Entry::file(text(&n).replace('\\', "/"), 0);
        if e.path.len() > 2 && e.path.as_bytes()[1] == b':' {
            e.path.remove(1);
        }
        e.is_dir = e.path.ends_with('/');
        e.path = e.path.trim_matches('/').to_string();
        e.mtime = date(v.date);
        match v.attr as u8 {
            b'u' => e.mode = Some((v.attr >> 8) as u32 & 0xffff),
            b'w' => e.attrib = Some((v.attr >> 8) as u32),
            _ => {}
        }
        let size = v.frags.iter().try_fold(0u64, |s, f| Some(s + frags.get(*f as usize)?.as_ref()?.size as u64));
        if size.is_none() {
            warn.push(format!("a piece is missing: {}", e.path));
        }
        e.size = size;
        e.block = v.frags.first().and_then(|f| Some(frags.get(*f as usize)?.as_ref()?.block as usize));
        items.push(e);
        lists.push(v.frags);
    }
    let props = vec![("Versions".to_string(), versions.to_string())];
    Ok(Kind::J(Journal { src, frags, blocks, files: lists, items, warn, cache: Mutex::new(vec![]), threads: o.threads.clamp(1, 16), props }))
}
impl Journal {
    fn unpack(&self, k: u32) -> Result<Vec<u8>> {
        let b = &self.blocks[k as usize];
        check_mem(b.size)?;
        let mut d = next_block(&self.src, b.at)?.ok_or_else(|| dat("block"))?;
        let mut out = vec![];
        while (out.len() as u64) < b.size && d.segment()?.is_some() {
            // The pieces are followed by their sizes, which are known already.
            out.extend(d.read((b.size as usize).saturating_mul(2) + (1 << 20), b.size as usize - out.len())?.0);
        }
        if (out.len() as u64) < b.size { Err(dat("block is too short")) } else { Ok(out) }
    }
    /// Unpacks block `k` and, meanwhile, those that will be wanted next.
    fn block(&self, k: u32, next: &[u32]) -> Result<Arc<Vec<u8>>> {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = c.iter().find(|x| x.0 == k) {
            return Ok(x.1.clone());
        }
        let mut todo = vec![k];
        let mut mem = self.blocks[k as usize].size;
        for n in next {
            let s = self.blocks[*n as usize].size;
            if todo.len() >= self.threads || mem + s > physical_memory() / 8 {
                break;
            }
            if !todo.contains(n) && !c.iter().any(|x| x.0 == *n) {
                mem += s;
                todo.push(*n);
            }
        }
        c.retain(|x| next.contains(&x.0));
        let mut done: Vec<(u32, Result<Vec<u8>>)> = std::thread::scope(|s| {
            let t: Vec<_> = todo[1..].iter().map(|n| (*n, s.spawn(move || self.unpack(*n)))).collect();
            let mut v = vec![(k, self.unpack(k))];
            v.extend(t.into_iter().map(|(n, t)| (n, t.join().unwrap_or_else(|_| Err(dat("block"))))));
            v
        });
        for (n, r) in done.drain(1..).collect::<Vec<_>>() {
            if let Ok(v) = r {
                c.push((n, Arc::new(v)));
            }
        }
        let v = Arc::new(done.remove(0).1?);
        c.push((k, v.clone()));
        Ok(v)
    }
    fn reader<'a>(&'a self, i: usize, ahead: Vec<u32>) -> Pieces<'a> {
        Pieces { j: self, i, k: 0, cur: None, ahead }
    }
}
struct Pieces<'a> {
    j: &'a Journal,
    i: usize,
    k: usize,
    cur: Option<(Arc<Vec<u8>>, usize, usize)>,
    ahead: Vec<u32>,
}
impl io::Read for Pieces<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some((d, at, end)) = &mut self.cur {
                if at < end {
                    let n = b.len().min(*end - *at);
                    b[..n].copy_from_slice(&d[*at..*at + n]);
                    *at += n;
                    return Ok(n);
                }
            }
            let Some(f) = self.j.files[self.i].get(self.k) else { return Ok(0) };
            self.k += 1;
            let f = self.j.frags.get(*f as usize).and_then(|f| f.as_ref()).ok_or_else(|| dat("a piece is missing"))?;
            if let Some(p) = self.ahead.iter().position(|x| *x == f.block) {
                self.ahead.drain(..p);
            }
            let d = self.j.block(f.block, &self.ahead)?;
            let (at, end) = (f.at as usize, f.at as usize + f.size as usize);
            if Sha1::digest(d.get(at..end).ok_or_else(|| dat("piece"))?)[..] != f.sum && !cfg!(r7z_fuzz) {
                return Err(Error::Crc.into());
            }
            self.cur = Some((d, at, end));
        }
    }
}
impl Archive for Journal {
    fn kind(&self) -> &'static str {
        "Zpaq"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let n = self.items[i].size.ok_or_else(|| dat("a piece is missing"))?;
        check_mem(n)?;
        let mut v = vec![];
        io::Read::read_to_end(&mut self.reader(i, self.wanted(&[i])), &mut v)?;
        Ok(Box::new(io::Cursor::new(v)))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        // In the order of the blocks, so that each is unpacked once.
        let mut w = want.to_vec();
        w.sort_by_key(|i| (self.items[*i].block, *i));
        let mut ahead = self.wanted(&w);
        for i in w {
            let e = &self.items[i];
            if e.is_dir {
                sink.item(i, e, Ok(&mut io::empty()))?;
                continue;
            }
            let mut r = self.reader(i, std::mem::take(&mut ahead));
            let x = sink.item(i, e, Ok(&mut r));
            ahead = r.ahead;
            x?;
        }
        Ok(())
    }
}
impl Journal {
    /// Blocks these files need, in order.
    fn wanted(&self, w: &[usize]) -> Vec<u32> {
        let mut v: Vec<u32> = vec![];
        for i in w {
            for f in &self.files[*i] {
                if let Some(Some(f)) = self.frags.get(*f as usize) {
                    if v.last() != Some(&f.block) {
                        v.push(f.block);
                    }
                }
            }
        }
        v
    }
}

/// Files one after another; a block may hold several, or a part of one.
struct Stream {
    src: Source,
    items: Vec<Entry>,
    /// Block and segment of each part.
    parts: Vec<Vec<(u64, u32)>>,
    warn: Vec<String>,
    open: Mutex<Option<(u64, u32, Block)>>,
}
fn stream(src: Source, o: &OpenOpts) -> Result<Kind> {
    let (mut items, mut parts, mut warn): (Vec<Entry>, Vec<Vec<(u64, u32)>>, _) = (vec![], vec![], vec![]);
    let mut pos = 0;
    let stem = o.name.strip_suffix(".zpaq").unwrap_or(&o.name).to_string();
    loop {
        let r = (|| -> Result<bool> {
            let Some(mut b) = next_block(&src, pos)? else { return Ok(false) };
            let mut k = 0;
            while let Some((n, c)) = b.segment()? {
                if !n.is_empty() || items.is_empty() {
                    let mut e = Entry::file(if n.is_empty() { stem.clone() } else { text(&n).replace('\\', "/") }, 0);
                    // The comment usually begins with the size.
                    let c = text(&c);
                    e.size = c.split(' ').next().and_then(|x| x.parse().ok());
                    e.comment = c;
                    e.packed = Some(0);
                    items.push(e);
                    parts.push(vec![]);
                } else if let Some(e) = items.last_mut() {
                    e.size = None;
                }
                parts.last_mut().unwrap().push((pos, k));
                k += 1;
                let from = b.inp.pos;
                b.skip()?;
                *items.last_mut().unwrap().packed.get_or_insert(0) += b.inp.pos - from;
                if items.len() > 1 << 20 {
                    return Err(dat("too many files"));
                }
            }
            pos = b.inp.pos;
            Ok(true)
        })();
        match r {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) if items.is_empty() => return Err(e),
            Err(e) => {
                warn.push(e.to_string());
                break;
            }
        }
    }
    // Sizes are only what the archiver wrote down: not to be relied on.
    Ok(Kind::S(Stream { src, items, parts, warn, open: Mutex::new(None) }))
}
impl Archive for Stream {
    fn kind(&self) -> &'static str {
        "Zpaq"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let lim = (physical_memory() / 2) as usize;
        let mut out = vec![];
        let mut st = self.open.lock().unwrap_or_else(|e| e.into_inner());
        for (at, k) in &self.parts[i] {
            // Go on from the last file, if that is where this one follows.
            let (mut n, mut b) = match st.take() {
                Some((a, n, b)) if a == *at && n <= *k => (n, b),
                _ => (0, next_block(&self.src, *at)?.ok_or_else(|| dat("block"))?),
            };
            loop {
                b.segment()?.ok_or_else(|| dat("segment"))?;
                let (v, s) = b.read(lim - out.len().min(lim), usize::MAX)?;
                n += 1;
                if n > *k {
                    if s.is_some_and(|s| s[..] != Sha1::digest(&v)[..]) && !cfg!(r7z_fuzz) {
                        return Err(Error::Crc);
                    }
                    out.extend(v);
                    break;
                }
            }
            *st = Some((*at, n, b));
        }
        Ok(Box::new(io::Cursor::new(out)))
    }
}
