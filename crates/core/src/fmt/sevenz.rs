//! 7z reading.
use crate::arc::*;
use crate::arc_basics;
use crate::codec::{brotli, bzip2, lz4, deflate, filters::*, lzma_dec::*, ppmd, zstd};
use crate::crypto::*;
use crate::error::*;
use crate::io::*;
use crate::util::same;
use std::io::{self, Read};
use std::sync::Mutex;

pub const SIG: [u8; 6] = [b'7', b'z', 0xbc, 0xaf, 0x27, 0x1c];

pub mod id {
    pub const COPY: u64 = 0;
    pub const DELTA: u64 = 3;
    pub const X86: u64 = 4;
    pub const PPC: u64 = 5;
    pub const IA64: u64 = 6;
    pub const ARM: u64 = 7;
    pub const ARMT: u64 = 8;
    pub const SPARC: u64 = 9;
    pub const ARM64: u64 = 0xa;
    pub const RISCV: u64 = 0xb;
    pub const LZMA2: u64 = 0x21;
    pub const LZMA: u64 = 0x030101;
    pub const BCJ: u64 = 0x03030103;
    pub const BCJ2: u64 = 0x0303011b;
    pub const PPMD: u64 = 0x030401;
    pub const DEFLATE: u64 = 0x040108;
    pub const DEFLATE64: u64 = 0x040109;
    pub const BZIP2: u64 = 0x040202;
    pub const ZSTD: u64 = 0x04f71101;
    pub const BROTLI: u64 = 0x04f71102;
    pub const LZ4: u64 = 0x04f71104;
    pub const LZ5: u64 = 0x04f71105;
    pub const LIZARD: u64 = 0x04f71106;
    pub const XCHACHA: u64 = 0x06f10702;
    pub const XCHACHA_POLY: u64 = 0x06f10703;
    pub const AES: u64 = 0x06f10701;
}

#[derive(Clone, Debug)]
pub struct Coder {
    pub id: u64,
    pub nin: usize,
    pub nout: usize,
    pub props: Vec<u8>,
}
#[derive(Clone, Debug, Default)]
pub struct Folder {
    pub coders: Vec<Coder>,
    /// (in stream, out stream)
    pub binds: Vec<(usize, usize)>,
    pub packed: Vec<usize>,
    pub unpack: Vec<u64>,
    pub crc: Option<u32>,
    /// Index of the first pack stream and its file offset.
    pub first_pack: usize,
}
impl Folder {
    fn main_out(&self) -> Option<usize> {
        (0..self.unpack.len()).find(|o| !self.binds.iter().any(|b| b.1 == *o))
    }
    pub fn size(&self) -> u64 {
        self.main_out().map_or(0, |o| self.unpack[o])
    }
    pub fn encrypted(&self) -> bool {
        self.coders.iter().any(|c| matches!(c.id, id::AES | id::XCHACHA | id::XCHACHA_POLY))
    }
    fn first_in(&self, c: usize) -> usize {
        self.coders[..c].iter().map(|x| x.nin).sum()
    }
    /// Text such as `BCJ LZMA2:24 7zAES:19`.
    pub fn method(&self) -> String {
        let mut v: Vec<String> = Vec::new();
        for c in &self.coders {
            let p = &c.props;
            let dict = |d: u32| if d.is_power_of_two() { d.trailing_zeros().to_string() } else if d % (1 << 20) == 0 { format!("{}m", d >> 20) } else { format!("{}k", d >> 10) };
            v.push(match c.id {
                id::COPY => "Copy".into(),
                id::DELTA => format!("Delta:{}", p.first().map_or(0, |x| *x as u32 + 1)),
                id::X86 => "x86".into(),
                id::BCJ => "BCJ".into(),
                id::PPC | 0x03030205 => "PPC".into(),
                id::IA64 | 0x03030401 => "IA64".into(),
                id::ARM | 0x03030501 => "ARM".into(),
                id::ARMT | 0x03030701 => "ARMT".into(),
                id::SPARC | 0x03030805 => "SPARC".into(),
                id::ARM64 => "ARM64".into(),
                id::RISCV => "RISCV".into(),
                0x020302 => "Swap2".into(),
                0x020304 => "Swap4".into(),
                id::LZMA2 => format!("LZMA2:{}", p.first().and_then(|&x| lzma2_dict(x)).map_or("?".into(), |d| dict(d))),
                id::LZMA => {
                    let mut s = format!("LZMA:{}", dict(le32(p, 1)));
                    if let Some(&d) = p.first().filter(|d| **d != 0x5d) {
                        s += &format!(":lc{}lp{}pb{}", d % 9, d / 9 % 5, d / 45);
                    }
                    s
                }
                id::BCJ2 => "BCJ2".into(),
                id::PPMD => format!("PPMD:o{}:mem{}", p.first().unwrap_or(&0), dict(le32(p, 1))),
                id::DEFLATE => "Deflate".into(),
                id::DEFLATE64 => "Deflate64".into(),
                id::BZIP2 => "BZip2".into(),
                id::ZSTD => "ZSTD".into(),
                id::BROTLI => "BROTLI".into(),
                id::LZ4 => "LZ4".into(),
                id::LZ5 => "LZ5".into(),
                id::LIZARD => "LIZARD".into(),
                id::XCHACHA => format!("XChaCha20:{}", p.first().map_or(0, |x| x & 0x3f)),
                id::XCHACHA_POLY => format!("XChaCha20-Poly1305:{}", p.first().map_or(0, |x| x & 0x3f)),
                id::AES => format!("7zAES:{}", p.first().map_or(0, |x| x & 0x3f)),
                x => format!("{x:X}"),
            });
        }
        v.join(" ")
    }
}

