//! PPMd var.H (7z, rar) and var.I (zip). Memory is one byte array addressed
//! with 32-bit offsets, laid out exactly as in Dmitry Shkarin's model, since
//! allocation failures and model restarts are part of the format.
use crate::error::*;
use crate::io::*;
use crate::lz_read;
use std::io::{self, Read, Write};

const NIDX: usize = 38;
const UNIT: u32 = 12;
const MAX_FREQ: u32 = 124;
const K_ESC: [u8; 16] = [25, 14, 9, 7, 5, 5, 4, 4, 4, 3, 3, 3, 2, 2, 2, 2];
const K_BIN: [u16; 8] = [0x3CDD, 0x1F3F, 0x59BF, 0x48F3, 0x64A1, 0x5ABC, 0x6632, 0x6051];

#[derive(Clone, Copy, Default)]
struct See {
    summ: u16,
    shift: u8,
    count: u8,
}
type St = u32; // offset of a 6 byte state: symbol, freq, successor

/// `V8` selects var.I. Contexts are 12 bytes. Var.H stores NumStats as u16 at
/// 0; var.I stores NumStats-1 as u8 at 0 and flags at 1. SummFreq is at 2,
/// Stats at 4, Suffix at 8; a one-symbol context keeps its state at 2.
pub struct Model<const V8: bool> {
    m: Vec<u8>,
    size: u32,
    order: u32,
    restore: u32,
    min_c: u32,
    max_c: u32,
    found: St,
    order_fall: u32,
    init_esc: u32,
    prev_success: u32,
    hi_bits: u32,
    run_len: i32,
    init_rl: i32,
    glue: u32,
    text: u32,
    units: u32,
    lo: u32,
    hi: u32,
    i2u: [u8; NIDX],
    u2i: [u8; 128],
    free: [u32; NIDX],
    stamps: [u32; NIDX],
    ns2bs: [u8; 256],
    ns2: [u8; 260],
    see: [[See; 32]; 25],
    dummy: See,
    bin: Box<[[u16; 64]; 128]>,
}
#[derive(Clone, Copy)]
enum SeeRef {
    Dummy,
    At(usize, usize),
}

