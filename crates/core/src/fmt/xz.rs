//! The .xz container.
use crate::codec::{filters::*, lzma_dec::*, lzma_enc::*, par};
use crate::error::*;
use crate::hash::Crc64;
use crate::io::*;
use crate::util::same;
use sha2::Digest;
use std::io::{self, Read, Write};

const HEAD: [u8; 6] = [0xfd, b'7', b'z', b'X', b'Z', 0];
fn check_size(t: u8) -> usize {
    [0, 4, 4, 4, 8, 8, 8, 16, 16, 16, 32, 32, 32, 64, 64, 64][t as usize & 15]
}
enum Check {
    None,
    Crc32(crc32fast::Hasher),
    Crc64(Crc64),
    Sha(sha2::Sha256),
}
impl Check {
    fn new(t: u8) -> Self {
        match t {
            1 => Check::Crc32(Default::default()),
            4 => Check::Crc64(Default::default()),
            10 => Check::Sha(Default::default()),
            _ => Check::None,
        }
    }
    fn update(&mut self, b: &[u8]) {
        match self {
            Check::None => {}
            Check::Crc32(h) => h.update(b),
            Check::Crc64(h) => h.update(b),
            Check::Sha(h) => h.update(b),
        }
    }
    fn finish(self) -> Option<Vec<u8>> {
        Some(match self {
            Check::None => return None,
            Check::Crc32(h) => h.finalize().to_le_bytes().to_vec(),
            Check::Crc64(h) => h.finish().to_le_bytes().to_vec(),
            Check::Sha(h) => h.finalize().to_vec(),
        })
    }
}
fn varint(b: &[u8], p: &mut usize) -> Result<u64> {
    let mut v = 0u64;
    for i in 0..9 {
        let x = *b.get(*p).ok_or(Error::Data("xz".into()))?;
        *p += 1;
        v |= (x as u64 & 0x7f) << (7 * i);
        if x & 0x80 == 0 {
            return Ok(v);
        }
    }
    data("xz")
}
fn put_varint(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push(v as u8 | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

/// Parsed block header: filters as (id, props), first one innermost to code.
fn block_header(b: &[u8]) -> Result<(Option<u64>, Option<u64>, Vec<(u64, Vec<u8>)>)> {
    let n = b.len();
    if n < 8 || !same(crc32fast::hash(&b[..n - 4]), le32(b, n - 4)) || b[1] & 0x3c != 0 {
        return data("xz block header");
    }
    let b = &b[..n - 4];
    let mut p = 2;
    let c = if b[1] & 0x40 != 0 { Some(varint(b, &mut p)?) } else { None };
    let u = if b[1] & 0x80 != 0 { Some(varint(b, &mut p)?) } else { None };
    let mut f = Vec::new();
    for _ in 0..(b[1] & 3) + 1 {
        let id = varint(b, &mut p)?;
        let l = varint(b, &mut p)? as usize;
        let pr = b.get(p..p.saturating_add(l)).ok_or(Error::Data("xz block header".into()))?.to_vec();
        p += l;
        f.push((id, pr));
    }
    Ok((c, u, f))
}
pub fn filter_names(f: &[(u64, Vec<u8>)]) -> String {
    f.iter()
        .map(|(i, p)| match i {
            3 => format!("Delta:{}", p.first().map_or(0, |x| *x as u32 + 1)),
            4 => "BCJ".into(),
            5 => "PPC".into(),
            6 => "IA64".into(),
            7 => "ARM".into(),
            8 => "ARMT".into(),
            9 => "SPARC".into(),
            10 => "ARM64".into(),
            11 => "RISCV".into(),
            0x21 => {
                let d = p.first().and_then(|&x| lzma2_dict(x)).unwrap_or(0);
                if d.is_power_of_two() { format!("LZMA2:{}", d.trailing_zeros()) } else { format!("LZMA2:{}k", d >> 10) }
            }
            x => format!("{x:X}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// LZMA2 input kept reachable so the bytes after the block can be read.
type Shared = std::sync::Arc<std::sync::Mutex<Option<Box<Lzma2Decoder>>>>;
struct SharedRead(Shared);
impl Read for SharedRead {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.lock().unwrap().as_mut().map_or(Ok(0), |d| d.read(b))
    }
}

/// Sequential decoder for whole files, concatenated streams included.
pub struct XzReader {
    inp: Option<ByteIn>,
    lz: Shared,
    chain: Option<Rd>,
    check: Check,
    ctype: u8,
    start: u64,
    unp: u64,
    index: Vec<(u64, u64)>,
    want: Option<u64>,
    in_stream: bool,
    pub methods: String,
    any: bool,
}
impl XzReader {
    pub fn new(inp: ByteIn) -> Self {
        XzReader { inp: Some(inp), lz: Default::default(), chain: None, check: Check::None, ctype: 0, start: 0, unp: 0, index: vec![], want: None, in_stream: false, methods: String::new(), any: false }
    }
    fn next_block(&mut self) -> io::Result<bool> {
        let inp = self.inp.as_mut().unwrap();
        loop {
            if !self.in_stream {
                // Zero padding between streams comes in groups of four.
                let mut h = [0u8; 12];
                loop {
                    let p = inp.peek(12)?;
                    if p.is_empty() {
                        return if self.any { Ok(false) } else { Err(Error::NotArchive.into()) };
                    }
                    if self.any && p.len() >= 4 && p[..4] == [0; 4] {
                        inp.pos += 4;
                        continue;
                    }
                    if p.len() < 12 || p[..6] != HEAD {
                        return if self.any { Err(bad("data after the end of the xz stream")) } else { Err(Error::NotArchive.into()) };
                    }
                    h.copy_from_slice(p);
                    inp.pos += 12;
                    break;
                }
                if !same(crc32fast::hash(&h[6..8]), le32(&h, 8)) || h[6] != 0 || h[7] > 15 {
                    return Err(bad("xz header"));
                }
                self.ctype = h[7];
                self.in_stream = true;
                self.any = true;
                self.index.clear();
            }
            let at = inp.consumed();
            let s = inp.byte()?;
            if s == 0 {
                // Index
                let mut raw = vec![0u8];
                let mut vi = |inp: &mut ByteIn| -> io::Result<u64> {
                    let mut v = 0u64;
                    for i in 0..9 {
                        let b = inp.byte()?;
                        raw.push(b);
                        v |= (b as u64 & 0x7f) << (7 * i);
                        if b & 0x80 == 0 {
                            return Ok(v);
                        }
                    }
                    Err(bad("xz index"))
                };
                let n = vi(inp)?;
                if n != self.index.len() as u64 {
                    return Err(bad("xz index"));
                }
                for &(a, b) in &self.index {
                    if vi(inp)? != a || vi(inp)? != b {
                        return Err(bad("xz index"));
                    }
                }
                while raw.len() % 4 != 0 {
                    raw.push(inp.byte()?);
                }
                let mut t = [0u8; 16];
                inp.read_exact(&mut t)?;
                if !same(le32(&t, 0), crc32fast::hash(&raw))
                    || t[14..] != *b"YZ"
                    || !same(crc32fast::hash(&t[8..14]), le32(&t, 4))
                    || t[13] != self.ctype
                    || (le32(&t, 8) as u64 + 1) * 4 != raw.len() as u64 + 4
                {
                    return Err(bad("xz footer"));
                }
                self.in_stream = false;
                continue;
            }
            let mut h = vec![s];
            h.resize((s as usize + 1) * 4, 0);
            inp.read_exact(&mut h[1..])?;
            let (_, u, f) = block_header(&h)?;
            self.want = u;
            self.methods = filter_names(&f);
            self.start = at;
            self.unp = 0;
            self.check = Check::new(self.ctype);
            let (last, rest) = f.split_last().unwrap();
            if last.0 != 0x21 {
                return Err(Error::Unsupported(filter_names(&f)).into());
            }
            let d = Lzma2Decoder::new(self.inp.take().unwrap(), *last.1.first().unwrap_or(&255), u)?;
            *self.lz.lock().unwrap() = Some(Box::new(d));
            let mut r: Rd = Box::new(SharedRead(self.lz.clone()));
            for (id, p) in rest.iter().rev() {
                let k = match id {
                    3 => {
                        r = Box::new(FilterRead::new(r, Filter::Delta(Delta::new(p.first().map_or(1, |x| *x as usize + 1), false))));
                        continue;
                    }
                    4 => Branch::X86,
                    5 => Branch::Ppc,
                    6 => Branch::Ia64,
                    7 => Branch::Arm,
                    8 => Branch::ArmT,
                    9 => Branch::Sparc,
                    10 => Branch::Arm64,
                    11 => Branch::RiscV,
                    _ => return Err(Error::Unsupported(filter_names(&f)).into()),
                };
                r = Box::new(FilterRead::new(r, Filter::Bra(Bra::new(k, false, le32(p, 0)))));
            }
            self.chain = Some(r);
            return Ok(true);
        }
    }
    fn end_block(&mut self) -> io::Result<()> {
        self.chain = None;
        let mut inp = self.lz.lock().unwrap().take().unwrap().inp;
        let mut n = inp.consumed() - self.start;
        let cs = check_size(self.ctype);
        let unpadded = n + cs as u64;
        while n % 4 != 0 {
            if inp.byte()? != 0 {
                return Err(bad("xz padding"));
            }
            n += 1;
        }
        let mut c = vec![0; cs];
        inp.read_exact(&mut c)?;
        self.inp = Some(inp);
        self.index.push((unpadded, self.unp));
        if self.want.map_or(false, |w| w != self.unp) {
            return Err(bad("xz block size"));
        }
        if let Some(h) = std::mem::replace(&mut self.check, Check::None).finish() {
            if h != c {
                return Err(Error::Crc.into());
            }
        }
        Ok(())
    }
}
impl Read for XzReader {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(c) = &mut self.chain {
                let n = c.read(b)?;
                if n > 0 {
                    self.check.update(&b[..n]);
                    self.unp += n as u64;
                    return Ok(n);
                }
                self.end_block()?;
            }
            if self.inp.is_none() {
                return Ok(0);
            }
            if !self.next_block()? {
                return Ok(0);
            }
        }
    }
}

/// Block positions from the indexes at the end: (offset, packed, unpacked).
pub struct XzIndex {
    pub blocks: Vec<(u64, u64, u64)>,
    pub check: u8,
    pub method: String,
}
pub fn read_index(src: &Source) -> Result<XzIndex> {
    let mut end = src.len();
    let mut all = Vec::new();
    let mut check = 0;
    while end > 0 {
        let mut pad = [0u8; 4];
        while end >= 4 {
            src.exact(end - 4, &mut pad)?;
            if pad != [0; 4] {
                break;
            }
            end -= 4;
        }
        let f = src.get(end.checked_sub(12).ok_or(Error::Data("xz footer".into()))?, 12)?;
        if f[10..] != *b"YZ" || !same(crc32fast::hash(&f[4..10]), le32(&f, 0)) {
            return data("xz footer");
        }
        check = f[9];
        let isz = (le32(&f, 4) as u64 + 1) * 4;
        let istart = (end - 12).checked_sub(isz).ok_or(Error::Data("xz index".into()))?;
        let ix = src.get(istart, isz as usize)?;
        let n = ix.len();
        if !same(crc32fast::hash(&ix[..n - 4]), le32(&ix, n - 4)) || ix[0] != 0 {
            return data("xz index");
        }
        let mut p = 1;
        let cnt = varint(&ix, &mut p)?;
        let mut v = Vec::new();
        let mut total = 0u64;
        for _ in 0..cnt {
            let a = varint(&ix, &mut p)?;
            let b = varint(&ix, &mut p)?;
            v.push((total, a, b));
            total = total.checked_add(a.checked_next_multiple_of(4).ok_or(Error::Data("xz index".into()))?).ok_or(Error::Data("xz index".into()))?;
        }
        let bs = istart.checked_sub(total).ok_or(Error::Data("xz index".into()))?;
        for b in v.into_iter().rev() {
            all.push((bs + b.0, b.1, b.2));
        }
        end = bs.checked_sub(12).ok_or(Error::Data("xz index".into()))?;
        if src.get(end, 6)? != HEAD {
            return data("xz header");
        }
    }
    all.reverse();
    let mut method = String::new();
    if let Some(b) = all.first() {
        let n = src.get(b.0, 1)?[0];
        method = filter_names(&block_header(&src.get(b.0, (n as usize + 1) * 4)?)?.2);
    }
    Ok(XzIndex { blocks: all, check, method })
}

/// Decodes blocks on several threads, in order.
pub struct XzMt {
    src: Source,
    blocks: std::collections::VecDeque<(u64, u64, u64)>,
    check: u8,
    run: std::collections::VecDeque<std::sync::mpsc::Receiver<io::Result<Vec<u8>>>>,
    max: usize,
    cur: Vec<u8>,
    at: usize,
}
impl XzMt {
    pub fn new(src: &Source, ix: &XzIndex, threads: usize) -> Option<Self> {
        let big = ix.blocks.iter().map(|b| b.2.saturating_mul(2)).max()?.max(1);
        let max = threads.min(ix.blocks.len()).min((crate::util::physical_memory() / 3 / big) as usize);
        (max > 1).then(|| XzMt { src: src.clone(), blocks: ix.blocks.clone().into(), check: ix.check, run: Default::default(), max, cur: vec![], at: 0 })
    }
}
impl Read for XzMt {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.cur.len() {
            while self.run.len() < self.max {
                let Some(b) = self.blocks.pop_front() else { break };
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                let (src, check) = (self.src.clone(), self.check);
                std::thread::spawn(move || {
                    let f = || -> io::Result<Vec<u8>> {
                        // Dress the block up as a tiny stream; the reader then
                        // does all checks except the index.
                        let mut h = HEAD.to_vec();
                        h.extend_from_slice(&[0, check]);
                        h.extend_from_slice(&crc32fast::hash(&[0, check]).to_le_bytes());
                        let r = io::Cursor::new(h).chain(src.reader(b.0, b.1.next_multiple_of(4)));
                        let mut x = XzReader::new(ByteIn::new(Box::new(r)));
                        let mut v = Vec::new();
                        if x.next_block()? {
                            let mut buf = vec![0; 1 << 16];
                            loop {
                                let n = x.chain.as_mut().unwrap().read(&mut buf)?;
                                if n == 0 {
                                    break;
                                }
                                x.check.update(&buf[..n]);
                                x.unp += n as u64;
                                if x.unp > b.2 {
                                    return Err(bad("xz block size"));
                                }
                                v.extend_from_slice(&buf[..n]);
                            }
                            x.end_block()?;
                        }
                        if x.index != [(b.1, b.2)] {
                            return Err(bad("xz index"));
                        }
                        Ok(v)
                    };
                    let _ = tx.send(f());
                });
                self.run.push_back(rx);
            }
            let Some(rx) = self.run.pop_front() else { return Ok(0) };
            self.at = 0;
            self.cur = vec![];
            match rx.recv().unwrap_or_else(|_| Err(bad("xz"))) {
                Ok(v) => self.cur = v,
                Err(e) => {
                    self.blocks.clear();
                    self.run.clear();
                    return Err(e);
                }
            }
        }
        let n = out.len().min(self.cur.len() - self.at);
        out[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

pub fn write_xz(props: LzmaProps, threads: usize, check: &str, filter: Option<Branch>, src: &mut dyn Read, w: &mut dyn Write) -> Result<()> {
    let ct: u8 = match check.to_ascii_uppercase().as_str() {
        "NONE" | "OFF" => 0,
        "CRC32" => 1,
        "SHA256" => 10,
        _ => 4,
    };
    let mut h = HEAD.to_vec();
    h.extend_from_slice(&[0, ct]);
    h.extend_from_slice(&crc32fast::hash(&[0, ct]).to_le_bytes());
    w.write_all(&h)?;
    let mut o = Lzma2Opts::new(props, threads);
    if props.lc + props.lp > 4 {
        return msg("LZMA2 needs lc + lp <= 4");
    }
    o.block = o.block.min(1 << 28);
    let workers = o.workers(None);
    let mut p = props;
    p.walkers = o.walkers(workers);
    // Results carry [unpadded:8][unpacked:8] in front of the block bytes.
    struct Rec<'a> {
        w: &'a mut dyn Write,
        ix: Vec<(u64, u64)>,
    }
    impl Write for Rec<'_> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.ix.push((le64(b, 0), le64(b, 8)));
            self.w.write_all(&b[16..])?;
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut rec = Rec { w, ix: vec![] };
    par::ordered(
        workers,
        src,
        o.block as usize,
        move |mut b| {
            let mut c = Check::new(ct);
            c.update(&b);
            let n = b.len() as u64;
            let p = p.reduce(n);
            if let Some(f) = filter {
                Bra::new(f, true, 0).run(&mut b);
            }
            let mut fl = Vec::new();
            if let Some(f) = filter {
                fl.extend_from_slice(&[match f {
                    Branch::X86 => 4,
                    Branch::Ppc => 5,
                    Branch::Ia64 => 6,
                    Branch::Arm => 7,
                    Branch::ArmT => 8,
                    Branch::Sparc => 9,
                    Branch::Arm64 => 10,
                    Branch::RiscV => 11,
                }, 0]);
            }
            fl.extend_from_slice(&[0x21, 1, p.lzma2_prop()]);
            let mut d = lzma2_block(p, &b, &|_| false);
            d.push(0);
            let mut hb = vec![0u8, 0xc0 | filter.is_some() as u8];
            put_varint(&mut hb, d.len() as u64);
            put_varint(&mut hb, n);
            hb.extend(fl);
            while hb.len() % 4 != 0 {
                hb.push(0);
            }
            hb[0] = (hb.len() / 4) as u8;
            hb.extend_from_slice(&crc32fast::hash(&hb).to_le_bytes());
            let cv = c.finish().unwrap_or_default();
            let unp = (hb.len() + d.len() + cv.len()) as u64;
            let mut r = unp.to_le_bytes().to_vec();
            r.extend_from_slice(&n.to_le_bytes());
            r.extend(hb);
            r.extend(d);
            while r.len() % 4 != 0 {
                r.push(0);
            }
            r.extend(cv);
            Ok(r)
        },
        &mut rec,
    )?;
    let mut ix = vec![0u8];
    put_varint(&mut ix, rec.ix.len() as u64);
    for (a, b) in &rec.ix {
        put_varint(&mut ix, *a);
        put_varint(&mut ix, *b);
    }
    while ix.len() % 4 != 0 {
        ix.push(0);
    }
    ix.extend_from_slice(&crc32fast::hash(&ix).to_le_bytes());
    let mut f = ((ix.len() / 4 - 1) as u32).to_le_bytes().to_vec();
    f.extend_from_slice(&[0, ct]);
    rec.w.write_all(&ix)?;
    rec.w.write_all(&crc32fast::hash(&f).to_le_bytes())?;
    rec.w.write_all(&f)?;
    rec.w.write_all(b"YZ")?;
    Ok(())
}