/// Bounds checked cursor over the header.
struct Cur<'a>(&'a [u8], usize);
impl<'a> Cur<'a> {
    fn u8(&mut self) -> Result<u8> {
        let b = *self.0.get(self.1).ok_or(Error::Data("7z header".into()))?;
        self.1 += 1;
        Ok(b)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let e = self.1.checked_add(n).filter(|e| *e <= self.0.len()).ok_or(Error::Data("7z header".into()))?;
        let r = &self.0[self.1..e];
        self.1 = e;
        Ok(r)
    }
    fn num(&mut self) -> Result<u64> {
        let f = self.u8()?;
        let mut m = 0x80u8;
        let mut v = 0u64;
        for i in 0..8 {
            if f & m == 0 {
                return Ok(v | ((f & (m - 1)) as u64) << (8 * i));
            }
            v |= (self.u8()? as u64) << (8 * i);
            m >>= 1;
        }
        Ok(v)
    }
    /// A count; each counted thing takes at least a byte of header, so
    /// larger values are damage.
    fn count(&mut self) -> Result<usize> {
        let n = self.num()?;
        if n > self.0.len() as u64 + 16 {
            return data("7z header");
        }
        Ok(n as usize)
    }
    fn bits(&mut self, n: usize) -> Result<Vec<bool>> {
        let b = self.take(n.div_ceil(8))?;
        Ok((0..n).map(|i| b[i / 8] >> (7 - i % 8) & 1 == 1).collect())
    }
    fn bits_all(&mut self, n: usize) -> Result<Vec<bool>> {
        if self.u8()? != 0 {
            return Ok(vec![true; n]);
        }
        self.bits(n)
    }
    fn crcs(&mut self, n: usize) -> Result<Vec<Option<u32>>> {
        let d = self.bits_all(n)?;
        d.into_iter().map(|d| if d { Ok(Some(le32(self.take(4)?, 0))) } else { Ok(None) }).collect()
    }
    /// Skip unknown properties until `want`.
    fn until(&mut self, want: u64) -> Result<()> {
        loop {
            let t = self.num()?;
            if t == want {
                return Ok(());
            }
            if t == 0 {
                return data("7z header");
            }
            let n = self.num()?;
            self.take(n as usize)?;
        }
    }
}

