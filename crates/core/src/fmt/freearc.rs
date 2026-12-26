//! FreeArc archives (.arc with the signature ArC).
use crate::arc::*;
use crate::codec::{filters::*, freearc as fa, lzma_dec::LzmaDecoder, ppmd};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use cipher_::{InnerIvInit, KeyInit, StreamCipher};
use ctr::cipher as cipher_;
use std::io::{Cursor, Read};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
const SIG: u32 = 0x01_437241;
pub fn is_freearc(h: &[u8]) -> bool {
    h.len() > 16 && le32(h, 0) == SIG
}
/// Numbers of one to nine bytes, text that ends with zero.
struct Buf {
    b: Vec<u8>,
    p: usize,
}
impl Buf {
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        self.p = self.p.checked_add(n).ok_or_else(|| dat("FreeArc list"))?;
        self.b.get(self.p - n..self.p).ok_or_else(|| dat("FreeArc list"))
    }
    fn num(&mut self) -> Result<u64> {
        let k = self.b.get(self.p).ok_or_else(|| dat("FreeArc list"))?.trailing_ones() as usize;
        if k == 8 {
            self.p += 1;
            return Ok(le64(self.take(8)?, 0));
        }
        let b = self.take(k + 1)?;
        let mut w = [0; 8];
        w[..=k].copy_from_slice(b);
        Ok(u64::from_le_bytes(w) >> (k + 1))
    }
    fn word(&mut self) -> Result<u32> {
        Ok(le32(self.take(4)?, 0))
    }
    fn str(&mut self) -> Result<String> {
        let s = cstr(self.b.get(self.p..).unwrap_or(b"")).to_vec();
        self.p += s.len() + 1;
        Ok(String::from_utf8_lossy(&s).into_owned())
    }
    fn many<T>(&mut self, n: usize, f: impl Fn(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        (0..n).map(|_| f(self)).collect()
    }
    fn count(&mut self) -> Result<usize> {
        let n = self.num()? as usize;
        // Everything takes a byte at least.
        if n > self.b.len() { Err(dat("FreeArc list")) } else { Ok(n) }
    }
}
/// 64m, 1mb, 512k; a bare number is a power of two.
fn mem(s: &str) -> Option<u64> {
    let d = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    let n: u64 = s.get(..d)?.parse().ok()?;
    Some(match s[d..].trim_end_matches('b') {
        "" if s.ends_with('b') => n,
        "" | "^" => 1u64.checked_shl(n as u32)?,
        "k" => n << 10,
        "m" => n << 20,
        "g" => n << 30,
        _ => return None,
    })
}
fn num(s: &str) -> Option<u32> {
    s.parse().ok()
}
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()).collect()
}
struct Hush<R, C> {
    r: R,
    c: C,
}
impl<R: Read, C: StreamCipher> Read for Hush<R, C> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.r.read(b)?;
        self.c.apply_keystream(&mut b[..n]);
        Ok(n)
    }
}
/// Undoes the methods in the reverse order.
fn unpack(method: &str, mut r: Rd, o: &OpenOpts) -> Result<Rd> {
    for m in method.split('+').rev() {
        r = step(m, r, o)?;
    }
    Ok(r)
}
fn step(m: &str, r: Rd, o: &OpenOpts) -> Result<Rd> {
    let p: Vec<&str> = m.split(':').collect();
    let b = |r| ByteIn::new(r);
    Ok(match p[0] {
        "storing" => r,
        "lzma" => {
            let (mut dict, mut lc, mut lp, mut pb) = (64u64 << 20, 3, 0, 2);
            for x in &p[1..] {
                match x.get(..2) {
                    Some("lc") => lc = num(&x[2..]).unwrap_or(9),
                    Some("lp") => lp = num(&x[2..]).unwrap_or(9),
                    Some("pb") => pb = num(&x[2..]).unwrap_or(9),
                    _ => {
                        if let Some(n) = mem(x.strip_prefix('d').unwrap_or(x)).filter(|_| !x.bytes().all(|b| b.is_ascii_digit())) {
                            dict = n;
                        }
                    }
                }
            }
            if lc > 8 || lp > 4 || pb > 4 {
                return Err(dat("LZMA settings"));
            }
            let mut pr = vec![((pb * 5 + lp) * 9 + lc) as u8];
            pr.extend((dict.min(u32::MAX as u64) as u32).to_le_bytes());
            Box::new(LzmaDecoder::new(b(r), &pr, None)?)
        }
        "ppmd" => {
            let (mut order, mut size, mut mr) = (10, 48u64 << 20, 0);
            for (i, x) in p[1..].iter().enumerate() {
                match *x {
                    "r" => mr = 1,
                    "r2" => mr = 2,
                    x if x.starts_with('o') => order = num(&x[1..]).unwrap_or(10),
                    x if x.starts_with('m') && x.len() > 1 => size = mem(&x[1..]).unwrap_or(size),
                    x if i == 0 && num(x).is_some() => order = num(x).unwrap(),
                    x => size = mem(x).unwrap_or(size),
                }
            }
            if !(2..=64).contains(&order) || size > 0xffff_0000 {
                return Err(dat("PPMd settings"));
            }
            check_mem(size)?;
            Box::new(ppmd::Ppmd8Decoder::raw(b(r), size as u32, order, mr)?)
        }
        "tor" => fa::tornado(b(r))?,
        "grzip" => fa::grzip(b(r)),
        "rep" => fa::rep(b(r)),
        "delta" => fa::delta(b(r)),
        "mm" => fa::mm(b(r)),
        "tta" => fa::tta(b(r)),
        "exe" | "bcj" => Box::new(FilterRead::new(r, Filter::Bra(Bra::new(Branch::X86, false, 0)))),
        "dict" => {
            let size = p[1..].iter().find_map(|x| mem(x.strip_prefix('b').unwrap_or(x)).filter(|n| *n >= 1 << 16)).unwrap_or(64 << 20);
            fa::dict(b(r), size as usize)
        }
        "lzp" => {
            let (mut size, mut min, mut log, mut bar, mut least) = (8u64 << 20, 64, 18, i32::MAX as u64, 32);
            for x in &p[1..] {
                match (x.as_bytes().first(), x.get(1..)) {
                    (Some(b'b'), Some(y)) => size = mem(y).unwrap_or(size),
                    (Some(b'l'), Some(y)) => min = num(y).unwrap_or(min),
                    (Some(b'h'), Some(y)) => log = num(y).unwrap_or(log),
                    (Some(b'd'), Some(y)) => bar = mem(y).unwrap_or(bar),
                    (Some(b's'), Some(y)) => least = num(y).unwrap_or(least),
                    _ if x.ends_with('%') => {}
                    _ => match num(x) {
                        Some(n) => min = n,
                        None => size = mem(x).unwrap_or(size),
                    },
                }
            }
            if min == 0 || least == 0 || size > 1 << 31 {
                return Err(dat("LZP settings"));
            }
            fa::lzp(b(r), size as usize, min, log, bar.min(u32::MAX as u64) as u32, least)
        }
        "4x4" => {
            // Blocks of their own, packed by the method that follows.
            let k = p[1..].iter().position(|x| !x.bytes().take(2).any(|b| b.is_ascii_digit())).ok_or_else(|| dat("4x4 settings"))? + 1;
            let inner = p[k..].join(":");
            let mut r = b(r);
            let mut first = true;
            let o = o.clone();
            fa::Pull::new(move |out| {
                let mut w = |r: &mut ByteIn| -> Result<u32> {
                    let mut b = [0; 4];
                    r.read_exact(&mut b)?;
                    Ok(le32(&b, 0))
                };
                if std::mem::take(&mut first) && w(&mut r)? != 0 {
                    return Err(Error::Unsupported("this version of 4x4".into()));
                }
                if r.at_end()? {
                    return Ok(false);
                }
                let (size, z) = (w(&mut r)?, w(&mut r)? as usize);
                let d = read_chunk(&mut r, z)?;
                if d.len() != z {
                    return Err(dat("4x4"));
                }
                if size == u32::MAX {
                    *out = d;
                } else {
                    check_mem(size as u64)?;
                    step(&inner, Box::new(Cursor::new(d)), &o)?.take(size as u64).read_to_end(out)?;
                    if out.len() != size as usize {
                        return Err(dat("4x4"));
                    }
                }
                Ok(true)
            })
        }
        n if n.starts_with("aes") || n.starts_with("blowfish") || n.starts_with("twofish") || n.starts_with("serpent") => {
            let (name, mode) = n.split_once('/').unwrap_or((n, "ctr"));
            let (name, bits) = name.split_once('-').unwrap_or((name, "256"));
            let ks = num(bits).unwrap_or(0) as usize / 8;
            let get = |c: char| p[1..].iter().find_map(|x| x.strip_prefix(c)).unwrap_or("");
            let (iv, salt, code) = (unhex(get('i')), unhex(get('s')), unhex(get('c')));
            let n = num(get('n')).filter(|n| *n <= 10_000_000).ok_or_else(|| dat("encryption settings"))?;
            if mode != "ctr" || !matches!(name, "aes" | "blowfish" | "twofish" | "serpent") || ks > 64 {
                return Err(Error::Unsupported(format!("FreeArc encryption {}", p[0])));
            }
            let pw = o.pw()?;
            let mut k = vec![0; ks + code.len()];
            pbkdf2::pbkdf2::<hmac::Hmac<sha2::Sha512>>(pw.as_bytes(), &salt, n.max(1), &mut k).map_err(|_| dat("encryption settings"))?;
            if k[ks..] != code[..] {
                return Err(Error::WrongPassword);
            }
            macro_rules! go {
                ($t:ty, $f:ty) => {
                    Box::new(Hush { r, c: {
                        let c = KeyInit::new_from_slice(&k[..ks]).map_err(|_| dat("encryption settings"))?;
                        cipher_::StreamCipherCoreWrapper::from_core(ctr::CtrCore::<$t, $f>::inner_iv_slice_init(c, &iv).map_err(|_| dat("encryption settings"))?)
                    } })
                };
            }
            match (name, ks) {
                ("aes", 16) => go!(aes::Aes128, ctr::flavors::Ctr128LE),
                ("aes", 24) => go!(aes::Aes192, ctr::flavors::Ctr128LE),
                ("aes", 32) => go!(aes::Aes256, ctr::flavors::Ctr128LE),
                ("twofish", _) => go!(twofish::Twofish, ctr::flavors::Ctr128LE),
                ("serpent", _) => go!(serpent::Serpent, ctr::flavors::Ctr128LE),
                ("blowfish", _) => go!(blowfish::Blowfish, ctr::flavors::Ctr64LE),
                _ => return Err(dat("encryption settings")),
            }
        }
        n => return Err(Error::Unsupported(format!("FreeArc method {n}"))),
    })
}
struct Block {
    method: String,
    src: Source,
    files: std::ops::Range<usize>,
}
fn again(e: &Error) -> Error {
    match e {
        Error::Unsupported(s) => Error::Unsupported(s.clone()),
        Error::PasswordNeeded => Error::PasswordNeeded,
        Error::WrongPassword => Error::WrongPassword,
        e => Error::Data(e.to_string()),
    }
}
struct FreeArc {
    items: Vec<Entry>,
    blocks: Vec<Block>,
    /// Which block, and where in it.
    at: Vec<Option<(usize, u64)>>,
    props: Vec<(String, String)>,
    o: OpenOpts,
}
/// A block of the archive's own: method, packed bytes, size, checksum.
fn control(o: &OpenOpts, method: &str, src: Source, size: u64, crc: u32) -> Result<Buf> {
    if size > 1 << 30 {
        return Err(dat("FreeArc list"));
    }
    let mut b = vec![];
    unpack(method, Box::new(src.reader(0, src.len())), o)?.take(size).read_to_end(&mut b)?;
    if b.len() as u64 != size || !same(crc32fast::hash(&b), crc) {
        return Err(dat("FreeArc list"));
    }
    Ok(Buf { b, p: 0 })
}
pub fn open(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_freearc(&s.upto(0, 32)?) {
        return Err(Error::NotArchive);
    }
    // The last description is the footer's.
    let n = s.len().min(4096);
    let t = s.get(s.len() - n, n as usize)?;
    let k = t.windows(4).rposition(|w| le32(w, 0) == SIG).ok_or_else(|| dat("FreeArc footer"))?;
    if !same(crc32fast::hash(&t[k..t.len() - 4]), le32(&t, t.len() - 4)) {
        return Err(dat("FreeArc footer"));
    }
    let mut d = Buf { b: t[k + 4..].to_vec(), p: 0 };
    let ty = d.num()?;
    let (method, size, z, crc) = (d.str()?, d.num()?, d.num()?, d.word()?);
    let end = s.len() - n + k as u64;
    let foot = end.checked_sub(z).filter(|_| ty == 4).ok_or_else(|| dat("FreeArc footer"))?;
    let mut f = control(o, &method, section(&s, foot, z), size, crc)?;
    let mut a = FreeArc { items: vec![], blocks: vec![], at: vec![], props: vec![], o: o.clone() };
    let mut dirs = vec![];
    for _ in 0..f.count()? {
        let (ty, m, back, size, z, crc) = (f.num()?, f.str()?, f.num()?, f.num()?, f.num()?, f.word()?);
        if ty == 3 {
            dirs.push((m, foot.checked_sub(back).ok_or_else(|| dat("FreeArc footer"))?, size, z, crc));
        }
        if ty == 5 {
            a.props.push(("Recovery record".into(), "+".into()));
        }
    }
    let locked = f.take(1)?[0] != 0;
    if locked {
        a.props.push(("Locked".into(), "+".into()));
    }
    let l = f.count().unwrap_or(0);
    if let Ok(c) = f.take(l * 4) {
        let c: String = c.chunks(4).filter_map(|c| char::from_u32(le32(c, 0))).collect();
        if !c.is_empty() {
            a.props.push(("Comment".into(), c));
        }
    }
    let mut methods = std::collections::BTreeSet::new();
    for (m, pos, size, z, crc) in dirs {
        let mut d = control(o, &m, section(&s, pos, z), size, crc)?;
        let n = d.count()?;
        let counts = d.many(n, |d| d.num())?;
        let ms = d.many(n, |d| d.str())?;
        let offs = d.many(n, |d| d.num())?;
        let zs = d.many(n, |d| d.num())?;
        let k = d.count()?;
        let folders = d.many(k, |d| d.str())?;
        let total = counts.iter().try_fold(0u64, |a, b| a.checked_add(*b)).filter(|t| *t <= d.b.len() as u64).ok_or_else(|| dat("FreeArc list"))? as usize;
        let names = d.many(total, |d| d.str())?;
        let inside = d.many(total, |d| d.num())?;
        let sizes = d.many(total, |d| d.num())?;
        let times = d.many(total, |d| d.word())?;
        let isdir = d.many(total, |d| Ok(d.take(1)?[0] != 0))?;
        let crcs = d.many(total, |d| d.word())?;
        let mut i = 0;
        for b in 0..n {
            let from = a.items.len();
            let src = section(&s, pos.checked_sub(offs[b]).ok_or_else(|| dat("FreeArc list"))?, zs[b]);
            let mut at = 0u64;
            let locked = ms[b].contains("aes") || ms[b].contains("fish") || ms[b].contains("serpent");
            let short = ms[b].split('+').map(|m| m.split(':').next().unwrap_or("")).collect::<Vec<_>>().join(" ");
            for _ in 0..counts[b] {
                let dir = folders.get(inside[i] as usize).ok_or_else(|| dat("FreeArc list"))?;
                let p = if dir.is_empty() { names[i].clone() } else { format!("{dir}/{}", names[i]) }.replace('\\', "/");
                let mut e = if isdir[i] { Entry::dir(p) } else { Entry::file(p, sizes[i]) };
                e.mtime = (times[i] != 0).then(|| from_unix(times[i] as i64, 0));
                if isdir[i] {
                    a.at.push(None);
                } else {
                    e.crc = Some(crcs[i]);
                    e.method = short.clone();
                    e.encrypted = locked;
                    if counts[b] == 1 {
                        e.packed = Some(zs[b]);
                    }
                    a.at.push(Some((a.blocks.len(), at)));
                    at = at.checked_add(sizes[i]).ok_or_else(|| dat("FreeArc list"))?;
                }
                a.items.push(e);
                i += 1;
            }
            methods.insert(ms[b].split(":n").next().unwrap_or("").to_string());
            a.blocks.push(Block { method: ms[b].clone(), src, files: from..a.items.len() });
        }
    }
    a.props.push(("Method".into(), methods.into_iter().take(12).collect::<Vec<_>>().join(", ")));
    Ok(Box::new(a))
}
impl Archive for FreeArc {
    crate::arc_basics!("FreeArc");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some((b, at)) = self.at[i] else { return Ok(Box::new(std::io::empty())) };
        let size = self.items[i].size.unwrap_or(0);
        if size == 0 {
            return Ok(Box::new(std::io::empty()));
        }
        let b = &self.blocks[b];
        let mut r = unpack(&b.method, Box::new(b.src.reader(0, b.src.len())), &self.o)?;
        if std::io::copy(&mut (&mut r).take(at), &mut std::io::sink())? != at {
            return Err(dat("FreeArc block"));
        }
        Ok(Box::new(Exact { r, left: size }))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let want: std::collections::HashSet<usize> = want.iter().copied().collect();
        for b in &self.blocks {
            let Some(last) = b.files.clone().rev().find(|i| want.contains(i) && self.at[*i].is_some() && self.items[*i].size != Some(0)) else {
                for i in b.files.clone().filter(|i| want.contains(i)) {
                    sink.item(i, &self.items[i], Ok(&mut std::io::empty()))?;
                }
                continue;
            };
            let mut r = unpack(&b.method, Box::new(b.src.reader(0, b.src.len())), &self.o);
            for i in b.files.clone() {
                let e = &self.items[i];
                let size = if self.at[i].is_some() { e.size.unwrap_or(0) } else { 0 };
                if i > last || size == 0 {
                    if want.contains(&i) {
                        sink.item(i, e, Ok(&mut std::io::empty()))?;
                    }
                    continue;
                }
                match &mut r {
                    Ok(r) => {
                        let mut x = Exact { r: &mut *r, left: size };
                        if want.contains(&i) {
                            sink.item(i, e, Ok(&mut x))?;
                        }
                        // What was not read stands before the next file.
                        std::io::copy(&mut x, &mut std::io::sink()).ok();
                    }
                    Err(e2) if want.contains(&i) => sink.item(i, e, Err(again(e2)))?,
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
