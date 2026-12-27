//! Codecs of Microsoft containers: LZX, Quantum, XPRESS Huffman, LZMS,
//! LZNT1. All of them work on whole chunks held in memory.
use super::bits::{code_lengths, Huff};
use crate::error::*;
use crate::io::*;

/// 16-bit little endian words read most significant bit first.
struct Words<'a> {
    b: &'a [u8],
    p: usize,
    v: u64,
    n: u32,
}
impl<'a> Words<'a> {
    fn new(b: &'a [u8]) -> Self {
        Words { b, p: 0, v: 0, n: 0 }
    }
    #[inline]
    fn fill(&mut self) {
        while self.n <= 48 {
            self.v |= (le16(self.b, self.p) as u64) << (48 - self.n);
            self.p += 2;
            self.n += 16;
        }
    }
    #[inline]
    fn peek(&self, k: u32) -> u32 {
        ((self.v >> 1) >> (63 - k)) as u32
    }
    #[inline]
    fn drop(&mut self, k: u32) {
        self.v <<= k;
        self.n -= k;
    }
    #[inline]
    fn get(&mut self, k: u32) -> u32 {
        self.fill();
        let r = self.peek(k);
        self.drop(k);
        r
    }
    fn sym(&mut self, h: &Huff, max: u32) -> Result<u32> {
        self.fill();
        let (s, l) = h.look(self.peek(max))?;
        self.drop(l);
        Ok(s)
    }
    /// Byte position after dropping buffered words.
    fn bytes(&mut self) -> usize {
        self.p - (self.n / 16) as usize * 2
    }
    fn over(&self) -> bool {
        self.p > self.b.len() + (self.n / 16) as usize * 2 + 1
    }
}

/// `copy_match` writes a little past short matches. These windows have no
/// room to spare: that would hit the oldest bytes, which are still in reach.
fn ring_copy(w: &mut [u8], pos: &mut usize, d: usize, l: usize) {
    if l <= 16 && d >= l && d <= *pos {
        w.copy_within(*pos - d..*pos - d + l, *pos);
        *pos += l;
    } else {
        copy_match(w, pos, d, l);
    }
}