#[derive(Default)]
struct Streams {
    pack: Vec<u64>, // sizes
    offs: Vec<u64>,
    folders: Vec<Folder>,
    subs: Vec<Vec<(u64, Option<u32>)>>,
}
impl Streams {
    fn read(c: &mut Cur) -> Result<Self> {
        let mut s = Streams::default();
        let mut t = c.num()?;
        if t == 6 {
            let mut off = 32u64.checked_add(c.num()?).ok_or(Error::Data("7z header".into()))?;
            let n = c.count()?;
            c.until(9)?;
            for _ in 0..n {
                let z = c.num()?;
                s.pack.push(z);
                s.offs.push(off);
                off = off.checked_add(z).ok_or(Error::Data("7z header".into()))?;
            }
            loop {
                match c.num()? {
                    0 => break,
                    0xa => {
                        c.crcs(n)?;
                    }
                    _ => {
                        let n = c.num()?;
                        c.take(n as usize)?;
                    }
                }
            }
            t = c.num()?;
        }
        if t == 7 {
            c.until(0xb)?;
            let n = c.count()?;
            if c.u8()? != 0 {
                return unsup("external 7z header");
            }
            let mut fp = 0;
            for _ in 0..n {
                let mut f = Self::folder(c)?;
                f.first_pack = fp;
                fp += f.packed.len();
                s.folders.push(f);
            }
            if fp > s.pack.len() {
                return data("7z header");
            }
            c.until(0xc)?;
            for f in &mut s.folders {
                let k: usize = f.coders.iter().map(|x| x.nout).sum();
                for _ in 0..k {
                    f.unpack.push(c.num()?);
                }
                if f.main_out().is_none() {
                    return data("7z header");
                }
            }
            loop {
                match c.num()? {
                    0 => break,
                    0xa => {
                        for (f, x) in s.folders.iter_mut().zip(c.crcs(n)?) {
                            f.crc = x;
                        }
                    }
                    _ => {
                        let n = c.num()?;
                        c.take(n as usize)?;
                    }
                }
            }
            t = c.num()?;
        }
        let mut counts = vec![1usize; s.folders.len()];
        let mut sizes_done = false;
        if t == 8 {
            loop {
                t = c.num()?;
                match t {
                    0xd => {
                        for x in &mut counts {
                            *x = c.count()?;
                        }
                    }
                    0 | 9 | 0xa => break,
                    _ => {
                        let n = c.num()?;
                        c.take(n as usize)?;
                    }
                }
            }
            for (f, &k) in s.folders.iter().zip(&counts) {
                let mut v = Vec::new();
                let mut left = f.size();
                for i in 0..k {
                    let z = if i + 1 == k { left } else if t == 9 { c.num()? } else { return data("7z header") };
                    left = left.checked_sub(z).ok_or(Error::Data("7z header".into()))?;
                    v.push((z, None));
                }
                s.subs.push(v);
            }
            sizes_done = true;
            if t == 9 {
                t = c.num()?;
            }
            while t != 0 {
                if t == 0xa {
                    let miss: usize = s.folders.iter().zip(&counts).map(|(f, &k)| if k == 1 && f.crc.is_some() { 0 } else { k }).sum();
                    let mut d = c.crcs(miss)?.into_iter();
                    for (f, v) in s.folders.iter().zip(&mut s.subs) {
                        if v.len() == 1 && f.crc.is_some() {
                            v[0].1 = f.crc;
                        } else {
                            for x in v {
                                x.1 = d.next().flatten();
                            }
                        }
                    }
                } else {
                    let n = c.num()?;
                    c.take(n as usize)?;
                }
                t = c.num()?;
            }
            t = c.num()?;
        }
        if !sizes_done {
            s.subs = s.folders.iter().map(|f| vec![(f.size(), f.crc)]).collect();
        }
        for (f, v) in s.folders.iter().zip(&mut s.subs) {
            if v.len() == 1 && v[0].1.is_none() {
                v[0].1 = f.crc;
            }
        }
        if t != 0 {
            return data("7z header");
        }
        Ok(s)
    }
    fn folder(c: &mut Cur) -> Result<Folder> {
        let mut f = Folder::default();
        let n = c.num()?;
        if n == 0 || n > 32 {
            return unsup("7z coder count");
        }
        for _ in 0..n {
            let b = c.u8()?;
            if b & 0xc0 != 0 {
                return unsup("7z coder flags");
            }
            let mut idv = 0u64;
            let l = (b & 15) as usize;
            if l > 8 {
                return unsup("7z method id");
            }
            for &x in c.take(l)? {
                idv = idv << 8 | x as u64;
            }
            let (mut i, mut o) = (1, 1);
            if b & 0x10 != 0 {
                i = c.num()? as usize;
                o = c.num()? as usize;
                if i > 32 || o != 1 {
                    return unsup("7z coder streams");
                }
            }
            let props = if b & 0x20 != 0 {
                let n = c.num()? as usize;
                c.take(n)?.to_vec()
            } else {
                vec![]
            };
            f.coders.push(Coder { id: idv, nin: i, nout: o, props });
        }
        let nin: usize = f.coders.iter().map(|c| c.nin).sum();
        let nout: usize = f.coders.iter().map(|c| c.nout).sum();
        let nb = nout - 1;
        if nin < nb || nin > 32 {
            return data("7z header");
        }
        for _ in 0..nb {
            let b = (c.num()? as usize, c.num()? as usize);
            if b.0 >= nin || b.1 >= nout || f.binds.iter().any(|x| x.0 == b.0 || x.1 == b.1) {
                return data("7z header");
            }
            f.binds.push(b);
        }
        let np = nin - nb;
        if np == 1 {
            f.packed.push((0..nin).find(|i| !f.binds.iter().any(|b| b.0 == *i)).ok_or(Error::Data("7z header".into()))?);
        } else {
            for _ in 0..np {
                let i = c.num()? as usize;
                if i >= nin {
                    return data("7z header");
                }
                f.packed.push(i);
            }
        }
        Ok(f)
    }
}

