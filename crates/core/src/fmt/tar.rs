//! Tar: ustar, GNU and pax.
use crate::arc::*;
use crate::arc_basics;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read, Write};

pub struct Tar {
    src: Source,
    items: Vec<Entry>,
    at: Vec<Data>,
    warn: Vec<String>,
    phys: u64,
    flavour: &'static str,
}
enum Data {
    None,
    /// Hard link: the data of this other item, if it is in the archive.
    Link(Option<usize>),
    Plain(u64, u64),
    Sparse(Vec<(u64, u64, Option<u64>)>, u64),
}
fn num(b: &[u8]) -> Option<u64> {
    if b[0] & 0x80 != 0 {
        // Base 256 for values that do not fit in octal.
        let mut v = (b[0] & 0x7f) as u64;
        for &x in &b[1..] {
            v = v << 8 | x as u64;
        }
        return Some(v);
    }
    let s: &[u8] = b;
    let mut v = 0u64;
    let mut any = false;
    for &c in s {
        match c {
            b'0'..=b'7' => {
                v = v.checked_mul(8)? + (c - b'0') as u64;
                any = true;
            }
            b' ' | 0 if !any => {}
            b' ' | 0 => break,
            _ => return None,
        }
    }
    Some(v)
}
pub fn checksum_ok(h: &[u8]) -> bool {
    if h.len() < 512 {
        return false;
    }
    let want = num(&h[148..156]);
    let sum = |f: &dyn Fn(u8) -> i64| -> i64 { h[..512].iter().enumerate().map(|(i, &b)| if (148..156).contains(&i) { 32 } else { f(b) }).sum() };
    want.map_or(false, |w| w as i64 == sum(&|b| b as i64) || w as i64 == sum(&|b| b as i8 as i64))
}
#[derive(Default, Clone)]
struct Pax {
    path: Option<String>,
    link: Option<String>,
    size: Option<u64>,
    mtime: Option<u64>,
    atime: Option<u64>,
    ctime: Option<u64>,
    user: Option<String>,
    group: Option<String>,
    sparse: Vec<(u64, u64)>,
    sparse_size: Option<u64>,
    sparse_1: bool,
    pending: Option<u64>,
}
fn pax_time(v: &str) -> Option<u64> {
    let (s, f) = v.split_once('.').unwrap_or((v, ""));
    let mut f: String = f.chars().take_while(char::is_ascii_digit).take(9).collect();
    while f.len() < 9 {
        f.push('0');
    }
    let neg = s.starts_with('-');
    let t = from_unix(s.parse().ok()?, 0);
    let n = f.parse::<u64>().ok()? / 100;
    Some(if neg { t - n } else { t + n })
}
impl Pax {
    fn parse(&mut self, mut b: &[u8]) {
        while let Some(sp) = b.iter().position(|&c| c == b' ') {
            let Some(n) = std::str::from_utf8(&b[..sp]).ok().and_then(|s| s.parse::<usize>().ok()) else { return };
            if n <= sp + 1 || n > b.len() {
                return;
            }
            let rec = &b[sp + 1..n - 1];
            b = &b[n..];
            let Some(eq) = rec.iter().position(|&c| c == b'=') else { continue };
            let k = &rec[..eq];
            let v = text(&rec[eq + 1..]);
            match k {
                b"path" => self.path = Some(v),
                b"linkpath" => self.link = Some(v),
                b"size" => self.size = v.parse().ok(),
                b"mtime" => self.mtime = pax_time(&v),
                b"atime" => self.atime = pax_time(&v),
                b"ctime" => self.ctime = pax_time(&v),
                b"uname" => self.user = Some(v),
                b"gname" => self.group = Some(v),
                b"GNU.sparse.name" => self.path = Some(v),
                b"GNU.sparse.realsize" | b"GNU.sparse.size" => self.sparse_size = v.parse().ok(),
                b"GNU.sparse.major" => self.sparse_1 = v == "1",
                b"GNU.sparse.offset" => self.pending = v.parse().ok(),
                b"GNU.sparse.numbytes" => {
                    if let (Some(o), Ok(n)) = (self.pending.take(), v.parse()) {
                        self.sparse.push((o, n));
                    }
                }
                b"GNU.sparse.map" => {
                    let n: Vec<u64> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                    self.sparse = n.chunks_exact(2).map(|c| (c[0], c[1])).collect();
                }
                _ => {}
            }
        }
    }
}

