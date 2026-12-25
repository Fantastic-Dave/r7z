//! LZP decoder, methods 0x08..=0x17 (UnUHARC 0.6b, init `0x40bc62`, run `0x40c305`).
//!
//! The data is coded in the *complemented* domain: the window, the contexts and
//! all models see `!byte`, and the output routine writes `!sym`.
//!
//! Per step (`0x40c305`): if `out_count >= reset_point` the literal model is
//! re-initialised (`0x40bf64`); then an LZP match is tried (`0x40c805`), and if
//! no match is emitted a literal is decoded with an order-1 / order-0
//! frequency model (`0x40c6e1`, `0x40c35c`, `0x40c21d`, `0x40c0f0`).
//!
//! Entropy coder: carry-less range decoder (`0x419a4d` init, 5 bytes), state
//! `code` = `[0x4749d8]`, `range` = `[0x4749dc]`.

use super::DecodeError;
use std::hint::select_unpredictable;

/// `0x422ddc`: initial flag models (u16 low=0, u16 count(bit 0), u16 total, pad).
const FLAG_INIT: [(u16, u16); 50] = {
    let mut t = [(0u16, 777u16); 50];
    let c0: [u16; 50] = [
        81, 89, 97, 105, 105, 105, 105, 105, 81, 89, 97, 105, 105, 105, 105, 105, 81, 89, 97, 105, 105, 105, 105, 105, //
        41, 49, 57, 65, 65, 65, 65, 65, 41, 49, 57, 65, 65, 65, 65, 65, 41, 49, 57, 65, 65, 65, 65, 65, //
        385, 625,
    ];
    let mut i = 0;
    while i < 50 {
        t[i].0 = c0[i];
        i += 1;
    }
    t
};

/// `0x422f6c`: flag-history state transitions, indexed `2*state + bit`.
const FSTATE_NEXT: [u8; 16] = [6, 0, 6, 0, 6, 1, 6, 2, 6, 3, 6, 3, 7, 4, 7, 5];

/// `0x422f7c`: binary search tree over match lengths, indexed `2*s + (len > s)`.
const LEN_TREE: [u8; 512] = [
    0, 0, 0, 0, 0, 4, 0, 0, 3, 5, 0, 0, 2, 14, 0, 0, 7, 9, 0, 0, 8, 12, 0, 0, 11, 13, 0, 0, 10, 30, 0, 0, 15, 17, 0, 0, 16, 20, 0, 0, 19, 21,
    0, 0, 18, 26, 0, 0, 23, 25, 0, 0, 24, 28, 0, 0, 27, 29, 0, 0, 22, 62, 0, 0, 31, 33, 0, 0, 32, 36, 0, 0, 35, 37, 0, 0, 34, 42, 0, 0, 39,
    41, 0, 0, 40, 44, 0, 0, 43, 45, 0, 0, 38, 54, 0, 0, 47, 49, 0, 0, 48, 52, 0, 0, 51, 53, 0, 0, 50, 58, 0, 0, 55, 57, 0, 0, 56, 60, 0, 0,
    59, 61, 0, 0, 46, 254, 0, 0, 63, 65, 0, 0, 64, 68, 0, 0, 67, 69, 0, 0, 66, 74, 0, 0, 71, 73, 0, 0, 72, 76, 0, 0, 75, 77, 0, 0, 70, 86,
    0, 0, 79, 81, 0, 0, 80, 84, 0, 0, 83, 85, 0, 0, 82, 90, 0, 0, 87, 89, 0, 0, 88, 92, 0, 0, 91, 93, 0, 0, 78, 110, 0, 0, 95, 97, 0, 0, 96,
    100, 0, 0, 99, 101, 0, 0, 98, 106, 0, 0, 103, 105, 0, 0, 104, 108, 0, 0, 107, 109, 0, 0, 102, 118, 0, 0, 111, 113, 0, 0, 112, 116, 0,
    0, 115, 117, 0, 0, 114, 122, 0, 0, 119, 121, 0, 0, 120, 124, 0, 0, 123, 125, 0, 0, 94, 190, 0, 0, 127, 129, 0, 0, 128, 132, 0, 0, 131,
    133, 0, 0, 130, 138, 0, 0, 135, 137, 0, 0, 136, 140, 0, 0, 139, 141, 0, 0, 134, 150, 0, 0, 143, 145, 0, 0, 144, 148, 0, 0, 147, 149, 0,
    0, 146, 154, 0, 0, 151, 153, 0, 0, 152, 156, 0, 0, 155, 157, 0, 0, 142, 174, 0, 0, 159, 161, 0, 0, 160, 164, 0, 0, 163, 165, 0, 0, 162,
    170, 0, 0, 167, 169, 0, 0, 168, 172, 0, 0, 171, 173, 0, 0, 166, 182, 0, 0, 175, 177, 0, 0, 176, 180, 0, 0, 179, 181, 0, 0, 178, 186, 0,
    0, 183, 185, 0, 0, 184, 188, 0, 0, 187, 189, 0, 0, 158, 222, 0, 0, 191, 193, 0, 0, 192, 196, 0, 0, 195, 197, 0, 0, 194, 202, 0, 0, 199,
    201, 0, 0, 200, 204, 0, 0, 203, 205, 0, 0, 198, 214, 0, 0, 207, 209, 0, 0, 208, 212, 0, 0, 211, 213, 0, 0, 210, 218, 0, 0, 215, 217, 0,
    0, 216, 220, 0, 0, 219, 221, 0, 0, 206, 238, 0, 0, 223, 225, 0, 0, 224, 228, 0, 0, 227, 229, 0, 0, 226, 234, 0, 0, 231, 233, 0, 0, 232,
    236, 0, 0, 235, 237, 0, 0, 230, 246, 0, 0, 239, 241, 0, 0, 240, 244, 0, 0, 243, 245, 0, 0, 242, 250, 0, 0, 247, 249, 0, 0, 248, 252, 0,
    0, 251, 253, 0, 0, 126, 0, 0, 0,
];