impl<const V8: bool> Model<V8> {
    pub fn new(mem: u32, order: u32, restore: u32) -> Result<Self> {
        if !(1 << 11..=0xffffffff - 12 * 3).contains(&mem) || order < 2 || order > 64 {
            return unsup("PPMd properties");
        }
        crate::util::check_mem(mem as u64)?;
        let mut u2i = [0u8; 128];
        let mut i2u = [0u8; NIDX];
        let mut k = 0;
        for i in 0..NIDX {
            for _ in 0..if i >= 12 { 4 } else { (i >> 2) + 1 } {
                u2i[k] = i as u8;
                k += 1;
            }
            i2u[i] = k as u8;
        }
        let mut ns2bs = [6u8; 256];
        ns2bs[0] = 0;
        ns2bs[1] = 2;
        ns2bs[2..11].fill(4);
        let mut ns2 = [0u8; 260];
        let st = if V8 { 5 } else { 3 };
        for i in 0..st {
            ns2[i] = i as u8;
        }
        let (mut m, mut k) = (st, 1);
        for i in st..if V8 { 260 } else { 256 } {
            ns2[i] = m as u8;
            k -= 1;
            if k == 0 {
                m += 1;
                k = m - if V8 { 4 } else { 2 };
            }
        }
        let mut s = Model {
            m: vec![0; mem as usize + 16],
            size: mem,
            order,
            restore,
            min_c: 0,
            max_c: 0,
            found: 0,
            order_fall: 0,
            init_esc: 0,
            prev_success: 0,
            hi_bits: 0,
            run_len: 0,
            init_rl: 0,
            glue: 0,
            text: 0,
            units: 0,
            lo: 0,
            hi: 0,
            i2u,
            u2i,
            free: [0; NIDX],
            stamps: [0; NIDX],
            ns2bs,
            ns2,
            see: [[See::default(); 32]; 25],
            dummy: See::default(),
            bin: Box::new([[0; 64]; 128]),
        };
        s.restart();
        Ok(s)
    }
    // ---- raw access
    #[inline(always)]
    fn b(&self, o: u32) -> u8 {
        self.m[o as usize]
    }
    /// `n` consecutive states starting at `s`.
    #[inline(always)]
    fn states(&self, s: St, n: u32) -> std::slice::ChunksExact<'_, u8> {
        self.m[s as usize..s as usize + n as usize * 6].chunks_exact(6)
    }
    #[inline(always)]
    fn sb(&mut self, o: u32, v: u32) {
        self.m[o as usize] = v as u8
    }
    #[inline(always)]
    fn w(&self, o: u32) -> u32 {
        let o = o as usize;
        u16::from_le_bytes(self.m[o..o + 2].try_into().unwrap()) as u32
    }
    #[inline(always)]
    fn sw(&mut self, o: u32, v: u32) {
        let o = o as usize;
        self.m[o..o + 2].copy_from_slice(&(v as u16).to_le_bytes())
    }
    #[inline(always)]
    fn d(&self, o: u32) -> u32 {
        let o = o as usize;
        u32::from_le_bytes(self.m[o..o + 4].try_into().unwrap())
    }
    #[inline(always)]
    fn sd(&mut self, o: u32, v: u32) {
        let o = o as usize;
        self.m[o..o + 4].copy_from_slice(&v.to_le_bytes())
    }
    fn mv(&mut self, to: u32, from: u32, n: u32) {
        self.m.copy_within(from as usize..(from + n) as usize, to as usize)
    }
    #[inline(always)]
    fn sym(&self, s: St) -> u8 {
        self.b(s)
    }
    #[inline(always)]
    fn freq(&self, s: St) -> u32 {
        self.b(s + 1) as u32
    }
    #[inline(always)]
    fn succ(&self, s: St) -> u32 {
        self.d(s + 2)
    }
    #[inline(always)]
    fn set_succ(&mut self, s: St, v: u32) {
        self.sd(s + 2, v)
    }
    fn swap_prev(&mut self, s: St) {
        let i = s as usize;
        let a: [u8; 6] = self.m[i - 6..i].try_into().unwrap();
        self.m.copy_within(i..i + 6, i - 6);
        self.m[i..i + 6].copy_from_slice(&a);
    }
    /// Number of symbols in a context.
    #[inline(always)]
    fn ns(&self, c: u32) -> u32 {
        if V8 {
            self.b(c) as u32 + 1
        } else {
            self.w(c)
        }
    }
    #[inline(always)]
    fn set_ns(&mut self, c: u32, n: u32) {
        if V8 {
            self.sb(c, n - 1)
        } else {
            self.sw(c, n)
        }
    }
    #[inline(always)]
    fn stats(&self, c: u32) -> u32 {
        self.d(c + 4)
    }
    #[inline(always)]
    fn suffix(&self, c: u32) -> u32 {
        self.d(c + 8)
    }
    #[inline(always)]
    fn summ(&self, c: u32) -> u32 {
        self.w(c + 2)
    }
    #[inline(always)]
    fn set_summ(&mut self, c: u32, v: u32) {
        self.sw(c + 2, v)
    }
    #[inline(always)]
    fn units_idx(&self, nu: u32) -> usize {
        self.u2i[nu as usize - 1] as usize
    }
    #[inline(always)]
    fn idx_units(&self, i: usize) -> u32 {
        self.i2u[i] as u32
    }
    // ---- allocator. Free nodes: var.H next at 0; var.I stamp/next/nu.
    fn insert(&mut self, node: u32, i: usize) {
        if V8 {
            self.sd(node, !0);
            self.sd(node + 4, self.free[i]);
            self.sd(node + 8, self.i2u[i] as u32);
            self.stamps[i] = self.stamps[i].wrapping_add(1);
        } else {
            self.sd(node, self.free[i]);
        }
        self.free[i] = node;
    }
    fn remove(&mut self, i: usize) -> u32 {
        let n = self.free[i];
        if V8 {
            self.free[i] = self.d(n + 4);
            self.stamps[i] = self.stamps[i].wrapping_sub(1);
        } else {
            self.free[i] = self.d(n);
        }
        n
    }
    /// Put `nu` (<= 128) free units at `p` on the lists.
    fn give(&mut self, p: u32, nu: u32) {
        let mut i = self.units_idx(nu);
        if self.idx_units(i) != nu {
            i -= 1;
            let k = self.idx_units(i);
            self.insert(p + k * UNIT, (nu - k - 1) as usize);
        }
        self.insert(p, i);
    }
    fn split(&mut self, p: u32, old: usize, new: usize) {
        let k = self.idx_units(new);
        self.give(p + k * UNIT, self.idx_units(old) - k);
    }
    fn glue_free(&mut self) {
        let mut list: Vec<u32> = Vec::new();
        if V8 {
            self.glue = 1 << 13;
            self.stamps = [0; NIDX];
            if self.lo != self.hi {
                self.sd(self.lo, 0);
            }
            for i in 0..NIDX {
                let mut next = std::mem::take(&mut self.free[i]);
                while next != 0 {
                    let node = next;
                    let mut nu = self.d(node + 8);
                    next = self.d(node + 4);
                    if nu != 0 {
                        list.push(node);
                        loop {
                            let n2 = node + nu * UNIT;
                            if self.d(n2) != !0 {
                                break;
                            }
                            nu += self.d(n2 + 8);
                            self.sd(n2 + 8, 0);
                            self.sd(node + 8, nu);
                        }
                    }
                }
            }
            for node in list {
                let nu = self.d(node + 8);
                if nu != 0 {
                    self.refill(node, nu);
                }
            }
        } else {
            self.glue = 255;
            if self.lo != self.hi {
                self.sw(self.lo, 1);
            }
            // stamp at 0, nu at 2, in the reverse order of discovery
            for i in 0..NIDX {
                let nu = self.idx_units(i);
                let mut next = std::mem::take(&mut self.free[i]);
                while next != 0 {
                    list.push(next);
                    let n = self.d(next);
                    self.sw(next, 0);
                    self.sw(next + 2, nu);
                    next = n;
                }
            }
            list.reverse();
            // Nodes swallowed by a neighbour drop out of the list here, before
            // refilling can overwrite the size field that marks them.
            let mut keep = Vec::with_capacity(list.len());
            for node in list {
                let mut nu = self.w(node + 2);
                if nu == 0 {
                    continue;
                }
                keep.push(node);
                loop {
                    let n2 = node + nu * UNIT;
                    nu += self.w(n2 + 2);
                    if self.w(n2) != 0 || nu >= 0x10000 {
                        break;
                    }
                    self.sw(node + 2, nu);
                    self.sw(n2 + 2, 0);
                }
            }
            for node in keep {
                let nu = self.w(node + 2);
                if nu != 0 {
                    self.refill(node, nu);
                }
            }
        }
    }
    fn refill(&mut self, mut node: u32, mut nu: u32) {
        while nu > 128 {
            self.insert(node, NIDX - 1);
            nu -= 128;
            node += 128 * UNIT;
        }
        self.give(node, nu);
    }
    fn alloc_rare(&mut self, i: usize) -> u32 {
        if self.glue == 0 {
            self.glue_free();
            if self.free[i] != 0 {
                return self.remove(i);
            }
        }
        let mut k = i;
        loop {
            k += 1;
            if k == NIDX {
                let n = self.idx_units(i) * UNIT;
                self.glue = self.glue.wrapping_sub(1);
                if self.units - self.text > n {
                    self.units -= n;
                    return self.units;
                }
                return 0;
            }
            if self.free[k] != 0 {
                break;
            }
        }
        let b = self.remove(k);
        self.split(b, k, i);
        b
    }
    fn alloc(&mut self, i: usize) -> u32 {
        if self.free[i] != 0 {
            return self.remove(i);
        }
        let n = self.idx_units(i) * UNIT;
        if self.hi - self.lo >= n {
            self.lo += n;
            return self.lo - n;
        }
        self.alloc_rare(i)
    }
    fn alloc_ctx(&mut self) -> u32 {
        if self.hi != self.lo {
            self.hi -= UNIT;
            self.hi
        } else if self.free[0] != 0 {
            self.remove(0)
        } else {
            self.alloc_rare(0)
        }
    }
    fn shrink(&mut self, old: u32, o: u32, n: u32) -> u32 {
        let (i0, i1) = (self.units_idx(o), self.units_idx(n));
        if i0 == i1 {
            return old;
        }
        if self.free[i1] != 0 {
            let p = self.remove(i1);
            self.mv(p, old, n * UNIT);
            self.insert(old, i0);
            return p;
        }
        self.split(old, i0, i1);
        old
    }

    fn restart(&mut self) {
        self.free = [0; NIDX];
        self.stamps = [0; NIDX];
        self.text = 0;
        self.hi = self.size;
        self.units = self.size - self.size / 8 / UNIT * 7 * UNIT;
        self.lo = self.units;
        self.glue = 0;
        self.order_fall = self.order;
        self.init_rl = -(self.order.min(12) as i32) - 1;
        self.run_len = self.init_rl;
        self.prev_success = 0;
        self.hi -= UNIT;
        let c = self.hi;
        let s = self.lo;
        self.lo += 128 * UNIT;
        self.min_c = c;
        self.max_c = c;
        self.found = s;
        self.sw(c, 0);
        self.set_ns(c, 256);
        self.set_summ(c, 257);
        self.sd(c + 4, s);
        self.sd(c + 8, 0);
        for i in 0..256 {
            let p = s + i * 6;
            self.sb(p, i);
            self.sb(p + 1, 1);
            self.set_succ(p, 0);
        }
        if V8 {
            let mut i = 0usize;
            for m in 0..25 {
                while self.ns2[i] as usize == m {
                    i += 1;
                }
                for k in 0..64 {
                    self.bin[m][k] = (1 << 14) - K_BIN[k & 7] / (i as u16 + 1);
                }
            }
            let mut i = 0usize;
            for m in 0..24 {
                while self.ns2[i + 3] as usize == m + 3 {
                    i += 1;
                }
                self.see[m] = [See { summ: ((2 * i + 5) << 3) as u16, shift: 3, count: 7 }; 32];
            }
        } else {
            for i in 0..128 {
                for k in 0..64 {
                    self.bin[i][k] = (1 << 14) - K_BIN[k & 7] / (i as u16 + 2);
                }
            }
            for i in 0..25 {
                self.see[i] = [See { summ: ((5 * i + 10) << 3) as u16, shift: 3, count: 4 }; 32];
            }
        }
        self.dummy = See { summ: 0, shift: 7, count: 64 };
    }
    #[inline(always)]
    fn hb3(s: u8) -> u32 {
        (s as u32 + 0xC0) >> 5 & 8
    }
    #[inline(always)]
    fn hb4(s: u8) -> u32 {
        (s as u32 + 0xC0) >> 4 & 16
    }
    fn find(&self, c: u32, y: u8) -> St {
        let mut s = self.stats(c);
        while self.sym(s) != y {
            s += 6;
        }
        s
    }

    /// `s1` is a state in the suffix that was already located (var.I only).
    fn create_successors(&mut self, skip: bool, mut s1: St, mut c: u32) -> u32 {
        let fs = self.found;
        let fsym = self.sym(fs);
        let mut up = self.succ(fs);
        let mut ps = [0u32; 65];
        let mut n = 0;
        if !skip {
            ps[n] = fs;
            n += 1;
        }
        while self.suffix(c) != 0 {
            c = self.suffix(c);
            let s;
            if s1 != 0 {
                s = s1;
                s1 = 0;
            } else if self.ns(c) != 1 {
                s = self.find(c, fsym);
                if V8 && self.freq(s) < MAX_FREQ - 9 {
                    self.sb(s + 1, self.freq(s) + 1);
                    self.set_summ(c, self.summ(c) + 1);
                }
            } else {
                s = c + 2;
                if V8 {
                    let f = self.freq(s);
                    let add = (self.ns(self.suffix(c)) == 1 && f < 24) as u32;
                    self.sb(s + 1, f + add);
                }
            }
            let succ = self.succ(s);
            if succ != up {
                c = succ;
                if n == 0 {
                    return c;
                }
                break;
            }
            ps[n] = s;
            n += 1;
        }
        let ny = self.b(up);
        up += 1;
        let flags = Self::hb4(fsym) + Self::hb3(ny);
        let nf = if self.ns(c) == 1 {
            self.freq(c + 2)
        } else {
            let s = self.find(c, ny);
            let cf = self.freq(s) - 1;
            let s0 = self.summ(c).wrapping_sub(self.ns(c) - V8 as u32).wrapping_sub(cf);
            1 + if 2 * cf <= s0 {
                (5 * cf > s0) as u32
            } else if V8 {
                (cf + 2 * s0).wrapping_sub(3) / s0.max(1)
            } else {
                (2 * cf + s0 - 1) / (2 * s0.max(1)) + 1
            }
        };
        while n > 0 {
            let c1 = self.alloc_ctx();
            if c1 == 0 {
                return 0;
            }
            if V8 {
                self.sb(c1, 0);
                self.sb(c1 + 1, flags);
            } else {
                self.sw(c1, 1);
            }
            self.sb(c1 + 2, ny as u32);
            self.sb(c1 + 3, nf);
            self.set_succ(c1 + 2, up);
            self.sd(c1 + 8, c);
            n -= 1;
            self.set_succ(ps[n], c1);
            c = c1;
        }
        c
    }

    fn update_model(&mut self) {
        let fs = self.found;
        let (fsym, ffreq) = (self.sym(fs), self.freq(fs));
        let mut min_succ = self.succ(fs);
        let mut s = 0;
        let mc = self.min_c;
        if ffreq < MAX_FREQ / 4 && self.suffix(mc) != 0 {
            let c = self.suffix(mc);
            if self.ns(c) == 1 {
                s = c + 2;
                if self.freq(s) < 32 {
                    self.sb(s + 1, self.freq(s) + 1);
                }
            } else {
                s = self.stats(c);
                if self.sym(s) != fsym {
                    s = self.find(c, fsym);
                    if self.freq(s) >= self.freq(s - 6) {
                        self.swap_prev(s);
                        s -= 6;
                    }
                }
                if self.freq(s) < MAX_FREQ - 9 {
                    self.sb(s + 1, self.freq(s) + 2);
                    self.set_summ(c, self.summ(c) + 2);
                }
            }
        }
        let mut c = self.max_c;
        if self.order_fall == 0 && (!V8 || min_succ != 0) {
            let n = self.create_successors(true, if V8 { s } else { 0 }, mc);
            if n == 0 {
                if V8 {
                    self.set_succ(fs, 0);
                }
                return self.fail(c);
            }
            self.set_succ(fs, n);
            self.min_c = n;
            self.max_c = n;
            return;
        }
        self.sb(self.text, fsym as u32);
        self.text += 1;
        if self.text >= self.units {
            return self.fail(c);
        }
        let mut max_succ = self.text;
        if V8 {
            if min_succ == 0 {
                min_succ = self.reduce_order(s, mc);
                if min_succ == 0 {
                    return self.fail(c);
                }
            } else if min_succ < self.units {
                min_succ = self.create_successors(false, s, mc);
                if min_succ == 0 {
                    return self.fail(c);
                }
            }
            self.order_fall -= 1;
            if self.order_fall == 0 {
                max_succ = min_succ;
                self.text -= (self.max_c != mc) as u32;
            }
        } else if min_succ != 0 {
            if min_succ <= max_succ {
                min_succ = self.create_successors(false, 0, mc);
                if min_succ == 0 {
                    return self.fail(c);
                }
            }
            self.order_fall -= 1;
            if self.order_fall == 0 {
                max_succ = min_succ;
                self.text -= (self.max_c != mc) as u32;
            }
        } else {
            self.set_succ(fs, max_succ);
            min_succ = mc;
        }
        if !V8 {
            self.max_c = min_succ;
            self.min_c = min_succ;
        }
        // Counts below are NumStats as stored: n for var.H, n-1 for var.I.
        let k = V8 as u32;
        let ns = self.ns(mc) - k;
        let s0 = self.summ(mc).wrapping_sub(ns).wrapping_sub(if V8 { ffreq } else { ffreq - 1 });
        while c != mc {
            let n1 = self.ns(c); // real number of symbols
            let mut sum;
            if n1 != 1 {
                if n1 & 1 == 0 {
                    let old = n1 >> 1;
                    let i = self.units_idx(old);
                    if i != self.units_idx(old + 1) {
                        let p = self.alloc(i + 1);
                        if p == 0 {
                            return self.fail(c);
                        }
                        let o = self.stats(c);
                        self.mv(p, o, old * UNIT);
                        self.insert(o, i);
                        self.sd(c + 4, p);
                    }
                }
                sum = self.summ(c);
                let ns1 = n1 - k;
                sum += if V8 { (3 * ns1 + 1 < ns) as u32 } else { (2 * ns1 < ns) as u32 + 2 * ((4 * ns1 <= ns) && (sum <= 8 * ns1)) as u32 };
            } else {
                let p = self.alloc(0);
                if p == 0 {
                    return self.fail(c);
                }
                self.mv(p, c + 2, 6);
                let f = self.freq(p);
                let f = if f < MAX_FREQ / 4 - 1 { f << 1 } else { MAX_FREQ - 4 };
                self.sb(p + 1, f);
                self.sd(c + 4, p);
                sum = f + self.init_esc + (ns > 3 - k) as u32;
            }
            let p = self.stats(c) + n1 * 6;
            let mut cf = 2 * (sum + 6) * ffreq;
            let sf = s0.wrapping_add(sum);
            self.sb(p, fsym as u32);
            self.set_succ(p, max_succ);
            self.set_ns(c, n1 + 1);
            if V8 {
                self.sb(c + 1, self.b(c + 1) as u32 | Self::hb3(fsym));
            }
            if cf < 6 * sf {
                cf = 1 + (cf > sf) as u32 + (cf >= 4 * sf) as u32;
                sum += 3 + k;
            } else {
                cf = if V8 {
                    4 + (cf > 9 * sf) as u32 + (cf > 12 * sf) as u32 + (cf > 15 * sf) as u32
                } else {
                    4 + (cf >= 9 * sf) as u32 + (cf >= 12 * sf) as u32 + (cf >= 15 * sf) as u32
                };
                sum += cf;
            }
            self.set_summ(c, sum);
            self.sb(p + 1, cf);
            c = self.suffix(c);
        }
        self.max_c = min_succ;
        self.min_c = min_succ;
    }
    /// Out of memory: var.H restarts, var.I tries to prune.
    fn fail(&mut self, c: u32) {
        if V8 {
            self.restore_model(c)
        } else {
            self.restart()
        }
    }

    fn rescale(&mut self) {
        let mc = self.min_c;
        let stats = self.stats(mc);
        let mut s = self.found;
        if s != stats {
            let i = s as usize;
            let t: [u8; 6] = self.m[i..i + 6].try_into().unwrap();
            self.m.copy_within(stats as usize..i, stats as usize + 6);
            self.m[stats as usize..stats as usize + 6].copy_from_slice(&t);
            s = stats;
        }
        let mut sum = self.freq(s);
        let mut esc = self.summ(mc).wrapping_sub(sum);
        let add = (self.order_fall != 0) as u32;
        sum = (sum + 4 + add) >> 1;
        self.sb(s + 1, sum);
        let n = self.ns(mc);
        for _ in 1..n {
            s += 6;
            let f = self.freq(s);
            esc = esc.wrapping_sub(f);
            let f = (f + add) >> 1;
            sum += f;
            self.sb(s + 1, f);
            if f > self.freq(s - 6) {
                let i = s as usize;
                let t: [u8; 6] = self.m[i..i + 6].try_into().unwrap();
                let mut p = s;
                loop {
                    self.mv(p, p - 6, 6);
                    p -= 6;
                    if p == stats || f <= self.freq(p - 6) {
                        break;
                    }
                }
                self.m[p as usize..p as usize + 6].copy_from_slice(&t);
            }
        }
        if self.freq(s) == 0 {
            let mut i = 0;
            loop {
                i += 1;
                s -= 6;
                if self.freq(s) != 0 {
                    break;
                }
            }
            esc = esc.wrapping_add(i);
            let nn = n - i;
            self.set_ns(mc, nn);
            let n0 = (n + 1) >> 1;
            if nn == 1 {
                let mut f = self.freq(stats);
                if V8 {
                    let e = esc.max(1);
                    f = ((2 * f + e - 1) / e).min(MAX_FREQ / 3);
                    let fl = self.b(mc + 1) as u32 & 16;
                    self.sb(mc + 1, fl + Self::hb3(self.sym(stats)));
                } else {
                    loop {
                        esc >>= 1;
                        f = (f + 1) >> 1;
                        if esc <= 1 {
                            break;
                        }
                    }
                }
                self.mv(mc + 2, stats, 6);
                self.sb(mc + 3, f);
                self.found = mc + 2;
                let i = self.units_idx(n0);
                self.insert(stats, i);
                return;
            }
            let n1 = (nn + 1) >> 1;
            if n0 != n1 {
                let p = self.shrink(stats, n0, n1);
                self.sd(mc + 4, p);
            }
        }
        self.set_summ(mc, sum.wrapping_add(esc).wrapping_sub(esc >> 1));
        if V8 {
            self.sb(mc + 1, self.b(mc + 1) as u32 | 4);
        }
        self.found = self.stats(mc);
    }
    #[inline]
    fn next_context(&mut self) {
        let c = self.succ(self.found);
        if self.order_fall == 0 && if V8 { c >= self.units } else { c > self.text } {
            self.min_c = c;
            self.max_c = c;
        } else {
            self.update_model();
        }
    }
    fn update1(&mut self) {
        let s = self.found;
        let f = self.freq(s) + 4;
        self.set_summ(self.min_c, self.summ(self.min_c) + 4);
        self.sb(s + 1, f);
        if f > self.freq(s - 6) {
            self.swap_prev(s);
            self.found = s - 6;
            if f > MAX_FREQ {
                self.rescale();
            }
        }
        self.next_context();
    }
    fn update1_0(&mut self) {
        let s = self.found;
        let f = self.freq(s);
        let sf = self.summ(self.min_c);
        self.prev_success = if V8 { 2 * f >= sf } else { 2 * f > sf } as u32;
        self.run_len = self.run_len.wrapping_add(self.prev_success as i32);
        self.set_summ(self.min_c, sf + 4);
        self.sb(s + 1, f + 4);
        if f + 4 > MAX_FREQ {
            self.rescale();
        }
        self.next_context();
    }
    fn update2(&mut self) {
        let s = self.found;
        let f = self.freq(s) + 4;
        self.run_len = self.init_rl;
        self.set_summ(self.min_c, self.summ(self.min_c) + 4);
        self.sb(s + 1, f);
        if f > MAX_FREQ {
            self.rescale();
        }
        self.update_model();
    }
    fn bin_idx(&mut self) -> (usize, usize) {
        let mc = self.min_c;
        let s = mc + 2;
        let f = self.freq(s) as usize;
        let nb = self.ns2bs[self.ns(self.suffix(mc)) as usize - 1] as u32;
        let base = self.prev_success + (self.run_len >> 26) as u32 % 64 / 32 * 32 + nb;
        if V8 {
            (self.ns2[f - 1] as usize, (base + self.b(mc + 1) as u32) as usize & 63)
        } else {
            self.hi_bits = Self::hb3(self.sym(self.found));
            ((f - 1) & 127, (base + Self::hb4(self.sym(s)) + self.hi_bits) as usize & 63)
        }
    }
    /// After the single symbol of a binary context was coded.
    fn update_bin(&mut self) {
        let s = self.min_c + 2;
        let f = self.freq(s);
        self.found = s;
        self.prev_success = 1;
        self.run_len = self.run_len.wrapping_add(1);
        self.sb(s + 1, f + (f < if V8 { 196 } else { 128 }) as u32);
        self.next_context();
    }
    fn esc_freq(&mut self, masked: u32) -> (SeeRef, u32) {
        let mc = self.min_c;
        let n = self.ns(mc);
        if n == 256 {
            return (SeeRef::Dummy, 1);
        }
        let sufn = self.ns(self.suffix(mc));
        let (a, b) = if V8 {
            let n = n - 1;
            (
                self.ns2[n as usize + 2] as usize - 3,
                ((self.summ(mc) > 11 * (n + 1)) as u32 + 2 * (2 * n < sufn - 1 + masked - 1) as u32 + self.b(mc + 1) as u32) as usize & 31,
            )
        } else {
            let non = n - masked;
            (
                self.ns2[non as usize - 1] as usize,
                ((non < sufn.wrapping_sub(n)) as u32 + 2 * (self.summ(mc) < 11 * n) as u32 + 4 * (masked > non) as u32 + self.hi_bits) as usize & 31,
            )
        };
        let s = &mut self.see[a][b];
        let r = (s.summ >> s.shift) as u32;
        s.summ = s.summ.wrapping_sub(r as u16);
        (SeeRef::At(a, b), r + (r == 0) as u32)
    }
    fn see(&mut self, r: SeeRef) -> &mut See {
        match r {
            SeeRef::Dummy => &mut self.dummy,
            SeeRef::At(a, b) => &mut self.see[a][b],
        }
    }
    fn see_update(&mut self, r: SeeRef) {
        let s = self.see(r);
        if s.shift < 7 {
            s.count = s.count.wrapping_sub(1);
            if s.count == 0 {
                s.summ <<= 1;
                s.count = (3u32 << s.shift) as u8;
                s.shift += 1;
            }
        }
    }
    /// Go to the nearest suffix with unseen symbols. False at the root.
    fn to_suffix(&mut self, masked: u32) -> bool {
        let mut c = self.min_c;
        loop {
            self.order_fall += 1;
            c = self.suffix(c);
            if c == 0 {
                return false;
            }
            if self.ns(c) != masked {
                self.min_c = c;
                return true;
            }
        }
    }

    // ---- var.I model restoration
    fn special_free(&mut self, p: u32) {
        if p != self.units {
            self.insert(p, 0);
        } else {
            self.units += UNIT;
        }
    }
    fn refresh(&mut self, c: u32, old: u32, scale: u32) {
        let n = self.ns(c);
        let mut s = self.shrink(self.stats(c), old, (n + 1) >> 1);
        self.sd(c + 4, s);
        let scale = scale | (self.summ(c) >= 1 << 15) as u32;
        let mut flags = self.sym(s) as u32 + 0xC0;
        let f = self.freq(s);
        let mut esc = self.summ(c).wrapping_sub(f);
        let mut sum = (f + scale) >> scale;
        self.sb(s + 1, sum);
        for _ in 1..n {
            s += 6;
            let f = self.freq(s);
            esc = esc.wrapping_sub(f);
            let f = (f + scale) >> scale;
            sum += f;
            self.sb(s + 1, f);
            flags |= self.sym(s) as u32 + 0xC0;
        }
        self.set_summ(c, sum.wrapping_add(esc.wrapping_add(scale) >> scale));
        self.sb(c + 1, (self.b(c + 1) as u32 & (16 + 4 * scale)) + (flags >> 5 & 8));
    }
    fn to_single(&mut self, c: u32) {
        let s = self.stats(c);
        self.sb(c + 1, (self.b(c + 1) as u32 & 16) + Self::hb3(self.sym(s)));
        let f = (self.freq(s) + 11) >> 3;
        self.mv(c + 2, s, 6);
        self.sb(c + 3, f);
    }
    fn cut_off(&mut self, c: u32, order: u32) -> u32 {
        let mut ns = self.ns(c) as i32 - 1;
        if ns == 0 {
            let s = c + 2;
            let mut su = self.succ(s);
            if su >= self.units {
                su = if order < self.order { self.cut_off(su, order + 1) } else { 0 };
                self.set_succ(s, su);
                if su != 0 || order <= 9 {
                    return c;
                }
            }
            self.special_free(c);
            return 0;
        }
        let nu = (ns as u32 + 2) >> 1;
        let i = self.units_idx(nu);
        let mut st = self.stats(c);
        if st.wrapping_sub(self.units) <= 1 << 14 && st <= self.free[i] {
            let p = self.remove(i);
            self.sd(c + 4, p);
            self.mv(p, st, nu * UNIT);
            if st != self.units {
                self.insert(st, i);
            } else {
                self.units += self.idx_units(i) * UNIT;
            }
            st = p;
        }
        let was = ns;
        let mut k = ns;
        while k >= 0 {
            let s = st + k as u32 * 6;
            let su = self.succ(s);
            if su < self.units {
                let s2 = st + ns as u32 * 6;
                ns -= 1;
                if order != 0 {
                    if s != s2 {
                        self.mv(s, s2, 6);
                    }
                } else {
                    let a: [u8; 6] = self.m[s as usize..s as usize + 6].try_into().unwrap();
                    self.mv(s, s2, 6);
                    self.m[s2 as usize..s2 as usize + 6].copy_from_slice(&a);
                    self.set_succ(s2, 0);
                }
            } else {
                let v = if order < self.order { self.cut_off(su, order + 1) } else { 0 };
                self.set_succ(s, v);
            }
            k -= 1;
        }
        if ns != was && order != 0 {
            if ns < 0 {
                self.insert(st, i);
                self.special_free(c);
                return 0;
            }
            self.set_ns(c, ns as u32 + 1);
            if ns == 0 {
                self.to_single(c);
                self.insert(st, i);
            } else {
                self.refresh(c, nu, (self.summ(c) > 16 * ns as u32) as u32);
            }
        }
        c
    }
    fn used(&self) -> u32 {
        let v: u32 = (0..NIDX).map(|i| self.stamps[i].wrapping_mul(self.i2u[i] as u32)).fold(0, |a, b| a.wrapping_add(b));
        self.size.wrapping_sub(self.hi - self.lo).wrapping_sub(self.units - self.text).wrapping_sub(v.wrapping_mul(UNIT))
    }
    fn expand_text(&mut self) {
        let mut count = [0u32; NIDX];
        if self.lo != self.hi {
            self.sd(self.lo, 0);
        }
        let mut n = self.units;
        while self.d(n) == !0 {
            let nu = self.d(n + 8);
            self.sd(n, 0);
            count[self.units_idx(nu)] += 1;
            n += nu * UNIT;
        }
        self.units = n;
        for i in 0..NIDX {
            let mut cnt = count[i];
            if cnt == 0 {
                continue;
            }
            self.stamps[i] = self.stamps[i].wrapping_sub(cnt);
            let mut prev = 0;
            let mut n = self.free[i];
            while cnt > 0 && n != 0 {
                let next = self.d(n + 4);
                if self.d(n) != 0 {
                    prev = n;
                } else {
                    if prev == 0 {
                        self.free[i] = next;
                    } else {
                        self.sd(prev + 4, next);
                    }
                    cnt -= 1;
                }
                n = next;
            }
        }
    }
    fn restore_model(&mut self, err: u32) {
        self.text = 0;
        let mut c = self.max_c;
        while c != err {
            let n = self.ns(c) - 1;
            self.set_ns(c, n);
            if n == 1 {
                let s = self.stats(c);
                self.to_single(c);
                self.special_free(s);
            } else {
                self.refresh(c, (n + 2) >> 1, 0);
            }
            c = self.suffix(c);
        }
        while c != self.min_c {
            let n = self.ns(c) - 1;
            if n == 0 {
                self.sb(c + 3, (self.b(c + 3) as u32 + 1) >> 1);
            } else {
                let v = self.summ(c) + 4 & 0xffff;
                self.set_summ(c, v);
                if v > 128 + 4 * n {
                    self.refresh(c, (n + 2) >> 1, 1);
                }
            }
            c = self.suffix(c);
        }
        if self.restore == 0 || self.used() < self.size >> 1 {
            self.restart();
        } else {
            while self.suffix(self.max_c) != 0 {
                self.max_c = self.suffix(self.max_c);
            }
            loop {
                self.cut_off(self.max_c, 0);
                self.expand_text();
                if self.used() <= 3 * (self.size >> 2) {
                    break;
                }
            }
            self.glue = 0;
            self.order_fall = self.order;
        }
        self.min_c = self.max_c;
    }
    fn reduce_order(&mut self, mut s1: St, mut c: u32) -> u32 {
        let c1 = c;
        let up = self.text;
        let fs = self.found;
        let fsym = self.sym(fs);
        self.set_succ(fs, up);
        self.order_fall += 1;
        let mut s;
        loop {
            if s1 != 0 {
                c = self.suffix(c);
                s = s1;
                s1 = 0;
            } else {
                if self.suffix(c) == 0 {
                    return c;
                }
                c = self.suffix(c);
                if self.ns(c) != 1 {
                    s = self.find(c, fsym);
                    if self.freq(s) < MAX_FREQ - 9 {
                        self.sb(s + 1, self.freq(s) + 2);
                        self.set_summ(c, self.summ(c) + 2);
                    }
                } else {
                    s = c + 2;
                    let f = self.freq(s);
                    self.sb(s + 1, f + (f < 32) as u32);
                }
            }
            if self.succ(s) != 0 {
                break;
            }
            self.set_succ(s, up);
            self.order_fall += 1;
        }
        if self.succ(s) <= up {
            self.found = s;
            let n = self.create_successors(false, 0, c);
            self.set_succ(s, n);
            self.found = fs;
        }
        let su = self.succ(s);
        if self.order_fall == 1 && c1 == self.max_c {
            self.set_succ(fs, su);
            self.text -= 1;
        }
        su
    }
}

