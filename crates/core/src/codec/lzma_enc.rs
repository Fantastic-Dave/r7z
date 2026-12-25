//! LZMA and LZMA2 encoders. The optimal parser follows the one in 7-Zip's
//! LzmaEnc.c, so ratios match the original at the same settings.
use crate::error::*;
use crate::io::*;
use std::io::{self, Read, Write};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

#[derive(Clone, Copy, Debug)]
pub struct LzmaProps {
    pub dict: u32,
    pub lc: u32,
    pub lp: u32,
    pub pb: u32,
    pub fb: usize,
    pub mc: u32,
    /// Optimal parsing (`a=1`) or the fast greedy one.
    pub optimal: bool,
    /// Binary tree match finder, otherwise hash chains.
    pub bt: bool,
    /// Hash length 2, 3 or 4.
    pub hash_bytes: u32,
    /// Run the match finder on its own thread.
    pub mf_thread: bool,
    pub end_marker: bool,
}
impl LzmaProps {
    pub fn level(level: u32) -> Self {
        let level = level.min(9);
        let optimal = level >= 5;
        let fb = if level < 7 { 32 } else { 64 };
        LzmaProps {
            dict: if level <= 4 { 1 << (level * 2 + 16) } else if level <= 8 { 1 << (level + 20) } else { 1 << 28 },
            lc: 3,
            lp: 0,
            pb: 2,
            fb,
            mc: (16 + (fb as u32 >> 1)) >> if optimal { 0 } else { 1 },
            optimal,
            bt: optimal,
            hash_bytes: 4,
            mf_thread: false,
            end_marker: false,
        }
    }
    /// Shrink the dictionary when the input is known to be smaller.
    pub fn reduce(mut self, size: u64) -> Self {
        if (self.dict as u64) > size {
            let mut d = 4096u32;
            while (d as u64) < size && d < self.dict {
                // Only 2^n and 3*2^n are used, as LZMA2 can store just those.
                d = if d & (d - 1) == 0 { d / 2 * 3 } else { d / 3 * 4 };
            }
            self.dict = d.min(self.dict);
        }
        self
    }
    pub fn blob(&self) -> [u8; 5] {
        let d = self.dict.to_le_bytes();
        [((self.pb * 5 + self.lp) * 9 + self.lc) as u8, d[0], d[1], d[2], d[3]]
    }
    pub fn lzma2_prop(&self) -> u8 {
        (0..40).find(|&p| super::lzma_dec::lzma2_dict(p).unwrap() >= self.dict).unwrap_or(40)
    }
    /// Rough memory for one encoder, in bytes.
    pub fn mem(&self) -> u64 {
        let d = self.dict as u64;
        d * if self.bt { 8 } else { 4 } + hash_size(self.dict) as u64 * 4 + (6 << 20)
    }
}

fn hash_size(dict: u32) -> usize {
    let mut h = dict.max(2) - 1;
    h |= h >> 1;
    h |= h >> 2;
    h |= h >> 4;
    h |= h >> 8;
    h |= h >> 16;
    h >>= 1;
    h |= 0xffff;
    if h > 1 << 24 {
        h >>= 1;
    }
    h as usize + 1
}

// ---------------------------------------------------------------- matches

const H2: usize = 1 << 10;
const H3: usize = 1 << 16;
const MAXLEN: usize = 273;