/// `0x42317c`: previous match length -> length-model group (0..=7).
fn len_group(l: u8) -> usize {
    match l {
        0 | 1 => 0,
        2 => 1,
        3 => 2,
        4 => 3,
        5 => 4,
        6 | 7 => 5,
        8..=11 => 6,
        _ => 7,
    }
}

/// `0x42357c`: 0 for (complemented) ASCII letters, 1 otherwise.
fn non_letter(c: u8) -> bool {
    let o = !c;
    !o.is_ascii_alphabetic()
}

const O0: usize = 0x13e; // order-0 context index
const HASH_SIZE: usize = 0x40000;

/// A zero-filled heap array of fixed length, so that masked indices need no
/// bounds checks.
fn boxed<T: Clone, const N: usize>(v: T) -> Box<[T; N]> {
    match vec![v; N].into_boxed_slice().try_into() {
        Ok(b) => b,
        Err(_) => unreachable!(),
    }
}

/// `0x40c6e1`: literal context for the last two (complemented) bytes in `h`.
/// Written without branches on the letter tests, which text makes
/// unpredictable.
fn literal_ctx(h: u32) -> usize {
    let c1 = (h & 0xff) as u8;
    let c2 = (h >> 8) as u8;
    let l1 = !non_letter(c1);
    let l2 = !non_letter(c2);
    // 0xdf is a (complemented) space
    let ctx = c1 as usize + select_unpredictable(l1 & !l2, 0x7b, 0);
    let ctx = select_unpredictable(c1 == 0xdf && !l2, 0x13d, ctx);
    match h & 0xffff {
        0xffff => 0x13a,
        0xd1df => 0x13b,
        0xd3df => 0x13c,
        _ => ctx,
    }
}

/// Hash slot of the order-4 context `h` (`0x40c805`).
#[inline]
fn hash_index(h: u32) -> usize {
    (((h >> 13) ^ h) & 0x3ffff) as usize
}

/// Read a value only to bring its cache line in early, while independent work
/// proceeds (a portable stand-in for a prefetch instruction).
#[inline(always)]
fn touch<T: Copy>(x: &T) {
    std::hint::black_box(*x);
}

