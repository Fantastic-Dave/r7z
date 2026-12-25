//! ALZ decoder (methods 0x28..=0x57), UnUHARC 0.6b `0x413c76` (init) /
//! `0x414bf3` (run).
//!
//! ALZ is an LZ77 coder driven by a carry-less range decoder
//! (`0x419a4d`: 5 init bytes, `range = 0xFFFFFFFF`, normalise while
//! `range < 2^24`).  Every step decodes a *symbol type* from a small
//! frequency model (`0x414d8c`):
//!
//! * 0 – switch the multimedia model (uniform symbol out of 11, `0x415666`);
//! * 1 – new match: distance slot (binary tree, 12-bit probabilities) plus
//!   extra bits, then a length;
//! * 2 – match with the last distance;
//! * 3 – match with one of the 11 older distances (move-to-front list);
//! * 4 – literal.
//!
//! The type model context is a 32-state machine of the previous types, or a
//! per-two-byte-history run counter, or the "match of length 255" run count.
//! Lengths are a binary tree (2..=255, 255 = "continues") with contexts of
//! distance class and the last two lengths seen after the same two source
//! bytes.
//!
//! Literals (`0x4157ae`) are PPM-like: an order-1 (or multimedia) frequency
//! context with escape into an order-0 context, symbol exclusion of the byte
//! that would have continued the previous match, cumulative frequencies
//! (a Fenwick tree in the original, per-block sums here, see `Ctx`), and a
//! cost tracker (‑log2 table) that switches between the normal model, an
//! order-0 "delta" model and raw 8-bit coding.
//!
//! Speed notes: the hot paths avoid unpredictable branches and divisions
//! where the original's arithmetic allows it (`Rc::bit`, `neg_if`), and
//! every such rewrite keeps the original's results exactly, including on
//! corrupt input where a 16-bit quotient would be truncated.
//!
//! Multimedia: at every model reset point (first byte and then the first
//! file end at least 128 KB after the previous reset) a type 0..=10 is read
//! uniformly from the stream; type 0 = plain, 10 = plain with separate
//! order-1 contexts, 1..=4 image/delta models (1..4 interleaved channels),
//! 5..=9 audio predictors (8/16-bit, mono/stereo).  Literals are then coded
//! as signed differences from a predicted byte.

mod tables;

use super::DecodeError;
use tables::*;

type R<T> = Result<T, DecodeError>;

struct Rc<'a> {
    code: u32,
    range: u32,
    inp: &'a [u8],
    pos: usize,
}

impl<'a> Rc<'a> {
    #[inline]
    fn byte(&mut self) -> u8 {
        let b = self.inp.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b
    }
    fn init(&mut self) {
        self.code = 0;
        self.range = 0xFFFF_FFFF;
        for _ in 0..5 {
            self.code = (self.code << 8) | self.byte() as u32;
        }
    }
    #[inline]
    fn freq(&mut self, total: u32) -> R<u32> {
        if total == 0 {
            return Err(DecodeError::Corrupt("alz: zero total"));
        }
        self.range /= total;
        if self.range == 0 {
            return Err(DecodeError::Corrupt("alz: range underflow"));
        }
        Ok(self.code / self.range)
    }
    #[inline]
    fn update(&mut self, low: u32, high: u32) {
        self.code = self.code.wrapping_sub(low.wrapping_mul(self.range));
        self.range = high.wrapping_sub(low).wrapping_mul(self.range);
        self.normalize();
    }
    #[inline]
    fn normalize(&mut self) {
        while self.range < 0x0100_0000 {
            self.code = (self.code << 8) | self.byte() as u32;
            self.range <<= 8;
        }
    }
    /// Binary decision with a 12-bit probability `p` of a zero bit.
    ///
    /// The original tests `(code / range) & 0xFFFF < p`.  The quotient only
    /// exceeds 16 bits on corrupt input, otherwise this is `code < p * range`
    /// (`p` stays in 1..0x1000, so the product fits).
    #[inline]
    fn bit(&mut self, p: &mut u32, shift: u32) -> u32 {
        let r = self.range >> 12;
        let old = *p;
        let bound = old.wrapping_mul(r);
        let zero = if self.code >> 16 < r { self.code < bound } else { r != 0 && (self.code / r) & 0xFFFF < old };
        if zero {
            *p = old.wrapping_add((0x1000u32.wrapping_sub(old)) >> shift);
            self.range = bound;
            self.normalize();
            0
        } else {
            *p = old.wrapping_sub(old >> shift);
            self.code = self.code.wrapping_sub(bound);
            self.range = (0x1000u32.wrapping_sub(old)).wrapping_mul(r);
            self.normalize();
            1
        }
    }
}

const NCTX: usize = 0x40c;
const NESC: usize = 0x3f9;

#[derive(Default, Clone, Copy)]
struct Chan {
    x: [i32; 5],
    w: [i32; 5],
    last: i32,
    v: i32,
    // error sums for the 11 weight moves of `adapt` (the original's e[0..11]):
    // e0 = keep, em[k] = w[k] - 1 (e[1 + 2k]), ep[k] = w[k] + 1 (e[2 + 2k]);
    // lanes 5..8 are padding so the accumulation vectorises
    e0: u32,
    em: [u32; 8],
    ep: [u32; 8],
    c5c: u32,
    c60: u32,
    c64: u32,
    c68: u32,
    cnt: u32,
    h70: u32,
    h74: u32,
    h78: u32,
}

struct Audio {
    a8: usize,
    ac: u32,
    b0: u32,
    s1: i32,
    s2: i32,
    gbc: i32,
    gc0: i32,
    lag: [u32; 128],
    ring: [i32; 128],
    p: [i32; 6],
    blk: [[u32; 8]; 256], // per sample: costs of the 6 predictors (2 unused)
    blk_sum: [i32; 8],
    ch: [Chan; 4],
    sign: [bool; 4],
}

impl Audio {
    fn new() -> Box<Audio> {
        let mut a = Box::new(Audio {
            a8: 0,
            ac: 0,
            b0: 2,
            s1: 0,
            s2: 0,
            gbc: 0,
            gc0: 0,
            lag: [0; 128],
            ring: [0; 128],
            p: [0; 6],
            blk: [[0; 8]; 256],
            blk_sum: [0; 8],
            ch: [Chan::default(); 4],
            sign: [false; 4],
        });
        for c in a.ch.iter_mut() {
            c.h70 = 0xFFFF_FFFF;
            c.h74 = 0xFFFF_FFFF;
            c.h78 = 0xFFFF_FFFF;
        }
        a
    }
}