/// The three range coder flavours used with PPMd.
pub trait RangeDec {
    fn init(&mut self) -> io::Result<()>;
    fn threshold(&mut self, total: u32) -> u32;
    fn decode(&mut self, start: u32, size: u32);
    fn normalize(&mut self) -> io::Result<()>;
    /// True when the likely branch (probability `pr` of 2^14) was taken.
    fn bit(&mut self, pr: u32) -> bool;
}
/// 7z's carry-less variation.
pub struct Rc7z<'a> {
    pub inp: &'a mut ByteIn,
    pub range: u32,
    pub code: u32,
    pub low: u32,
}
impl RangeDec for Rc7z<'_> {
    fn init(&mut self) -> io::Result<()> {
        self.range = !0;
        if self.inp.byte()? != 0 {
            return Err(bad("PPMd"));
        }
        for _ in 0..4 {
            self.code = self.code << 8 | self.inp.byte()? as u32;
        }
        Ok(())
    }
    #[inline]
    fn threshold(&mut self, total: u32) -> u32 {
        self.range /= total.max(1);
        self.code / self.range.max(1)
    }
    #[inline]
    fn decode(&mut self, start: u32, size: u32) {
        self.code = self.code.wrapping_sub(start.wrapping_mul(self.range));
        self.range = self.range.wrapping_mul(size);
    }
    #[inline]
    fn normalize(&mut self) -> io::Result<()> {
        for _ in 0..2 {
            if self.range < 1 << 24 {
                self.code = self.code << 8 | self.inp.byte()? as u32;
                self.range <<= 8;
            }
        }
        Ok(())
    }
    #[inline]
    fn bit(&mut self, pr: u32) -> bool {
        let b = (self.range >> 14) * pr;
        if self.code < b {
            self.range = b;
            true
        } else {
            self.code -= b;
            self.range -= b;
            false
        }
    }
}
/// Dmitry Subbotin's carryless coder, used by zip (var.I) and rar (var.H).
pub struct RcSub<'a, B: FnMut() -> io::Result<u8>> {
    pub next: &'a mut B,
    pub range: u32,
    pub code: u32,
    pub low: u32,
    pub bot: u32,
}
impl<B: FnMut() -> io::Result<u8>> RangeDec for RcSub<'_, B> {
    fn init(&mut self) -> io::Result<()> {
        self.range = !0;
        self.low = 0;
        for _ in 0..4 {
            self.code = self.code << 8 | (self.next)()? as u32;
        }
        Ok(())
    }
    #[inline]
    fn threshold(&mut self, total: u32) -> u32 {
        self.range /= total.max(1);
        self.code / self.range.max(1)
    }
    #[inline]
    fn decode(&mut self, start: u32, size: u32) {
        let s = start.wrapping_mul(self.range);
        self.low = self.low.wrapping_add(s);
        self.code = self.code.wrapping_sub(s);
        self.range = self.range.wrapping_mul(size);
    }
    #[inline]
    fn normalize(&mut self) -> io::Result<()> {
        loop {
            if self.low ^ self.low.wrapping_add(self.range) >= 1 << 24 {
                if self.range >= self.bot {
                    return Ok(());
                }
                self.range = 0u32.wrapping_sub(self.low) & (self.bot - 1);
            }
            self.code = self.code << 8 | (self.next)()? as u32;
            self.range <<= 8;
            self.low <<= 8;
        }
    }
    #[inline]
    fn bit(&mut self, pr: u32) -> bool {
        let b = (self.range >> 14) * pr;
        if self.code < b {
            self.range = b;
            true
        } else {
            self.low = self.low.wrapping_add(b);
            self.code -= b;
            self.range = (self.range & !((1 << 14) - 1)).wrapping_sub(b);
            false
        }
    }
}