struct Rc<'a> {
    code: u32,
    range: u32,
    input: &'a [u8],
    pos: usize,
}

impl<'a> Rc<'a> {
    #[inline]
    fn byte(&mut self) -> u8 {
        let b = self.input.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b
    }

    /// `0x419a4d`.
    fn init(&mut self) {
        self.code = 0;
        self.range = 0xffff_ffff;
        for _ in 0..5 {
            self.code = (self.code << 8) | self.byte() as u32;
        }
    }

    /// The next four input bytes, big-endian, reading zeros past the end.
    #[inline]
    fn peek4(&self) -> u32 {
        match self.input.get(self.pos..self.pos.saturating_add(4)) {
            Some(&[a, b, c, d]) => u32::from_be_bytes([a, b, c, d]),
            _ => (0..4).fold(0, |w, i| (w << 8) | *self.input.get(self.pos + i).unwrap_or(&0) as u32),
        }
    }

    /// Shared "remove interval and normalise" sequence.
    ///
    /// The original shifts in one byte while `range < 2^24`; the byte count
    /// is `leading_zeros(range) / 8`, so all of them are taken at once without
    /// a data-dependent loop.  (`range == 0`, impossible in a valid stream,
    /// would loop forever there; here it stays 0 and any further decode fails.)
    #[inline]
    fn decode(&mut self, low: u32, high: u32) {
        self.code = self.code.wrapping_sub(low.wrapping_mul(self.range));
        self.range = high.wrapping_sub(low).wrapping_mul(self.range);
        let bits = (self.range.leading_zeros() / 8).min(3) * 8;
        let w = self.peek4() as u64;
        self.code = (((self.code as u64) << bits) | (w >> (32 - bits))) as u32;
        self.range <<= bits;
        self.pos += (bits / 8) as usize;
    }

    #[inline]
    fn freq(&mut self, tot: u32) -> Result<u32, DecodeError> {
        if tot == 0 {
            return Err(DecodeError::Corrupt("lzp: zero total"));
        }
        self.range /= tot;
        if self.range == 0 {
            return Err(DecodeError::Corrupt("lzp: range underflow"));
        }
        Ok(self.code / self.range)
    }

    /// `(code / range) as u16 < bound`, with `range` already scaled.  Avoids
    /// the division when `code / range` fits in 16 bits (always, for a valid
    /// stream): then the test is exactly `code < bound * range`.
    #[inline]
    fn below(&self, bound: u32) -> bool {
        let (code, r) = (self.code as u64, self.range as u64);
        if code < r << 16 {
            code < bound as u64 * r
        } else {
            ((self.code / self.range) as u16 as u32) < bound
        }
    }
}

/// `0x40c0f0` (the escape count of an order-1 context is scaled by the caller):
/// halve the frequencies and rebuild the Fenwick tree.
fn rescale(t: &mut [u16; 256], f: &mut [u16; 256]) {
    let mut sum: u32 = 0;
    for i in (0..256).step_by(2) {
        let lo = (f[i] as u32 + 1) >> 1;
        let hi = (f[i + 1] as u32 + 1) >> 1;
        f[i] = lo as u16;
        f[i + 1] = hi as u16;
        sum = sum.wrapping_add(lo | (hi << 16));
    }
    t[1..].copy_from_slice(&f[..255]);
    t[0] = ((sum & 0xffff) + (sum >> 16)) as u16;
    let mut d = 1usize;
    while d < 0x80 {
        let mut i = 256 - 2 * d;
        while i != 0 {
            t[i] = t[i].wrapping_add(t[i - d]);
            i -= 2 * d;
        }
        d *= 2;
    }
}

