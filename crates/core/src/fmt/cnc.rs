//! Command & Conquer: Westwood's MIX in all its versions, EA's BIG,
//! Petroglyph's MEG and the sound archives of Tiberian Sun and Red Alert 2.
//! Layouts follow the source code that EA published.
use super::games::{part, table, Files, Mixed};
use super::games3::guess;
use super::rpf::find_names;
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use blowfish::cipher::{BlockDecrypt, KeyInit};
use num_bigint::BigUint;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Cursor, Read};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}

// -------------------------------------------------------------------- MIX

/// The game a MIX is for; they differ in header and in how names are hashed.
pub(crate) const TD: u8 = 0;
pub(crate) const RA: u8 = 1;
pub(crate) const TS: u8 = 2;
pub(crate) const RENEGADE: u8 = 3;
/// The list of names that XCC puts into every MIX it makes.
pub(crate) const LIST: &str = "local mix database.dat";
pub(crate) const LIST_ID: &[u8; 32] = b"XCC by Olaf van der Spek\x1a\x04\x17\x27\x10\x19\x80\x00";
/// The public half of the key that MIX headers are encrypted with, from
/// CONST.CPP of Red Alert's published source.
const MODULUS: &str = "51bcda086d39fce4565160d651713fa2e8aa54fa6682b04aabdd0e6af8b0c1e6d1fb4f3daa437f15";