impl<const V8: bool> Model<V8> {
    /// Next byte, or None at the end mark.
    #[inline]
    pub fn decode<R: RangeDec>(&mut self, rc: &mut R) -> io::Result<Option<u8>> {
        let mut mask;
        if self.ns(self.min_c) != 1 {
            let mc = self.min_c;
            let mut s = self.stats(mc);
            let sf = self.summ(mc);
            let cnt = rc.threshold(sf);
            let f = self.freq(s);
            if cnt < f {
                rc.decode(0, f);
                rc.normalize()?;
                self.found = s;
                let y = self.sym(s);
                self.update1_0();
                return Ok(Some(y));
            }
            self.prev_success = 0;
            let mut hi = f;
            let n = self.ns(mc);
            for x in self.states(s + 6, n - 1) {
                s += 6;
                let f = x[1] as u32;
                if cnt < hi + f {
                    let y = x[0];
                    rc.decode(hi, f);
                    rc.normalize()?;
                    self.found = s;
                    self.update1();
                    return Ok(Some(y));
                }
                hi += f;
            }
            if cnt >= sf {
                return Err(bad("PPMd"));
            }
            rc.decode(hi, sf.wrapping_sub(hi));
            self.hi_bits = Self::hb3(self.sym(self.found));
            mask = [0xffu8; 256];
            let mut s = self.stats(mc);
            for _ in 0..n {
                mask[self.sym(s) as usize] = 0;
                s += 6;
            }
        } else {
            let (a, b) = self.bin_idx();
            let pr = self.bin[a][b] as u32;
            let p1 = pr - ((pr + 32) >> 7);
            if rc.bit(pr) {
                self.bin[a][b] = (p1 + 128) as u16;
                rc.normalize()?;
                let y = self.sym(self.min_c + 2);
                self.update_bin();
                return Ok(Some(y));
            }
            self.bin[a][b] = p1 as u16;
            self.init_esc = K_ESC[(p1 >> 10) as usize & 15] as u32;
            mask = [0xffu8; 256];
            mask[self.sym(self.min_c + 2) as usize] = 0;
            self.prev_success = 0;
        }
        loop {
            rc.normalize()?;
            let masked = self.ns(self.min_c);
            if !self.to_suffix(masked) {
                return Ok(None);
            }
            let mc = self.min_c;
            let (st, n) = (self.stats(mc), self.ns(mc));
            let mut hi = 0u32;
            for x in self.states(st, n) {
                hi += (x[1] & mask[x[0] as usize]) as u32;
            }
            let (see, esc) = self.esc_freq(masked);
            let tot = esc + hi;
            let cnt = rc.threshold(tot);
            if cnt < hi {
                let mut s = st;
                let mut lo = 0;
                loop {
                    let f = self.freq(s) & mask[self.sym(s) as usize] as u32;
                    if lo + f > cnt {
                        rc.decode(lo, f);
                        break;
                    }
                    lo += f;
                    s += 6;
                }
                rc.normalize()?;
                self.see_update(see);
                self.found = s;
                let y = self.sym(s);
                self.update2();
                return Ok(Some(y));
            }
            if cnt >= tot {
                return Err(bad("PPMd"));
            }
            rc.decode(hi, tot - hi);
            let r = self.see(see);
            r.summ = r.summ.wrapping_add(tot as u16);
            for i in 0..n {
                mask[self.sym(st + i * 6) as usize] = 0;
            }
        }
    }
    /// Encode one byte, or the end mark.
    fn encode<R: RangeEnc>(&mut self, rc: &mut R, y: Option<u8>) {
        let yy = y.map_or(-1, |v| v as i32);
        let mut mask;
        if self.ns(self.min_c) != 1 {
            let mc = self.min_c;
            let mut s = self.stats(mc);
            let sf = self.summ(mc);
            let f = self.freq(s);
            if self.sym(s) as i32 == yy {
                rc.encode(0, f, sf);
                self.found = s;
                self.update1_0();
                return;
            }
            self.prev_success = 0;
            let mut lo = f;
            let n = self.ns(mc);
            for x in self.states(s + 6, n - 1) {
                s += 6;
                let f = x[1] as u32;
                if x[0] as i32 == yy {
                    rc.encode(lo, f, sf);
                    self.found = s;
                    self.update1();
                    return;
                }
                lo += f;
            }
            rc.encode(lo, sf - lo, sf);
            self.hi_bits = Self::hb3(self.sym(self.found));
            mask = [0xffu8; 256];
            let st = self.stats(mc);
            for i in 0..n {
                mask[self.sym(st + i * 6) as usize] = 0;
            }
        } else {
            let (a, b) = self.bin_idx();
            let pr = self.bin[a][b] as u32;
            let p1 = pr - ((pr + 32) >> 7);
            let hit = self.sym(self.min_c + 2) as i32 == yy;
            rc.bit(pr, hit);
            if hit {
                self.bin[a][b] = (p1 + 128) as u16;
                self.update_bin();
                return;
            }
            self.bin[a][b] = p1 as u16;
            self.init_esc = K_ESC[(p1 >> 10) as usize & 15] as u32;
            mask = [0xffu8; 256];
            mask[self.sym(self.min_c + 2) as usize] = 0;
            self.prev_success = 0;
        }
        loop {
            let masked = self.ns(self.min_c);
            if !self.to_suffix(masked) {
                return;
            }
            let mc = self.min_c;
            let (st, n) = (self.stats(mc), self.ns(mc));
            let (see, esc) = self.esc_freq(masked);
            let mut sum = 0u32;
            let mut hit = None;
            for (i, x) in self.states(st, n).enumerate() {
                let f = (x[1] & mask[x[0] as usize]) as u32;
                if x[0] as i32 == yy {
                    hit = Some((st + i as u32 * 6, sum, f));
                }
                sum += f;
            }
            let tot = sum + esc;
            if let Some((s, lo, f)) = hit {
                rc.encode(lo, f, tot);
                self.see_update(see);
                self.found = s;
                self.update2();
                return;
            }
            let r = self.see(see);
            r.summ = r.summ.wrapping_add(tot as u16);
            rc.encode(sum, esc, tot);
            for i in 0..n {
                mask[self.sym(st + i * 6) as usize] = 0;
            }
        }
    }
}

