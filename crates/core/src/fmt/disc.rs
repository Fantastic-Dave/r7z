//! Images of optical discs with their tables of contents (CUE, GDI, CCD, MDS,
//! NRG, CDI, CHD), packed ones (CSO, ZSO, ISZ, ECM) and evidence files (E01).
use super::fs::{Blocks, Cached};
use super::single;
use crate::arc::*;
use crate::codec::{bzip2, deflate::Inflate};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
pub(crate) const SYNC: [u8; 12] = [0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0];

pub(super) struct Track {
    pub no: u32,
    pub src: Source,
    pub at: u64,
    /// Bytes from one sector to the next; the subchannel is included.
    pub stride: u64,
    pub sectors: u64,
    pub audio: bool,
}
/// The 2048 bytes of each sector that hold files.
struct Cooked {
    src: Source,
    at: u64,
    stride: u64,
    n: u64,
}
impl ReadAt for Cooked {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.n * 2048 || buf.is_empty() {
            return Ok(0);
        }
        // Many sectors at a time where they are asked for.
        let first = off / 2048;
        let cnt = ((off + buf.len() as u64).div_ceil(2048).min(self.n) - first).min(128);
        let raw = self.src.upto(self.at + first * self.stride, (cnt * self.stride) as usize)?;
        let mut done = 0;
        let mut o = (off % 2048) as usize;
        for s in raw.chunks(self.stride as usize) {
            // Each sector says itself how it is laid out.
            let skip = match self.stride {
                2048 => 0,
                2056 | 2332 | 2336 => 8,
                _ if s.get(15).is_some_and(|m| m & 3 == 2) => 24,
                _ => 16,
            };
            let Some(d) = s.get(skip + o..skip + 2048) else { break };
            let n = d.len().min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&d[..n]);
            done += n;
            o = 0;
            if done == buf.len() {
                break;
            }
        }
        if done == 0 { Err(io::ErrorKind::UnexpectedEof.into()) } else { Ok(done) }
    }
    fn len(&self) -> u64 {
        self.n * 2048
    }
}
/// Audio with the subchannel left out, or its bytes swapped.
struct Pcm {
    src: Source,
    at: u64,
    stride: u64,
    n: u64,
    swap: bool,
}
impl Blocks for Pcm {
    fn block_size(&self) -> u64 {
        2352
    }
    fn len(&self) -> u64 {
        self.n * 2352
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let mut b = self.src.get(self.at + i * self.stride, 2352)?;
        if self.swap {
            b.chunks_exact_mut(2).for_each(|x| x.swap(0, 1));
        }
        Ok(b)
    }
}
fn wav(pcm: Source) -> Source {
    let n = pcm.len().min(u32::MAX as u64 - 36) as u32;
    let mut h = b"RIFF".to_vec();
    h.extend((n + 36).to_le_bytes());
    h.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    h.extend(44100u32.to_le_bytes());
    h.extend((44100u32 * 4).to_le_bytes());
    h.extend(b"\x04\0\x10\0data");
    h.extend(n.to_le_bytes());
    Concat::new(vec![Arc::new(h), pcm])
}
pub(super) fn tracks(kind: &'static str, o: &OpenOpts, v: Vec<Track>, swap: bool) -> Result<Box<dyn Archive>> {
    if v.is_empty() {
        return Err(Error::NotArchive);
    }
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0).rsplit(['/', '\\']).next().unwrap_or("").to_string();
    let mut a = Ranges::new(kind);
    let one = v.len() == 1;
    for t in v {
        if !matches!(t.stride, 2048 | 2056 | 2332 | 2336 | 2352 | 2368 | 2448) {
            return Err(dat("sector size"));
        }
        // The last track may be shorter than the list says.
        let n = t.sectors.min(t.src.len().saturating_sub(t.at).div_ceil(t.stride));
        let name = if one { stem.clone() } else { format!("{stem} (Track {:02})", t.no) };
        if t.audio {
            let pcm = if t.stride == 2352 && !swap { section(&t.src, t.at, (n * 2352).min(t.src.len().saturating_sub(t.at))) } else { Cached::new(Pcm { src: t.src, at: t.at, stride: t.stride, n, swap }) };
            let s = wav(pcm);
            let mut e = Entry::file(format!("{name}.wav"), s.len());
            e.method = "Audio".into();
            a.add(e, Some(s));
        } else {
            let s: Source = if t.stride == 2048 { section(&t.src, t.at, (n * 2048).min(t.src.len().saturating_sub(t.at))) } else { Arc::new(Cooked { src: t.src, at: t.at, stride: t.stride, n }) };
            let mut e = Entry::file(format!("{name}.iso"), s.len());
            e.method = t.stride.to_string();
            a.add(e, Some(s));
        }
    }
    a.done()
}
pub fn is_raw(h: &[u8]) -> bool {
    h.starts_with(&SYNC) && matches!(h.get(15), Some(1 | 2))
}
pub(super) fn stride_of(s: &Source, at: u64) -> u64 {
    for k in [2352, 2448, 2368] {
        if s.get(at + k, 12).is_ok_and(|b| b == SYNC) {
            return k;
        }
    }
    2352
}
/// A raw image without its table of contents.
pub fn open_raw(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !is_raw(&s.upto(0, 16)?) {
        return Err(Error::NotArchive);
    }
    let stride = stride_of(&s, 0);
    let sectors = s.len() / stride;
    tracks("RawCD", o, vec![Track { no: 1, src: s, at: 0, stride, sectors, audio: false }], false)
}
fn lines(s: &Source) -> Result<String> {
    if s.len() > 4 << 20 {
        return Err(Error::NotArchive);
    }
    let b = s.get(0, s.len() as usize)?;
    Ok(if b.starts_with(&[0xff, 0xfe]) { utf16le(&b[2..]) } else { text(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&b)) })
}
fn sibling(o: &OpenOpts, n: &str) -> Result<Source> {
    let n = n.rsplit(['/', '\\']).next().unwrap_or(n);
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let ext = n.rsplit_once('.').map_or("", |x| x.1);
    // A sheet must not make some neighbouring document its contents.
    let l = ext.to_ascii_lowercase();
    if !(matches!(&*l, "bin" | "iso" | "mdf" | "raw" | "cdr" | "dat" | "trk" | "sub" | "wav" | "mp3" | "flac" | "ape" | "ogg" | "aiff") || ["img", "i0", "i1", "i2"].iter().any(|x| l.starts_with(x))) {
        return Err(Error::Msg(format!("{n} is not a disc image")));
    }
    // Images are renamed more often than what is written in them.
    [n.to_string(), n.to_lowercase(), n.to_uppercase(), format!("{stem}.{ext}"), format!("{stem}.{}", ext.to_lowercase())]
        .iter()
        .find_map(|n| (o.volumes)(n))
        .ok_or_else(|| Error::Msg(format!("Cannot find the file {n}")))
}
/// Words, with "quoted ones" whole.
fn words(l: &str) -> Vec<String> {
    let (mut v, mut q, mut cur) = (vec![], false, String::new());
    for c in l.trim().chars() {
        match c {
            '"' => {
                q = !q;
                if !q {
                    v.push(std::mem::take(&mut cur));
                }
            }
            c if c.is_whitespace() && !q => {
                if !cur.is_empty() {
                    v.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        v.push(cur);
    }
    v
}
fn msf(s: &str) -> Option<u64> {
    let mut i = s.split(':').map(|x| x.parse::<u64>().ok());
    let (m, s, f) = (i.next()??, i.next()??, i.next()??);
    (m < 1000 && s < 60 && f < 75).then_some((m * 60 + s) * 75 + f)
}
pub fn open_cue(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    struct C {
        no: u32,
        file: usize,
        stride: u64,
        audio: bool,
        i0: Option<u64>,
        i1: u64,
    }
    let (mut files, mut v): (Vec<(Source, bool)>, Vec<C>) = (vec![], vec![]);
    for l in lines(&s)?.lines() {
        let w = words(l);
        match (w.first().map(|x| x.to_uppercase()).as_deref(), w.get(1), w.get(2)) {
            (Some("FILE"), Some(n), k) => files.push((sibling(o, n)?, k.is_some_and(|k| !matches!(&*k.to_uppercase(), "BINARY" | "MOTOROLA")))),
            (Some("TRACK"), Some(n), Some(m)) if !files.is_empty() && v.len() < 999 => {
                let m = m.to_uppercase();
                let stride = m.rsplit_once('/').and_then(|x| x.1.parse().ok()).unwrap_or(if m == "CDG" { 2448 } else { 2352 });
                v.push(C { no: n.parse().unwrap_or(0), file: files.len() - 1, stride, audio: m == "AUDIO" || m == "CDG", i0: None, i1: 0 })
            }
            (Some("INDEX"), Some(n), Some(t)) => {
                if let (Some(c), Some(t)) = (v.last_mut(), msf(t)) {
                    match n.parse() {
                        Ok(0) => c.i0 = Some(t),
                        Ok(1) => c.i1 = t,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if v.is_empty() {
        return Err(Error::NotArchive);
    }
    let mut out = vec![];
    // Sound files the sheet names are files already.
    if files.iter().all(|f| f.1) {
        return Err(Error::NotArchive);
    }
    let (mut base, mut cur, mut last) = (0u64, usize::MAX, 0u64);
    for (i, c) in v.iter().enumerate() {
        if c.file != cur {
            (cur, base, last) = (c.file, 0, 0);
        }
        // Times count sectors, whose size may change from track to track.
        let from = base + c.i1.checked_sub(last).ok_or_else(|| dat("cue sheet"))? * c.stride;
        let src = files[c.file].0.clone();
        let next = v.get(i + 1).filter(|n| n.file == c.file).map(|n| n.i0.unwrap_or(n.i1));
        let sectors = match next {
            Some(n) => n.checked_sub(c.i1).ok_or_else(|| dat("cue sheet"))?,
            None => src.len().saturating_sub(from).div_ceil(c.stride.max(1)),
        };
        if let Some(n) = next {
            (base, last) = (from + (n - c.i1) * c.stride, n);
        }
        if !files[c.file].1 {
            out.push(Track { no: c.no, src, at: from, stride: c.stride, sectors, audio: c.audio });
        }
    }
    tracks("Cue", o, out, false)
}
pub fn open_gdi(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let t = lines(&s)?;
    let mut v = vec![];
    for l in t.lines().skip(1).take(99) {
        let w = words(l);
        if w.len() < 5 {
            continue;
        }
        let src = sibling(o, &w[4])?;
        let (no, stride) = (w[0].parse().unwrap_or(0), w[3].parse().map_err(|_| Error::NotArchive)?);
        let at = w.get(5).and_then(|x| x.parse().ok()).unwrap_or(0);
        v.push(Track { no, sectors: src.len() / stride, src, at, stride, audio: w[2] == "0" });
    }
    tracks("Gdi", o, v, false)
}
pub fn open_ccd(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let t = lines(&s)?;
    if !t.trim_start().to_lowercase().starts_with("[clonecd]") {
        return Err(Error::NotArchive);
    }
    // Each entry: number in the table, first sector, data or not.
    let mut v: Vec<(u32, i64, bool)> = vec![];
    let mut cur = (0u32, 0i64, false, false);
    for l in t.lines().chain(["[End]"]) {
        let l = l.trim().to_lowercase();
        if l.starts_with('[') {
            if cur.3 && (1..=99).contains(&cur.0) || cur.3 && cur.0 == 0xa2 {
                v.push((cur.0, cur.1, cur.2));
            }
            cur = (0, 0, false, l.starts_with("[entry"));
        } else if let Some((k, x)) = l.split_once('=') {
            let n = match x.trim().strip_prefix("0x") {
                Some(h) => i64::from_str_radix(h, 16).unwrap_or(0),
                None => x.trim().parse().unwrap_or(0),
            };
            match k.trim() {
                "point" => cur.0 = n as u32,
                "plba" => cur.1 = n,
                "control" => cur.2 = n & 4 != 0,
                _ => {}
            }
        }
        if v.len() > 400 {
            return Err(dat("ccd"));
        }
    }
    let img = sibling(o, &format!("{}.img", o.name.rsplit_once('.').map_or(&*o.name, |x| x.0)))?;
    v.sort_by_key(|x| x.1);
    let mut out = vec![];
    for (i, x) in v.iter().enumerate().filter(|x| x.1.0 != 0xa2) {
        let lo = x.1.max(0) as u64;
        let hi = v.get(i + 1).map_or(img.len() / 2352, |n| n.1.max(0) as u64);
        out.push(Track { no: x.0, src: img.clone(), at: lo * 2352, stride: 2352, sectors: hi.saturating_sub(lo), audio: !x.2 });
    }
    tracks("CloneCD", o, out, false)
}
pub fn open_mds(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let b = s.get(0, s.len().min(8 << 20) as usize)?;
    if !b.starts_with(b"MEDIA DESCRIPTOR") || b.len() < 88 {
        return Err(Error::NotArchive);
    }
    if b[16] >= 2 {
        return unsup("encrypted MDS/MDX image");
    }
    let g = |p: usize, n: usize| b.get(p..p.saturating_add(n)).ok_or_else(|| dat("mds"));
    let dvd = le16(&b, 18) & 0x10 != 0;
    let mut out = vec![];
    for i in 0..le16(&b, 20).min(99) as usize {
        let p = le32(&b, 80) as usize + i * 24;
        let h = g(p, 24)?;
        let t = le32(h, 20) as usize;
        for k in 0..h[10] as usize {
            let t = g(t + k * 80, 80)?;
            if t[4] > 99 || t[4] == 0 && !dvd {
                continue; // table of contents, not a track
            }
            let x = le32(t, 12) as usize;
            let sectors = if dvd { x as u64 } else { le32(g(x, 8)?, 4) as u64 };
            let f = le32(t, 52) as usize;
            let name = match g(f, 8) {
                Ok(h) if f != 0 => {
                    let n = b.get(le32(h, 0) as usize..).unwrap_or(b"");
                    let n = &n[..n.len().min(1024)];
                    if le32(h, 4) != 0 { utf16le(n).split('\0').next().unwrap_or("").to_string() } else { text(cstr(n)) }
                }
                _ => String::new(),
            };
            let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
            let name = if name.is_empty() || name.starts_with("*.") { format!("{stem}.mdf") } else { name };
            let stride = le16(t, 16) as u64;
            out.push(Track { no: t[4].max(1) as u32, src: sibling(o, &name)?, at: le64(t, 40), stride, sectors, audio: t[0] & 7 == 1 });
        }
    }
    tracks("Mds", o, out, false)
}
pub fn nrg_at(t: &[u8]) -> Option<u64> {
    // The last 12 bytes of the file.
    if t.len() != 12 {
        None
    } else if t.starts_with(b"NER5") {
        Some(be64(t, 4))
    } else if t[4..].starts_with(b"NERO") {
        Some(be32(t, 8) as u64)
    } else {
        None
    }
}
pub fn open_nrg(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 12 {
        return Err(Error::NotArchive);
    }
    let mut p = nrg_at(&s.get(s.len() - 12, 12)?).ok_or(Error::NotArchive)?;
    let mut out: Vec<Track> = vec![];
    let add = |v: &mut Vec<Track>, at: u64, stride: u64, len: u64, mode: u32| {
        let no = v.len() as u32 + 1;
        v.push(Track { no, src: s.clone(), at, stride, sectors: len / stride.max(1), audio: matches!(mode, 7 | 0x10) });
    };
    for _ in 0..1000 {
        let h = s.get(p, 8)?;
        let n = be32(&h, 4) as u64;
        if &h[..4] == b"END!" {
            break;
        }
        if n > 1 << 20 {
            return Err(dat("nrg"));
        }
        let b = || s.get(p + 8, n as usize);
        match &h[..4] {
            b"DAOX" | b"DAOI" => {
                let (b, w) = (b()?, if h[3] == b'X' { 8 } else { 4 });
                for t in b.get(22..).unwrap_or(b"").chunks_exact(18 + 3 * w) {
                    let g = |i: usize| if w == 8 { be64(t, 18 + i * 8) } else { be32(t, 18 + i * 4) as u64 };
                    add(&mut out, g(1), be16(t, 12) as u64, g(2).saturating_sub(g(1)), t[14] as u32);
                }
            }
            b"ETN2" | b"ETNF" => {
                let (b, w) = (b()?, if h[3] == b'2' { 8 } else { 4 });
                for t in b.chunks_exact(if w == 8 { 32 } else { 20 }) {
                    let g = |i: usize| if w == 8 { be64(t, i * 8) } else { be32(t, i * 4) as u64 };
                    let mode = be32(t, 2 * w);
                    let stride = match mode {
                        0 | 2 => 2048,
                        3 => 2336,
                        0xf..=0x11 => 2448,
                        _ => 2352,
                    };
                    add(&mut out, g(0), stride, g(1), mode);
                }
            }
            _ => {}
        }
        p = p.checked_add(8 + n).ok_or_else(|| dat("nrg"))?;
    }
    tracks("Nrg", o, out, false)
}
pub fn open_cdi(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.len() < 8 {
        return Err(Error::NotArchive);
    }
    let t = s.get(s.len() - 8, 8)?;
    // From version 3.5 the length of the description is given; before, its place.
    let n = le32(&t, 4) as u64;
    let at = match le32(&t, 0) {
        0x80000004 | 0x80000005 => n,
        _ => s.len().checked_sub(n).ok_or(Error::NotArchive)?,
    };
    let at = if at >= s.len() || s.len() - at > 4 << 20 { s.len().checked_sub(n).ok_or(Error::NotArchive)? } else { at };
    if s.len() - at > 4 << 20 || s.len() - at < 16 {
        return Err(Error::NotArchive);
    }
    let d = s.get(at, (s.len() - at) as usize)?;
    let mut p = 1usize;
    let mut out = vec![];
    let mut off = 0u64;
    let e = || dat("cdi");
    let g = |p: usize, n: usize| d.get(p..p + n).ok_or_else(e);
    for _ in 0..=d[0] {
        let cnt = g(p, 15)?[1];
        p += 15;
        for _ in 0..cnt {
            p += 16;
            p += 1 + g(p, 1)?[0] as usize + 31;
            let k = le16(g(p, 2)?, 0) as usize;
            let pre = if k > 0 { le32(g(p + 2, 4)?, 0) as u64 } else { 0 };
            p += 2 + k * 4;
            let cd = le32(g(p, 4)?, 0);
            p += 4;
            for _ in 0..cd.min(100) * 18 {
                p += 1 + g(p, 1)?[0] as usize;
            }
            let t = g(p, 174)?;
            p += 174;
            let (mode, len) = (le32(t, 2), le32(t, 22) as u64);
            let stride = match le32(t, 42) {
                0 => 2048,
                1 => 2336,
                2 => 2352,
                3 => 2368,
                4 => 2448,
                _ => return Err(e()),
            };
            out.push(Track { no: out.len() as u32 + 1, src: s.clone(), at: off + pre.min(len) * stride, stride, sectors: len - pre.min(len), audio: mode == 0 });
            off += len * stride;
        }
    }
    if off > s.len() {
        return Err(Error::NotArchive);
    }
    tracks("Cdi", o, out, false)
}

// ------------------------------------------------------------------ CHD

struct ChdFile(Mutex<(chd::Chd<io::BufReader<At>>, Vec<u8>)>, u64, u64);
struct At(Source, u64);
impl Read for At {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read_at(self.1, b)?;
        self.1 += n as u64;
        Ok(n)
    }
}
impl Seek for At {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        let n = match p {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.0.len().checked_add_signed(d),
            SeekFrom::Current(d) => self.1.checked_add_signed(d),
        };
        self.1 = n.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.1)
    }
}
impl Blocks for ChdFile {
    fn block_size(&self) -> u64 {
        self.1
    }
    fn len(&self) -> u64 {
        self.2
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let mut c = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (c, tmp) = &mut *c;
        let mut o = vec![0; self.1 as usize];
        super::calm(|| c.hunk(i as u32).and_then(|mut h| h.read_hunk_in(tmp, &mut o)).map_err(chd_err))?;
        Ok(o)
    }
}
fn chd_err(e: chd::Error) -> Error {
    match e {
        chd::Error::RequiresParent => Error::Unsupported("CHD that needs a parent image".into()),
        e => Error::Data(format!("CHD: {e}")),
    }
}
/// The library takes the counts of the header as they are, so they are held
/// against what the file can describe first.
fn chd_check(s: &Source) -> Result<()> {
    let h = s.upto(0, 124)?;
    if h.len() < 76 {
        return Err(Error::NotArchive);
    }
    let len = s.len();
    let (hunks, bytes, each) = match be32(&h, 12) {
        1 | 2 => (be32(&h, 28) as u64, be32(&h, 24) as u64 * 512, 8),
        3 if h.len() > 80 => (be32(&h, 24) as u64, be32(&h, 76) as u64, 16),
        4 if h.len() > 80 => (be32(&h, 24) as u64, be32(&h, 44) as u64, 16),
        5 if h.len() > 80 => {
            let b = be32(&h, 56) as u64;
            (be64(&h, 32).div_ceil(b.max(1)), b, if be32(&h, 16) == 0 { 4 } else { 0 })
        }
        _ => return Err(dat("CHD version")),
    };
    if bytes == 0 || bytes > 64 << 20 || hunks > 1 << 32 || hunks * each > len {
        return Err(dat("CHD header"));
    }
    if each == 0 {
        // A packed map can only repeat so often.
        let m = be32(&s.get(be64(&h, 40), 4)?, 0) as u64;
        if m > len || hunks > m * 256 + 4096 {
            return Err(dat("CHD header"));
        }
    }
    check_mem(hunks * 48)
}
pub fn open_chd(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    chd_check(&s)?;
    let len = s.len();
    let mut c = chd::Chd::open(io::BufReader::new(At(s, 0)), None).map_err(chd_err)?;
    let (hs, size, units) = (c.header().hunk_size() as u64, c.header().logical_bytes(), c.header().unit_bytes());
    if hs == 0 || hs > 64 << 20 || size.div_ceil(hs) > (len + 4096) * 64 {
        return Err(dat("CHD"));
    }
    if c.header().has_parent() {
        return unsup("CHD that needs a parent image");
    }
    let refs: Vec<_> = c.metadata_refs().take(1000).filter_map(|r| r.ok()).collect();
    let mut meta = vec![];
    for r in refs {
        if let Ok(m) = r.read(c.inner()) {
            meta.push((m.metatag.to_be_bytes(), text(cstr(&m.value))));
        }
    }
    let img = Cached::new(ChdFile(Mutex::new((c, vec![])), hs, size));
    let cd: Vec<&String> = meta.iter().filter(|m| matches!(&m.0, b"CHT2" | b"CHTR" | b"CHGD")).map(|m| &m.1).collect();
    if cd.is_empty() || units != 2448 {
        let mut a = Ranges::new("Chd");
        let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
        a.add(Entry::file(format!("{stem}.{}", if meta.iter().any(|m| &m.0 == b"DVD ") { "iso" } else { "img" }), size), Some(img));
        return a.done();
    }
    let (mut at, mut v) = (0u64, vec![]);
    for l in cd {
        let g = |k: &str| l.split(' ').find_map(|x| x.strip_prefix(k)?.strip_prefix(':'));
        let n = |k: &str| g(k).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
        let (frames, ty) = (n("FRAMES"), g("TYPE").unwrap_or(""));
        // The gap is only there when its type begins with V.
        let pre = if g("PGTYPE").is_some_and(|x| x.starts_with('V')) { n("PREGAP").min(frames) } else { 0 };
        let real = frames.saturating_sub(n("PAD"));
        v.push((n("TRACK") as u32, at + pre * 2448, real.saturating_sub(pre), ty.to_string()));
        at = at.checked_add(frames.next_multiple_of(4).checked_mul(2448).ok_or_else(|| dat("CHD"))?).ok_or_else(|| dat("CHD"))?;
    }
    let one = v.len() == 1;
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0).to_string();
    let mut a = Ranges::new("Chd");
    for (no, at, n, ty) in v {
        let n = n.min(size.saturating_sub(at) / 2448);
        let name = if one { stem.clone() } else { format!("{stem} (Track {no:02})") };
        let (e, d) = if ty == "AUDIO" {
            ("wav", wav(Cached::new(Pcm { src: img.clone(), at, stride: 2448, n, swap: true })))
        } else {
            let skip = match &*ty {
                "MODE1_RAW" => 16,
                "MODE2_RAW" => 24,
                "MODE2" | "MODE2_FORM_MIX" => 8,
                _ => 0,
            };
            ("iso", Arc::new(Skip { src: img.clone(), at: at + skip, n }) as Source)
        };
        let mut x = Entry::file(format!("{name}.{e}"), d.len());
        x.method = ty;
        a.add(x, Some(d));
    }
    a.done()
}
/// 2048 bytes out of every 2448.
struct Skip {
    src: Source,
    at: u64,
    n: u64,
}
impl ReadAt for Skip {
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if off >= self.n * 2048 {
            return Ok(0);
        }
        let n = buf.len().min(2048 - (off % 2048) as usize);
        self.src.read_at(self.at + off / 2048 * 2448 + off % 2048, &mut buf[..n])
    }
    fn len(&self) -> u64 {
        self.n * 2048
    }
}

// ------------------------------------------------------------- packed ISO

pub(super) fn unzip(b: Vec<u8>, n: usize, zlib: bool) -> Result<Vec<u8>> {
    let b = if zlib { b.get(2..).unwrap_or(b"").to_vec() } else { b };
    let mut o = vec![];
    Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b))), false).take(n as u64).read_to_end(&mut o)?;
    if o.len() != n { Err(dat("compressed block")) } else { Ok(o) }
}
struct Cso {
    src: Source,
    map: Vec<u32>,
    bs: u64,
    size: u64,
    shift: u32,
    /// 0 deflate, 1 LZ4, 2 marked for each block
    how: u8,
}
impl Blocks for Cso {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let (a, b) = (self.map[i as usize], self.map[i as usize + 1]);
        let (lo, hi) = (((a & !(1 << 31)) as u64) << self.shift, ((b & !(1 << 31)) as u64) << self.shift);
        let n = self.bs.min(self.size - i * self.bs) as usize;
        let len = hi.checked_sub(lo).filter(|l| *l <= self.bs * 2 + (1 << self.shift)).ok_or_else(|| dat("CSO"))? as usize;
        let mark = a >> 31 != 0;
        if self.how != 2 && mark || self.how == 2 && len as u64 >= self.bs {
            return Ok(self.src.get(lo, n)?);
        }
        let d = self.src.upto(lo, len)?;
        if self.how == 1 || self.how == 2 && mark {
            // Padding may follow, so the length is not exact.
            return super::erofs::lz4_part(&d, n);
        }
        unzip(d, n, false)
    }
}
/// Nintendo's disc images with unused parts left out share the name.
struct Wide(Source, Vec<u64>, u64, u64);
impl Blocks for Wide {
    fn block_size(&self) -> u64 {
        self.2
    }
    fn len(&self) -> u64 {
        self.3
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let mut v = vec![0; self.2 as usize];
        if self.1[i as usize] != 0 {
            let b = self.0.upto(self.1[i as usize], v.len())?;
            v[..b.len()].copy_from_slice(&b);
        }
        Ok(v)
    }
}
pub fn open_cso(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 24)?;
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let mut a = Ranges::new("Cso");
    let bs = le32(&h, 16) as u64;
    if le32(&h, 4) >= 0x8000 && h.starts_with(b"CISO") {
        let bs = le32(&h, 4) as u64;
        if !bs.is_power_of_two() || bs > 64 << 20 {
            return Err(Error::NotArchive);
        }
        let m = s.get(8, 0x7ff8)?;
        let last = m.iter().rposition(|x| *x == 1).ok_or(Error::NotArchive)?;
        let mut at = 0x8000;
        let map = m[..=last]
            .iter()
            .map(|x| {
                let r = if *x == 1 { at } else { 0 };
                at += if *x == 1 { bs } else { 0 };
                r
            })
            .collect::<Vec<u64>>();
        let size = map.len() as u64 * bs;
        a.add(Entry::file(format!("{stem}.iso"), size), Some(Cached::new(Wide(s, map, bs, size))));
        return a.done();
    }
    let size = le64(&h, 8);
    let n = size.div_ceil(bs.max(1));
    let how = match (&h[..4], h[20]) {
        (b"CISO", 0 | 1) => 0,
        (b"CISO", 2) => 2,
        (b"ZISO", _) => 1,
        _ => return Err(Error::NotArchive),
    };
    if !bs.is_power_of_two() || bs > 16 << 20 || h[21] > 20 || (n + 1) * 4 > s.len() {
        return Err(dat("CSO header"));
    }
    let map = s.get(24, (n as usize + 1) * 4)?.chunks(4).map(|b| le32(b, 0)).collect();
    a.add(Entry::file(format!("{stem}.iso"), size), Some(Cached::new(Cso { src: s, map, bs, size, shift: h[21] as u32, how })));
    a.done()
}
struct Isz {
    segs: Vec<(Source, u64, u64, u64)>,
    /// Kind, place among all stored bytes, length.
    map: Vec<(u8, u64, u32)>,
    bs: u64,
    size: u64,
}
impl Blocks for Isz {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let n = self.bs.min(self.size - i * self.bs) as usize;
        let (k, at, len) = self.map[i as usize];
        if k == 0 {
            return Ok(vec![0; n]);
        }
        let mut d = vec![];
        for (s, off, lo, l) in &self.segs {
            let (a, b) = ((at + d.len() as u64).max(*lo), (at + len as u64).min(lo + l));
            if a < b && a == at + d.len() as u64 {
                d.extend(s.get(off + a - lo, (b - a) as usize)?);
            }
        }
        if d.len() != len as usize || d.len() < 3 {
            return Err(dat("ISZ"));
        }
        match k {
            1 => {
                d.resize(n, 0);
                Ok(d)
            }
            2 => unzip(d, n, true),
            _ => {
                d[..3].copy_from_slice(b"BZh");
                let mut o = vec![];
                bzip2::Bzip2Decoder::new(ByteIn::new(Box::new(io::Cursor::new(d))), 1).take(n as u64).read_to_end(&mut o)?;
                if o.len() != n { Err(dat("ISZ")) } else { Ok(o) }
            }
        }
    }
}
pub fn open_isz(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = s.get(0, 48)?;
    if &h[..4] != b"IsZ!" {
        return Err(Error::NotArchive);
    }
    if h[16] != 0 {
        return unsup("encrypted ISZ image");
    }
    let size = le32(&h, 12) as u64 * le16(&h, 10) as u64;
    let (n, bs, w) = (le32(&h, 25) as u64, le32(&h, 29) as u64, h[33] as u64);
    let (pt, st, dt) = (le32(&h, 35) as u64, le32(&h, 39) as u64, le32(&h, 43) as u64);
    if bs == 0 || bs > 64 << 20 || n != size.div_ceil(bs) || w > 4 || pt != 0 && (w == 0 || n * w > s.len()) {
        return Err(dat("ISZ header"));
    }
    let key = |mut b: Vec<u8>| {
        b.iter_mut().enumerate().for_each(|(i, x)| *x ^= [0xb6, 0x8c, 0xa5, 0xde][i % 4]);
        b
    };
    let mut at = 0u64;
    let mut map = vec![];
    if pt == 0 {
        map = (0..n).map(|i| (1, i * bs, bs.min(size - i * bs) as u32)).collect();
    } else {
        for p in key(s.get(pt, (n * w) as usize)?).chunks(w as usize) {
            let v = p.iter().rev().fold(0u32, |a, b| a << 8 | *b as u32);
            let bits = w as u32 * 8 - 2;
            let (k, l) = ((v >> bits) as u8, v & ((1 << bits) - 1));
            map.push((k, at, l));
            at += if k == 0 { 0 } else { l as u64 };
        }
    }
    let mut segs = vec![];
    if st == 0 {
        segs.push((s.clone(), dt, 0, s.len() - dt.min(s.len())));
    } else {
        // Size, blocks, first block, first block's place, bytes that go on.
        let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0).to_string();
        let t = key(s.get(st, 24 * 100.min((s.len() - st.min(s.len())) / 24) as usize)?);
        let mut lo = 0;
        for (i, r) in t.chunks(24).enumerate().take_while(|r| le64(r.1, 0) != 0) {
            let f = if i == 0 { s.clone() } else { sibling(o, &format!("{stem}.i{i:02}"))? };
            let off = le32(r, 16) as u64;
            let l = le64(r, 0).saturating_sub(off).min(f.len().saturating_sub(off));
            segs.push((f, off, lo, l));
            lo += l;
        }
    }
    let mut a = Ranges::new("Isz");
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    a.add(Entry::file(format!("{stem}.iso"), size), Some(Cached::new(Isz { segs, map, bs, size })));
    a.done()
}

