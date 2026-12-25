//! InstallShield cabinets (data1.hdr, data1.cab, data2.cab ...). The layout
//! is that of unshield (David Eriksson and others, MIT).
use crate::arc::*;
use crate::codec::deflate::Inflate;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use md5::{Digest, Md5};
use std::io::{self, Read};
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(format!("InstallShield: {s}"))
}
struct Vol {
    src: Source,
    first: u32,
    last: u32,
    /// Place and stored size of what it holds of its first and last file.
    head: (u64, u64),
    tail: (u64, u64),
}
fn major(v: u32) -> u32 {
    match v >> 24 {
        1 => v >> 12 & 15,
        2 | 4 => (v & 0xffff) / 100,
        _ => 0,
    }
}
fn volume(s: Source) -> Result<Vol> {
    let h = s.get(0, 84)?;
    if &h[..4] != b"ISc(" {
        return Err(dat("volume"));
    }
    let (f, l) = (le32(&h, 28), le32(&h, 32));
    let (head, tail) = if major(le32(&h, 4)) > 5 {
        ((le64(&h, 36), le64(&h, 52)), (le64(&h, 60), le64(&h, 76)))
    } else {
        let g = |o: usize| le32(&h, o) as u64;
        ((g(36), g(44)), (g(48), g(56)))
    };
    Ok(Vol { src: s, first: f, last: l, head, tail })
}
struct Item {
    parts: Vec<(usize, u64, u64)>,
    size: u64,
    flags: u16,
    md5: [u8; 16],
}
struct Shield {
    vols: Vec<Option<Vol>>,
    old: bool,
    items: Vec<Entry>,
    of: Vec<Item>,
}
pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if src.upto(0, 4)? != b"ISc(" {
        return Err(Error::NotArchive);
    }
    let base = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0).trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
    let find = |n: String| (o.volumes)(&n).or_else(|| (o.volumes)(&n.to_lowercase())).or_else(|| (o.volumes)(&n.to_uppercase()));
    let has = |s: &Source| s.get(0, 20).is_ok_and(|h| h.starts_with(b"ISc(") && le32(&h, 16) != 0);
    let head = if has(&src) { src.clone() } else { find(format!("{base}1.hdr")).or_else(|| find(format!("{base}1.cab"))).filter(has).ok_or_else(|| Error::Msg(format!("Cannot find the file {base}1.hdr")))? };
    let h = head.get(0, 20)?;
    let (ver, d) = (le32(&h, 4), le32(&h, 12) as u64);
    let m = major(ver);
    if head.len() > 256 << 20 {
        // A cabinet with its own header: the header is at its start.
        check_mem(head.len())?;
    }
    let desc = head.get(d, 48)?;
    let table = d + le32(&desc, 12) as u64;
    let (nd, nf, recs) = (le32(&desc, 28) as u64, le32(&desc, 40) as u64, le32(&desc, 44) as u64);
    // Everything of the header, which ends where data begins or the file does.
    let end = (d + le32(&h, 16) as u64).max(table + le32(&desc, 20) as u64).min(head.len());
    let b = head.get(0, end as usize)?;
    if (nd + nf) * 4 > end {
        return Err(dat("header"));
    }
    let t = table as usize;
    let name = |off: u32| -> String {
        let r = b.get(t.saturating_add(off as usize)..).unwrap_or(b"");
        let r = &r[..r.len().min(2048)];
        if m >= 17 { utf16le(r).split('\0').next().unwrap_or("").into() } else { text(cstr(r)) }
    };
    let tab = |i: u64| b.get(t + i as usize * 4..t + i as usize * 4 + 4).map(|x| le32(x, 0)).ok_or_else(|| dat("table"));
    let dirs: Vec<String> = (0..nd).map(|i| tab(i).map(name)).collect::<Result<_>>()?;
    let mut vols: Vec<Option<Vol>> = vec![None];
    let load = |vols: &mut Vec<Option<Vol>>, n: usize| -> bool {
        while vols.len() <= n && n < 1000 {
            let k = vols.len();
            let own = o.name.to_lowercase() == format!("{base}{k}.cab").to_lowercase();
            let v = if own { Some(src.clone()) } else { find(format!("{base}{k}.cab")) }.or_else(|| (k == 1 && head.len() > end + 16).then(|| head.clone()));
            vols.push(v.and_then(|s| volume(s).ok()));
        }
        vols.get(n).is_some_and(|v| v.is_some())
    };
    if m <= 5 {
        for n in 1..1000 {
            if !load(&mut vols, n) {
                break;
            }
        }
    }
    let (mut raw, mut all) = (vec![], vec![]);
    for i in 0..nf {
        let r: Vec<u8> = if m <= 5 {
            let at = t + tab(nd + i)? as usize;
            b.get(at..at + 58).ok_or_else(|| dat("file table"))?.to_vec()
        } else {
            let at = t as u64 + recs + i * 0x57;
            b.get(at as usize..at as usize + 0x57).ok_or_else(|| dat("file table"))?.to_vec()
        };
        if m <= 5 {
            let v = 1; // found by the numbers in the volumes below
            raw.push((le32(&r, 0), le16(&r, 4), le16(&r, 8), le32(&r, 10) as u64, le32(&r, 14) as u64, le32(&r, 38) as u64, v, false, 0));
            all.push(if m == 5 { r[42..58].try_into().unwrap() } else { [0; 16] });
        } else {
            raw.push((le32(&r, 58), le16(&r, 62), le16(&r, 0), le64(&r, 2), le64(&r, 10), le64(&r, 18), le16(&r, 85) as usize, r[84] & 1 != 0, le32(&r, 76) as usize));
            all.push(r[26..42].try_into().unwrap());
        }
    }
    let (mut items, mut of, mut seen) = (vec![], vec![], std::collections::HashSet::new());
    for i in 0..raw.len() {
        let (n, dir, flags, size, ..) = raw[i];
        // Unused places in the table have no name or no data.
        if n == 0 || flags & 8 != 0 || raw[i].5 == 0 && size > 0 && !raw[i].7 {
            continue;
        }
        let mut k = i;
        for _ in 0..raw.len() {
            if !raw[k].7 || raw[k].8 >= raw.len() {
                break;
            }
            k = raw[k].8;
        }
        let (_, _, fl, _, packed, at, mut v, ..) = raw[k];
        let stored = if fl & 4 != 0 { packed } else { raw[k].3 };
        let mut parts = vec![];
        let mut left = stored;
        if m <= 5 {
            v = (1..vols.len()).find(|n| vols[*n].as_ref().is_some_and(|x| x.first as usize <= k && k <= x.last as usize)).unwrap_or(1);
        }
        let mut from = at;
        while left > 0 && parts.len() < 1000 {
            if m > 5 {
                load(&mut vols, v);
            }
            let Some(Some(x)) = vols.get(v) else { break };
            let mut n = left.min(x.src.len().saturating_sub(from));
            let split = fl & 1 != 0 || m <= 5;
            if split && !parts.is_empty() {
                (from, n) = (x.head.0, x.head.1.min(left));
            } else if split && x.last as usize == k && x.tail.0 != 0x7fffffff && x.tail.1 < left && x.tail.1 > 0 {
                (from, n) = (x.tail.0, x.tail.1);
            }
            if n == 0 {
                break;
            }
            parts.push((v, from, n));
            left -= n;
            v += 1;
            from = 0;
            if !split {
                break;
            }
        }
        let p = format!("{}/{}", dirs.get(dir as usize).map_or("", |x| x), name(n)).replace('\\', "/");
        let p = p.split('/').filter(|x| !x.is_empty() && *x != "." && *x != "..").collect::<Vec<_>>().join("/");
        let mut q = p.clone();
        let mut c = 2;
        while !seen.insert(q.to_lowercase()) {
            q = match p.rsplit_once('.').filter(|x| !x.1.contains('/')) {
                Some((a, b)) => format!("{a}~{c}.{b}"),
                None => format!("{p}~{c}"),
            };
            c += 1;
        }
        let mut e = Entry::file(q, size);
        e.packed = Some(stored);
        e.method = if fl & 4 != 0 { "Deflate" } else { "Copy" }.into();
        items.push(e);
        of.push(Item { parts, size, flags: fl, md5: all[k] });
    }
    let old = matches!(ver >> 24, 1 | 2 | 4) && m < 5;
    if items.is_empty() {
        return Err(Error::NotArchive);
    }
    Ok(Box::new(Shield { vols, old, items, of }))
}
struct Clear(Rd, u64);
impl Read for Clear {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(b)?;
        for x in &mut b[..n] {
            *x = (*x ^ 0xd5).rotate_right(2).wrapping_sub((self.1 % 0x47) as u8);
            self.1 += 1;
        }
        Ok(n)
    }
}
/// Pieces of deflated data, each on its own.
struct Chunks {
    r: io::BufReader<Rd>,
    old: bool,
    buf: Vec<u8>,
    at: usize,
    left: u64,
    sum: Md5,
    want: [u8; 16],
}
impl Chunks {
    fn next(&mut self) -> Result<()> {
        let mut c = vec![];
        if self.old {
            // Each ends with an empty stored block; that is data still where
            // no new block can begin behind it.
            loop {
                let mut x = [0];
                if self.r.read(&mut x)? == 0 {
                    break;
                }
                c.push(x[0]);
                if c.len() > 64 << 20 {
                    return Err(dat("piece"));
                }
                if c.ends_with(&[0, 0, 0xff, 0xff]) && io::BufRead::fill_buf(&mut self.r)?.first().is_none_or(|b| b & 1 == 0) {
                    break;
                }
            }
        } else {
            let mut l = [0; 2];
            self.r.read_exact(&mut l)?;
            c.resize(u16::from_le_bytes(l) as usize, 0);
            self.r.read_exact(&mut c)?;
        }
        if c.is_empty() {
            return Err(dat("piece"));
        }
        c.extend([1, 0, 0, 0xff, 0xff]);
        self.buf.clear();
        self.at = 0;
        Inflate::new(ByteIn::new(Box::new(io::Cursor::new(c))), false).take(self.left).read_to_end(&mut self.buf)?;
        Ok(())
    }
}
impl Read for Chunks {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let mut idle = 0;
        while self.at == self.buf.len() {
            if self.left == 0 || b.is_empty() {
                return Ok(0);
            }
            self.next()?;
            idle += 1;
            if idle > 1000 {
                return Err(dat("empty pieces").into());
            }
            self.left -= self.buf.len() as u64;
            self.sum.update(&self.buf);
            if self.left == 0 && self.want != [0; 16] && self.sum.clone().finalize()[..] != self.want && !cfg!(r7z_fuzz) {
                return Err(Error::Crc.into());
            }
        }
        let n = b.len().min(self.buf.len() - self.at);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Archive for Shield {
    fn kind(&self) -> &'static str {
        "InstallShieldCab"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let f = &self.of[i];
        let v: Vec<Source> = f.parts.iter().map(|p| section(&self.vols[p.0].as_ref().unwrap().src, p.1, p.2)).collect();
        let s = if v.is_empty() { Arc::new(vec![]) as Source } else { Concat::new(v) };
        if s.len() < self.items[i].packed.unwrap_or(0) {
            return Err(dat("a cabinet is missing"));
        }
        let mut r: Rd = Box::new(s.reader(0, s.len()));
        if f.flags & 2 != 0 {
            r = Box::new(Clear(r, 0));
        }
        if f.flags & 4 == 0 {
            return Ok(r);
        }
        Ok(Box::new(Chunks { r: io::BufReader::new(r), old: self.old, buf: vec![], at: 0, left: f.size, sum: Md5::new(), want: f.md5 }))
    }
}