trait RangeEnc {
    fn encode(&mut self, start: u32, size: u32, total: u32);
    fn bit(&mut self, pr: u32, likely: bool);
}
struct Enc7z {
    low: u64,
    range: u32,
    cache: u8,
    csize: u64,
    out: Vec<u8>,
}
impl Enc7z {
    fn shift(&mut self) {
        if (self.low as u32) < 0xff000000 || self.low >> 32 != 0 {
            let c = (self.low >> 32) as u8;
            let mut t = self.cache;
            while self.csize > 0 {
                self.out.push(t.wrapping_add(c));
                t = 0xff;
                self.csize -= 1;
            }
            self.cache = (self.low >> 24) as u8;
        }
        self.csize += 1;
        self.low = (self.low & 0xffffff) << 8;
    }
    fn norm(&mut self) {
        while self.range < 1 << 24 {
            self.range <<= 8;
            self.shift();
        }
    }
}
impl RangeEnc for Enc7z {
    fn encode(&mut self, start: u32, size: u32, total: u32) {
        self.range /= total;
        self.low += start as u64 * self.range as u64;
        self.range *= size;
        self.norm();
    }
    fn bit(&mut self, pr: u32, likely: bool) {
        let b = (self.range >> 14) * pr;
        if likely {
            self.range = b;
        } else {
            self.low += b as u64;
            self.range -= b;
        }
        self.norm();
    }
}
struct EncSub {
    low: u32,
    range: u32,
    out: Vec<u8>,
}
impl EncSub {
    fn norm(&mut self) {
        loop {
            if self.low ^ self.low.wrapping_add(self.range) >= 1 << 24 {
                if self.range >= 1 << 15 {
                    return;
                }
                self.range = 0u32.wrapping_sub(self.low) & ((1 << 15) - 1);
            }
            self.out.push((self.low >> 24) as u8);
            self.range <<= 8;
            self.low <<= 8;
        }
    }
}
impl RangeEnc for EncSub {
    fn encode(&mut self, start: u32, size: u32, total: u32) {
        self.range /= total;
        self.low = self.low.wrapping_add(start.wrapping_mul(self.range));
        self.range *= size;
        self.norm();
    }
    fn bit(&mut self, pr: u32, likely: bool) {
        let b = (self.range >> 14) * pr;
        if likely {
            self.range = b;
        } else {
            self.low = self.low.wrapping_add(b);
            self.range = (self.range & !((1 << 14) - 1)) - b;
        }
        self.norm();
    }
}