/// Everything needed to decode folders.
pub struct Db {
    src: Source,
    base: u64,
    st: Streams,
    opts: OpenOpts,
    /// Keys are slow to derive and usually shared by all folders.
    keys: Mutex<Vec<(String, Vec<u8>, u32, [u8; 32])>>,
}
impl Db {
    fn key(&self, a: &SevenAes) -> Result<[u8; 32]> {
        let pw = self.opts.pw()?;
        let mut k = self.keys.lock().unwrap();
        if let Some(x) = k.iter().find(|x| x.0 == pw && x.1 == a.salt && x.2 == a.cycles) {
            return Ok(x.3);
        }
        let key = sevenz_key(&pw, &a.salt, a.cycles);
        k.push((pw, a.salt.clone(), a.cycles, key));
        Ok(key)
    }
    pub fn folder(&self, i: usize) -> Result<Rd> {
        let f = &self.st.folders[i];
        self.build(f, f.main_out().unwrap(), 0)
    }
    fn input(&self, f: &Folder, i: usize, depth: usize) -> Result<Rd> {
        if let Some(b) = f.binds.iter().find(|b| b.0 == i) {
            return self.build(f, b.1, depth + 1);
        }
        let p = f.packed.iter().position(|x| *x == i).ok_or(Error::Data("7z header".into()))? + f.first_pack;
        Ok(Box::new(Exact { r: self.src.reader(self.base + self.st.offs[p], self.st.pack[p]), left: self.st.pack[p] }))
    }
    /// The input as a randomly accessible source, if it is stored in the
    /// file as it is or just encrypted.
    fn direct(&self, f: &Folder, fi: usize) -> Result<Option<Source>> {
        let pack = |fi: usize| -> Option<Source> {
            let k = f.packed.iter().position(|x| *x == fi)? + f.first_pack;
            Some(section(&self.src, self.base.checked_add(*self.st.offs.get(k)?)?, *self.st.pack.get(k)?))
        };
        let Some(b) = f.binds.iter().find(|b| b.0 == fi) else { return Ok(pack(fi)) };
        let c = &f.coders[b.1];
        if c.id != id::AES || c.nin != 1 {
            return Ok(None);
        }
        let Some(src) = pack(f.first_in(b.1)) else { return Ok(None) };
        let a = SevenAes::parse(&c.props)?;
        let s: Source = std::sync::Arc::new(CbcSource { src, key: self.key(&a)?, iv: a.iv });
        Ok(Some(section(&s, 0, f.unpack[b.1])))
    }
    fn build(&self, f: &Folder, out: usize, depth: usize) -> Result<Rd> {
        if depth > 32 {
            return data("7z coder loop");
        }
        // One output per coder, so the output index is the coder index.
        let c = &f.coders[out];
        let size = f.unpack[out];
        let fi = f.first_in(out);
        if c.id == id::BCJ2 {
            if c.nin != 4 {
                return data("7z header");
            }
            let g = |k| self.input(f, fi + k, depth);
            return Ok(Box::new(Bcj2Decoder::new(g(0)?, g(1)?, g(2)?, g(3)?, size)));
        }
        if c.nin != 1 {
            return unsup(format!("{:X}", c.id));
        }
        let r = self.input(f, fi, depth)?;
        let p = &c.props;
        let bra = |r: Rd, k| -> Rd { Box::new(FilterRead::new(r, Filter::Bra(Bra::new(k, false, le32(p, 0))))) };
        let d: Rd = match c.id {
            id::COPY => r,
            id::LZMA => Box::new(LzmaDecoder::new(ByteIn::new(r), p, Some(size))?),
            id::LZMA2 => {
                let prop = *p.first().ok_or(Error::Unsupported("LZMA2 properties".into()))?;
                // Multi-block streams decode in parallel when the packed data
                // comes straight from the file.
                if let Some(s) = if self.opts.threads > 1 { self.direct(f, fi)? } else { None } {
                    if let Some(m) = crate::codec::lzma2_mt::Lzma2Mt::new(s, prop, size, self.opts.threads)? {
                        return Ok(Box::new(Exact { r: m, left: size }));
                    }
                }
                Box::new(Lzma2Decoder::new(ByteIn::new(r), prop, Some(size))?)
            }
            id::PPMD => Box::new(ppmd::Ppmd7Decoder::new(r, p, size)?),
            id::DEFLATE => Box::new(deflate::Inflate::new(ByteIn::new(r), false)),
            id::DEFLATE64 => Box::new(deflate::Inflate::new(ByteIn::new(r), true)),
            id::BZIP2 => Box::new(bzip2::Bzip2Decoder::new(ByteIn::new(r), self.opts.threads)),
            id::ZSTD => Box::new(zstd::ZstdDecoder::new(ByteIn::new(r))),
            id::BROTLI => Box::new(brotli::BrotliDecoder::new(ByteIn::new(r))?),
            id::LZ4 | id::LZ5 | id::LIZARD => {
                let k = [lz4::Kind::Lz4, lz4::Kind::Lz5, lz4::Kind::Lizard][(c.id - id::LZ4) as usize];
                Box::new(lz4::FrameDecoder::new(ByteIn::new(r), k))
            }
            id::XCHACHA | id::XCHACHA_POLY => {
                let x = XChaCha::parse(p, c.id == id::XCHACHA_POLY)?;
                let k = self.key(&x.key)?;
                x.reader(r, &k, size)
            }
            id::DELTA => Box::new(FilterRead::new(r, Filter::Delta(Delta::new(p.first().map_or(1, |x| *x as usize + 1), false)))),
            id::X86 | id::BCJ => bra(r, Branch::X86),
            id::PPC | 0x03030205 => bra(r, Branch::Ppc),
            id::IA64 | 0x03030401 => bra(r, Branch::Ia64),
            id::ARM | 0x03030501 => bra(r, Branch::Arm),
            id::ARMT | 0x03030701 => bra(r, Branch::ArmT),
            id::SPARC | 0x03030805 => bra(r, Branch::Sparc),
            id::ARM64 => bra(r, Branch::Arm64),
            id::RISCV => bra(r, Branch::RiscV),
            0x020302 => Box::new(FilterRead::new(r, Filter::Swap(2))),
            0x020304 => Box::new(FilterRead::new(r, Filter::Swap(4))),
            id::AES => {
                let a = SevenAes::parse(p)?;
                let k = self.key(&a)?;
                Box::new(CbcReader::new(r, &k, &a.iv))
            }
            _ => return unsup(f.method()),
        };
        Ok(Box::new(Exact { r: d, left: size }))
    }
}

