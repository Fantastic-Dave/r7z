//! Encrypted disks: LUKS 1 and 2, and BitLocker.
use super::fs::{Blocks, Cached};
use super::json;
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use sha2::{Digest, Sha256};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// AES with a key of 16, 24 or 32 bytes.
enum Aes {
    A(aes::Aes128),
    B(aes::Aes192),
    C(aes::Aes256),
}
impl Aes {
    fn new(k: &[u8]) -> Result<Aes> {
        Ok(match k.len() {
            16 => Aes::A(aes::Aes128::new_from_slice(k).unwrap()),
            24 => Aes::B(aes::Aes192::new_from_slice(k).unwrap()),
            32 => Aes::C(aes::Aes256::new_from_slice(k).unwrap()),
            _ => return Err(dat("key length")),
        })
    }
    fn enc(&self, b: &mut [u8]) {
        let b = GenericArray::from_mut_slice(b);
        match self {
            Aes::A(c) => c.encrypt_block(b),
            Aes::B(c) => c.encrypt_block(b),
            Aes::C(c) => c.encrypt_block(b),
        }
    }
    fn dec(&self, b: &mut [u8]) {
        let b = GenericArray::from_mut_slice(b);
        match self {
            Aes::A(c) => c.decrypt_block(b),
            Aes::B(c) => c.decrypt_block(b),
            Aes::C(c) => c.decrypt_block(b),
        }
    }
    fn cbc(&self, iv: &[u8; 16], b: &mut [u8]) {
        let mut last = *iv;
        for x in b.chunks_exact_mut(16) {
            let c: [u8; 16] = x[..].try_into().unwrap();
            self.dec(x);
            x.iter_mut().zip(last).for_each(|(a, b)| *a ^= b);
            last = c;
        }
    }
}
/// How the sectors of a disk are locked.
enum Lock {
    Xts(Aes, Aes),
    /// The number of the sector is the start value, 4 or 8 bytes of it.
    Cbc(Aes, bool),
    Essiv(Aes, Aes),
    /// BitLocker: the place, encrypted, is the start value.
    Place(Aes, Aes),
    Elephant(Aes, Aes, Aes),
}
impl Lock {
    fn open(&self, n: u64, b: &mut [u8]) {
        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&n.to_le_bytes());
        match self {
            Lock::Xts(d, t) => {
                t.enc(&mut iv);
                let mut t = u128::from_le_bytes(iv);
                for x in b.chunks_exact_mut(16) {
                    let w = t.to_le_bytes();
                    x.iter_mut().zip(w).for_each(|(a, b)| *a ^= b);
                    d.dec(x);
                    x.iter_mut().zip(w).for_each(|(a, b)| *a ^= b);
                    t = t << 1 ^ if t >> 127 != 0 { 0x87 } else { 0 };
                }
            }
            Lock::Cbc(d, wide) => {
                if !wide {
                    iv[4..8].fill(0);
                }
                d.cbc(&iv, b);
            }
            Lock::Essiv(d, e) => {
                e.enc(&mut iv);
                d.cbc(&iv, b);
            }
            Lock::Place(d, e) => {
                iv[..8].copy_from_slice(&(n * b.len() as u64).to_le_bytes());
                e.enc(&mut iv);
                d.cbc(&iv, b);
            }
            Lock::Elephant(d, e, s) => {
                iv[..8].copy_from_slice(&(n * b.len() as u64).to_le_bytes());
                let mut k = [0u8; 32];
                k[..16].copy_from_slice(&iv);
                k[16..].copy_from_slice(&iv);
                k[31] = 0x80;
                e.enc(&mut iv);
                d.cbc(&iv, b);
                let (x, y) = k.split_at_mut(16);
                s.enc(x);
                s.enc(y);
                let mut w: Vec<u32> = b.chunks_exact(4).map(|c| le32(c, 0)).collect();
                let l = w.len();
                for i in 0..3 * l {
                    let i = i % l;
                    w[i] = w[i].wrapping_add(w[(i + 2) % l] ^ w[(i + 5) % l].rotate_left([0, 10, 0, 25][i % 4]));
                }
                for i in 0..5 * l {
                    let i = i % l;
                    w[i] = w[i].wrapping_add(w[(i + l - 2) % l] ^ w[(i + l - 5) % l].rotate_left([9, 0, 13, 0][i % 4]));
                }
                for (i, c) in b.chunks_exact_mut(4).enumerate() {
                    c.copy_from_slice(&w[i].to_le_bytes());
                }
                b.iter_mut().enumerate().for_each(|(i, c)| *c ^= k[i % 32]);
            }
        }
    }
}
struct Disk {
    s: Source,
    l: Lock,
    /// Bytes to a sector, and what is added to its number.
    ss: u64,
    first: u64,
    step: u64,
}
const BIG: u64 = 1 << 16;
impl Blocks for Disk {
    fn block_size(&self) -> u64 {
        BIG
    }
    fn len(&self) -> u64 {
        self.s.len() / self.ss * self.ss
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let mut b = self.s.upto(i * BIG, BIG.min(self.len() - i * BIG) as usize)?;
        for (k, x) in b.chunks_exact_mut(self.ss as usize).enumerate() {
            self.l.open(self.first + (i * BIG / self.ss + k as u64) * self.step, x);
        }
        Ok(b)
    }
}
fn result(kind: &'static str, o: &OpenOpts, s: Source, props: Vec<(String, String)>) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new(kind);
    let stem = o.name.rsplit(['/', '\\']).next().unwrap_or("");
    let stem = stem.rsplit_once('.').map_or(stem, |x| x.0);
    let mut e = Entry::file(format!("{}.img", if stem.is_empty() { "disk" } else { stem }), s.len());
    e.encrypted = true;
    e.method = props.iter().find(|p| p.0 == "Method").map_or(String::new(), |p| p.1.clone());
    a.add(e, Some(s));
    a.props = props;
    a.main = Some(0);
    a.done()
}