/// 7z's PPMD method.
pub struct Ppmd7Decoder {
    model: Model<false>,
    win: Win,
    inp: ByteIn,
    left: u64,
    rc: Option<(u32, u32)>,
    done: bool,
    err: Option<io::Error>,
}
impl Ppmd7Decoder {
    pub fn new(inp: Rd, props: &[u8], size: u64) -> Result<Self> {
        if props.len() < 5 {
            return unsup("PPMd properties");
        }
        let mem = le32(props, 1);
        Ok(Ppmd7Decoder { model: Model::new(mem, props[0] as u32, 0)?, win: Win::new(1 << 16), inp: ByteIn::new(inp), left: size, rc: None, done: size == 0, err: None })
    }
    fn fill(&mut self) -> io::Result<()> {
        let mut rc = Rc7z { inp: &mut self.inp, range: 0, code: 0, low: 0 };
        match self.rc {
            Some((r, c)) => {
                rc.range = r;
                rc.code = c;
            }
            None => rc.init()?,
        }
        let r = loop {
            if self.win.room() == 0 {
                break Ok(());
            }
            if self.left == 0 {
                self.done = true;
                break Ok(());
            }
            match self.model.decode(&mut rc) {
                Ok(Some(b)) => {
                    self.win.put(b);
                    self.left -= 1;
                }
                Ok(None) => break Err(bad("PPMd")),
                Err(e) => break Err(e),
            }
        };
        self.rc = Some((rc.range, rc.code));
        r
    }
}
lz_read!(Ppmd7Decoder);

