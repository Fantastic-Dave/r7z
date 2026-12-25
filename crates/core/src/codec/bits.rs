//! Bit readers, writers and Huffman tables.
use crate::error::*;
use crate::io::*;
use std::io;

/// Least significant bit first (deflate).
pub struct LsbIn {
    pub inp: ByteIn,
    pub bits: u64,
    pub n: u32,
}
impl LsbIn {
    pub fn new(inp: ByteIn) -> Self {
        LsbIn { inp, bits: 0, n: 0 }
    }
    /// At least 56 bits available afterwards (zero padded at the end).
    #[inline]
    pub fn fill(&mut self) -> io::Result<()> {
        if self.n < 32 {
            // Reading ahead into the zero padding is fine; `overrun` tells later.
            if !self.inp.eof || self.inp.pos + 8 > self.inp.end + PAD {
                self.inp.ensure(8)?;
            }
            let p = self.inp.pos;
            let v = u64::from_le_bytes(self.inp.buf[p..p + 8].try_into().unwrap());
            self.bits |= v << self.n;
            let k = (63 - self.n) >> 3;
            self.inp.pos += k as usize;
            self.n += k * 8;
        }
        Ok(())
    }
    #[inline]
    pub fn drop(&mut self, k: u32) {
        self.bits >>= k;
        self.n -= k;
    }
    #[inline]
    pub fn get(&mut self, k: u32) -> io::Result<u32> {
        self.fill()?;
        let v = (self.bits & ((1u64 << k) - 1)) as u32;
        self.drop(k);
        Ok(v)
    }
    /// Whole bytes still in the bit buffer go back to the input.
    pub fn align(&mut self) -> io::Result<()> {
        self.drop(self.n & 7);
        self.inp.pos -= (self.n >> 3) as usize;
        self.n = 0;
        self.bits = 0;
        self.inp.check()
    }
    /// True if bits past the end of the input were consumed.
    pub fn overrun(&self) -> bool {
        self.inp.pos > self.inp.end + (self.n >> 3) as usize
    }
}

/// Most significant bit first (bzip2, lzx, lzh, rar...).
pub struct MsbIn {
    pub inp: ByteIn,
    pub bits: u64,
    pub n: u32,
}
impl MsbIn {
    pub fn new(inp: ByteIn) -> Self {
        MsbIn { inp, bits: 0, n: 0 }
    }
    #[inline]
    pub fn fill(&mut self) -> io::Result<()> {
        if self.n <= 32 {
            // Reading ahead into the zero padding is fine; `overrun` tells later.
            if !self.inp.eof || self.inp.pos + 8 > self.inp.end + PAD {
                self.inp.ensure(8)?;
            }
            let p = self.inp.pos;
            let v = u64::from_be_bytes(self.inp.buf[p..p + 8].try_into().unwrap());
            self.bits |= v >> self.n;
            let k = (63 - self.n) >> 3;
            self.inp.pos += k as usize;
            self.n += k * 8;
            // Bits below `n` were loaded too; they are identical next time.
            self.bits &= !0u64 << (64 - self.n);
        }
        Ok(())
    }
    #[inline]
    pub fn peek(&self, k: u32) -> u32 {
        ((self.bits >> 1) >> (63 - k)) as u32
    }
    #[inline]
    pub fn drop(&mut self, k: u32) {
        self.bits <<= k;
        self.n -= k;
    }
    #[inline]
    pub fn get(&mut self, k: u32) -> io::Result<u32> {
        self.fill()?;
        let v = self.peek(k);
        self.drop(k);
        Ok(v)
    }
    pub fn align(&mut self) -> io::Result<()> {
        let k = self.n & 7;
        self.drop(k);
        self.inp.pos -= (self.n >> 3) as usize;
        self.n = 0;
        self.bits = 0;
        self.inp.check()
    }
    pub fn overrun(&self) -> bool {
        self.inp.pos > self.inp.end + (self.n >> 3) as usize
    }
}