struct MatchFinder {
    /// h2 | h3 | main
    head: Vec<u32>,
    son: Vec<u32>,
    mask: u32,
    cyc: usize,
    cyc_size: usize,
    pos: u32,
    bt: bool,
    fb: usize,
    mc: u32,
    hb: u32,
    crc: [u32; 256],
}
impl MatchFinder {
    fn new(p: &LzmaProps) -> Self {
        let mut crc = [0u32; 256];
        for i in 0..256u32 {
            let mut r = i;
            for _ in 0..8 {
                r = r >> 1 ^ (0xEDB88320 & 0u32.wrapping_sub(r & 1));
            }
            crc[i as usize] = r;
        }
        let hs = hash_size(p.dict);
        let cyc_size = p.dict as usize + 1;
        MatchFinder {
            head: vec![0; H2 + H3 + hs],
            son: vec![0; if p.bt { cyc_size * 2 } else { cyc_size }],
            mask: hs as u32 - 1,
            cyc: 0,
            cyc_size,
            pos: cyc_size as u32,
            bt: p.bt,
            fb: p.fb,
            mc: p.mc,
            hb: p.hash_bytes,
            crc,
        }
    }
    fn normalize(&mut self) {
        let sub = self.pos - self.cyc_size as u32;
        for v in self.head.iter_mut().chain(self.son.iter_mut()) {
            *v = v.saturating_sub(sub);
        }
        self.pos -= sub;
    }
    #[inline]
    fn step(&mut self) {
        self.cyc += 1;
        if self.cyc == self.cyc_size {
            self.cyc = 0;
        }
        self.pos += 1;
        if self.pos >= u32::MAX - 1 {
            self.normalize();
        }
    }
    /// Find matches at `cur`; pushes (len, dist-1) with increasing lengths.
    /// With `out` absent only the tables are updated.
    #[inline]
    fn get(&mut self, buf: &[u8], at: usize, end: usize, mut out: Option<&mut Vec<u32>>) {
        let lim = (end - at).min(self.fb);
        if lim < 4 {
            self.short(buf, at, lim, out);
            self.step();
            return;
        }
        let cur = &buf[at..at + lim];
        let t = self.crc[cur[0] as usize] ^ cur[1] as u32;
        let h2 = t as usize & (H2 - 1);
        let t = t ^ (cur[2] as u32) << 8;
        let h3 = H2 + (t as usize & (H3 - 1));
        let hv = H2 + H3 + ((t ^ self.crc[cur[3] as usize] << 5) & self.mask) as usize;
        let pos = self.pos;
        let (c2, c3, c4) = (self.head[h2], self.head[h3], self.head[hv]);
        self.head[h2] = pos;
        self.head[h3] = pos;
        self.head[hv] = pos;
        let mut best = 1usize;
        if let Some(o) = out.as_deref_mut() {
            let cs = self.cyc_size as u32;
            let mut d = pos - c2;
            if self.hb == 2 || self.hb >= 2 {
                if d < cs && buf[at - d as usize] == cur[0] && buf[at - d as usize + 1] == cur[1] {
                    best = 2;
                    o.extend_from_slice(&[2, d - 1]);
                }
                let d3 = pos - c3;
                if d3 != d && d3 < cs && buf[at - d3 as usize] == cur[0] && buf[at - d3 as usize + 1] == cur[1] && buf[at - d3 as usize + 2] == cur[2] {
                    best = 3;
                    o.extend_from_slice(&[3, d3 - 1]);
                    d = d3;
                }
                if best > 1 {
                    let m = &buf[at - d as usize..];
                    while best < lim && m[best] == cur[best] {
                        best += 1;
                    }
                    let n = o.len();
                    o[n - 2] = best as u32;
                    if best == lim {
                        if self.bt {
                            self.bt_walk(buf, at, lim, c4, best, None);
                        } else {
                            self.son[self.cyc] = c4;
                        }
                        self.step();
                        return;
                    }
                }
                best = best.max(3);
            }
        }
        if self.bt {
            self.bt_walk(buf, at, lim, c4, best, out);
        } else {
            self.son[self.cyc] = c4;
            if let Some(o) = out {
                self.hc_walk(buf, at, lim, c4, best, o);
            }
        }
        self.step();
    }
    /// Fewer than four bytes left: only the short hashes apply.
    fn short(&mut self, buf: &[u8], at: usize, lim: usize, out: Option<&mut Vec<u32>>) {
        self.son[if self.bt { self.cyc * 2 } else { self.cyc }] = 0;
        if self.bt {
            self.son[self.cyc * 2 + 1] = 0;
        }
        if lim < 2 {
            return;
        }
        let cur = &buf[at..at + lim];
        let t = self.crc[cur[0] as usize] ^ cur[1] as u32;
        let h2 = t as usize & (H2 - 1);
        let c = self.head[h2];
        self.head[h2] = self.pos;
        let d = self.pos - c;
        if let Some(o) = out {
            if d < self.cyc_size as u32 {
                let m = &buf[at - d as usize..];
                let n = cur.iter().zip(m).take_while(|(a, b)| a == b).count();
                if n >= 2 {
                    o.extend_from_slice(&[n as u32, d - 1]);
                }
            }
        }
    }
    fn hc_walk(&self, buf: &[u8], at: usize, lim: usize, mut c: u32, mut best: usize, out: &mut Vec<u32>) {
        let cur = &buf[at..at + lim];
        let mut n = self.mc;
        while n > 0 {
            n -= 1;
            let d = self.pos - c;
            if d >= self.cyc_size as u32 {
                return;
            }
            let d_us = d as usize;
            c = self.son[if d_us > self.cyc { self.cyc + self.cyc_size - d_us } else { self.cyc - d_us }];
            let m = &buf[at - d_us..at - d_us + lim];
            if m[best] == cur[best] && m[0] == cur[0] {
                let l = common(cur, m, 0);
                if l > best {
                    best = l;
                    out.extend_from_slice(&[l as u32, d - 1]);
                    if l == lim {
                        return;
                    }
                }
            }
        }
    }
    #[inline]
    fn bt_walk(&mut self, buf: &[u8], at: usize, lim: usize, mut c: u32, mut best: usize, mut out: Option<&mut Vec<u32>>) {
        let cur = &buf[at..at + lim];
        let (cyc, cs, pos) = (self.cyc, self.cyc_size, self.pos);
        let son = &mut self.son[..];
        let mut p0 = cyc * 2 + 1;
        let mut p1 = cyc * 2;
        let (mut l0, mut l1) = (0usize, 0usize);
        let mut n = self.mc;
        loop {
            let d = pos - c;
            if n == 0 || d >= cs as u32 {
                son[p0] = 0;
                son[p1] = 0;
                return;
            }
            n -= 1;
            let du = d as usize;
            let pair = 2 * if du > cyc { cyc + cs - du } else { cyc - du };
            let m = &buf[at - du..at - du + lim];
            let mut l = l0.min(l1);
            if m[l] == cur[l] {
                l = common(cur, m, l + 1);
                if l > best {
                    best = l;
                    if let Some(o) = out.as_deref_mut() {
                        o.extend_from_slice(&[l as u32, d - 1]);
                    }
                }
                if l == lim {
                    son[p1] = son[pair];
                    son[p0] = son[pair + 1];
                    return;
                }
            }
            if m[l] < cur[l] {
                son[p1] = c;
                p1 = pair + 1;
                c = son[p1];
                l1 = l;
            } else {
                son[p0] = c;
                p0 = pair;
                c = son[p0];
                l0 = l;
            }
        }
    }
}
/// Length of the common prefix, given that the first `i` bytes match.
#[inline]
fn common(a: &[u8], b: &[u8], mut i: usize) -> usize {
    let n = a.len().min(b.len());
    while i + 8 <= n {
        let x = u64::from_le_bytes(a[i..i + 8].try_into().unwrap()) ^ u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        if x != 0 {
            return i + (x.trailing_zeros() >> 3) as usize;
        }
        i += 8;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

/// Match lists computed ahead on another thread.
/// Each record is a count followed by that many words.
struct Piped {
    rx: Receiver<Vec<u32>>,
    back: SyncSender<Vec<u32>>,
    cur: Vec<u32>,
    at: usize,
}
enum Finder {
    Own(MatchFinder),
    Piped(Piped),
}
impl Finder {
    #[inline]
    fn get(&mut self, buf: &[u8], at: usize, end: usize, out: &mut Vec<u32>) {
        out.clear();
        match self {
            Finder::Own(m) => m.get(buf, at, end, Some(out)),
            Finder::Piped(p) => {
                p.fetch();
                let n = p.cur[p.at] as usize;
                out.extend_from_slice(&p.cur[p.at + 1..p.at + 1 + n]);
                p.at += n + 1;
            }
        }
    }
    fn skip(&mut self, buf: &[u8], at: usize, end: usize, n: usize) {
        match self {
            Finder::Own(m) => {
                for i in 0..n {
                    m.get(buf, at + i, end, None);
                }
            }
            Finder::Piped(p) => {
                for _ in 0..n {
                    p.fetch();
                    p.at += p.cur[p.at] as usize + 1;
                }
            }
        }
    }
}
impl Piped {
    #[inline]
    fn fetch(&mut self) {
        if self.at >= self.cur.len() {
            let next = self.rx.recv().unwrap_or_else(|_| vec![0; 1 << 12]);
            let old = std::mem::replace(&mut self.cur, next);
            let _ = self.back.try_send(old);
            self.at = 0;
        }
    }
}
fn mf_thread(p: LzmaProps, buf: &[u8], tx: SyncSender<Vec<u32>>, back: Receiver<Vec<u32>>) {
    let mut mf = MatchFinder::new(&p);
    let mut at = 0;
    let mut tmp = Vec::new();
    while at < buf.len() {
        let mut v = back.try_recv().unwrap_or_default();
        v.clear();
        while at < buf.len() && v.len() < 1 << 14 {
            tmp.clear();
            mf.get(buf, at, buf.len(), Some(&mut tmp));
            v.push(tmp.len() as u32);
            v.extend_from_slice(&tmp);
            at += 1;
        }
        if tx.send(v).is_err() {
            return;
        }
    }
}

// ----------------------------------------------------------- range coder

#[derive(Clone)]
struct RangeEnc {
    low: u64,
    range: u32,
    cache: u8,
    cache_size: u64,
    out: Vec<u8>,
}
impl RangeEnc {
    fn new() -> Self {
        RangeEnc { low: 0, range: !0, cache: 0, cache_size: 0, out: Vec::new() }
    }
    fn reset(&mut self) {
        self.low = 0;
        self.range = !0;
        self.cache = 0;
        self.cache_size = 0;
    }
    #[inline]
    fn shift_low(&mut self) {
        if (self.low as u32) < 0xff000000 || self.low >> 32 != 0 {
            let carry = (self.low >> 32) as u8;
            self.out.push(self.cache.wrapping_add(carry));
            while self.cache_size > 0 {
                self.out.push(0xffu8.wrapping_add(carry));
                self.cache_size -= 1;
            }
            self.cache = (self.low >> 24) as u8;
        } else {
            self.cache_size += 1;
        }
        self.low = (self.low & 0xffffff) << 8;
    }
    fn flush(&mut self) {
        for _ in 0..5 {
            self.shift_low();
        }
    }
    #[inline]
    fn bit(&mut self, p: &mut u16, b: u32) {
        let t = *p as u32;
        let bound = (self.range >> 11) * t;
        if b == 0 {
            self.range = bound;
            *p = (t + ((2048 - t) >> 5)) as u16;
        } else {
            self.low += bound as u64;
            self.range -= bound;
            *p = (t - (t >> 5)) as u16;
        }
        if self.range < 1 << 24 {
            self.range <<= 8;
            self.shift_low();
        }
    }
    fn direct(&mut self, v: u32, mut n: u32) {
        while n > 0 {
            n -= 1;
            self.range >>= 1;
            self.low += (self.range & 0u32.wrapping_sub(v >> n & 1)) as u64;
            if self.range < 1 << 24 {
                self.range <<= 8;
                self.shift_low();
            }
        }
    }
    fn tree(&mut self, t: &mut [u16], bits: u32, sym: u32) {
        let mut m = 1usize;
        for i in (0..bits).rev() {
            let b = sym >> i & 1;
            self.bit(&mut t[m], b);
            m = m << 1 | b as usize;
        }
    }
    fn rtree(&mut self, t: &mut [u16], bits: u32, mut sym: u32) {
        let mut m = 1usize;
        for _ in 0..bits {
            let b = sym & 1;
            sym >>= 1;
            self.bit(&mut t[m], b);
            m = m << 1 | b as usize;
        }
    }
    fn pending(&self) -> usize {
        self.out.len() + self.cache_size as usize + 5
    }
}

// -------------------------------------------------------------- encoder

const INIT: u16 = 1024;
const NOPTS: usize = 1 << 11;
const INF: u32 = 1 << 30;
const LIT: u32 = !0;
const REP_COUNT: i32 = 64;

#[derive(Clone)]
struct LenEnc {
    choice: u16,
    choice2: u16,
    low: [u16; 128],
    mid: [u16; 128],
    high: [u16; 256],
}
impl LenEnc {
    fn new() -> Self {
        LenEnc { choice: INIT, choice2: INIT, low: [INIT; 128], mid: [INIT; 128], high: [INIT; 256] }
    }
    fn encode(&mut self, rc: &mut RangeEnc, len: usize, ps: usize) {
        let s = (len - 2) as u32;
        if s < 8 {
            rc.bit(&mut self.choice, 0);
            rc.tree(&mut self.low[ps * 8..ps * 8 + 8], 3, s);
        } else if s < 16 {
            rc.bit(&mut self.choice, 1);
            rc.bit(&mut self.choice2, 0);
            rc.tree(&mut self.mid[ps * 8..ps * 8 + 8], 3, s - 8);
        } else {
            rc.bit(&mut self.choice, 1);
            rc.bit(&mut self.choice2, 1);
            rc.tree(&mut self.high, 8, s - 16);
        }
    }
}
type LenPrices = Box<[[u32; 272]; 16]>;

#[derive(Clone)]
struct State {
    is_match: [[u16; 16]; 12],
    is_rep: [u16; 12],
    g0: [u16; 12],
    g1: [u16; 12],
    g2: [u16; 12],
    rep0long: [[u16; 16]; 12],
    slot: [[u16; 64]; 4],
    spec: [u16; 128],
    align: [u16; 16],
    len: LenEnc,
    rep_len: LenEnc,
    lit: Vec<u16>,
    state: usize,
    reps: [u32; 4], // distance (1 based)
}
impl State {
    fn new(p: &LzmaProps) -> Self {
        State {
            is_match: [[INIT; 16]; 12],
            is_rep: [INIT; 12],
            g0: [INIT; 12],
            g1: [INIT; 12],
            g2: [INIT; 12],
            rep0long: [[INIT; 16]; 12],
            slot: [[INIT; 64]; 4],
            spec: [INIT; 128],
            align: [INIT; 16],
            len: LenEnc::new(),
            rep_len: LenEnc::new(),
            lit: vec![INIT; 0x300 << (p.lc + p.lp)],
            state: 0,
            reps: [1; 4],
        }
    }
}

#[derive(Clone, Copy)]
struct Opt {
    price: u32,
    state: u8,
    /// 0: normal, 1: LIT then rep0, >1: match of extra-1, LIT, rep0
    extra: u16,
    len: u32,
    dist: u32,
    reps: [u32; 4],
}

static PRICES: std::sync::OnceLock<[u32; 128]> = std::sync::OnceLock::new();
fn prices() -> &'static [u32; 128] {
    PRICES.get_or_init(|| {
        let mut t = [0u32; 128];
        for i in 0..128u32 {
            let mut w = (i << 4) + 8;
            let mut bits = 0;
            for _ in 0..4 {
                w = w * w;
                bits <<= 1;
                while w >= 1 << 16 {
                    w >>= 1;
                    bits += 1;
                }
            }
            t[i as usize] = (11 << 4) - 15 - bits;
        }
        t
    })
}
#[inline(always)]
fn pr(t: &[u32; 128], p: u16, b: u32) -> u32 {
    t[((p as u32 ^ (0u32.wrapping_sub(b) & 2047)) >> 4) as usize & 127]
}
#[inline(always)]
fn p0(t: &[u32; 128], p: u16) -> u32 {
    t[(p >> 4) as usize & 127]
}
#[inline(always)]
fn p1(t: &[u32; 128], p: u16) -> u32 {
    t[((p ^ 2047) >> 4) as usize & 127]
}
#[inline]
fn lit_price(t: &[u32; 128], probs: &[u16; 0x300], sym: u8) -> u32 {
    let mut s = sym as usize | 0x100;
    let mut r = 0;
    while s > 1 {
        r += pr(t, probs[s >> 1], s as u32 & 1);
        s >>= 1;
    }
    r
}
#[inline]
fn lit_price_m(t: &[u32; 128], probs: &[u16; 0x300], sym: u8, mut mb: u32) -> u32 {
    let mut offs = 0x100u32;
    let mut s = sym as u32 | 0x100;
    let mut r = 0;
    while s < 0x10000 {
        mb <<= 1;
        r += pr(t, probs[((offs + (mb & offs) + (s >> 8)) as usize).min(0x2ff)], s >> 7 & 1);
        s <<= 1;
        offs &= !(mb ^ s);
    }
    r
}
#[inline(always)]
fn slot_of(d: u32) -> u32 {
    if d < 4 {
        return d;
    }
    let n = 31 - d.leading_zeros();
    n * 2 + (d >> (n - 1) & 1)
}
#[inline(always)]
fn lps(len: usize) -> usize {
    (len - 2).min(3)
}
const NEXT_LIT: [u8; 12] = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 4, 5];
const NEXT_MATCH: [u8; 12] = [7, 7, 7, 7, 7, 7, 7, 10, 10, 10, 10, 10];
const NEXT_REP: [u8; 12] = [8, 8, 8, 8, 8, 8, 8, 11, 11, 11, 11, 11];
const NEXT_SHORT: [u8; 12] = [9, 9, 9, 9, 9, 9, 9, 11, 11, 11, 11, 11];