// -------------------------------------------------------------------- LUKS

pub fn is_luks(h: &[u8]) -> bool {
    h.starts_with(b"LUKS\xba\xbe")
}
fn pbkdf(hash: &str, pw: &[u8], salt: &[u8], n: u32, out: &mut [u8]) -> Result<()> {
    if n == 0 || n > 200_000_000 {
        return Err(dat("LUKS iterations"));
    }
    let r = match hash {
        "sha1" => pbkdf2::pbkdf2::<hmac::Hmac<sha1::Sha1>>(pw, salt, n, out),
        "sha256" => pbkdf2::pbkdf2::<hmac::Hmac<Sha256>>(pw, salt, n, out),
        "sha512" => pbkdf2::pbkdf2::<hmac::Hmac<sha2::Sha512>>(pw, salt, n, out),
        "ripemd160" => pbkdf2::pbkdf2::<hmac::Hmac<ripemd::Ripemd160>>(pw, salt, n, out),
        h => return unsup(format!("LUKS with {h}")),
    };
    r.map_err(|_| dat("LUKS key"))
}
/// Puts together a key that was split into many stripes.
fn merge(hash: &str, d: &[u8], len: usize) -> Result<Vec<u8>> {
    let mut k = vec![0u8; len];
    let n = d.len() / len;
    for (i, s) in d.chunks_exact(len).enumerate() {
        k.iter_mut().zip(s).for_each(|(a, b)| *a ^= b);
        if i + 1 == n {
            break;
        }
        macro_rules! spread {
            ($h:ty) => {{
                let w = <$h as Digest>::output_size();
                for (j, c) in k.chunks_mut(w).enumerate() {
                    let h = <$h>::new().chain_update((j as u32).to_be_bytes()).chain_update(&*c).finalize();
                    let l = c.len();
                    c.copy_from_slice(&h[..l]);
                }
            }};
        }
        match hash {
            "sha1" => spread!(sha1::Sha1),
            "sha256" => spread!(Sha256),
            "sha512" => spread!(sha2::Sha512),
            "ripemd160" => spread!(ripemd::Ripemd160),
            h => return unsup(format!("LUKS with {h}")),
        }
    }
    Ok(k)
}
fn cipher(name: &str, k: &[u8]) -> Result<Lock> {
    let half = k.len() / 2;
    Ok(match name {
        "aes-xts-plain64" | "aes-xts-plain" => Lock::Xts(Aes::new(&k[..half])?, Aes::new(&k[half..])?),
        "aes-cbc-plain" => Lock::Cbc(Aes::new(k)?, false),
        "aes-cbc-plain64" => Lock::Cbc(Aes::new(k)?, true),
        "aes-cbc-essiv:sha256" => Lock::Essiv(Aes::new(k)?, Aes::new(&Sha256::digest(k))?),
        n => return unsup(format!("LUKS with {n}")),
    })
}
fn disk(s: Source, l: Lock, ss: u64, first: u64) -> Source {
    Cached::new(Disk { s, l, ss, first, step: ss / 512 })
}
pub fn open_luks(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 592)?;
    if !is_luks(&h) {
        return Err(Error::NotArchive);
    }
    match be16(&h, 6) {
        1 => luks1(s, &h, o),
        2 => luks2(s, o),
        _ => unsup("this version of LUKS"),
    }
}
fn luks1(s: Source, h: &[u8], o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let t = |a: usize| text(cstr(&h[a..a + 32]));
    let name = format!("{}-{}", t(8), t(40));
    let hash = t(72);
    let (data, len) = (be32(h, 104) as u64 * 512, be32(h, 108) as usize);
    if !(16..=64).contains(&len) {
        return Err(dat("LUKS header"));
    }
    let pw = o.pw()?;
    for i in 0..8 {
        let k = &h[208 + i * 48..][..48];
        let n = be32(k, 44) as usize;
        if be32(k, 0) != 0x00ac71f3 || n == 0 || n > 1 << 16 {
            continue;
        }
        let mut key = vec![0; len];
        pbkdf(&hash, pw.as_bytes(), &k[8..40], be32(k, 4), &mut key)?;
        let l = (len * n).next_multiple_of(512) as u64;
        let m = disk(section(&s, be32(k, 40) as u64 * 512, l), cipher(&name, &key)?, 512, 0).get(0, len * n)?;
        let key = merge(&hash, &m, len)?;
        let mut d = [0; 20];
        pbkdf(&hash, &key, &h[132..164], be32(h, 164), &mut d)?;
        if d == h[112..132] {
            let img = disk(section(&s, data, s.len().saturating_sub(data)), cipher(&name, &key)?, 512, 0);
            return result("Luks", o, img, vec![("Version".into(), "1".into()), ("Method".into(), name)]);
        }
    }
    Err(Error::WrongPassword)
}
fn luks2(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 4096)?;
    let size = be64(&h, 8).clamp(4096, 4 << 20);
    let j = s.get(4096, size as usize - 4096)?;
    let e = || dat("LUKS header");
    let j = json::parse(cstr(&j)).ok_or_else(e)?;
    let b64 = |x: Option<&json::J>| -> Result<Vec<u8>> { Ok(super::mail::base64(x.and_then(|x| x.str()).ok_or_else(e)?.as_bytes())) };
    let num = |x: &json::J, k: &str| x.get(k).and_then(|v| v.u64()).ok_or_else(e);
    let seg = &j.get("segments").and_then(|s| s.obj().first()).ok_or_else(e)?.1;
    let name = seg.get("encryption").and_then(|x| x.str()).ok_or_else(e)?;
    let (data, ss, tweak) = (num(seg, "offset")?, num(seg, "sector_size")?, num(seg, "iv_tweak").unwrap_or(0));
    if !matches!(ss, 512 | 1024 | 2048 | 4096) {
        return Err(e());
    }
    if seg.get("integrity").is_some() {
        return unsup("LUKS with integrity");
    }
    let pw = o.pw()?;
    let mut why = None;
    for (id, k) in j.get("keyslots").ok_or_else(e)?.obj() {
        // Slots of tokens and such may fail; another may fit.
        let r = (|| -> Result<Option<Vec<u8>>> {
            let (kdf, af, area) = (k.get("kdf").ok_or_else(e)?, k.get("af").ok_or_else(e)?, k.get("area").ok_or_else(e)?);
            let salt = b64(kdf.get("salt"))?;
            let kl = num(area, "key_size")? as usize;
            let mut key = vec![0; kl.min(128)];
            match kdf.get("type").and_then(|t| t.str()).ok_or_else(e)? {
                "pbkdf2" => pbkdf(kdf.get("hash").and_then(|t| t.str()).ok_or_else(e)?, pw.as_bytes(), &salt, num(kdf, "iterations")? as u32, &mut key)?,
                t @ ("argon2i" | "argon2id") => {
                    let mem = num(kdf, "memory")?;
                    check_mem(mem << 10)?;
                    let p = argon2::Params::new(mem as u32, num(kdf, "time")? as u32, num(kdf, "cpus")? as u32, Some(key.len())).map_err(|_| e())?;
                    let a = if t == "argon2i" { argon2::Algorithm::Argon2i } else { argon2::Algorithm::Argon2id };
                    argon2::Argon2::new(a, argon2::Version::V0x13, p).hash_password_into(pw.as_bytes(), &salt, &mut key).map_err(|_| e())?;
                }
                t => return unsup(format!("LUKS with {t}")),
            }
            let (len, n) = (num(k, "key_size")? as usize, num(af, "stripes")? as usize);
            if len == 0 || len > 128 || n == 0 || n > 1 << 16 {
                return Err(e());
            }
            let l = (len * n).next_multiple_of(512) as u64;
            let area = disk(section(&s, num(area, "offset")?, l), cipher(area.get("encryption").and_then(|x| x.str()).ok_or_else(e)?, &key)?, 512, 0).get(0, len * n)?;
            let key = merge(af.get("hash").and_then(|x| x.str()).ok_or_else(e)?, &area, len)?;
            for (_, d) in j.get("digests").ok_or_else(e)?.obj() {
                if !d.get("keyslots").is_some_and(|x| x.arr().iter().any(|x| x.str() == Some(id))) {
                    continue;
                }
                let want = b64(d.get("digest"))?;
                let mut have = vec![0; want.len().min(64)];
                pbkdf(d.get("hash").and_then(|x| x.str()).ok_or_else(e)?, &key, &b64(d.get("salt"))?, num(d, "iterations")? as u32, &mut have)?;
                if have == want && !want.is_empty() {
                    return Ok(Some(key));
                }
            }
            Ok(None)
        })();
        match r {
            Ok(Some(key)) => {
                let len = num(seg, "size").unwrap_or(u64::MAX).min(s.len().saturating_sub(data));
                let img = disk(section(&s, data, len), cipher(name, &key)?, ss, tweak);
                return result("Luks", o, img, vec![("Version".into(), "2".into()), ("Method".into(), name.into())]);
            }
            Ok(None) => {}
            Err(e) => why = Some(e),
        }
    }
    Err(why.unwrap_or(Error::WrongPassword))
}