pub struct Lzx {
    win: Vec<u8>,
    pos: usize,
    full: bool,
    wim: bool,
    bits: u32,
    main_l: Vec<u8>,
    len_l: Vec<u8>,
    main: Huff,
    len: Huff,
    align: Huff,
    reps: [u32; 3],
    kind: u32,
    left: u32,
    skip: bool,
    e8: u32,
    done: u64,
}
fn slots(bits: u32) -> usize {
    match bits {
        20 => 42,
        21 => 50,
        b => b as usize * 2,
    }
}
fn lzx_extra(s: u32) -> (u32, u32) {
    if s < 4 {
        (s, 0)
    } else if s < 36 {
        let e = (s >> 1) - 1;
        ((2 | s & 1) << e, e)
    } else {
        ((s - 34) << 17, 17)
    }
}
impl Lzx {
    pub fn new(bits: u32, wim: bool) -> Result<Self> {
        if !(15..=21).contains(&bits) {
            return unsup("LZX window size");
        }
        Ok(Lzx {
            win: vec![0; 1 << bits],
            pos: 0,
            full: false,
            wim,
            bits,
            main_l: vec![0; 256 + slots(bits) * 8],
            len_l: vec![0; 249],
            main: Huff::empty(),
            len: Huff::empty(),
            align: Huff::empty(),
            reps: [1; 3],
            kind: 0,
            left: 0,
            skip: false,
            e8: 0,
            done: 0,
        })
    }
    fn lens(w: &mut Words, l: &mut [u8]) -> Result<()> {
        let mut p = [0u8; 20];
        for x in &mut p {
            *x = w.get(4) as u8;
        }
        let h = Huff::new(&p, 15, 1, false, false)?;
        let mut i = 0;
        while i < l.len() {
            let s = w.sym(&h, 15)?;
            let (n, v) = match s {
                0..=16 => {
                    l[i] = ((l[i] as u32 + 17 - s) % 17) as u8;
                    i += 1;
                    continue;
                }
                17 => (w.get(4) + 4, 0),
                18 => (w.get(5) + 20, 0),
                _ => {
                    let n = w.get(1) + 4;
                    let d = w.sym(&h, 15)?;
                    if d > 16 {
                        return data("LZX");
                    }
                    (n, ((l[i] as u32 + 17 - d) % 17) as u8)
                }
            };
            let e = i + n as usize;
            if e > l.len() {
                return data("LZX");
            }
            l[i..e].fill(v);
            i = e;
        }
        Ok(())
    }
    /// Decode one chunk of up to 32 KB. `keep` continues the previous state.
    pub fn chunk(&mut self, b: &[u8], size: usize, keep: bool) -> Result<Vec<u8>> {
        let mut w = Words::new(b);
        let mut raw = 0; // read position while in an uncompressed block
        if !keep {
            self.main_l.fill(0);
            self.len_l.fill(0);
            self.reps = [1; 3];
            self.kind = 0;
            self.left = 0;
            self.skip = false;
            self.done = 0;
            self.pos = 0;
            self.full = false;
            self.e8 = if self.wim {
                12_000_000
            } else if w.get(1) == 1 {
                w.get(16) << 16 | w.get(16)
            } else {
                0
            };
        }
        if self.pos == self.win.len() {
            self.pos = 0;
            self.full = true;
        }
        if size > self.win.len() - self.pos {
            return data("LZX chunk size");
        }
        let start = self.pos;
        let end = start + size;
        while self.pos < end {
            if self.left == 0 {
                if self.skip {
                    raw += 1;
                    self.skip = false;
                }
                if self.kind == 3 {
                    w = Words::new(b);
                    w.p = raw;
                }
                self.kind = w.get(3);
                self.left = if self.wim {
                    if w.get(1) == 1 {
                        1 << 15
                    } else {
                        let v = w.get(16);
                        if self.bits >= 16 { v << 8 | w.get(8) } else { v }
                    }
                } else {
                    w.get(16) << 8 | w.get(8)
                };
                match self.kind {
                    1 | 2 => {
                        if self.kind == 2 {
                            let mut a = [0u8; 8];
                            for x in &mut a {
                                *x = w.get(3) as u8;
                            }
                            self.align = Huff::new(&a, 7, 7, false, false)?;
                        }
                        let (x, y) = self.main_l.split_at_mut(256);
                        Self::lens(&mut w, x)?;
                        Self::lens(&mut w, y)?;
                        self.main = Huff::new(&self.main_l, 16, 1, false, false)?;
                        Self::lens(&mut w, &mut self.len_l)?;
                        self.len = Huff::new(&self.len_l, 16, 1, false, false)?;
                    }
                    3 => {
                        // Skip 1..16 bits to a word boundary.
                        w.fill();
                        let k = w.n % 16;
                        w.drop(if k == 0 { 16 } else { k });
                        raw = w.bytes();
                        for i in 0..3 {
                            self.reps[i] = le32(b, raw + i * 4);
                        }
                        raw += 12;
                        self.skip = self.left & 1 == 1;
                    }
                    _ => return data("LZX block type"),
                }
                if w.over() {
                    return data("LZX");
                }
                continue;
            }
            let n = (self.left as usize).min(end - self.pos);
            if self.kind == 3 {
                let s = b.get(raw..raw + n).ok_or(Error::Data("LZX".into()))?;
                self.win[self.pos..self.pos + n].copy_from_slice(s);
                raw += n;
                self.pos += n;
                self.left -= n as u32;
                continue;
            }
            let stop = self.pos + n;
            while self.pos < stop {
                let s = w.sym(&self.main, 16)?;
                if s < 256 {
                    self.win[self.pos] = s as u8;
                    self.pos += 1;
                    continue;
                }
                let s = s - 256;
                let mut l = s & 7;
                if l == 7 {
                    l += w.sym(&self.len, 16)?;
                }
                let l = l as usize + 2;
                let slot = s >> 3;
                let d;
                if slot < 3 {
                    d = self.reps[slot as usize];
                    self.reps[slot as usize] = self.reps[0];
                } else {
                    let (base, e) = lzx_extra(slot);
                    let mut v = base;
                    if self.kind == 2 && e >= 3 {
                        v += w.get(e - 3) << 3;
                        v += w.sym(&self.align, 7)?;
                    } else {
                        v += w.get(e);
                    }
                    d = v - 2;
                    self.reps = [d, self.reps[0], self.reps[1]];
                }
                self.reps[0] = d;
                let d = d as usize;
                if l > stop - self.pos || d == 0 || d > self.win.len() || d > self.pos && !self.full {
                    return data("LZX");
                }
                ring_copy(&mut self.win, &mut self.pos, d, l);
            }
            if w.over() {
                return data("LZX");
            }
            self.left -= n as u32;
        }
        let mut out = self.win[start..end].to_vec();
        if self.e8 != 0 && self.done < 1 << 30 && size > 10 {
            let mut i = 0;
            while i < size - 10 {
                if out[i] != 0xe8 {
                    i += 1;
                    continue;
                }
                let cur = (self.done as i64 + i as i64) as i32;
                let a = le32(&out, i + 1) as i32;
                if a >= -cur && a < self.e8 as i32 {
                    let r = if a >= 0 { a - cur } else { a + self.e8 as i32 };
                    out[i + 1..i + 5].copy_from_slice(&r.to_le_bytes());
                }
                i += 5;
            }
        }
        self.done += size as u64;
        Ok(out)
    }
}