pub(crate) struct Encoder<'a> {
    props: LzmaProps,
    st: State,
    rc: RangeEnc,
    mf: Finder,
    /// Input window; either the whole block or a sliding buffer.
    win: std::borrow::Cow<'a, [u8]>,
    src: Option<&'a mut dyn Read>,
    end: usize,
    src_eof: bool,
    /// Next byte the match finder will look at.
    mf_at: usize,
    /// How far the match finder is ahead of the encoder.
    ahead: usize,
    /// Position since the last dictionary reset, for contexts.
    pos: u64,
    matches: Vec<u32>,
    longest: usize,
    opt: Vec<Opt>,
    opt_cur: usize,
    opt_end: usize,
    dist_prices: Box<[[u32; 128]; 4]>,
    slot_prices: [[u32; 64]; 4],
    align_prices: [u32; 16],
    len_prices: LenPrices,
    rep_len_prices: LenPrices,
    match_count: u32,
    rep_count: i32,
    dist_slots: usize,
    t: &'static [u32; 128],
}

impl<'a> Encoder<'a> {
    fn build(props: LzmaProps, mf: Finder, win: std::borrow::Cow<'a, [u8]>, src: Option<&'a mut dyn Read>) -> Self {
        let end = if src.is_some() { 0 } else { win.len() };
        let mut ds = 7;
        while ds < 32 && (props.dict as u64) > 1u64 << ds {
            ds += 1;
        }
        let mut e = Encoder {
            props,
            st: State::new(&props),
            rc: RangeEnc::new(),
            mf,
            end,
            src_eof: src.is_none(),
            win,
            src,
            mf_at: 0,
            ahead: 0,
            pos: 0,
            matches: Vec::with_capacity(600),
            longest: 0,
            opt: vec![Opt { price: INF, state: 0, extra: 0, len: 0, dist: 0, reps: [0; 4] }; NOPTS + 300],
            opt_cur: 0,
            opt_end: 0,
            dist_prices: Box::new([[0; 128]; 4]),
            slot_prices: [[0; 64]; 4],
            align_prices: [0; 16],
            len_prices: Box::new([[0; 272]; 16]),
            rep_len_prices: Box::new([[0; 272]; 16]),
            match_count: 0,
            rep_count: REP_COUNT,
            dist_slots: ds * 2,
            t: prices(),
        };
        e.refresh_all();
        e
    }
    fn refresh_all(&mut self) {
        if self.props.optimal {
            self.fill_dist();
            self.fill_len(false);
            self.fill_len(true);
        }
        self.match_count = 0;
        self.rep_count = REP_COUNT;
    }
    /// Keep at least `NOPTS + 300` bytes of lookahead, sliding if necessary.
    fn feed(&mut self) -> io::Result<()> {
        const LOOK: usize = NOPTS + 600;
        let Some(src) = self.src.as_mut() else { return Ok(()) };
        if self.src_eof || self.end - self.mf_at >= LOOK {
            return Ok(());
        }
        let win = self.win.to_mut();
        let keep = self.props.dict as usize + NOPTS + 300;
        if win.len() - self.end < LOOK && self.mf_at > keep {
            let cut = self.mf_at - keep;
            win.copy_within(cut..self.end, 0);
            self.end -= cut;
            self.mf_at -= cut;
        }
        while self.end - self.mf_at < LOOK && !self.src_eof {
            let e = self.end;
            let n = src.read(&mut win[e..])?;
            self.end += n;
            self.src_eof = n == 0;
        }
        Ok(())
    }
    #[inline]
    fn avail(&self) -> usize {
        self.end - self.mf_at
    }
    fn at_end(&self) -> bool {
        self.ahead == 0 && self.mf_at == self.end
    }
    fn move_pos(&mut self, n: usize) {
        if n > 0 {
            self.mf.skip(&self.win, self.mf_at, self.end, n);
            self.mf_at += n;
            self.ahead += n;
        }
    }
    /// Advance the match finder by one and return the longest match length.
    #[inline]
    fn read_matches(&mut self) -> usize {
        self.mf.get(&self.win, self.mf_at, self.end, &mut self.matches);
        self.mf_at += 1;
        self.ahead += 1;
        let n = self.matches.len();
        if n == 0 {
            return 0;
        }
        let mut len = self.matches[n - 2] as usize;
        if len == self.props.fb {
            let c = self.mf_at - 1;
            let m = c - self.matches[n - 1] as usize - 1;
            let lim = (self.end - c).min(MAXLEN);
            len = common(&self.win[c..c + lim], &self.win[m..m + lim], len);
        }
        len
    }
    fn lit_ctx(&self, pos: u64, prev: u8) -> usize {
        let lp = (pos as usize) & ((1 << self.props.lp) - 1);
        0x300 * ((lp << self.props.lc) + (prev as usize >> (8 - self.props.lc)))
    }
    #[inline]
    fn lits(&self, pos: u64, prev: u8) -> &[u16; 0x300] {
        let c = self.lit_ctx(pos, prev);
        (&self.st.lit[c..c + 0x300]).try_into().unwrap()
    }
    fn fill_len(&mut self, rep: bool) {
        let t = self.t;
        let (e, out) = if rep { (&self.st.rep_len, &mut self.rep_len_prices) } else { (&self.st.len, &mut self.len_prices) };
        let a = p0(t, e.choice);
        let b = p1(t, e.choice);
        let c = b + p0(t, e.choice2);
        let d = b + p1(t, e.choice2);
        let tree = |tr: &[u16], bits: u32, s: usize| {
            let mut s = s | 1 << bits;
            let mut r = 0;
            while s > 1 {
                r += pr(t, tr[s >> 1], s as u32 & 1);
                s >>= 1;
            }
            r
        };
        for ps in 0..1usize << self.props.pb {
            for i in 0..8 {
                out[ps][i] = a + tree(&e.low[ps * 8..ps * 8 + 8], 3, i);
                out[ps][i + 8] = c + tree(&e.mid[ps * 8..ps * 8 + 8], 3, i);
            }
        }
        let top = (self.props.fb + 1).max(18) - 2;
        for i in 16..=top.min(271) {
            out[0][i] = d + tree(&e.high, 8, i - 16);
        }
        for ps in 1..1usize << self.props.pb {
            let (x, y) = out.split_at_mut(ps);
            y[0][16..].copy_from_slice(&x[0][16..]);
        }
    }
    fn fill_dist(&mut self) {
        let t = self.t;
        self.match_count = 0;
        let rprice = |tr: &[u16], bits: u32, mut s: u32| {
            let mut m = 1usize;
            let mut r = 0;
            for _ in 0..bits {
                let b = s & 1;
                s >>= 1;
                r += pr(t, tr[m], b);
                m = m << 1 | b as usize;
            }
            r
        };
        for i in 0..16 {
            self.align_prices[i] = rprice(&self.st.align, 4, i as u32);
        }
        let mut temp = [0u32; 128];
        for i in 4..128u32 {
            let slot = slot_of(i);
            let n = (slot >> 1) - 1;
            let base = (2 | (slot & 1)) << n;
            temp[i as usize] = rprice(&self.st.spec[(base - slot) as usize..], n, i - base);
        }
        for l in 0..4 {
            let sp = &mut self.slot_prices[l];
            for s in 0..self.dist_slots.min(64) {
                let mut m = s | 64;
                let mut r = 0;
                while m > 1 {
                    r += pr(t, self.st.slot[l][m >> 1], m as u32 & 1);
                    m >>= 1;
                }
                if s >= 14 {
                    r += ((s as u32 >> 1) - 1 - 4) << 4;
                }
                sp[s] = r;
            }
            for i in 0..128 {
                self.dist_prices[l][i] = sp[slot_of(i as u32) as usize] + temp[i];
            }
        }
    }
    #[inline]
    fn dist_price(&self, dist: u32, len: usize) -> u32 {
        let l = lps(len);
        if dist < 128 {
            self.dist_prices[l][dist as usize]
        } else {
            self.slot_prices[l][slot_of(dist) as usize & 63] + self.align_prices[dist as usize & 15]
        }
    }
    #[inline]
    fn pure_rep(&self, i: usize, st: usize, ps: usize) -> u32 {
        let t = self.t;
        let g0 = self.st.g0[st];
        if i == 0 {
            return p0(t, g0) + p1(t, self.st.rep0long[st][ps]);
        }
        let r = p1(t, g0);
        let g1 = self.st.g1[st];
        if i == 1 {
            r + p0(t, g1)
        } else {
            r + p1(t, g1) + pr(t, self.st.g2[st], i as u32 - 2)
        }
    }
    #[inline]
    fn rep0_after(&self, st: usize, ps: usize) -> u32 {
        let t = self.t;
        p1(t, self.st.is_match[st][ps]) + p1(t, self.st.rep0long[st][ps]) + p1(t, self.st.is_rep[st]) + p0(t, self.st.g0[st])
    }
    fn backward(&mut self, mut cur: usize) -> (usize, u32) {
        let mut wr = cur + 1;
        self.opt_end = wr;
        loop {
            let Opt { mut dist, len, extra, .. } = self.opt[cur];
            let (mut len, extra) = (len as usize, extra as usize);
            cur -= len;
            if extra > 0 {
                wr -= 1;
                self.opt[wr].len = len as u32;
                cur -= extra;
                len = extra;
                if extra == 1 {
                    self.opt[wr].dist = dist;
                    dist = LIT;
                } else {
                    self.opt[wr].dist = 0;
                    len -= 1;
                    wr -= 1;
                    self.opt[wr].dist = LIT;
                    self.opt[wr].len = 1;
                }
            }
            if cur == 0 {
                self.opt_cur = wr;
                return (len, dist);
            }
            wr -= 1;
            self.opt[wr].dist = dist;
            self.opt[wr].len = len as u32;
        }
    }
    #[inline]
    fn relax(&mut self, i: usize, price: u32, len: usize, dist: u32, extra: usize) {
        let o = &mut self.opt[i];
        if price < o.price {
            o.price = price;
            o.len = len as u32;
            o.dist = dist;
            o.extra = extra as u16;
        }
    }