/// Name to number: a sum in the first games, a CRC from Tiberian Sun on.
pub(crate) fn mix_id(name: &str, game: u8) -> u32 {
    let mut b = name.to_ascii_uppercase().into_bytes();
    if game == RENEGADE {
        return crc32fast::hash(&b);
    }
    let (n, k) = (b.len(), b.len() % 4);
    if game == TS {
        if k != 0 {
            let c = b[n - k];
            b.push(k as u8);
            b.resize(n - k + 4, c);
        }
        return crc32fast::hash(&b);
    }
    b.resize(n.next_multiple_of(4), 0);
    b.chunks(4).fold(0u32, |a, w| a.rotate_left(1).wrapping_add(le32(w, 0)))
}
/// The Blowfish key out of the 80 bytes before an encrypted header.
fn mix_key(b: &[u8]) -> Vec<u8> {
    let m = BigUint::parse_bytes(MODULUS.as_bytes(), 16).unwrap_or_default();
    let mut k = vec![];
    for c in b.chunks(40) {
        let mut x = BigUint::from_bytes_le(c).modpow(&BigUint::from(65537u32), &m).to_bytes_le();
        x.resize(39, 0);
        k.extend(x);
    }
    k.truncate(56);
    k
}
pub fn open_mix(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 16)?;
    if h.starts_with(b"MIX1") {
        return renegade(s);
    }
    if h.len() < 6 {
        return Err(Error::NotArchive);
    }
    let old = le16(&h, 0) != 0;
    let flags = if old { 0 } else { le16(&h, 2) };
    if flags & !3 != 0 {
        return Err(Error::NotArchive);
    }
    let (t, n, start) = if flags & 2 != 0 {
        let bf = <blowfish::Blowfish>::new_from_slice(&mix_key(&s.get(4, 80)?)).map_err(|_| dat("MIX key"))?;
        let clear = |blocks: u64| -> Result<Vec<u8>> {
            let mut b = table(&s, 84, blocks, 8)?;
            for c in b.chunks_exact_mut(8) {
                bf.decrypt_block(c.into());
            }
            Ok(b)
        };
        let n = le16(&clear(1)?, 0) as u64;
        let k = (6 + n * 12).div_ceil(8);
        (clear(k)?[6..].to_vec(), n, 84 + k * 8)
    } else {
        let at = if old { 0 } else { 4 };
        let n = le16(&s.get(at, 6)?, 0) as u64;
        (table(&s, at + 6, n, 12)?, n, at + 6 + n * 12)
    };
    let t: Vec<(u32, u64, u64)> = t.chunks_exact(12).take(n as usize).map(|e| (le32(e, 0), le32(e, 4) as u64, le32(e, 8) as u64)).collect();
    // Nothing marks a MIX as such, so its table has to make sense.
    let room = s.len().saturating_sub(start);
    if t.iter().filter(|e| e.1 + e.2 <= room).count() * 2 < t.len() || t.is_empty() && s.len() > 128 {
        return Err(Error::NotArchive);
    }
    let mut ids: HashMap<u32, [String; 2]> = t.iter().map(|e| (e.0, Default::default())).collect();
    let mut hits = [0; 2];
    let mut hit = |n: &str| {
        for (i, g) in [RA, TS].into_iter().enumerate() {
            if let Some(x) = ids.get_mut(&mix_id(n, g)).filter(|x| x[i].is_empty()) {
                x[i] = n.into();
                hits[i] += 1;
            }
        }
    };
    let list = [mix_id(LIST, RA), mix_id(LIST, TS)];
    let mut sure = None;
    let mut own = None;
    for (i, e) in t.iter().enumerate().filter(|e| list.contains(&e.1.0)) {
        let d = part(&s, start + e.1, e.2.min(16 << 20));
        let d = d.get(0, d.len() as usize)?;
        if d.len() >= 52 && d.starts_with(&LIST_ID[..24]) {
            sure = Some((e.0 != list[0]) as usize);
            own = Some(i);
            for n in d[52..].split(|b| *b == 0).take(le32(&d, 48) as usize).filter(|n| !n.is_empty()) {
                hit(&text(n));
            }
        }
    }
    find_names(&["cnc.txt"], None, &mut hit);
    let by = if old { 0 } else { sure.unwrap_or((hits[1] > hits[0]) as usize) };
    let game = if old { TD } else { [RA, TS][by] };
    let mut f = Files::new("Mix");
    for (i, e) in t.iter().enumerate() {
        if own == Some(i) {
            continue;
        }
        let src = part(&s, start + e.1, e.2);
        let name = &ids[&e.0][by];
        let name = if name.is_empty() { format!("{:08X}{}", e.0, kind(&src)) } else { name.clone() };
        f.add(&name, e.2, src.clone());
        f.raw(src, 0, &e.0.to_le_bytes());
    }
    f.a.head = vec![game];
    f.a.props.push(("Version".into(), ["Tiberian Dawn", "Red Alert", "Tiberian Sun, Red Alert 2"][game as usize].into()));
    if flags & 2 != 0 {
        f.a.props.push(("Header".into(), "encrypted".into()));
    }
    f.a.done()
}
fn kind(s: &Source) -> &'static str {
    let h = s.upto(0, 12).unwrap_or_default();
    match () {
        _ if h.starts_with(b"FORM") && h.ends_with(b"WVQA") => ".vqa",
        _ if h.starts_with(b"Voxel Animation"[..12].as_ref()) => ".vxl",
        _ if h.starts_with(b"GABA") => ".idx",
        _ => guess(s),
    }
}
/// Renegade's, which knows its names.
fn renegade(s: Source) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 16)?;
    let (at, na) = (le32(&h, 4) as u64, le32(&h, 8) as u64);
    let n = le32(&s.get(at, 4)?, 0) as u64;
    let t = table(&s, at + 4, n, 12)?;
    let mut names = vec![];
    let mut r = BufReader::new(s.reader(na.min(s.len()), s.len().saturating_sub(na)));
    let mut c = [0; 4];
    if r.read_exact(&mut c).is_ok() {
        for _ in 0..n.min(le32(&c, 0) as u64) {
            let mut l = [0];
            let mut b = [0; 255];
            if r.read_exact(&mut l).is_err() || r.read_exact(&mut b[..l[0] as usize]).is_err() {
                break;
            }
            names.push(cstr(&b[..l[0] as usize]).to_vec());
        }
    }
    let mut f = Files::new("Mix");
    for (i, e) in t.chunks(12).enumerate() {
        let (id, o, l) = (le32(e, 0), le32(e, 4) as u64, le32(e, 8) as u64);
        let src = part(&s, o, l);
        let raw = names.get(i).filter(|n| !n.is_empty()).cloned().unwrap_or_default();
        let name = if raw.is_empty() { format!("{id:08X}{}", kind(&src)) } else { text(&raw) };
        f.add(&name, l, src.clone());
        f.raw(src, 0, &[&id.to_le_bytes()[..], &raw].concat());
    }
    f.a.head = vec![RENEGADE];
    f.a.props.push(("Version".into(), "Renegade".into()));
    f.a.done()
}