// --------------------------------------------------------------- quantum

struct QModel {
    n: usize,
    count: u32,
    f: Vec<u16>,
    v: Vec<u8>,
}
impl QModel {
    fn new(n: usize, start: usize) -> Self {
        QModel { n, count: 4, f: (0..=n).map(|i| (n - i) as u16).collect(), v: (0..n).map(|i| (start + i) as u8).collect() }
    }
    fn decode(&mut self, r: &mut QRange) -> u32 {
        if self.f[0] > 3800 {
            self.count -= 1;
            if self.count == 0 {
                self.count = 50;
                for i in 0..self.n {
                    self.f[i] = (self.f[i] - self.f[i + 1] + 1) >> 1;
                }
                // An exchange sort whose instability is part of the format.
                for i in 0..self.n - 1 {
                    for k in i + 1..self.n {
                        if self.f[i] < self.f[k] {
                            self.f.swap(i, k);
                            self.v.swap(i, k);
                        }
                    }
                }
                for i in (0..self.n).rev() {
                    self.f[i] += self.f[i + 1];
                }
            } else {
                for i in (0..self.n).rev() {
                    self.f[i] = (self.f[i] >> 1).max(self.f[i + 1] + 1);
                }
            }
        }
        let tot = self.f[0] as u32;
        let t = (((r.code + 1) * tot - 1) / r.range.max(1)).min(tot - 1);
        let mut i = 1;
        while self.f[i] as u32 > t {
            i += 1;
        }
        r.decode(self.f[i] as u32, self.f[i - 1] as u32, tot);
        for x in &mut self.f[..i] {
            *x += 8;
        }
        self.v[i - 1] as u32
    }
}
struct QRange<'a> {
    b: &'a [u8],
    bit: usize,
    low: u32,
    range: u32,
    code: u32,
}
impl QRange<'_> {
    fn bits(&mut self, n: u32) -> u32 {
        let mut v = 0;
        for _ in 0..n {
            v = v << 1 | (self.b.get(self.bit >> 3).copied().unwrap_or(0) >> (7 - (self.bit & 7)) & 1) as u32;
            self.bit += 1;
        }
        v
    }
    fn decode(&mut self, st: u32, en: u32, tot: u32) {
        let mut hi = self.low + en * self.range / tot - 1;
        let off = st * self.range / tot;
        self.code = self.code.wrapping_sub(off);
        let mut lo = self.low + off;
        // Shift out settled bits, then handle near-convergence.
        let mut n = 0;
        while (lo ^ hi) & 0x8000 == 0 && n < 16 {
            lo = lo << 1 & 0xffff;
            hi = hi << 1 & 0xffff | 1;
            n += 1;
        }
        while lo & 0x4000 != 0 && hi & 0x4000 == 0 && n < 32 {
            lo = (lo & 0x3fff) << 1;
            hi = ((hi | 0x4000) << 1 | 1) & 0xffff;
            n += 1;
        }
        self.low = lo;
        self.range = hi - lo + 1;
        for _ in 0..n {
            self.code = self.code << 1 | self.bits(1);
        }
    }
}
pub struct Quantum {
    win: Vec<u8>,
    pos: usize,
    full: bool,
    sel: QModel,
    lit: Vec<QModel>,
    slot: Vec<QModel>,
    len: QModel,
}
impl Quantum {
    pub fn new(bits: u32) -> Result<Self> {
        if !(10..=21).contains(&bits) {
            return unsup("Quantum window size");
        }
        let n = bits as usize * 2;
        Ok(Quantum {
            win: vec![0; 1 << bits.max(15)],
            pos: 0,
            full: false,
            sel: QModel::new(7, 0),
            lit: (0..4).map(|i| QModel::new(64, i * 64)).collect(),
            slot: [24, 36, 42].iter().map(|m| QModel::new(n.min(*m), 0)).collect(),
            len: QModel::new(27, 0),
        })
    }
    pub fn chunk(&mut self, b: &[u8], size: usize) -> Result<Vec<u8>> {
        if b.len() < 2 {
            return data("Quantum");
        }
        let mut r = QRange { b, bit: 16, low: 0, range: 1 << 16, code: be16(b, 0) as u32 };
        if self.pos == self.win.len() {
            self.pos = 0;
            self.full = true;
        }
        let start = self.pos;
        if size > self.win.len() - start {
            return data("Quantum");
        }
        let end = start + size;
        while self.pos < end {
            if r.bit > b.len() * 8 + 32 {
                return data("Quantum");
            }
            let s = self.sel.decode(&mut r) as usize;
            if s < 4 {
                self.win[self.pos] = self.lit[s].decode(&mut r) as u8;
                self.pos += 1;
                continue;
            }
            let mut len = s as u32 - 4 + 3;
            if s == 6 {
                let l = self.len.decode(&mut r);
                len = 5 + if l < 6 {
                    l
                } else {
                    let l = l - 2;
                    let n = l >> 2;
                    let base = ((4 | l & 3) << n) + 6 - 8;
                    if n < 6 { base + r.bits(n) } else { base }
                };
            }
            let mut d = self.slot[s - 4].decode(&mut r);
            if d >= 4 {
                let n = (d >> 1) - 1;
                d = ((2 | d & 1) << n) + r.bits(n);
            }
            let (d, len) = (d as usize + 1, len as usize);
            if len > end - self.pos || d > self.win.len() || d > self.pos && !self.full {
                return data("Quantum");
            }
            ring_copy(&mut self.win, &mut self.pos, d, len);
        }
        Ok(self.win[start..end].to_vec())
    }
}