/// `0x40c21d` inner loop: add `inc` to the frequency of `sym` and to the
/// Fenwick nodes above it; returns the new total (node 0).
#[inline]
fn fenwick_add(t: &mut [u16; 256], f: &mut [u16; 256], sym: u8, inc: u16) -> u16 {
    f[sym as usize] = f[sym as usize].wrapping_add(inc);
    // The nodes on the path sym+1, +lowbit, ... below 256 are, for each level
    // k with bit k of `sym` clear, `(sym & !(2^(k+1) - 1)) | 2^k`.  Visiting
    // all eight levels with the adds of the absent ones zeroed gives a
    // branch-free update whose stores are all independent.
    for k in 0..8 {
        let j = (sym & !((2u16 << k) - 1) as u8) | (1 << k);
        let add = if sym & (1 << k) == 0 { inc } else { 0 };
        t[j as usize] = t[j as usize].wrapping_add(add);
    }
    t[0] = t[0].wrapping_add(inc);
    t[0]
}

struct Lzp<'a> {
    rc: Rc<'a>,
    // Output, written at `olen`.  A step starts below `out_len` and emits at
    // most 256 bytes, so `out_len + 256` bytes always suffice.
    out: Vec<u8>,
    olen: usize,
    out_len: usize,
    // window ([0x422dcc]) of dict + 0x100 bytes; the first 256 bytes are mirrored at the end
    win: Vec<u8>,
    dict: u32,
    mask: u32,
    pos: u32,  // [0x439720]
    hist: u32, // [0x439710] last four (complemented) bytes, newest in the low byte
    // match model
    hash: Box<[[u32; 2]; HASH_SIZE]>, // [0x422dbc] (position, context)
    hlen: Box<[u8; HASH_SIZE]>,       // [0x422dc4] last match length per hash slot
    clen: Box<[u8; 0x10000]>,         // [0x422dc8] last match length per 2-byte candidate context
    o2: Box<[u32; 0x10000]>,          // [0x422dc0] last position per order-2 context
    flag: [(u16, u16); 50],           // [0x439558] (count of bit 0, total)
    lenp: Box<[[u32; 512]; 10]>,      // [0x434558] 10 groups x 2 x 256 12-bit probabilities
    dist: u32,           // [0x4396ec]
    cont: u32,           // [0x439708]
    excl: Option<usize>, // [0x439714] pointer into the window
    cand: u32,           // [0x43970c]
    fstate: u8,          // [0x439728]
    // literal model
    tree: Vec<[u16; 256]>, // [0x422dd0] 0x13f Fenwick trees of 256 u16 (index 0 = total)
    freq: Vec<[u16; 256]>, // [0x422dd4] 0x13f x 256 frequencies
    esc: Vec<u16>,         // [0x422dd8] 0x13e escape counts
    // reset schedule
    reset_at: u32,   // [0x4396e8]
    file_idx: usize, // [0x4396f0]
    file_ends: Option<&'a [u32]>,
}

impl<'a> Lzp<'a> {
    fn new(method: u8, input: &'a [u8], out_len: usize, file_ends: Option<&'a [u32]>) -> Self {
        let dict = 1u32 << (((method as u32 - 8) % 16) + 10);
        let mut lenp: Box<[[u32; 512]; 10]> = boxed([0u32; 512]);
        for (g, grp) in lenp.iter_mut().enumerate() {
            grp.fill((0x28000 - g as u32 * 0x1000) >> 6);
        }
        Lzp {
            rc: Rc { code: 0, range: 0, input, pos: 0 },
            out: vec![0; out_len + 256],
            olen: 0,
            out_len,
            win: vec![0u8; dict as usize + 0x100],
            dict,
            mask: dict - 1,
            pos: 0,
            hist: 0,
            hash: boxed([0xffff_ffff; 2]),
            hlen: boxed(0),
            clen: boxed(0),
            o2: boxed(0xffff_ffff),
            flag: FLAG_INIT,
            lenp,
            dist: 0xffff_ffff,
            cont: 0,
            excl: None,
            cand: 0xffff_ffff,
            fstate: 0,
            tree: vec![[0; 256]; 0x13f],
            freq: vec![[0; 256]; 0x13f],
            esc: vec![0; 0x13e],
            reset_at: 0,
            file_idx: 0,
            file_ends,
        }
    }

    #[inline]
    fn fe(&self, i: usize) -> u32 {
        let fe = self.file_ends.unwrap();
        fe.get(i).copied().unwrap_or(self.out_len as u32)
    }