impl Tar {
    /// Find what hard links stand for, in one pass over all names.
    fn resolve(&mut self) {
        if !self.items.iter().any(|e| e.hardlink.is_some()) {
            return;
        }
        let bare = |s: &'_ str| s.trim_start_matches("./").trim_end_matches('/').to_string();
        let mut names: std::collections::HashMap<String, usize> = Default::default();
        for i in 0..self.items.len() {
            let e = &self.items[i];
            let mut me = i;
            if let (Some(t), Data::None) = (&e.hardlink, &self.at[i]) {
                let k = names.get(&bare(t)).copied();
                self.at[i] = Data::Link(k);
                me = k.unwrap_or(i);
            }
            if !e.is_dir {
                names.insert(bare(&e.path), me);
            }
        }
    }
    pub fn open(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
        let h = src.upto(0, 512)?;
        if !checksum_ok(&h) {
            // An empty tar is just zero blocks.
            if h.len() == 512 && h.iter().all(|&b| b == 0) && src.len() >= 1024 && src.len() % 512 == 0 && src.get(512, 512)?.iter().all(|&b| b == 0) {
                return Ok(Box::new(Tar { src, items: vec![], at: vec![], warn: vec![], phys: 1024, flavour: "" }));
            }
            return Err(Error::NotArchive);
        }
        let mut t = Tar { src: src.clone(), items: vec![], at: vec![], warn: vec![], phys: 0, flavour: "V7" };
        let mut p = 0u64;
        let mut global = Pax::default();
        let mut px = Pax::default();
        let (mut lname, mut llink): (Option<String>, Option<String>) = (None, None);
        loop {
            let h = src.upto(p, 512)?;
            if h.len() < 512 {
                if p < src.len() || h.is_empty() && !t.items.is_empty() {
                    if !h.is_empty() {
                        t.warn.push("Unexpected end of archive".into());
                    }
                }
                break;
            }
            if h.iter().all(|&b| b == 0) {
                p += 1024;
                break;
            }
            if !checksum_ok(&h) {
                t.warn.push("Headers Error".into());
                break;
            }
            let ustar = &h[257..262] == b"ustar";
            let gnu = &h[257..265] == b"ustar  \0";
            if gnu {
                t.flavour = "GNU";
            } else if ustar && t.flavour == "V7" {
                t.flavour = "POSIX";
            }
            let flag = h[156];
            let size = num(&h[124..136]).ok_or(Error::Data("tar header".into()))?;
            let mut next = p + 512;
            match flag {
                b'L' | b'K' | b'x' | b'g' | b'X' => {
                    if size > 1 << 26 {
                        return data("tar header");
                    }
                    let b = src.get(next, size as usize)?;
                    match flag {
                        b'L' => lname = Some(text(cstr(&b))),
                        b'K' => llink = Some(text(cstr(&b))),
                        b'g' => global.parse(&b),
                        _ => {
                            t.flavour = "PAX";
                            px.parse(&b)
                        }
                    }
                    p = next + size.next_multiple_of(512);
                    continue;
                }
                _ => {}
            }
            let mut e = Entry::default();
            let mut name = text(cstr(&h[..100]));
            if ustar && !gnu {
                let pre = cstr(&h[345..500]);
                if !pre.is_empty() {
                    name = format!("{}/{}", text(pre), name);
                }
            }
            if let Some(n) = lname.take().or(px.path.take()).or(global.path.clone()) {
                name = n;
            }
            let size = px.size.or(global.size).unwrap_or(size);
            e.is_dir = flag == b'5' || (matches!(flag, 0 | b'0') && name.ends_with('/')) || flag == b'D';
            e.path = name.trim_end_matches('/').to_string();
            let mode = num(&h[100..108]).unwrap_or(0o644) as u32 & 0o7777;
            let ty = match flag {
                b'2' => 0o120000,
                b'3' => 0o020000,
                b'4' => 0o060000,
                b'6' => 0o010000,
                _ if e.is_dir => 0o040000,
                _ => 0o100000,
            };
            e.mode = Some(mode | ty);
            e.mtime = px.mtime.or(global.mtime).or_else(|| num(&h[136..148]).map(|s| from_unix(s as i64, 0)));
            e.atime = px.atime;
            e.ctime = px.ctime;
            e.user = px.user.take().unwrap_or_else(|| text(cstr(&h[265..297])));
            e.group = px.group.take().unwrap_or_else(|| text(cstr(&h[297..329])));
            let link = llink.take().or(px.link.take()).unwrap_or_else(|| text(cstr(&h[157..257])));
            let mut stored = size;
            let mut d = Data::Plain(next, size);
            match flag {
                b'1' => {
                    e.hardlink = Some(link);
                    // Pax can carry data with a hard link; old tars only the size.
                    if size == 0 || !ustar {
                        stored = 0;
                    }
                    d = if stored > 0 { Data::Plain(next, size) } else { Data::None };
                }
                b'2' => {
                    e.symlink = Some(link);
                    d = Data::None;
                    stored = 0;
                }
                b'3' | b'4' | b'5' | b'6' => {
                    d = Data::None;
                    if flag != b'5' {
                        stored = 0;
                    }
                }
                b'S' => {
                    let mut m = Vec::new();
                    let mut take = |b: &[u8], n: usize| {
                        for i in 0..n {
                            let (Some(o), Some(l)) = (num(&b[i * 24..i * 24 + 12]), num(&b[i * 24 + 12..i * 24 + 24])) else { return };
                            if l > 0 {
                                m.push((o, l));
                            }
                        }
                    };
                    take(&h[386..], 4);
                    let mut more = h[482] != 0;
                    while more {
                        let x = src.get(next, 512)?;
                        take(&x, 21);
                        more = x[504] != 0;
                        next += 512;
                    }
                    let real = num(&h[483..495]).unwrap_or(size);
                    d = sparse(m, next, real);
                    e.size = Some(real);
                }
                _ => {}
            }
            if matches!(flag, 0 | b'0') && (px.sparse_1 || !px.sparse.is_empty() || px.sparse_size.is_some()) {
                let mut m = std::mem::take(&mut px.sparse);
                let mut off = next;
                if px.sparse_1 {
                    // The map is decimal text in front of the data.
                    let b = src.upto(next, size.min(1 << 24) as usize)?;
                    let mut it = b.split(|&c| c == b'\n').map(|l| (l.len() + 1, std::str::from_utf8(l).ok().and_then(|s| s.parse::<u64>().ok())));
                    let mut used = 0;
                    let mut nx = || {
                        let (l, v) = it.next()?;
                        used += l;
                        v
                    };
                    let n = nx().unwrap_or(0);
                    for _ in 0..n {
                        let (Some(o), Some(l)) = (nx(), nx()) else { break };
                        if l > 0 {
                            m.push((o, l));
                        }
                    }
                    off += used.next_multiple_of(512) as u64;
                }
                let real = px.sparse_size.unwrap_or(size);
                d = sparse(m, off, real);
                e.size = Some(real);
            }
            if e.size.is_none() {
                e.size = Some(if matches!(d, Data::None) { 0 } else { size });
            }
            e.packed = Some(stored.next_multiple_of(512));
            px = Pax::default();
            t.items.push(e);
            t.at.push(d);
            p = next.saturating_add(stored.next_multiple_of(512));
            if p > src.len() && stored > 0 {
                t.warn.push("Unexpected end of archive".into());
                break;
            }
        }
        t.phys = p.min(src.len());
        t.resolve();
        Ok(Box::new(t))
    }
}
fn sparse(m: Vec<(u64, u64)>, off: u64, real: u64) -> Data {
    let mut p = off;
    Data::Sparse(
        m.into_iter()
            .map(|(o, l)| {
                let r = (o, l, Some(p));
                p = p.saturating_add(l);
                r
            })
            .collect(),
        real,
    )
}
impl Archive for Tar {
    arc_basics!("tar");
    fn info(&self) -> Vec<(String, String)> {
        vec![("Characteristics".into(), self.flavour.into())]
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        Some(self.phys)
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        Ok(match self.source(i) {
            Some(s) => Box::new(Exact { r: s.reader(0, s.len()), left: s.len() }),
            None if matches!(self.at[i], Data::Link(_)) => return msg("The file this link belongs to is not in the archive"),
            None => Box::new(io::empty()),
        })
    }
    fn source(&self, i: usize) -> Option<Source> {
        match &self.at[i] {
            Data::Link(Some(k)) if !matches!(self.at[*k], Data::Link(_)) => self.source(*k),
            Data::None | Data::Link(_) => None,
            Data::Plain(o, n) => Some(section(&self.src, *o, *n)),
            Data::Sparse(m, n) => Some(Extents::new(&self.src, m.clone(), *n)),
        }
    }
}