// -------------------------------------------------------------------- BIG

pub fn is_big(h: &[u8]) -> bool {
    h.len() >= 16 && (h.starts_with(b"BIGF") || h.starts_with(b"BIG4"))
}
pub fn open_big(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 16)?;
    if !is_big(&h) {
        return Err(Error::NotArchive);
    }
    let n = be32(&h, 8) as u64;
    if n * 9 > s.len() {
        return Err(dat("BIG index"));
    }
    let mut r = BufReader::with_capacity(1 << 16, s.reader(16, s.len() - 16));
    let mut f = Files::new("Big");
    for _ in 0..n {
        let mut e = [0; 8];
        r.read_exact(&mut e)?;
        let mut b = vec![];
        r.by_ref().take(1024).read_until(0, &mut b)?;
        if b.pop() != Some(0) {
            return Err(dat("BIG index"));
        }
        let (o, l) = (be32(&e, 0) as u64, be32(&e, 4) as u64);
        let src = part(&s, o, l);
        f.add(&text(&b), l, src.clone());
        f.raw(src, 0, &b);
    }
    f.a.head = h[..4].to_vec();
    f.a.props.push(("Version".into(), text(&h[..4])));
    f.a.done()
}

// -------------------------------------------------------------------- MEG

/// Counted names; also how many bytes they took.
fn meg_names(s: &Source, at: u64, n: u64) -> Result<(Vec<Vec<u8>>, u64)> {
    let left = s.len().saturating_sub(at);
    if n * 2 > left {
        return Err(Error::NotArchive);
    }
    let mut r = BufReader::with_capacity(1 << 16, s.reader(at, left));
    let mut v = vec![];
    let mut z = 0;
    for _ in 0..n {
        let mut l = [0; 2];
        r.read_exact(&mut l)?;
        let l = le16(&l, 0) as usize;
        if l > 1024 {
            return Err(Error::NotArchive);
        }
        let mut b = vec![0; l];
        r.read_exact(&mut b)?;
        z += 2 + l as u64;
        v.push(b);
    }
    Ok((v, z))
}
pub fn open_meg(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.upto(0, 24)?;
    if h.len() < 8 {
        return Err(Error::NotArchive);
    }
    let id = le32(&h, 0);
    if id == 0x8fff_ffff {
        return Err(Error::Unsupported("encrypted MEG archives".into()));
    }
    let new = id == u32::MAX && h.len() == 24 && le32(&h, 4) == 0x3f7d_70a4;
    let (ver, names, t) = if new {
        let (first, a, b, z) = (le32(&h, 8) as u64, le32(&h, 12) as u64, le32(&h, 16) as u64, le32(&h, 20) as u64);
        // Which count comes first differs between the tools; mostly they agree.
        let third = [(a, b), (b, a)].into_iter().find_map(|(n, k)| {
            let (v, used) = meg_names(&s, 24, n).ok()?;
            (used == z && 24 + z + k * 20 == first).then_some((v, k))
        });
        match third {
            Some((v, k)) => (3, v, table(&s, 24 + z, k, 20)?),
            None => {
                let (v, used) = meg_names(&s, 20, a)?;
                (2, v, table(&s, 20 + used, b, 20)?)
            }
        }
    } else {
        let (v, used) = meg_names(&s, 8, id as u64)?;
        (1, v, table(&s, 8 + used, le32(&h, 4) as u64, 20)?)
    };
    let mut f = Files::new("Meg");
    for e in t.chunks(20) {
        let (crc, size, at, n) = if ver == 3 {
            if le16(e, 0) != 0 {
                return Err(Error::Unsupported("encrypted MEG archives".into()));
            }
            (le32(e, 2), le32(e, 10), le32(e, 14), le16(e, 18) as usize)
        } else {
            (le32(e, 0), le32(e, 8), le32(e, 12), le32(e, 16) as usize)
        };
        if at as u64 + size as u64 > s.len() && ver == 1 {
            return Err(Error::NotArchive);
        }
        let name = names.get(n).ok_or_else(|| dat("MEG index"))?;
        let src = part(&s, at as u64, size as u64);
        f.add(&text(name), size as u64, src.clone());
        f.raw(src, 0, &[&crc.to_le_bytes()[..], name].concat());
    }
    f.a.head = vec![ver];
    f.a.props.push(("Version".into(), ver.to_string()));
    f.a.done()
}