/// Canonical Huffman decoder: a direct table for short codes and a
/// first-code search for the rest. `max` is the longest code length.
pub struct Huff {
    fast: Vec<u16>, // sym << 4 | len; 0 = long or invalid
    fbits: u32,
    lim: [u32; 25], // left aligned to `max` bits
    base: [i32; 25],
    syms: Vec<u16>,
    max: u32,
    lsb: bool,
}
impl Huff {
    pub fn empty() -> Self {
        Huff { fast: vec![], fbits: 0, lim: [0; 25], base: [0; 25], syms: vec![], max: 0, lsb: false }
    }
    /// `strict` rejects incomplete codes; oversubscribed ones always fail.
    pub fn new(lens: &[u8], max: u32, fbits: u32, lsb: bool, strict: bool) -> Result<Self> {
        let fbits = fbits.min(max).min(11);
        let mut cnt = [0u32; 25];
        for &l in lens {
            if l as u32 > max {
                return data("Huffman code");
            }
            cnt[l as usize] += 1;
        }
        cnt[0] = 0;
        let mut h = Huff { fast: vec![0; 1 << fbits], fbits, lim: [0; 25], base: [0; 25], syms: vec![0; lens.len()], max, lsb };
        let (mut code, mut idx) = (0u32, 0u32);
        let mut next = [0u32; 25];
        let mut ncode = [0u32; 25];
        for l in 1..=max as usize {
            code <<= 1;
            ncode[l] = code;
            next[l] = idx;
            h.base[l] = idx as i32 - code as i32;
            code += cnt[l];
            idx += cnt[l];
            if code > 1 << l {
                return data("Huffman code");
            }
            h.lim[l] = code << (max as usize - l);
        }
        if strict && code != 1 << max && idx != 0 {
            return data("Huffman code");
        }
        for (s, &l) in lens.iter().enumerate() {
            let l = l as usize;
            if l == 0 {
                continue;
            }
            h.syms[next[l] as usize] = s as u16;
            next[l] += 1;
            let c = ncode[l];
            ncode[l] += 1;
            if l as u32 <= fbits && s < 4096 {
                let e = (s as u16) << 4 | l as u16;
                if lsb {
                    let mut r = c.reverse_bits() as usize >> (32 - l);
                    while r < 1 << fbits {
                        h.fast[r] = e;
                        r += 1 << l;
                    }
                } else {
                    let st = (c as usize) << (fbits as usize - l);
                    h.fast[st..st + (1 << (fbits as usize - l))].fill(e);
                }
            }
        }
        Ok(h)
    }
    #[inline]
    fn slow(&self, v: u32) -> Option<(u32, u32)> {
        for l in 1..=self.max {
            if v < self.lim[l as usize] {
                let i = (v >> (self.max - l)) as i32 + self.base[l as usize];
                return Some((*self.syms.get(i as usize)? as u32, l));
            }
        }
        None
    }
    /// Caller guarantees `max` bits are buffered.
    #[inline]
    pub fn lsb(&self, b: &mut LsbIn) -> io::Result<u32> {
        debug_assert!(self.lsb);
        let e = self.fast[(b.bits & ((1 << self.fbits) - 1)) as usize];
        if e != 0 {
            b.drop(e as u32 & 15);
            return Ok(e as u32 >> 4);
        }
        let v = (b.bits as u32).reverse_bits() >> (32 - self.max);
        let (s, l) = self.slow(v).ok_or_else(|| bad("Huffman code"))?;
        b.drop(l);
        Ok(s)
    }
    #[inline]
    pub fn msb(&self, b: &mut MsbIn) -> io::Result<u32> {
        let e = *self.fast.get(b.peek(self.fbits) as usize).unwrap_or(&0);
        if e != 0 {
            b.drop(e as u32 & 15);
            return Ok(e as u32 >> 4);
        }
        let v = b.peek(self.max);
        let (s, l) = self.slow(v).ok_or_else(|| bad("Huffman code"))?;
        b.drop(l);
        Ok(s)
    }
    /// For decoders with their own bit access: give `max` bits, left aligned.
    #[inline]
    pub fn look(&self, v: u32) -> io::Result<(u32, u32)> {
        self.slow(v).ok_or_else(|| bad("Huffman code"))
    }
}

