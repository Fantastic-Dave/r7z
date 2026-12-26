//! Codecs of Blizzard's MPQ archives and of a few games: PKWARE's data
//! compression library, Storm's Huffman and sound codecs, Snappy, Doboz and
//! the LZSS of Fallout. All work on small blocks held in memory.
//!
//! Huffman and ADPCM follow StormLib (Ladislav Zezula, MIT); PKWARE's follows
//! the description in zlib's blast.c (Mark Adler).
use crate::error::*;
use crate::io::*;

fn bad(what: &str) -> Error {
    Error::Data(what.into())
}
struct Bits<'a> {
    b: &'a [u8],
    at: usize,
    v: u32,
    n: u32,
}
impl<'a> Bits<'a> {
    fn new(b: &'a [u8]) -> Self {
        Bits { b, at: 0, v: 0, n: 0 }
    }
    fn get(&mut self, k: u32) -> Result<u32> {
        while self.n < k {
            self.v |= (*self.b.get(self.at).ok_or_else(|| bad("a block ends early"))? as u32) << self.n;
            self.at += 1;
            self.n += 8;
        }
        let r = self.v & ((1 << k) - 1);
        self.v >>= k;
        self.n -= k;
        Ok(r)
    }
}

// ------------------------------------------------------------------ PKWARE

/// Code lengths, packed: repeat count - 1 in the high half, length in the low.
struct Code {
    count: [u16; 16],
    symbol: Vec<u16>,
}
impl Code {
    fn new(rep: &[u8]) -> Self {
        let l: Vec<u8> = rep.iter().flat_map(|r| std::iter::repeat(r & 15).take((r >> 4) as usize + 1)).collect();
        let mut count = [0; 16];
        for l in &l {
            count[*l as usize] += 1;
        }
        let mut symbol: Vec<u16> = (0..l.len() as u16).collect();
        symbol.sort_by_key(|s| (l[*s as usize], *s));
        Code { count, symbol }
    }
    fn get(&self, b: &mut Bits) -> Result<u32> {
        let (mut code, mut first, mut index) = (0, 0, 0);
        for l in 1..16 {
            code |= b.get(1)? as i32 ^ 1; // sent inverted
            let c = self.count[l] as i32;
            if code < first + c {
                return Ok(self.symbol[(index + code - first) as usize] as u32);
            }
            index += c;
            first = (first + c) << 1;
            code <<= 1;
        }
        Err(bad("PKWARE"))
    }
}
struct Codes {
    lit: Code,
    len: Code,
    dist: Code,
}
fn codes() -> &'static Codes {
    static C: std::sync::OnceLock<Codes> = std::sync::OnceLock::new();
    C.get_or_init(|| Codes {
        lit: Code::new(&[
            11, 124, 8, 7, 28, 7, 188, 13, 76, 4, 10, 8, 12, 10, 12, 10, 8, 23, 8, 9, 7, 6, 7, 8, 7, 6, 55, 8, 23, 24, 12, 11, 7, 9, 11, 12, 6, 7, 22, 5, 7, 24, 6, 11, 9, 6, 7, 22, 7, 11, 38, 7, 9, 8, 25, 11, 8, 11, 9, 12, 8, 12, 5, 38, 5, 38, 5, 11, 7, 5, 6, 21, 6, 10,
            53, 8, 7, 24, 10, 27, 44, 253, 253, 253, 252, 252, 252, 13, 12, 45, 12, 45, 12, 61, 12, 45, 44, 173,
        ]),
        len: Code::new(&[2, 35, 36, 53, 38, 23]),
        dist: Code::new(&[2, 20, 53, 230, 247, 151, 248]),
    })
}
pub fn pkware(d: &[u8], size: usize) -> Result<Vec<u8>> {
    const BASE: [u16; 16] = [3, 2, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 40, 72, 136, 264];
    let c = codes();
    let mut b = Bits::new(d);
    let (text, dict) = (b.get(8)?, b.get(8)?);
    if text > 1 || !(4..=6).contains(&dict) {
        return Err(bad("PKWARE"));
    }
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(400)));
    while o.len() < size {
        if b.get(1)? == 0 {
            o.push(if text == 1 { c.lit.get(&mut b)? } else { b.get(8)? } as u8);
            continue;
        }
        let s = c.len.get(&mut b)? as usize;
        let len = BASE[s] as usize + b.get(s.saturating_sub(7) as u32)? as usize;
        if len == 519 {
            break;
        }
        let low = if len == 2 { 2 } else { dict };
        let dist = ((c.dist.get(&mut b)? << low) + b.get(low)? + 1) as usize;
        if dist > o.len() {
            return Err(bad("PKWARE"));
        }
        for _ in 0..len.min(size - o.len()) {
            o.push(o[o.len() - dist]);
        }
    }
    Ok(o)
}