    /// Returns (length, back) for the next symbol, planning further ones
    /// into `opt`.
    fn optimum(&mut self) -> (usize, u32) {
        if self.opt_cur != self.opt_end {
            let o = self.opt[self.opt_cur];
            self.opt_cur += 1;
            return (o.len as usize, o.dist);
        }
        self.opt_cur = 0;
        self.opt_end = 0;
        let t = self.t;
        let fb = self.props.fb;
        let pb_mask = (1u64 << self.props.pb) - 1;
        let main = if self.ahead == 0 { self.read_matches() } else { self.longest };
        let full = self.avail() + 1;
        if full < 2 {
            return (1, LIT);
        }
        let avail = full.min(MAXLEN);
        let c = self.mf_at - 1;
        let mut position = self.pos;
        let mut reps = self.st.reps;
        let mut rl = [0usize; 4];
        let mut rmax = 0;
        for i in 0..4 {
            let m = c.wrapping_sub(reps[i] as usize);
            if reps[i] as u64 > self.pos || self.win[c] != self.win[m] || self.win[c + 1] != self.win[m + 1] {
                continue;
            }
            rl[i] = common(&self.win[c..c + avail], &self.win[m..m + avail], 2);
            if rl[i] > rl[rmax] {
                rmax = i;
            }
        }
        if rl[rmax] >= fb {
            let l = rl[rmax];
            self.move_pos(l - 1);
            return (l, rmax as u32);
        }
        if main >= fb {
            let d = self.matches[self.matches.len() - 1] + 4;
            self.move_pos(main - 1);
            return (main, d);
        }
        let cur_b = self.win[c];
        let r0 = reps[0] as usize;
        let mat_b = if r0 as u64 <= self.pos { self.win[c - r0] } else { !cur_b };
        let mut last = rl[rmax].max(main);
        if last < 2 && cur_b != mat_b {
            return (1, LIT);
        }
        let st0 = self.st.state;
        self.opt[0].state = st0 as u8;
        let ps = (position & pb_mask) as usize;
        let prev = if self.pos > 0 { self.win[c - 1] } else { 0 };
        {
            let probs = self.lits(position, prev);
            self.opt[1].price = p0(t, self.st.is_match[st0][ps]) + if st0 >= 7 { lit_price_m(t, probs, cur_b, mat_b as u32) } else { lit_price(t, probs, cur_b) };
        }
        self.opt[1].dist = LIT;
        self.opt[1].extra = 0;
        let match_price = p1(t, self.st.is_match[st0][ps]);
        let rep_price = match_price + p1(t, self.st.is_rep[st0]);
        if mat_b == cur_b && rl[0] == 0 {
            let sp = rep_price + p0(t, self.st.g0[st0]) + p0(t, self.st.rep0long[st0][ps]);
            if sp < self.opt[1].price {
                self.opt[1].price = sp;
                self.opt[1].dist = 0;
            }
            if last < 2 {
                return (1, self.opt[1].dist);
            }
        }
        self.opt[1].len = 1;
        self.opt[0].reps = reps;
        for i in 0..4 {
            if rl[i] < 2 {
                continue;
            }
            let p = rep_price + self.pure_rep(i, st0, ps);
            for l in (2..=rl[i]).rev() {
                let q = p + self.rep_len_prices[ps][l - 2];
                self.relax(l, q, l, i as u32, 0);
            }
        }
        let mut len = (rl[0] + 1).max(2);
        if len <= main {
            let base = match_price + p0(t, self.st.is_rep[st0]);
            let mut o = 0;
            while len > self.matches[o] as usize {
                o += 2;
            }
            loop {
                let d = self.matches[o + 1];
                let q = base + self.len_prices[ps][len - 2] + self.dist_price(d, len);
                self.relax(len, q, len, d + 4, 0);
                if len == self.matches[o] as usize {
                    o += 2;
                    if o == self.matches.len() {
                        break;
                    }
                }
                len += 1;
            }
        }
        let mut cur = 0;
        loop {
            cur += 1;
            if cur == last {
                break;
            }
            if cur >= NOPTS - 64 {
                let mut best = cur;
                let mut price = self.opt[cur].price;
                for j in cur + 1..=last {
                    if price >= self.opt[j].price {
                        price = self.opt[j].price;
                        best = j;
                    }
                }
                self.move_pos(best - cur);
                cur = best;
                break;
            }
            let mut new_len = self.read_matches();
            if new_len >= fb {
                self.longest = new_len;
                break;
            }
            position += 1;
            let co = self.opt[cur];
            let mut prev = cur - co.len as usize;
            let state;
            if co.len == 1 {
                let s = self.opt[prev].state as usize;
                state = if co.dist == 0 { NEXT_SHORT[s] } else { NEXT_LIT[s] } as usize;
                if co.dist == LIT || co.dist == 0 {
                    reps = self.opt[prev].reps;
                }
            } else {
                let d = co.dist;
                if co.extra > 0 {
                    prev -= co.extra as usize;
                    state = if co.extra == 1 { if d < 4 { 8 } else { 7 } } else { 8 };
                } else {
                    let s = self.opt[prev].state as usize;
                    state = if d < 4 { NEXT_REP[s] } else { NEXT_MATCH[s] } as usize;
                }
                let r = self.opt[prev].reps;
                reps = match d {
                    0 => r,
                    1 => [r[1], r[0], r[2], r[3]],
                    2 => [r[2], r[0], r[1], r[3]],
                    3 => [r[3], r[0], r[1], r[2]],
                    _ => [d - 3, r[0], r[1], r[2]],
                };
            }
            self.opt[cur].state = state as u8;
            self.opt[cur].reps = reps;
            let c = self.mf_at - 1;
            let cur_b = self.win[c];
            let r0 = reps[0] as usize;
            let mat_b = if r0 as u64 <= position { self.win[c - r0] } else { !cur_b };
            let ps = (position & pb_mask) as usize;
            let match_price = co.price + p1(t, self.st.is_match[state][ps]);
            let mut lit_p = co.price + p0(t, self.st.is_match[state][ps]);
            let mut next_lit = false;
            let nprice = self.opt[cur + 1].price;
            if nprice < INF && mat_b == cur_b || lit_p > nprice {
                lit_p = 0;
            } else {
                let probs = self.lits(position, self.win[c - 1]);
                lit_p += if state >= 7 { lit_price_m(t, probs, cur_b, mat_b as u32) } else { lit_price(t, probs, cur_b) };
                if lit_p < nprice {
                    let n = &mut self.opt[cur + 1];
                    n.price = lit_p;
                    n.len = 1;
                    n.dist = LIT;
                    n.extra = 0;
                    next_lit = true;
                }
            }
            let rep_price = match_price + p1(t, self.st.is_rep[state]);
            let avail_full = (self.avail() + 1).min(NOPTS - 1 - cur);
            {
                let n = self.opt[cur + 1];
                if state < 7 && mat_b == cur_b && rep_price < n.price && (n.len < 2 || n.dist != 0) {
                    let sp = rep_price + p0(t, self.st.g0[state]) + p0(t, self.st.rep0long[state][ps]);
                    if sp < n.price {
                        let n = &mut self.opt[cur + 1];
                        n.price = sp;
                        n.len = 1;
                        n.dist = 0;
                        n.extra = 0;
                        next_lit = false;
                    }
                }
            }
            if avail_full < 2 {
                continue;
            }
            let avail = avail_full.min(fb);
            // literal, then rep0
            if !next_lit && lit_p != 0 && mat_b != cur_b && avail_full > 2 && r0 as u64 <= position {
                let m = c - r0;
                if self.win[c + 1] == self.win[m + 1] && self.win[c + 2] == self.win[m + 2] {
                    let lim = (fb + 1).min(avail_full);
                    let l = common(&self.win[c..c + lim], &self.win[m..m + lim], 3);
                    let s2 = NEXT_LIT[state] as usize;
                    let ps2 = ((position + 1) & pb_mask) as usize;
                    let p = lit_p + self.rep0_after(s2, ps2) + self.rep_len_prices[ps2][l - 1 - 2];
                    last = last.max(cur + l);
                    self.relax(cur + l, p, l - 1, 0, 1);
                }
            }
            let mut start = 2;
            for ri in 0..4 {
                let r = reps[ri] as usize;
                if r as u64 > position {
                    continue;
                }
                let m = c - r;
                if self.win[c] != self.win[m] || self.win[c + 1] != self.win[m + 1] {
                    continue;
                }
                let l = common(&self.win[c..c + avail], &self.win[m..m + avail], 2);
                last = last.max(cur + l);
                let p = rep_price + self.pure_rep(ri, state, ps);
                for k in (2..=l).rev() {
                    let q = p + self.rep_len_prices[ps][k - 2];
                    self.relax(cur + k, q, k, ri as u32, 0);
                }
                if ri == 0 {
                    start = l + 1;
                }
                let p = p + self.rep_len_prices[ps][l - 2];
                self.then_lit_rep0(cur, c, m, l, avail_full, position, NEXT_REP[state] as usize, 5, p, ri as u32, &mut last);
            }
            if new_len > avail {
                new_len = avail;
                let mut n = 0;
                while new_len > self.matches[n] as usize {
                    n += 2;
                }
                self.matches[n] = new_len as u32;
                self.matches.truncate(n + 2);
            }
            if new_len >= start {
                let base = match_price + p0(t, self.st.is_rep[state]);
                last = last.max(cur + new_len);
                let mut o = 0;
                while start > self.matches[o] as usize {
                    o += 2;
                }
                let mut len = start;
                let mut d = self.matches[o + 1];
                loop {
                    let p = base + self.len_prices[ps][len - 2] + self.dist_price(d, len);
                    self.relax(cur + len, p, len, d + 4, 0);
                    if len == self.matches[o] as usize {
                        self.then_lit_rep0(cur, c, c - d as usize - 1, len, avail_full, position, NEXT_MATCH[state] as usize, 4, p, d + 4, &mut last);
                        o += 2;
                        if o == self.matches.len() {
                            break;
                        }
                        d = self.matches[o + 1];
                    }
                    len += 1;
                }
            }
        }
        for o in &mut self.opt[1..=last] {
            o.price = INF;
        }
        self.backward(cur)
    }
    /// Price "match of `l`, one literal, rep0" as a single step.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn then_lit_rep0(&mut self, cur: usize, c: usize, m: usize, l: usize, avail_full: usize, position: u64, s2: usize, s3: usize, price: u32, dist: u32, last: &mut usize) {
        let lim = (l + 1 + self.props.fb).min(avail_full);
        let l2 = l + 3;
        if l2 > lim || self.win[c + l2 - 2] != self.win[m + l2 - 2] || self.win[c + l2 - 1] != self.win[m + l2 - 1] {
            return;
        }
        let l2 = common(&self.win[c..c + lim], &self.win[m..m + lim], l2) - l;
        let t = self.t;
        let pbm = (1u64 << self.props.pb) - 1;
        let ps2 = ((position + l as u64) & pbm) as usize;
        let ps3 = (ps2 + 1) & pbm as usize;
        let probs = self.lits(position + l as u64, self.win[c + l - 1]);
        let p = price + p0(t, self.st.is_match[s2][ps2]) + lit_price_m(t, probs, self.win[c + l], self.win[m + l] as u32) + self.rep0_after(s3, ps3) + self.rep_len_prices[ps3][l2 - 1 - 2];
        *last = (*last).max(cur + l + l2);
        self.relax(cur + l + l2, p, l2 - 1, dist, l + 1);
    }

    fn fast(&mut self) -> (usize, u32) {
        let change = |small: u32, big: u32| big >> 7 > small;
        let mut main = if self.ahead == 0 { self.read_matches() } else { self.longest };
        let avail = (self.avail() + 1).min(MAXLEN);
        if avail < 2 {
            return (1, LIT);
        }
        let fb = self.props.fb;
        let c = self.mf_at - 1;
        let (mut rlen, mut ri) = (0, 0);
        for i in 0..4 {
            let r = self.st.reps[i] as usize;
            if r as u64 > self.pos {
                continue;
            }
            let l = common(&self.win[c..c + avail], &self.win[c - r..c - r + avail], 0);
            if l < 2 {
                continue;
            }
            if l >= fb {
                self.move_pos(l - 1);
                return (l, i as u32);
            }
            if l > rlen {
                rlen = l;
                ri = i;
            }
        }
        let mut n = self.matches.len();
        if main >= fb {
            let d = self.matches[n - 1] + 4;
            self.move_pos(main - 1);
            return (main, d);
        }
        let mut md = 0;
        if main >= 2 {
            md = self.matches[n - 1];
            while n > 2 {
                if main != self.matches[n - 4] as usize + 1 || !change(self.matches[n - 3], md) {
                    break;
                }
                n -= 2;
                main -= 1;
                md = self.matches[n - 1];
            }
            if main == 2 && md >= 0x80 {
                main = 1;
            }
        }
        if rlen >= 2 && (rlen + 1 >= main || rlen + 2 >= main && md >= 1 << 9 || rlen + 3 >= main && md >= 1 << 15) {
            self.move_pos(rlen - 1);
            return (rlen, ri as u32);
        }
        if main < 2 || avail <= 2 {
            return (1, LIT);
        }
        let l1 = self.read_matches();
        self.longest = l1;
        if l1 >= 2 {
            let nd = self.matches[self.matches.len() - 1];
            if l1 >= main && nd < md || l1 == main + 1 && !change(md, nd) || l1 > main + 1 || l1 + 1 >= main && main >= 3 && change(nd, md) {
                return (1, LIT);
            }
        }
        let c = self.mf_at - 1;
        for i in 0..4 {
            let r = self.st.reps[i] as usize;
            if r as u64 > self.pos {
                continue;
            }
            let lim = (main - 1).max(2);
            if self.win[c..c + lim] == self.win[c - r..c - r + lim] {
                return (1, LIT);
            }
        }
        self.move_pos(main - 2);
        (main, md + 4)
    }

    /// Encode until the input ends or the limits are near. Returns the number
    /// of input bytes consumed.
    fn code(&mut self, max_unpack: usize, max_pack: usize) -> io::Result<usize> {
        let start = self.pos;
        let pb_mask = (1u64 << self.props.pb) - 1;
        loop {
            if self.opt_cur == self.opt_end {
                self.feed()?;
                if self.at_end() {
                    break;
                }
                let n = (self.pos - start) as usize;
                if n + NOPTS + 300 >= max_unpack || self.rc.pending() + NOPTS * 8 >= max_pack {
                    break;
                }
                if self.props.optimal {
                    if self.match_count >= 64 {
                        self.fill_dist();
                        self.fill_len(false);
                    }
                    if self.rep_count <= 0 {
                        self.rep_count = REP_COUNT;
                        self.fill_len(true);
                    }
                }
            }
            let (len, back) = if self.props.optimal { self.optimum() } else { self.fast() };
            let c = self.mf_at - self.ahead;
            let ps = (self.pos & pb_mask) as usize;
            let s = self.st.state;
            if back == LIT {
                self.rc.bit(&mut self.st.is_match[s][ps], 0);
                let prev = if self.pos > 0 { self.win[c - 1] } else { 0 };
                let ctx = self.lit_ctx(self.pos, prev);
                let probs = &mut self.st.lit[ctx..ctx + 0x300];
                let sym = self.win[c] as u32 | 0x100;
                if s < 7 {
                    let mut m = 1usize;
                    for i in (0..8).rev() {
                        let b = sym >> i & 1;
                        self.rc.bit(&mut probs[m], b);
                        m = m << 1 | b as usize;
                    }
                } else {
                    let mut mb = self.win[c - self.st.reps[0] as usize] as u32;
                    let mut offs = 0x100u32;
                    let mut y = sym;
                    while y < 0x10000 {
                        mb <<= 1;
                        self.rc.bit(&mut probs[(offs + (mb & offs) + (y >> 8)) as usize], y >> 7 & 1);
                        y <<= 1;
                        offs &= !(mb ^ y);
                    }
                }
                self.st.state = NEXT_LIT[s] as usize;
            } else {
                self.rc.bit(&mut self.st.is_match[s][ps], 1);
                if back < 4 {
                    self.rc.bit(&mut self.st.is_rep[s], 1);
                    if back == 0 {
                        self.rc.bit(&mut self.st.g0[s], 0);
                        self.rc.bit(&mut self.st.rep0long[s][ps], (len != 1) as u32);
                    } else {
                        self.rc.bit(&mut self.st.g0[s], 1);
                        let r = self.st.reps;
                        if back == 1 {
                            self.rc.bit(&mut self.st.g1[s], 0);
                            self.st.reps = [r[1], r[0], r[2], r[3]];
                        } else {
                            self.rc.bit(&mut self.st.g1[s], 1);
                            self.rc.bit(&mut self.st.g2[s], back - 2);
                            self.st.reps = if back == 2 { [r[2], r[0], r[1], r[3]] } else { [r[3], r[0], r[1], r[2]] };
                        }
                    }
                    if len == 1 {
                        self.st.state = NEXT_SHORT[s] as usize;
                    } else {
                        self.st.rep_len.encode(&mut self.rc, len, ps);
                        self.rep_count -= 1;
                        self.st.state = NEXT_REP[s] as usize;
                    }
                } else {
                    self.rc.bit(&mut self.st.is_rep[s], 0);
                    self.st.state = NEXT_MATCH[s] as usize;
                    self.st.len.encode(&mut self.rc, len, ps);
                    let d = back - 4;
                    self.dist(d, len);
                    let r = self.st.reps;
                    self.st.reps = [d + 1, r[0], r[1], r[2]];
                    self.match_count += 1;
                }
            }
            self.pos += len as u64;
            self.ahead -= len;
        }
        Ok((self.pos - start) as usize)
    }
    fn dist(&mut self, d: u32, len: usize) {
        let slot = slot_of(d);
        self.rc.tree(&mut self.st.slot[lps(len)], 6, slot);
        if slot >= 4 {
            let n = (slot >> 1) - 1;
            let base = (2 | (slot & 1)) << n;
            if slot < 14 {
                self.rc.rtree(&mut self.st.spec[(base - slot) as usize..], n, d - base);
            } else {
                self.rc.direct((d - base) >> 4, n - 4);
                self.rc.rtree(&mut self.st.align, 4, d & 15);
            }
        }
    }
    fn end_marker(&mut self) {
        let ps = (self.pos & ((1 << self.props.pb) - 1)) as usize;
        let s = self.st.state;
        self.rc.bit(&mut self.st.is_match[s][ps], 1);
        self.rc.bit(&mut self.st.is_rep[s], 0);
        self.st.len.encode(&mut self.rc, 2, ps);
        self.dist(!0, 2);
    }
}

