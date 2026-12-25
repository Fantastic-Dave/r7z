//! Inno Setup installers, version 4.2.5 to 7, with the names of the files.
//! Layouts after innoextract (Daniel Scharrer, zlib licence) and exav (MIT).
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzma_dec::*};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::io::{self, Read};

fn dat(s: &str) -> Error {
    Error::Data(format!("Inno Setup: {s}"))
}
type Ver = (u32, u32, u32, u32);
const CALL: u16 = 1 << 4;
const ENC: u16 = 1 << 6;
const COMP: u16 = 1 << 7;
const ID: &[u8] = b"Inno Setup Setup Data (";

struct Piece {
    chunk: usize,
    at: u64,
    size: u64,
    call: bool,
    sum: Vec<u8>,
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct Chunk {
    first: u32,
    last: u32,
    at: u64,
    size: u64,
    flags: u16,
}
enum Key {
    None,
    /// Password in the form that is hashed.
    Rc4(Vec<u8>),
    ChaCha([u8; 32], [u8; 24]),
}
pub struct Inno {
    v: Ver,
    /// The data, or its slices: each with the length of its header.
    slices: Vec<(Source, u64, u64)>,
    chunks: Vec<Chunk>,
    pieces: Vec<Piece>,
    /// Entry to piece.
    items: Vec<Entry>,
    of: Vec<usize>,
    key: Key,
    props: Vec<(String, String)>,
}
fn version(b: &[u8]) -> Option<(Ver, bool)> {
    let r = b.strip_prefix(ID)?;
    let e = r.iter().position(|c| *c == b')')?;
    let mut n = std::str::from_utf8(&r[..e]).ok()?.split('.').map(|x| x.parse::<u32>().ok());
    let v = (n.next()??, n.next()??, n.next()??, n.next().unwrap_or(Some(0))?);
    let s = r[e + 1..].to_ascii_lowercase();
    Some((v, s.starts_with(b" (u)") || v >= (6, 3, 0, 0)))
}
/// Where the headers and the data are, from the table in the program.
fn table(src: &Source) -> Result<Option<(u64, u64)>> {
    let is = |x: u64| x < src.len() && src.upto(x, ID.len()).is_ok_and(|b| b == ID);
    let mut p = 0;
    while p < src.len().min(32 << 20) {
        let b = src.upto(p, (1 << 20) + 64)?;
        for i in 0..b.len().saturating_sub(64).min(1 << 20) {
            if b[i] != b'r' || !b[i..].starts_with(b"rDlPtS") {
                continue;
            }
            let t = &b[i..i + 64];
            if le32(t, 12) == 2 {
                let (x, y) = (le64(t, 40), le64(t, 48));
                if is(x) {
                    return Ok(Some((x, y)));
                }
            }
            for o in (12..52).step_by(4) {
                let x = le32(t, o) as u64;
                if x > 512 && is(x) {
                    return Ok(Some((x, le32(t, o + 4) as u64)));
                }
            }
        }
        p += 1 << 20;
    }
    Ok(None)
}
/// Reads a block of headers; gives its contents and its end.
fn block(src: &Source, at: u64, v: Ver) -> Result<(Vec<u8>, u64)> {
    let w = if v >= (6, 7, 0, 0) { 8 } else { 4 };
    let h = src.get(at, 5 + w)?;
    if crc32fast::hash(&h[4..]) != le32(&h, 0) && !cfg!(r7z_fuzz) {
        return Err(Error::Crc);
    }
    let size = if w == 8 { le64(&h, 4) } else { le32(&h, 4) as u64 };
    let start = at + 5 + w as u64;
    if size > src.len() || size > 1 << 30 {
        return Err(dat("header size"));
    }
    if h[4 + w] > 1 {
        return Err(Error::PasswordNeeded);
    }
    let raw = src.get(start, size as usize)?;
    let mut d = Vec::with_capacity(raw.len());
    for c in raw.chunks(4100) {
        if c.len() < 5 || crc32fast::hash(&c[4..]) != le32(c, 0) && !cfg!(r7z_fuzz) {
            return Err(Error::Crc);
        }
        d.extend(&c[4..]);
    }
    let end = start + size;
    if h[4 + w] == 0 {
        return Ok((d, end));
    }
    let b = |d: Vec<u8>| ByteIn::new(Box::new(io::Cursor::new(d)));
    let mut o = vec![];
    let lim = 1u64 << 30;
    if v >= (4, 1, 6, 0) {
        let props = d.get(..5).ok_or_else(|| dat("header"))?.to_vec();
        let r = LzmaDecoder::new(b(d[5..].to_vec()), &props, None)?.take(lim).read_to_end(&mut o);
        // It has no end marker: running out of data is the end.
        if o.is_empty() {
            r?;
        }
    } else {
        Inflate::new(b(d.get(2..).unwrap_or(b"").to_vec()), false).take(lim).read_to_end(&mut o)?;
    }
    Ok((o, end))
}
/// What 6.4 needs to decrypt, which lies among the header's fields.
fn crypt64(b: &[u8], v: Ver) -> Option<Vec<u8>> {
    let mut p = 0usize;
    let n = |c: bool| c as usize;
    let strings = 36 + n(v >= (6, 4, 2, 0));
    for _ in 0..strings {
        p = p.checked_add(4 + le32(b.get(p..p + 4)?, 0) as usize)?;
    }
    p += 24 + 12 + 28 + 20 + 9 + 1;
    b.get(p..p + 48).map(|x| x.to_vec())
}
pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.upto(0, 2)? != b"MZ" {
        return Err(Error::NotArchive);
    }
    let (s0, s1) = table(&src)?.ok_or(Error::NotArchive)?;
    let (v, uni) = version(&src.get(s0, 64)?).ok_or(Error::NotArchive)?;
    if v < (4, 2, 5, 0) {
        return unsup(format!("Inno Setup {}.{}.{}", v.0, v.1, v.2));
    }
    let mut p = s0 + 64;
    let mut crypt = None;
    if v >= (6, 5, 0, 0) {
        let h = src.get(p, 53)?;
        if h[4] != 0 {
            // Salt, rounds, nonce, check; put in the order of version 6.4.
            crypt = Some([&h[49..53], &h[5..49]].concat());
        }
        p += 53;
    }
    let (head, p) = block(&src, p, v)?;
    let (tab, _) = block(&src, p, v)?;
    let wide = if v >= (6, 5, 2, 0) { 4 } else { 0 };
    let sl = if v >= (6, 4, 0, 0) { 32 } else if v >= (5, 3, 9, 0) { 20 } else { 16 };
    let fa = 36 + wide + sl + 16;
    let old = ((5, 1, 13, 0)..(6, 4, 3, 0)).contains(&v);
    let es = fa + 1 + old as usize + ((6, 3, 0, 0)..(6, 4, 3, 0)).contains(&v) as usize;
    if tab.len() % es != 0 {
        return unsup(format!("Inno Setup {}.{}.{}.{}", v.0, v.1, v.2, v.3));
    }
    let (mut chunks, mut ids, mut pieces, mut times) = (vec![], HashMap::new(), vec![], vec![]);
    for e in tab.chunks(es) {
        let mut f = if old { le16(e, fa) } else { e[fa] as u16 };
        if v >= (6, 4, 3, 0) {
            f = (f >> 2 & 1) * CALL | (f >> 3 & 1) * ENC | (f >> 4 & 1) * COMP;
        }
        let k = 12 + wide;
        let c = Chunk { first: le32(e, 0), last: le32(e, 4), at: if wide > 0 { le64(e, 8) } else { le32(e, 8) as u64 }, size: le64(e, k + 16), flags: f & (ENC | COMP) };
        let id = *ids.entry(c.clone()).or_insert_with(|| {
            chunks.push(c);
            chunks.len() - 1
        });
        pieces.push(Piece { chunk: id, at: le64(e, k), size: le64(e, k + 8), call: f & CALL != 0, sum: e[k + 24..k + 24 + sl].to_vec() });
        times.push(le64(e, k + 24 + sl));
    }
    let names = names(&head, uni, pieces.len());
    // The data: behind the headers, or in files next to the program.
    let mut slices = vec![];
    if s1 != 0 {
        slices.push((section(&src, s1, src.len().saturating_sub(s1)), 0, src.len().saturating_sub(s1)));
    } else {
        let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
        let most = chunks.iter().map(|c| c.last).max().unwrap_or(0).min(9999);
        // Either every slice is a number, or each number has several letters.
        let several = (o.volumes)(&format!("{stem}-1a.bin")).is_some();
        let mut per = 26;
        for i in 0..=most {
            let mut n = if several { format!("{stem}-{}{}.bin", i / per + 1, (b'a' + (i % per) as u8) as char) } else { format!("{stem}-{}.bin", i + 1) };
            let mut s = (o.volumes)(&n);
            if s.is_none() && several && per == 26 && i > 0 {
                per = i;
                n = format!("{stem}-2a.bin");
                s = (o.volumes)(&n);
            }
            let s = s.ok_or_else(|| Error::Msg(format!("Cannot find the file {n}")))?;
            let h = s.get(0, 16)?;
            let (hl, size) = match &h[..8] {
                b"idska32\x1a" => (12, le32(&h, 8) as u64),
                b"idska64\x1a" => (16, le64(&h, 8)),
                _ => return Err(dat("data file")),
            };
            slices.push((s, hl, size));
        }
    }
    let mut key = Key::None;
    if chunks.iter().any(|c| c.flags & ENC != 0) {
        let pw = o.pw()?;
        let raw: Vec<u8> = if uni { pw.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() } else { pw.into_bytes() };
        key = Key::Rc4(raw.clone());
        if v >= (6, 4, 0, 0) {
            let c = crypt.or_else(|| crypt64(&head, v)).ok_or_else(|| dat("encryption"))?;
            let (test, salt, n) = (le32(&c, 0), &c[4..20], le32(&c, 20));
            if n > 10_000_000 {
                return Err(dat("encryption"));
            }
            let mut k = [0; 32];
            pbkdf2::pbkdf2_hmac::<sha2::Sha256>(&raw, salt, n, &mut k);
            let nonce: [u8; 24] = c[24..48].try_into().unwrap();
            // The check is made as if for a chunk no installer can have.
            let mut t = [0; 4];
            xor(&k, &nonce, 0, !0, &mut t);
            if u32::from_le_bytes(t) != test && !cfg!(r7z_fuzz) {
                return Err(Error::WrongPassword);
            }
            key = Key::ChaCha(k, nonce);
        }
    }
    let (mut items, mut of, mut seen, mut used) = (vec![], vec![], HashSet::new(), HashSet::new());
    let mut add = |i: usize, name: String| {
        let (c, p) = (&chunks[pieces[i].chunk], &pieces[i]);
        let mut n = name.clone();
        let mut k = 2;
        while !seen.insert(n.to_lowercase()) {
            n = match name.rsplit_once('.').filter(|x| !x.1.contains('/')) {
                Some((a, b)) => format!("{a}~{k}.{b}"),
                None => format!("{name}~{k}"),
            };
            k += 1;
        }
        let mut e = Entry::file(n, p.size);
        e.mtime = Some(times[i]).filter(|t| *t > 1 << 56 && *t < 1 << 58);
        e.encrypted = c.flags & ENC != 0;
        e.block = Some(p.chunk);
        e.method = if c.flags & COMP == 0 { "Copy" } else { "" }.into();
        items.push(e);
        of.push(i);
    };
    for (i, n) in names {
        if used.insert((i, n.clone())) {
            add(i, n);
        }
    }
    let have: HashSet<usize> = used.iter().map(|x| x.0).collect();
    for i in (0..pieces.len()).filter(|i| !have.contains(i)) {
        add(i, format!("unnamed/{i:05}"));
    }
    let mut x = Inno { v, slices, chunks, pieces, items, of, key, props: vec![("Version".into(), format!("{}.{}.{}", v.0, v.1, v.2))] };
    let how: Vec<&str> = (0..x.chunks.len()).map(|c| if x.chunks[c].flags & COMP == 0 { "Copy" } else { x.method(c).unwrap_or("") }).collect();
    for e in &mut x.items {
        e.method = how[e.block.unwrap()].into();
    }
    if x.items.is_empty() {
        return Err(Error::NotArchive);
    }
    Ok(Box::new(x))
}
/// Places of files from the script's list of files. That list changes with
/// every version, so its shape is found from what repeats: some strings, of
/// which the second is the destination and begins with a constant such as
/// "{app}", then numbers with the file's place at a fixed distance.
fn names(b: &[u8], uni: bool, n: usize) -> Vec<(usize, String)> {
    let wide = if uni { 2 } else { 1 };
    let str_at = |p: usize| -> Option<(usize, usize)> {
        let l = le32(b.get(p..p + 4)?, 0) as usize;
        (l < 1 << 16 && l % wide == 0 && p + 4 + l <= b.len()).then_some((p + 4, l))
    };
    let mut cand = vec![];
    for p in 4..b.len().saturating_sub(8) {
        if b[p + 4] == b'{' && (!uni || b[p + 5] == 0) && b[p - 4..p] == [0; 4] && b[p + 3] == 0 && b[p + 2] == 0 && str_at(p).is_some_and(|x| x.1 >= 3 * wide) {
            cand.push(p);
        }
    }
    // End of `k` strings, the first being the empty one before the name.
    let skip = |p: usize, k: usize| -> Option<usize> {
        let mut q = p;
        for _ in 1..k {
            let (s, l) = str_at(q)?;
            q = s + l;
        }
        Some(q)
    };
    let place = |q: usize, l: usize| b.get(q + l..q + l + 4).map(|x| le32(x, 0) as usize).filter(|x| *x < n);
    let mut votes: HashMap<(usize, usize, usize), usize> = HashMap::new();
    for w in cand.windows(2).take(4000) {
        for k in 7..=18 {
            let Some(q) = skip(w[0], k) else { break };
            let Some(t) = (w[1] - 4).checked_sub(q).filter(|t| (30..160).contains(t)) else { continue };
            let Some(q2) = skip(w[1], k) else { continue };
            for l in [20, 53] {
                if let (Some(a), Some(b)) = (place(q, l), place(q2, l)) {
                    if a != b && l + 5 < t {
                        *votes.entry((k, l, t)).or_default() += 1 + (b == a + 1) as usize;
                    }
                }
            }
        }
    }
    let best = votes.iter().max_by_key(|(s, v)| (**v, std::cmp::Reverse(**s)));
    let (k, l, t) = match best {
        Some((s, v)) if *v >= 2 || n == 1 || cand.len() < 6 => *s,
        _ => (10, 20, 0),
    };
    let mut out = vec![];
    let mut chain = false;
    for (i, p) in cand.iter().enumerate() {
        let Some(q) = skip(*p, k) else { continue };
        let next = cand.get(i + 1).is_some_and(|x| t != 0 && *x == q + t + 4);
        let ok = next || chain || t == 0;
        chain = next;
        let (true, Some(at)) = (ok, place(q, l)) else { continue };
        let (s, len) = str_at(*p).unwrap();
        let s = if uni { utf16le(&b[s..s + len]) } else { encoding_rs::WINDOWS_1252.decode_without_bom_handling(&b[s..s + len]).0.into_owned() };
        out.push((at, path(&s)));
    }
    out
}
/// "{app}\a.txt" to "app/a.txt"; a constant with a default gives the default.
fn path(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '{' {
            o.push(if c == '\\' { '/' } else { c });
            continue;
        }
        if it.peek() == Some(&'{') {
            it.next();
            o.push('{');
            continue;
        }
        let (mut x, mut deep) = (String::new(), 1);
        for c in it.by_ref() {
            deep += (c == '{') as i32 - (c == '}') as i32;
            if deep == 0 {
                break;
            }
            x.push(c);
        }
        let x = x.split_once('|').map_or(x.clone(), |y| y.0.to_string());
        o += &x.chars().map(|c| if c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$' | '%') { c } else { '_' }).collect::<String>();
    }
    o.split('/').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("/")
}
fn xor(k: &[u8; 32], base: &[u8; 24], at: u64, slice: u32, b: &mut [u8]) {
    use chacha20::cipher::{KeyIvInit, StreamCipher};
    chacha20::XChaCha20::new(k.into(), &nonce(base, at, slice).into()).apply_keystream(b);
}
fn nonce(base: &[u8; 24], at: u64, slice: u32) -> [u8; 24] {
    let mut n = *base;
    n.iter_mut().zip(at.to_le_bytes().into_iter().chain(slice.to_le_bytes())).for_each(|(a, b)| *a ^= b);
    n
}
struct Rc4 {
    r: Rd,
    s: [u8; 256],
    i: u8,
    j: u8,
}
impl Rc4 {
    fn new(r: Rd, key: &[u8]) -> Self {
        let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        let mut c = Rc4 { r, s, i: 0, j: 0 };
        for _ in 0..1000 {
            c.next();
        }
        c
    }
    fn next(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        self.j = self.j.wrapping_add(self.s[self.i as usize]);
        self.s.swap(self.i as usize, self.j as usize);
        self.s[self.s[self.i as usize].wrapping_add(self.s[self.j as usize]) as usize]
    }
}
impl Read for Rc4 {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        for x in &mut b[..n] {
            *x ^= self.next();
        }
        Ok(n)
    }
}
struct Cha(Rd, chacha20::XChaCha20);
impl Read for Cha {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        use chacha20::cipher::StreamCipher;
        let n = self.0.read(b)?;
        self.1.apply_keystream(&mut b[..n]);
        Ok(n)
    }
}
impl Inno {
    fn chunk(&self, k: usize) -> Result<Rd> {
        let c = &self.chunks[k];
        let mut v = vec![];
        let salt = if c.flags & ENC != 0 && self.v < (6, 4, 0, 0) { 8 } else { 0 };
        // The size leaves out the mark and the salt.
        let mut left = c.size.saturating_add(4 + salt);
        for i in c.first..=c.last {
            let (s, h, size) = self.slices.get(i as usize).ok_or_else(|| dat("a data file is missing"))?;
            let at = if i == c.first { c.at } else { *h };
            let n = left.min(size.min(&s.len()).saturating_sub(at));
            v.push(section(s, at, n));
            left -= n;
            if left == 0 {
                break;
            }
        }
        let s = Concat::new(v);
        if s.upto(0, 4)? != b"zlb\x1a" {
            return Err(dat("data not found"));
        }
        let r: Rd = Box::new(s.reader(4 + salt, s.len().saturating_sub(4 + salt)));
        if c.flags & ENC == 0 {
            return Ok(r);
        }
        Ok(match &self.key {
            Key::None => return Err(Error::PasswordNeeded),
            Key::Rc4(p) => {
                use sha1::Digest;
                let m = [&s.get(4, 8)?[..], p].concat();
                let k = if self.v >= (5, 3, 9, 0) { sha1::Sha1::digest(&m).to_vec() } else { md5::Md5::digest(&m).to_vec() };
                Box::new(Rc4::new(r, &k))
            }
            Key::ChaCha(k, n) => {
                use chacha20::cipher::KeyIvInit;
                Box::new(Cha(r, chacha20::XChaCha20::new(k.into(), &nonce(n, c.at, c.first).into())))
            }
        })
    }
    fn method(&self, k: usize) -> Result<&'static str> {
        let mut h = [0; 6];
        read_full(&mut self.chunk(k)?, &mut h)?;
        Ok(match h {
            [b'B', b'Z', b'h', ..] => "BZip2",
            [0x78, ..] => "Deflate",
            [0..=40, 1 | 2 | 0x80..=0xff, ..] => "LZMA2",
            _ => "LZMA",
        })
    }
    fn unpack(&self, k: usize) -> Result<Rd> {
        let mut r = self.chunk(k)?;
        if self.chunks[k].flags & COMP == 0 {
            return Ok(r);
        }
        let mut h = [0; 5];
        let how = self.method(k)?;
        read_full(&mut r, &mut h[..match how {
            "LZMA" => 5,
            "LZMA2" => 1,
            "Deflate" => 2,
            _ => 0,
        }])?;
        let r = ByteIn::new(r);
        Ok(match how {
            "LZMA" => Box::new(LzmaDecoder::new(r, &h, None)?),
            "LZMA2" => Box::new(Lzma2Decoder::new(r, h[0], None)?),
            "Deflate" => Box::new(Inflate::new(r, false)),
            _ => Box::new(Bzip2Decoder::new(r, 1)),
        })
    }
    fn file<'a>(&self, i: usize, r: &'a mut dyn Read) -> File<'a> {
        let p = &self.pieces[self.of[i]];
        File { r, left: p.size, call: p.call, flip: self.v >= (5, 3, 9, 0), old: self.v < (5, 2, 0, 0), pos: 0, st: (0, 0), buf: vec![], at: 0, sum: Sum::new(self.v), want: p.sum.clone() }
    }
}
enum Sum {
    A(md5::Md5),
    B(sha1::Sha1),
    C(sha2::Sha256),
}
impl Sum {
    fn new(v: Ver) -> Self {
        if v >= (6, 4, 0, 0) {
            Sum::C(Default::default())
        } else if v >= (5, 3, 9, 0) {
            Sum::B(Default::default())
        } else {
            Sum::A(Default::default())
        }
    }
    fn add(&mut self, b: &[u8]) {
        use sha1::Digest;
        match self {
            Sum::A(x) => x.update(b),
            Sum::B(x) => x.update(b),
            Sum::C(x) => x.update(b),
        }
    }
    fn done(&self) -> Vec<u8> {
        use sha1::Digest;
        match self {
            Sum::A(x) => x.clone().finalize().to_vec(),
            Sum::B(x) => x.clone().finalize().to_vec(),
            Sum::C(x) => x.clone().finalize().to_vec(),
        }
    }
}
/// One file, its call addresses restored and its checksum checked.
struct File<'a> {
    r: &'a mut dyn Read,
    left: u64,
    call: bool,
    flip: bool,
    old: bool,
    pos: u32,
    /// Of the old filter: what is left of an address, and the address.
    st: (u8, u32),
    buf: Vec<u8>,
    at: usize,
    sum: Sum,
    want: Vec<u8>,
}
impl File<'_> {
    fn fill(&mut self) -> io::Result<()> {
        // Whole blocks of 64 KB, which the filter does not look across.
        let n = self.left.min(1 << 16) as usize;
        self.buf.resize(n, 0);
        self.at = 0;
        if read_full(self.r, &mut self.buf)? < n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        if self.call && self.old {
            for b in &mut self.buf {
                if self.st.0 == 0 {
                    if matches!(b, 0xe8 | 0xe9) {
                        self.st = (4, (self.pos.wrapping_add(5)).wrapping_neg());
                    }
                } else {
                    self.st.1 = self.st.1.wrapping_add(*b as u32);
                    *b = self.st.1 as u8;
                    self.st.1 >>= 8;
                    self.st.0 -= 1;
                }
                self.pos = self.pos.wrapping_add(1);
            }
        } else if self.call {
            let b = &mut self.buf;
            let mut i = 0;
            while i + 5 <= b.len() {
                if !matches!(b[i], 0xe8 | 0xe9) {
                    i += 1;
                    continue;
                }
                if matches!(b[i + 4], 0 | 0xff) {
                    let rel = (le32(b, i + 1) & 0xffffff).wrapping_sub(self.pos.wrapping_add(i as u32 + 5) & 0xffffff);
                    b[i + 1..i + 4].copy_from_slice(&rel.to_le_bytes()[..3]);
                    if self.flip && rel & 0x800000 != 0 {
                        b[i + 4] = !b[i + 4];
                    }
                }
                i += 5;
            }
            self.pos = self.pos.wrapping_add(n as u32);
        }
        self.sum.add(&self.buf);
        if self.left == 0 && self.sum.done() != self.want && !cfg!(r7z_fuzz) {
            return Err(Error::Crc.into());
        }
        Ok(())
    }
}
impl Read for File<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.at == self.buf.len() {
            if self.left == 0 || b.is_empty() {
                return Ok(0);
            }
            self.fill()?;
        }
        let n = b.len().min(self.buf.len() - self.at);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Archive for Inno {
    fn kind(&self) -> &'static str {
        "Inno"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let p = &self.pieces[self.of[i]];
        check_mem(p.size)?;
        let mut r = self.unpack(p.chunk)?;
        io::copy(&mut (&mut r).take(p.at), &mut io::sink())?;
        let mut v = vec![];
        self.file(i, &mut r).read_to_end(&mut v)?;
        Ok(Box::new(io::Cursor::new(v)))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let mut w = want.to_vec();
        w.sort_by_key(|i| (self.pieces[self.of[*i]].chunk, self.pieces[self.of[*i]].at));
        let mut cur: Option<(usize, u64, Rd)> = None;
        for i in w {
            let e = &self.items[i];
            let p = &self.pieces[self.of[i]];
            if cur.as_ref().is_none_or(|c| c.0 != p.chunk || c.1 > p.at) {
                cur = None;
                match self.unpack(p.chunk) {
                    Ok(r) => cur = Some((p.chunk, 0, r)),
                    Err(x) => {
                        sink.item(i, e, Err(x))?;
                        continue;
                    }
                }
            }
            let (_, pos, r) = cur.as_mut().unwrap();
            let gap = p.at - *pos;
            match io::copy(&mut r.by_ref().take(gap), &mut io::sink()) {
                Ok(n) if n == gap => {}
                x => {
                    sink.item(i, e, Err(x.err().map_or(dat("data ends too early"), |e| e.into())))?;
                    cur = None;
                    continue;
                }
            }
            let mut f = self.file(i, r);
            sink.item(i, e, Ok(&mut f))?;
            // What was read ahead is known only if all of the file was.
            if f.left == 0 { *pos = p.at + p.size } else { cur = None }
        }
        Ok(())
    }
}