impl Audio {
    /// Periodic search for the best lag `ac` (smoothed) and `b0` (current)
    /// over the residual ring, lags 2..0x7c.
    fn lag_search(&mut self, nb: u32) {
        // lin[j] = ring[(nb - j) & 0x7f]: the ring newest-first
        let mut lin = [0i32; 128];
        let k = (nb & 0x7f) as usize;
        let (upto_k, after_k) = self.ring.split_at(k + 1);
        for (d, &x) in lin.iter_mut().zip(upto_k.iter().rev().chain(after_k.iter().rev())) {
            *d = x;
        }
        let (r0, r1, r2) = (lin[0], lin[1], lin[2]);
        let mut s = [0u32; 0x7c];
        for l in 2..0x7c {
            let t0 = r0.wrapping_sub(lin[l]);
            let t1 = r1.wrapping_sub(lin[l + 1]);
            let t2 = r2.wrapping_sub(lin[l + 2]);
            s[l] = (abs12(t0) + abs12(t1) + abs12(t2)) as u32;
        }
        for l in 2..0x7c {
            self.lag[l] = (self.lag[l].wrapping_mul(13) >> 4).wrapping_add(s[l]);
        }
        // first minimum of each, as the original's running scan with `<`
        // (b0 starts from 0xffff); minimum first, then its position
        let first_min = |v: &[u32]| {
            let m = v.iter().fold(u32::MAX, |a, &x| a.min(x));
            (m, v.iter().position(|&x| x == m).unwrap_or(0))
        };
        let (_, ac) = first_min(&self.lag[2..0x7c]);
        let (ms, b0) = first_min(&s[2..0x7c]);
        self.ac = 2 + ac as u32;
        self.b0 = if ms < 0xffff { 2 + b0 as u32 } else { 2 };
    }
}

/// `x` or `-x` (mod 256), without a branch on the (unpredictable) sign.
#[inline]
fn neg_if(neg: bool, x: u8) -> u8 {
    let m = 0u8.wrapping_sub(neg as u8);
    (x ^ m).wrapping_sub(m)
}

#[inline]
fn abs12(x: i32) -> i32 {
    ((x << 20) >> 20).abs()
}

#[inline]
fn tdiv16(x: i32) -> i32 {
    // cdq / shl edx,4 / sbb / sar 4  == truncating division by 16
    let adj = if x < 0 { 15 } else { 0 };
    x.wrapping_add(adj) >> 4
}

/// The weight adaptation run every 16 samples (shared by both audio paths).
fn adapt(c: &mut Chan) {
    // first minimum in the original order e0, em0, ep0, em1, ep1, ...
    let mut best = c.e0;
    let mut bi = 0;
    for k in 0..5 {
        if c.em[k] < best {
            best = c.em[k];
            bi = 1 + 2 * k;
        }
        if c.ep[k] < best {
            best = c.ep[k];
            bi = 2 + 2 * k;
        }
    }
    c.e0 = 0;
    c.em = [0; 8];
    c.ep = [0; 8];
    match bi {
        1 => {
            if c.w[0] > -32 {
                c.w[0] -= 1
            }
        }
        2 => {
            if c.w[0] < 32 {
                c.w[0] += 1
            }
        }
        3 => {
            if c.w[1] > -32 {
                c.w[1] -= 1
            }
        }
        4 => {
            if c.w[1] < 32 {
                c.w[1] += 1
            }
        }
        5 => {
            if c.w[2] > -32 {
                c.w[2] -= 1
            }
        }
        6 => {
            if c.w[2] < 32 {
                c.w[2] += 1
            }
        }
        7 => {
            if c.w[3] > -32 {
                c.w[3] -= 1
            }
        }
        8 => {
            if c.w[3] < 32 {
                c.w[3] += 1
            }
        }
        // the original tests w3 but modifies w4 (0x416624 / 0x41662f)
        9 => {
            if c.w[3] > -32 {
                c.w[4] -= 1
            }
        }
        10 => {
            if c.w[3] < 32 {
                c.w[4] += 1
            }
        }
        _ => {}
    }
}

#[inline]
fn accum_err(c: &mut Chan, q: i32, x4: i32) {
    let xs = [c.x[0], c.x[1], c.x[2], c.x[3], x4, 0, 0, 0];
    c.e0 = c.e0.wrapping_add(abs12(q) as u32);
    for k in 0..8 {
        c.em[k] = c.em[k].wrapping_add(abs12(q.wrapping_sub(xs[k])) as u32);
        c.ep[k] = c.ep[k].wrapping_add(abs12(xs[k].wrapping_add(q)) as u32);
    }
}

struct Alz<'a> {
    rc: Rc<'a>,
    out: Vec<u8>,
    out_len: usize,
    file_ends: Option<&'a [u32]>,
    next_reset: u32, // 0x472f80
    end_idx: usize,  // 0x472f98

    mask: u32,
    win: Vec<u8>,
    wpos: u32, // 0x472fa4
    hist: u32, // 0x472fa0
    nbytes: u32, // 0x472f94

    // symbol type model
    tctx: [[u16; 6]; 0x42],
    hrun: Vec<u8>, // 0x4276f8
    run255: u32,   // 0x472fb0
    state: u8,     // 0x473fc1
    sym: u8,       // 0x473fb1
    rep: [u32; 12], // 0x429c19
    dist: u32,     // 0x471e84
    rep_idx: u8,   // 0x473fb3
    len: u8,       // 0x473fb6
    p_dist: [u32; 45], // 0x471ec4
    p_rep: [u32; 12],  // 0x471a20
    p_low: u32,        // 0x471e88
    p_len: Vec<u32>,   // 0x469600
    lenctx: Vec<u8>,   // 0x427700
    excl: bool,        // 0x473fc2
    excl_sym: u8,      // 0x473fc3

    // literal model
    lit: Vec<Ctx>,  // NCTX contexts, see `Ctx`
    log: Vec<u16>,  // 0x429ed4
    cwin: [u32; 256], // 0x471a50
    cpos: usize,      // 0x472f70
    csum: u32,        // 0x471f78
    cost: u32,        // 0x471f80
    avg_norm: u32,    // 0x471f84
    avg_alt: u32,     // 0x471f88
    fac: usize,       // 0x472fac
    pred: Option<u8>, // *[0x472f9c]

    // multimedia
    mtype: u8,   // 0x473fb8
    alt1: bool,  // 0x473fc0
    mctx: u32,   // 0x471ec0
    nchan: u32,  // 0x471e94
    shift: u8,   // 0x473fbf
    neg: bool,   // 0x473fbe
    pbyte: u8,   // 0x473fb7
    chan: u32,   // 0x471e90
    t3_on: bool,  // 0x473fba
    t3_idx: u8,   // 0x473fbb
    t3_neg: bool, // 0x473fbd
    t3_pred: [u8; 6], // 0x472fc0
    t3_cnt: [u32; 6], // 0x466de8
    t3_run: u32,      // 0x471e8c
    au: Box<Audio>,
}

