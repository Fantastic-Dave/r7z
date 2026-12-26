//! MPQ: Diablo, StarCraft, Warcraft III and World of Warcraft before CASC.
//! Follows the format as StormLib (Ladislav Zezula, MIT) documents it.
use super::games::{part, Mixed};
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzma_dec::LzmaDecoder, mpq};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::OnceLock;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
fn crypt() -> &'static [u32; 0x500] {
    static T: OnceLock<[u32; 0x500]> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0; 0x500];
        let mut s = 0x10_0001u32;
        for i in 0..256 {
            for j in 0..5 {
                s = (s * 125 + 3) % 0x2a_aaab;
                let hi = (s & 0xffff) << 16;
                s = (s * 125 + 3) % 0x2a_aaab;
                t[i + j * 256] = hi | s & 0xffff;
            }
        }
        t
    })
}
/// `kind`: 0 place in the table, 1 and 2 names, 3 keys.
pub(super) fn hash(name: &str, kind: usize) -> u32 {
    let (mut a, mut b) = (0x7fed_7fedu32, 0xeeee_eeeeu32);
    for c in name.bytes() {
        let c = if c == b'/' { b'\\' } else { c.to_ascii_uppercase() } as u32;
        a = crypt()[kind * 256 + c as usize] ^ a.wrapping_add(b);
        b = c.wrapping_add(a).wrapping_add(b).wrapping_add(b << 5).wrapping_add(3);
    }
    a
}
fn decrypt(d: &mut [u8], mut key: u32) {
    let mut s = 0xeeee_eeeeu32;
    for w in d.as_chunks_mut::<4>().0 {
        s = s.wrapping_add(crypt()[0x400 + (key & 255) as usize]);
        let v = u32::from_le_bytes(*w) ^ key.wrapping_add(s);
        *w = v.to_le_bytes();
        key = (!key << 21).wrapping_add(0x1111_1111) | key >> 11;
        s = v.wrapping_add(s).wrapping_add(s << 5).wrapping_add(3);
    }
}
pub(super) fn encrypt(d: &mut [u8], mut key: u32) {
    let mut s = 0xeeee_eeeeu32;
    for w in d.as_chunks_mut::<4>().0 {
        s = s.wrapping_add(crypt()[0x400 + (key & 255) as usize]);
        let v = u32::from_le_bytes(*w);
        *w = (v ^ key.wrapping_add(s)).to_le_bytes();
        key = (!key << 21).wrapping_add(0x1111_1111) | key >> 11;
        s = v.wrapping_add(s).wrapping_add(s << 5).wrapping_add(3);
    }
}
/// Takes off the layers of compression the first byte names.
fn unpack(d: Vec<u8>, size: usize) -> Result<Vec<u8>> {
    let (&m, b) = d.split_first().ok_or_else(|| dat("MPQ"))?;
    let all = |mut r: Rd| -> Result<Vec<u8>> {
        let mut o = vec![];
        (&mut r).take(size as u64).read_to_end(&mut o)?;
        Ok(o)
    };
    let of = |b: &[u8]| ByteIn::new(Box::new(io::Cursor::new(b.to_vec())));
    if m == 0x12 {
        if b.len() < 14 || b[0] != 0 {
            return Err(dat("MPQ LZMA"));
        }
        return all(Box::new(LzmaDecoder::new(of(&b[14..]), &b[1..6], Some(size as u64))?));
    }
    if m & 4 != 0 || m == 0 {
        return unsup(format!("MPQ compression {m:02X}"));
    }
    let mut b = b.to_vec();
    if m & 0x10 != 0 {
        b = all(Box::new(Bzip2Decoder::new(of(&b), 1)))?;
    }
    if m & 8 != 0 {
        b = mpq::pkware(&b, size)?;
    }
    if m & 2 != 0 {
        b = all(Box::new(Inflate::new(of(b.get(2..).unwrap_or(b"")), false)))?;
    }
    if m & 1 != 0 {
        b = mpq::huffman(&b, size)?;
    }
    if m & 0x80 != 0 {
        b = mpq::adpcm(&b, size, 2);
    }
    if m & 0x40 != 0 {
        b = mpq::adpcm(&b, size, 1);
    }
    if m & 0x20 != 0 {
        b = mpq::sparse(&b, size)?;
    }
    Ok(b)
}
const IMPLODE: u32 = 0x100;
const COMPRESS: u32 = 0x200;
const ENCRYPTED: u32 = 0x10000;
const FIX_KEY: u32 = 0x20000;
const PATCH: u32 = 0x10_0000;
const SECTOR_CRC: u32 = 0x400_0000;
const SINGLE: u32 = 0x100_0000;
const DELETED: u32 = 0x200_0000;
const EXISTS: u32 = 0x8000_0000;
#[derive(Clone)]
struct File {
    src: Source,
    at: u64,
    packed: u64,
    size: u64,
    flags: u32,
    /// None: not needed, or not known.
    key: Option<u32>,
    sector: usize,
}
impl File {
    fn load(&self, at: u64, len: usize) -> Result<Vec<u8>> {
        Ok(self.src.get(self.at.saturating_add(at), len)?)
    }
    /// The places of the sectors, or None when they follow from the size.
    fn offsets(&self) -> Result<Option<Vec<u32>>> {
        if self.size == 0 || self.flags & (IMPLODE | COMPRESS) == 0 || self.flags & SINGLE != 0 {
            return Ok(None);
        }
        let n = self.size.div_ceil(self.sector as u64) as usize + 1;
        let mut t = self.load(0, n.checked_mul(4).filter(|n| *n as u64 <= self.packed).ok_or_else(|| dat("MPQ sectors"))?)?;
        if let Some(k) = self.key {
            decrypt(&mut t, k.wrapping_sub(1));
        }
        let t: Vec<u32> = t.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect();
        if t.windows(2).any(|w| w[0] > w[1]) || t[n - 1] as u64 > self.packed || (t[0] as usize) < n * 4 {
            return Err(dat("MPQ sectors"));
        }
        Ok(Some(t))
    }
    fn piece(&self, mut d: Vec<u8>, i: u32, size: usize) -> Result<Vec<u8>> {
        if let Some(k) = self.key {
            decrypt(&mut d, k.wrapping_add(i));
        }
        let o = if d.len() >= size {
            d.truncate(size);
            d
        } else if self.flags & IMPLODE != 0 {
            mpq::pkware(&d, size)?
        } else {
            unpack(d, size)?
        };
        if o.len() == size { Ok(o) } else { Err(dat("a sector ends early")) }
    }
    /// The key follows from the first word of the sector table, whose value
    /// is known: the table's own length.
    fn guess(&self) -> Option<u32> {
        let n = (self.size.div_ceil(self.sector as u64) as u32).checked_add(1)?;
        let h = self.load(0, 8).ok()?;
        let a = le32(&h, 0);
        for first in [n * 4, n * 4 + 4] {
            let sum = (a ^ first).wrapping_sub(0xeeee_eeee);
            for i in 0..256 {
                let k = sum.wrapping_sub(crypt()[0x400 + i]);
                if k & 255 != i as u32 {
                    continue;
                }
                let mut d = h.clone();
                decrypt(&mut d, k);
                let w = le32(&d, 4);
                if le32(&d, 0) == first && w >= first && (w - first) as usize <= self.sector + 1 {
                    let f = File { key: Some(k.wrapping_add(1)), ..self.clone() };
                    if f.offsets().is_ok() {
                        return f.key;
                    }
                }
            }
        }
        None
    }
    fn open(&self) -> Result<Rd> {
        if self.flags & ENCRYPTED != 0 && self.key.is_none() {
            return msg("the key of this file goes by its name, which the archive does not tell");
        }
        if self.flags & SINGLE != 0 {
            check_mem(self.size)?;
            return Ok(Box::new(io::Cursor::new(self.piece(self.load(0, self.packed as usize)?, 0, self.size as usize)?)));
        }
        Ok(Box::new(Sectors { offs: self.offsets()?, f: self.clone(), i: 0, out: Default::default() }))
    }
}
/// A file as it is stored, but without its encryption.
struct Bare {
    f: File,
    d: OnceLock<std::result::Result<Vec<u8>, String>>,
}
impl Bare {
    fn load(&self) -> Result<Vec<u8>> {
        let f = &self.f;
        check_mem(f.packed)?;
        let mut d = f.load(0, f.packed as usize)?;
        let Some(k) = f.key else { return Err(dat("MPQ key")) };
        if f.flags & SINGLE != 0 {
            decrypt(&mut d, k);
        } else if let Some(o) = f.offsets()? {
            let n = o.len() * 4;
            decrypt(&mut d[..n], k.wrapping_sub(1));
            for (i, w) in o.windows(2).enumerate() {
                decrypt(&mut d[w[0] as usize..w[1] as usize], k.wrapping_add(i as u32));
            }
        } else {
            d.chunks_mut(f.sector).enumerate().for_each(|(i, c)| decrypt(c, k.wrapping_add(i as u32)));
        }
        Ok(d)
    }
}
impl ReadAt for Bare {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        match self.d.get_or_init(|| self.load().map_err(|e| e.to_string())) {
            Ok(d) => {
                let d = d.get(off as usize..).unwrap_or(b"");
                let n = d.len().min(b.len());
                b[..n].copy_from_slice(&d[..n]);
                Ok(n)
            }
            Err(e) => Err(bad(e)),
        }
    }
    fn len(&self) -> u64 {
        self.f.packed
    }
}
struct Sectors {
    f: File,
    offs: Option<Vec<u32>>,
    i: u64,
    out: io::Cursor<Vec<u8>>,
}
impl Read for Sectors {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.out.read(b)?;
        let at = self.i * self.f.sector as u64;
        if n > 0 || b.is_empty() || at >= self.f.size {
            return Ok(n);
        }
        let size = (self.f.size - at).min(self.f.sector as u64) as usize;
        let d = match &self.offs {
            Some(o) => {
                let i = self.i as usize;
                self.f.load(o[i] as u64, (o[i + 1] - o[i]) as usize)?
            }
            None => self.f.load(at, size)?,
        };
        self.out = io::Cursor::new(self.f.piece(d, self.i as u32, size)?);
        self.i += 1;
        self.out.read(b)
    }
}
/// Where the archive starts: maps have a header of their own before it.
fn start(h: &[u8]) -> Option<usize> {
    (0..h.len()).step_by(512).find(|i| h[*i..].starts_with(b"MPQ\x1a") || h[*i..].starts_with(b"MPQ\x1b"))
}
pub fn is_mpq(h: &[u8]) -> bool {
    start(h).is_some_and(|i| i == 0 || h.starts_with(b"HM3W") || h.starts_with(b"MZ"))
}
pub fn open(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut at = start(&s.upto(0, 72 << 10)?).ok_or(Error::NotArchive)? as u64;
    if s.get(at, 4)?[3] == 0x1b {
        at += le32(&s.get(at + 8, 4)?, 0) as u64; // after the user's data
        if s.get(at, 4)? != b"MPQ\x1a" {
            return Err(Error::NotArchive);
        }
    }
    let mut h = s.upto(at, 208)?;
    h.resize(208, 0);
    let v = le16(&h, 12);
    let sector = 512usize << (le16(&h, 14) & 15);
    let (mut hash_at, mut block_at) = (le32(&h, 16) as u64, le32(&h, 20) as u64);
    let (nh, nb) = (le32(&h, 24) & 0xfff_ffff, le32(&h, 28) & 0xfff_ffff);
    let mut high = 0;
    if v >= 1 && le32(&h, 4) >= 44 {
        high = le64(&h, 32);
        hash_at |= (le16(&h, 40) as u64) << 32;
        block_at |= (le16(&h, 42) as u64) << 32;
    }
    if nh == 0 {
        return unsup("MPQ with the newer kind of tables only");
    }
    // Protected maps point outside the file or give impossible counts.
    let table = |off: u64, n: u32, packed: u64, key: &str| -> Result<Vec<u8>> {
        let mut p = at.wrapping_add(off);
        if v == 0 {
            p = at + (off as u32 as u64);
            if p > s.len() {
                p = (at as u32).wrapping_add(off as u32) as u64;
            }
        }
        let full = n as u64 * 16;
        let squeezed = v >= 3 && packed > 0 && packed < full;
        let mut d = s.upto(p, if squeezed { packed } else { full }.min(s.len()) as usize)?;
        d.truncate(d.len() & !15 | if squeezed { d.len() & 15 } else { 0 });
        decrypt(&mut d, hash(key, 3));
        if squeezed {
            if full > 1 << 30 {
                return Err(dat("MPQ table"));
            }
            d = unpack(d, full as usize)?;
        }
        Ok(d)
    };
    let hashes = table(hash_at, nh, le64(&h, 68), "(hash table)")?;
    let blocks = table(block_at, nb, le64(&h, 76), "(block table)")?;
    if hashes.is_empty() || blocks.is_empty() {
        return Err(dat("MPQ tables"));
    }
    let highs = if high > 0 { s.upto(at.wrapping_add(high), nb as usize * 2).unwrap_or_default() } else { vec![] };
    let count = blocks.len() / 16;
    // Places of the blocks in the table of names.
    let mut by: HashMap<(u32, u32), Vec<(u32, u16, u32)>> = HashMap::new();
    let mut named = vec![];
    for (slot, e) in hashes.chunks(16).enumerate() {
        let b = le32(e, 12);
        if (b as usize) < count {
            by.entry((le32(e, 0), le32(e, 4))).or_default().push((b, le16(e, 8) as u16, slot as u32));
        }
    }
    let file = |b: u32, name: Option<&str>| -> File {
        let e = &blocks[b as usize * 16..];
        let hi = highs.get(b as usize * 2..b as usize * 2 + 2).map_or(0, |h| le16(h, 0) as u64);
        let off = (le32(e, 0) as u64 | hi << 32, le32(e, 8));
        let flags = le32(e, 12);
        let mut f = File { src: s.clone(), at: at.wrapping_add(off.0), packed: le32(e, 4) as u64, size: off.1 as u64, flags, key: None, sector };
        if v == 0 && f.at > s.len() {
            f.at = f.at as u32 as u64;
        }
        if flags & ENCRYPTED != 0 {
            f.key = match name {
                Some(n) => {
                    let k = hash(n.rsplit(['\\', '/']).next().unwrap_or(n), 3);
                    Some(if flags & FIX_KEY != 0 { k.wrapping_add(off.0 as u32) ^ off.1 } else { k })
                }
                None if flags & (IMPLODE | COMPRESS) != 0 && flags & SINGLE == 0 => f.guess(),
                None => None,
            };
        }
        f
    };
    // Names come from a list in the archive, or from the reader's own.
    let mut left = by.clone();
    type Named = (u32, u16, String, [u32; 3]);
    let mut take = |n: &str, named: &mut Vec<Named>| {
        let id = (hash(n, 1), hash(n, 2));
        if let Some(v) = left.remove(&id) {
            named.extend(v.into_iter().map(|(b, l, s)| (b, l, n.replace('\\', "/"), [s, id.0, id.1])));
        }
    };
    let whole = |f: File| -> Result<Vec<u8>> { slurp(&mut f.open()?.take(f.size), 256 << 20) };
    let listed = |n: &str| by.get(&(hash(n, 1), hash(n, 2))).and_then(|v| v.first()).map(|b| file(b.0, Some(n)));
    for n in ["(listfile)", "(attributes)", "(signature)", "(user data)", "(patch_metadata)"] {
        take(n, &mut named);
    }
    if let Some(l) = listed("(listfile)").and_then(|f| whole(f).ok()) {
        for n in l.split(|b| matches!(b, b'\r' | b'\n' | b';')).filter(|n| !n.is_empty() && n.len() < 1024) {
            take(&text(n), &mut named);
        }
    }
    if h.starts_with(b"MPQ\x1a") && at > 0 {
        for n in ["war3map.j", "scripts\\war3map.j", "war3map.lua", "war3map.w3e", "war3map.w3i", "war3map.wtg", "war3map.wct", "war3map.wts", "war3map.w3r", "war3map.w3c", "war3map.w3s", "war3map.w3u", "war3map.w3t", "war3map.w3a", "war3map.w3b", "war3map.w3d", "war3map.w3h", "war3map.w3q", "war3map.mmp", "war3map.shd", "war3map.doo", "war3map.wpm", "war3map.imp", "war3mapMap.blp", "war3mapPreview.tga", "war3mapUnits.doo", "war3mapMisc.txt", "war3mapSkin.txt", "war3mapExtra.txt"] {
            take(n, &mut named);
        }
    }
    super::rpf::find_names(&["mpq.txt"], None, |n| take(n, &mut named));
    let mut has = vec![false; count];
    for n in &named {
        has[n.0 as usize] = true;
    }
    let mut unnamed = 0;
    for (id, v) in &by {
        for (b, l, s) in v {
            if !std::mem::replace(&mut has[*b as usize], true) {
                named.push((*b, *l, String::new(), [*s, id.0, id.1]));
                unnamed += 1;
            }
        }
    }
    named.sort();
    // Checksums and dates.
    let mut attr = listed("(attributes)").and_then(|f| whole(f).ok()).unwrap_or_default();
    let what = if attr.len() > 8 && le32(&attr, 0) == 100 { le32(&attr, 4) } else { 0 };
    attr.drain(..8.min(attr.len()));
    let crcs = if what & 1 != 0 { attr.get(..count * 4) } else { None };
    let times = if what & 2 != 0 { attr.get(if what & 1 != 0 { count * 4 } else { 0 }..) } else { None };
    let mut m = Mixed::new("Mpq");
    m.f.a.head = [&(v as u16).to_le_bytes()[..], &h[14..16], &nh.to_le_bytes(), &s.get(0, at as usize)?].concat();
    for (b, locale, name, ids) in named {
        let known = !name.is_empty();
        let f = file(b, known.then_some(&*name));
        if f.flags & EXISTS == 0 || f.flags & DELETED != 0 {
            continue;
        }
        let mut n = if known { name } else { format!("unnamed/File{b:08}") };
        if locale != 0 {
            n = format!("{n}.{locale:04x}");
        }
        let method = match (f.flags & IMPLODE, f.flags & COMPRESS) {
            (0, 0) => "",
            (0, _) => "Mpq",
            _ => "PKWARE",
        };
        let method = if f.flags & PATCH != 0 { "Patch" } else { method };
        let (flags, size, packed) = (f.flags, f.size, f.packed);
        let i = b as usize;
        let mut x: Vec<u8> = ids.iter().chain(&[locale as u32, flags]).flat_map(|x| x.to_le_bytes()).collect();
        x.push(known as u8);
        let locked = flags & ENCRYPTED != 0;
        let raw: (Source, u64) = if !locked {
            (part(&s, f.at, packed), flags as u64)
        } else if f.key.is_some() {
            (std::sync::Arc::new(Bare { f: f.clone(), d: OnceLock::new() }), (flags & !(ENCRYPTED | FIX_KEY)) as u64)
        } else {
            // Moves only if its key does not go by its place.
            (part(&s, f.at, packed), if flags & FIX_KEY != 0 { u64::MAX } else { flags as u64 })
        };
        let e = if flags & (IMPLODE | COMPRESS | ENCRYPTED | PATCH) == 0 {
            m.plain(&n, part(&s, f.at, size))
        } else if flags & PATCH != 0 {
            // A difference to a file in another archive: given as it is.
            m.plain(&n, part(&s, f.at, packed))
        } else {
            m.packed(&n, size, packed, method, Box::new(move || f.open()))
        };
        e.method = method.into();
        e.packed = Some(packed);
        e.encrypted = flags & ENCRYPTED != 0;
        if flags & PATCH == 0 {
            e.crc = crcs.map(|c| le32(c, i * 4)).filter(|c| *c != 0);
        }
        e.mtime = times.and_then(|t| t.get(i * 8..i * 8 + 8)).map(|t| le64(t, 0)).filter(|t| *t != 0);
        // Checksums of encrypted sectors are left behind with the encryption.
        if flags & SECTOR_CRC == 0 || !locked {
            m.f.raw(raw.0, raw.1, &x);
        }
    }
    m.f.a.props.push(("Version".into(), (v + 1).to_string()));
    if unnamed > 0 {
        m.f.a.props.push(("Names".into(), format!("{unnamed} files without a name")));
    }
    m.done()
}