/// Zip method 98.
pub struct Ppmd8Decoder {
    model: Model<true>,
    win: Win,
    pub inp: ByteIn,
    left: Option<u64>,
    rc: Option<(u32, u32, u32)>,
    done: bool,
    err: Option<io::Error>,
}
impl Ppmd8Decoder {
    pub fn new(mut inp: ByteIn, size: Option<u64>) -> Result<Self> {
        let v = inp.byte()? as u32 | (inp.byte()? as u32) << 8;
        let (order, mem, restore) = ((v & 15) + 1, (v >> 4 & 0xff) + 1, v >> 12);
        if restore > 1 {
            return unsup("PPMd restore method");
        }
        let mut d = Self::raw(inp, mem << 20, order, restore)?;
        d.left = size;
        Ok(d)
    }
    pub fn raw(inp: ByteIn, mem: u32, order: u32, restore: u32) -> Result<Self> {
        Ok(Ppmd8Decoder { model: Model::new(mem, order, restore)?, win: Win::new(1 << 16), inp, left: None, rc: None, done: false, err: None })
    }
    fn fill(&mut self) -> io::Result<()> {
        let inp = &mut self.inp;
        let mut next = || inp.byte();
        let mut rc = RcSub { next: &mut next, range: 0, code: 0, low: 0, bot: 1 << 15 };
        match self.rc {
            Some((r, c, l)) => {
                rc.range = r;
                rc.code = c;
                rc.low = l;
            }
            None => rc.init()?,
        }
        let r = loop {
            if self.win.room() == 0 {
                break Ok(());
            }
            if self.left == Some(0) {
                self.done = true;
                // An end mark follows the data in archives that have one.
                let _ = self.model.decode(&mut rc);
                break Ok(());
            }
            match self.model.decode(&mut rc) {
                Ok(Some(b)) => {
                    self.win.put(b);
                    self.left = self.left.map(|l| l - 1);
                }
                Ok(None) if self.left.is_none() => {
                    self.done = true;
                    break Ok(());
                }
                Ok(None) => break Err(bad("PPMd")),
                Err(e) => break Err(e),
            }
        };
        self.rc = Some((rc.range, rc.code, rc.low));
        r
    }
}
lz_read!(Ppmd8Decoder);