// ------------------------------------------------------------ Storm Huffman

/// Weights the trees start with, for nine kinds of data.
static WEIGHTS: &[u8; 9 * 256] = include_bytes!("mpq_huff.bin");
const NONE: u16 = u16::MAX;
/// The list's own ends, as if it were an item.
const HEAD: usize = 0;
#[derive(Clone, Copy)]
struct Item {
    next: u16,
    prev: u16,
    value: u16,
    weight: u32,
    parent: u16,
    low: u16,
}
/// An adaptive tree whose items also form a list by falling weight.
struct Tree {
    t: Vec<Item>,
    by: [u16; 258],
}
impl Tree {
    fn new(kind: usize) -> Result<Self> {
        let w = WEIGHTS.chunks(256).nth(kind & 15).ok_or_else(|| bad("Huffman"))?;
        let mut s = Tree { t: Vec::with_capacity(520), by: [NONE; 258] };
        s.t.push(Item { next: 0, prev: 0, value: 0, weight: 0, parent: NONE, low: NONE });
        let mut max = 0;
        for (i, w) in w.iter().enumerate().filter(|w| *w.1 != 0) {
            let n = s.create(i as u16, *w as u32, HEAD)?;
            s.by[i] = n as u16;
            max = s.place(n, max);
        }
        for v in [256, 257] {
            let last = s.t[HEAD].prev as usize;
            s.by[v] = s.create(v as u16, 1, last)? as u16;
        }
        let mut lo = s.t[HEAD].prev as usize;
        while lo != HEAD {
            let hi = s.t[lo].prev as usize;
            if hi == HEAD {
                break;
            }
            let n = s.create(0, s.t[hi].weight + s.t[lo].weight, HEAD)?;
            s.t[lo].parent = n as u16;
            s.t[hi].parent = n as u16;
            s.t[n].low = lo as u16;
            max = s.place(n, max);
            lo = s.t[hi].prev as usize;
        }
        Ok(s)
    }
    /// A new item behind another one.
    fn create(&mut self, value: u16, weight: u32, after: usize) -> Result<usize> {
        if self.t.len() > 0x203 {
            return Err(bad("Huffman"));
        }
        self.t.push(Item { next: 0, prev: 0, value, weight, parent: NONE, low: NONE });
        let n = self.t.len() - 1;
        self.link(after, n);
        Ok(n)
    }
    fn link(&mut self, a: usize, b: usize) {
        let n = self.t[a].next;
        self.t[b].next = n;
        self.t[b].prev = a as u16;
        self.t[n as usize].prev = b as u16;
        self.t[a].next = b as u16;
    }
    fn unlink(&mut self, a: usize) {
        let Item { next, prev, .. } = self.t[a];
        self.t[prev as usize].next = next;
        self.t[next as usize].prev = prev;
    }
    /// The nearest item before `i` (or it) that weighs as much.
    fn heavier(&self, mut i: usize, w: u32) -> usize {
        while i != HEAD && self.t[i].weight < w {
            i = self.t[i].prev as usize;
        }
        i
    }
    fn place(&mut self, n: usize, max: u32) -> u32 {
        let w = self.t[n].weight;
        if w >= max {
            return w;
        }
        let h = self.heavier(self.t[HEAD].prev as usize, w);
        self.unlink(n);
        self.link(h, n);
        max
    }
    fn grow(&mut self, mut i: usize) {
        loop {
            self.t[i].weight += 1;
            let h = self.heavier(self.t[i].prev as usize, self.t[i].weight);
            let other = self.t[h].next as usize;
            if other != i {
                self.unlink(other);
                self.link(i, other);
                self.unlink(i);
                self.link(h, i);
                let (p, q) = (self.t[i].parent, self.t[other].parent);
                if p == NONE || q == NONE {
                    return;
                }
                let low = self.t[q as usize].low;
                if self.t[p as usize].low == i as u16 {
                    self.t[p as usize].low = other as u16;
                }
                if low == other as u16 {
                    self.t[q as usize].low = i as u16;
                }
                self.t[i].parent = q;
                self.t[other].parent = p;
            }
            let p = self.t[i].parent;
            if p == NONE {
                return;
            }
            i = p as usize;
        }
    }
    /// Splits the lightest item to make room for a byte not seen before.
    fn insert(&mut self, v: u16) -> Result<()> {
        let last = self.t[HEAD].prev as usize;
        let Item { value, weight, .. } = self.t[last];
        let hi = self.create(value, weight, last)?;
        self.t[hi].parent = last as u16;
        self.by[value as usize] = hi as u16;
        let lo = self.create(v, 0, hi)?;
        self.t[lo].parent = last as u16;
        self.t[last].low = lo as u16;
        self.by[v as usize] = lo as u16;
        self.grow(lo);
        Ok(())
    }
}
pub fn huffman(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut b = Bits::new(d);
    let kind = b.get(8)? as usize;
    let mut t = Tree::new(kind)?;
    let mut o = Vec::with_capacity(size.min(d.len() * 8));
    while o.len() < size {
        let mut i = t.t[HEAD].next as usize;
        while t.t[i].low != NONE {
            let lo = t.t[i].low as usize;
            i = if b.get(1)? != 0 { t.t[lo].prev as usize } else { lo };
        }
        let mut v = t.t[i].value;
        if v == 256 {
            break;
        }
        if v == 257 {
            v = b.get(8)? as u16;
            t.insert(v)?;
            if kind != 0 {
                t.grow(t.by[v as usize] as usize);
            }
        }
        o.push(v as u8);
        if kind == 0 {
            t.grow(t.by[v as usize] as usize);
        }
    }
    Ok(o)
}

