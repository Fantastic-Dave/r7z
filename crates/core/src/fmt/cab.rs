//! Microsoft Cabinet, also spread over several files.
use crate::arc::*;
use crate::arc_basics;
use crate::codec::{deflate::Inflate, msft::*};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read};

struct Folder {
    /// (source, offset of first data block, blocks, reserved bytes per block)
    parts: Vec<(Source, u64, usize, usize)>,
    method: u16,
}
pub struct Cab {
    items: Vec<Entry>,
    /// folder, offset in it
    at: Vec<(usize, u64)>,
    folders: Vec<Folder>,
    warn: Vec<String>,
    phys: u64,
    vols: usize,
}
fn mname(m: u16) -> String {
    match m & 15 {
        0 => "None".into(),
        1 => "MSZip".into(),
        2 => format!("Quantum:{}", m >> 8 & 31),
        3 => format!("LZX:{}", m >> 8 & 31),
        x => x.to_string(),
    }
}
fn zstr(s: &Source, p: &mut u64) -> Result<Vec<u8>> {
    let b = s.upto(*p, 1024)?;
    let n = b.iter().position(|c| *c == 0).ok_or(Error::Data("CAB string".into()))?;
    *p += n as u64 + 1;
    Ok(b[..n].to_vec())
}
struct Head {
    prev: Option<String>,
    next: Option<String>,
}
impl Cab {
    /// Number of cabinets in the set.
    pub(crate) fn parts(&self) -> usize {
        self.vols
    }
    /// Where an item's data is: the folder and the place in it.
    pub(crate) fn place(&self, i: usize) -> (usize, u64) {
        self.at[i]
    }
    pub(crate) fn whole(&self, f: usize) -> Result<Rd> {
        Ok(Box::new(self.folder(f)?))
    }
    pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
        let mut c = Cab { items: vec![], at: vec![], folders: vec![], warn: vec![], phys: 0, vols: 1 };
        // Rewind to the first cabinet of the set, then walk forward.
        let mut chain = vec![src.clone()];
        let mut h = Self::head(&src)?;
        while let Some(p) = h.prev.take() {
            let Some(s) = (o.volumes)(&p) else {
                c.warn.push(format!("Missing volume : {p}"));
                break;
            };
            h = Self::head(&s)?;
            chain.insert(0, s);
            if chain.len() > 1000 {
                break;
            }
        }
        let mut h = Self::head(chain.last().unwrap())?;
        while let Some(n) = h.next.take() {
            let Some(s) = (o.volumes)(&n) else {
                c.warn.push(format!("Missing volume : {n}"));
                break;
            };
            h = Self::head(&s)?;
            chain.push(s);
            if chain.len() > 1000 {
                break;
            }
        }
        c.vols = chain.len();
        for s in chain {
            c.volume(&s)?;
        }
        Ok(Box::new(c))
    }
    fn head(s: &Source) -> Result<Head> {
        let h = s.get(0, 36)?;
        if &h[..4] != b"MSCF" || le32(&h, 4) != 0 || h[25] != 1 {
            return Err(Error::NotArchive);
        }
        let fl = le16(&h, 30);
        let mut p = 36;
        if fl & 4 != 0 {
            p += 4 + le16(&s.get(36, 2)?, 0) as u64;
        }
        let mut r = Head { prev: None, next: None };
        if fl & 1 != 0 {
            r.prev = Some(text(&zstr(s, &mut p)?));
            zstr(s, &mut p)?;
        }
        if fl & 2 != 0 {
            r.next = Some(text(&zstr(s, &mut p)?));
            zstr(s, &mut p)?;
        }
        Ok(r)
    }
    fn volume(&mut self, s: &Source) -> Result<()> {
        let h = s.get(0, 36)?;
        self.phys = le32(&h, 8) as u64;
        let (nfo, nfi, fl) = (le16(&h, 26) as usize, le16(&h, 28) as usize, le16(&h, 30));
        let mut p = 36u64;
        let (mut fr, mut dr) = (0, 0);
        if fl & 4 != 0 {
            let r = s.get(36, 4)?;
            fr = r[2] as u64;
            dr = r[3] as usize;
            p += 4 + le16(&r, 0) as u64;
        }
        for bit in [1, 2] {
            if fl & bit != 0 {
                zstr(s, &mut p)?;
                zstr(s, &mut p)?;
            }
        }
        let base = self.folders.len();
        let mut new = Vec::new();
        for _ in 0..nfo {
            let b = s.get(p, 8)?;
            p += 8 + fr;
            new.push(Folder { parts: vec![(s.clone(), le32(&b, 0) as u64, le16(&b, 4) as usize, dr)], method: le16(&b, 6) });
        }
        let mut p = le32(&h, 16) as u64;
        // The first folder continues the last one of the previous cabinet
        // when any file says so.
        let mut files = Vec::new();
        for _ in 0..nfi {
            let b = s.get(p, 16)?;
            p += 16;
            let n = zstr(s, &mut p)?;
            files.push((b, n));
        }
        let joined = base > 0 && files.iter().any(|f| matches!(le16(&f.0, 8), 0xfffd | 0xffff));
        let shift = if joined {
            let f = new.remove(0);
            self.folders[base - 1].parts.extend(f.parts);
            base - 1
        } else {
            base
        };
        self.folders.extend(new);
        for (b, n) in files {
            let fo = le16(&b, 8);
            let fo = match fo {
                0xfffd | 0xffff => {
                    if joined {
                        continue; // already listed by the cabinet it began in
                    }
                    shift
                }
                0xfffe => self.folders.len() - 1,
                x => x as usize + shift,
            };
            if fo >= self.folders.len() {
                return data("CAB header");
            }
            let at = le16(&b, 14);
            let name = if at & 0x80 != 0 { String::from_utf8_lossy(&n).into_owned() } else { text(&n) };
            let mut e = Entry::file(name.replace('\\', "/").trim_start_matches('/'), le32(&b, 0) as u64);
            e.packed = None;
            e.mtime = Some(from_dos((le16(&b, 10) as u32) << 16 | le16(&b, 12) as u32));
            e.attrib = Some(at as u32 & 0x3f);
            e.method = mname(self.folders[fo].method);
            e.block = Some(fo);
            self.items.push(e);
            self.at.push((fo, le32(&b, 4) as u64));
        }
        Ok(())
    }
    fn folder(&self, i: usize) -> Result<FolderRead> {
        let f = &self.folders[i];
        let m = match f.method & 15 {
            0 => Dec::Copy,
            1 => Dec::Zip(Box::new(Inflate::new(ByteIn::new(Box::new(io::empty())), false))),
            2 => Dec::Q(Quantum::new(f.method as u32 >> 8 & 31)?),
            3 => Dec::Lzx(Box::new(Lzx::new(f.method as u32 >> 8 & 31, false)?)),
            _ => return unsup(mname(f.method)),
        };
        Ok(FolderRead { parts: f.parts.clone(), pi: 0, left: f.parts[0].2, pos: f.parts[0].1, dec: m, out: vec![], at: 0, first: true })
    }
}
enum Dec {
    Copy,
    Zip(Box<Inflate>),
    Q(Quantum),
    Lzx(Box<Lzx>),
}
struct FolderRead {
    parts: Vec<(Source, u64, usize, usize)>,
    pi: usize,
    left: usize,
    pos: u64,
    dec: Dec,
    out: Vec<u8>,
    at: usize,
    first: bool,
}
impl FolderRead {
    /// One data block; a block may continue in the next cabinet.
    fn block(&mut self) -> Result<Option<(Vec<u8>, usize)>> {
        let mut b = Vec::new();
        loop {
            while self.left == 0 {
                self.pi += 1;
                let Some(p) = self.parts.get(self.pi) else {
                    return if b.is_empty() { Ok(None) } else { data("CAB block") };
                };
                self.left = p.2;
                self.pos = p.1;
            }
            let (s, _, _, res) = &self.parts[self.pi];
            let h = s.get(self.pos, 8 + res)?;
            let (pk, un) = (le16(&h, 4) as usize, le16(&h, 6) as usize);
            let d = s.get(self.pos + 8 + *res as u64, pk)?;
            self.pos += (8 + res + pk) as u64;
            self.left -= 1;
            let want = le32(&h, 0);
            if want != 0 {
                let sum = |b: &[u8], mut s: u32| {
                    let mut c = b.chunks_exact(4);
                    for w in &mut c {
                        s ^= le32(w, 0);
                    }
                    s ^ c.remainder().iter().fold(0, |a, x| a << 8 | *x as u32)
                };
                if sum(&h[4..], sum(&d, 0)) != want {
                    return Err(Error::Crc);
                }
            }
            b.extend(d);
            if un != 0 {
                if un > 1 << 15 {
                    return data("CAB block");
                }
                return Ok(Some((b, un)));
            }
        }
    }
    fn next(&mut self) -> Result<bool> {
        let Some((b, un)) = self.block()? else { return Ok(false) };
        self.at = 0;
        let first = std::mem::replace(&mut self.first, false);
        self.out = match &mut self.dec {
            Dec::Copy => b,
            Dec::Zip(z) => {
                if b.get(..2) != Some(b"CK") {
                    return data("CAB MSZip block");
                }
                z.restart(ByteIn::new(Box::new(io::Cursor::new(b[2..].to_vec()))));
                let mut v = Vec::with_capacity(un);
                (&mut **z).take(un as u64 + 1).read_to_end(&mut v)?;
                v
            }
            Dec::Q(q) => q.chunk(&b, un)?,
            Dec::Lzx(l) => l.chunk(&b, un, !first)?,
        };
        if self.out.len() != un {
            return data("CAB block size");
        }
        Ok(true)
    }
}
impl Read for FolderRead {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        while self.at == self.out.len() {
            if o.is_empty() || !self.next()? {
                return Ok(0);
            }
        }
        let n = o.len().min(self.out.len() - self.at);
        o[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
impl Archive for Cab {
    arc_basics!("Cab");
    fn info(&self) -> Vec<(String, String)> {
        let mut m: Vec<String> = self.folders.iter().map(|f| mname(f.method)).collect();
        m.dedup();
        vec![("Method".into(), m.join(" ")), ("Blocks".into(), self.folders.len().to_string()), ("Volumes".into(), self.vols.to_string())]
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        (self.vols == 1).then_some(self.phys)
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (f, o) = self.at[i];
        let mut r = self.folder(f)?;
        io::copy(&mut (&mut r).take(o), &mut io::sink())?;
        Ok(Box::new(Exact { r, left: self.items[i].size.unwrap() }))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        solid(&self.items, &self.at, want, sink, &|f| Ok(Box::new(self.folder(f)?)))
    }
}

/// Extracts items that are slices of folder streams, decoding each folder
/// once if its items are in order.
pub fn solid(items: &[Entry], at: &[(usize, u64)], want: &[usize], sink: &mut dyn Sink, open: &dyn Fn(usize) -> Result<Rd>) -> Result<()> {
    let mut cur: Option<(usize, Rd, u64)> = None;
    for &i in want {
        let e = &items[i];
        if e.is_dir {
            sink.item(i, e, Ok(&mut io::empty()))?;
            continue;
        }
        let (f, off) = at[i];
        let size = e.size.unwrap_or(0);
        if !matches!(&cur, Some((g, _, p)) if *g == f && *p <= off) {
            match open(f) {
                Ok(r) => cur = Some((f, r, 0)),
                Err(er) => {
                    cur = None;
                    sink.item(i, e, Err(er))?;
                    continue;
                }
            }
        }
        let (_, r, p) = cur.as_mut().unwrap();
        let skip = io::copy(&mut r.take(off - *p), &mut io::sink());
        let mut x = Exact { r: &mut *r, left: size };
        match skip {
            Err(er) => {
                sink.item(i, e, Err(er.into()))?;
                cur = None;
                continue;
            }
            Ok(_) => sink.item(i, e, Ok(&mut x))?,
        }
        let ok = io::copy(&mut x, &mut io::sink()).is_ok();
        *p = off + size;
        if !ok {
            cur = None;
        }
    }
    Ok(())
}