    /// `0x40bf64`: re-initialise the literal model and compute the next reset point.
    fn reset(&mut self) {
        self.tree[..O0].fill([0; 256]);
        self.freq[..O0].fill([0; 256]);
        // 0x422ba0: Fenwick tree of 256 ones, then << 3
        for i in 0..256usize {
            let v: u16 = if i == 0 { 256 } else { (i & i.wrapping_neg()) as u16 };
            self.tree[O0][i] = v << 3;
        }
        self.freq[O0] = [8; 256];
        self.esc.fill(1);
        for f in self.flag.iter_mut() {
            f.0 = (f.0 + 7) >> 3;
            f.1 = (f.1 + 15) >> 3;
        }
        let out_len = self.out_len as u32;
        if self.file_ends.is_none() {
            self.reset_at = out_len;
            return;
        }
        let hi = ((self.reset_at >> 16) + 1) & 0xffff;
        self.reset_at = (self.reset_at & 0xffff) | (hi << 16);
        if self.reset_at > out_len {
            self.reset_at = out_len;
        }
        let mut idx = self.file_idx;
        while self.fe(idx) < self.reset_at {
            idx += 1;
        }
        self.file_idx = idx;
        let mut e = self.fe(idx);
        self.reset_at = e;
        if idx == 0 || e >= out_len {
            return;
        }
        let mut next = self.fe(idx + 1).wrapping_sub(e);
        let mut cur = e.wrapping_sub(self.fe(idx - 1));
        if cur >= 0x4000 {
            return;
        }
        while next < cur {
            idx += 1;
            self.file_idx = idx;
            e = self.fe(idx);
            self.reset_at = e;
            if e >= out_len {
                return;
            }
            cur = next;
            next = self.fe(idx + 1).wrapping_sub(e);
        }
    }

    /// `0x40c21d`.
    fn update(&mut self, ctx: usize, sym: u8) {
        if self.freq[ctx][sym as usize] == 0 {
            self.esc[ctx] = self.esc[ctx].wrapping_add(0x20);
            if fenwick_add(&mut self.tree[O0], &mut self.freq[O0], sym, 0x10) >= 0x4000 {
                rescale(&mut self.tree[O0], &mut self.freq[O0]);
            }
        }
        let total = fenwick_add(&mut self.tree[ctx], &mut self.freq[ctx], sym, 0x20);
        if self.esc[ctx] as u32 + total as u32 >= 0x4000 {
            self.esc[ctx] = (self.esc[ctx] >> 2).wrapping_add(1);
            rescale(&mut self.tree[ctx], &mut self.freq[ctx]);
        }
    }

    /// `0x40c35c`.
    #[inline]
    fn decode_sym(&mut self, ctx: usize) -> Result<u8, DecodeError> {
        let e: Option<usize> = self.excl.map(|p| self.win[p] as usize);
        let mut c = ctx;
        let mut bx: u16 = self.tree[c][0];
        if let Some(e) = e {
            bx = bx.wrapping_sub(self.freq[c][e]);
        }
        let v: u32;
        if bx == 0 {
            c = O0;
            bx = self.tree[c][0];
            if let Some(e) = e {
                bx = bx.wrapping_sub(self.freq[c][e]);
            }
            v = self.rc.freq(bx as u32)?;
        } else {
            let tot = bx as u32 + self.esc[ctx] as u32;
            v = self.rc.freq(tot)?;
            if (v as u16) >= bx {
                self.rc.decode(bx as u32, tot);
                return self.decode_escaped(ctx, e);
            }
        }
        // Fenwick search; symbols are laid out in descending order.  `idx`
        // only ever gains bits below the current `step`, so `idx | step` is
        // the next node.
        let t = &self.tree[c];
        let f = &self.freq[c];
        let mut bx = bx.wrapping_sub(v as u16);
        let mut idx = 0u8;
        match e {
            Some(e) => {
                let fe = f[e];
                let mut lim = e as u32;
                let mut step = 0x80u8;
                while step != 0 {
                    let n = idx | step;
                    let node = t[n as usize];
                    if n as u32 <= lim {
                        if bx > node {
                            idx = n;
                            bx = bx.wrapping_sub(node);
                        }
                    } else if (node as u32) < bx as u32 + fe as u32 {
                        idx = n;
                        bx = bx.wrapping_sub(node.wrapping_sub(fe));
                        lim = u32::MAX;
                    }
                    step >>= 1;
                }
            }
            None => {
                let mut step = 0x80u8;
                while step != 0 {
                    let n = idx | step;
                    let node = t[n as usize];
                    if bx > node {
                        idx = n;
                        bx = bx.wrapping_sub(node);
                    }
                    step >>= 1;
                }
            }
        }
        let bx = bx.wrapping_add(v as u16) as u32;
        let low = bx.wrapping_sub(f[idx as usize] as u32);
        self.rc.decode(low, bx);
        Ok(idx)
    }