// ------------------------------------------------------------------- ADPCM

pub fn adpcm(d: &[u8], size: usize, channels: usize) -> Vec<u8> {
    const NEXT: [i8; 32] = [-1, 0, -1, 4, -1, 2, -1, 6, -1, 1, -1, 5, -1, 3, -1, 7, -1, 1, -1, 5, -1, 3, -1, 7, -1, 2, -1, 4, -1, 6, -1, 8];
    const STEP: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707,
        1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
    ];
    let mut o = Vec::with_capacity(size.min(d.len() * 2));
    let shift = *d.get(1).unwrap_or(&0) as u32 & 31;
    let (mut last, mut step) = ([0i32; 2], [44usize; 2]);
    for (c, l) in last.iter_mut().enumerate().take(channels) {
        let Some(s) = d.get(2 + c * 2..4 + c * 2) else { return o };
        *l = i16::from_le_bytes([s[0], s[1]]) as i32;
        o.extend(s);
    }
    let mut c = channels - 1;
    for &e in d.get(2 + channels * 2..).unwrap_or(b"") {
        if o.len() + 2 > size {
            break;
        }
        c = (c + 1) % channels;
        match e {
            0x80 => step[c] = step[c].saturating_sub(1),
            0x81 => {
                step[c] = (step[c] + 8).min(88);
                c = (c + 1) % channels;
                continue;
            }
            _ => {
                let s = STEP[step[c]];
                let diff = (0..6).filter(|b| e >> b & 1 != 0).fold(s >> shift, |d, b| d + (s >> b));
                last[c] = (last[c] + if e & 0x40 != 0 { -diff } else { diff }).clamp(-32768, 32767);
                step[c] = (step[c] as i32 + NEXT[e as usize & 31] as i32).clamp(0, 88) as usize;
            }
        }
        o.extend((last[c] as i16).to_le_bytes());
    }
    o.truncate(size);
    o
}

// -------------------------------------------------------------- small ones