/// Reads a tar from a stream without random access (tar.gz and friends),
/// handing out items one by one. The headers are parsed by feeding `Tar` with
/// a source over just the header blocks.
pub fn extract_stream(r: &mut dyn Read, sink: &mut dyn FnMut(usize, &Entry, &mut dyn Read) -> Result<()>) -> Result<()> {
    let mut idx = 0;
    let mut head: Vec<u8> = Vec::new();
    loop {
        let mut h = [0u8; 512];
        let n = read_full(r, &mut h)?;
        if n < 512 || h.iter().all(|&b| b == 0) {
            // Drain so that checksums of the outer format are verified.
            io::copy(r, &mut io::sink())?;
            return Ok(());
        }
        if !checksum_ok(&h) {
            return if idx == 0 && head.is_empty() { Err(Error::NotArchive) } else { data("tar header") };
        }
        head.extend_from_slice(&h);
        let size = num(&h[124..136]).ok_or(Error::Data("tar header".into()))?;
        if matches!(h[156], b'L' | b'K' | b'x' | b'g' | b'X') {
            if size > 1 << 26 {
                return data("tar header");
            }
            let b = read_chunk(r, size.next_multiple_of(512) as usize)?;
            head.extend(b);
            continue;
        }
        if h[156] == b'S' {
            let mut more = h[482] != 0;
            while more {
                let mut x = [0u8; 512];
                r.read_exact(&mut x)?;
                more = x[504] != 0;
                head.extend_from_slice(&x);
            }
        }
        // Sparse files need the packed data at hand.
        let hl = head.len() as u64;
        let src: Source = std::sync::Arc::new(Padded { head: std::mem::take(&mut head), body: vec![] });
        let t = Tar::open(src, &OpenOpts::default())?;
        let t = t.as_any().downcast_ref::<Tar>().unwrap();
        let Some(e) = t.items.first() else { return data("tar header") };
        let e = e.clone();
        match &t.at[0] {
            Data::None | Data::Link(_) => sink(idx, &e, &mut io::empty())?,
            Data::Plain(_, n) => {
                let mut x = Exact { r: &mut *r, left: *n };
                sink(idx, &e, &mut x)?;
                io::copy(&mut x, &mut io::sink())?;
                let pad = n.next_multiple_of(512) - n;
                io::copy(&mut (&mut *r).take(pad), &mut io::sink())?;
            }
            Data::Sparse(..) => {
                let body = read_chunk(r, e.packed.unwrap_or(0) as usize)?;
                let mut hv = vec![0; hl as usize];
                t.src.exact(0, &mut hv)?;
                hv.extend(body);
                let t = Tar::open(std::sync::Arc::new(hv), &OpenOpts::default())?;
                sink(idx, &t.entries()[0], &mut t.stream(0)?)?;
            }
        }
        idx += 1;
    }
}
/// Header bytes followed by an endless run of zeros, so that sizes check out.
struct Padded {
    head: Vec<u8>,
    #[allow(dead_code)]
    body: Vec<u8>,
}
impl ReadAt for Padded {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        if off >= self.head.len() as u64 {
            b.fill(0);
            return Ok(b.len());
        }
        self.head.read_at(off, b)
    }
    fn len(&self) -> u64 {
        1 << 62
    }
}