    /// Escape branch of `0x40c35c` (`0x40c4a4`): order-0 with exclusion of the
    /// symbols seen in `ctx` and of the excluded byte.
    ///
    /// The original walks the symbols from 255 down, skipping excluded ones and
    /// summing order-0 frequencies until the sum exceeds the target.  Here the
    /// excluded frequencies are zeroed in a scratch copy (a branch-free pass)
    /// and the walk first skips whole 16-symbol blocks.  Zero entries cannot
    /// end the walk, and no partial sum can wrap (all order-0 frequencies add
    /// up to `tree[O0][0] < 0x4000`), so the result is the same.
    #[inline]
    fn decode_escaped(&mut self, ctx: usize, e: Option<usize>) -> Result<u8, DecodeError> {
        let fc = &self.freq[ctx];
        let fo = &self.freq[O0];
        let mut m = [0u16; 256]; // order-0 frequency, 0 when excluded
        let mut blk = [0u16; 16]; // sums of m over 16-symbol blocks
        let mut s: u16 = 0; // sum of excluded frequencies
        for (b, bs) in blk.iter_mut().enumerate() {
            for j in 16 * b..16 * b + 16 {
                let seen = fc[j] != 0;
                let x = if seen { 0 } else { fo[j] };
                s = s.wrapping_add(fo[j] - x);
                m[j] = x;
                *bs = bs.wrapping_add(x);
            }
        }
        if let Some(e) = e {
            if fc[e] == 0 {
                s = s.wrapping_add(fo[e]);
                blk[e / 16] = blk[e / 16].wrapping_sub(fo[e]);
                m[e] = 0;
            }
        }
        let tot = (self.tree[O0][0] as u32).wrapping_sub(s as u32);
        let v = self.rc.freq(tot)?;
        let cx = v as u16 as u32;
        let mut bx: u32 = 0;
        let mut b = 16;
        loop {
            if b == 0 {
                return Err(DecodeError::Corrupt("lzp: escape symbol out of range"));
            }
            b -= 1;
            if bx + blk[b] as u32 > cx {
                break;
            }
            bx += blk[b] as u32;
        }
        let mut k = 16 * b + 16;
        loop {
            k -= 1;
            bx += m[k] as u32;
            if bx > cx {
                break;
            }
        }
        let high = bx;
        let low = high - m[k] as u32;
        self.rc.decode(low, high);
        Ok(k as u8)
    }

    #[inline]
    fn put(&mut self, c: u8) {
        let p = self.pos as usize;
        self.win[p] = c;
        if p < 0x100 {
            self.win[p + self.dict as usize] = c;
        }
        self.out[self.olen] = !c;
        self.olen += 1;
        self.hist = (self.hist << 8).wrapping_add(c as u32);
        self.pos = (self.pos + 1) & self.mask;
    }

