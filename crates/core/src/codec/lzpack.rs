//! Compressors for older formats: LZX (cabinets), LZH (LHA, ARJ, ZOO), LZO1X
//! (lzop), LZW (.Z) and LZSS (Microsoft's compress.exe).
//!
//! LZX and LZH share the search for matches, which runs on several threads,
//! and the choice between them, which weighs what each would cost in bits.
use super::bits::{code_lengths, codes, MsbOut};

/// A letter, or a repetition: marker, length (9 bits), distance (22 bits).
type Tok = u32;
fn tok(len: usize, dist: usize) -> Tok {
    1 << 31 | (len as u32) << 22 | dist as u32
}
fn untok(t: Tok) -> Option<(usize, usize)> {
    (t >> 31 != 0).then_some(((t >> 22 & 511) as usize, (t & 0x3f_ffff) as usize))
}
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Number of distance slots
    Lzx(usize),
    Lzh,
}
#[derive(Clone, Copy)]
struct Rules {
    kind: Kind,
    window: usize,
    min: usize,
    max: usize,
    /// Matches do not cross multiples of this.
    frame: usize,
    /// Bytes that share a set of codes
    block: usize,
    depth: usize,
    nice: usize,
    rounds: usize,
}
impl Rules {
    fn new(kind: Kind, window: usize, level: u32) -> Self {
        let (depth, nice, rounds) = [(4, 16, 1), (4, 16, 1), (8, 24, 1), (16, 32, 1), (16, 48, 2), (32, 64, 2), (48, 96, 2), (96, 128, 2), (200, 200, 2), (600, 255, 3)][level.min(9) as usize];
        match kind {
            Kind::Lzx(_) => Rules { kind, window, min: 2, max: 257, frame: 32768, block: 65536, depth, nice, rounds },
            Kind::Lzh => Rules { kind, window, min: 3, max: 256, frame: usize::MAX, block: 32768, depth, nice, rounds },
        }
    }
}
fn lzx_slot(v: usize) -> usize {
    // v = distance + 2
    if v < 4 {
        v
    } else if v < 1 << 18 {
        let b = v.ilog2() as usize;
        b * 2 + (v >> (b - 1) & 1)
    } else {
        (v >> 17) + 34
    }
}
fn lzx_bits(slot: usize) -> u32 {
    if slot < 4 { 0 } else { ((slot as u32 >> 1) - 1).min(17) }
}
fn lzh_slot(d: usize) -> usize {
    // d = distance - 1
    if d == 0 { 0 } else { d.ilog2() as usize + 1 }
}

// ------------------------------------------------------------------ matches

struct Finder {
    h2: Vec<u32>,
    h3: Vec<u32>,
    h4: Vec<u32>,
    prev: Vec<u32>,
}
const NONE: u32 = u32::MAX;
impl Finder {
    fn new(n: usize) -> Self {
        Finder { h2: vec![NONE; 1 << 16], h3: vec![NONE; 1 << 16], h4: vec![NONE; 1 << 17], prev: vec![NONE; n] }
    }
    fn keys(b: &[u8], p: usize) -> [usize; 3] {
        let w = u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]);
        [(w & 0xffff) as usize, ((w << 8).wrapping_mul(0x9e37_79b1) >> 16) as usize, (w.wrapping_mul(0x9e37_79b1) >> 15) as usize]
    }
    fn insert(&mut self, b: &[u8], p: usize) {
        if p + 4 <= b.len() {
            let k = Self::keys(b, p);
            self.h2[k[0]] = p as u32;
            self.h3[k[1]] = p as u32;
            self.prev[p] = self.h4[k[2]];
            self.h4[k[2]] = p as u32;
        }
    }
    /// Ever longer matches at ever greater distances.
    fn find(&mut self, b: &[u8], p: usize, r: &Rules, limit: usize, o: &mut Vec<(u32, u32)>) {
        if p + 4 > b.len() {
            return;
        }
        let k = Self::keys(b, p);
        let mut best = r.min - 1;
        let mut near = |c: u32, best: &mut usize| {
            if c != NONE && p - c as usize <= r.window {
                let l = common(b, c as usize, p, limit);
                if l > *best {
                    *best = l;
                    o.push((l as u32, (p - c as usize) as u32));
                }
            }
        };
        if r.min == 2 {
            near(self.h2[k[0]], &mut best);
        }
        near(self.h3[k[1]], &mut best);
        let mut c = self.h4[k[2]];
        for _ in 0..r.depth {
            if c == NONE || p - c as usize > r.window || best >= limit {
                break;
            }
            let q = c as usize;
            if b[q + best] == b[p + best] {
                near(c, &mut best);
                if best >= r.nice {
                    break;
                }
            }
            c = self.prev[q];
        }
        self.insert(b, p);
    }
}
fn common(b: &[u8], q: usize, p: usize, limit: usize) -> usize {
    let mut n = 0;
    while n + 8 <= limit {
        let w = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        let x = w(q + n) ^ w(p + n);
        if x != 0 {
            return n + x.trailing_zeros() as usize / 8;
        }
        n += 8;
    }
    while n < limit && b[q + n] == b[p + n] {
        n += 1;
    }
    n
}