/// Optimal length-limited code lengths (package-merge via heap + repair is
/// error prone, so this is the boundary method on sorted counts).
pub fn code_lengths(freq: &[u32], max: u32, out: &mut [u8]) {
    out.fill(0);
    let mut v: Vec<(u32, u16)> = freq.iter().enumerate().filter(|x| *x.1 > 0).map(|(i, &f)| (f, i as u16)).collect();
    if v.len() <= 1 {
        for x in &v {
            out[x.1 as usize] = 1;
        }
        return;
    }
    v.sort_unstable();
    let n = v.len();
    // Moffat-Katajainen in place
    let mut a: Vec<u64> = v.iter().map(|x| x.0 as u64).collect();
    a[0] += a[1];
    let (mut root, mut leaf) = (0, 2);
    for next in 1..n - 1 {
        if leaf >= n || a[root] < a[leaf] {
            a[next] = a[root];
            a[root] = next as u64;
            root += 1;
        } else {
            a[next] = a[leaf];
            leaf += 1;
        }
        if leaf >= n || (root < next && a[root] < a[leaf]) {
            a[next] += a[root];
            a[root] = next as u64;
            root += 1;
        } else {
            a[next] += a[leaf];
            leaf += 1;
        }
    }
    a[n - 2] = 0;
    for next in (0..n - 2).rev() {
        a[next] = a[a[next] as usize] + 1;
    }
    let mut cnt = [0u32; 64];
    let (mut avbl, mut used, mut dpth) = (1i64, 0i64, 0usize);
    let mut root = n as i64 - 2;
    let mut next = n as i64 - 1;
    while avbl > 0 {
        while root >= 0 && a[root as usize] == dpth as u64 {
            used += 1;
            root -= 1;
        }
        while avbl > used {
            cnt[dpth.min(63)] += 1;
            next -= 1;
            avbl -= 1;
        }
        let _ = next;
        avbl = 2 * used;
        dpth += 1;
        used = 0;
    }
    let max = max as usize;
    for l in max + 1..64 {
        cnt[max] += cnt[l];
        cnt[l] = 0;
    }
    let mut total: u64 = (1..=max).map(|l| (cnt[l] as u64) << (max - l)).sum();
    while total > 1 << max {
        cnt[max] -= 1;
        for l in (1..max).rev() {
            if cnt[l] > 0 {
                cnt[l] -= 1;
                cnt[l + 1] += 2;
                break;
            }
        }
        total -= 1;
    }
    let mut i = 0;
    for l in (1..=max).rev() {
        for _ in 0..cnt[l] {
            out[v[i].1 as usize] = l as u8;
            i += 1;
        }
    }
}
/// Canonical codes for the given lengths.
pub fn codes(lens: &[u8], lsb: bool) -> Vec<u32> {
    let mut cnt = [0u32; 33];
    for &l in lens {
        cnt[l as usize] += 1;
    }
    cnt[0] = 0;
    let mut next = [0u32; 33];
    let mut c = 0;
    for l in 1..33 {
        c = (c + cnt[l - 1]) << 1;
        next[l] = c;
    }
    lens.iter()
        .map(|&l| {
            if l == 0 {
                return 0;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            if lsb {
                c.reverse_bits() >> (32 - l as u32)
            } else {
                c
            }
        })
        .collect()
}

#[derive(Default)]
pub struct LsbOut {
    pub out: Vec<u8>,
    pub bits: u64,
    pub n: u32,
}
impl LsbOut {
    #[inline]
    pub fn put(&mut self, v: u32, k: u32) {
        self.bits |= (v as u64) << self.n;
        self.n += k;
        if self.n >= 32 {
            self.out.extend_from_slice(&(self.bits as u32).to_le_bytes());
            self.bits >>= 32;
            self.n -= 32;
        }
    }
    pub fn align(&mut self) {
        while self.n > 0 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.n = self.n.saturating_sub(8);
        }
        self.bits = 0;
    }
}
#[derive(Default)]
pub struct MsbOut {
    pub out: Vec<u8>,
    pub bits: u64,
    pub n: u32,
}
impl MsbOut {
    #[inline]
    pub fn put(&mut self, v: u32, k: u32) {
        self.bits = self.bits << k | v as u64;
        self.n += k;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.bits >> self.n) as u8);
        }
    }
}