    /// Copy `len` bytes (`0` = 256) from window position `src` to the output.
    fn copy_match(&mut self, src: u32, len: u8) {
        let n = if len == 0 { 256 } else { len as usize };
        let p = self.pos as usize;
        let s = src as usize;
        let dict = self.dict as usize;
        let back = (self.pos.wrapping_sub(src) & self.mask) as usize;
        // A match never starts within 0x100 bytes ahead of `pos`, so when the
        // source also ends before `pos` the two ranges are disjoint.  The
        // source may run into the mirror at the end of the window, which holds
        // positions the copy does not write.
        if back >= n && p + n <= dict && s + n <= self.win.len() {
            self.win.copy_within(s..s + n, p);
            if p < 0x100 {
                let e = (p + n).min(0x100);
                self.win.copy_within(p..e, p + dict);
            }
            let w = &self.win[p..p + n];
            for (o, &c) in self.out[self.olen..self.olen + n].iter_mut().zip(w) {
                *o = !c;
            }
            self.olen += n;
            for &c in &w[n.saturating_sub(4)..] {
                self.hist = (self.hist << 8).wrapping_add(c as u32);
            }
            self.pos = ((p + n) as u32) & self.mask;
        } else {
            let mut src = src;
            for _ in 0..n {
                let c = self.win[src as usize];
                self.put(c);
                src = (src + 1) & self.mask;
            }
        }
    }

    /// `0x40c6e1`.
    fn literal(&mut self, ctx: usize) -> Result<(), DecodeError> {
        let sym = self.decode_sym(ctx)?;
        self.update(ctx, sym);
        self.excl = None;
        if self.cand != 0xffff_ffff && sym == self.win[self.cand as usize] {
            self.excl = Some(((self.cand + 1) & self.mask) as usize);
        }
        self.put(sym);
        Ok(())
    }

    #[inline]
    fn bump_flag(&mut self, i: usize, bit0: bool) {
        let f = &mut self.flag[i];
        if bit0 {
            f.0 = f.0.wrapping_add(0x40);
        }
        f.1 = f.1.wrapping_add(0x40);
        if f.1 >= 0x4000 {
            f.0 = (f.0 + 1) >> 1;
            f.1 = (f.1 + 2) >> 1;
        }
    }