// ---------------------------------------------------------------- writing

fn octal(f: &mut [u8], v: u64) {
    let n = f.len();
    if n > 8 && v >= 1 << (3 * (n - 1)) || n <= 8 && v >= 1 << (3 * (n - 1)) {
        f.fill(0);
        f[0] = 0x80;
        for i in 0..8.min(n - 1) {
            f[n - 1 - i] = (v >> (8 * i)) as u8;
        }
        return;
    }
    let s = format!("{v:0w$o}", w = n - 1);
    f[..n - 1].copy_from_slice(s.as_bytes());
    f[n - 1] = 0;
}
fn finish(h: &mut [u8; 512]) {
    h[148..156].fill(b' ');
    let s: u32 = h.iter().map(|&b| b as u32).sum();
    let t = format!("{s:06o}\0 ");
    h[148..156].copy_from_slice(t.as_bytes());
}
fn meta(w: &mut dyn Write, flag: u8, name: &str, b: &[u8], gnu: bool) -> Result<()> {
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    octal(&mut h[100..108], 0o644);
    octal(&mut h[108..116], 0);
    octal(&mut h[116..124], 0);
    octal(&mut h[124..136], b.len() as u64);
    octal(&mut h[136..148], 0);
    h[156] = flag;
    h[257..265].copy_from_slice(if gnu { b"ustar  \0" } else { b"ustar\x0000" });
    finish(&mut h);
    w.write_all(&h)?;
    w.write_all(b)?;
    w.write_all(&vec![0; b.len().next_multiple_of(512) - b.len()])?;
    Ok(())
}

