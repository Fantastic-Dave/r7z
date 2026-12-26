//! LZ4, LZ5 (v1) and Lizard: one frame layout, three block formats.
use super::lzh::lz4_into;
use crate::error::*;
use crate::io::*;
use std::io::{self, Read, Write};
use xxhash_rust::xxh32::{xxh32, Xxh32};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Lz4,
    Lz5,
    Lizard,
}
use Kind::*;
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Lz4 => "LZ4",
            Lz5 => "LZ5",
            Lizard => "LIZARD",
        }
    }
    pub fn magic(self) -> u32 {
        0x184d2204 + self as u32
    }
    /// How far back a linked block can reach.
    fn dict(self) -> usize {
        [1 << 16, 1 << 22, 1 << 24][self as usize]
    }
    fn max_block(self, id: u8) -> Option<usize> {
        Some(match (self, id) {
            (Lz4, 4..=7) => 1 << (8 + 2 * id),
            (Lz5, 1..=7) => 1 << (14 + 2 * id),
            (Lizard, 1) => 1 << 17,
            (Lizard, 2..=7) => 1 << (14 + 2 * id),
            _ => return None,
        })
    }
}

pub struct FrameDecoder {
    b: ByteIn,
    kind: Kind,
    hist: Vec<u8>,
    at: usize,
    linked: bool,
    bcrc: bool,
    ccrc: bool,
    max: usize,
    sum: Xxh32,
    legacy: bool,
    on: bool,
    any: bool,
}
impl FrameDecoder {
    pub fn new(b: ByteIn, kind: Kind) -> Self {
        FrameDecoder { b, kind, hist: vec![], at: 0, linked: false, bcrc: false, ccrc: false, max: 0, sum: Xxh32::new(0), legacy: false, on: false, any: false }
    }
    fn u32(&mut self) -> io::Result<u32> {
        let mut b = [0; 4];
        self.b.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn err(&self) -> io::Error {
        bad(self.kind.name())
    }
    fn next(&mut self) -> io::Result<bool> {
        loop {
            if !self.on {
                if self.b.at_end()? {
                    return if self.any { Ok(false) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
                }
                let m = self.u32()?;
                if m & 0xfffffff0 == 0x184d2a50 {
                    let n = self.u32()?;
                    self.b.skip(n as u64)?;
                    continue;
                }
                self.hist.clear();
                self.at = 0;
                self.legacy = m == 0x184c2102 && self.kind == Lz4;
                if self.legacy {
                    self.max = 8 << 20;
                    self.linked = false;
                    self.bcrc = false;
                    self.ccrc = false;
                } else {
                    if m != self.kind.magic() {
                        return Err(self.err());
                    }
                    let (f, d) = (self.b.byte()?, self.b.byte()?);
                    self.max = match self.kind.max_block(d >> 4) {
                        Some(m) if f >> 6 == 1 && f & 3 == 0 => m,
                        _ => return Err(Error::Unsupported(format!("{} frame", self.kind.name())).into()),
                    };
                    self.linked = f & 0x20 == 0;
                    self.bcrc = f & 0x10 != 0;
                    self.ccrc = f & 4 != 0;
                    self.sum.reset(0);
                    self.b.skip(if f & 8 != 0 { 9 } else { 1 })?;
                }
                self.on = true;
                self.any = true;
            }
            if self.legacy && self.b.at_end()? {
                return Ok(false);
            }
            let n = self.u32()?;
            if self.legacy && (n == 0x184c2102 || n == 0x184d2204) {
                self.b.pos -= 4;
                self.on = false;
                continue;
            }
            if n == 0 {
                if self.ccrc && self.u32()? != self.sum.digest() && !cfg!(r7z_fuzz) {
                    return Err(Error::Crc.into());
                }
                self.on = false;
                continue;
            }
            let raw = !self.legacy && n >> 31 == 1;
            let k = (n & 0x7fffffff) as usize;
            if k > self.max + self.max / 200 + 64 {
                return Err(self.err());
            }
            let d = read_chunk(&mut self.b, k)?;
            if d.len() < k {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if self.bcrc && self.u32()? != xxh32(&d, 0) && !cfg!(r7z_fuzz) {
                return Err(Error::Crc.into());
            }
            // Old output goes once there is a window's worth to spare.
            let keep = if self.linked { self.hist.len().min(self.kind.dict()) } else { 0 };
            if keep == 0 || self.hist.len() > 2 * self.kind.dict() + self.max {
                self.hist.drain(..self.hist.len() - keep);
            }
            self.at = self.hist.len();
            if raw {
                self.hist.extend(d);
            } else {
                match self.kind {
                    Lz4 => lz4_into(&d, self.max, &mut self.hist)?,
                    Lz5 => lz5_into(&d, self.max, &mut self.hist)?,
                    Lizard => lizard_into(&d, self.max, &mut self.hist)?,
                }
            }
            if self.ccrc {
                self.sum.update(&self.hist[self.at..]);
            }
            if self.hist.len() > self.at {
                return Ok(true);
            }
        }
    }
}
impl Read for FrameDecoder {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        if o.is_empty() || self.at == self.hist.len() && !self.next()? {
            return Ok(0);
        }
        let n = o.len().min(self.hist.len() - self.at);
        o[..n].copy_from_slice(&self.hist[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Appends `n` bytes from `d` back.
pub fn repeat(o: &mut Vec<u8>, d: usize, n: usize) {
    let s = o.len() - d;
    if d >= n {
        o.extend_from_within(s..s + n);
    } else {
        // Doubling the distance keeps every copy non-overlapping.
        let mut left = n;
        while left > 0 {
            let k = left.min(o.len() - s);
            o.extend_from_within(s..s + k);
            left -= k;
        }
    }
}
fn cur<'a>(b: &'a [u8], i: &mut usize, n: usize, e: &dyn Fn() -> Error) -> Result<&'a [u8]> {
    let s = b.get(*i..i.saturating_add(n)).ok_or_else(e)?;
    *i += n;
    Ok(s)
}
fn lz5_into(b: &[u8], max: usize, o: &mut Vec<u8>) -> Result<()> {
    let e = || Error::Data("LZ5".into());
    let lim = o.len() + max;
    let (mut i, mut last) = (0, 1usize);
    while i < b.len() {
        let t = cur(b, &mut i, 1, &e)?[0] as usize;
        let ext = |i: &mut usize, mut n: usize, m: usize| -> Result<usize> {
            if n == m {
                loop {
                    let v = cur(b, i, 1, &e)?[0];
                    n += v as usize;
                    if v != 255 {
                        break;
                    }
                }
            }
            Ok(n)
        };
        let n = if t >> 6 != 0 { ext(&mut i, t >> 3 & 3, 3)? } else { ext(&mut i, t >> 3 & 7, 7)? };
        o.extend_from_slice(cur(b, &mut i, n, &e)?);
        if o.len() > lim {
            return Err(e());
        }
        if i >= b.len() {
            break;
        }
        last = if t >> 7 != 0 {
            cur(b, &mut i, 1, &e)?[0] as usize | (t >> 5 & 3) << 8
        } else {
            match t >> 5 {
                0 | 1 => le16(cur(b, &mut i, 2, &e)?, 0) as usize,
                2 => {
                    let v = cur(b, &mut i, 3, &e)?;
                    v[0] as usize | (v[1] as usize) << 8 | (v[2] as usize) << 16
                }
                _ => last,
            }
        };
        let n = ext(&mut i, t & 7, 7)? + 3;
        if last == 0 || last > o.len() || o.len() + n > lim {
            return Err(e());
        }
        repeat(o, last, n);
    }
    Ok(())
}

// ---------------------------------------------------------------- Lizard

fn le24(b: &[u8]) -> usize {
    b[0] as usize | (b[1] as usize) << 8 | (b[2] as usize) << 16
}
fn lizard_into(b: &[u8], max: usize, o: &mut Vec<u8>) -> Result<()> {
    let e = || Error::Data("LIZARD".into());
    let lim = o.len() + max;
    let mut i = 0;
    let level = cur(b, &mut i, 1, &e)?[0];
    if !(10..=49).contains(&level) {
        return Err(e());
    }
    // Levels 10-19 and 30-39 use LZ4 codewords, the others LIZv1.
    let lz4 = matches!(level / 10, 1 | 3);
    while i < b.len() {
        let f = b[i];
        i += 1;
        if f == 0x80 {
            let n = le24(cur(b, &mut i, 3, &e)?);
            o.extend_from_slice(cur(b, &mut i, n, &e)?);
            if o.len() > lim {
                return Err(e());
            }
            continue;
        }
        if f & 0xf0 != 0 {
            return Err(e());
        }
        let n = le24(cur(b, &mut i, 3, &e)?);
        cur(b, &mut i, n, &e)?;
        let mut stream = |bit: u8| -> Result<std::borrow::Cow<[u8]>> {
            let n = le24(cur(b, &mut i, 3, &e)?);
            if f & bit == 0 {
                return Ok(cur(b, &mut i, n, &e)?.into());
            }
            let k = le24(cur(b, &mut i, 3, &e)?);
            if n > 1 << 17 {
                return Err(e());
            }
            Ok(huf(cur(b, &mut i, k, &e)?, n).ok_or_else(e)?.into())
        };
        let (o16, o24, flags, lits) = (stream(4)?, stream(8)?, stream(2)?, stream(1)?);
        let (mut p16, mut p24, mut l, mut last) = (0, 0, 0, 0usize);
        let long = |l: &mut usize| -> Result<usize> {
            Ok(match cur(&lits, l, 1, &e)?[0] {
                254 => le16(cur(&lits, l, 2, &e)?, 0) as usize,
                255 => le24(cur(&lits, l, 3, &e)?),
                v => v as usize,
            })
        };
        for &t in &flags[..] {
            let t = t as usize;
            let n;
            if lz4 {
                let mut k = t & 15;
                if k == 15 {
                    k += long(&mut l)?;
                }
                o.extend_from_slice(cur(&lits, &mut l, k, &e)?);
                last = le16(cur(&lits, &mut l, 2, &e)?, 0) as usize;
                n = 4 + if t >> 4 == 15 { 15 + long(&mut l)? } else { t >> 4 };
            } else if t >= 32 {
                let mut k = t & 7;
                if k == 7 {
                    k += long(&mut l)?;
                }
                o.extend_from_slice(cur(&lits, &mut l, k, &e)?);
                if t < 128 && p16 + 2 <= o16.len() {
                    last = le16(&o16, p16) as usize;
                    p16 += 2;
                }
                n = if t >> 3 & 15 == 15 { 15 + long(&mut l)? } else { t >> 3 & 15 };
            } else {
                n = 16 + if t == 31 { 31 + long(&mut l)? } else { t };
                last = le24(cur(&o24, &mut p24, 3, &e)?);
            }
            if o.len() + n > lim || n > 0 && (last == 0 || last > o.len()) {
                return Err(e());
            }
            if n > 0 {
                repeat(o, last, n);
            }
        }
        o.extend_from_slice(&lits[l..]);
        if o.len() > lim {
            return Err(e());
        }
    }
    Ok(())
}
/// Bits read from the end of a buffer towards its start, as in Zstandard.
struct Back<'a> {
    b: &'a [u8],
    left: isize,
}
impl<'a> Back<'a> {
    fn new(b: &'a [u8]) -> Option<Self> {
        let l = *b.last()?;
        (l != 0).then(|| Back { b, left: b.len() as isize * 8 - l.leading_zeros() as isize - 1 })
    }
    /// The next `n` (<= 16) bits; zeros beyond the start.
    fn peek(&self, n: u32) -> usize {
        let lo = self.left - n as isize;
        let at = lo.max(0);
        let mut v = 0u32;
        for k in 0..4 {
            v |= (*self.b.get((at / 8) as usize + k).unwrap_or(&0) as u32) << (8 * k);
        }
        v >>= at % 8;
        let have = (self.left - at).clamp(0, 16) as u32;
        ((v as usize) & ((1 << have) - 1)) << (n - have.min(n))
    }
    fn take(&mut self, n: u32) -> usize {
        let v = self.peek(n);
        self.left -= n as isize;
        v
    }
}
/// The Huffman coding of zstd blocks with four streams.
fn huf(b: &[u8], n: usize) -> Option<Vec<u8>> {
    if n == 0 || b.is_empty() || b.len() > n {
        return None;
    }
    if b.len() == n {
        return Some(b.to_vec());
    }
    if b.len() == 1 {
        return Some(vec![b[0]; n]);
    }
    let h = b[0] as usize;
    let mut w: Vec<u8> = Vec::with_capacity(256);
    let mut i = 1;
    if h >= 128 {
        let c = h - 127;
        let v = b.get(1..1 + c.div_ceil(2))?;
        i += v.len();
        w.extend((0..c).map(|k| if k & 1 == 0 { v[k / 2] >> 4 } else { v[k / 2] & 15 }));
    } else {
        fse_weights(b.get(1..1 + h)?, &mut w)?;
        i += h;
    }
    let sum: u32 = w.iter().map(|&x| if x > 0 { 1u32.checked_shl(x as u32 - 1).unwrap_or(1 << 20) } else { 0 }).sum();
    if sum == 0 || w.len() > 255 {
        return None;
    }
    let bits = 32 - sum.leading_zeros();
    let rest = (1u32 << bits) - sum;
    if bits > 12 || !rest.is_power_of_two() {
        return None;
    }
    w.push(rest.trailing_zeros() as u8 + 1);
    let mut t = Vec::with_capacity(1 << bits);
    for x in 1..=bits as u8 {
        for (s, _) in w.iter().enumerate().filter(|v| *v.1 == x) {
            t.resize(t.len() + (1 << (x - 1)), (s as u8, bits as u8 + 1 - x));
        }
    }
    if t.len() != 1 << bits {
        return None;
    }
    let b = &b[i..];
    if b.len() < 10 {
        return None;
    }
    let mut ends = [0; 4];
    let mut p = 6;
    for k in 0..3 {
        p += le16(b, k * 2) as usize;
        ends[k] = p;
    }
    ends[3] = b.len();
    let seg = n.div_ceil(4);
    let mut out = Vec::with_capacity(n);
    let mut s = 6;
    for (k, e) in ends.into_iter().enumerate() {
        let mut r = Back::new(b.get(s..e)?)?;
        s = e;
        for _ in 0..if k < 3 { seg } else { n.checked_sub(3 * seg)? } {
            let (c, l) = t[r.peek(bits)];
            r.left -= l as isize;
            out.push(c);
        }
        if r.left != 0 {
            return None;
        }
    }
    Some(out)
}
fn fse_weights(b: &[u8], w: &mut Vec<u8>) -> Option<()> {
    // Probabilities, least significant bit first.
    let mut pos = 0usize;
    let get = |pos: usize, n: u32| -> u32 {
        let mut v = 0u32;
        for k in 0..4 {
            v |= (*b.get(pos / 8 + k).unwrap_or(&0) as u32) << (8 * k);
        }
        v >> (pos % 8) & ((1 << n) - 1)
    };
    let log = get(0, 4) + 5;
    pos += 4;
    if log > 6 {
        return None;
    }
    let size = 1usize << log;
    let mut left = size as i32 + 1;
    let mut p: Vec<i32> = Vec::new();
    while left > 1 {
        if p.len() > 15 || pos > b.len() * 8 {
            return None;
        }
        let nb = 32 - (left as u32).leading_zeros();
        let max = (1u32 << nb) - 1 - left as u32;
        let v = get(pos, nb);
        let low = v & ((1 << (nb - 1)) - 1);
        let v = if low < max {
            pos += nb as usize - 1;
            low
        } else {
            pos += nb as usize;
            if v >= 1 << (nb - 1) { v - max } else { v }
        };
        let c = v as i32 - 1;
        left -= c.abs();
        p.push(c);
        if c == 0 {
            loop {
                let r = get(pos, 2);
                pos += 2;
                for _ in 0..r {
                    p.push(0);
                }
                if r < 3 {
                    break;
                }
                if p.len() > 64 {
                    return None;
                }
            }
        }
    }
    if left != 1 {
        return None;
    }
    let body = b.get(pos.div_ceil(8)..)?;
    let mut sym = vec![0u8; size];
    let mut hi = size;
    let mut next: Vec<u32> = Vec::with_capacity(p.len());
    for (s, &c) in p.iter().enumerate() {
        if c == -1 {
            hi = hi.checked_sub(1)?;
            sym[hi] = s as u8;
        }
        next.push(c.unsigned_abs());
    }
    let (step, mut at) = ((size >> 1) + (size >> 3) + 3, 0);
    for (s, &c) in p.iter().enumerate() {
        for _ in 0..c.max(0) {
            sym[at] = s as u8;
            loop {
                at = (at + step) & (size - 1);
                if at < hi {
                    break;
                }
                if hi == 0 {
                    return None;
                }
            }
        }
    }
    let table: Vec<(u8, u32, usize)> = sym
        .iter()
        .map(|&s| {
            let x = next[s as usize];
            next[s as usize] += 1;
            let nb = log - x.max(1).ilog2();
            (s, nb, ((x as usize) << nb) - size)
        })
        .collect();
    let mut r = Back::new(body)?;
    let mut st = [r.take(log), r.take(log)];
    if r.left < 0 {
        return None;
    }
    loop {
        for k in 0..2 {
            let (s, nb, base) = table[st[k]];
            w.push(s);
            if w.len() > 254 {
                return None;
            }
            if r.left < nb as isize {
                w.push(table[st[1 - k]].0);
                return Some(());
            }
            st[k] = base + r.take(nb);
        }
    }
}

// -------------------------------------------------------------- encoding

struct Seq {
    lits: usize,
    len: usize,
    dist: usize,
}
/// Hash chain search with one step of lazy matching. The last `tail` bytes
/// stay literals; Lizard's decoder needs distances of at least 8.
fn parse(b: &[u8], min_dist: usize, max_dist: usize, tail: usize, depth: u32) -> Vec<Seq> {
    let mut out = Vec::new();
    if b.len() < tail + 8 {
        return out;
    }
    let end = b.len() - tail;
    let bits = (usize::BITS - b.len().leading_zeros()).clamp(12, 18);
    let mut head = vec![0u32; 1 << bits];
    let mut prev = vec![0u32; if depth > 1 { b.len() } else { 0 }];
    let hash = |i: usize| (le32(b, i).wrapping_mul(2654435761) >> (32 - bits)) as usize;
    let cost = |d: usize| if max_dist <= 1 << 16 { 0 } else { (d >= 1 << 10) as usize + (d >= 1 << 16) as usize };
    let same = |a: usize, i: usize| {
        let mut n = 0;
        while i + n + 8 <= end {
            let x = le64(b, a + n) ^ le64(b, i + n);
            if x != 0 {
                return n + x.trailing_zeros() as usize / 8;
            }
            n += 8;
        }
        while i + n < end && b[a + n] == b[i + n] {
            n += 1;
        }
        n
    };
    // Positions are stored plus one, 0 meaning none.
    let mut ins = 0;
    let mut find = |i: usize, floor: usize| -> (usize, usize) {
        while ins < i {
            let h = hash(ins);
            if depth > 1 {
                prev[ins] = head[h];
            }
            head[h] = ins as u32 + 1;
            ins += 1;
        }
        let mut best = (floor, 0);
        let mut c = head[hash(i)] as usize;
        for _ in 0..depth {
            if c == 0 || i + 1 - c > max_dist {
                break;
            }
            let a = c - 1;
            if i - a >= min_dist && i + best.0 < end && b[a + best.0] == b[i + best.0] {
                let n = same(a, i);
                if n >= 4 && n > best.0 + cost(i - a).saturating_sub(cost(best.1)) {
                    best = (n, i - a);
                }
            }
            if depth == 1 {
                break;
            }
            c = prev[a] as usize;
        }
        best
    };
    let (mut i, mut from) = (0, 0);
    while i + 4 <= end {
        let mut m = find(i, 0);
        if m.1 == 0 {
            // Speed up through data that does not compress.
            i += 1 + if depth <= 4 { (i - from) >> 6 } else { (i - from) >> 10 };
            continue;
        }
        while depth > 4 && i + 5 <= end && m.0 < 64 {
            let n = find(i + 1, m.0);
            if n.1 == 0 {
                break;
            }
            m = n;
            i += 1;
        }
        // Extend backwards over pending literals.
        while i > from && i > m.1 && b[i - 1] == b[i - 1 - m.1] {
            i -= 1;
            m.0 += 1;
        }
        out.push(Seq { lits: i - from, len: m.0, dist: m.1 });
        i += m.0;
        from = i;
    }
    out
}
fn run255(o: &mut Vec<u8>, mut n: usize) {
    while n >= 255 {
        o.push(255);
        n -= 255;
    }
    o.push(n as u8);
}
pub(crate) fn block(kind: Kind, b: &[u8], depth: u32) -> Vec<u8> {
    let mut o = Vec::with_capacity(b.len() / 2);
    let mut at = 0;
    match kind {
        Lz4 => {
            for s in parse(b, 1, 65535, 12, depth) {
                let m = s.len - 4;
                o.push((s.lits.min(15) << 4 | m.min(15)) as u8);
                if s.lits >= 15 {
                    run255(&mut o, s.lits - 15);
                }
                o.extend_from_slice(&b[at..at + s.lits]);
                at += s.lits + s.len;
                o.extend_from_slice(&(s.dist as u16).to_le_bytes());
                if m >= 15 {
                    run255(&mut o, m - 15);
                }
            }
            let n = b.len() - at;
            o.push((n.min(15) << 4) as u8);
            if n >= 15 {
                run255(&mut o, n - 15);
            }
            o.extend_from_slice(&b[at..]);
        }
        Lz5 => {
            let mut last = 0;
            for s in parse(b, 1, (1 << 22) - 1, 16, depth) {
                let (d, m) = (s.dist, s.len - 3);
                let (top, cap, ob) = if d == last {
                    (0x60, 3, 0)
                } else if d < 1 << 10 {
                    (0x80 | d >> 8 << 5, 3, 1)
                } else if d < 1 << 16 {
                    (0, 7, 2)
                } else {
                    (0x40, 3, 3)
                };
                last = d;
                o.push((top | s.lits.min(cap) << 3 | m.min(7)) as u8);
                if s.lits >= cap {
                    run255(&mut o, s.lits - cap);
                }
                o.extend_from_slice(&b[at..at + s.lits]);
                at += s.lits + s.len;
                o.extend_from_slice(&d.to_le_bytes()[..ob]);
                if m >= 7 {
                    run255(&mut o, m - 7);
                }
            }
            let n = b.len() - at;
            o.push((n.min(7) << 3) as u8);
            if n >= 7 {
                run255(&mut o, n - 7);
            }
            o.extend_from_slice(&b[at..]);
        }
        Lizard => {
            o.push(10);
            let put = |o: &mut Vec<u8>, n: usize| o.extend_from_slice(&n.to_le_bytes()[..3]);
            for p in b.chunks(1 << 17) {
                let seqs = parse(p, 8, 65535, 40, depth);
                let (mut f, mut l) = (Vec::with_capacity(seqs.len()), Vec::with_capacity(p.len() / 2));
                let long = |l: &mut Vec<u8>, n: usize| match n {
                    0..=253 => l.push(n as u8),
                    254..=0xffff => {
                        l.push(254);
                        l.extend_from_slice(&n.to_le_bytes()[..2]);
                    }
                    _ => {
                        l.push(255);
                        l.extend_from_slice(&n.to_le_bytes()[..3]);
                    }
                };
                let mut at = 0;
                for s in seqs {
                    let m = s.len - 4;
                    f.push((s.lits.min(15) | m.min(15) << 4) as u8);
                    if s.lits >= 15 {
                        long(&mut l, s.lits - 15);
                    }
                    l.extend_from_slice(&p[at..at + s.lits]);
                    at += s.lits + s.len;
                    l.extend_from_slice(&(s.dist as u16).to_le_bytes());
                    if m >= 15 {
                        long(&mut l, m - 15);
                    }
                }
                l.extend_from_slice(&p[at..]);
                if f.is_empty() || f.len() + l.len() + 16 >= p.len() || f.len().max(l.len()) >= 1 << 17 {
                    o.push(0x80);
                    put(&mut o, p.len());
                    o.extend_from_slice(p);
                } else {
                    o.extend_from_slice(&[0; 10]);
                    put(&mut o, f.len());
                    o.extend(f);
                    put(&mut o, l.len());
                    o.extend(l);
                }
            }
        }
    }
    o
}
struct Sum<'a> {
    r: &'a mut dyn Read,
    h: Xxh32,
}
impl Read for Sum<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.h.update(&b[..n]);
        Ok(n)
    }
}
/// One frame of independent 4 MB blocks.
pub fn encode(kind: Kind, level: u32, threads: usize, src: &mut dyn Read, w: &mut dyn Write) -> Result<()> {
    let depth = match level {
        0..=1 => 1,
        2..=3 => 4,
        4..=5 => 16,
        6..=7 => 64,
        8..=9 => 256,
        _ => 1024,
    };
    let bd = if kind == Lz4 { 0x70 } else { 0x40 };
    w.write_all(&kind.magic().to_le_bytes())?;
    let h = [0x64, bd];
    w.write_all(&h)?;
    w.write_all(&[(xxh32(&h, 0) >> 8) as u8])?;
    let mut s = Sum { r: src, h: Xxh32::new(0) };
    let f = move |b: Vec<u8>| -> Result<Vec<u8>> {
        let c = block(kind, &b, depth);
        let (n, c) = if c.len() < b.len() { (c.len() as u32, c) } else { (b.len() as u32 | 1 << 31, b) };
        let mut o = Vec::with_capacity(c.len() + 4);
        o.extend_from_slice(&n.to_le_bytes());
        o.extend(c);
        Ok(o)
    };
    super::par::ordered(threads, &mut s, 4 << 20, f, w)?;
    w.write_all(&[0; 4])?;
    w.write_all(&s.h.digest().to_le_bytes())?;
    Ok(())
}