impl<'a> Alz<'a> {
    fn new(method: u8, input: &'a [u8], out_len: usize, file_ends: Option<&'a [u32]>) -> Box<Alz<'a>> {
        let dict = 1u32 << ((method - 0x28) % 16 + 10);
        let mut log = LOG_RAW.to_vec();
        for i in 1..0x4000 {
            log[i] = log[i].wrapping_add(log[i - 1]);
        }
        log.push(0); // word at 0x431ed4 after the init flag is cleared
        let mut s = Box::new(Alz {
            rc: Rc { code: 0, range: 0, inp: input, pos: 0 },
            out: Vec::with_capacity(out_len + 256),
            out_len,
            file_ends,
            next_reset: 0,
            end_idx: 0,
            mask: dict - 1,
            win: vec![0; dict as usize + 0x100],
            wpos: 0,
            hist: 0,
            nbytes: 0,
            tctx: [[0; 6]; 0x42],
            hrun: vec![0; 0x10000],
            run255: 0,
            state: 0,
            sym: 1,
            rep: [0xFFFF_FFFF; 12],
            dist: 0xFFFF_FFFF,
            rep_idx: 0xFF,
            len: 0,
            p_dist: [0x800; 45],
            p_rep: [0x800; 12],
            p_low: 0x800,
            p_len: vec![0x800; 8 * 1024],
            lenctx: vec![0; 0x40000],
            excl: false,
            excl_sym: 0,
            lit: vec![Ctx::new(); NCTX],
            log,
            cwin: [0; 256],
            cpos: 0,
            csum: 0,
            cost: 0,
            avg_norm: 0,
            avg_alt: 0,
            fac: 0,
            pred: None,
            mtype: 0,
            alt1: false,
            mctx: 0,
            nchan: 0,
            shift: 0,
            neg: false,
            pbyte: 0,
            chan: 0,
            t3_on: false,
            t3_idx: 0,
            t3_neg: false,
            t3_pred: [0; 6],
            t3_cnt: [0; 6],
            t3_run: 0,
            au: Audio::new(),
        });
        // order-0 contexts 0x3f9..0x400 (freq 4) and 0x401..0x40b (freq 8)
        for c in 0x3f9..NCTX {
            let m: u16 = if c < 0x401 { 4 } else { 8 };
            let x = &mut s.lit[c];
            x.freq = [m; 256];
            x.blk = [16 * m; 16];
            x.total = 256 * m;
        }
        for c in 0x301..NESC {
            s.lit[c].esc = 1;
        }
        for c in 0x3f1..NESC {
            s.lit[c].inc1 = 10;
        }
        for c in 0..0x200 {
            s.lit[c].inc2 = 8;
        }
        for c in 0x3e1..NESC {
            s.lit[c].inc2 = 8;
        }
        s.lit[0x300].inc2 = 6;
        for c in 0..0x40 {
            s.tctx[c] = TYPE_INIT_A;
        }
        s.tctx[0x40] = TYPE_INIT_B;
        s.tctx[0x41] = TYPE_INIT_B;
        s
    }

    // ---------------------------------------------------------------- literal model helpers

    /// 0x414773: decay a context (drop counts <= 16, halve the rest).
    fn rescale(&mut self, ctx: usize) {
        let x = &mut self.lit[ctx];
        x.rebuild(|f| if f > 0x10 { f >> 1 } else { 0 });
        x.esc = x.esc.wrapping_add(1) >> 1;
        let v = (x.total as u32).wrapping_add(x.esc as u32);
        x.budget = (v << if ctx < 0x300 { 6 } else { 8 }) as i32;
    }

    /// 0x41465f: halve an order-0 context with rounding up.
    fn halve(&mut self, ctx: usize) {
        self.lit[ctx].rebuild(|f| ((f as u32 + 1) >> 1) as u16);
    }

    /// 0x41488f: update the secondary context `fac` with the increment of `pctx`.
    #[inline]
    fn sec_update(&mut self, sym: u8, pctx: usize) {
        let c = self.fac;
        let inc = self.lit[pctx].inc2;
        let x = &mut self.lit[c];
        x.add(sym, inc);
        if x.total >= 0x4000 {
            self.halve(c);
        }
    }

    #[inline]
    fn add_cost(&mut self, num: u32, total: u32) -> R<()> {
        self.cost = self.cost.wrapping_add(cost(&self.log, num, total)?);
        Ok(())
    }

    /// 0x415dde: Fenwick search in context `c` (with exclusion of `excl_sym`).
    #[inline]
    fn ppm_search(&mut self, c: usize, bx: u16, v: u32, total: u32) -> R<u8> {
        let x = &self.lit[c];
        let r = bx.wrapping_sub(v as u16);
        let (cur, below) = x.find(r, if self.excl { self.excl_sym as usize } else { NO_SYM });
        let high = r.wrapping_sub(below).wrapping_add(v as u16) as u32;
        let f = x.freq[cur] as u32;
        let low = high.wrapping_sub(f);
        self.add_cost(f, total)?;
        self.rc.update(low, high);
        Ok(cur as u8)
    }

    /// 0x415b1d: decode a literal in `ctx` escaping to `fac`.
    #[inline(always)]
    fn ppm_decode(&mut self, ctx: usize) -> R<u8> {
        let fac = self.fac;
        let excl = self.excl;
        let es = self.excl_sym as usize;
        let mut bx = self.lit[ctx].total;
        if excl {
            bx = bx.wrapping_sub(self.lit[ctx].freq[es]);
        }
        if bx == 0 {
            let mut t = self.lit[fac].total;
            if excl {
                t = t.wrapping_sub(self.lit[fac].freq[es]);
            }
            let total = t as u32;
            let v = self.rc.freq(total)?;
            return self.ppm_search(fac, t, v, total);
        }
        let total = self.lit[ctx].esc as u32 + bx as u32;
        let v = self.rc.freq(total)?;
        if (v as u16) < bx {
            return self.ppm_search(ctx, bx, v, total);
        }
        // escape: decode from `fac` excluding every symbol of `ctx`, and the
        // excluded symbol (the original sets its count to 1 for the duration)
        self.add_cost(total - bx as u32, total)?;
        self.rc.update(bx as u32, total);
        let p = &self.lit[ctx].freq;
        let q = &self.lit[fac].freq;
        let skip_es = excl && p[es] == 0;
        let mut ex = sum_present(p, q);
        if skip_es {
            ex = ex.wrapping_add(q[es]);
        }
        let total2 = (self.lit[fac].total as u32).wrapping_sub(ex as u32);
        let v = self.rc.freq(total2)? as u16;
        // Walk down from symbol 255 accumulating the counts of the remaining
        // symbols until the sum exceeds `v`.  Blocks of 16 whose sum cannot
        // push the (16-bit) accumulator past `v` are skipped in one go.
        let absent = |i: usize| p[i] == 0 && !(skip_es && i == es);
        let mut acc: u16 = 0;
        let mut hi = 256usize;
        let s = 'found: loop {
            if hi == 0 {
                return Err(DecodeError::Corrupt("alz: literal escape overrun"));
            }
            let lo = hi - 16;
            let mut blk: u32 = 0;
            for i in lo..hi {
                blk += (q[i] & 0u16.wrapping_sub((p[i] == 0) as u16)) as u32;
            }
            if skip_es && (lo..hi).contains(&es) {
                blk -= q[es] as u32;
            }
            if acc as u32 + blk <= v as u32 {
                acc = (acc as u32 + blk) as u16;
            } else {
                for i in (lo..hi).rev() {
                    if absent(i) {
                        acc = acc.wrapping_add(q[i]);
                    }
                    if acc > v {
                        break 'found i;
                    }
                }
            }
            hi = lo;
        };
        let high = acc as u32;
        let f = q[s] as u32;
        let low = high.wrapping_sub(f);
        self.add_cost(f, total2)?;
        self.rc.update(low, high);
        Ok(s as u8)
    }

    /// 0x415f35: accumulate the cost of `sym` in `ctx` without decoding.
    #[inline(always)]
    fn cost_only(&mut self, ctx: usize, sym: u8) -> R<()> {
        let es = self.excl_sym as usize;
        let excl = self.excl;
        let p = &self.lit[ctx].freq;
        let mut c = ctx;
        let mut prim = false;
        let mut cst: u32 = 0;
        if p[sym as usize] == 0 {
            let mut ax = self.lit[ctx].total;
            if excl {
                ax = ax.wrapping_sub(p[es]);
            }
            if ax != 0 {
                prim = true;
                let e = self.lit[ctx].esc as u32;
                cst = cost(&self.log, e, e + ax as u32)?;
            }
            c = self.fac;
        }
        let q = &self.lit[c].freq;
        let mut ax = self.lit[c].total;
        if c < 0x3f9 {
            ax = ax.wrapping_add(self.lit[c].esc);
            if excl {
                ax = ax.wrapping_sub(q[es]);
            }
        } else if prim {
            ax = ax.wrapping_sub(sum_present(p, q));
            if excl && p[es] == 0 {
                ax = ax.wrapping_sub(q[es]);
            }
        } else if excl {
            ax = ax.wrapping_sub(q[es]);
        }
        let f = q[sym as usize] as u32;
        cst = cst.wrapping_add(cost(&self.log, f, ax as u32)?);
        self.cost = self.cost.wrapping_add(cst);
        Ok(())
    }

    /// 0x4157ae: decode one literal with primary context `ctx`, order-0 `sec`.
    #[inline(always)]
    fn literal(&mut self, ctx: usize, sec: usize) -> R<u8> {
        let mut upd_win = true;
        let mut upd_alt = true;
        self.cpos = (self.cpos + 1) & 0xff;
        self.cost = 0;
        self.csum = self.csum.wrapping_sub(self.cwin[self.cpos]);
        self.fac = sec;
        let sym;
        if self.csum < 0x6d4250 || self.csum >= 0xfeff01 {
            sym = self.ppm_decode(ctx)?;
        } else if self.csum >= 0x91adc0 {
            let v = self.rc.freq(256)? & 0xff;
            self.rc.update(v, v + 1);
            sym = v as u8;
            self.cost_only(ctx, sym)?;
        } else {
            let saved_excl = self.excl;
            let cl;
            let alt_cost;
            let norm_cost;
            if self.avg_alt >= self.avg_norm {
                sym = self.ppm_decode(ctx)?;
                self.excl = false;
                self.fac = 0x402;
                norm_cost = self.cost;
                self.cost = 0;
                cl = match self.pred {
                    Some(p) => p.wrapping_add(neg_if(self.neg, sym)),
                    None => sym,
                };
                self.cost_only(0x300, cl)?;
                alt_cost = self.cost;
            } else {
                self.excl = false;
                self.fac = 0x402;
                let s2 = self.ppm_decode(0x300)?;
                cl = s2;
                alt_cost = self.cost;
                upd_win = false;
                self.csum = self.csum.wrapping_add(alt_cost);
                self.cwin[self.cpos] = alt_cost;
                sym = match self.pred {
                    Some(p) => neg_if(self.neg, s2.wrapping_sub(p)),
                    None => s2,
                };
                self.cost = 0;
                self.excl = saved_excl;
                self.fac = sec;
                self.cost_only(ctx, sym)?;
                norm_cost = self.cost;
            }
            self.fac = 0x402;
            self.sec_update(cl, 0x300);
            upd_alt = false;
            self.fac = sec;
            self.avg_alt = (self.avg_alt.wrapping_mul(31) >> 5).wrapping_add(alt_cost);
            self.cost = norm_cost;
        }
        // common update of the primary context
        let x = &mut self.lit[ctx];
        let inc = x.inc1;
        let f = x.freq[sym as usize];
        x.budget = x.budget.wrapping_sub((x.esc as i32) + f as i32);
        if f == 0 {
            x.esc = x.esc.wrapping_add(inc);
            self.sec_update(sym, ctx);
        }
        let x = &mut self.lit[ctx];
        x.add(sym, inc);
        if x.total as i32 + x.esc as i32 >= 0x4000 || x.budget < 0 {
            self.rescale(ctx);
        }
        if upd_win {
            self.csum = self.csum.wrapping_add(self.cost);
            self.cwin[self.cpos] = self.cost;
        }
        if upd_alt {
            self.avg_alt = (self.avg_alt.wrapping_mul(31) >> 5).wrapping_add(self.cost);
        }
        self.avg_norm = (self.avg_norm.wrapping_mul(31) >> 5).wrapping_add(self.cost);
        Ok(sym)
    }

    // ---------------------------------------------------------------- multimedia

    fn set_type(&mut self, mut t: u32) {
        self.alt1 = t == 10;
        if self.alt1 {
            for c in 0x200..0x300 {
                self.rescale(c);
            }
            t = 0;
        }
        let t = t as usize;
        self.mtype = t as u8;
        self.mctx = MM_CTX[t];
        self.nchan = MM_CHANNELS[t];
        self.shift = MM_SHIFT[t];
        self.neg = false;
        self.pbyte = 0;
        self.chan = 0;
        if t > 4 {
            self.au = Audio::new();
        }
    }

    /// 0x415666 / tail of 0x4143bb.
    fn read_type(&mut self, byte_only: bool) -> R<()> {
        let v = self.rc.freq(11)?;
        let v = if byte_only { v & 0xff } else { v & 0xffff };
        self.rc.update(v, v + 1);
        if v as u8 == self.mtype {
            self.alt1 = false;
            return Ok(());
        }
        if v > 10 {
            return Err(DecodeError::Corrupt("alz: bad multimedia type"));
        }
        self.set_type(v);
        Ok(())
    }

    /// 0x4143bb: model reset at a file boundary.
    fn reset_point(&mut self) -> R<()> {
        for (c, x) in self.lit[..0x301].iter_mut().enumerate() {
            if c < 0x300 {
                x.budget = 0x4000;
            }
            x.freq = [0; 256];
            x.blk = [0; 16];
            x.total = 0;
            x.esc = 1;
        }
        for c in 0..0x42 {
            rescale_type(&mut self.tctx[c]);
        }
        for c in 0x301..0x3f9 {
            self.rescale(c);
        }
        for c in 0x3f9..NCTX {
            self.halve(c);
        }
        self.cwin = [0x9240; 256];
        self.cpos = 0xff;
        self.csum = 0x91adc0;
        self.avg_alt = 0;
        self.avg_norm = 0;
        match self.file_ends {
            Some(ends) => {
                self.next_reset = self.next_reset.wrapping_add(0x20000);
                if self.next_reset > self.out_len as u32 {
                    self.next_reset = self.out_len as u32;
                }
                loop {
                    let e = *ends.get(self.end_idx).unwrap_or(&(self.out_len as u32));
                    if e >= self.next_reset || self.end_idx >= ends.len() {
                        self.next_reset = e;
                        break;
                    }
                    self.end_idx += 1;
                }
            }
            None => self.next_reset = self.out_len as u32,
        }
        self.read_type(true)
    }

    /// 0x414960: byte update for multimedia models.
    #[inline(always)]
    fn mm_update(&mut self, b: u8) {
        let mut d = neg_if(self.neg, b.wrapping_sub(self.pbyte));
        self.neg ^= d >= 0x80;
        match self.mtype {
            1 => {
                let prev = (self.mctx.wrapping_sub(0x301) & 0xf) as usize;
                self.mctx = 0x301 + 16 * MM_T1[prev] as u32 + MM_Q2[d as usize] as u32;
            }
            2 => self.mctx = 0x321 + 16 * self.chan + MM_Q2[d as usize] as u32,
            3 => {
                if self.t3_on {
                    let a = neg_if(self.t3_neg, (b as u32).wrapping_sub(self.hist >> 16) as u8);
                    self.neg = self.t3_neg ^ (a >= 0x80);
                    d = a;
                }
                let k = self.t3_idx as usize;
                if b == self.t3_pred[k] {
                    self.t3_cnt[k] = self.t3_cnt[k].wrapping_add(1);
                } else {
                    self.t3_cnt[k] >>= 1;
                }
                self.mctx = 0x341 + 32 * self.chan + MM_Q3[d as usize] as u32;
            }
            4 => self.mctx = 0x3a1 + 16 * self.chan + MM_Q2[d as usize] as u32,
            5 | 6 => return self.audio_mono(b, d),
            _ => self.audio_update(b, d),
        }
        self.hist = (self.hist << 8).wrapping_add(b as u32);
        self.nbytes = self.nbytes.wrapping_add(1);
        let newc = match self.nchan {
            0 | 1 => 0,
            2 => self.nbytes & 1,
            4 => self.nbytes & 3,
            n => self.nbytes % n,
        };
        self.pbyte = (self.hist >> self.shift) as u8;
        let old = self.chan;
        self.chan = newc;
        if self.mtype == 3 {
            self.t3_idx = (self.nbytes % 6) as u8;
            let k = self.t3_idx as usize;
            let flag = self.t3_cnt[k] > 8;
            self.t3_pred[k] = (self.hist as u8).wrapping_sub((self.hist >> 24) as u8).wrapping_add(self.pbyte);
            self.t3_on = flag && self.t3_run < 5;
            if self.t3_on {
                self.t3_neg = self.neg;
                self.mctx = (old << 5) + 0x351;
                self.pbyte = self.t3_pred[k];
                self.neg = false;
            }
            if flag {
                self.t3_run += 1;
            } else {
                self.t3_run = 0;
            }
            return;
        }
        if self.mtype >= 5 {
            self.audio_predict();
        }
    }

    /// Types 5 and 6 (8-bit mono): the model update of 0x416412, the byte
    /// bookkeeping of 0x414960 and the prediction of 0x4160c5 in one go, so
    /// the next predicted byte is picked as soon as the predictor costs are
    /// known (it is on the critical path of the next literal).
    #[inline(always)]
    fn audio_mono(&mut self, b: u8, d: u8) {
        let t = self.mtype;
        let nb = self.nbytes;
        let a = &mut *self.au;
        // ---- 0x416412 (t < 7)
        let cv: i32 = if t == 6 { b as i8 as i32 } else { b as i32 - 0x80 };
        let e = cv.wrapping_sub(a.s1);
        let q = ((a.p[3] as u8).wrapping_sub(cv as u8) as i8 as i32) << 4;
        {
            let c = &mut a.ch[0];
            let x4 = c.x[4];
            accum_err(c, q, x4);
            c.v = (cv as u8).wrapping_sub(c.last as u8) as i8 as i32;
            c.last = cv;
            c.cnt = c.cnt.wrapping_add(1);
            if c.cnt & 0xf == 0 {
                adapt(c);
            }
        }
        a.ring[(nb & 0x7f) as usize] = e;
        if nb & AU_MASK[a.a8] == 0 {
            a.lag_search(nb);
        }
        let err = [
            cv.wrapping_sub(a.p[0]),
            cv.wrapping_sub(a.p[1]),
            cv.wrapping_sub(a.p[2]),
            cv.wrapping_sub(a.p[3]),
            e.wrapping_sub(a.p[4]),
            e.wrapping_sub(a.p[5]),
        ];
        // running cost of each predictor over the last 256 samples
        let mut v = [0u32; 8];
        for j in 0..6 {
            v[j] = AU_COST[(err[j] & 0x1ff) as usize];
        }
        let row = &mut a.blk[(nb & 0xff) as usize];
        for j in 0..8 {
            a.blk_sum[j] = a.blk_sum[j].wrapping_sub(row[j] as i32).wrapping_add(v[j] as i32);
            row[j] = v[j];
        }
        let s2 = a.s1;
        a.s2 = s2;
        a.s1 = cv;
        let c = &mut a.ch[0];
        c.h70 = (c.h70 << 8).wrapping_add(d as u32);
        c.h74 = (c.h74 << 8).wrapping_add(AU_H74_A[d as usize]);
        c.h78 = (c.h78 << 8).wrapping_add(AU_H78_A[d as usize]);
        // ---- 0x414960 bookkeeping (one channel, shift 0)
        self.hist = (self.hist << 8).wrapping_add(b as u32);
        self.nbytes = nb.wrapping_add(1);
        self.chan = 0;
        // ---- 0x4160c5 (t < 7) for the next byte
        let nb = self.nbytes;
        let ia = (nb.wrapping_sub(a.ac) & 0x7f) as usize;
        let c = &mut a.ch[0];
        c.x[4] = a.ring[ia];
        c.x[3] = c.x[2];
        c.x[2] = c.x[1];
        c.x[1] = c.v.wrapping_sub(c.x[0]);
        c.x[0] = c.v;
        let w = c.w;
        let x = c.x;
        // (wrapping sums, so the grouping does not matter)
        let sum = (w[0].wrapping_mul(x[0]).wrapping_add(w[1].wrapping_mul(x[1])))
            .wrapping_add(w[2].wrapping_mul(x[2]).wrapping_add(w[3].wrapping_mul(x[3])))
            .wrapping_add(w[4].wrapping_mul(x[4]).wrapping_add(cv << 4));
        let p = [
            0,
            cv,
            cv.wrapping_mul(2).wrapping_sub(s2),
            tdiv16(sum),
            a.ring[ia],
            a.ring[(nb.wrapping_sub(a.b0) & 0x7f) as usize],
        ];
        a.p = p;
        // the cheapest predictor (first on ties) gives the next byte
        let (mut best, mut best_sum, mut pick) = (0, a.blk_sum[0], p[0]);
        for j in 1..6 {
            if a.blk_sum[j] < best_sum {
                best = j;
                best_sum = a.blk_sum[j];
                pick = p[j];
            }
        }
        a.a8 = best;
        let mut pb = pick as u8;
        if best >= 4 {
            pb = pb.wrapping_add(cv as u8);
        }
        let base = if t == 5 {
            pb = pb.wrapping_add(0x80);
            0x3e1
        } else {
            0x3e5
        };
        let c = &a.ch[0];
        let off = if c.h70 == 0 {
            1
        } else if c.h74 == 0 {
            2
        } else if c.h78 == 0 {
            3
        } else {
            0
        };
        self.pbyte = pb;
        self.mctx = base + off;
    }

    /// 0x4160c5: compute the next prediction / context, types 7..=9.
    fn audio_predict(&mut self) {
        let t = self.mtype;
        let a = &mut *self.au;
        let ch = self.chan as usize & 3;
        let gbc = a.gbc;
        let c = &mut a.ch[ch];
        c.x[3] = c.x[2];
        c.x[2] = c.x[1];
        c.x[1] = c.v.wrapping_sub(c.x[0]);
        c.x[0] = c.v;
        let mut sum = c.w[0].wrapping_mul(c.x[0]).wrapping_add(c.last << 4);
        for k in 1..4 {
            sum = sum.wrapping_add(c.w[k].wrapping_mul(c.x[k]));
        }
        sum = sum.wrapping_add(c.w[4].wrapping_mul(gbc));
        a.p[0] = tdiv16(sum);
        let c = &a.ch[ch];
        let mut pb = if c.c5c > c.c60 { c.last as u8 } else { a.p[0] as u8 };
        let ctx = if t == 7 {
            pb = pb.wrapping_add(0x80);
            self.chan
                + 0x3e9
                + if c.h70 == 0 {
                    2
                } else if c.h74 == 0 {
                    4
                } else if c.h78 == 0 {
                    6
                } else {
                    0
                }
        } else if t == 8 {
            0x3f1 + if c.h70 != 0 { self.chan } else { 2 }
        } else {
            0x3f4 + if c.h70 != 0 { self.chan } else { 4 }
        };
        self.neg = a.sign[ch];
        self.pbyte = pb;
        self.mctx = ctx;
    }

    /// 0x416412: audio model update with the decoded byte `b` and delta `d`,
    /// types 7..=9.
    fn audio_update(&mut self, b: u8, d: u8) {
        let t = self.mtype;
        let a = &mut *self.au;
        let ch = self.chan as usize & 3;
        a.sign[ch] = self.neg;
        let cv: i32 = if t >= 8 { b as i8 as i32 } else { b as i32 - 0x80 };
        let p0 = a.p[0] as u8;
        let q = (p0.wrapping_sub(cv as u8) as i8 as i32) << 4;
        let gbc = a.gbc;
        let c = &mut a.ch[ch];
        accum_err(c, q, gbc);
        c.c5c = c.c5c.wrapping_add(AU_COST2[p0.wrapping_sub(cv as u8) as usize]);
        c.c60 = c.c60.wrapping_add(AU_COST2[(c.last as u8).wrapping_sub(cv as u8) as usize]);
        c.v = (cv as u8).wrapping_sub(c.last as u8) as i8 as i32;
        let nv = c.v;
        c.last = cv;
        c.cnt = c.cnt.wrapping_add(1);
        if c.cnt & 0xf == 0 {
            adapt(c);
            if c.cnt & 0xff == 0 {
                c.c5c = c.c5c.wrapping_sub(c.c64);
                c.c64 = c.c5c;
                c.c60 = c.c60.wrapping_sub(c.c68);
                c.c68 = c.c60;
            }
        }
        c.h70 = (c.h70 << 8).wrapping_add(d as u32);
        if t == 7 {
            c.h74 = (c.h74 << 8).wrapping_add(AU_H74_B[d as usize]);
            c.h78 = (c.h78 << 8).wrapping_add(AU_H78_B[d as usize]);
        }
        a.gbc = nv;
        if t == 9 {
            std::mem::swap(&mut a.gbc, &mut a.gc0);
        }
    }

    #[inline]
    fn byte_update(&mut self, b: u8) {
        if self.mtype != 0 {
            self.mm_update(b);
        } else {
            self.hist = (self.hist << 8).wrapping_add(b as u32);
            self.nbytes = self.nbytes.wrapping_add(1);
        }
    }

    // ---------------------------------------------------------------- LZ part

    /// 0x4150cf: decode distance (or rep index) and length.
    fn decode_match(&mut self) -> R<()> {
        let s = self.sym;
        if s == 2 {
            self.dist = self.rep[0];
            self.rep_idx = 0;
        } else {
            let (mut node, mut val) = if s == 1 { (0x10usize, 0x2cusize) } else { (1, 0xb) };
            loop {
                let bit = if s == 1 {
                    self.rc.bit(&mut self.p_dist[node], 6)
                } else {
                    self.rc.bit(&mut self.p_rep[node], 6)
                };
                if bit == 0 {
                    val = node;
                }
                let tb = if s == 1 { &TREE_DIST[..] } else { &TREE_REP[..] };
                node = *tb.get(2 * node + (val > node) as usize).ok_or(DecodeError::Corrupt("alz: tree"))? as usize;
                if node == 0 {
                    break;
                }
            }
            if s == 1 {
                let slot = val - 1;
                let base = DIST_BASE[slot];
                self.dist = base;
                if slot != 0 {
                    let mut n = DIST_COUNT[slot];
                    if base.wrapping_add(n).wrapping_sub(1) > self.nbytes {
                        n = self.nbytes.wrapping_sub(base).wrapping_add(1);
                    }
                    let mut low: Option<u32> = None;
                    if n >= 4 {
                        low = Some(self.rc.bit(&mut self.p_low, 6));
                        n >>= 1;
                    }
                    let mut extra: u32 = 0;
                    let mut force = false;
                    if n > 0x800 {
                        let k = ((n - 1) >> 11) + 1;
                        let v = self.rc.freq(k)? & 0xffff;
                        self.rc.update(v, v + 1);
                        extra = extra.wrapping_add(v << 11);
                        if k == v + 1 {
                            n = n.wrapping_sub(v << 11);
                        } else {
                            n = 0x800;
                            force = true;
                        }
                    }
                    if force || n >= 2 {
                        let v = self.rc.freq(n)? & 0xffff;
                        extra = extra.wrapping_add(v);
                        self.rc.update(v, v + 1);
                    }
                    if let Some(b) = low {
                        extra = extra.wrapping_mul(2).wrapping_add(b);
                    }
                    self.dist = self.dist.wrapping_add(extra);
                }
                self.rep_idx = 0xff;
            } else {
                self.rep_idx = val as u8;
                self.dist = self.rep[val];
            }
        }
        // length
        let (cls, minlen) = if s == 1 {
            let d = self.dist;
            let c = if d < 0x100 {
                0
            } else if d < 0x1000 {
                1
            } else if d < 0x10000 {
                2
            } else if d < 0x100000 {
                3
            } else {
                4
            };
            (c, c + 3)
        } else {
            (5 + if self.run255 == 0 { 0 } else { 1 + (self.run255 > 2) as usize }, 2)
        };
        let (mut pa, mut pb, mut lptr) = (0usize, 0usize, None);
        if cls <= 5 && self.dist > 1 {
            let p = self.wpos.wrapping_sub(self.dist);
            let i1 = (p & self.mask) as usize;
            let i2 = (p.wrapping_add(1) & self.mask) as usize;
            let mut idx = ((self.win[i1] as usize) << 8) + self.win[i2] as usize;
            if cls == 5 {
                idx += 0x10000;
            }
            pa = self.lenctx[idx] as usize;
            pb = self.lenctx[idx + 0x20000] as usize;
            self.lenctx[idx + 0x20000] = pa as u8;
            lptr = Some(idx);
        }
        let mut node = 10usize;
        let mut val;
        loop {
            val = node + 1;
            if minlen < val {
                let sub = (node >= pa) as usize + 2 * (node >= pb) as usize;
                let pi = cls * 1024 + sub * 256 + node;
                if self.rc.bit(&mut self.p_len[pi], 5) == 0 {
                    val = node;
                }
            }
            node = TREE_LEN[2 * node + (node < val) as usize] as usize;
            if node == 0 {
                break;
            }
        }
        self.len = val as u8;
        if let Some(i) = lptr {
            self.lenctx[i] = val as u8;
        }
        Ok(())
    }

    /// 0x414d8c: decode a symbol type and perform a match; false = literal.
    #[inline(always)]
    fn step(&mut self) -> R<bool> {
        let mut c = if self.run255 == 0 { self.state as usize } else { 0x40 + (self.run255 > 2) as usize };
        let mut hp = None;
        if c <= 15 {
            let h = (self.hist & 0xffff) as usize;
            hp = Some(h);
            if self.hrun[h] & 0x38 != 0 {
                c = (self.hrun[h] >> 3) as usize + 0x20;
            }
        }
        let s;
        loop {
            let cum = self.tctx[c];
            let v = self.rc.freq(cum[5] as u32)? as u16;
            let mut k = 4;
            while v < cum[k] {
                k -= 1;
            }
            self.rc.update(cum[k] as u32, cum[k + 1] as u32);
            if k == 0 {
                if self.rc.pos > self.rc.inp.len() + 64 {
                    return Err(DecodeError::InputExhausted);
                }
                self.read_type(false)?;
                continue;
            }
            s = k;
            break;
        }
        self.sym = s as u8;
        {
            let cum = &mut self.tctx[c];
            for j in s + 1..6 {
                cum[j] = cum[j].wrapping_add(0x58);
            }
            if cum[5] >= 0x4000 {
                rescale_type(cum);
            }
        }
        let d = (s - 1) as u8;
        if let Some(h) = hp {
            let x = self.hrun[h];
            if x >> 6 == d {
                if x & 0x3f != 0x3f {
                    self.hrun[h] = x + 1;
                }
            } else {
                self.hrun[h] = d << 6;
            }
        }
        self.state = STATE_NEXT[d as usize * 32 + self.state as usize];
        if s == 4 {
            self.run255 = 0;
            return Ok(false);
        }
        self.decode_match()?;
        let mut src = self.wpos.wrapping_sub(self.dist) & self.mask;
        let len = self.len as u32;
        if (self.dist > 1 || self.run255 > 1) && self.rep_idx != 0 {
            let n = if self.rep_idx == 0xff { 11 } else { self.rep_idx as usize };
            for i in (1..=n).rev() {
                self.rep[i] = self.rep[i - 1];
            }
            self.rep[0] = self.dist;
        }
        self.excl = len != 255;
        if self.excl {
            self.run255 = 0;
        } else {
            self.run255 += 1;
        }
        let end = len.wrapping_add(src);
        if end <= self.mask && self.wpos + len <= self.mask {
            // neither side wraps: copy in bulk (the model updates only read
            // the bytes, so they can follow the copy)
            let (s0, w0, n) = (src as usize, self.wpos as usize, len as usize);
            if s0 + n <= w0 || w0 + n <= s0 {
                self.win.copy_within(s0..s0 + n, w0);
            } else {
                // overlapping: forward byte by byte, as the original
                for i in 0..n {
                    self.win[w0 + i] = self.win[s0 + i];
                }
            }
            self.wpos += len;
            let copied = &self.win[w0..w0 + n];
            self.out.extend_from_slice(copied);
            if self.mtype == 0 {
                for &b in &copied[n.saturating_sub(4)..] {
                    self.hist = (self.hist << 8) | b as u32;
                }
                self.nbytes = self.nbytes.wrapping_add(len);
            } else {
                for i in w0..w0 + n {
                    let b = self.win[i];
                    self.mm_update(b);
                }
            }
        } else {
            for _ in 0..len {
                let b = self.win[src as usize];
                self.out.push(b);
                self.byte_update(b);
                self.win[self.wpos as usize] = b;
                self.wpos = (self.wpos + 1) & self.mask;
                src = (src + 1) & self.mask;
            }
        }
        if self.excl {
            self.excl_sym = self.win[(end & self.mask) as usize];
        }
        Ok(true)
    }

    fn run(&mut self) -> R<()> {
        self.rc.init();
        while self.out.len() < self.out_len {
            if self.out.len() as u32 >= self.next_reset {
                self.reset_point()?;
            }
            if !self.step()? {
                let b;
                if self.mtype != 0 {
                    let ctx = self.mctx as usize;
                    let local = self.pbyte;
                    self.pred = Some(local);
                    let sec = 0x402 + self.mtype as usize;
                    if self.excl {
                        self.excl_sym = neg_if(self.neg, self.excl_sym.wrapping_sub(local));
                    }
                    if ctx >= NESC {
                        return Err(DecodeError::Corrupt("alz: bad multimedia context"));
                    }
                    let s = self.literal(ctx, sec)?;
                    b = local.wrapping_add(neg_if(self.neg, s));
                } else {
                    self.pred = None;
                    let h = self.hist;
                    let (ctx, sec) = if self.alt1 {
                        (0x200 + (h & 0xff) as usize, 0x401)
                    } else {
                        let mut c = (h & 0xff) as usize;
                        if (h & 0xc0) == ((h >> 8) & 0xc0) {
                            c += 0x100;
                        }
                        (c, 0x3f9 + ((h & 0xe0) >> 5) as usize)
                    };
                    b = self.literal(ctx, sec)?;
                }
                self.out.push(b);
                self.byte_update(b);
                self.win[self.wpos as usize] = b;
                self.wpos = (self.wpos + 1) & self.mask;
                self.excl = false;
            }
            if self.rc.pos > self.rc.inp.len() + 64 {
                return Err(DecodeError::InputExhausted);
            }
        }
        Ok(())
    }
}