pub fn create(items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn Write, prog: &mut dyn Progress) -> Result<()> {
    let pax = o.tar_format.eq_ignore_ascii_case("pax") || o.tar_format.eq_ignore_ascii_case("posix");
    for it in &items {
        let e = &it.e;
        if e.anti {
            continue;
        }
        prog.start(&e.path);
        let link = e.symlink.clone().or(e.hardlink.clone()).unwrap_or_default();
        let no_data = e.is_dir || !link.is_empty();
        let mut src: Rd = if no_data {
            Box::new(io::empty())
        } else {
            match open_src(&it.src, old) {
                Ok(r) => r,
                Err(er) if !matches!(it.src, ItemSrc::Old(_)) => {
                    prog.warn(&e.path, &er);
                    continue;
                }
                Err(er) => return Err(er),
            }
        };
        // The size goes in front, so unknown sizes are buffered.
        let size = if no_data {
            0
        } else if let Some(s) = e.size {
            s
        } else {
            let mut v = Vec::new();
            src.read_to_end(&mut v)?;
            let n = v.len() as u64;
            src = Box::new(io::Cursor::new(v));
            n
        };
        let mut name = e.path.clone();
        if e.is_dir {
            name.push('/');
        }
        let mut h = [0u8; 512];
        let mut recs = String::new();
        let mut rec = |k: &str, v: &str| {
            let base = k.len() + v.len() + 3;
            let mut n = base + 1;
            while n != base + n.to_string().len() {
                n = base + n.to_string().len();
            }
            recs += &format!("{n} {k}={v}\n");
        };
        for (f, v, max, k) in [(0usize, &name, 100usize, "path"), (157, &link, 100, "linkpath")] {
            let b = v.as_bytes();
            if b.len() <= max && (!pax || v.is_ascii()) {
                h[f..f + b.len()].copy_from_slice(b);
            } else if pax {
                rec(k, v);
                let k = b.len().min(max);
                h[f..f + k].copy_from_slice(&b[..k]);
            } else {
                let mut z = b.to_vec();
                z.push(0);
                meta(w, if f == 0 { b'L' } else { b'K' }, "././@LongLink", &z, true)?;
                h[f..f + max].copy_from_slice(&b[..max]);
            }
        }
        let mode = e.mode.map_or(if e.is_dir { 0o755 } else if e.attrib.unwrap_or(0) & 1 != 0 { 0o444 } else { 0o644 }, |m| m & 0o7777);
        octal(&mut h[100..108], mode as u64);
        octal(&mut h[108..116], 0);
        octal(&mut h[116..124], 0);
        octal(&mut h[124..136], size);
        let (s, ns) = e.mtime.filter(|_| o.keep_mtime).map_or((0, 0), to_unix);
        octal(&mut h[136..148], s.max(0) as u64);
        if pax && ns != 0 {
            rec("mtime", &format!("{s}.{:07}", ns / 100));
        }
        h[156] = if e.is_dir {
            b'5'
        } else if e.symlink.is_some() {
            b'2'
        } else if e.hardlink.is_some() {
            b'1'
        } else {
            b'0'
        };
        h[257..265].copy_from_slice(if pax { b"ustar\x0000" } else { b"ustar  \0" });
        for (f, v) in [(265, &e.user), (297, &e.group)] {
            let b = &v.as_bytes()[..v.len().min(31)];
            h[f..f + b.len()].copy_from_slice(b);
        }
        if !recs.is_empty() {
            meta(w, b'x', "@PaxHeader", recs.as_bytes(), false)?;
        }
        finish(&mut h);
        w.write_all(&h)?;
        let mut r = ProgRead { r: src, p: prog };
        let n = io::copy(&mut (&mut r).take(size), w)?;
        // A file that shrank while being read is padded to its promised size.
        io::copy(&mut io::repeat(0).take(size - n), w)?;
        w.write_all(&vec![0; (size.next_multiple_of(512) - size) as usize])?;
    }
    w.write_all(&[0; 1024])?;
    w.flush()?;
    Ok(())
}