fn with_encoder<T>(props: LzmaProps, data: &[u8], f: impl FnOnce(Encoder) -> T) -> T {
    if props.mf_thread && data.len() > 1 << 16 && props.bt {
        std::thread::scope(|s| {
            let (tx, rx) = sync_channel(64);
            let (btx, brx) = sync_channel(64);
            s.spawn(move || mf_thread(props, data, tx, brx));
            let mf = Finder::Piped(Piped { rx, back: btx, cur: Vec::new(), at: 0 });
            f(Encoder::build(props, mf, data.into(), None))
        })
    } else {
        f(Encoder::build(props, Finder::Own(MatchFinder::new(&props)), data.into(), None))
    }
}

/// Raw LZMA stream from a reader. The caller stores `props.blob()`.
pub fn lzma_encode(props: LzmaProps, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let win = vec![0u8; (props.dict as usize) + (props.dict as usize / 2).max(1 << 19) + 8192];
    let mut e = Encoder::build(props, Finder::Own(MatchFinder::new(&props)), win.into(), Some(src));
    loop {
        let n = e.code(1 << 20, 1 << 22)?;
        // Everything but the undecided carry bytes can go out.
        out.write_all(&e.rc.out)?;
        e.rc.out.clear();
        if n == 0 {
            break;
        }
    }
    if props.end_marker {
        e.end_marker();
    }
    e.rc.flush();
    out.write_all(&e.rc.out)?;
    Ok(())
}
pub fn lzma_encode_mem(props: LzmaProps, data: &[u8]) -> Vec<u8> {
    with_encoder(props, data, |mut e| {
        while e.code(1 << 30, usize::MAX).unwrap_or(0) > 0 {}
        if props.end_marker {
            e.end_marker();
        }
        e.rc.flush();
        e.rc.out
    })
}