pub struct SevenZ {
    pub items: Vec<Entry>,
    /// (folder, index inside it) for items with data
    pub map: Vec<Option<(usize, usize)>>,
    pub db: Db,
    props: Vec<(String, String)>,
    phys: u64,
}

impl SevenZ {
    pub fn open(src: Source, base: u64, opts: &OpenOpts) -> Result<Box<dyn Archive>> {
        let h = src.get(base, 32)?;
        if h[..6] != SIG {
            return Err(Error::NotArchive);
        }
        let mut c = [0; 4];
        c.copy_from_slice(&h[8..12]);
        if !same(crc32fast::hash(&h[12..32]), u32::from_le_bytes(c)) {
            return data("7z start header");
        }
        let (off, size, crc) = (le64(&h, 12), le64(&h, 20), le32(&h, 28));
        let end = base.checked_add(32).and_then(|x| x.checked_add(off)).and_then(|x| x.checked_add(size)).ok_or(Error::Data("7z start header".into()))?;
        let mut db = Db { src: src.clone(), base, st: Default::default(), opts: opts.clone(), keys: Default::default() };
        let mut items = Vec::new();
        let mut map = Vec::new();
        let mut enc_head = false;
        let mut head_size = size;
        if size > 0 {
            if end > src.len() {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            let mut b = src.get(base + 32 + off, size as usize)?;
            if !same(crc32fast::hash(&b), crc) {
                return data("7z header checksum");
            }
            loop {
                let mut c = Cur(&b, 0);
                match c.num()? {
                    1 => break,
                    0x17 => {
                        db.st = Streams::read(&mut c)?;
                        if db.st.folders.is_empty() {
                            b = vec![1, 0];
                            break;
                        }
                        let f = &db.st.folders[0];
                        enc_head |= f.encrypted();
                        if f.size() > 1 << 30 {
                            return data("7z header");
                        }
                        let (crc, enc) = (f.crc, f.encrypted());
                        head_size += db.st.pack.iter().sum::<u64>();
                        let mut v = Vec::new();
                        let r = db.folder(0)?.read_to_end(&mut v);
                        let ok = r.is_ok() && crc.map_or(true, |c| same(crc32fast::hash(&v), c));
                        if !ok {
                            if enc {
                                return Err(Error::WrongPassword);
                            }
                            r?;
                            return Err(Error::Crc);
                        }
                        b = v;
                    }
                    _ => return data("7z header"),
                }
            }
            db.st = Streams::default();
            let mut c = Cur(&b, 1);
            Self::header(&mut c, &mut db.st, &mut items, &mut map)?;
        }
        let solid = db.st.subs.iter().any(|s| s.len() > 1);
        let mut methods: Vec<String> = Vec::new();
        for f in &db.st.folders {
            for m in f.method().split(' ') {
                if !methods.iter().any(|x| x == m) {
                    methods.push(m.to_string());
                }
            }
        }
        let mut props = vec![
            ("Headers Size".into(), head_size.to_string()),
            ("Method".into(), methods.join(" ")),
            ("Solid".into(), if solid { "+" } else { "-" }.into()),
            ("Blocks".into(), db.st.folders.len().to_string()),
        ];
        if enc_head {
            props.push(("Encrypted Headers".into(), "+".into()));
        }
        Ok(Box::new(SevenZ { items, map, db, props, phys: end - base }))
    }

    fn header(c: &mut Cur, st: &mut Streams, items: &mut Vec<Entry>, map: &mut Vec<Option<(usize, usize)>>) -> Result<()> {
        let mut t = c.num()?;
        if t == 2 {
            loop {
                if c.num()? == 0 {
                    break;
                }
                let n = c.num()?;
                c.take(n as usize)?;
            }
            t = c.num()?;
        }
        if t == 3 {
            return unsup("7z additional streams");
        }
        if t == 4 {
            *st = Streams::read(c)?;
            t = c.num()?;
        }
        if t == 0 {
            return Ok(());
        }
        if t != 5 {
            return data("7z header");
        }
        let n = c.count()?;
        crate::util::check_mem(n as u64 * std::mem::size_of::<Entry>() as u64 * 2)?;
        items.resize(n, Entry::default());
        let mut empty = vec![false; n];
        let mut empty_file: Vec<bool> = vec![];
        let mut anti: Vec<bool> = vec![];
        loop {
            let t = c.num()?;
            if t == 0 {
                break;
            }
            let len = c.num()? as usize;
            let mut p = Cur(c.take(len)?, 0);
            let ne = empty.iter().filter(|x| **x).count();
            match t {
                0xe => empty = p.bits(n)?,
                0xf => empty_file = p.bits(ne)?,
                0x10 => anti = p.bits(ne)?,
                0x11 => {
                    if p.u8()? != 0 {
                        return unsup("external 7z header");
                    }
                    let mut rest = &p.0[p.1..];
                    for it in items.iter_mut() {
                        let k = rest.chunks_exact(2).position(|c| c == [0, 0]).ok_or(Error::Data("7z names".into()))?;
                        it.path = utf16le(&rest[..k * 2]);
                        // Keep a literal backslash apart from the separator.
                        if cfg!(windows) {
                            it.path = it.path.replace('\\', "_");
                        }
                        rest = &rest[k * 2 + 2..];
                    }
                }
                0x12 | 0x13 | 0x14 | 0x15 | 0x18 => {
                    let d = p.bits_all(n)?;
                    if p.u8()? != 0 {
                        return unsup("external 7z header");
                    }
                    for (it, d) in items.iter_mut().zip(d) {
                        if !d {
                            continue;
                        }
                        if t == 0x15 {
                            it.set_attr_word(le32(p.take(4)?, 0));
                            continue;
                        }
                        let v = le64(p.take(8)?, 0);
                        match t {
                            0x12 => it.ctime = Some(v),
                            0x13 => it.atime = Some(v),
                            0x14 => it.mtime = Some(v),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let (mut fi, mut si, mut ei) = (0, 0, 0);
        for (i, it) in items.iter_mut().enumerate() {
            if empty[i] {
                it.is_dir = !empty_file.get(ei).copied().unwrap_or(false);
                it.anti = anti.get(ei).copied().unwrap_or(false);
                ei += 1;
                it.size = Some(0);
                it.packed = Some(0);
                map.push(None);
                continue;
            }
            while fi < st.folders.len() && si >= st.subs[fi].len() {
                fi += 1;
                si = 0;
            }
            if fi >= st.folders.len() {
                return data("7z header");
            }
            let f = &st.folders[fi];
            it.is_dir = false;
            it.size = Some(st.subs[fi][si].0);
            it.crc = st.subs[fi][si].1;
            it.block = Some(fi);
            it.method = f.method();
            it.encrypted = f.encrypted();
            if si == 0 {
                it.packed = Some(st.pack[f.first_pack..f.first_pack + f.packed.len()].iter().sum());
            }
            map.push(Some((fi, si)));
            si += 1;
        }
        Ok(())
    }

    pub fn folder_items(&self, f: usize) -> usize {
        self.db.st.subs[f].len()
    }
    pub fn folder_desc(&self, f: usize) -> &Folder {
        &self.db.st.folders[f]
    }
    pub fn folder_subs(&self, f: usize) -> &[(u64, Option<u32>)] {
        &self.db.st.subs[f]
    }
    /// The packed streams of a folder, for copying without recompression.
    pub fn folder_packs(&self, f: usize) -> Vec<Source> {
        let d = &self.db.st.folders[f];
        (d.first_pack..d.first_pack + d.packed.len()).map(|p| section(&self.db.src, self.db.base + self.db.st.offs[p], self.db.st.pack[p])).collect()
    }
    fn wrong_pw(&self, f: usize, e: Error) -> Error {
        // With encryption, garbage nearly always means a bad password.
        if self.db.st.folders[f].encrypted() && !matches!(e, Error::PasswordNeeded | Error::Cancelled | Error::Unsupported(_)) {
            Error::WrongPassword
        } else {
            e
        }
    }
}

struct WrongPw<R> {
    r: R,
    on: bool,
}
impl<R: Read> Read for WrongPw<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.r.read(b).map_err(|e| {
            let e: Error = e.into();
            if self.on && matches!(e, Error::Crc | Error::Data(_)) {
                Error::WrongPassword.into()
            } else {
                e.into()
            }
        })
    }
}

impl Archive for SevenZ {
    arc_basics!("7z");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn phys_size(&self) -> Option<u64> {
        Some(self.phys)
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some((f, s)) = self.map[i] else { return Ok(Box::new(io::empty())) };
        let mut r = self.db.folder(f).map_err(|e| self.wrong_pw(f, e))?;
        let subs = &self.db.st.subs[f];
        let skip: u64 = subs[..s].iter().map(|x| x.0).sum();
        io::copy(&mut (&mut r).take(skip), &mut io::sink())?;
        Ok(Box::new(WrongPw { r: CrcCheck::new(Exact { r, left: subs[s].0 }, subs[s].1), on: self.db.st.folders[f].encrypted() }))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        // Items without data first come in listing order, then folder by folder.
        let mut w = 0;
        while w < want.len() {
            let i = want[w];
            let Some((f, _)) = self.map[i] else {
                sink.item(i, &self.items[i], Ok(&mut io::empty()))?;
                w += 1;
                continue;
            };
            let subs = &self.db.st.subs[f];
            let enc = self.db.st.folders[f].encrypted();
            let mut r = match self.db.folder(f) {
                Ok(r) => r,
                Err(e) => {
                    if matches!(e, Error::PasswordNeeded | Error::Cancelled) {
                        return Err(e);
                    }
                    let text = e.to_string();
                    let mut first = Some(self.wrong_pw(f, e));
                    while w < want.len() && self.map[want[w]].map_or(true, |m| m.0 == f) {
                        let i = want[w];
                        if self.map[i].is_none() {
                            sink.item(i, &self.items[i], Ok(&mut io::empty()))?;
                        } else {
                            let e = first.take().unwrap_or_else(|| if enc { Error::WrongPassword } else { Error::Msg(text.clone()) });
                            sink.item(i, &self.items[i], Err(e))?;
                        }
                        w += 1;
                    }
                    continue;
                }
            };
            let mut at = 0;
            while w < want.len() {
                let i = want[w];
                match self.map[i] {
                    None => sink.item(i, &self.items[i], Ok(&mut io::empty()))?,
                    Some((g, _)) if g != f => break,
                    Some((_, s)) => {
                        let skip: u64 = subs[at..s].iter().map(|x| x.0).sum();
                        // Errors here resurface when the item itself is read.
                        let _ = io::copy(&mut (&mut r).take(skip), &mut io::sink());
                        let mut c = WrongPw { r: CrcCheck::new(Exact { r: &mut r, left: subs[s].0 }, subs[s].1), on: enc };
                        sink.item(i, &self.items[i], Ok(&mut c))?;
                        let _ = io::copy(&mut c, &mut io::sink());
                        at = s + 1;
                    }
                }
                w += 1;
            }
        }
        Ok(())
    }
}