// ------------------------------------------------------------------ ECM

/// Raw CD images whose error correction was left out, to be made up again.
struct Ecm {
    r: ByteIn,
    left: u64,
    kind: u8,
    buf: Vec<u8>,
    pos: usize,
    edc: u32,
    end: bool,
    t: Tables,
}
pub(crate) struct Tables {
    f: [u8; 256],
    b: [u8; 256],
    e: [u32; 256],
}
impl Tables {
    pub fn new() -> Self {
        let mut t = Tables { f: [0; 256], b: [0; 256], e: [0; 256] };
        for i in 0..256usize {
            let j = (i << 1 ^ if i & 128 != 0 { 0x11d } else { 0 }) & 255;
            t.f[i] = j as u8;
            t.b[i ^ j] = i as u8;
            t.e[i] = (0..8).fold(i as u32, |e, _| e >> 1 ^ if e & 1 != 0 { 0xd8018001 } else { 0 });
        }
        t
    }
    pub fn edc(&self, e: u32, b: &[u8]) -> u32 {
        b.iter().fold(e, |e, x| e >> 8 ^ self.e[((e ^ *x as u32) & 255) as usize])
    }
    fn ecc(&self, s: &mut [u8], major: usize, minor: usize, mul: usize, inc: usize, out: usize) {
        let size = major * minor;
        for m in 0..major {
            let mut i = (m >> 1) * mul + (m & 1);
            let (mut a, mut b) = (0u8, 0u8);
            for _ in 0..minor {
                let t = s[12 + i];
                i += inc;
                if i >= size {
                    i -= size;
                }
                a = self.f[(a ^ t) as usize];
                b ^= t;
            }
            a = self.b[(self.f[a as usize] ^ b) as usize];
            s[out + m] = a;
            s[out + m + major] = a ^ b;
        }
    }
    pub fn parity(&self, s: &mut [u8], zero: bool) {
        let addr: [u8; 4] = s[12..16].try_into().unwrap();
        if zero {
            s[12..16].fill(0);
        }
        self.ecc(s, 86, 24, 2, 86, 0x81c);
        self.ecc(s, 52, 43, 86, 88, 0x8c8);
        s[12..16].copy_from_slice(&addr);
    }
}
impl Ecm {
    fn fill(&mut self) -> Result<()> {
        self.pos = 0;
        self.buf.clear();
        while self.left == 0 {
            let mut c = self.r.byte()?;
            self.kind = c & 3;
            let mut n = (c >> 2 & 31) as u64;
            let mut sh = 5;
            while c & 128 != 0 {
                c = self.r.byte()?;
                if sh > 31 {
                    return Err(dat("ECM"));
                }
                n |= ((c & 127) as u64) << sh;
                sh += 7;
            }
            if n == 0xffffffff {
                let mut e = [0; 4];
                self.r.read_exact(&mut e)?;
                self.end = true;
                return if u32::from_le_bytes(e) != self.edc && !cfg!(r7z_fuzz) { Err(Error::Crc) } else { Ok(()) };
            }
            self.left = n + 1;
        }
        let t = &self.t;
        let s = &mut self.buf;
        match self.kind {
            0 => {
                let n = self.left.min(65536) as usize;
                s.resize(n, 0);
                self.r.read_exact(s)?;
                self.left -= n as u64;
            }
            1 => {
                s.resize(2352, 0);
                s[..12].copy_from_slice(&SYNC);
                s[15] = 1;
                self.r.read_exact(&mut s[12..15])?;
                self.r.read_exact(&mut s[16..2064])?;
                let e = t.edc(0, &s[..2064]);
                s[2064..2068].copy_from_slice(&e.to_le_bytes());
                t.parity(s, false);
                self.left -= 1;
            }
            k => {
                // These have no sync or header of their own: 2336 bytes.
                s.resize(2352, 0);
                let n = if k == 2 { 2048 } else { 2324 };
                self.r.read_exact(&mut s[20..24 + n])?;
                s.copy_within(20..24, 16);
                let e = t.edc(0, &s[16..24 + n]);
                s[24 + n..28 + n].copy_from_slice(&e.to_le_bytes());
                if k == 2 {
                    t.parity(s, true);
                }
                s.drain(..16);
                self.left -= 1;
            }
        }
        self.edc = t.edc(self.edc, &self.buf);
        Ok(())
    }
}
impl Read for Ecm {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() && !b.is_empty() {
            if self.end {
                return Ok(0);
            }
            self.fill()?;
        }
        let n = b.len().min(self.buf.len() - self.pos);
        b[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
pub fn open_ecm(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if s.upto(0, 4)? != b"ECM\0" {
        return Err(Error::NotArchive);
    }
    let l = o.name.to_ascii_lowercase();
    let n = if l.ends_with(".ecm") { o.name[..o.name.len() - 4].to_string() } else { format!("{}.bin", o.name) };
    let mut e = Entry::file(n, 0);
    e.size = None;
    Ok(Box::new(single::mk(
        "Ecm",
        s,
        e,
        "ECM",
        Box::new(|s| {
            let mut r = ByteIn::new(Box::new(s.reader(0, s.len())));
            r.skip(4)?;
            Ok(Box::new(Ecm { r, left: 0, kind: 0, buf: vec![], pos: 0, edc: 0, end: false, t: Tables::new() }))
        }),
    )))
}

// ------------------------------------------------------------- E01, S01

struct Ewf {
    segs: Vec<Source>,
    /// File, place, stored length, packed.
    map: Vec<(u32, u64, u32, bool)>,
    bs: u64,
    size: u64,
}
impl Blocks for Ewf {
    fn block_size(&self) -> u64 {
        self.bs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let n = self.bs.min(self.size - i * self.bs) as usize;
        let (f, at, len, z) = *self.map.get(i as usize).ok_or_else(|| dat("E01: a part is missing"))?;
        let s = &self.segs[f as usize];
        if z {
            let b = s.get(at, len as usize)?;
            let mut o = vec![];
            Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false).take(self.bs).read_to_end(&mut o)?;
            return if o.len() < n { Err(dat("E01")) } else { Ok(o) };
        }
        // Followed by an Adler-32.
        let b = s.get(at, n + 4)?;
        let a = b[..n].chunks(3800).fold((1u32, 0u32), |(mut x, mut y), c| {
            for v in c {
                x += *v as u32;
                y += x;
            }
            (x % 65521, y % 65521)
        });
        let full = i * self.bs + self.bs <= self.size;
        if full && a.1 << 16 | a.0 != le32(&b, n) && !cfg!(r7z_fuzz) {
            return Err(Error::Crc);
        }
        Ok(b[..n].to_vec())
    }
}
pub fn open_ewf(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if &s.get(0, 8)? != b"EVF\x09\x0d\x0a\xff\0" {
        return Err(Error::NotArchive);
    }
    let (stem, ext) = o.name.rsplit_once('.').unwrap_or((&o.name, "E01"));
    let c = ext.chars().next().unwrap_or('E');
    let mut segs = vec![s];
    for i in 2..14000u32 {
        // .E01 ... .E99, .EAA ... .EZZ, .FAA ...
        let e = if i < 100 {
            format!("{c}{i:02}")
        } else {
            let k = i - 100;
            let base = if c.is_lowercase() { b'a' } else { b'A' };
            let l = |x: u32| (base + (x % 26) as u8) as char;
            format!("{}{}{}", char::from_u32(c as u32 + k / 676).unwrap_or('_'), l(k / 26), l(k))
        };
        let Some(s) = (o.volumes)(&format!("{stem}.{e}")) else { break };
        segs.push(s);
    }
    let (mut map, mut bs, mut size, mut info) = (vec![], 0u64, 0u64, vec![]);
    for (f, s) in segs.iter().enumerate() {
        if s.upto(0, 8)?.get(..3) != Some(b"EVF") {
            return Err(dat("E01 part"));
        }
        let (mut p, mut sectors_end) = (13u64, 0u64);
        for _ in 0..1 << 20 {
            let h = s.get(p, 76)?;
            let (ty, next, len) = (cstr(&h[..16]).to_vec(), le64(&h, 16), le64(&h, 24));
            match &ty[..] {
                b"volume" | b"disk" | b"data" if bs == 0 => {
                    let v = s.get(p + 76, 94)?;
                    let (per, bytes) = (le32(&v, 8) as u64, le32(&v, 12) as u64);
                    bs = per * bytes;
                    size = le64(&v, 16).checked_mul(bytes).ok_or_else(|| dat("E01"))?;
                    if bs == 0 || bs > 64 << 20 || per > 1 << 20 {
                        return Err(dat("E01"));
                    }
                }
                b"header" | b"header2" if info.is_empty() && len > 76 && len < 1 << 20 => info = s.get(p + 76, (len - 76) as usize)?,
                b"sectors" => sectors_end = p.saturating_add(len),
                b"table" => {
                    let v = s.get(p + 76, 24)?;
                    let (n, base) = (le32(&v, 0) as u64, le64(&v, 8));
                    if n * 4 > s.len() {
                        return Err(dat("E01"));
                    }
                    let t = s.get(p + 100, n as usize * 4)?;
                    let mut prev: Option<(u64, bool)> = None;
                    let end = if sectors_end > 0 { sectors_end } else { p };
                    let mut push = |a: (u64, bool), b: u64| -> Result<()> {
                        let l = b.checked_sub(a.0).filter(|l| *l <= bs * 2 + 1024).ok_or_else(|| dat("E01 table"))?;
                        map.push((f as u32, a.0, l as u32, a.1));
                        Ok(())
                    };
                    for x in t.chunks(4) {
                        let v = le32(x, 0);
                        let at = base.checked_add((v & !(1 << 31)) as u64).ok_or_else(|| dat("E01"))?;
                        if let Some(a) = prev {
                            push(a, at)?;
                        }
                        prev = Some((at, v >> 31 != 0));
                    }
                    if let Some(a) = prev {
                        push(a, end)?;
                    }
                }
                b"next" | b"done" => break,
                _ => {}
            }
            if next <= p {
                break;
            }
            p = next;
        }
    }
    if bs == 0 {
        return Err(dat("E01"));
    }
    let mut a = Ranges::new("Ewf");
    let mut t = vec![];
    let _ = Inflate::new(ByteIn::new(Box::new(io::Cursor::new(info.get(2..).unwrap_or(b"").to_vec()))), false).take(1 << 16).read_to_end(&mut t);
    let t = if t.starts_with(&[0xff, 0xfe]) { utf16le(&t[2..]) } else { text(&t) };
    let l: Vec<&str> = t.lines().collect();
    if let (Some(k), Some(v)) = (l.get(2), l.get(3)) {
        for (k, v) in k.split('\t').zip(v.split('\t')).filter(|x| !x.1.is_empty()) {
            let k = match k {
                "c" => "Case",
                "n" => "Evidence",
                "a" => "Description",
                "e" => "Examiner",
                "t" => "Notes",
                _ => continue,
            };
            a.props.push((k.into(), v.into()));
        }
    }
    if (map.len() as u64) < size.div_ceil(bs) {
        a.props.push(("Warning".into(), "a part of the image is missing".into()));
    }
    a.add(Entry::file(format!("{stem}.img"), size), Some(Cached::new(Ewf { segs, map, bs, size })));
    a.done()
}