/// Symbol value that matches no symbol (no exclusion).
const NO_SYM: usize = 256;

/// One literal context.  The original keeps the counts plus a Fenwick tree
/// of them (0x4276e0, node 0 = total); here the cumulative counts come from
/// per-block sums instead, which makes an update three stores and gives the
/// same cumulative counts, hence the same decoded symbols.  The per-context
/// scalars live alongside so a literal touches fewer cache lines.
#[derive(Clone)]
#[repr(align(64))]
struct Ctx {
    freq: [u16; 256], // 0x4276e4
    blk: [u16; 16],   // sums of freq over 16-symbol blocks
    total: u16,       // Fenwick node 0
    esc: u16,         // 0x4276ec
    inc1: u16,        // 0x4737b8
    inc2: u16,        // 0x472fc6
    budget: i32,      // 0x471f8c
}

impl Ctx {
    fn new() -> Ctx {
        Ctx { freq: [0; 256], blk: [0; 16], total: 0, esc: 0, inc1: 0x20, inc2: 0x10, budget: 0x4000 }
    }

    /// Add `inc` to the count of `sym`.
    #[inline]
    fn add(&mut self, sym: u8, inc: u16) {
        let f = &mut self.freq[sym as usize];
        *f = f.wrapping_add(inc);
        let b = &mut self.blk[(sym >> 4) as usize];
        *b = b.wrapping_add(inc);
        self.total = self.total.wrapping_add(inc);
    }