/// One independent LZMA2 block (starts with a dictionary reset, no end byte).
pub fn lzma2_block(props: LzmaProps, data: &[u8], stop: &dyn Fn(usize) -> bool) -> Vec<u8> {
    const MAX_UNPACK: usize = 1 << 21;
    const MAX_PACK: usize = 1 << 16;
    let mut out = Vec::with_capacity(data.len() / 3 + 64);
    if data.is_empty() {
        return out;
    }
    with_encoder(props, data, |mut e| {
        let mut at = 0;
        let mut need_state = true;
        let mut need_props = true;
        let mut first = true;
        while at < data.len() {
            let saved = e.st.clone();
            e.rc.reset();
            e.rc.out.clear();
            // Prices were computed from the state as it is, no refresh needed.
            let n = e.code(MAX_UNPACK, MAX_PACK).unwrap_or(0);
            e.rc.flush();
            let pack = e.rc.out.len();
            if pack + 6 < n + 3 * n.div_ceil(1 << 16) && pack <= MAX_PACK {
                let mode = if first { 3 } else if need_props { 2 } else if need_state { 1 } else { 0 };
                out.push(0x80 | mode << 5 | ((n - 1) >> 16) as u8);
                out.extend_from_slice(&((n - 1) as u16).to_be_bytes());
                out.extend_from_slice(&((pack - 1) as u16).to_be_bytes());
                if mode >= 2 {
                    out.push(props.blob()[0]);
                }
                out.extend_from_slice(&e.rc.out);
                need_state = false;
                need_props = false;
            } else {
                let mut rest = &data[at..at + n];
                let mut head = first;
                while !rest.is_empty() {
                    let k = rest.len().min(1 << 16);
                    out.push(if head { 1 } else { 2 });
                    head = false;
                    out.extend_from_slice(&((k - 1) as u16).to_be_bytes());
                    out.extend_from_slice(&rest[..k]);
                    rest = &rest[k..];
                }
                // A copy chunk leaves the decoder's LZMA state untouched, but
                // the next LZMA chunk must reset it, so start from scratch.
                let _ = saved;
                e.st = State::new(&props);
                e.refresh_all();
                need_state = true;
            }
            first = false;
            at += n;
            if stop(n) {
                break;
            }
        }
    });
    out
}

