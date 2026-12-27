//! 7z writing and updating.
use super::sevenz::{id, Coder, Folder, SevenZ, SIG};
use crate::arc::*;
use crate::codec::{brotli, bzip2::*, lz4, zstd, deflate::*, filters::*, lzma_enc::*, ppmd};
use crate::crypto::*;
use crate::error::*;
use crate::io::*;
use std::io::{self, Read, SeekFrom, Write};

/// `16m`, `64k`, `100b`, or a bare number meaning 2^n (for dictionaries).
pub fn parse_size(s: &str, bare_log: bool) -> Result<u64> {
    let s = s.to_ascii_lowercase();
    let k = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: u64 = s[..k].parse().map_err(|_| Error::Msg(format!("Incorrect size: {s}")))?;
    let sh = match &s[k..] {
        "" if bare_log && n < 64 => return Ok(1 << n),
        "" | "b" => 0,
        "k" => 10,
        "m" => 20,
        "g" => 30,
        "t" => 40,
        _ => return msg(format!("Incorrect size: {s}")),
    };
    n.checked_shl(sh).filter(|r| r >> sh == n).ok_or(Error::Msg(format!("Incorrect size: {s}")))
}
fn num(s: &str) -> Result<u32> {
    s.parse().map_err(|_| Error::Msg(format!("Incorrect number: {s}")))
}
/// LZMA settings from a level and `d=`, `fb=`, `mf=` ... parameters.
pub fn lzma_props(level: u32, params: &[(String, String)]) -> Result<LzmaProps> {
    let mut level = level;
    for (k, v) in params {
        if k == "x" {
            level = num(v)?;
        }
    }
    let mut p = LzmaProps::level(level.min(9));
    let mut mc = None;
    for (k, v) in params {
        match k.as_str() {
            "x" | "mt" | "c" => {}
            "d" => {
                let d = parse_size(v, true)?;
                if !(4096..=0xffff_ffff).contains(&d) || d > 3 << 30 {
                    return msg(format!("Incorrect dictionary size: {v}"));
                }
                p.dict = d as u32;
            }
            "fb" => p.fb = num(v)?.clamp(5, 273) as usize,
            "mc" => mc = Some(num(v)?.clamp(1, 1 << 30)),
            "lc" => p.lc = num(v)?.min(8),
            "lp" => p.lp = num(v)?.min(4),
            "pb" => p.pb = num(v)?.min(4),
            "a" => {
                p.optimal = num(v)? != 0;
                p.bt = p.optimal;
            }
            "mf" => match v.to_ascii_lowercase().as_str() {
                "bt2" | "bt3" | "bt4" | "bt5" => p.bt = true,
                "hc4" | "hc5" => p.bt = false,
                _ => return msg(format!("Unknown match finder: {v}")),
            },
            "eos" => p.end_marker = v != "off",
            _ => return msg(format!("Unknown LZMA parameter: {k}")),
        }
    }
    p.mc = mc.unwrap_or((16 + (p.fb as u32 >> 1)) >> if p.bt { 0 } else { 1 });
    Ok(p)
}
pub fn param<'a>(m: &'a Method, k: &str) -> Option<&'a str> {
    m.params.iter().find(|p| p.0 == k).map(|p| p.1.as_str())
}
/// Levels 1 to 22; `fast=N` gives the negative ones.
pub fn zstd_level(level: u32, m: &Method) -> Result<i32> {
    Ok(match param(m, "fast") {
        Some(v) => -(num(v)?.clamp(1, 1000) as i32),
        None => level.clamp(1, 22) as i32,
    })
}
fn ppmd_params(level: u32, m: &Method) -> Result<(u32, u32)> {
    let l = level.clamp(1, 9);
    let mut mem = if l >= 9 { 192 << 20 } else { 1u32 << (l + 19) };
    let mut order = [3, 4, 4, 5, 5, 6, 8, 16, 24, 32][l as usize];
    if let Some(v) = param(m, "mem") {
        mem = parse_size(v, true)?.clamp(1 << 11, 0xffff_ffff - 36) as u32;
    }
    if let Some(v) = param(m, "o") {
        order = num(v)?.clamp(2, 32);
    }
    Ok((order, mem))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filt {
    None,
    Branch(Branch, u64),
    Bcj2,
    Delta(u8),
}
fn filter_by_name(n: &str) -> Result<Filt> {
    let l = n.to_ascii_lowercase();
    let (n, p) = l.split_once(':').unwrap_or((&l, "1"));
    Ok(match n {
        "off" | "none" | "copy" => Filt::None,
        "bcj" | "x86" | "on" => Filt::Branch(Branch::X86, id::BCJ),
        "bcj2" => Filt::Bcj2,
        "delta" => Filt::Delta(num(p)?.clamp(1, 256).wrapping_sub(1) as u8),
        "ppc" => Filt::Branch(Branch::Ppc, 0x03030205),
        "ia64" => Filt::Branch(Branch::Ia64, 0x03030401),
        "arm" => Filt::Branch(Branch::Arm, 0x03030501),
        "armt" => Filt::Branch(Branch::ArmT, 0x03030701),
        "sparc" => Filt::Branch(Branch::Sparc, 0x03030805),
        "arm64" => Filt::Branch(Branch::Arm64, id::ARM64),
        "riscv" => Filt::Branch(Branch::RiscV, id::RISCV),
        _ => return msg(format!("Unknown filter: {n}")),
    })
}
/// Picks a filter from the first bytes of a file: executables of each CPU
/// family, and uncompressed audio.
pub fn detect(h: &[u8]) -> Filt {
    let x86 = Filt::Branch(Branch::X86, id::BCJ);
    let arm = Filt::Branch(Branch::Arm, 0x03030501);
    let armt = Filt::Branch(Branch::ArmT, 0x03030701);
    let arm64 = Filt::Branch(Branch::Arm64, id::ARM64);
    let riscv = Filt::Branch(Branch::RiscV, id::RISCV);
    if h.len() < 64 {
        return Filt::None;
    }
    if &h[..2] == b"MZ" {
        let pe = le32(h, 60) as usize;
        if h.get(pe..pe + 4) == Some(b"PE\0\0") {
            return match le16(h, pe + 4) {
                0x14c | 0x8664 => x86,
                0xaa64 => arm64,
                0x1c0 => arm,
                0x1c2 | 0x1c4 => armt,
                0x200 => Filt::Branch(Branch::Ia64, 0x03030401),
                _ => Filt::None,
            };
        }
        return Filt::None;
    }
    if &h[..4] == b"\x7fELF" {
        let m = if h[5] == 2 { be16(h, 18) } else { le16(h, 18) };
        return match m {
            3 | 6 | 62 => x86,
            2 | 18 | 43 => Filt::Branch(Branch::Sparc, 0x03030805),
            20 | 21 if h[5] == 2 => Filt::Branch(Branch::Ppc, 0x03030205),
            40 => arm,
            183 => arm64,
            243 => riscv,
            50 => Filt::Branch(Branch::Ia64, 0x03030401),
            _ => Filt::None,
        };
    }
    if matches!(le32(h, 0), 0xfeedface | 0xfeedfacf) {
        return match le32(h, 4) & 0xffffff {
            7 => x86,
            12 => if le32(h, 4) >> 24 == 1 { arm64 } else { arm },
            _ => Filt::None,
        };
    }
    if &h[..4] == b"RIFF" && &h[8..12] == b"WAVE" && &h[12..16] == b"fmt " && le16(h, 20) == 1 {
        let align = le16(h, 32);
        if (1..=32).contains(&align) {
            return Filt::Delta(align as u8 - 1);
        }
    }
    Filt::None
}

fn w_num(o: &mut Vec<u8>, v: u64) {
    let mut first = 0u8;
    let mut mask = 0x80u8;
    let mut n = 0;
    while n < 8 {
        if v < 1u64 << (7 * (n + 1)) {
            first |= (v >> (8 * n)) as u8;
            break;
        }
        first |= mask;
        mask >>= 1;
        n += 1;
    }
    o.push(first);
    o.extend_from_slice(&v.to_le_bytes()[..n]);
}
fn w_bits(o: &mut Vec<u8>, b: &[bool]) {
    for c in b.chunks(8) {
        o.push(c.iter().enumerate().fold(0, |a, (i, &x)| a | (x as u8) << (7 - i)));
    }
}
fn w_crcs(o: &mut Vec<u8>, c: &[Option<u32>]) {
    o.push(0xa);
    if c.iter().all(|x| x.is_some()) {
        o.push(1);
    } else {
        o.push(0);
        w_bits(o, &c.iter().map(|x| x.is_some()).collect::<Vec<_>>());
    }
    for x in c.iter().flatten() {
        o.extend_from_slice(&x.to_le_bytes());
    }
}
fn w_folder(o: &mut Vec<u8>, f: &Folder) {
    w_num(o, f.coders.len() as u64);
    for c in &f.coders {
        let b = c.id.to_be_bytes();
        let z = (c.id.leading_zeros() / 8).min(7) as usize;
        let mut fl = (8 - z) as u8;
        let complex = c.nin != 1 || c.nout != 1;
        fl |= if complex { 0x10 } else { 0 } | if c.props.is_empty() { 0 } else { 0x20 };
        o.push(fl);
        o.extend_from_slice(&b[z..]);
        if complex {
            w_num(o, c.nin as u64);
            w_num(o, c.nout as u64);
        }
        if !c.props.is_empty() {
            w_num(o, c.props.len() as u64);
            o.extend_from_slice(&c.props);
        }
    }
    for b in &f.binds {
        w_num(o, b.0 as u64);
        w_num(o, b.1 as u64);
    }
    if f.packed.len() > 1 {
        for p in &f.packed {
            w_num(o, *p as u64);
        }
    }
}

type Subs = Vec<(u64, Option<u32>)>;
#[derive(Default)]
struct Out {
    folders: Vec<(Folder, Subs)>,
    packs: Vec<u64>,
}
impl Out {
    fn streams(&self, o: &mut Vec<u8>, base: u64, subs: bool) {
        if !self.packs.is_empty() {
            o.push(6);
            w_num(o, base);
            w_num(o, self.packs.len() as u64);
            o.push(9);
            for p in &self.packs {
                w_num(o, *p);
            }
            o.push(0);
        }
        o.push(7);
        o.push(0xb);
        w_num(o, self.folders.len() as u64);
        o.push(0);
        for f in &self.folders {
            w_folder(o, &f.0);
        }
        o.push(0xc);
        for f in &self.folders {
            for u in &f.0.unpack {
                w_num(o, *u);
            }
        }
        if !subs {
            w_crcs(o, &self.folders.iter().map(|f| f.0.crc).collect::<Vec<_>>());
        }
        o.push(0);
        if subs {
            o.push(8);
            if self.folders.iter().any(|f| f.1.len() != 1) {
                o.push(0xd);
                for f in &self.folders {
                    w_num(o, f.1.len() as u64);
                }
            }
            if self.folders.iter().any(|f| f.1.len() > 1) {
                o.push(9);
                for f in &self.folders {
                    for s in &f.1[..f.1.len().saturating_sub(1)] {
                        w_num(o, s.0);
                    }
                }
            }
            w_crcs(o, &self.folders.iter().flat_map(|f| f.1.iter().map(|s| s.1)).collect::<Vec<_>>());
            o.push(0);
        }
        o.push(0);
    }
}

/// The compression chain used for new folders.
struct Chain {
    main: Main,
    filter: Option<Filt>,
    key: Option<[u8; 32]>,
    threads: usize,
    bcj2: bool,
}
enum Main {
    Copy,
    Lzma(LzmaProps),
    Lzma2(Lzma2Opts),
    Ppmd(u32, u32),
    Deflate(DeflateProps),
    Bzip2(u32),
    Zstd(i32),
    Brotli(u32),
    Lz(lz4::Kind, u32),
}
/// Puts the coders in the order 7-Zip writes them: encryption, compression,
/// filter. Any order is valid, but 7-Zip 23.01 fails now and then to read
/// encrypted folders with BCJ2 that begin with the filter.
fn outside_first(mut f: Folder) -> Folder {
    let n = f.coders.len();
    let ins: Vec<usize> = f.coders.iter().map(|c| c.nin).collect();
    let all: usize = ins.iter().sum();
    let turn = |i: usize| {
        let (mut c, mut at) = (0, 0);
        while i >= at + ins[c] {
            at += ins[c];
            c += 1;
        }
        // Inputs of one coder stay in their order.
        all - at - ins[c] + (i - at)
    };
    for b in &mut f.binds {
        *b = (turn(b.0), n - 1 - b.1);
    }
    f.binds.reverse();
    for p in &mut f.packed {
        *p = turn(*p);
    }
    f.coders.reverse();
    f.unpack.reverse();
    f
}
impl Chain {
    fn new(o: &WriteOpts) -> Result<Self> {
        let mut main = None;
        let mut filter = o.filter.as_deref().map(filter_by_name).transpose()?;
        for m in &o.methods {
            let level = param(m, "x").map(num).transpose()?.unwrap_or(o.level);
            let threads = param(m, "mt").and_then(|v| v.parse().ok()).unwrap_or(o.threads);
            let name = m.name.to_ascii_lowercase();
            let v = match name.as_str() {
                "copy" => Main::Copy,
                "lzma" => Main::Lzma(lzma_props(level, &m.params)?),
                "lzma2" => {
                    let p = lzma_props(level, &m.params)?;
                    if p.lc + p.lp > 4 {
                        return msg("LZMA2 needs lc + lp <= 4");
                    }
                    let mut l = Lzma2Opts::new(p, threads);
                    if let Some(c) = param(m, "c") {
                        l.block = parse_size(c, true)?.max(p.dict as u64).max(1 << 16);
                    }
                    Main::Lzma2(l)
                }
                "ppmd" => {
                    let (a, b) = ppmd_params(level, m)?;
                    Main::Ppmd(a, b)
                }
                "deflate" | "deflate64" => {
                    let mut p = DeflateProps::level(level, name == "deflate64");
                    if let Some(v) = param(m, "fb") {
                        p.fb = num(v)?.clamp(3, 258) as usize;
                    }
                    if let Some(v) = param(m, "pass") {
                        p.passes = num(v)?.clamp(1, 15);
                    }
                    Main::Deflate(p)
                }
                "bzip2" => Main::Bzip2(level.min(9)),
                "zstd" => Main::Zstd(zstd_level(level, m)?),
                "brotli" => Main::Brotli(level),
                "lz4" => Main::Lz(lz4::Kind::Lz4, level),
                "lz5" => Main::Lz(lz4::Kind::Lz5, level),
                "lizard" => Main::Lz(lz4::Kind::Lizard, level),
                _ => {
                    // Anything else in the chain must be a filter.
                    let d = m.params.first().map_or(m.name.clone(), |p| format!("{}:{}", m.name, if p.0.is_empty() { &p.1 } else { &p.0 }));
                    filter = Some(filter_by_name(&d).map_err(|_| Error::Unsupported(format!("{} (7z)", m.name)))?);
                    continue;
                }
            };
            main = Some(v);
        }
        let main = match main {
            Some(m) => m,
            None if o.level == 0 => Main::Copy,
            None => Main::Lzma2(Lzma2Opts::new(LzmaProps::level(o.level), o.threads)),
        };
        if matches!(main, Main::Copy) && filter.is_none() {
            filter = Some(Filt::None);
        }
        let key = o.password.as_ref().map(|p| sevenz_key(p, &[], 19));
        Ok(Chain { main, filter, key, threads: o.threads, bcj2: o.level >= 9 })
    }
    fn dict(&self) -> u64 {
        match &self.main {
            Main::Lzma(p) => p.dict as u64,
            Main::Lzma2(p) => p.props.dict as u64,
            Main::Ppmd(_, m) => *m as u64,
            Main::Zstd(_) | Main::Brotli(_) => 1 << 23,
            Main::Lz(..) => 1 << 22,
            _ => 1 << 20,
        }
    }
    /// Compress `src` into `w`, returning the folder and pack sizes.
    fn run(&self, src: &mut dyn Read, size: u64, filt: Filt, w: &mut dyn Write) -> Result<(Folder, Vec<u64>)> {
        let mut f = Folder::default();
        let mut packs = Vec::new();
        let filt = if filt == Filt::Bcj2 && matches!(self.main, Main::Copy | Main::Ppmd(..)) { Filt::Branch(Branch::X86, id::BCJ) } else { filt };
        if filt == Filt::Bcj2 {
            // main -> chosen method, call/jump -> small LZMA, rc stored.
            let mut b = Bcj2Reader::new(src, Some(size));
            let mut mo = CountW::new(&mut *w);
            let mut main = self.main_coder(&mut b, size, &mut mo)?;
            let main_pack = mo.n;
            // The main stream is shorter than the input it came from.
            main.0[0].1 = b.total;
            let mut main = Some(main);
            let (call, jump, rc) = (b.call, b.jump, b.rc);
            f.coders.push(Coder { id: id::BCJ2, nin: 4, nout: 1, props: vec![] });
            f.unpack.push(size);
            let mut next_in = 4;
            let small = LzmaProps { dict: 1 << 20, fb: 128, mc: 64, lc: 0, lp: 2, pb: 2, ..LzmaProps::level(9) };
            let mut order = Vec::new();
            // Coders are written in the order BCJ2, main, call, jump (+AES).
            for (k, d) in [&vec![], &call, &jump].into_iter().enumerate() {
                let (p, outp) = if k == 0 {
                    (main_pack, main.take().unwrap())
                } else {
                    let s = small.reduce(d.len() as u64);
                    let packed = lzma_encode_mem(s, d);
                    let mut o = CountW::new(&mut *w);
                    let e = self.crypt(&mut |x| Ok(x.write_all(&packed)?), &mut o)?;
                    let n = o.n;
                    (n, (vec![(Coder { id: id::LZMA, nin: 1, nout: 1, props: s.blob().to_vec() }, d.len() as u64)], e))
                };
                let mut bind_to = k; // BCJ2 input index
                for (c, u) in outp.0.into_iter().chain(outp.1) {
                    f.binds.push((bind_to, f.coders.len()));
                    f.coders.push(c);
                    f.unpack.push(u);
                    bind_to = next_in;
                    next_in += 1;
                }
                order.push(bind_to);
                packs.push(p);
            }
            let mut o = CountW::new(&mut *w);
            let e = self.crypt(&mut |x| Ok(x.write_all(&rc)?), &mut o)?;
            packs.push(o.n);
            let mut bind_to = 3;
            if let Some((c, u)) = e {
                f.binds.push((3, f.coders.len()));
                f.coders.push(c);
                f.unpack.push(u);
                bind_to = next_in;
            }
            order.push(bind_to);
            f.packed = order;
            return Ok((outside_first(f), packs));
        }
        let mut chain: Vec<(Coder, u64)> = Vec::new();
        let mut o = CountW::new(w);
        let (m, e) = match filt {
            Filt::Branch(b, i) => {
                chain.push((Coder { id: i, nin: 1, nout: 1, props: vec![] }, size));
                self.main_coder(&mut FilterRead::new(src, Filter::Bra(Bra::new(b, true, 0))), size, &mut o)?
            }
            Filt::Delta(d) => {
                chain.push((Coder { id: id::DELTA, nin: 1, nout: 1, props: vec![d] }, size));
                self.main_coder(&mut FilterRead::new(src, Filter::Delta(Delta::new(d as usize + 1, true))), size, &mut o)?
            }
            _ => self.main_coder(src, size, &mut o)?,
        };
        packs.push(o.n);
        chain.extend(m);
        chain.extend(e);
        for (i, (c, u)) in chain.into_iter().enumerate() {
            if i > 0 {
                f.binds.push((i - 1, i));
            }
            f.coders.push(c);
            f.unpack.push(u);
        }
        f.packed.push(f.coders.len() - 1);
        Ok((outside_first(f), packs))
    }
    /// Runs `f` with a writer that encrypts if there is a password. Returns
    /// the AES coder with its output (= compressed) size.
    fn crypt(&self, f: &mut dyn FnMut(&mut dyn Write) -> Result<()>, w: &mut dyn Write) -> Result<Option<(Coder, u64)>> {
        let Some(k) = &self.key else {
            f(w)?;
            return Ok(None);
        };
        let a = SevenAes::fresh()?;
        let mut c = CountW::new(CbcWriter::new(w, k, &a.iv));
        f(&mut c)?;
        let n = c.n;
        c.w.finish()?;
        Ok(Some((Coder { id: id::AES, nin: 1, nout: 1, props: a.blob() }, n)))
    }
    #[allow(clippy::type_complexity)]
    fn main_coder(&self, src: &mut dyn Read, size: u64, w: &mut dyn Write) -> Result<(Vec<(Coder, u64)>, Option<(Coder, u64)>)> {
        let mut c = None;
        let mut go = |w: &mut dyn Write| -> Result<()> {
            let (i, props) = match &self.main {
                Main::Copy => {
                    io::copy(src, w)?;
                    (id::COPY, vec![])
                }
                Main::Lzma(p) => {
                    let p = p.reduce(size);
                    lzma_encode(p, src, w)?;
                    (id::LZMA, p.blob().to_vec())
                }
                Main::Lzma2(l) => {
                    let mut l = *l;
                    l.props = l.props.reduce(size);
                    lzma2_encode(l, Some(size), src, w)?;
                    (id::LZMA2, vec![l.props.lzma2_prop()])
                }
                Main::Ppmd(o, m) => {
                    // Var.H needs at most a few times the input size.
                    let m = (*m as u64).min((size * 16).max(1 << 20)) as u32;
                    ppmd::ppmd7_encode(*o, m, src, w)?;
                    let mut p = vec![*o as u8];
                    p.extend_from_slice(&m.to_le_bytes());
                    (id::PPMD, p)
                }
                Main::Deflate(p) => {
                    deflate(*p, self.threads, src, w)?;
                    (if p.d64 { id::DEFLATE64 } else { id::DEFLATE }, vec![])
                }
                Main::Bzip2(l) => {
                    bzip2_encode(Bzip2Props::level(*l), self.threads, src, w)?;
                    (id::BZIP2, vec![])
                }
                // The properties only record the library version and level.
                Main::Zstd(l) => {
                    zstd::encode(*l, self.threads, None, src, w)?;
                    (id::ZSTD, vec![1, 5, *l as u8, 0, 0])
                }
                Main::Brotli(l) => {
                    brotli::encode(*l, self.threads, true, src, w)?;
                    (id::BROTLI, vec![1, 1, *l as u8])
                }
                Main::Lz(k, l) => {
                    lz4::encode(*k, *l, self.threads, src, w)?;
                    match k {
                        lz4::Kind::Lz4 => (id::LZ4, vec![1, 10, *l as u8, 0, 0]),
                        lz4::Kind::Lz5 => (id::LZ5, vec![1, 5, *l as u8, 0, 0]),
                        lz4::Kind::Lizard => (id::LIZARD, vec![1, 0, *l as u8]),
                    }
                }
            };
            c = Some((Coder { id: i, nin: 1, nout: 1, props }, size));
            Ok(())
        };
        let e = self.crypt(&mut go, w)?;
        Ok((vec![c.unwrap()], e))
    }
}

/// Feeds the files of one folder back to back, recording sizes and CRCs.
struct Join<'a> {
    items: std::vec::IntoIter<(usize, &'a NewItem)>,
    old: Option<&'a dyn Archive>,
    cur: Option<(usize, Rd, u64, crc32fast::Hasher)>,
    prog: &'a mut dyn Progress,
    done: Vec<(usize, u64, u32)>,
    fatal: Option<Error>,
}
impl Read for Join<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if b.is_empty() {
            return Ok(0);
        }
        loop {
            if self.cur.is_none() {
                let Some((i, it)) = self.items.next() else { return Ok(0) };
                self.prog.start(&it.e.path);
                match open_src(&it.src, self.old) {
                    Ok(r) => self.cur = Some((i, r, 0, crc32fast::Hasher::new())),
                    Err(e) => {
                        if matches!(it.src, ItemSrc::Old(_)) {
                            return Err(e.into());
                        }
                        self.prog.warn(&it.e.path, &e);
                    }
                }
                continue;
            }
            let c = self.cur.as_mut().unwrap();
            match c.1.read(b) {
                Ok(0) => {
                    let (i, _, n, h) = self.cur.take().unwrap();
                    self.done.push((i, n, h.finalize()));
                }
                Ok(n) => {
                    c.2 += n as u64;
                    c.3.update(&b[..n]);
                    if let Err(e) = self.prog.advance(n as u64) {
                        self.fatal = Some(Error::Cancelled);
                        return Err(e.into());
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

fn ext_rank(p: &str) -> (u32, String) {
    let n = p.rsplit('/').next().unwrap_or(p);
    let e = n.rsplit_once('.').map_or("", |x| x.1).to_ascii_lowercase();
    // Already compressed data last, executables together, text together.
    let r = match e.as_str() {
        "7z" | "zip" | "rar" | "gz" | "bz2" | "xz" | "zst" | "jpg" | "jpeg" | "png" | "gif" | "webp" | "mp3" | "mp4" | "mkv" | "avi" | "ogg" | "flac" | "m4a" | "m4b" | "webm" | "docx" | "xlsx" | "pptx" | "jar" | "apk" => 3,
        "exe" | "dll" | "sys" | "ocx" | "so" | "o" | "lib" | "a" | "obj" => 2,
        "" => 1,
        _ => 0,
    };
    (r, e)
}

pub fn create(items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, prog: &mut dyn Progress) -> Result<()> {
    let base = w.stream_position()?;
    w.write_all(&[0; 32])?;
    let ch = Chain::new(o)?;
    let old7 = old.and_then(|a| a.as_any().downcast_ref::<SevenZ>());
    let mut out = Out::default();
    // Data items in final order: (item index, size, crc)
    let mut placed: Vec<(usize, u64, u32)> = Vec::new();
    let mut taken = vec![false; items.len()];

    // Folders of the old archive that survive whole are copied as they are.
    if let Some(a) = old7 {
        let mut by_folder: std::collections::BTreeMap<usize, Vec<(usize, usize)>> = Default::default();
        for (i, it) in items.iter().enumerate() {
            if let ItemSrc::Old(k) = it.src {
                if let Some((f, s)) = a.map[k] {
                    by_folder.entry(f).or_default().push((s, i));
                }
            }
        }
        for (f, mut v) in by_folder {
            v.sort();
            if v.len() != a.folder_items(f) || v.iter().enumerate().any(|(k, x)| x.0 != k) {
                continue;
            }
            let subs = a.folder_subs(f);
            for p in a.folder_packs(f) {
                io::copy(&mut p.reader(0, p.len()), w)?;
                out.packs.push(p.len());
            }
            out.folders.push((a.folder_desc(f).clone(), subs.to_vec()));
            for (s, i) in v {
                taken[i] = true;
                prog.advance(subs[s].0)?;
                placed.push((i, subs[s].0, subs[s].1.unwrap_or(0)));
            }
        }
    }

    // Classify the rest by filter, reading the first bytes where needed.
    let mut rest: Vec<(usize, Filt, u64)> = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if taken[i] || matches!(it.src, ItemSrc::None) || it.e.is_dir {
            continue;
        }
        let size = it.e.size.unwrap_or(u64::MAX);
        if size == 0 {
            continue;
        }
        let f = match (ch.filter, &it.src) {
            (Some(f), _) => f,
            (None, ItemSrc::File(p)) if size >= 512 => {
                let mut h = [0u8; 1024];
                let n = std::fs::File::open(p).and_then(|mut f| read_full(&mut f, &mut h)).unwrap_or(0);
                detect(&h[..n])
            }
            (None, ItemSrc::Old(k)) => {
                let m = old.map_or("", |a| a.entries()[*k].method.as_str());
                if m.starts_with("BCJ") { Filt::Branch(Branch::X86, id::BCJ) } else { Filt::None }
            }
            _ => Filt::None,
        };
        let f = if f == Filt::Branch(Branch::X86, id::BCJ) && ch.bcj2 && ch.filter.is_none() { Filt::Bcj2 } else { f };
        rest.push((i, f, size));
    }
    let fkey = |f: &Filt| match f {
        Filt::None => (0, 0),
        Filt::Branch(b, _) => (1, *b as u32),
        Filt::Bcj2 => (2, 0),
        Filt::Delta(d) => (3, *d as u32),
    };
    let key = |x: &(usize, Filt, u64)| {
        let p = &items[x.0].e.path;
        let k = if o.sort_ext { ext_rank(p) } else { (0, String::new()) };
        (fkey(&x.1), k, p.to_lowercase())
    };
    rest.sort_by_cached_key(key);

    let limit = o.solid.unwrap_or_else(|| {
        if o.level == 0 || matches!(ch.main, Main::Copy) {
            0
        } else {
            (ch.dict() << 7).clamp(1 << 24, 1 << 32)
        }
    });
    let max_files = o.solid_files.unwrap_or(usize::MAX).max(1);
    let mut at = 0;
    while at < rest.len() {
        let f = rest[at].1;
        let ext = ext_rank(&items[rest[at].0].e.path).1;
        let mut total = rest[at].2.min(1 << 60);
        let mut e = at + 1;
        while e < rest.len()
            && rest[e].1 == f
            && e - at < max_files
            && rest[e].2 < 1 << 60
            && total + rest[e].2 <= limit
            && (!o.solid_ext || ext_rank(&items[rest[e].0].e.path).1 == ext)
        {
            total += rest[e].2;
            e += 1;
        }
        let mut j = Join {
            items: rest[at..e].iter().map(|x| (x.0, &items[x.0])).collect::<Vec<_>>().into_iter(),
            old,
            cur: None,
            prog,
            done: vec![],
            fatal: None,
        };
        let r = ch.run(&mut j, total, f, w);
        if let Some(e) = j.fatal.take() {
            return Err(e);
        }
        let (mut fo, packs) = r?;
        // Files can change size while being read; record what was really coded.
        let real: u64 = j.done.iter().map(|d| d.1).sum();
        if real != total {
            for u in &mut fo.unpack {
                if *u == total {
                    *u = real;
                }
            }
        }
        if real == 0 {
            // Nothing readable; the packed bytes stay as unreferenced slack.
            fo.coders.clear();
        }
        let done = j.done;
        if fo.coders.is_empty() {
            let n: u64 = packs.iter().sum();
            w.seek(SeekFrom::Current(-(n as i64)))?;
        } else {
            out.packs.extend(packs);
            let subs: Vec<_> = done.iter().filter(|d| d.1 > 0).map(|d| (d.1, Some(d.2))).collect();
            out.folders.push((fo, subs));
        }
        placed.extend(done.into_iter().filter(|d| d.1 > 0));
        at = e;
    }

    let data_end = w.stream_position()?;
    let mut head = Vec::new();
    if !items.is_empty() {
        header(&items, &out, &placed, o, &mut head);
        let encrypt = ch.key.is_some() && o.encrypt_headers;
        if o.compress_headers && head.len() > 64 || encrypt {
            let p = LzmaProps { lc: 3, fb: 273, ..LzmaProps::level(5) }.reduce(head.len() as u64);
            let c2 = Chain { main: if o.compress_headers { Main::Lzma(p) } else { Main::Copy }, filter: None, key: if encrypt { ch.key } else { None }, threads: 1, bcj2: false };
            let (mut f, packs) = c2.run(&mut &head[..], head.len() as u64, Filt::None, w)?;
            f.crc = Some(crc32fast::hash(&head));
            let eo = Out { folders: vec![(f, vec![])], packs };
            head = vec![0x17];
            eo.streams(&mut head, data_end - base - 32, false);
        }
    }
    let hpos = w.stream_position()?;
    w.write_all(&head)?;
    let end = w.stream_position()?;
    let mut sh = Vec::with_capacity(32);
    sh.extend_from_slice(&SIG);
    sh.extend_from_slice(&[0, 4]);
    let mut b = Vec::new();
    b.extend_from_slice(&(if head.is_empty() { 0 } else { hpos - base - 32 }).to_le_bytes());
    b.extend_from_slice(&(head.len() as u64).to_le_bytes());
    b.extend_from_slice(&crc32fast::hash(&head).to_le_bytes());
    sh.extend_from_slice(&crc32fast::hash(&b).to_le_bytes());
    sh.extend_from_slice(&b);
    w.seek(SeekFrom::Start(base))?;
    w.write_all(&sh)?;
    w.seek(SeekFrom::Start(end))?;
    w.flush()?;
    Ok(())
}

fn header(items: &[NewItem], out: &Out, placed: &[(usize, u64, u32)], o: &WriteOpts, h: &mut Vec<u8>) {
    h.push(1);
    if !out.folders.is_empty() {
        h.push(4);
        out.streams(h, 0, true);
    }
    // Empty items first, then those with data in stream order.
    let mut has = vec![false; items.len()];
    for p in placed {
        has[p.0] = true;
    }
    let mut order: Vec<usize> = (0..items.len()).filter(|&i| !has[i]).collect();
    order.extend(placed.iter().map(|p| p.0));
    let n = order.len();
    h.push(5);
    w_num(h, n as u64);
    let empty: Vec<bool> = order.iter().map(|&i| !has[i]).collect();
    if empty.iter().any(|&x| x) {
        let mut b = Vec::new();
        w_bits(&mut b, &empty);
        h.push(0xe);
        w_num(h, b.len() as u64);
        h.extend(b);
        let em: Vec<&Entry> = order.iter().filter(|&&i| !has[i]).map(|&i| &items[i].e).collect();
        for (t, v) in [(0xfu8, em.iter().map(|e| !e.is_dir).collect::<Vec<_>>()), (0x10, em.iter().map(|e| e.anti).collect())] {
            if v.iter().any(|&x| x) {
                let mut b = Vec::new();
                w_bits(&mut b, &v);
                h.push(t);
                w_num(h, b.len() as u64);
                h.extend(b);
            }
        }
    }
    let mut b = vec![0u8];
    for &i in &order {
        for c in items[i].e.path.encode_utf16() {
            b.extend_from_slice(&c.to_le_bytes());
        }
        b.extend_from_slice(&[0, 0]);
    }
    h.push(0x11);
    w_num(h, b.len() as u64);
    h.extend(b);
    let mut prop = |t: u8, v: Vec<Option<Vec<u8>>>| {
        if v.iter().all(|x| x.is_none()) {
            return;
        }
        let mut b = Vec::new();
        if v.iter().all(|x| x.is_some()) {
            b.push(1);
        } else {
            b.push(0);
            w_bits(&mut b, &v.iter().map(|x| x.is_some()).collect::<Vec<_>>());
        }
        b.push(0);
        for x in v.into_iter().flatten() {
            b.extend(x);
        }
        h.push(t);
        w_num(h, b.len() as u64);
        h.extend(b);
    };
    let time = |on: bool, g: &dyn Fn(&Entry) -> Option<u64>| -> Vec<Option<Vec<u8>>> { order.iter().map(|&i| if on { g(&items[i].e).map(|t| t.to_le_bytes().to_vec()) } else { None }).collect() };
    prop(0x12, time(o.keep_ctime, &|e| e.ctime));
    prop(0x13, time(o.keep_atime, &|e| e.atime));
    prop(0x14, time(o.keep_mtime, &|e| e.mtime));
    prop(
        0x15,
        order
            .iter()
            .map(|&i| {
                let e = &items[i].e;
                if o.keep_attr && (e.attrib.is_some() || e.mode.is_some() || e.is_dir) { Some(e.attr_word().to_le_bytes().to_vec()) } else { None }
            })
            .collect(),
    );
    h.push(0);
    h.push(0);
}