// ---------------------------------------------------------------- xpress

pub fn xpress_huff(b: &[u8], size: usize) -> Result<Vec<u8>> {
    if b.len() < 260 {
        return data("XPRESS");
    }
    let l: Vec<u8> = b[..256].iter().flat_map(|x| [x & 15, x >> 4]).collect();
    let h = Huff::new(&l, 15, 1, false, false)?;
    let mut o = Vec::with_capacity(size);
    // Bytes for long lengths come from the same position as the bit words,
    // so the buffer may only run ahead exactly as far as Windows' does.
    let mut p = 260;
    let mut v = (le16(b, 256) as u32) << 16 | le16(b, 258) as u32;
    let mut n = 16i32; // valid bits beyond the top 16
    while o.len() < size {
        let (s, k) = h.look(v >> 17)?;
        let mut eat = |k: u32, p: &mut usize| -> Result<()> {
            v = v.checked_shl(k).unwrap_or(0);
            n -= k as i32;
            if n < 0 {
                if *p > b.len() + 2 {
                    return data("XPRESS");
                }
                v |= (le16(b, *p) as u32) << -n;
                *p += 2;
                n += 16;
            }
            Ok(())
        };
        eat(k, &mut p)?;
        if s < 256 {
            o.push(s as u8);
            continue;
        }
        let mut len = (s & 15) as usize;
        let db = s >> 4 & 15;
        if len == 15 {
            len = *b.get(p).ok_or(Error::Data("XPRESS".into()))? as usize;
            p += 1;
            if len == 255 {
                len = le16(b, p) as usize;
                p += 2;
            } else {
                len += 15;
            }
        }
        len += 3;
        let d = if db == 0 {
            1
        } else {
            let x = v >> (32 - db);
            let mut eat = |k: u32, p: &mut usize| {
                v = v.checked_shl(k).unwrap_or(0);
                n -= k as i32;
                if n < 0 {
                    v |= (le16(b, *p) as u32) << -n;
                    *p += 2;
                    n += 16;
                }
            };
            eat(db, &mut p);
            (1 << db | x) as usize
        };
        if d > o.len() || len > size - o.len() {
            return data("XPRESS");
        }
        for _ in 0..len {
            o.push(o[o.len() - d]);
        }
    }
    Ok(o)
}