/// How a stream is cut into blocks and how many are coded at once.
#[derive(Clone, Copy, Debug)]
pub struct Lzma2Opts {
    pub props: LzmaProps,
    pub block: u64,
    pub threads: usize,
}
impl Lzma2Opts {
    pub fn new(props: LzmaProps, threads: usize) -> Self {
        let block = ((props.dict as u64) * 4).clamp(1 << 20, 1 << 28).max(props.dict as u64);
        Lzma2Opts { props, block, threads: threads.max(1) }
    }
    /// Workers that fit in half of physical memory.
    pub fn workers(&self, size: Option<u64>) -> usize {
        let blocks = size.map_or(u64::MAX, |s| s.div_ceil(self.block)).max(1);
        let per = self.props.mem() + self.block + self.block / 2;
        let fit = (crate::util::physical_memory() / 2 / per).max(1);
        // Each block uses a coder and a match finder thread.
        let t = if self.props.bt { (self.threads as u64).div_ceil(2) } else { self.threads as u64 };
        blocks.min(fit).min(t).max(1) as usize
    }
}

pub fn lzma2_encode(o: Lzma2Opts, size: Option<u64>, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let workers = o.workers(size);
    let mut props = o.props;
    props.mf_thread = o.threads > 1;
    super::par::ordered(workers, src, o.block as usize, move |b| Ok(lzma2_block(props, &b, &|_| false)), out)?;
    out.write_all(&[0])?;
    Ok(())
}
