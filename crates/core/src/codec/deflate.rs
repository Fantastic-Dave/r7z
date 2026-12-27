//! Deflate and Deflate64.
use super::bits::*;
use crate::error::*;
use crate::io::*;
use crate::lz_read;
use std::io::{self, Read, Write};

const LBASE: [u16; 31] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258, 0, 0];
const LEXTRA: [u8; 31] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0, 0, 0];
const ORDER: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

#[inline]
fn dist_base(s: u32) -> (u32, u32) {
    if s < 4 {
        (s + 1, 0)
    } else {
        let e = (s >> 1) - 1;
        (((2 | s & 1) << e) + 1, e)
    }
}

pub struct Inflate {
    pub b: LsbIn,
    win: Win,
    lit: Huff,
    dst: Huff,
    d64: bool,
    /// 0 none, 1 stored, 2 Huffman
    block: u8,
    stored: usize,
    last: bool,
    done: bool,
    err: Option<io::Error>,
}
impl Inflate {
    pub fn new(inp: ByteIn, d64: bool) -> Self {
        Inflate { b: LsbIn::new(inp), win: Win::new(1 << 17), lit: Huff::empty(), dst: Huff::empty(), d64, block: 0, stored: 0, last: false, done: false, err: None }
    }
    /// The input, positioned after the final block. Valid once `read` gave 0.
    pub fn into_input(self) -> ByteIn {
        self.b.inp
    }
    /// Begin a new stream but keep the window, for CAB's MSZIP blocks.
    pub fn restart(&mut self, inp: ByteIn) {
        self.b = LsbIn::new(inp);
        self.block = 0;
        self.last = false;
        self.done = false;
    }
    fn header(&mut self) -> io::Result<()> {
        if self.last {
            self.done = true;
            return self.b.align();
        }
        self.last = self.b.get(1)? == 1;
        match self.b.get(2)? {
            0 => {
                self.b.align()?;
                let i = &mut self.b.inp;
                let n = i.byte()? as u32 | (i.byte()? as u32) << 8;
                let c = i.byte()? as u32 | (i.byte()? as u32) << 8;
                if n != !c & 0xffff {
                    return Err(bad("Deflate"));
                }
                self.stored = n as usize;
                self.block = 1;
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                self.lit = Huff::new(&l, 15, 10, true, false)?;
                self.dst = Huff::new(&[5; 32], 15, 8, true, false)?;
                self.block = 2;
            }
            2 => {
                let nl = self.b.get(5)? as usize + 257;
                let nd = self.b.get(5)? as usize + 1;
                let nc = self.b.get(4)? as usize + 4;
                if !self.d64 && nd > 30 {
                    return Err(bad("Deflate"));
                }
                let mut cl = [0u8; 19];
                for &o in &ORDER[..nc] {
                    cl[o as usize] = self.b.get(3)? as u8;
                }
                let h = Huff::new(&cl, 7, 7, true, false)?;
                let mut l = [0u8; 320];
                let mut i = 0;
                while i < nl + nd {
                    self.b.fill()?;
                    let s = h.lsb(&mut self.b)?;
                    let (v, n) = match s {
                        0..=15 => (s as u8, 1),
                        16 if i == 0 => return Err(bad("Deflate")),
                        16 => (l[i - 1], self.b.get(2)? as usize + 3),
                        17 => (0, self.b.get(3)? as usize + 3),
                        _ => (0, self.b.get(7)? as usize + 11),
                    };
                    if i + n > nl + nd {
                        return Err(bad("Deflate"));
                    }
                    l[i..i + n].fill(v);
                    i += n;
                }
                self.lit = Huff::new(&l[..nl], 15, 10, true, false)?;
                self.dst = Huff::new(&l[nl..nl + nd], 15, 9, true, false)?;
                self.block = 2;
            }
            _ => return Err(bad("Deflate")),
        }
        if self.b.overrun() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
    fn fill(&mut self) -> io::Result<()> {
        while self.win.room() > 0 && !self.done {
            match self.block {
                0 => self.header()?,
                1 => {
                    let k = self.stored.min(self.win.room());
                    if k == 0 {
                        self.block = 0;
                        continue;
                    }
                    let p = self.win.pos;
                    let n = self.b.inp.read(&mut self.win.buf[p..p + k])?;
                    if n == 0 {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                    self.win.pos += n;
                    self.stored -= n;
                }
                _ => {
                    while self.win.pos < self.win.limit {
                        self.b.fill()?;
                        let s = self.lit.lsb(&mut self.b)?;
                        if s < 256 {
                            self.win.put(s as u8);
                            continue;
                        }
                        if s == 256 {
                            self.block = 0;
                            break;
                        }
                        let s = s as usize - 257;
                        if s > 28 {
                            return Err(bad("Deflate"));
                        }
                        let (mut len, mut e) = (LBASE[s] as usize, LEXTRA[s] as u32);
                        if self.d64 && s == 28 {
                            len = 3;
                            e = 16;
                        }
                        len += (self.b.bits & ((1 << e) - 1)) as usize;
                        self.b.drop(e);
                        self.b.fill()?;
                        let d = self.dst.lsb(&mut self.b)?;
                        if d >= if self.d64 { 32 } else { 30 } {
                            return Err(bad("Deflate"));
                        }
                        let (db, de) = dist_base(d);
                        let dist = db as usize + (self.b.bits & ((1 << de) - 1)) as usize;
                        self.b.drop(de);
                        if !self.win.has(dist) {
                            return Err(bad("Deflate"));
                        }
                        self.win.copy(dist, len);
                    }
                    if self.b.overrun() {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
            }
        }
        Ok(())
    }
}
lz_read!(Inflate);

// -------------------------------------------------------------- encoder

#[derive(Clone, Copy, Debug)]
pub struct DeflateProps {
    pub fb: usize,
    pub passes: u32,
    pub mc: u32,
    pub lazy: bool,
    pub d64: bool,
}
impl DeflateProps {
    pub fn level(l: u32, d64: bool) -> Self {
        let (fb, passes, mc, lazy) = match l {
            0..=2 => (32, 1, 8, false),
            3..=4 => (32, 1, 24, true),
            5..=6 => (32, 1, 40, true),
            7..=8 => (64, 3, 128, true),
            _ => (128, 10, 512, true),
        };
        DeflateProps { fb, passes, mc, lazy, d64 }
    }
}

fn len_sym(len: usize, d64: bool) -> usize {
    if d64 && len >= 258 {
        return 28;
    }
    if len == 258 {
        return 28;
    }
    LBASE[..28].partition_point(|&b| b as usize <= len) - 1
}
fn len_extra(s: usize, d64: bool) -> (usize, u32) {
    if d64 && s == 28 {
        (3, 16)
    } else {
        (LBASE[s] as usize, LEXTRA[s] as u32)
    }
}
fn dist_sym(d: u32) -> usize {
    let d = d - 1;
    if d < 4 {
        return d as usize;
    }
    let n = 31 - d.leading_zeros();
    (n * 2 + (d >> (n - 1) & 1)) as usize
}

/// Longest-match hash chains with every length's nearest distance recorded.
struct Chains {
    head: Vec<u32>,
    prev: Vec<u32>,
    wmask: usize,
}
impl Chains {
    fn new(wsize: usize) -> Self {
        Chains { head: vec![0; 1 << 15], prev: vec![0; wsize], wmask: wsize - 1 }
    }
    fn h(b: &[u8], i: usize) -> usize {
        ((b[i] as u32 | (b[i + 1] as u32) << 8 | (b[i + 2] as u32) << 16).wrapping_mul(0x9E3779B1) >> 17) as usize
    }
    /// Positions are stored plus one so zero means empty.
    #[inline]
    fn insert(&mut self, b: &[u8], i: usize) -> usize {
        if i + 3 > b.len() {
            return 0;
        }
        let h = Self::h(b, i);
        let c = self.head[h];
        self.prev[i & self.wmask] = c;
        self.head[h] = i as u32 + 1;
        c as usize
    }
    #[inline]
    fn find(&self, b: &[u8], i: usize, mut c: usize, max: usize, mut mc: u32, out: &mut Vec<(u32, u32)>) {
        out.clear();
        let mut best = 2;
        if max < 3 {
            return;
        }
        while c > 0 && mc > 0 {
            let p = c - 1;
            let d = i - p;
            if d > self.wmask {
                break;
            }
            if b[p + best] == b[i + best] && b[p] == b[i] {
                let mut l = 0;
                while l + 8 <= max {
                    let x = u64::from_le_bytes(b[p + l..p + l + 8].try_into().unwrap()) ^ u64::from_le_bytes(b[i + l..i + l + 8].try_into().unwrap());
                    if x != 0 {
                        l += (x.trailing_zeros() >> 3) as usize;
                        break;
                    }
                    l += 8;
                }
                if l + 8 > max {
                    while l < max && b[p + l] == b[i + l] {
                        l += 1;
                    }
                }
                if l > best {
                    best = l;
                    out.push((l as u32, d as u32));
                    if l >= max {
                        break;
                    }
                }
            }
            c = self.prev[p & self.wmask] as usize;
            mc -= 1;
        }
    }
}

struct Costs {
    lit: [u32; 256],
    len: Vec<u32>,
    dst: [u32; 32],
}
const FP: u32 = 16; // price fraction
impl Costs {
    fn fixed() -> Self {
        let mut c = Costs { lit: [8 * FP; 256], len: vec![0; 259], dst: [0; 32] };
        for l in 3..259 {
            c.len[l] = 7 * FP + LEXTRA[len_sym(l, false)] as u32 * FP;
        }
        for d in 0..32 {
            c.dst[d] = 5 * FP + dist_base(d as u32).1 * FP;
        }
        c
    }
    fn from(ll: &[u8], dl: &[u8]) -> Self {
        let mut c = Self::fixed();
        let g = |l: u8, miss: u32| if l == 0 { miss * FP } else { l as u32 * FP };
        for i in 0..256 {
            c.lit[i] = g(ll[i], 13);
        }
        for l in 3..259 {
            let s = len_sym(l, false);
            c.len[l] = g(ll[257 + s], 12) + LEXTRA[s] as u32 * FP;
        }
        for d in 0..32 {
            c.dst[d] = g(dl[d], 8) + dist_base(d as u32).1 * FP;
        }
        c
    }
}

/// (length, distance); length 1 is a literal whose byte is in `distance`.
type Sym = (u32, u32);

struct Block {
    ll: Vec<u8>,
    dl: Vec<u8>,
    bits: u64,
}
fn plan(syms: &[Sym], d64: bool) -> Block {
    let mut lf = [0u32; 288];
    let mut df = [0u32; 32];
    let mut extra = 0u64;
    for &(l, d) in syms {
        if l == 1 {
            lf[d as usize] += 1;
        } else {
            let s = len_sym(l as usize, d64);
            lf[257 + s] += 1;
            let ds = dist_sym(d);
            df[ds] += 1;
            extra += len_extra(s, d64).1 as u64 + dist_base(ds as u32).1 as u64;
        }
    }
    lf[256] = 1;
    let mut ll = vec![0u8; 288];
    let mut dl = vec![0u8; 32];
    code_lengths(&lf, 15, &mut ll);
    code_lengths(&df, 15, &mut dl);
    // Old decoders want two codes in every tree.
    if dl.iter().filter(|&&x| x > 0).count() < 2 {
        let used = dl.iter().position(|&x| x > 0).unwrap_or(0);
        dl[used] = 1;
        dl[if used == 0 { 1 } else { 0 }] = 1;
    }
    let bits = extra + lf.iter().zip(&ll).map(|(f, l)| *f as u64 * *l as u64).sum::<u64>() + df.iter().zip(&dl).map(|(f, l)| *f as u64 * *l as u64).sum::<u64>();
    Block { ll, dl, bits }
}
/// Run-length coded tree description: (symbol, extra bits value, count).
fn tree_syms(l: &[u8]) -> Vec<(u8, u8)> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < l.len() {
        let x = l[i];
        let mut n = 1;
        while i + n < l.len() && l[i + n] == x {
            n += 1;
        }
        i += n;
        if x == 0 {
            while n >= 11 {
                let k = n.min(138);
                v.push((18, (k - 11) as u8));
                n -= k;
            }
            if n >= 3 {
                v.push((17, (n - 3) as u8));
                n = 0;
            }
        } else {
            v.push((x, 0));
            n -= 1;
            while n >= 3 {
                let k = n.min(6);
                v.push((16, (k - 3) as u8));
                n -= k;
            }
        }
        for _ in 0..n {
            v.push((x, 0));
        }
    }
    v
}

fn write_block(o: &mut LsbOut, syms: &[Sym], raw: &[u8], last: bool, d64: bool) {
    let b = plan(syms, d64);
    let nl = 257.max(b.ll.iter().rposition(|&x| x > 0).unwrap() + 1);
    let nd = b.dl.iter().rposition(|&x| x > 0).unwrap() + 1;
    let mut all = b.ll[..nl].to_vec();
    all.extend_from_slice(&b.dl[..nd]);
    let ts = tree_syms(&all);
    let mut cf = [0u32; 19];
    for t in &ts {
        cf[t.0 as usize] += 1;
    }
    let mut cl = [0u8; 19];
    code_lengths(&cf, 7, &mut cl);
    if cl.iter().filter(|&&x| x > 0).count() < 2 {
        let u = cl.iter().position(|&x| x > 0).unwrap();
        cl[if u == 0 { 1 } else { 0 }] = 1;
    }
    let nc = 4.max(ORDER.iter().rposition(|&i| cl[i as usize] > 0).unwrap() + 1);
    let xb = |s: u8| match s {
        16 => 2,
        17 => 3,
        18 => 7,
        _ => 0,
    };
    let dynb = b.bits + 14 + 3 * nc as u64 + ts.iter().map(|t| (cl[t.0 as usize] + xb(t.0)) as u64).sum::<u64>();
    let mut fixed = 0u64;
    let fl = |s: usize| match s {
        0..=143 => 8u8,
        144..=255 => 9,
        256..=279 => 7,
        _ => 8,
    };
    for &(l, d) in syms {
        if l == 1 {
            fixed += fl(d as usize) as u64;
        } else {
            let s = len_sym(l as usize, d64);
            fixed += (fl(257 + s) as u32 + len_extra(s, d64).1 + 5 + dist_base(dist_sym(d) as u32).1) as u64;
        }
    }
    fixed += 7;
    let stored = (raw.len() as u64 + 5 * (raw.len() as u64).div_ceil(65535).max(1)) * 8;
    if stored <= dynb.min(fixed) {
        let mut rest = raw;
        loop {
            let k = rest.len().min(65535);
            let fin = last && k == rest.len();
            o.put(fin as u32, 3);
            o.align();
            o.out.extend_from_slice(&(k as u16).to_le_bytes());
            o.out.extend_from_slice(&(!(k as u16)).to_le_bytes());
            o.out.extend_from_slice(&rest[..k]);
            rest = &rest[k..];
            if rest.is_empty() {
                return;
            }
        }
    }
    let (ll, dl): (Vec<u8>, Vec<u8>);
    if fixed <= dynb {
        o.put(last as u32 | 1 << 1, 3);
        ll = (0..288).map(fl).collect();
        dl = vec![5; 32];
    } else {
        o.put(last as u32 | 2 << 1, 3);
        o.put(nl as u32 - 257, 5);
        o.put(nd as u32 - 1, 5);
        o.put(nc as u32 - 4, 4);
        for &i in &ORDER[..nc] {
            o.put(cl[i as usize] as u32, 3);
        }
        let cc = codes(&cl, true);
        for t in &ts {
            o.put(cc[t.0 as usize], cl[t.0 as usize] as u32);
            o.put(t.1 as u32, xb(t.0) as u32);
        }
        ll = b.ll;
        dl = b.dl;
    }
    let lc = codes(&ll, true);
    let dc = codes(&dl, true);
    for &(l, d) in syms {
        if l == 1 {
            o.put(lc[d as usize], ll[d as usize] as u32);
        } else {
            let s = len_sym(l as usize, d64);
            o.put(lc[257 + s], ll[257 + s] as u32);
            let (lb, le) = len_extra(s, d64);
            o.put((l as usize - lb) as u32, le);
            let ds = dist_sym(d);
            o.put(dc[ds], dl[ds] as u32);
            let (db, de) = dist_base(ds as u32);
            o.put(d - db, de);
        }
    }
    o.put(lc[256], ll[256] as u32);
}

/// Shortest path through a block given symbol costs.
fn best_path(b: &[u8], st: usize, en: usize, ms: &[(u32, u32)], idx: &[u32], c: &Costs, out: &mut Vec<Sym>) {
    let n = en - st;
    let mut cost = vec![u32::MAX; n + 1];
    let mut from: Vec<Sym> = vec![(0, 0); n + 1];
    cost[0] = 0;
    for i in 0..n {
        let base = cost[i];
        let x = base + c.lit[b[st + i] as usize];
        if x < cost[i + 1] {
            cost[i + 1] = x;
            from[i + 1] = (1, b[st + i] as u32);
        }
        let mut l = 3;
        for &(ml, d) in &ms[idx[i] as usize..idx[i + 1] as usize] {
            let dc = base + c.dst[dist_sym(d)];
            let ml = (ml as usize).min(n - i);
            // Very long matches skip the short lengths.
            if ml >= 258 {
                l = l.max(258);
            }
            while l <= ml {
                let x = dc + c.len[l.min(258)];
                if x < cost[i + l] {
                    cost[i + l] = x;
                    from[i + l] = (l as u32, d);
                }
                l += 1;
            }
        }
    }
    out.clear();
    let mut i = n;
    while i > 0 {
        out.push(from[i]);
        i -= from[i].0 as usize;
    }
    out.reverse();
}

/// One chunk with `hist` bytes of preceding data; ends byte aligned.
pub(crate) fn encode_chunk(b: &[u8], hist: usize, p: DeflateProps, last: bool) -> Vec<u8> {
    let wsize = if p.d64 { 1 << 16 } else { 1 << 15 };
    let maxl = 258;
    let mut ch = Chains::new(wsize);
    for i in 0..hist {
        ch.insert(b, i);
    }
    let mut o = LsbOut::default();
    let mut tmp = Vec::new();
    if !p.lazy {
        let mut syms: Vec<Sym> = Vec::new();
        let (mut i, mut st) = (hist, hist);
        while i < b.len() {
            let c = ch.insert(b, i);
            ch.find(b, i, c, maxl.min(b.len() - i), p.mc, &mut tmp);
            if let Some(&(l, d)) = tmp.last() {
                syms.push((l, d));
                for k in 1..l as usize {
                    if l < 32 {
                        ch.insert(b, i + k);
                    }
                }
                i += l as usize;
            } else {
                syms.push((1, b[i] as u32));
                i += 1;
            }
            if syms.len() >= 1 << 15 {
                write_block(&mut o, &syms, &b[st..i], last && i == b.len(), p.d64);
                syms.clear();
                st = i;
            }
        }
        if !syms.is_empty() || b.len() == hist {
            write_block(&mut o, &syms, &b[st..], last, p.d64);
        }
    } else {
        let mut st = hist;
        let mut syms = Vec::new();
        let mut carry: Option<(Vec<u8>, Vec<u8>)> = None;
        loop {
            // Collect matches for one span, then settle on symbols.
            let en = (st + (1 << 16)).min(b.len());
            let mut ms: Vec<(u32, u32)> = Vec::new();
            let mut idx: Vec<u32> = Vec::with_capacity(en - st + 1);
            let mut skip = 0usize;
            for i in st..en {
                idx.push(ms.len() as u32);
                let c = ch.insert(b, i);
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                ch.find(b, i, c, maxl.min(b.len() - i), p.mc, &mut tmp);
                ms.extend_from_slice(&tmp);
                if let Some(&(l, _)) = tmp.last() {
                    if l as usize >= p.fb {
                        skip = l as usize - 1;
                    }
                }
            }
            idx.push(ms.len() as u32);
            let mut cost = match &carry {
                Some((l, d)) => Costs::from(l, d),
                None => Costs::fixed(),
            };
            let mut best: Option<(u64, Vec<Sym>)> = None;
            for _ in 0..p.passes + 1 {
                best_path(b, st, en, &ms, &idx, &cost, &mut syms);
                let pl = plan(&syms, p.d64);
                cost = Costs::from(&pl.ll, &pl.dl);
                let better = best.as_ref().map_or(true, |x| pl.bits < x.0);
                carry = Some((pl.ll, pl.dl));
                if better {
                    best = Some((pl.bits, syms.clone()));
                } else {
                    break;
                }
            }
            let syms = best.unwrap().1;
            split_blocks(&mut o, &syms, &b[st..en], last && en == b.len(), p.d64, if p.passes > 1 { 4 } else { 2 });
            st = en;
            if st >= b.len() {
                break;
            }
        }
    }
    if !last {
        // An empty stored block brings us to a byte boundary.
        o.put(0, 3);
        o.align();
        o.out.extend_from_slice(&[0, 0, 0xff, 0xff]);
    }
    o.align();
    o.out
}
/// Halve a block as long as two sets of trees are cheaper than one.
fn split_blocks(o: &mut LsbOut, syms: &[Sym], raw: &[u8], last: bool, d64: bool, depth: u32) {
    if depth > 0 && syms.len() > 2000 {
        let m = syms.len() / 2;
        let est = |s: &[Sym]| plan(s, d64).bits + 60 * 8;
        if est(&syms[..m]) + est(&syms[m..]) < est(syms) {
            let k: usize = syms[..m].iter().map(|s| s.0 as usize).sum();
            split_blocks(o, &syms[..m], &raw[..k], false, d64, depth - 1);
            split_blocks(o, &syms[m..], &raw[k..], last, d64, depth - 1);
            return;
        }
    }
    write_block(o, syms, raw, last, d64);
}

pub fn deflate(p: DeflateProps, threads: usize, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    // Chunks carry 32/64 KB of history in front so the ratio stays intact.
    let wsize: usize = if p.d64 { 1 << 16 } else { 1 << 15 };
    const CHUNK: usize = 1 << 20;
    struct Feed<'a> {
        r: &'a mut dyn Read,
        hist: Vec<u8>,
        cur: Vec<u8>,
        at: usize,
        next: Vec<u8>,
        first: bool,
        ended: bool,
        w: usize,
    }
    // Each block handed to a worker is: [last:1][hist len:4][hist][data]
    impl Feed<'_> {
        fn advance(&mut self) -> io::Result<bool> {
            if self.ended {
                return Ok(false);
            }
            if self.first {
                self.next = read_chunk(self.r, CHUNK)?;
                self.first = false;
            }
            let data = std::mem::take(&mut self.next);
            self.next = if data.len() < CHUNK { vec![] } else { read_chunk(self.r, CHUNK)? };
            self.ended = self.next.is_empty();
            self.cur.clear();
            self.cur.push(self.ended as u8);
            self.cur.extend_from_slice(&(self.hist.len() as u32).to_le_bytes());
            self.cur.extend_from_slice(&self.hist);
            self.cur.extend_from_slice(&data);
            self.hist = data[data.len().saturating_sub(self.w)..].to_vec();
            self.at = 0;
            Ok(true)
        }
    }
    let mut f = Feed { r: src, hist: vec![], cur: vec![], at: 0, next: vec![], first: true, ended: false, w: wsize };
    super::par::ordered_with(threads, &mut || Ok(if f.advance()? { f.at = 0; Some(std::mem::take(&mut f.cur)) } else { None }), move |j| {
        let h = le32(&j, 1) as usize;
        Ok(encode_chunk(&j[5..], h, p, j[0] == 1))
    }, out)
}