// ------------------------------------------------------------------ lzms

struct LzmsHuff {
    h: Huff,
    f: Vec<u32>,
    left: u32,
    period: u32,
}
impl LzmsHuff {
    fn new(n: usize, period: u32) -> Self {
        let mut s = LzmsHuff { h: Huff::empty(), f: vec![1; n], left: period, period };
        s.build();
        s
    }
    fn build(&mut self) {
        let mut l = vec![0u8; self.f.len()];
        code_lengths(&self.f, 15, &mut l);
        if let Ok(h) = Huff::new(&l, 15, 1, false, false) {
            self.h = h;
        }
    }
    fn sym(&mut self, b: &mut Back) -> Result<usize> {
        let (s, k) = self.h.look(b.peek(15))?;
        b.bit += k as usize;
        self.f[s as usize] += 1;
        self.left -= 1;
        if self.left == 0 {
            self.build();
            self.left = self.period;
            for x in &mut self.f {
                *x = (*x >> 1) + 1;
            }
        }
        Ok(s as usize)
    }
}
/// Bits read from the end of the buffer towards the front.
struct Back<'a> {
    b: &'a [u8],
    bit: usize,
}
impl Back<'_> {
    fn peek(&self, k: u32) -> u32 {
        let by = self.bit >> 3;
        let mut v = 0u64;
        for i in 0..6 {
            v = v << 8 | self.b.len().checked_sub(by + 1 + i).map_or(0, |x| self.b[x]) as u64;
        }
        (v << (16 + (self.bit & 7)) >> 1 >> (63 - k)) as u32
    }
    fn get(&mut self, k: u32) -> u32 {
        let v = self.peek(k);
        self.bit += k as usize;
        v
    }
}
#[derive(Clone, Copy)]
struct Prob(u32, u64);
struct LzmsRange<'a> {
    b: &'a [u8],
    p: usize,
    range: u32,
    code: u32,
}
impl LzmsRange<'_> {
    fn bit(&mut self, st: &mut usize, pr: &mut [Prob]) -> bool {
        let i = *st;
        *st = i << 1 & (pr.len() - 1);
        let e = &mut pr[i];
        if self.range <= 0xffff {
            self.range <<= 16;
            self.code = self.code << 16 | le16(self.b, self.p) as u32;
            self.p += 2;
        }
        let bound = (self.range >> 6) * e.0.clamp(1, 63);
        let bit = self.code >= bound;
        if bit {
            self.range -= bound;
            self.code -= bound;
            *st |= 1;
        } else {
            self.range = bound;
        }
        e.0 = (e.0 as i32 + (e.1 >> 63) as i32 - bit as i32) as u32;
        e.1 = e.1 << 1 | bit as u64;
        bit
    }
}
fn lzms_pos() -> &'static (Vec<u32>, Vec<u8>) {
    static T: std::sync::OnceLock<(Vec<u32>, Vec<u8>)> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        const RUNS: [u8; 31] = [8, 0, 9, 7, 10, 15, 15, 20, 20, 30, 33, 40, 42, 45, 60, 73, 80, 85, 95, 105, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let d: Vec<u8> = RUNS.iter().enumerate().flat_map(|(i, &n)| std::iter::repeat(i as u8).take(n as usize)).collect();
        let mut s = 1u32;
        let b = d
            .iter()
            .map(|&x| {
                let r = s;
                s = s.wrapping_add(1 << x);
                r
            })
            .collect();
        (b, d)
    })
}
const LZMS_LEN: [u8; 54] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 4, 5, 5, 6, 7, 8, 9, 10, 16, 30,
];
pub fn lzms(b: &[u8], size: usize) -> Result<Vec<u8>> {
    if b.len() < 8 || b.len() & 1 != 0 {
        return data("LZMS");
    }
    let mut r = LzmsRange { b, p: 4, range: !0, code: (le16(b, 0) as u32) << 16 | le16(b, 2) as u32 };
    let mut bs = Back { b, bit: 0 };
    let (pb, pd) = lzms_pos();
    let ns = if size < 2 { 0 } else { pb.partition_point(|&x| x as usize <= size - 1) }.max(2);
    let mut lens = vec![0u32; 54];
    let mut s = 1u32;
    for i in 0..54 {
        lens[i] = s;
        s = s.wrapping_add(1 << LZMS_LEN[i]);
    }
    let ip = Prob(48, 0x55555555);
    let mut main = [ip; 16];
    let mut mat = [ip; 32];
    let mut lzp = [[ip; 64]; 3];
    let mut dep = [[ip; 64]; 3];
    let (mut ms, mut ts, mut ls, mut ds) = (0, 0, [0usize; 3], [0usize; 3]);
    let mut lit = LzmsHuff::new(256, 1024);
    let mut len = LzmsHuff::new(54, 512);
    let mut pos = LzmsHuff::new(ns, 1024);
    let mut pow = LzmsHuff::new(8, 512);
    let mut del = LzmsHuff::new(ns, 1024);
    let mut reps = [1u32, 2, 3, 4];
    let mut dreps = [1u64, 2, 3, 4];
    let mut prev = 0;
    let mut o: Vec<u8> = Vec::with_capacity(size);
    // Pick a repeat; one just used in the last match is skipped over.
    fn rep<T: Copy>(v: &mut [T; 4], i: usize) -> T {
        v[..=i].rotate_right(1);
        v[0]
    }
    while o.len() < size {
        if r.p > b.len() + 4 || bs.bit > b.len() * 8 {
            return data("LZMS");
        }
        if !r.bit(&mut ms, &mut main) {
            o.push(lit.sym(&mut bs)? as u8);
            prev = 0;
            continue;
        }
        let delta = r.bit(&mut ts, &mut mat);
        let (st, pr) = if delta { (&mut ds, &mut dep) } else { (&mut ls, &mut lzp) };
        let mut which = None;
        if r.bit(&mut st[0], &mut pr[0]) {
            let i = if !r.bit(&mut st[1], &mut pr[1]) { 0 } else if !r.bit(&mut st[2], &mut pr[2]) { 1 } else { 2 };
            which = Some(i + (prev == 1 + delta as u32) as usize);
        }
        if !delta {
            let d = match which {
                None => {
                    let s = pos.sym(&mut bs)?;
                    let d = pb[s].wrapping_add(bs.get(pd[s] as u32));
                    reps = [d, reps[0], reps[1], reps[2]];
                    d
                }
                Some(i) => rep(&mut reps, i),
            } as usize;
            let l = len.sym(&mut bs)?;
            let n = lens[l].wrapping_add(bs.get(LZMS_LEN[l] as u32)) as usize;
            if n > size - o.len() || d > o.len() {
                return data("LZMS");
            }
            for _ in 0..n {
                o.push(o[o.len() - d]);
            }
            prev = 1;
        } else {
            let v = match which {
                None => {
                    let p = pow.sym(&mut bs)? as u64;
                    let s = del.sym(&mut bs)?;
                    let d = p << 32 | pb[s].wrapping_add(bs.get(pd[s] as u32)) as u64;
                    dreps = [d, dreps[0], dreps[1], dreps[2]];
                    d
                }
                Some(i) => rep(&mut dreps, i),
            };
            let p = (v >> 32) as u32;
            let d = ((v as u32) << p) as usize;
            let l = len.sym(&mut bs)?;
            let n = lens[l].wrapping_add(bs.get(LZMS_LEN[l] as u32)) as usize;
            let span = 1usize << p;
            if n > size - o.len() || d + span > o.len() {
                return data("LZMS");
            }
            for _ in 0..n {
                let k = o.len();
                o.push(o[k - span].wrapping_add(o[k - d]).wrapping_sub(o[k - span - d]));
            }
            prev = 2;
        }
    }
    lzms_x86(&mut o);
    Ok(o)
}
fn lzms_x86(b: &mut [u8]) {
    if b.len() <= 17 {
        return;
    }
    let size = b.len() - 16;
    let mut hist = vec![-65536i32; 1 << 16];
    let mut last = -1024i32;
    let mut i = 1usize;
    while i < size {
        let mut max = 1023;
        let n = match b[i] {
            0x48 | 0x4c => {
                let b2 = b[i + 2].wrapping_sub(5);
                if b2 & 7 != 0 || b[i + 1] != 0x8d && (b[i + 1] != 0x8b || b[i] != 0x48 || b2 & 0xf7 != 0) {
                    i += 1;
                    continue;
                }
                3
            }
            0xe8 => {
                max /= 2;
                1
            }
            0xe9 => {
                i += 5;
                continue;
            }
            0xf0 if b[i + 1] == 0x83 && b[i + 2] == 5 => 3,
            0xff if b[i + 1] == 0x15 => 2,
            _ => {
                i += 1;
                continue;
            }
        };
        let p = i + n;
        let mut v = le32(b, p);
        if i as i32 - last <= max {
            v = v.wrapping_sub(i as u32);
            b[p..p + 4].copy_from_slice(&v.to_le_bytes());
        }
        let t = (i as u32).wrapping_add(v) as usize & 0xffff;
        i += n + 3;
        if i as i32 - hist[t] <= 65535 {
            last = i as i32;
        }
        hist[t] = i as i32;
        i += 1;
    }
}