    /// Replace every count `f` by `op(f)` and recompute the sums.
    #[inline]
    fn rebuild(&mut self, op: impl Fn(u16) -> u16) {
        let mut total: u16 = 0;
        for (fs, b) in self.freq.chunks_exact_mut(16).zip(self.blk.iter_mut()) {
            let mut sum: u16 = 0;
            for f in fs.iter_mut() {
                *f = op(*f);
                sum = sum.wrapping_add(*f);
            }
            *b = sum;
            total = total.wrapping_add(sum);
        }
        self.total = total;
    }

    /// The Fenwick descent of 0x415dde: the largest `c` in 0..=255 whose
    /// cumulative count `P(c) = freq[0] + .. + freq[c - 1]` (leaving out
    /// symbol `ex`) is below `r`, and `P(c)`.  Counts are monotone, so `c` is
    /// the number of `P(1..=255)` below `r`; the totals stay below 0x4100,
    /// so the original's 16-bit sums never wrap and agree with these.
    #[inline]
    fn find(&self, r: u16, ex: usize) -> (usize, u16) {
        let r = r as u32;
        let exv = if ex < 256 { self.freq[ex] } else { 0 };
        // whole blocks first ...
        let mut blk = self.blk;
        if ex < 256 {
            blk[ex >> 4] = blk[ex >> 4].wrapping_sub(exv);
        }
        let (mut acc, mut nb, mut below) = (0u32, 0usize, 0u32);
        for &b in &blk[..15] {
            acc = acc.wrapping_add(b as u32);
            let lt = acc < r;
            nb += lt as usize;
            below = if lt { acc } else { below };
        }
        // ... then the symbols of the block that holds the answer
        let start = nb * 16;
        let mut fs = [0u16; 16];
        fs.copy_from_slice(&self.freq[start..start + 16]);
        if ex >> 4 == nb {
            fs[ex & 15] = 0;
        }
        let mut n = 0usize;
        acc = below;
        for &f in &fs[..15] {
            acc = acc.wrapping_add(f as u32);
            let lt = acc < r;
            n += lt as usize;
            below = if lt { acc } else { below };
        }
        (start + n, below as u16)
    }
}