/// Runs of zeros taken out.
pub fn sparse(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let n = d.get(..4).map(|h| be32(h, 0) as usize).filter(|n| *n <= size).ok_or_else(|| bad("Sparse"))?;
    let (mut o, mut d) = (vec![], &d[4..]);
    while let Some((&c, r)) = d.split_first() {
        d = r;
        let left = n - o.len();
        if c & 0x80 != 0 {
            let (a, r) = d.split_at_checked((c & 0x7f) as usize + 1).ok_or_else(|| bad("Sparse"))?;
            o.extend(&a[..a.len().min(left)]);
            d = r;
        } else {
            o.resize(o.len() + ((c & 0x7f) as usize + 3).min(left), 0);
        }
    }
    Ok(o)
}
pub fn snappy(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let e = || bad("Snappy");
    let mut p = 0;
    let byte = |p: &mut usize| {
        *p += 1;
        d.get(*p - 1).map(|b| *b as usize).ok_or_else(e)
    };
    let (mut n, mut s) = (0usize, 0);
    loop {
        let b = byte(&mut p)?;
        n |= (b & 127) << s;
        s += 7;
        if b < 128 {
            break;
        }
        if s > 28 {
            return Err(e());
        }
    }
    if n != size {
        return Err(e());
    }
    // No element makes more than 64 bytes of 2.
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(32)));
    while o.len() < size {
        let t = byte(&mut p)?;
        let (len, dist) = match t & 3 {
            0 => {
                let mut l = t >> 2;
                if l >= 60 {
                    let k = l - 59;
                    l = 0;
                    for i in 0..k {
                        l |= byte(&mut p)? << (8 * i);
                    }
                }
                let a = d.get(p..p.saturating_add(l + 1)).filter(|a| a.len() <= size - o.len()).ok_or_else(e)?;
                o.extend(a);
                p += l + 1;
                continue;
            }
            1 => ((t >> 2 & 7) + 4, (t >> 5) << 8 | byte(&mut p)?),
            2 => ((t >> 2) + 1, byte(&mut p)? | byte(&mut p)? << 8),
            _ => ((t >> 2) + 1, byte(&mut p)? | byte(&mut p)? << 8 | byte(&mut p)? << 16 | byte(&mut p)? << 24),
        };
        if dist == 0 || dist > o.len() || len > size - o.len() {
            return Err(e());
        }
        for _ in 0..len {
            o.push(o[o.len() - dist]);
        }
    }
    Ok(o)
}
/// Doboz, by Attila T. Áfra; written from its format.
pub fn doboz(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let e = || bad("Doboz");
    let a = *d.first().ok_or_else(e)?;
    let k = (a >> 3 & 7) as usize + 1;
    let num = |i: usize| d.get(1 + i * k..1 + i * k + k).map(|b| b.iter().rev().fold(0u64, |n, b| n << 8 | *b as u64)).ok_or_else(e);
    let mut p = 1 + 2 * k;
    if a & 7 != 0 || num(0)? != size as u64 {
        return Err(e());
    }
    if a & 128 != 0 {
        return Ok(d.get(p..p + size).ok_or_else(e)?.to_vec());
    }
    let word = |p: usize| (0..4).fold(0u32, |w, i| w | (*d.get(p + i).unwrap_or(&0) as u32) << (8 * i));
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(260)));
    let mut control = 1;
    while o.len() < size {
        if p >= d.len() {
            return Err(e());
        }
        if control == 1 {
            control = word(p);
            p += 4;
        }
        let m = control & 1 != 0;
        control >>= 1;
        if !m {
            o.push(*d.get(p).ok_or_else(e)?);
            p += 1;
            continue;
        }
        let w = word(p);
        let (n, dist, len) = match w & 7 {
            0 | 4 => (1, (w & 0xff) >> 2, 0),
            1 | 5 => (2, (w & 0xffff) >> 2, 0),
            2 | 6 => (2, (w & 0xffff) >> 6, w >> 2 & 15),
            3 => (3, (w & 0xff_ffff) >> 8, w >> 3 & 31),
            _ => (4, w >> 11, w >> 3 & 255),
        };
        p += n;
        let (dist, len) = (dist as usize, len as usize + 3);
        if dist == 0 || dist > o.len() || len > size - o.len() {
            return Err(e());
        }
        for _ in 0..len {
            o.push(o[o.len() - dist]);
        }
    }
    Ok(o)
}
/// Fallout's LZSS: blocks with their length, negative when stored.
pub fn fallout(d: &[u8], size: usize) -> Result<Vec<u8>> {
    let e = || bad("LZSS");
    let mut o: Vec<u8> = Vec::with_capacity(size.min(d.len().saturating_mul(16)));
    let mut p = 0;
    while o.len() < size {
        let n = d.get(p..p + 2).map(|b| i16::from_be_bytes([b[0], b[1]])).ok_or_else(e)?;
        p += 2;
        let b = d.get(p..p + n.unsigned_abs() as usize).ok_or_else(e)?;
        p += b.len();
        if n == 0 {
            break;
        }
        if n < 0 {
            o.extend(b);
            continue;
        }
        let mut win = [b' '; 4096];
        let mut at = 4078;
        let mut i = 0;
        while i < b.len() {
            let flags = b[i];
            i += 1;
            for bit in 0..8 {
                if i >= b.len() {
                    break;
                }
                if flags >> bit & 1 != 0 {
                    win[at] = b[i];
                    o.push(b[i]);
                    at = (at + 1) & 4095;
                    i += 1;
                    continue;
                }
                let Some(&h) = b.get(i + 1) else { break };
                let from = b[i] as usize | (h as usize & 0xf0) << 4;
                i += 2;
                for k in 0..(h as usize & 15) + 3 {
                    let c = win[(from + k) & 4095];
                    win[at] = c;
                    o.push(c);
                    at = (at + 1) & 4095;
                }
            }
        }
    }
    o.truncate(size);
    Ok(o)
}