// ------------------------------------------------------------------- choice

/// What everything costs, in sixteenths of a bit.
struct Prices {
    main: Vec<u32>,
    second: Vec<u32>,
}
/// How often each code was used.
#[derive(Default)]
struct Counts {
    main: Vec<u32>,
    second: Vec<u32>,
    low: [u32; 8],
}
fn renew(r: &mut [usize; 3], d: usize) -> usize {
    match r.iter().position(|x| *x == d) {
        Some(i) => {
            r.swap(0, i);
            i
        }
        None => {
            *r = [d, r[0], r[1]];
            3
        }
    }
}
fn count(k: Kind, t: &[Tok], reps: &mut [usize; 3]) -> Counts {
    let mut c = match k {
        Kind::Lzx(s) => Counts { main: vec![0; 256 + s * 8], second: vec![0; 249], low: [0; 8] },
        Kind::Lzh => Counts { main: vec![0; 510], second: vec![0; 17], low: [0; 8] },
    };
    for t in t {
        match untok(*t) {
            None => c.main[*t as usize] += 1,
            Some((l, d)) if k == Kind::Lzh => {
                c.main[l + 253] += 1;
                c.second[lzh_slot(d - 1)] += 1;
            }
            Some((l, d)) => {
                let i = renew(reps, d);
                let s = if i < 3 { i } else { lzx_slot(d + 2) };
                if s >= 8 {
                    c.low[d + 2 & 7] += 1;
                }
                let h = (l - 2).min(7);
                c.main[256 + s * 8 + h] += 1;
                if h == 7 {
                    c.second[l - 9] += 1;
                }
            }
        }
    }
    c
}
impl Prices {
    fn first(k: Kind) -> Self {
        match k {
            Kind::Lzx(s) => Prices { main: (0..256 + s * 8).map(|i| if i < 256 { 130 } else { 125 }).collect(), second: vec![100; 249] },
            Kind::Lzh => Prices { main: (0..510).map(|i| if i < 256 { 130 } else { 80 + (i as u32 - 256).min(80) }).collect(), second: vec![55; 17] },
        }
    }
    fn of(c: &Counts) -> Self {
        let f = |v: &[u32]| {
            let sum = v.iter().sum::<u32>().max(1) as f32;
            v.iter().map(|n| (((sum / (*n as f32).max(0.4)).log2() * 16.0) as u32).clamp(16, 256)).collect()
        };
        Prices { main: f(&c.main), second: f(&c.second) }
    }
    fn len(&self, k: Kind, slot: usize, l: usize) -> u32 {
        if k == Kind::Lzh {
            return self.main[l + 253];
        }
        let h = (l - 2).min(7);
        self.main[256 + slot * 8 + h] + if h == 7 { self.second[l - 9] } else { 0 }
    }
}
/// The parts of `b[at..]` in blocks. What lies before `at` is history.
fn parse(b: &[u8], at: usize, r: &Rules) -> Vec<Vec<Tok>> {
    let mut f = Finder::new(b.len());
    for p in 0..at {
        f.insert(b, p);
    }
    let mut out = vec![];
    let mut prices = Prices::first(r.kind);
    // The distances used last are not known here at first.
    let mut reps = [0usize; 3];
    let lzx = r.kind != Kind::Lzh;
    let mut found: Vec<(u32, u32)> = vec![];
    let mut idx: Vec<u32> = vec![];
    let mut cost: Vec<u32> = vec![];
    let mut from: Vec<Tok> = vec![];
    let mut past: Vec<[usize; 3]> = vec![];
    let mut s = at;
    while s < b.len() {
        let e = (s + r.block).min(b.len());
        let n = e - s;
        let limit = |p: usize| {
            let frame = if r.frame == usize::MAX { usize::MAX } else { r.frame - (p - at) % r.frame };
            r.max.min(e - p).min(frame)
        };
        found.clear();
        idx.clear();
        let mut skip = 0;
        for p in s..e {
            idx.push(found.len() as u32);
            if skip > 0 {
                skip -= 1;
                f.insert(b, p);
                continue;
            }
            let k = found.len();
            f.find(b, p, r, limit(p), &mut found);
            if found.len() > k && found.last().unwrap().0 as usize >= r.nice.max(32) {
                skip = found.last().unwrap().0 as usize - 1;
            }
        }
        idx.push(found.len() as u32);
        let mut toks = vec![];
        for _ in 0..r.rounds {
            cost.clear();
            cost.resize(n + 1, u32::MAX);
            from.clear();
            from.resize(n + 1, 0);
            if lzx {
                past.clear();
                past.resize(n + 1, reps);
            }
            cost[0] = 0;
            let mut i = 0;
            while i < n {
                let c = cost[i];
                let p = s + i;
                if lzx && i > 0 {
                    past[i] = match untok(from[i]) {
                        None => past[i - 1],
                        Some((l, d)) => {
                            let mut q = past[i - l];
                            renew(&mut q, d);
                            q
                        }
                    };
                }
                let m = &found[idx[i] as usize..idx[i + 1] as usize];
                // A long one is simply taken.
                if let Some(&(l, d)) = m.last().filter(|m| m.0 as usize >= r.nice.max(32)) {
                    let to = i + l as usize;
                    // Whatever led further from here is dearer.
                    cost[i + 1..to].fill(u32::MAX);
                    cost[to] = c + 160;
                    from[to] = tok(l as usize, d as usize);
                    i = to;
                    continue;
                }
                let x = c + prices.main[b[p] as usize];
                if x < cost[i + 1] {
                    cost[i + 1] = x;
                    from[i + 1] = b[p] as u32;
                }
                if lzx {
                    let lim = limit(p);
                    for (k, d) in past[i].into_iter().enumerate() {
                        if d == 0 || d > p || lim < 2 {
                            continue;
                        }
                        for l in 2..=common(b, p - d, p, lim) {
                            let x = c + prices.len(r.kind, k, l);
                            if x < cost[i + l] {
                                cost[i + l] = x;
                                from[i + l] = tok(l, d);
                            }
                        }
                    }
                }
                let mut l = r.min;
                for &(top, d) in m {
                    let d = d as usize;
                    let (slot, base) = if lzx {
                        let s = lzx_slot(d + 2);
                        (s, lzx_bits(s) * 16)
                    } else {
                        let s = lzh_slot(d - 1);
                        (s, prices.second[s] + (s as u32).saturating_sub(1) * 16)
                    };
                    while l <= top as usize {
                        let x = c + base + prices.len(r.kind, slot, l);
                        if x < cost[i + l] {
                            cost[i + l] = x;
                            from[i + l] = tok(l, d);
                        }
                        l += 1;
                    }
                }
                i += 1;
            }
            toks.clear();
            let mut i = n;
            while i > 0 {
                toks.push(from[i]);
                i -= untok(from[i]).map_or(1, |m| m.0);
            }
            toks.reverse();
            prices = Prices::of(&count(r.kind, &toks, &mut reps.clone()));
        }
        for t in &toks {
            if let Some((_, d)) = untok(*t) {
                renew(&mut reps, d);
            }
        }
        out.push(toks);
        s = e;
    }
    out
}
/// Cuts the data into parts for the threads.
struct Parser {
    r: Rules,
    threads: usize,
    hist: Vec<u8>,
}
impl Parser {
    fn part(&self) -> usize {
        // Whole chunks, though the window may be a few bytes short of them.
        self.r.window.max(1 << 19).next_multiple_of(1 << 15) * 2
    }
    fn run(&mut self, d: &[u8]) -> Vec<Vec<Vec<Tok>>> {
        let mut b = std::mem::take(&mut self.hist);
        let h = b.len();
        b.extend(d);
        let part = self.part();
        let jobs: Vec<usize> = (0..d.len()).step_by(part).collect();
        let v = {
            let (b, r) = (&b[..], &self.r);
            let one = move |s: usize| {
                let from = (h + s).saturating_sub(r.window);
                parse(&b[from..(h + s + part).min(b.len())], h + s - from, r)
            };
            if self.threads < 2 || jobs.len() < 2 {
                jobs.iter().map(|s| one(*s)).collect()
            } else {
                std::thread::scope(|t| {
                    let j: Vec<_> = jobs.iter().map(|s| { let s = *s; t.spawn(move || one(s)) }).collect();
                    j.into_iter().map(|j| j.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
                })
            }
        };
        let cut = b.len().saturating_sub(self.r.window);
        b.drain(..cut);
        self.hist = b;
        v
    }
}
/// Every code needs a partner, or some decoders refuse the table.
fn paired(f: &mut [u32]) {
    let n = f.iter().filter(|x| **x > 0).count();
    if n == 1 {
        let i = if f[0] > 0 { 1 } else { 0 };
        f[i] = 1;
    }
}

// --------------------------------------------------------------------- LZX

/// Words of 16 bits, their first bit on top.
#[derive(Default)]
struct WordOut {
    out: Vec<u8>,
    bits: u64,
    n: u32,
}
impl WordOut {
    fn put(&mut self, v: u32, k: u32) {
        self.bits = self.bits << k | v as u64;
        self.n += k;
        while self.n >= 16 {
            self.n -= 16;
            self.out.extend(((self.bits >> self.n) as u16).to_le_bytes());
        }
    }
    fn align(&mut self) {
        if self.n > 0 {
            self.put(0, 16 - self.n);
        }
    }
}
/// LZX as cabinets have it: chunks of 32 KB that build on one another.
pub struct LzxEnc {
    p: Parser,
    reps: [usize; 3],
    main: Vec<u8>,
    len: Vec<u8>,
    w: WordOut,
    e8: bool,
    /// Place in the folder
    at: u64,
}
const E8: i32 = 12_000_000;
impl LzxEnc {
    /// `e8` turns the targets of calls in programs into absolute ones.
    pub fn new(bits: u32, level: u32, threads: usize, e8: bool) -> Self {
        let slots = match bits {
            20 => 42,
            21 => 50,
            b => b as usize * 2,
        };
        let mut w = WordOut::default();
        w.put(e8 as u32, 1);
        if e8 {
            w.put(E8 as u32 >> 16, 16);
            w.put(E8 as u32 & 0xffff, 16);
        }
        // The last bytes of the window cannot be reached.
        LzxEnc { p: Parser { r: Rules::new(Kind::Lzx(slots), (1 << bits) - 3, level), threads, hist: vec![] }, reps: [1; 3], main: vec![0; 256 + slots * 8], len: vec![0; 249], w, e8, at: 0 }
    }
    /// How much to hand over at once; always a multiple of 32 KB.
    pub fn portion(&self) -> usize {
        self.p.part() * self.p.threads.max(1)
    }
    /// Compresses the next piece into chunks. Only the last piece may have
    /// a size that is not a multiple of 32 KB.
    pub fn pack(&mut self, mut d: Vec<u8>) -> Vec<Vec<u8>> {
        assert!(self.at % 32768 == 0, "only the last piece may be odd");
        if self.e8 {
            for (i, f) in d.chunks_mut(32768).enumerate() {
                let at = self.at + i as u64 * 32768;
                if at < 1 << 30 && f.len() > 10 {
                    calls(f, at as i32);
                }
            }
        }
        self.at += d.len() as u64;
        let mut out = vec![];
        let mut s = 0;
        for b in self.p.run(&d).into_iter().flatten() {
            let n = b.iter().map(|t| untok(*t).map_or(1, |m| m.0)).sum::<usize>();
            self.block(&d[s..s + n], &b, &mut out);
            s += n;
        }
        out
    }
    fn trees(&self, c: &mut Counts) -> (Vec<u8>, Vec<u8>) {
        paired(&mut c.main);
        paired(&mut c.second);
        let mut m = vec![0; c.main.len()];
        let mut l = vec![0; 249];
        code_lengths(&c.main, 16, &mut m);
        code_lengths(&c.second, 16, &mut l);
        (m, l)
    }
    fn block(&mut self, d: &[u8], t: &[Tok], out: &mut Vec<Vec<u8>>) {
        let k = self.p.r.kind;
        let mut c = count(k, t, &mut self.reps.clone());
        let (m, l) = self.trees(&mut c);
        // Three low bits of large distances with codes of their own?
        let mut al = [0u8; 8];
        paired(&mut c.low);
        code_lengths(&c.low, 7, &mut al);
        let total: u32 = c.low.iter().sum();
        let coded: u32 = c.low.iter().zip(&al).map(|(n, l)| n * *l as u32).sum::<u32>() + 24;
        let aligned = coded < total * 3;
        let bits = c.main.iter().zip(&m).map(|(n, l)| *n as u64 * *l as u64).sum::<u64>()
            + c.second.iter().zip(&l).map(|(n, l)| *n as u64 * *l as u64).sum::<u64>()
            + t.iter().filter_map(|t| untok(*t)).map(|m| lzx_bits(lzx_slot(m.1 + 2)) as u64).sum::<u64>();
        if bits / 8 + 100 >= d.len() as u64 {
            // Not worth it: as it is, chunk by chunk.
            for f in d.chunks(32768) {
                self.w.put(3, 3);
                self.w.put(f.len() as u32 >> 8, 16);
                self.w.put(f.len() as u32 & 255, 8);
                self.w.align();
                for r in self.reps {
                    self.w.out.extend((r as u32).to_le_bytes());
                }
                self.w.out.extend(f);
                if f.len() % 2 == 1 {
                    self.w.out.push(0);
                }
                out.push(std::mem::take(&mut self.w.out));
            }
            return;
        }
        let w = &mut self.w;
        w.put(1 + aligned as u32, 3);
        w.put(d.len() as u32 >> 8, 16);
        w.put(d.len() as u32 & 255, 8);
        if aligned {
            for l in al {
                w.put(l as u32, 3);
            }
        }
        lengths(w, &self.main[..256], &m[..256]);
        lengths(w, &self.main[256..], &m[256..]);
        lengths(w, &self.len, &l);
        let (mc, lc, ac) = (codes(&m, false), codes(&l, false), codes(&al, false));
        let mut at = 0;
        for t in t {
            match untok(*t) {
                None => {
                    w.put(mc[*t as usize], m[*t as usize] as u32);
                    at += 1;
                }
                Some((n, dist)) => {
                    let i = renew(&mut self.reps, dist);
                    let s = if i < 3 { i } else { lzx_slot(dist + 2) };
                    let h = (n - 2).min(7);
                    let x = 256 + s * 8 + h;
                    w.put(mc[x], m[x] as u32);
                    if h == 7 {
                        w.put(lc[n - 9], l[n - 9] as u32);
                    }
                    let e = if i < 3 { 0 } else { lzx_bits(s) };
                    let v = (dist as u32 + 2) & ((1 << e) - 1);
                    if aligned && e >= 3 {
                        w.put(v >> 3, e - 3);
                        w.put(ac[v as usize & 7], al[v as usize & 7] as u32);
                    } else if e > 0 {
                        w.put(v, e);
                    }
                    at += n;
                }
            }
            if at % 32768 == 0 || at == d.len() {
                w.align();
                out.push(std::mem::take(&mut w.out));
            }
        }
        self.main = m;
        self.len = l;
    }
}
fn calls(f: &mut [u8], at: i32) {
    let end = f.len() - 10;
    let mut i = 0;
    while i < end {
        if f[i] != 0xe8 {
            i += 1;
            continue;
        }
        let pos = at + i as i32;
        let rel = i32::from_le_bytes(f[i + 1..i + 5].try_into().unwrap());
        if rel >= -pos && rel < E8 {
            let abs = if rel < E8 - pos { rel + pos } else { rel - E8 };
            f[i + 1..i + 5].copy_from_slice(&abs.to_le_bytes());
        }
        i += 5;
    }
}
/// Code lengths as differences from the last ones, with runs.
fn lengths(w: &mut WordOut, old: &[u8], new: &[u8]) {
    let mut v: Vec<(usize, u32, u32)> = vec![]; // code, extra, its bits; 99 = plain second code
    let diff = |i: usize| (old[i] as usize + 17 - new[i] as usize) % 17;
    let mut i = 0;
    while i < new.len() {
        let n = new[i..].iter().take_while(|l| **l == new[i]).count();
        if new[i] == 0 && n >= 4 {
            let n = n.min(51);
            v.push(if n >= 20 { (18, n as u32 - 20, 5) } else { (17, n as u32 - 4, 4) });
            i += n;
        } else if n >= 4 {
            let n = n.min(5);
            v.push((19, n as u32 - 4, 1));
            v.push((diff(i), 0, 0));
            i += n;
        } else {
            v.push((diff(i), 0, 0));
            i += 1;
        }
    }
    let mut f = [0; 20];
    for x in &v {
        f[x.0] += 1;
    }
    paired(&mut f);
    let mut l = [0; 20];
    code_lengths(&f, 15, &mut l);
    let c = codes(&l, false);
    for l in l {
        w.put(l as u32, 4);
    }
    for (s, x, n) in v {
        w.put(c[s], l[s] as u32);
        if n > 0 {
            w.put(x, n);
        }
    }
}

// --------------------------------------------------------------------- LZH

/// LHA's -lh5- to -lh7-, by the bits of the window (13, 15, 16). ARJ and ZOO
/// use the same, ARJ with a window of its own size.
pub struct LzhEnc {
    p: Parser,
    /// Bits of the number of distance codes
    pbit: u32,
    w: MsbOut,
}
impl LzhEnc {
    pub fn new(bits: u32, window: usize, level: u32, threads: usize) -> Self {
        LzhEnc { p: Parser { r: Rules::new(Kind::Lzh, window, level), threads, hist: vec![] }, pbit: if bits <= 13 { 4 } else { 5 }, w: MsbOut::default() }
    }
    pub fn portion(&self) -> usize {
        self.p.part() * self.p.threads.max(1)
    }
    pub fn pack(&mut self, d: &[u8]) -> Vec<u8> {
        for b in self.p.run(d).into_iter().flatten() {
            self.block(&b);
        }
        std::mem::take(&mut self.w.out)
    }
    pub fn finish(mut self) -> Vec<u8> {
        self.w.put(0, 7);
        self.w.out
    }
    fn block(&mut self, t: &[Tok]) {
        let c = count(Kind::Lzh, t, &mut [0; 3]);
        let mut cl = vec![0; 510];
        let mut pl = vec![0; 17];
        code_lengths(&c.main, 16, &mut cl);
        code_lengths(&c.second, 16, &mut pl);
        let one = |f: &[u32]| {
            let mut u = f.iter().enumerate().filter(|x| *x.1 > 0).map(|x| x.0 as u32);
            let a = u.next().unwrap_or(0);
            u.next().is_none().then_some(a)
        };
        let w = &mut self.w;
        w.put(t.len() as u32, 16);
        if let Some(a) = one(&c.main) {
            w.put(0, 10);
            w.put(0, 9);
            w.put(a, 9);
            cl.fill(0);
        } else {
            let n = cl.iter().rposition(|l| *l > 0).unwrap_or(0) + 1;
            let mut v: Vec<(usize, u32, u32)> = vec![];
            let mut i = 0;
            while i < n {
                if cl[i] > 0 {
                    v.push((cl[i] as usize + 2, 0, 0));
                    i += 1;
                    continue;
                }
                let z = cl[i..n].iter().take_while(|l| **l == 0).count();
                i += z;
                match z {
                    0..=2 => v.extend((0..z).map(|_| (0, 0, 0))),
                    3..=18 => v.push((1, z as u32 - 3, 4)),
                    19 => v.extend([(0, 0, 0), (1, 15, 4)]),
                    _ => v.push((2, z as u32 - 20, 9)),
                }
            }
            let mut f = [0; 19];
            for x in &v {
                f[x.0] += 1;
            }
            let mut tl = [0; 19];
            code_lengths(&f, 16, &mut tl);
            if let Some(a) = one(&f) {
                w.put(0, 5);
                w.put(a, 5);
                tl.fill(0);
            } else {
                small(w, &tl, 5, true);
            }
            w.put(n as u32, 9);
            let tc = codes(&tl, false);
            for (s, x, k) in v {
                w.put(tc[s], tl[s] as u32);
                if k > 0 {
                    w.put(x, k);
                }
            }
        }
        if let Some(a) = one(&c.second) {
            w.put(0, self.pbit);
            w.put(a, self.pbit);
            pl.fill(0);
        } else {
            small(w, &pl, self.pbit, false);
        }
        let (cc, pc) = (codes(&cl, false), codes(&pl, false));
        for t in t {
            match untok(*t) {
                None => w.put(cc[*t as usize], cl[*t as usize] as u32),
                Some((l, d)) => {
                    w.put(cc[l + 253], cl[l + 253] as u32);
                    let d = d - 1;
                    let s = lzh_slot(d);
                    w.put(pc[s], pl[s] as u32);
                    if s > 1 {
                        w.put(d as u32 & ((1 << (s - 1)) - 1), s as u32 - 1);
                    }
                }
            }
        }
    }
}
fn small(w: &mut MsbOut, l: &[u8], bits: u32, gap: bool) {
    let n = l.iter().rposition(|l| *l > 0).unwrap_or(0) + 1;
    w.put(n as u32, bits);
    let mut i = 0;
    while i < n {
        let k = l[i] as u32;
        i += 1;
        if k <= 6 {
            w.put(k, 3);
        } else {
            w.put((1 << (k - 3)) - 2, k - 3);
        }
        if gap && i == 3 {
            while i < 6 && l[i] == 0 {
                i += 1;
            }
            w.put(i as u32 - 3, 2);
        }
    }
}

// ------------------------------------------------------------------- LZO1X

/// One block for lzop. The result may be longer than the block.
pub fn lzo1x(d: &[u8], level: u32) -> Vec<u8> {
    let r = Rules { kind: Kind::Lzh, window: 0xbfff, min: 3, max: 1 << 16, frame: usize::MAX, block: 0, depth: [1, 1, 2, 4, 8, 16, 32, 64, 256, 1024][level.min(9) as usize], nice: 4096, rounds: 0 };
    let mut f = Finder::new(d.len());
    let mut o: Vec<u8> = vec![];
    let run = |o: &mut Vec<u8>, mut n: usize| {
        // A number too large for its field, in bytes of 255
        while n > 255 {
            o.push(0);
            n -= 255;
        }
        o.push(n as u8);
    };
    let (mut i, mut lit) = (0, 0);
    // Where the number of up to three letters after a match goes
    let mut state: Option<usize> = None;
    let letters = |o: &mut Vec<u8>, state: Option<usize>, b: &[u8]| {
        match (state, b.len()) {
            (_, 0) => {}
            (Some(at), n @ 1..=3) => o[at] |= n as u8,
            (None, n) if n <= 238 => o.push(17 + n as u8),
            (_, n) if n <= 18 => o.push(n as u8 - 3),
            (_, n) => {
                o.push(0);
                run(o, n - 18);
            }
        }
        o.extend(b);
    };
    let mut m = vec![];
    while i < d.len() {
        m.clear();
        f.find(d, i, &r, d.len() - i, &mut m);
        let worth = |m: &(u32, u32)| m.0 > 3 && m.1 <= 16384 || m.0 > 4 || m.0 == 3 && m.1 <= 2048;
        let Some(&(l, dist)) = m.iter().filter(|m| worth(m)).max_by_key(|m| m.0 * 8 - (m.1.ilog2() / 4)) else {
            i += 1;
            continue;
        };
        letters(&mut o, state, &d[lit..i]);
        let (l, dist) = (l as usize, dist as usize);
        if l <= 8 && dist <= 2048 {
            let x = dist - 1;
            state = Some(o.len());
            o.push(((l - 1) << 5 | (x & 7) << 2) as u8);
            o.push((x >> 3) as u8);
        } else {
            let x = if dist <= 16384 {
                if l <= 33 {
                    o.push(32 | (l - 2) as u8);
                } else {
                    o.push(32);
                    run(&mut o, l - 33);
                }
                dist - 1
            } else {
                let x = dist - 16384;
                let top = (x >> 11 & 8) as u8 | 16;
                if l <= 9 {
                    o.push(top | (l - 2) as u8);
                } else {
                    o.push(top);
                    run(&mut o, l - 9);
                }
                x & 0x3fff
            };
            state = Some(o.len());
            o.extend(((x << 2) as u16).to_le_bytes());
        }
        for p in i + 1..(i + l).min(if l > 4096 { i + 1 } else { usize::MAX }) {
            f.insert(d, p);
        }
        i += l;
        lit = i;
    }
    letters(&mut o, state, &d[lit..]);
    o.extend([17, 0, 0]);
    o
}

// --------------------------------------------------------------------- LZW

/// What `compress` writes, up to 16 bits a code.
pub struct LzwEnc {
    table: std::collections::HashMap<u32, u16>,
    ent: Option<u32>,
    free: u32,
    bits: u32,
    acc: u64,
    n: u32,
    /// Codes since the width changed; they come in groups of eight.
    group: u32,
    out: Vec<u8>,
    read: u64,
    sent: u64,
    check: u64,
    ratio: u64,
}
impl LzwEnc {
    pub fn new() -> Self {
        LzwEnc { table: Default::default(), ent: None, free: 257, bits: 9, acc: 0, n: 0, group: 0, out: vec![0x1f, 0x9d, 0x90], read: 0, sent: 3, check: 10000, ratio: 0 }
    }
    fn code(&mut self, c: u32) {
        self.acc |= (c as u64) << self.n;
        self.n += self.bits;
        self.group += 1;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.sent += 1;
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    fn width(&mut self, bits: u32) {
        while self.group % 8 != 0 {
            self.code(0);
        }
        self.bits = bits;
        self.group = 0;
    }
    fn emit(&mut self, c: u32) {
        self.code(c);
        if self.bits < 16 && self.free > (1 << self.bits) - 1 {
            self.width(self.bits + 1);
        }
    }
    pub fn pack(&mut self, d: &[u8]) -> Vec<u8> {
        for &b in d {
            self.read += 1;
            let Some(e) = self.ent else {
                self.ent = Some(b as u32);
                continue;
            };
            let k = e << 8 | b as u32;
            if let Some(c) = self.table.get(&k) {
                self.ent = Some(*c as u32);
                continue;
            }
            self.emit(e);
            self.ent = Some(b as u32);
            if self.free < 1 << 16 {
                self.table.insert(k, self.free as u16);
                self.free += 1;
            } else if self.read >= self.check {
                self.check = self.read + 10000;
                let r = (self.read << 8) / self.sent.max(1);
                if r > self.ratio {
                    self.ratio = r;
                } else {
                    // It got worse: start over.
                    self.ratio = 0;
                    self.table.clear();
                    self.code(256);
                    self.width(9);
                    self.free = 257;
                }
            }
        }
        std::mem::take(&mut self.out)
    }
    pub fn finish(mut self) -> Vec<u8> {
        if let Some(e) = self.ent {
            self.code(e);
        }
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

// -------------------------------------------------------------------- LZSS

/// The code has room for matches of 18 bytes, but some programs stop at 16.
/// The method of compress.exe and expand.exe, of files such as SETUP.EX_.
pub fn szdd(d: &[u8], level: u32) -> Vec<u8> {
    let r = Rules { window: 4096 - 18, max: 16, min: 3, nice: 16, ..Rules::new(Kind::Lzh, 4096, level) };
    let mut f = Finder::new(d.len());
    let mut o = vec![];
    let mut m = vec![];
    let (mut i, mut flag, mut k) = (0, 0, 8);
    while i < d.len() {
        if k == 8 {
            flag = o.len();
            o.push(0);
            k = 0;
        }
        m.clear();
        f.find(d, i, &r, 16.min(d.len() - i), &mut m);
        if let Some(&(l, dist)) = m.last() {
            let at = i.wrapping_sub(dist as usize).wrapping_sub(16) & 4095;
            o.push(at as u8);
            o.push((at >> 4 & 0xf0) as u8 | (l as u8 - 3));
            for p in i + 1..i + l as usize {
                f.insert(d, p);
            }
            i += l as usize;
        } else {
            o[flag] |= 1 << k;
            o.push(d[i]);
            i += 1;
        }
        k += 1;
    }
    o
}
#[cfg(test)]
mod tests {
    use super::*;
    fn samples() -> Vec<Vec<u8>> {
        let mut x = 1u32;
        let mut r = || { x ^= x << 13; x ^= x >> 17; x ^= x << 5; x };
        let noise: Vec<u8> = (0..100_001).map(|_| r() as u8).collect();
        let words: Vec<u8> = (0..300_000).flat_map(|_| { let k = (r() % 900) as u16 * 7; k.to_string().into_bytes() }).collect();
        let runs: Vec<u8> = (0..4000).flat_map(|_| vec![r() as u8; (r() % 700) as usize]).collect();
        vec![vec![], b"a".to_vec(), b"aaaaaaaaaaaaaaaaaaa".to_vec(), vec![0; 200_000], noise.clone(), words.clone(), runs, [&words[..70_000], &noise[..], &words[..90_001]].concat()]
    }
    #[test]
    fn parsed() {
        for d in samples() {
            let r = Rules::new(Kind::Lzx(30), 32765, 1);
            let mut g: Vec<u8> = vec![];
            for t in parse(&d, 0, &r).into_iter().flatten() {
                match untok(t) {
                    None => g.push(t as u8),
                    Some((l, k)) => for _ in 0..l { g.push(g[g.len() - k]) },
                }
            }
            let bad = g.iter().zip(&d).position(|x| x.0 != x.1);
            assert!(g == d, "{} {bad:?}", d.len());
        }
    }
    #[test]
    fn lzx() {
        use crate::codec::msft::Lzx;
        for d in samples() {
            for (bits, level, e8) in [(15, 1, false), (21, 5, true), (18, 9, false)] {
                let mut e = LzxEnc::new(bits, level, 2, e8);
                let mut x = Lzx::new(bits, false).unwrap();
                let mut got = vec![];
                let mut first = true;
                for p in d.chunks(e.portion()) {
                    for c in e.pack(p.to_vec()) {
                        let n = (d.len() - got.len()).min(32768);
                        got.extend(x.chunk(&c, n, !first).unwrap());
                        first = false;
                    }
                }
                let bad = got.iter().zip(&d).position(|x| x.0 != x.1);
                assert!(got == d, "{bits} {level} {} {} {bad:?}", d.len(), got.len());
            }
        }
    }
    #[test]
    fn lzh() {
        use std::io::Read;
        for d in samples() {
            for (bits, level) in [(13, 5), (15, 9), (16, 1)] {
                let mut e = LzhEnc::new(bits, 1 << bits, level, 2);
                let mut o = vec![];
                for p in d.chunks(e.portion()) {
                    o.extend(e.pack(p));
                }
                o.extend(e.finish());
                let mut g = vec![];
                crate::codec::lzh::Lzh::new(Box::new(std::io::Cursor::new(o)), bits, d.len() as u64).read_to_end(&mut g).unwrap();
                assert!(g == d, "{bits} {level} {}", d.len());
            }
        }
    }
    #[test]
    fn lzo() {
        for d in samples() {
            for l in [1, 9] {
                assert!(crate::codec::lzh::lzo1x(&lzo1x(&d, l), d.len()).unwrap() == d, "{l} {}", d.len());
            }
        }
    }
}
