//! Decoders of FreeArc: Tornado, GRZip, LZP, REP, DICT, delta and MM.
//! GRZip follows libGRZip by Ilya Grebnov (LGPL 2.1); the others are written
//! after the layout of their streams.
use crate::error::*;
use crate::io::*;
use crate::util::check_mem;
use std::io::{self, Read};

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// A decoder that makes its output piece by piece.
pub struct Pull<F> {
    f: F,
    b: Vec<u8>,
    at: usize,
    end: bool,
}
impl<F: FnMut(&mut Vec<u8>) -> Result<bool> + Send + 'static> Pull<F> {
    /// `f` appends some output and says whether there is more to come.
    pub fn new(f: F) -> Rd {
        Box::new(Pull { f, b: vec![], at: 0, end: false })
    }
}
impl<F: FnMut(&mut Vec<u8>) -> Result<bool> + Send> Read for Pull<F> {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        while self.at == self.b.len() && !self.end {
            self.b.clear();
            self.at = 0;
            self.end = !(self.f)(&mut self.b)?;
        }
        let n = o.len().min(self.b.len() - self.at);
        o[..n].copy_from_slice(&self.b[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
fn word(r: &mut ByteIn) -> Result<u32> {
    let mut b = [0; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
/// The next number, or nothing at the end of the data.
fn next(r: &mut ByteIn) -> Result<Option<u32>> {
    if r.at_end()? { Ok(None) } else { word(r).map(Some) }
}
fn take(r: &mut ByteIn, n: usize) -> Result<Vec<u8>> {
    check_mem(n as u64)?;
    let v = read_chunk(r, n)?;
    if v.len() < n { Err(dat("FreeArc data ends early")) } else { Ok(v) }
}
fn at4(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

// --------------------------------------------------------------------- LZP

pub fn lzp(mut r: ByteIn, block: usize, min: u32, log: u32, barrier: u32, least: u32) -> Rd {
    Pull::new(move |o| {
        let Some(n) = next(&mut r)? else { return Ok(false) };
        let n = n as i32;
        if n < 0 {
            *o = take(&mut r, n.unsigned_abs() as usize)?;
            return Ok(true);
        }
        let d = take(&mut r, n as usize)?;
        *o = lzp_block(&d, block, min, log, barrier, least)?;
        Ok(true)
    })
}
fn lzp_block(d: &[u8], block: usize, min: u32, log: u32, barrier: u32, least: u32) -> Result<Vec<u8>> {
    let e = || dat("LZP");
    if d.len() < 13 || log > 28 {
        return Err(e());
    }
    let mask = (1u32 << log) - 1;
    let mut t = vec![5u32; 1 << log];
    let mut o = d[..12].to_vec();
    let hash = |c: u32, o: &[u8]| (c.wrapping_add(5u32.wrapping_mul(c.rotate_right(17))).wrapping_add(3u32.wrapping_mul(at4(o, o.len() - 5)))) & mask;
    let ctx = |o: &[u8]| at4(o, o.len() - 4);
    let (mut p, mut end) = (12, d.len());
    let mut i = ctx(&o);
    let mut k = hash(i, &o);
    let (mut n1, mut n) = (1u32, 1u32);
    while p < end {
        let c = d[p];
        p += 1;
        if c != 0xb5 {
            n -= 1;
            if n == 0 {
                t[k as usize] = o.len() as u32;
                n = n1;
            }
            o.push(c);
        } else {
            let from = t[k as usize] as usize;
            n -= 1;
            if n == 0 {
                t[k as usize] = o.len() as u32;
                n = n1;
            }
            // The lengths stand at the end, from the back.
            let same = from >= 4 && i == at4(&o, from - 4);
            let lit = !same || {
                end = end.checked_sub(1).filter(|x| *x >= p).ok_or_else(e)?;
                d[end] == 255
            };
            if lit {
                o.push(c);
            } else {
                t[k as usize] = o.len() as u32;
                let dist = o.len() - from;
                n1 += (dist as u64 > (n1 as u64 + 1) << log && n1 < 7) as u32;
                let mut len = if dist > barrier as usize { least } else { min } as usize - 1;
                while d[end] == 0 {
                    len += 254;
                    end = end.checked_sub(1).filter(|x| *x >= p).ok_or_else(e)?;
                }
                len += d[end] as usize;
                if o.len() + len > block + 1024 {
                    return Err(e());
                }
                let mut q = 2 * n1 + 2;
                let mut f = from;
                for _ in 0..len {
                    q -= 1;
                    if q == 0 {
                        q = 2 * n1 + 1;
                        let h = hash(ctx(&o), &o);
                        t[h as usize] = o.len() as u32;
                    }
                    let c = o[f];
                    o.push(c);
                    f += 1;
                }
            }
        }
        i = ctx(&o);
        k = hash(i, &o);
    }
    Ok(o)
}

// --------------------------------------------------------------------- REP

/// Repetitions at long distances. The first number is the window.
pub fn rep(mut r: ByteIn) -> Rd {
    let mut w: Option<Window> = None;
    // The chunk at hand, the next of its matches, place and length so far.
    let (mut d, mut i, mut p, mut made) = (vec![], 0, 0, 0);
    let mut left = (0, 0);
    Pull::new(move |o| {
        let e = || dat("REP");
        if w.is_none() {
            w = Some(Window::new(word(&mut r)? as usize)?);
        }
        let w = w.as_mut().unwrap();
        while o.len() < 1 << 16 {
            if w.piece(&mut left, o)? {
                continue;
            }
            if d.is_empty() {
                let z = word(&mut r)?;
                if z == 0 {
                    return Ok(false);
                }
                d = take(&mut r, z as usize)?;
                (i, p, made) = (0, 0, 0);
            }
            let n = d.get(..4).map(|b| at4(b, 0)).ok_or_else(e)? as usize;
            let head = n.checked_mul(12).map(|x| x + 8).filter(|x| *x <= d.len()).ok_or_else(e)?;
            let num = |a: usize, i: usize| at4(&d, 4 + (a * n + i) * 4) as usize;
            p = p.max(head);
            let l = num(2, i);
            let lit = d.get(p..p.checked_add(l).ok_or_else(e)?).ok_or_else(e)?;
            p += l;
            w.put(lit, o);
            made += l;
            if i == n {
                d = vec![];
                continue;
            }
            left = (num(1, i), num(0, i));
            made += left.1;
            // A chunk is never longer than the window.
            if made > w.size.max(1 << 23) * 2 {
                return Err(e());
            }
            i += 1;
        }
        Ok(true)
    })
}
/// What was written last, as far back as matches reach.
struct Window {
    b: Vec<u8>,
    size: usize,
    at: usize,
}
impl Window {
    fn new(size: usize) -> Result<Self> {
        if size == 0 {
            return Err(dat("window"));
        }
        check_mem(size as u64)?;
        Ok(Window { b: vec![], size, at: 0 })
    }
    fn put(&mut self, mut d: &[u8], o: &mut Vec<u8>) {
        o.extend(d);
        // Grows until it is full, then goes round.
        while !d.is_empty() {
            if self.b.len() < self.size {
                let n = d.len().min(self.size - self.b.len());
                self.b.extend(&d[..n]);
                d = &d[n..];
            } else {
                let n = d.len().min(self.size - self.at);
                self.b[self.at..self.at + n].copy_from_slice(&d[..n]);
                self.at = (self.at + n) % self.size;
                d = &d[n..];
            }
        }
    }
    fn push(&mut self, c: u8, o: &mut Vec<u8>) {
        o.push(c);
        if self.b.len() < self.size {
            self.b.push(c);
        } else {
            self.b[self.at] = c;
            self.at += 1;
            if self.at == self.size {
                self.at = 0;
            }
        }
    }
    /// Some of a match `(distance, length)`: a damaged one can be gigabytes long.
    /// False if nothing was left of it.
    fn piece(&mut self, left: &mut (usize, usize), o: &mut Vec<u8>) -> Result<bool> {
        let k = left.1.min(1 << 20);
        if k > 0 {
            if left.1 > self.size.max(1 << 20) * 2 {
                return Err(dat("length"));
            }
            self.copy(left.0, k, o)?;
            left.1 -= k;
        }
        Ok(k > 0)
    }
    fn copy(&mut self, dist: usize, mut n: usize, o: &mut Vec<u8>) -> Result<()> {
        if dist == 0 || dist > self.b.len() {
            return Err(dat("distance"));
        }
        if n > self.size.max(1 << 20) * 2 {
            return Err(dat("length"));
        }
        while n > 0 {
            let len = self.b.len();
            let head = if len < self.size { len } else { self.at };
            let from = if dist <= head { head - dist } else { head + len - dist };
            let k = n.min(dist).min(len - from);
            if len < self.size {
                let k = k.min(self.size - len);
                self.b.extend_from_within(from..from + k);
                let l = self.b.len();
                o.extend(&self.b[l - k..]);
                n -= k;
            } else {
                let k = k.min(self.size - self.at);
                self.b.copy_within(from..from + k, self.at);
                o.extend(&self.b[self.at..self.at + k]);
                self.at = (self.at + k) % self.size;
                n -= k;
            }
        }
        Ok(())
    }
}

// ------------------------------------------------------------------- delta

pub fn delta(mut r: ByteIn) -> Rd {
    Pull::new(move |o| {
        let e = || dat("delta");
        let Some(n) = next(&mut r)? else { return Ok(false) };
        let t = word(&mut r)? as usize;
        let tabs = take(&mut r, t.checked_mul(3).ok_or_else(e)?)?;
        *o = take(&mut r, n as usize)?;
        let mut p = 0usize;
        for i in 0..t / 4 {
            let (skip, mut ty, rows) = (at4(&tabs, i * 4) as usize, at4(&tabs, t + i * 4), at4(&tabs, 2 * t + i * 4) as usize);
            let mut fix = vec![];
            while ty > 1 {
                fix.push(ty & 1 == 1);
                ty >>= 1;
            }
            let w = fix.len();
            p = p.checked_add(skip).ok_or_else(e)?;
            let to = w.checked_mul(rows).and_then(|l| l.checked_add(p)).ok_or_else(e)?;
            let b = o.get_mut(p..to).ok_or_else(e)?;
            // Columns that were left as they are stand first.
            let k = fix.iter().filter(|f| **f).count();
            if k != 0 && k != w {
                let c = b.to_vec();
                let (mut x, mut y) = (0, k * rows);
                for (j, q) in b.iter_mut().enumerate() {
                    let from = if fix[j % w] { &mut x } else { &mut y };
                    *q = c[*from];
                    *from += 1;
                }
            }
            for i in w..b.len() {
                if i % w == 0 {
                    let mut carry = 0;
                    for j in 0..w {
                        if fix[j] {
                            carry = 0;
                        } else {
                            let s = b[i + j] as u32 + b[i + j - w] as u32 + carry;
                            b[i + j] = s as u8;
                            carry = s >> 8;
                        }
                    }
                }
            }
            p = to;
        }
        Ok(true)
    })
}

// -------------------------------------------------------------------- DICT

pub fn dict(mut r: ByteIn, block: usize) -> Rd {
    Pull::new(move |o| {
        let Some(n) = next(&mut r)? else { return Ok(false) };
        let n = n as i32;
        let d = take(&mut r, n.unsigned_abs() as usize)?;
        *o = if n < 0 { d } else { words(&d, block)? };
        Ok(true)
    })
}
/// Bytes that stand for words, of which some need a second byte.
fn words(d: &[u8], block: usize) -> Result<Vec<u8>> {
    let e = || dat("dictionary");
    let mut p = 0;
    let mut get = || -> Result<u8> {
        p += 1;
        d.get(p - 1).copied().ok_or_else(e)
    };
    const TWO: usize = 1;
    let mut one = vec![0usize; 256];
    for x in &mut one {
        *x = get()? as usize;
    }
    let mut lens = std::collections::BTreeMap::new();
    for i in (0..256).filter(|i| one[*i] == TWO) {
        let mut l = vec![0usize; 256];
        for x in &mut l {
            *x = get()? as usize;
        }
        lens.insert(i, l);
    }
    let mut w: Vec<Vec<u8>> = vec![vec![]; 256];
    for i in (0..256).filter(|i| one[*i] != TWO) {
        for _ in 0..one[i] {
            let c = get()?;
            w[i].push(c);
        }
    }
    let sep = get()?;
    let mut two: Vec<Option<Vec<Vec<u8>>>> = vec![None; 256];
    // Each word begins like the one before it.
    let mut prev: Vec<u8> = vec![];
    let mut room = 1usize << 26;
    for (i, l) in lens {
        let mut v = Vec::with_capacity(256);
        for n in l {
            let mut x = prev.get(..n).ok_or_else(e)?.to_vec();
            loop {
                let c = get()?;
                if c == sep {
                    break;
                }
                x.push(c);
            }
            room = room.checked_sub(x.len()).ok_or_else(e)?;
            prev = x.clone();
            v.push(x);
        }
        two[i] = Some(v);
    }
    let prefix = get()? as usize;
    two[prefix] = Some((0..=255u8).map(|b| vec![b]).collect());
    one[prefix] = TWO;
    let mut o = vec![];
    while p < d.len() {
        let c = d[p] as usize;
        p += 1;
        if let Some(t) = &two[c] {
            o.extend(&t[*d.get(p).ok_or_else(e)? as usize]);
            p += 1;
        } else if one[c] == 0 {
            o.push(c as u8);
        } else {
            o.extend(&w[c]);
        }
        if o.len() > block.max(1 << 26) * 2 {
            return Err(e());
        }
    }
    Ok(o)
}

// ---------------------------------------------------------------------- MM

/// Differences between samples of sound and pictures.
pub fn mm(mut r: ByteIn) -> Rd {
    let mut st: Option<(usize, usize, Vec<u32>)> = None;
    let mut plain = false;
    Pull::new(move |o| {
        if st.is_none() && !plain {
            let k = r.byte()?;
            if k > 1 {
                return Err(dat("MM"));
            }
            plain = k == 0;
            if !plain {
                let (ch, bits) = (r.byte()? as usize, r.byte()? as usize);
                let bytes = bits.div_ceil(8);
                let off = word(&mut r)? as usize;
                *o = take(&mut r, off)?;
                if ch == 0 || !(1..=4).contains(&bytes) {
                    return Err(dat("MM"));
                }
                let n = ch * bytes;
                let pad = (7 + off).next_multiple_of(n) - (7 + off);
                let b = take(&mut r, pad)?;
                let mut base = vec![0u32; ch];
                let w = if bytes == 3 { 4 } else { bytes };
                for (i, c) in b.iter().enumerate() {
                    base[i / w] |= (*c as u32) << (8 * (i % w));
                }
                st = Some((ch, bytes, base));
                return Ok(true);
            }
        }
        let Some((ch, w, base)) = &mut st else {
            *o = read_chunk(&mut r, 1 << 16)?;
            return Ok(!o.is_empty());
        };
        let n = *ch * *w;
        *o = read_chunk(&mut r, (1 << 16) / n * n + n)?;
        for row in o.chunks_exact_mut(n) {
            for (c, x) in row.chunks_exact_mut(*w).zip(base.iter_mut()) {
                let v = c.iter().rev().fold(0u32, |a, b| a << 8 | *b as u32);
                *x = x.wrapping_add(v);
                c.copy_from_slice(&x.to_le_bytes()[..*w]);
            }
        }
        Ok(!o.is_empty())
    })
}

// ----------------------------------------------------------------- Tornado

const LBITS: [u32; 8] = [0, 0, 0, 1, 2, 4, 8, 30];
const LBITS2: [u32; 16] = [0, 0, 0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 8, 30];
const DBITS: [u32; 32] = [4, 4, 5, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15, 15, 16, 17, 18, 19, 21, 23, 30];
fn bases(b: &[u32]) -> Vec<u32> {
    b.iter()
        .scan(0u32, |a, b| {
            let x = *a;
            *a = a.wrapping_add(1 << b);
            Some(x)
        })
        .collect()
}
const EOB: usize = 256 + 16 * 36;
const REPCHAR: usize = EOB + 1;
const CODES: usize = EOB + 10;
/// Bits from words of 32, the lowest first.
struct Bits {
    r: ByteIn,
    b: u64,
    n: u32,
}
impl Bits {
    fn need(&mut self) -> Result<()> {
        if self.n <= 32 {
            // The stream may end within the last word.
            let mut w = 0u32;
            for i in 0..4 {
                if !self.r.at_end()? {
                    w |= (self.r.byte()? as u32) << (8 * i);
                } else {
                    self.over(1)?;
                }
            }
            self.b |= (w as u64) << self.n;
            self.n += 32;
        }
        Ok(())
    }
    fn over(&mut self, _: u32) -> Result<()> {
        self.r.check()?;
        Ok(())
    }
    fn get(&mut self, n: u32) -> Result<u32> {
        self.need()?;
        let x = (self.b & ((1u64 << n) - 1)) as u32;
        self.b >>= n;
        self.n -= n;
        Ok(x)
    }
}
/// Codes made anew from the counts from time to time.
struct Huff {
    cnt: Vec<u32>,
    bits: Vec<u8>,
    table: Vec<u16>,
    max: u32,
}
impl Huff {
    fn new() -> Result<Huff> {
        let mut h = Huff { cnt: vec![1; CODES], bits: vec![0; CODES], table: vec![], max: 0 };
        h.build(0)?;
        Ok(h)
    }
    fn build(&mut self, mode: u32) -> Result<()> {
        // By count, equal ones by number.
        let mut s: Vec<(u32, u16)> = self.cnt.iter().enumerate().map(|(i, c)| (*c, i as u16)).collect();
        s.sort();
        let b = s.len();
        #[derive(Clone, Copy)]
        struct N {
            c: u32,
            l: usize,
            r: usize,
            bits: u32,
            code: u32,
        }
        let mut t: Vec<N> = s.iter().map(|x| N { c: x.0, l: x.1 as usize, r: 0, bits: 0, code: 0 }).collect();
        t.resize(2 * b + 8, N { c: i32::MAX as u32, l: 0, r: 0, bits: 0, code: 0 });
        let (mut p1, mut p2, mut p3) = (0, b + 2, b + 2);
        while !(p1 == b && p3 - p2 == 1) {
            let (x, y) = if t[p1 + 1].c < t[p2].c {
                p1 += 2;
                (p1 - 2, p1 - 1)
            } else if t[p1].c > t[p2 + 1].c {
                p2 += 2;
                (p2 - 2, p2 - 1)
            } else {
                p1 += 1;
                p2 += 1;
                (p1 - 1, p2 - 1)
            };
            if p3 >= t.len() {
                return Err(dat("Huffman tree"));
            }
            t[p3] = N { c: t[x].c.wrapping_add(t[y].c), l: x, r: y, bits: 0, code: 0 };
            p3 += 1;
        }
        for i in (b + 2..=p2).rev() {
            let n = t[i];
            if n.bits > 24 {
                return Err(dat("Huffman tree"));
            }
            (t[n.l].bits, t[n.l].code) = (n.bits + 1, n.code);
            (t[n.r].bits, t[n.r].code) = (n.bits + 1, n.code + (1 << n.bits));
        }
        self.max = t[..b].iter().map(|n| n.bits).max().unwrap_or(1);
        self.table = vec![0; 1 << self.max];
        for n in &t[..b] {
            self.bits[n.l] = n.bits as u8;
            for x in (n.code..1 << self.max).step_by(1 << n.bits) {
                self.table[x as usize] = n.l as u16;
            }
        }
        let f = *[2, 3, 4, 6, 8, 10, 12, 16].get(mode as usize).unwrap_or(&2);
        for c in &mut self.cnt {
            *c -= if *c > 1 && *c < f { 1 } else { *c / f };
        }
        Ok(())
    }
}
struct Arith {
    r: ByteIn,
    range: u32,
    buf: u32,
    cnt: Vec<u32>,
    cum: Vec<u32>,
    live: Vec<u32>,
    left: u32,
    idx: Vec<u16>,
}
impl Arith {
    fn new(mut r: ByteIn) -> Result<Arith> {
        let mut buf = 0u32;
        for _ in 0..5 {
            buf = buf << 8 | r.byte()? as u32;
        }
        let n = CODES as u32;
        let live = (0..n).map(|s| (1 << 14) / n + (s < (1 << 14) % n) as u32).collect();
        let mut a = Arith { r, range: !0, buf, cnt: vec![0; CODES], cum: vec![0; CODES], live, left: 0, idx: vec![0; 2048] };
        a.scale();
        Ok(a)
    }
    fn scale(&mut self) {
        let mut total = 0;
        self.left = 1 << 14;
        let mut k = 0;
        for s in 0..CODES {
            let l = self.live[s];
            self.cnt[s] = l;
            self.cum[s] = total;
            total += l;
            self.live[s] -= if l > 1 && l < 6 { 1 } else { l / 6 };
            self.left -= self.live[s];
            while k < 2048 && total > 0 && total - 1 >= 8 * k {
                self.idx[k as usize] = s as u16;
                k += 1;
            }
        }
    }
    fn count(&mut self, bits: u32) -> Result<u32> {
        self.range >>= bits;
        if self.range == 0 {
            return Err(dat("Tornado"));
        }
        let c = self.buf / self.range;
        if c >> bits != 0 { Err(dat("Tornado")) } else { Ok(c) }
    }
    fn step(&mut self, cum: u32, cnt: u32) -> Result<()> {
        self.buf -= cum * self.range;
        self.range *= cnt;
        while self.range < 1 << 24 {
            self.range <<= 8;
            self.buf = self.buf << 8 | if self.r.at_end()? { 0 } else { self.r.byte()? as u32 };
        }
        Ok(())
    }
    fn sym(&mut self) -> Result<usize> {
        let c = self.count(14)?;
        let mut s = self.idx[c as usize / 8] as usize;
        while self.cum[s] + self.cnt[s] <= c {
            s += 1;
        }
        self.step(self.cum[s], self.cnt[s])?;
        self.live[s] += 1;
        self.left -= 1;
        if self.left == 0 {
            self.scale();
        }
        Ok(s)
    }
    fn get(&mut self, n: u32) -> Result<u32> {
        if n <= 24 {
            let x = self.count(n)?;
            self.step(x, 1)?;
            Ok(x)
        } else {
            let a = self.count(15)?;
            self.step(a, 1)?;
            let b = self.count(n - 15)?;
            self.step(b, 1)?;
            Ok((b << 15) + a)
        }
    }
}
enum Coder {
    Byte { r: ByteIn, flags: u32, left: u32 },
    Bit(Bits),
    Huff(Bits, Box<Huff>),
    Arith(Box<Arith>),
}
enum Op {
    Lit(u8),
    Copy(u32, u32),
    /// Rows of a table: their length, how many.
    Table(u32, u32),
    End,
}
const BIG: u32 = i32::MAX as u32 / 2;
struct Tables {
    /// Start, length of a row, rows.
    v: std::collections::VecDeque<(u64, usize, u64)>,
    /// The end of the output, 256 bytes.
    last: [u8; 256],
    pos: u64,
    carry: u32,
}
impl Tables {
    /// Undoes the differences within the rows of tables.
    fn run(&mut self, b: &mut [u8]) {
        for c in b {
            while self.v.front().is_some_and(|t| self.pos >= t.0 + t.1 as u64 * t.2) {
                self.v.pop_front();
            }
            if let Some(&(at, n, _)) = self.v.front() {
                if self.pos >= at {
                    let k = self.pos - at;
                    if k % n as u64 == 0 {
                        self.carry = 0;
                    }
                    if k >= n as u64 {
                        let s = *c as u32 + self.last[(self.pos as usize).wrapping_sub(n) & 255] as u32 + self.carry;
                        *c = s as u8;
                        self.carry = s >> 8;
                    }
                }
            }
            self.last[self.pos as usize & 255] = *c;
            self.pos += 1;
        }
    }
}
struct Tor {
    c: Coder,
    min: u32,
    w: Window,
    prev: [u32; 4],
    t: Tables,
    total: u64,
    lb: Vec<u32>,
    lb2: Vec<u32>,
    db: Vec<u32>,
}
impl Tor {
    fn rich(&mut self, x: usize, get: &mut dyn FnMut(&mut Coder, u32) -> Result<u32>) -> Result<Op> {
        if x < 256 {
            return Ok(Op::Lit(x as u8));
        }
        if x == REPCHAR {
            return Ok(Op::Copy(1, self.prev[0]));
        }
        let (l, d) = ((x) % 16, (x - 256) / 16);
        let len = self.lb2[l].wrapping_add(get(&mut self.c, LBITS2[l])?);
        let dist = if d < 4 {
            let v = self.prev[d];
            self.prev.copy_within(0..d, 1);
            self.prev[0] = v;
            v
        } else {
            let d = d - 4;
            if d >= 32 {
                return Err(dat("Tornado"));
            }
            let v = self.db[d].wrapping_add(get(&mut self.c, DBITS[d])?).wrapping_add(1);
            self.prev.copy_within(0..3, 1);
            self.prev[0] = v;
            v
        };
        // Lengths a little over 100 mark tables, and the end.
        Ok(if len > 100 {
            if len <= 104 {
                Op::Table(len - 100, dist)
            } else {
                let l = (len - 4).wrapping_add(self.min);
                if l >= BIG && dist >= BIG { Op::End } else { Op::Copy(l, dist) }
            }
        } else {
            Op::Copy(len + self.min, dist)
        })
    }
    fn op(&mut self) -> Result<Op> {
        match &mut self.c {
            Coder::Byte { r, flags, left } => {
                *left -= 1;
                if *left > 0 {
                    *flags >>= 2;
                } else {
                    *left = 16;
                    *flags = word(r)?;
                }
                let mut num = |n: u32| -> Result<u32> { (0..n).try_fold(0, |a, i| Ok(a | (r.byte()? as u32) << (8 * i))) };
                let (l, d) = match *flags & 3 {
                    0 => return Ok(Op::Lit(num(1)? as u8)),
                    1 => num(2).map(|x| (x >> 12, x & 0xfff))?,
                    2 => num(3).map(|x| (x >> 18, x & 0x3ffff))?,
                    _ => {
                        let mut l = num(1)?;
                        let mut d = 0;
                        if l == 255 {
                            d = num(1)? << 24;
                            l = num(1)?;
                        }
                        if l == 254 {
                            l = num(3)? << 8;
                            l += num(1)?;
                        }
                        (l, d.wrapping_add(num(3)?))
                    }
                };
                Ok(plain(l.wrapping_add(self.min), d))
            }
            Coder::Bit(b) => {
                let x = b.get(9)?;
                if x < 256 {
                    return Ok(Op::Lit(x as u8));
                }
                let l = (x >> 5) as usize - 8;
                let l = self.lb[l].wrapping_add(b.get(LBITS[l])?).wrapping_add(self.min);
                let d = (x & 31) as usize;
                Ok(plain(l, self.db[d].wrapping_add(b.get(DBITS[d])?)))
            }
            Coder::Huff(b, h) => {
                let x = loop {
                    b.need()?;
                    let x = h.table[(b.b & ((1 << h.max) - 1)) as usize] as usize;
                    b.b >>= h.bits[x];
                    b.n -= h.bits[x] as u32;
                    if x != EOB {
                        break x;
                    }
                    let m = b.get(3)?;
                    h.build(m)?;
                };
                h.cnt[x] += 1;
                self.rich(x, &mut |c, n| if let Coder::Huff(b, _) = c { b.get(n) } else { Ok(0) })
            }
            Coder::Arith(a) => {
                let x = a.sym()?;
                self.rich(x, &mut |c, n| if let Coder::Arith(a) = c { a.get(n) } else { Ok(0) })
            }
        }
    }
}
fn plain(l: u32, d: u32) -> Op {
    if (BIG..BIG + 256).contains(&l) && d == BIG {
        Op::End
    } else if l > BIG {
        Op::Table(l - BIG, d)
    } else {
        Op::Copy(l, d)
    }
}
pub fn tornado(mut r: ByteIn) -> Result<Rd> {
    let (kind, min) = (r.byte()?, r.byte()? as u32);
    let size = word(&mut r)? as usize;
    let c = match kind {
        1 => Coder::Byte { r, flags: 0, left: 1 },
        2 => Coder::Bit(Bits { r, b: 0, n: 0 }),
        3 => Coder::Huff(Bits { r, b: 0, n: 0 }, Box::new(Huff::new()?)),
        4 => Coder::Arith(Box::new(Arith::new(r)?)),
        _ => return Err(dat("Tornado header")),
    };
    let t = Tables { v: Default::default(), last: [0; 256], pos: 0, carry: 0 };
    let mut t = Tor { c, min, w: Window::new(size)?, prev: [0; 4], t, total: 0, lb: bases(&LBITS), lb2: bases(&LBITS2), db: bases(&DBITS) };
    let mut left = (0, 0);
    Ok(Pull::new(move |o| {
        let mut more = true;
        while o.len() < 1 << 16 {
            if t.w.piece(&mut left, o)? {
                continue;
            }
            match t.op()? {
                Op::Lit(c) => t.w.push(c, o),
                Op::Copy(l, d) => left = (d as usize, l as usize),
                Op::Table(n, rows) => {
                    if n == 0 || n > 255 {
                        return Err(dat("Tornado table"));
                    }
                    t.t.v.push_back((t.total + o.len() as u64, n as usize, rows as u64));
                }
                Op::End => {
                    more = false;
                    break;
                }
            }
        }
        t.total += o.len() as u64;
        t.t.run(o);
        Ok(more)
    }))
}

// ------------------------------------------------------------------- GRZip

pub fn grzip(mut r: ByteIn) -> Rd {
    Pull::new(move |o| {
        if r.at_end()? {
            return Ok(false);
        }
        let mut b = take(&mut r, 28)?;
        let z = at4(&b, 16) as usize;
        b.extend(take(&mut r, z)?);
        *o = grz(&b, 0)?;
        Ok(true)
    })
}
fn grz(b: &[u8], deep: u32) -> Result<Vec<u8>> {
    let e = || dat("GRZip");
    if b.len() < 28 || at4(b, 20) != 0 || at4(b, 24) != 0 || deep > 3 {
        return Err(e());
    }
    let w = |i: usize| at4(b, i * 4) as i32;
    let size = w(0) as usize;
    let z = w(4) as usize;
    let d = b.get(28..28usize.checked_add(z).ok_or_else(e)?).ok_or_else(e)?;
    if size > 1 << 24 {
        return Err(e());
    }
    match w(1) {
        -1 => {
            let m = w(2);
            return if m == 0 { Ok(d.to_vec()) } else { grz_lzp(d, m as u32, size) };
        }
        -2 => {
            // Split by columns; each part is packed by itself.
            let m = w(2);
            let mut buf = vec![];
            let mut p = 28;
            for _ in 0..if m & 1 == 0 { 4 } else { 2 } {
                let n = b.get(p..p + 28).map(|h| at4(h, 16) as usize).ok_or_else(e)?;
                let part = b.get(p..(p + 28).checked_add(n).ok_or_else(e)?).ok_or_else(e)?;
                buf.extend(grz(part, deep + 1)?);
                p += 28 + n;
            }
            if buf.len() < size {
                return Err(e());
            }
            return Ok(columns(&buf, size, m));
        }
        m if m < 0 => return Err(e()),
        _ => {}
    }
    let m = w(1) as u32;
    let mid = w(2) as usize;
    if mid > 1 << 24 {
        return Err(e());
    }
    let mut t = grz_ari(d, mid, m & 4 != 0)?;
    let first = w(3) as usize;
    if m & 2 != 0 {
        st4(&mut t, first)?;
    } else {
        bwt(&mut t, first)?;
    }
    if t.len() < mid {
        return Err(e());
    }
    t.truncate(mid);
    if m / 256 != 0 { grz_lzp(&t, m, size) } else { Ok(t) }
}
fn columns(b: &[u8], size: usize, mode: i32) -> Vec<u8> {
    let mut o = vec![0; size];
    match mode {
        1 | 2 => {
            let k = if mode == 1 { 2 } else { 4 };
            let mut p = b.iter();
            for i in 0..k {
                for x in (i..size).step_by(k) {
                    o[x] = *p.next().unwrap_or(&0);
                }
            }
        }
        3 => {
            let n = size / 2;
            let mut a = 0u16;
            for i in 0..n {
                let d = (b[i] as u16) << 8 | b[i + n] as u16;
                a = a.wrapping_add(if d & 1 != 0 { !(d >> 1) } else { d >> 1 });
                o[i * 2..i * 2 + 2].copy_from_slice(&a.to_le_bytes());
            }
            o[2 * n..].copy_from_slice(&b[2 * n..size]);
        }
        _ => {
            let n = size / 4;
            let mut a = 0u32;
            for i in 0..n {
                let d = (b[i] as u32) << 24 | (b[i + 3 * n] as u32) << 16 | (b[i + 2 * n] as u32) << 8 | b[i + n] as u32;
                a = a.wrapping_add(if d & 1 != 0 { !(d >> 1) } else { d >> 1 });
                o[i * 4..i * 4 + 4].copy_from_slice(&a.to_le_bytes());
            }
            o[4 * n..].copy_from_slice(&b[4 * n..size]);
        }
    }
    o
}
fn grz_lzp(d: &[u8], mode: u32, size: usize) -> Result<Vec<u8>> {
    let e = || dat("GRZip");
    let (min, log) = ((mode / 65536 % 32767) as usize, mode / 256 % 256);
    if d.len() < 4 || log > 26 {
        return Err(e());
    }
    let mask = (1u32 << log) - 1;
    let mut t = vec![0u32; 1 << log];
    let mut o = d[..4].to_vec();
    let mut c = u32::from_be_bytes(d[..4].try_into().unwrap());
    let mut p = 4;
    while p < d.len() {
        let h = ((c >> 15 ^ c ^ c >> 3) & mask) as usize;
        let from = std::mem::replace(&mut t[h], o.len() as u32) as usize;
        let b = d[p];
        p += 1;
        if from == 0 || b != 0xf2 {
            o.push(b);
            c = c << 8 | b as u32;
            continue;
        }
        let mut n = 0usize;
        loop {
            let x = *d.get(p).ok_or_else(e)?;
            p += 1;
            n += (x ^ 0x0c) as usize;
            if x != 0xf3 {
                break;
            }
        }
        if n == 0 {
            o.push(0xf2);
            c = c << 8 | 0xf2;
        } else {
            let n = n + min - 1;
            if o.len() + n > size + 65536 {
                return Err(e());
            }
            for i in 0..n {
                let b = o[from + i];
                o.push(b);
            }
            c = u32::from_be_bytes(o[o.len() - 4..].try_into().unwrap());
        }
    }
    if o.len() < size {
        return Err(e());
    }
    o.truncate(size);
    Ok(o)
}
fn bwt(b: &mut [u8], first: usize) -> Result<()> {
    let e = || dat("GRZip");
    let strong = first & 0x4000_0000 != 0;
    let f = first & !0x4000_0000;
    let n = b.len();
    if f > n || !strong && f >= n && n > 0 {
        return Err(e());
    }
    let mut cnt = [0u32; 256];
    let mut t = vec![0u32; n + strong as usize];
    for (i, c) in b.iter().enumerate() {
        let k = if strong && i >= f { i + 1 } else { i };
        t[k] = cnt[*c as usize] << 8 | *c as u32;
        cnt[*c as usize] += 1;
    }
    let mut sum = strong as u32;
    for c in &mut cnt {
        sum += std::mem::replace(c, sum);
    }
    let mut p = if strong { 0 } else { f };
    for x in b.iter_mut().rev() {
        let u = *t.get(p).ok_or_else(e)?;
        *x = u as u8;
        p = ((u >> 8) + cnt[(u & 255) as usize]) as usize;
    }
    Ok(())
}
/// Undoes the sort by contexts of four bytes.
fn st4(b: &mut [u8], first: usize) -> Result<()> {
    let n = b.len();
    const IND: u32 = 0x80_0000;
    if first >= n || n >= IND as usize {
        return if n == 0 { Ok(()) } else { Err(dat("GRZip")) };
    }
    let mut c2 = vec![0u32; 65536];
    let mut flag = vec![false; n + 1];
    let mut t = [0u32; 256];
    b.iter().for_each(|c| t[*c as usize] += 1);
    let (mut sum, mut j) = (0, 0);
    for (i, x) in t.iter_mut().enumerate() {
        sum += *x;
        *x = sum - *x;
        while j < sum {
            c2[(b[j as usize] as usize) << 8 | i] += 1;
            j += 1;
        }
    }
    let mut s = t;
    let mut seen = [u32::MAX; 256];
    let (mut sum, mut j) = (0u32, 0u32);
    for c in &c2 {
        let start = sum;
        sum += c;
        while j < sum {
            let c = b[j as usize] as usize;
            if seen[c] != start {
                seen[c] = start;
                flag[t[c] as usize] = true;
            }
            t[c] += 1;
            j += 1;
        }
    }
    let mut seen = [0u32; 256];
    let mut tab = vec![0u32; n + 1];
    let mut start = 0;
    for i in 0..n {
        let c = b[i] as usize;
        if flag[i] {
            start = i as u32;
        }
        tab[i] = if seen[c] <= start {
            seen[c] = i as u32 + 1;
            s[c]
        } else {
            (seen[c] - 1) | IND
        } | (c as u32) << 24;
        s[c] += 1;
    }
    tab[n] = IND;
    let mut j = first;
    let mut x = tab[j];
    for o in b.iter_mut() {
        let k = (x & (IND - 1)) as usize;
        if k > n {
            return Err(dat("GRZip"));
        }
        if x & IND != 0 {
            j = (tab[k] & (IND - 1)) as usize;
            tab[k] = tab[k].wrapping_add(1);
        } else {
            tab[j] = tab[j].wrapping_add(1);
            j = k;
        }
        x = *tab.get(j).ok_or_else(|| dat("GRZip"))?;
        *o = (x >> 24) as u8;
    }
    Ok(())
}
const WFC: [(usize, i32); 12] = [(1, 114688), (2, 7272), (4, 4240), (8, 2364), (16, 1263), (32, 649), (64, 320), (128, 153), (256, 70), (512, 31), (1024, 14), (2048, 8)];
struct Rng<'a> {
    d: &'a [u8],
    p: usize,
    code: u32,
    range: u32,
}
impl Rng<'_> {
    fn byte(&mut self) -> u32 {
        self.p += 1;
        self.d.get(self.p - 1).copied().unwrap_or(0) as u32
    }
    fn freq(&mut self, t: u32) -> u32 {
        self.range /= t;
        self.code / self.range.max(1)
    }
    fn take(&mut self, f: u32, c: u32) {
        self.code = self.code.wrapping_sub(c.wrapping_mul(self.range));
        self.range = self.range.wrapping_mul(f);
        while self.range < 1 << 24 {
            self.code = self.code << 8 | self.byte();
            self.range <<= 8;
            if self.range == 0 {
                self.range = !0; // only with damaged data
            }
        }
    }
    /// One bit, with the chance of 0 in 2048ths.
    fn bit(&mut self, p: u32) -> bool {
        if self.freq(2048) < p {
            self.take(p, 0);
            false
        } else {
            self.take(2048 - p, p);
            true
        }
    }
}
fn adapt(p: &mut u32, bit: bool, s: u32) {
    if bit { *p -= *p >> s } else { *p += (2048 - *p) >> s }
}
/// Ranks of bytes with runs. `mtf` moves to the front; else weights decide.
fn grz_ari(d: &[u8], size: usize, mtf: bool) -> Result<Vec<u8>> {
    let e = || dat("GRZip");
    const L: usize = 24;
    let mut r = Rng { d, p: 0, code: 0, range: !0 };
    for _ in 0..5 {
        r.code = r.code << 8 | r.byte();
    }
    let mut a = [1u32, 1, 1, 1, 4];
    let mut b = vec![[0u32; 5]; 256];
    let mut c = vec![[0u32; 5]; 1024];
    let (mut l10, mut l11, mut l2) = ([1024u32; 8], [[1024u32; 8]; 8], [[1024u32; 128]; 8]);
    let (mut r0, mut r1, mut r2) = ([[1024u32; L]; 64], vec![[1024u32; L]; 256], [[1024u32; L]; L]);
    let (mut rle, mut x0, mut x1) = (0usize, 0usize, 0usize);
    let mut list: Vec<u16> = (0..=256).collect();
    let mut index: Vec<u16> = (0..=256).collect();
    let mut weight = vec![0i32; 257];
    weight[256] = -1;
    let mut past: Vec<u8> = vec![];
    let mut o: Vec<u8> = Vec::with_capacity(size);
    let mut ch = 0usize;
    loop {
        if r.p > d.len() + 64 {
            return Err(e());
        }
        let (v, u) = (&mut b[ch], &mut c[4 * x0 + (rle & 3)]);
        let total = a[4] + u[4] + v[4];
        let f = r.freq(total);
        let (mut k, mut cum) = (0, 0);
        loop {
            let w = a[k] + u[k] + v[k];
            if f < cum + w {
                r.take(w, cum);
                break;
            }
            cum += w;
            k += 1;
            if k == 4 {
                return Err(e());
            }
        }
        for t in [&mut a, u, v] {
            t[k] += 2;
            t[4] += 2;
        }
        if a[4] > 58 {
            a[4] = 0;
            for i in 0..4 {
                a[i] = (a[i] + 1) >> 1;
                a[4] += a[i];
            }
        }
        for (t, m) in [(&mut b[ch], 62), (&mut c[4 * x0 + (rle & 3)], 204)] {
            if t[4] > m {
                t[4] = 0;
                for i in 0..4 {
                    t[i] >>= 1;
                    t[4] += t[i];
                }
            }
        }
        let mut rank = k;
        if k == 3 {
            let mut g = 0;
            while g != 6 {
                let bit = r.bit((l10[g] + l11[x1][g]) >> 1);
                adapt(&mut l10[g], bit, 4);
                adapt(&mut l11[x1][g], bit, 6);
                if !bit {
                    break;
                }
                g += 1;
            }
            x1 = g;
            let mut n = 1usize;
            for _ in 0..=g {
                let bit = r.bit(l2[g][n]);
                adapt(&mut l2[g][n], bit, 7);
                n = n << 1 | bit as usize;
            }
            let pos = n - (2 << g);
            if g == 6 && pos == 127 {
                break;
            }
            rank = [3, 5, 9, 17, 33, 65, 129][g] + pos;
        }
        let i = (rank + 1) & 255;
        ch = list[i] as usize;
        if mtf {
            list.copy_within(0..i, 1);
            list[0] = ch as u16;
        } else {
            weight[ch] = weight[ch].wrapping_add(131072);
            for j in (1..=index[ch] as usize).rev() {
                list[j] = list[j - 1];
                index[list[j] as usize] = j as u16;
            }
            list[0] = ch as u16;
            index[ch] = 0;
            let n = past.len();
            past.push(ch as u8);
            for (back, w) in WFC {
                if n < back {
                    break;
                }
                let x = past[n - back] as usize;
                weight[x] = weight[x].wrapping_sub(w);
                if x != ch {
                    let mut j = index[x] as usize;
                    while j < 255 && weight[list[j + 1] as usize] > weight[x] {
                        list[j] = list[j + 1];
                        index[list[j] as usize] = j as u16;
                        j += 1;
                    }
                    list[j] = x as u16;
                    index[x] = j as u16;
                }
            }
        }
        let k = (i.wrapping_sub(1) & 255).min(3);
        x0 = (x0 << 2 | k) & 255;
        let mut n = 0;
        loop {
            let (v, u) = (&mut r0[rle + 16 * k][n], &mut r1[ch][n]);
            let bit = r.bit((*v + *u) >> 1);
            adapt(v, bit, 6);
            adapt(u, bit, 3);
            if !bit {
                break;
            }
            n += 1;
            if n == L - 1 {
                return Err(e());
            }
        }
        rle = (rle << 1 | (n >= 2) as usize) & 15;
        let mut run = 0usize;
        for i in 0..n {
            let bit = r.bit(r2[n][i]);
            adapt(&mut r2[n][i], bit, 6);
            run = run << 1 | bit as usize;
        }
        run += 1 << n;
        if o.len() + run > size + 32768 {
            return Err(e());
        }
        o.resize(o.len() + run, ch as u8);
    }
    Ok(o)
}

// --------------------------------------------------------------------- TTA

/// Sound as TTA 2 predicts it.
pub fn tta(mut r: ByteIn) -> Rd {
    let mut st: Option<(usize, bool, bool, usize, usize)> = None;
    Pull::new(move |o| {
        let e = || dat("TTA");
        let Some((level, float, raw, ch, w)) = st else {
            let h = take(&mut r, 4)?;
            let w = (h[3] as usize).div_ceil(8);
            let float = h[1] & 1 != 0;
            if h[0] > 3 || h[1] > 3 || h[0] > 0 && (h[2] == 0 || w == 0 || float && w != 4 || !float && w >= 4) {
                return Err(e());
            }
            st = Some((h[0] as usize, float, h[1] > 1, h[2] as usize, w));
            if h[0] > 0 {
                let n = word(&mut r)? as usize;
                *o = take(&mut r, n)?;
            }
            return Ok(true);
        };
        if level == 0 {
            *o = read_chunk(&mut r, 1 << 16)?;
            return Ok(!o.is_empty());
        }
        let Some(n) = next(&mut r)? else { return Ok(false) };
        let n = n as usize;
        if n > 1 << 28 {
            return Err(e());
        }
        let len = n / (ch * w);
        let lanes = ch << float as u32;
        let mut bits = vec![];
        if !raw {
            let z = word(&mut r)? as usize;
            if z == 0 {
                *o = take(&mut r, n)?;
                return Ok(true);
            }
            if z > 1 << 28 {
                return Err(e());
            }
            bits = take(&mut r, z)?;
        }
        check_mem((lanes * len * 4) as u64)?;
        let mut pos = 0usize;
        let mut d: Vec<Vec<i32>> = vec![];
        for _ in 0..lanes {
            let mut v = if raw { take(&mut r, len * 4)?.chunks(4).map(|c| at4(c, 0) as i32).collect() } else { tta_frame(&bits, &mut pos, len)? };
            tta_filters(&mut v, level, w);
            d.push(v);
        }
        o.reserve(n);
        if float {
            for i in 0..len {
                for c in 0..ch {
                    let (hi, lo) = (d[c][i] as u32, d[c + ch][i]);
                    let low = lo.wrapping_abs().wrapping_sub(1) as u32;
                    let x = hi.wrapping_add(0x3f80) << 16 | (low as u16).reverse_bits() as u32 | lo as u32 & 0x8000_0000;
                    o.extend(x.to_le_bytes());
                }
            }
        } else {
            let mut x = vec![0i32; ch];
            for i in 0..len {
                for (c, x) in x.iter_mut().enumerate() {
                    *x = d[c][i];
                }
                // Channels were stored as differences.
                if ch > 1 {
                    x[ch - 1] = x[ch - 1].wrapping_add(x[ch - 2] / 2);
                    for c in (0..ch - 1).rev() {
                        x[c] = x[c + 1].wrapping_sub(x[c]);
                    }
                }
                for x in &x {
                    let x = if w == 1 { x.wrapping_add(0x80) } else { *x };
                    o.extend(&x.to_le_bytes()[..w]);
                }
            }
        }
        let rest = take(&mut r, n % (ch * w))?;
        o.extend(rest);
        Ok(true)
    })
}
fn tta_frame(b: &[u8], p: &mut usize, len: usize) -> Result<Vec<i32>> {
    let e = || dat("TTA");
    let bit = |p: usize| b.get(p / 8).map(|x| x >> (p % 8) & 1).ok_or_else(e);
    let num = |p: &mut usize, n: u32| -> Result<u32> {
        let mut v = 0;
        for i in 0..n {
            v |= (bit(*p)? as u32) << i;
            *p += 1;
        }
        Ok(v)
    };
    let shift = |k: usize| 1u32 << k.min(31);
    let (mut k0, mut k1) = (10usize, 10usize);
    let (mut s0, mut s1) = (shift(k0 + 4), shift(k1 + 4));
    let mut out = Vec::with_capacity(len.min(b.len() * 8));
    for _ in 0..len {
        let mut u = 0u32;
        while bit(*p)? != 0 {
            u += 1;
            *p += 1;
        }
        *p += 1;
        if u == 50 {
            u = num(p, 32)?;
        }
        let deep = u != 0;
        let k = if deep { k1 } else { k0 } as u32;
        let u = u.saturating_sub(deep as u32);
        let mut v = if k > 0 { u.wrapping_shl(k).wrapping_add(num(p, k.min(32))?) } else { u };
        let adapt = |s: &mut u32, k: &mut usize, v: u32| {
            *s = s.wrapping_add(v).wrapping_sub(*s >> 4);
            if *k > 0 && *s < shift(*k + 4) {
                *k -= 1;
            } else if *s > shift(*k + 5) && *k < 31 {
                *k += 1;
            }
        };
        if deep {
            adapt(&mut s1, &mut k1, v);
            v = v.wrapping_add(shift(k0));
        }
        adapt(&mut s0, &mut k0, v);
        let v = v as i32;
        out.push(if v & 1 != 0 { v.wrapping_add(1) >> 1 } else { v.wrapping_neg() >> 1 });
    }
    Ok(out)
}
fn tta_filters(d: &mut [i32], level: usize, w: usize) {
    // order, shift, plain
    const SET: [[[(usize, u32, bool); 4]; 3]; 3] = {
        const N: (usize, u32, bool) = (0, 1, false);
        [
            [[(8, 10, false), (8, 9, false), (8, 10, false), (8, 12, true)], [(8, 10, false), (8, 11, false), (8, 10, false), (16, 12, true)], [(8, 10, false), (8, 11, false), (8, 10, false), (32, 12, true)]],
            [[N, N, N, N], [(16, 10, true), (16, 9, true), (16, 10, true), N], [(32, 11, true), (32, 11, true), (32, 11, true), N]],
            [[N, N, N, N], [N, N, N, N], [N, (16, 9, true), (16, 10, true), N]],
        ]
    };
    struct F {
        n: usize,
        shift: u32,
        plain: bool,
        q: [i32; 32],
        x: [i32; 33],
        l: [i32; 33],
    }
    let mut f: Vec<F> = (0..3).rev().map(|i| SET[i][level - 1][w - 1]).filter(|s| s.0 > 0).map(|s| F { n: s.0, shift: s.1, plain: s.2, q: [0; 32], x: [0; 33], l: [0; 33] }).collect();
    let mut last = 0i32;
    for v in d {
        for f in &mut f {
            let n = f.n;
            let sum = (0..n).fold(1i32 << (f.shift - 1), |a, i| a.wrapping_add(f.l[i].wrapping_mul(f.q[i])));
            let out = v.wrapping_add(sum >> f.shift);
            f.l[n] = out;
            if !f.plain {
                for i in 0..3 {
                    f.l[n - 1 - i] = f.l[n - i].wrapping_sub(f.l[n - 1 - i]);
                }
            }
            let s = -v.signum();
            for i in 0..n {
                f.q[i] = f.q[i].wrapping_add(f.x[i].wrapping_mul(s));
            }
            f.x[n] = ((f.l[n] >> 28) & 8) - 4;
            f.x[n - 1] = ((f.l[n - 1] >> 29) & 4) - 2;
            f.x[n - 2] = ((f.l[n - 2] >> 29) & 4) - 2;
            f.x[n - 3] = ((f.l[n - 3] >> 30) & 2) - 1;
            f.x.copy_within(1..=n, 0);
            f.l.copy_within(1..=n, 0);
            *v = out;
        }
        *v = v.wrapping_add(match w {
            4 => last,
            1 => ((((last as i64) << 4) - last as i64) >> 4) as i32,
            _ => ((((last as i64) << 5) - last as i64) >> 5) as i32,
        });
        last = *v;
    }
}