#[cfg(test)]
mod tests {
    /// The sample from zlib's blast.c.
    #[test]
    fn pkware() {
        let d = [0x00, 0x04, 0x82, 0x24, 0x25, 0x8f, 0x80, 0x7f];
        assert_eq!(super::pkware(&d, 13).unwrap(), b"AIAIAIAIAIAIA");
    }
    #[test]
    fn small() {
        assert_eq!(super::snappy(&[8, 4, b'a', b'b', 9, 2], 8).unwrap(), b"abababab");
        assert_eq!(super::sparse(&[0, 0, 0, 7, 0x81, 1, 2, 2], 7).unwrap(), [1, 2, 0, 0, 0, 0, 0]);
    }
}
/// The other way: blocks of 16 KB, each stored if that is shorter.
pub fn fallout_pack(d: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(d.len() / 2);
    let mut b = Vec::with_capacity(4096 + 16384);
    for c in d.chunks(16384) {
        // The window starts out as spaces, 18 of them before the data.
        b.clear();
        b.extend([b' '; 18]);
        b.extend(c);
        let mut head = [usize::MAX; 4096];
        let mut prev = vec![usize::MAX; b.len()];
        let mut r = vec![];
        let mut i = 18;
        let mut seen = 0;
        while i < b.len() {
            let f = r.len();
            r.push(0u8);
            for bit in 0..8 {
                if i >= b.len() {
                    break;
                }
                let h = |p: usize| (b[p] as usize ^ (b[p + 1] as usize) << 4 ^ (b[p + 2] as usize) << 7) & 4095;
                while seen < i && seen + 2 < b.len() {
                    prev[seen] = std::mem::replace(&mut head[h(seen)], seen);
                    seen += 1;
                }
                let (mut best, mut from) = (2, 0);
                if i + 2 < b.len() {
                    let mut m = head[h(i)];
                    for _ in 0..64 {
                        if m == usize::MAX || i - m > 4096 - 18 {
                            break;
                        }
                        let l = b[m..].iter().zip(&b[i..]).take(18).take_while(|x| x.0 == x.1).count();
                        if l > best {
                            (best, from) = (l, m);
                        }
                        m = prev[m];
                    }
                }
                if best > 2 {
                    let w = (4078 - 18 + from) & 4095;
                    r.extend([w as u8, (w >> 4) as u8 & 0xf0 | (best - 3) as u8]);
                    i += best;
                } else {
                    r[f] |= 1 << bit;
                    r.push(b[i]);
                    i += 1;
                }
            }
        }
        if r.len() < c.len() {
            o.extend((r.len() as i16).to_be_bytes());
            o.extend(r);
        } else {
            o.extend((-(c.len() as i16)).to_be_bytes());
            o.extend(c);
        }
    }
    o
}
#[cfg(test)]
mod pack_tests {
    use super::*;
    #[test]
    fn fallout_round() {
        let mut x = 1u32;
        for n in [0usize, 1, 2, 3, 17, 18, 19, 5000, 16384, 16385, 70000] {
            for m in [1, 4, 255] {
                let d: Vec<u8> = (0..n).map(|_| { x = x.wrapping_mul(1103515245).wrapping_add(12345); ((x >> 16) as u8 % m).wrapping_add(b' ') }).collect();
                assert_eq!(fallout(&fallout_pack(&d), n).unwrap(), d);
            }
        }
    }
}