pub fn ppmd7_encode(order: u32, mem: u32, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let mut m = Model::<false>::new(mem, order, 0)?;
    let mut rc = Enc7z { low: 0, range: !0, cache: 0, csize: 1, out: Vec::new() };
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = read_full(src, &mut buf)?;
        for &b in &buf[..n] {
            m.encode(&mut rc, Some(b));
        }
        out.write_all(&rc.out)?;
        rc.out.clear();
        if n < buf.len() {
            break;
        }
    }
    for _ in 0..5 {
        rc.shift();
    }
    out.write_all(&rc.out)?;
    Ok(())
}
/// `mem_mb` 1..=256, `order` 2..=16.
pub fn ppmd8_encode(order: u32, mem_mb: u32, restore: u32, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let mut m = Model::<true>::new(mem_mb << 20, order, restore)?;
    out.write_all(&(((order - 1) | (mem_mb - 1) << 4 | restore << 12) as u16).to_le_bytes())?;
    let mut rc = EncSub { low: 0, range: !0, out: Vec::new() };
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = read_full(src, &mut buf)?;
        for &b in &buf[..n] {
            m.encode(&mut rc, Some(b));
        }
        out.write_all(&rc.out)?;
        rc.out.clear();
        if n < buf.len() {
            break;
        }
    }
    m.encode(&mut rc, None);
    for _ in 0..4 {
        rc.out.push((rc.low >> 24) as u8);
        rc.low <<= 8;
    }
    out.write_all(&rc.out)?;
    Ok(())
}