// --------------------------------------------------------------- BitLocker

pub fn is_bitlocker(h: &[u8]) -> bool {
    h.len() > 512 && &h[3..11] == b"-FVE-FS-"
}
/// Entries: length, kind, kind of value, version, contents.
fn entries(b: &[u8]) -> Vec<(u16, u16, &[u8])> {
    let mut v = vec![];
    let mut p = 0;
    while p + 8 <= b.len() {
        let l = le16(b, p) as usize;
        if l < 8 || p + l > b.len() {
            break;
        }
        v.push((le16(b, p + 2), le16(b, p + 4), &b[p + 8..p + l]));
        p += l;
    }
    v
}
/// AES-CCM as BitLocker locks its keys with.
fn ccm(key: &[u8], d: &[u8]) -> Option<Vec<u8>> {
    if d.len() < 28 {
        return None;
    }
    let a = Aes::new(key).ok()?;
    let mut o = d[28..].to_vec();
    let mask = |n: u32| {
        let mut b = [0u8; 16];
        b[0] = 2;
        b[1..13].copy_from_slice(&d[..12]);
        b[13..].copy_from_slice(&n.to_be_bytes()[1..]);
        a.enc(&mut b);
        b
    };
    for (i, c) in o.chunks_mut(16).enumerate() {
        c.iter_mut().zip(mask(i as u32 + 1)).for_each(|(a, b)| *a ^= b);
    }
    let mut m = [0u8; 16];
    m[0] = 0x3a;
    m[1..13].copy_from_slice(&d[..12]);
    m[13..].copy_from_slice(&(o.len() as u32).to_be_bytes()[1..]);
    a.enc(&mut m);
    for c in o.chunks(16) {
        m.iter_mut().zip(c).for_each(|(a, b)| *a ^= b);
        a.enc(&mut m);
    }
    m.iter_mut().zip(mask(0)).for_each(|(a, b)| *a ^= b);
    (m == d[12..28] && o.len() >= 12).then_some(o)
}
fn stretch(first: [u8; 32], salt: &[u8]) -> [u8; 32] {
    let mut b = [0u8; 88];
    b[32..64].copy_from_slice(&first);
    b[64..80].copy_from_slice(&salt[..16]);
    for i in 0..0x100000u64 {
        b[80..].copy_from_slice(&i.to_le_bytes());
        let h = Sha256::digest(b);
        b[..32].copy_from_slice(&h);
    }
    b[..32].try_into().unwrap()
}
/// 48 digits in eight groups, each a multiple of 11.
fn recovery(pw: &str) -> Option<[u8; 16]> {
    let g: Vec<u32> = pw.trim().split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let mut k = [0; 16];
    if g.len() != 8 || g.iter().any(|x| x % 11 != 0 || x / 11 > 0xffff) {
        return None;
    }
    g.iter().enumerate().for_each(|(i, x)| k[i * 2..i * 2 + 2].copy_from_slice(&((x / 11) as u16).to_le_bytes()));
    Some(k)
}
struct Parts {
    s: Source,
    d: Source,
    /// The start of the volume is kept elsewhere; the lists read as zeros.
    head: u64,
    from: u64,
    gaps: Vec<(u64, u64)>,
    /// Not encrypted from here on.
    end: u64,
}
impl ReadAt for Parts {
    fn read_at(&self, off: u64, b: &mut [u8]) -> std::io::Result<usize> {
        if off < self.head {
            let n = (b.len() as u64).min(self.head - off) as usize;
            return self.d.read_at(self.from + off, &mut b[..n]);
        }
        let mut n = b.len() as u64;
        for (a, l) in &self.gaps {
            if off >= *a && off < a + l {
                let n = n.min(a + l - off) as usize;
                b[..n].fill(0);
                return Ok(n);
            }
            if *a > off {
                n = n.min(a - off);
            }
        }
        if off < self.end {
            n = n.min(self.end - off);
            self.d.read_at(off, &mut b[..n as usize])
        } else {
            self.s.read_at(off, &mut b[..n as usize])
        }
    }
    fn len(&self) -> u64 {
        self.d.len()
    }
}
pub fn open_bitlocker(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 513)?;
    if !is_bitlocker(&h) {
        return Err(Error::NotArchive);
    }
    let ss = le16(&h, 11) as u64;
    if !matches!(ss, 512 | 1024 | 2048 | 4096) {
        return Err(dat("BitLocker header"));
    }
    let places = [le64(&h, 176), le64(&h, 184), le64(&h, 192)];
    // Three copies of the same list.
    let mut meta = None;
    for p in places {
        if let Ok(m) = s.upto(p, 65536) {
            if m.len() > 112 && m.starts_with(b"-FVE-FS-") {
                let l = le32(&m, 64) as usize;
                if (48..=65536 - 64).contains(&l) && 64 + l <= m.len() {
                    meta = Some(m[..64 + l].to_vec());
                    break;
                }
            }
        }
    }
    let m = meta.ok_or_else(|| Error::Unsupported("this version of BitLocker".into()))?;
    if le16(&m, 10) != 2 {
        return unsup("BitLocker of Windows Vista");
    }
    let done = le64(&m, 16);
    let (head, from) = (le32(&m, 28) as u64 * 512, le64(&m, 56));
    let method = le32(&m, 64 + 36) & 0xffff;
    let list = entries(&m[112..]);
    let mut asked: Option<String> = None;
    let mut master = None;
    let mut kinds = vec![];
    for (ty, _, v) in &list {
        if *ty != 2 || v.len() < 28 {
            continue;
        }
        let how = le16(v, 26);
        let inner = entries(&v[28..]);
        let locked = inner.iter().find(|e| e.1 == 5).map(|e| e.2);
        let key = match how {
            // A key that lies open while protection is suspended.
            0 => inner.iter().find(|e| e.1 == 1).and_then(|e| e.2.get(4..36)).map(|k| k.to_vec()),
            0x0800 | 0x2000 => {
                kinds.push(if how == 0x800 { "recovery key" } else { "password" });
                let salt = inner.iter().find(|e| e.1 == 3).and_then(|e| e.2.get(4..20)).ok_or_else(|| dat("BitLocker key"))?;
                if asked.is_none() {
                    asked = Some(o.pw()?);
                }
                let pw = asked.as_ref().unwrap();
                let first: Option<[u8; 32]> = if how == 0x800 {
                    recovery(pw).map(|k| Sha256::digest(k).into())
                } else {
                    let w: Vec<u8> = pw.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
                    Some(Sha256::digest(Sha256::digest(w)).into())
                };
                first.map(|f| stretch(f, salt).to_vec())
            }
            0x0100..=0x01ff | 0x0400..=0x05ff => {
                kinds.push("TPM");
                None
            }
            _ => None,
        };
        if let (Some(k), Some(l)) = (key, locked) {
            if let Some(v) = ccm(&k, l) {
                master = v.get(12..44).map(|k| k.to_vec());
                break;
            }
        }
    }
    let Some(master) = master else {
        return if asked.is_some() { Err(Error::WrongPassword) } else { unsup(format!("BitLocker volumes that open with {} only; use the recovery key", kinds.join(", "))) };
    };
    let k = list.iter().find(|e| e.0 == 3 && e.1 == 5).and_then(|e| ccm(&master, e.2)).ok_or_else(|| dat("BitLocker key"))?;
    let k = &k[12..];
    let g = |a: usize, b: usize| k.get(a..b).ok_or_else(|| dat("BitLocker key"));
    let (l, name) = match method {
        0x8000 => (Lock::Elephant(Aes::new(g(0, 16)?)?, Aes::new(g(0, 16)?)?, Aes::new(g(32, 48)?)?), "AES-128 with diffuser"),
        0x8001 => (Lock::Elephant(Aes::new(g(0, 32)?)?, Aes::new(g(0, 32)?)?, Aes::new(g(32, 64)?)?), "AES-256 with diffuser"),
        0x8002 => (Lock::Place(Aes::new(g(0, 16)?)?, Aes::new(g(0, 16)?)?), "AES-128 CBC"),
        0x8003 => (Lock::Place(Aes::new(g(0, 32)?)?, Aes::new(g(0, 32)?)?), "AES-256 CBC"),
        0x8004 => (Lock::Xts(Aes::new(g(0, 16)?)?, Aes::new(g(16, 32)?)?), "AES-128 XTS"),
        0x8005 => (Lock::Xts(Aes::new(g(0, 32)?)?, Aes::new(g(32, 64)?)?), "AES-256 XTS"),
        _ => return unsup("this encryption of BitLocker"),
    };
    let d = Cached::new(Disk { s: s.clone(), l, ss, first: 0, step: 1 });
    let mut gaps: Vec<(u64, u64)> = places.iter().map(|p| (*p, 65536)).collect();
    gaps.push((from, head));
    let end = if done == 0 { s.len() } else { done };
    let img = std::sync::Arc::new(Parts { s, d, head, from, gaps, end });
    result("BitLocker", o, img, vec![("Method".into(), name.into())])
}