    /// `0x40c805`: returns true when a match was copied.
    fn try_match(&mut self) -> Result<bool, DecodeError> {
        let h = self.hist;
        let hidx = hash_index(h);
        let mut kind: usize = 0;
        let mut valid = false;
        self.cand = 0xffff_ffff;
        let mut cand = self.hash[hidx][0];
        if self.cont != 0 {
            cand = self.pos.wrapping_sub(self.dist) & self.mask;
            kind = 0x30 + (self.cont > 2) as usize;
        }
        if kind == 0 {
            valid = cand != 0xffff_ffff && self.hash[hidx][1] == h;
            if valid {
                kind = 1;
            } else {
                cand = self.pos.wrapping_sub(self.dist) & self.mask;
                if (cand.wrapping_sub(self.pos) & self.mask) >= 0x104 {
                    let a = (cand.wrapping_sub(4) & self.mask) as usize;
                    let w = &self.win[a..a + 4];
                    let x = (w[0] as u32) << 24 | (w[1] as u32) << 16 | (w[2] as u32) << 8 | w[3] as u32;
                    if (x & 0xffff) == (h & 0xffff) || (x & 0xffff_00ff) == (h & 0xffff_00ff) || (x & 0xffff_ff00) == (h & 0xffff_ff00) {
                        kind = 9;
                    }
                }
                if kind == 0 {
                    cand = self.o2[(h & 0xffff) as usize];
                    if cand != 0xffff_ffff {
                        kind = 0x11;
                    }
                }
            }
        }
        self.hash[hidx] = [self.pos, h];
        self.o2[(h & 0xffff) as usize] = self.pos;
        if kind == 0 || (cand.wrapping_sub(self.pos) & self.mask) < 0x100 {
            self.cont = 0;
            return Ok(false);
        }
        if self.cont == 0 {
            let adj: usize = if self.hlen[hidx] != 0 { usize::MAX } else { 0x17 };
            kind = kind.wrapping_add(adj).wrapping_add(self.fstate as usize);
        }
        if kind >= 50 {
            return Err(DecodeError::Corrupt("lzp: flag model index"));
        }
        let cu = cand as usize;
        if let Some(p) = self.excl {
            if self.win[p] == self.win[cu] {
                self.bump_flag(kind, false);
                self.fstate = FSTATE_NEXT[2 * self.fstate as usize + 1];
                self.cont = 0;
                return Ok(false);
            }
        }
        let mut ctx2 = (self.win[cu] as usize) << 8; // < 0x10000
        let n1 = (cand + 1) & self.mask;
        if n1 != self.pos {
            ctx2 += self.win[n1 as usize] as usize;
        }
        self.cand = cand;
        let (c0, tot) = self.flag[kind];
        if tot == 0 {
            return Err(DecodeError::Corrupt("lzp: zero total"));
        }
        self.rc.range /= tot as u32;
        if self.rc.range == 0 {
            return Err(DecodeError::Corrupt("lzp: range underflow"));
        }
        let bit = !self.rc.below(c0 as u32);
        if bit {
            self.rc.decode(c0 as u32, tot as u32);
        } else {
            self.rc.decode(0, c0 as u32);
        }
        self.bump_flag(kind, !bit);
        self.fstate = FSTATE_NEXT[2 * self.fstate as usize + bit as usize];
        if bit {
            self.hlen[hidx] = 0;
            self.clen[ctx2] = 0;
            self.cont = 0;
            return Ok(false);
        }
        // match length
        let prev = self.clen[ctx2] as u32;
        let grp = if self.cont != 0 {
            8 + (self.cont > 2) as usize
        } else if valid {
            len_group(self.hlen[hidx])
        } else {
            len_group(prev as u8)
        };
        let lenp = &mut self.lenp[grp];
        let mut s: u32 = 6;
        let mut len: u8 = 0xff;
        loop {
            // s < 256 (LEN_TREE holds bytes)
            let pi = (((prev <= s) as usize) << 8) | s as usize;
            let p = lenp[pi];
            self.rc.range >>= 12;
            if self.rc.range == 0 {
                return Err(DecodeError::Corrupt("lzp: range underflow"));
            }
            if self.rc.below(p) {
                len = s as u8;
                lenp[pi] = p + ((0x1000 - p) >> 6);
                self.rc.decode(0, p);
            } else {
                lenp[pi] = p - (p >> 6);
                self.rc.decode(p, 0x1000);
            }
            s = LEN_TREE[2 * s as usize + (len as u32 > s) as usize] as u32;
            if s == 0 {
                break;
            }
        }
        self.hlen[hidx] = len;
        self.clen[ctx2] = len;
        self.dist = self.pos.wrapping_sub(cand) & self.mask;
        if len != 0xff {
            self.excl = Some((cand.wrapping_add(len as u32) & self.mask) as usize);
            self.cont = 0;
        } else {
            self.excl = None;
            self.cont += 1;
        }
        self.copy_match(cand, len);
        Ok(true)
    }

    fn run(mut self) -> Result<Vec<u8>, DecodeError> {
        self.rc.init();
        loop {
            if (self.olen as u32) >= self.reset_at {
                self.reset();
            }
            // The literal context is fixed before the match attempt (which
            // leaves `hist` alone when it fails); fetch its model meanwhile.
            let ctx = literal_ctx(self.hist);
            for line in self.tree[ctx].chunks(32) {
                touch(&line[0]);
            }
            if !self.try_match()? {
                self.literal(ctx)?;
            }
            if self.olen >= self.out_len {
                break;
            }
            // The original sets error 3 (0x40af95) on the first read past the end of the
            // input and stops after the current step; valid streams are consumed exactly.
            if self.rc.pos > self.rc.input.len() {
                return Err(DecodeError::InputExhausted);
            }
        }
        if self.rc.pos > self.rc.input.len() {
            return Err(DecodeError::InputExhausted);
        }
        self.out.truncate(self.out_len);
        Ok(self.out)
    }
}

pub fn decode(method: u8, input: &[u8], out_len: usize, file_ends: Option<&[u32]>) -> Result<Vec<u8>, DecodeError> {
    if !(0x08..=0x17).contains(&method) {
        return Err(DecodeError::UnknownMethod(method));
    }
    if out_len == 0 {
        return Ok(Vec::new());
    }
    Lzp::new(method, input, out_len, file_ends).run()
}