/// Sum (16-bit, wrapping) of `q[i]` over the symbols present in `p`.
/// Written branch-free so that it vectorises.
#[inline]
fn sum_present(p: &[u16; 256], q: &[u16; 256]) -> u16 {
    let mut acc: u16 = 0;
    for i in 0..256 {
        acc = acc.wrapping_add(q[i] & 0u16.wrapping_sub((p[i] != 0) as u16));
    }
    acc
}

/// -log2 cost of a `num / total` event from the (prefix-summed) log table.
#[inline]
fn cost(log: &[u16], num: u32, total: u32) -> R<u32> {
    if total == 0 {
        return Err(DecodeError::Corrupt("alz: zero total in cost"));
    }
    let idx = ((num << 14) / total) as usize;
    Ok(*log.get(idx).ok_or(DecodeError::Corrupt("alz: cost index"))? as u32)
}

/// 0x4148f2: halve the symbol-type frequencies (symbol 0 keeps frequency 1).
fn rescale_type(cum: &mut [u16; 6]) {
    let d1 = (cum[2] as i32 - cum[1] as i32 + 1) >> 1;
    let d2 = (cum[3] as i32 - cum[2] as i32 + 1) >> 1;
    let d3 = (cum[4] as i32 - cum[3] as i32 + 1) >> 1;
    let d4 = (cum[5] as i32 - cum[4] as i32 + 1) >> 1;
    let c2 = (cum[1] as i32 + d1) as u16;
    let c3 = (c2 as i32 + d2) as u16;
    let c4 = (c3 as i32 + d3) as u16;
    let c5 = (c4 as i32 + d4) as u16;
    cum[2] = c2;
    cum[3] = c3;
    cum[4] = c4;
    cum[5] = c5;
}

pub fn decode(method: u8, input: &[u8], out_len: usize, file_ends: Option<&[u32]>) -> Result<Vec<u8>, DecodeError> {
    if !(0x28..=0x57).contains(&method) {
        return Err(DecodeError::UnknownMethod(method));
    }
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let mut s = Alz::new(method, input, out_len, file_ends);
    s.run()?;
    let mut out = std::mem::take(&mut s.out);
    out.truncate(out_len);
    Ok(out)
}