// ------------------------------------------------------------ audio.idx/bag

/// `audio.idx` lists the sounds that lie in `audio.bag`.
pub fn open_idx(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let bag = other(o, "bag")?;
    sounds(s, bag)
}
pub fn open_bag(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let idx = other(o, "idx")?;
    sounds(idx, s)
}
/// The other one of the two files.
fn other(o: &OpenOpts, ext: &str) -> Result<Source> {
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let n = format!("{stem}.{ext}");
    (o.volumes)(&n).or_else(|| (o.volumes)(&format!("{stem}.{}", ext.to_uppercase()))).ok_or_else(|| Error::Msg(format!("{n} has to be in the same folder")))
}
fn sounds(idx: Source, bag: Source) -> Result<Box<dyn Archive>> {
    let h = idx.upto(0, 12)?;
    if h.len() < 12 || !h.starts_with(b"GABA") {
        return Err(Error::NotArchive);
    }
    let each = match le32(&h, 4) {
        1 => 32,
        2 => 36,
        _ => return Err(Error::Unsupported("this version of audio.idx".into())),
    };
    let mut m = Mixed::new("AudioBag");
    for e in table(&idx, 12, le32(&h, 8) as u64, each)?.chunks(each as usize) {
        let src = part(&bag, le32(e, 16) as u64, le32(e, 20) as u64);
        let (rate, flags) = (le32(e, 24), le32(e, 28));
        let ch = 1 + (flags & 1) as u16;
        let block = if each == 36 { le32(e, 32) } else { 0 };
        let block = if (8..=0x7fff).contains(&block) { block as u16 } else { 512 * ch };
        let pcm = flags & 8 == 0;
        let head = wav(src.len(), rate, ch, pcm, block);
        let size = head.len() as u64 + src.len();
        let (z, name) = (src.len(), format!("{}.wav", text(cstr(&e[..16]))));
        m.packed(&name, size, z, if pcm { "PCM" } else { "ADPCM" }, Box::new(move || Ok(Box::new(Cursor::new(head.clone()).chain(src.reader(0, src.len()))))));
    }
    m.done()
}
/// The start of a WAV file; the bag holds only what follows it.
fn wav(len: u64, rate: u32, ch: u16, pcm: bool, block: u16) -> Vec<u8> {
    let len = len.min(u32::MAX as u64 - 64) as u32;
    let per = ((block as u32).saturating_sub(4 * ch as u32)) * 2 / ch as u32 + 1;
    let (tag, align, bits, bps) = if pcm { (1u16, 2 * ch, 16u16, rate.wrapping_mul(2 * ch as u32)) } else { (17, block, 4, (rate as u64 * block as u64 / per as u64) as u32) };
    let mut f = vec![];
    f.extend(tag.to_le_bytes());
    f.extend(ch.to_le_bytes());
    f.extend(rate.to_le_bytes());
    f.extend(bps.to_le_bytes());
    f.extend(align.to_le_bytes());
    f.extend(bits.to_le_bytes());
    if !pcm {
        f.extend([2, 0]);
        f.extend((per as u16).to_le_bytes());
    }
    let mut o = b"RIFF".to_vec();
    o.extend((len + f.len() as u32 + 20).to_le_bytes());
    o.extend(b"WAVEfmt ");
    o.extend((f.len() as u32).to_le_bytes());
    o.extend(f);
    o.extend(b"data");
    o.extend(len.to_le_bytes());
    o
}