/// NTFS compression. `size` is the unit size; output is zero padded to it.
pub fn lznt1(b: &[u8], size: usize) -> Result<Vec<u8>> {
    let mut o = Vec::with_capacity(size);
    let mut p = 0;
    while p + 2 <= b.len() && o.len() < size {
        let h = le16(b, p);
        if h == 0 {
            break;
        }
        p += 2;
        let n = (h & 0xfff) as usize + 1;
        let c = b.get(p..p + n).ok_or(Error::Data("LZNT1".into()))?;
        p += n;
        let st = o.len();
        if h & 0x8000 == 0 {
            o.extend_from_slice(c);
        } else {
            let mut i = 0;
            while i < c.len() {
                let f = c[i];
                i += 1;
                for k in 0..8 {
                    if i >= c.len() {
                        break;
                    }
                    if f >> k & 1 == 0 {
                        o.push(c[i]);
                        i += 1;
                        continue;
                    }
                    if i + 1 >= c.len() {
                        return data("LZNT1");
                    }
                    let v = le16(c, i) as usize;
                    i += 2;
                    let at = o.len() - st;
                    if at == 0 {
                        return data("LZNT1");
                    }
                    let mut lb = 12;
                    while (at - 1) >> (16 - lb) != 0 {
                        lb -= 1;
                    }
                    let len = (v & ((1 << lb) - 1)) + 3;
                    let d = (v >> lb) + 1;
                    if d > at {
                        return data("LZNT1");
                    }
                    for _ in 0..len {
                        o.push(o[o.len() - d]);
                    }
                }
            }
        }
        // Each chunk covers 4 KB.
        o.resize(st + 4096, 0);
    }
    o.resize(size, 0);
    Ok(o)
}

/// Packs one piece of at most 64 KB the way WIM wants it; nothing if it does
/// not shrink.
pub fn xpress_pack(d: &[u8], level: u32) -> Option<Vec<u8>> {
    if d.len() < 300 {
        return None;
    }
    let depth = [1, 4, 8, 16, 24, 32, 64, 96, 192, 400][level.min(9) as usize];
    let key = |p: usize| (d[p] as usize | (d[p + 1] as usize) << 8 | (d[p + 2] as usize) << 16).wrapping_mul(0x9e3779b1) >> 17 & 0x7fff;
    let mut head = vec![-1i32; 1 << 15];
    let mut prev = vec![-1i32; d.len()];
    let find = |head: &[i32], prev: &[i32], p: usize| -> (usize, usize) {
        let mut best = (0, 0);
        if p + 3 > d.len() {
            return best;
        }
        let max = d.len() - p;
        let mut c = head[key(p)];
        for _ in 0..depth {
            if c < 0 {
                break;
            }
            let q = c as usize;
            if best.0 == 0 || p + best.0 < d.len() && d[q + best.0] == d[p + best.0] {
                let n = (0..max).take_while(|i| d[q + i] == d[p + i]).count();
                if n > best.0 {
                    best = (n, p - q);
                    if n >= 256 || n == max {
                        break;
                    }
                }
            }
            c = prev[q];
        }
        if best.0 < 3 { (0, 0) } else { best }
    };
    // Literals, or lengths with distances.
    let mut items: Vec<(u32, u32)> = vec![];
    let mut p = 0;
    let put = |head: &mut Vec<i32>, prev: &mut Vec<i32>, p: usize| {
        if p + 3 <= d.len() {
            let k = key(p);
            prev[p] = head[k];
            head[k] = p as i32;
        }
    };
    while p < d.len() {
        let (n, dist) = find(&head, &prev, p);
        put(&mut head, &mut prev, p);
        let wait = level > 2 && n > 0 && n < 64 && find(&head, &prev, p + 1).0 > n;
        // Far matches of three bytes cost more than they save.
        if n == 0 || wait || n == 3 && dist > 4096 {
            items.push((d[p] as u32, 0));
            p += 1;
        } else {
            items.push((n as u32, dist as u32));
            for i in 1..n {
                put(&mut head, &mut prev, p + i);
            }
            p += n;
        }
    }
    let sym = |&(n, dist): &(u32, u32)| if dist == 0 { n as usize } else { 256 | (dist.ilog2() << 4) as usize | (n - 3).min(15) as usize };
    let mut freq = vec![0u32; 512];
    items.iter().for_each(|i| freq[sym(i)] += 1);
    freq[256] += 1; // the end
    let mut lens = vec![0u8; 512];
    super::bits::code_lengths(&freq, 15, &mut lens);
    let codes = super::bits::codes(&lens, false);
    let mut o: Vec<u8> = lens.chunks(2).map(|c| c[0] | c[1] << 4).collect();
    // Words of bits have their places kept two ahead of the plain bytes.
    let (mut a, mut b) = (256, 258);
    o.extend([0; 4]);
    let (mut buf, mut cnt) = (0u32, 0u32);
    let mut bits = |o: &mut Vec<u8>, v: u32, n: u32| {
        cnt += n;
        buf = buf << n | v;
        if cnt > 16 {
            cnt -= 16;
            let w = (buf >> cnt) as u16;
            o[a..a + 2].copy_from_slice(&w.to_le_bytes());
            a = b;
            b = o.len();
            o.extend([0; 2]);
        }
        (a, cnt, buf)
    };
    let mut last = (0, 0, 0);
    for i in &items {
        let s = sym(i);
        last = bits(&mut o, codes[s], lens[s] as u32);
        if i.1 > 0 {
            let n = i.0 - 3;
            if n >= 15 {
                if n < 15 + 255 {
                    o.push((n - 15) as u8);
                } else {
                    o.push(255);
                    o.extend((n as u16).to_le_bytes());
                }
            }
            let k = i.1.ilog2();
            last = bits(&mut o, i.1 - (1 << k), k);
        }
        if o.len() + 8 > d.len() {
            return None;
        }
    }
    let _ = last;
    let (a, cnt, buf) = bits(&mut o, codes[256], lens[256] as u32);
    let w = (buf << (16 - cnt)) as u16;
    o[a..a + 2].copy_from_slice(&w.to_le_bytes());
    (o.len() < d.len()).then_some(o)
}
#[cfg(test)]
mod xpress_tests {
    #[test]
    fn round() {
        let mut d: Vec<u8> = (0..32768u32).map(|i| (i * i / 977 % 61) as u8 + if i % 400 < 300 { b'a' } else { 0 }).collect();
        d.truncate(32700);
        d[9000..18000].fill(7);
        for l in [1, 5, 9] {
            let z = super::xpress_pack(&d, l).unwrap();
            assert_eq!(super::xpress_huff(&z, d.len()).unwrap(), d);
        }
    }
}
