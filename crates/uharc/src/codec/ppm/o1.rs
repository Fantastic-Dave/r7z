//! Order-1 / order-0 frequency coder (`0x411f8b`, `0x412257`, `0x412a59`)
//! and its statistics maintenance (`0x40e3eb`, `0x40e4ff`, `0x40e672`,
//! `0x40e6d5`).
//!
//! Context `c` (0..0x30e) owns 256 u16 frequencies `frq[c]` and a Fenwick
//! tree `cum[c]` (entry 0 = total, entry k = sum of the frequencies of
//! symbols `k - lowbit(k) .. k-1`).  `esc[c]` is the escape count.  Contexts
//! 0..0x1ff are order-1, 0x200 is order-0, 0x209..0x300 are the multimedia
//! delta contexts and 0x301..0x30e the static fallbacks.

use super::*;

/// context number as an index into the (padded) order-1 tables
#[inline(always)]
fn cx(c: u32) -> usize {
    (c as usize).min(O1_N - 1)
}

/// sum (mod 2^16) of `f[k]` over the symbols `k` that have a nonzero
/// frequency in `seen` or are flagged in `ex` (written branch-free so that
/// it vectorises)
#[inline]
fn masked_sum(f: &[u16; 256], seen: &[u16; 256], ex: &[bool; 256]) -> u16 {
    let mut s = 0u16;
    for k in 0..256 {
        let m = ((seen[k] != 0) | ex[k]) as u16;
        s = s.wrapping_add(f[k] & m.wrapping_neg());
    }
    s
}

/// add `inc` to the frequency of `sym` and to its Fenwick tree; returns the
/// new total
#[inline(always)]
fn fen_add(f: &mut [u16; 256], t: &mut [u16; 256], sym: u8, inc: u16) -> u16 {
    f[sym as usize] = f[sym as usize].wrapping_add(inc);
    // nodes sym+1, +lowbit, .. until the index wraps to 0 (at most 8); a
    // fixed number of steps with the increment masked once done, since the
    // number of nodes is not predictable
    let mut b = sym.wrapping_add(1);
    for _ in 0..8 {
        let d = if b != 0 { inc } else { 0 };
        t[b as usize] = t[b as usize].wrapping_add(d);
        b = b.wrapping_add(b & b.wrapping_neg());
    }
    t[0] = t[0].wrapping_add(inc);
    t[0]
}

/// rebuild the Fenwick tree whose entries 1..256 hold the frequencies
fn fenwick_build(t: &mut [u16; 256]) {
    let mut s = 1usize;
    while s < 0x80 {
        let mut i = 256 - 2 * s;
        loop {
            t[i] = t[i].wrapping_add(t[i - s]);
            i -= 2 * s;
            if i == 0 {
                break;
            }
        }
        s *= 2;
    }
}

impl<'a> Ppm<'a> {
    /// shared part of 0x412257 / 0x412a59: SEE context of the "most recent
    /// symbol" test
    #[inline]
    fn mru_see(&self, ctx: u32, s: u8, f: u32, si: u16, escc: u32) -> u32 {
        let t = self.rom.w48d[(self.mru_n[cx(ctx)] & 0xf) as usize];
        let mut x = dv((f.wrapping_add(t)) << 4, t.wrapping_add(escc).wrapping_add(si as u32));
        if f <= 0x600 {
            x |= if f > 0x100 {
                0x30
            } else if f > 0x40 {
                0x20
            } else {
                0x10
            };
        }
        if ctx & 0xc0 == 0xc0 {
            x |= 0x40;
        }
        if s & 0xc0 == 0xc0 {
            x |= 0x80 << ((s == 0xff) as u32);
        }
        let ecx = x | 0x200;
        if self.binmode != 0 {
            if self.pos.wrapping_sub(self.lastpos[s as usize]) <= 0x40 {
                x = ecx;
            }
        } else if self.rom.txtf[s as usize] != 0 {
            x = ecx;
        }
        if self.see[MARKS + s as usize] == self.nbytes {
            x |= 0x400;
        }
        x
    }

    /// SEE estimate of the escape total for a small context; returns the
    /// total and the SEE entry used
    #[inline]
    fn see_total(&self, si: u32, escc: u32) -> (u32, usize) {
        let q = ((escc << 5) as i32).checked_div(si.wrapping_add(escc) as i32).unwrap_or(0) as u32;
        let a = S_O1TOT.wrapping_add(q as usize);
        let mut t = dv(si << 13, self.see[a & (SEE_LEN - 1)]) + 1;
        if t >= 0x4000 {
            t = 0x3fff;
        }
        (t, a)
    }

    #[inline]
    fn see_up(&mut self, a: usize) {
        let p = &mut self.see[a & (SEE_LEN - 1)];
        *p = p.wrapping_add(0x2000u32.wrapping_sub(*p) >> 6);
    }
    #[inline]
    fn see_down(&mut self, a: usize) {
        let p = &mut self.see[a & (SEE_LEN - 1)];
        *p = p.wrapping_sub(*p >> 6);
    }

    /// add the code length of `[lo, hi)` out of `[0x45c67c]` to `[0x45c648]`
    #[inline]
    fn add_cost(&mut self, lo: u32, hi: u32) {
        let t = self.rc_t;
        let q = self.qdiv(hi.wrapping_sub(lo) << 14, t);
        self.g45c648 = self.g45c648.wrapping_add(self.cost(q));
    }

    /// total of context `c` minus the frequencies of the first `n` excluded
    /// symbols (the order of subtraction does not matter: u16 wrap-around)
    #[inline]
    fn excl_total(&self, tree: usize, frq: usize, n: usize) -> u16 {
        let f = &self.o1t[frq][FRQ];
        let mut si = self.o1t[tree][CUM][0];
        for &s in &self.excl[..n] {
            si = si.wrapping_sub(f[s as usize]);
        }
        si
    }

    /// 0x412257: decode a symbol in order-1 context `ctx` (falling back to
    /// `[0x45c690]`), excluding the symbols listed at 0x45dd6e.  Adds the code
    /// length to `[0x45c648]`.
    pub(crate) fn o1_symbol(&mut self, ctx: u32) -> u8 {
        let mut n = self.nex as usize;
        let c = cx(ctx);
        let mut tree = c;
        let mut si = self.o1t[c][CUM][0];
        let escc = self.esc[c] as u32;
        let lim = escc.wrapping_mul(self.ba3c[c]);
        let mut edi = 0usize;
        let mut frq;
        let v;
        'search: {
            if si as u32 <= lim {
                let f = cx(self.g45c690);
                tree = f;
                frq = f;
                si = self.excl_total(f, f, n);
                v = self.rc_div(si as u32);
                break 'search;
            }
            frq = c;
            si = self.excl_total(c, c, n);
            if ctx < 0x200u32.wrapping_shr(self.binmode as u32) {
                let s = self.mru_s[c];
                if !self.excl[..n].contains(&s) {
                    let f = self.o1t[c][FRQ][s as usize] as u32;
                    let x = self.mru_see(ctx, s, f, si, escc);
                    let pa = S_O1MRU.wrapping_add(x as usize);
                    let p = self.see[pa & (SEE_LEN - 1)];
                    let vv = self.rc_div(0x2000) & 0xffff;
                    let hit = vv < p;
                    let (lo, hi) = if hit {
                        (0, p)
                    } else {
                        self.excl[n] = s;
                        si = si.wrapping_sub(f as u16);
                        n += 1;
                        (p, 0x2000)
                    };
                    let cst = self.cost(2u32.wrapping_mul(hi.wrapping_sub(lo)));
                    self.g45c648 = self.g45c648.wrapping_add(cst);
                    self.rc_dec(lo, hi);
                    if hit {
                        self.see_up(pa);
                        return s;
                    }
                    self.see_down(pa);
                }
            }
            if si == 0 {
                let f = cx(self.g45c690);
                tree = f;
                frq = f;
                si = self.excl_total(f, f, n);
                v = self.rc_div(si as u32);
                break 'search;
            }
            let t = if ctx < 0x200 && si < 0x2000 {
                let (t, a) = self.see_total(si as u32, escc);
                edi = a;
                t
            } else {
                (si as u32).wrapping_add(escc)
            };
            let vv = self.rc_div(t);
            if (vv as u16) < si {
                v = vv;
                break 'search;
            }
            // escape to the fallback context; exclude everything seen here
            let mut bm = [false; 256];
            for &s in &self.excl[..n] {
                bm[s as usize] = true;
            }
            let lo = si as u32;
            let hi = self.rc_t;
            self.add_cost(lo, hi);
            self.rc_dec(lo, hi);
            let fo_i = cx(self.g45c690);
            let s16 = masked_sum(&self.o1t[fo_i][FRQ], &self.o1t[c][FRQ], &bm);
            let t2 = (self.o1t[fo_i][CUM][0] as u32).wrapping_sub(s16 as u32);
            let v2 = self.rc_div(t2) as u16;
            let (fc, fo) = (&self.o1t[c][FRQ], &self.o1t[fo_i][FRQ]);
            let mut s16 = 0u16;
            let mut k = 0x100usize;
            let mut fail = false;
            loop {
                k -= 1;
                if fc[k] == 0 && !bm[k] {
                    s16 = s16.wrapping_add(fo[k]);
                }
                if s16 > v2 {
                    break;
                }
                if k == 0 {
                    // cannot happen with valid data
                    fail = true;
                    break;
                }
            }
            let hi = s16 as u32;
            let lo = hi.wrapping_sub(fo[k] as u32);
            if fail {
                self.bad = true;
            }
            self.add_cost(lo, hi);
            self.rc_dec(lo, hi);
            if edi != 0 {
                self.see_down(edi);
            }
            return k as u8;
        }
        // 0x412865: tree descent with exclusions
        let mut rem = si.wrapping_sub(v as u16);
        let t = &self.o1t[tree][CUM];
        let mut cur = 0usize;
        if n != 0 {
            let fr0 = &self.o1t[frq][FRQ];
            let mut ptrs = [0usize; 32];
            let mut fr = [0u16; 32];
            let mut len = n.min(32);
            for i in 0..len {
                let s = self.excl[i] as usize;
                ptrs[i] = s;
                fr[i] = fr0[s];
            }
            let mut step = 0x80usize;
            while step != 0 {
                let node = cur + step;
                let mut sum = 0u32;
                for i in 0..len {
                    if node > ptrs[i] {
                        sum = sum.wrapping_add(fr[i] as u32);
                    }
                }
                let tn = t[node & 0xff];
                if (tn as i32) < rem as i32 + (sum as u16) as i32 {
                    let mut i = 0usize;
                    while i < len {
                        if node > ptrs[i] {
                            len -= 1;
                            ptrs[i] = ptrs[len];
                            fr[i] = fr[len];
                            continue;
                        }
                        i += 1;
                    }
                    cur = node;
                    rem = rem.wrapping_sub(tn.wrapping_sub(sum as u16));
                }
                step >>= 1;
            }
        } else {
            let mut dl = 0x80usize;
            while dl != 0 {
                let node = cur + dl;
                let tn = t[node & 0xff];
                if rem > tn {
                    cur = node;
                    rem = rem.wrapping_sub(tn);
                }
                dl >>= 1;
            }
        }
        let sym = cur & 0xff;
        let hi = rem.wrapping_add(v as u16) as u32;
        let lo = hi.wrapping_sub(self.o1t[frq][FRQ][sym] as u32);
        self.add_cost(lo, hi);
        self.rc_dec(lo, hi);
        if edi != 0 {
            self.see_up(edi);
        }
        sym as u8
    }

    /// 0x412a59: code length of `sym` in context `ctx` (encoder-side
    /// simulation, adds to `[0x45c648]`; also trains the MRU SEE entry)
    pub(crate) fn o1_cost(&mut self, ctx: u32, sym: u8) {
        let c = cx(ctx);
        let escc = self.esc[c] as u32;
        let lim = self.ba3c[c].wrapping_mul(escc);
        let mut esc_from: Option<usize> = None; // [ebp-0x10]
        let tot = self.o1t[c][CUM][0] as u32;
        let mut n = self.nex as usize;
        let mut ebx = ctx;
        let mut f14; // [ebp-0x14]
        'tail: {
            if tot <= lim {
                ebx = self.g45c690;
                f14 = cx(ebx);
                break 'tail;
            }
            f14 = c;
            let mut s0c: u16 = 0xffff; // [ebp-0xc]
            if ctx < 0x200u32.wrapping_shr(self.binmode as u32) {
                let s = self.mru_s[c];
                if !self.excl[..n].contains(&s) {
                    let f = self.o1t[c][FRQ][s as usize] as u32;
                    s0c = self.excl_total(c, c, n);
                    let x = self.mru_see(ctx, s, f, s0c, escc);
                    let pa = S_O1MRU.wrapping_add(x as usize);
                    let p = self.see[pa & (SEE_LEN - 1)];
                    let hit = s == sym;
                    let ecx = if hit {
                        p
                    } else {
                        self.excl[n] = s;
                        n += 1;
                        s0c = s0c.wrapping_sub(f as u16);
                        0x2000u32.wrapping_sub(p)
                    };
                    let cst = self.cost(2u32.wrapping_mul(ecx));
                    self.g45c648 = self.g45c648.wrapping_add(cst);
                    if hit {
                        self.see_up(pa);
                        return;
                    }
                    self.see_down(pa);
                }
            }
            if self.o1t[c][FRQ][sym as usize] != 0 {
                break 'tail;
            }
            if s0c == 0xffff {
                s0c = self.excl_total(c, c, n);
            }
            if s0c != 0 {
                let si = s0c as u32;
                let t = if ctx < 0x200 && s0c < 0x2000 { self.see_total(si, escc).0 } else { escc.wrapping_add(si) };
                let q = dv(t.wrapping_sub(si) << 14, t);
                self.g45c648 = self.g45c648.wrapping_add(self.cost(q));
                esc_from = Some(f14);
            }
            ebx = self.g45c690;
            f14 = cx(ebx);
        }
        // 0x412d69
        let t: u32;
        if ebx < 0x301 {
            let cx16 = self.excl_total(cx(ebx), f14, n);
            let e = self.esc[cx(ebx)] as u32;
            t = if ebx < 0x200 && cx16 < 0x2000 {
                self.see_total(cx16 as u32, e).0
            } else {
                e.wrapping_add(cx16 as u32)
            };
        } else {
            let fo = &self.o1t[f14][FRQ];
            let mut s = self.o1t[cx(ebx)][CUM][0];
            match esc_from {
                Some(ef) => {
                    let mut bm = [false; 256];
                    for &e in &self.excl[..n] {
                        bm[e as usize] = true;
                    }
                    s = s.wrapping_sub(masked_sum(fo, &self.o1t[ef][FRQ], &bm));
                }
                None => {
                    for &e in &self.excl[..n] {
                        s = s.wrapping_sub(fo[e as usize]);
                    }
                }
            }
            t = s as u32;
        }
        let t = t & 0xffff;
        let f = self.o1t[f14][FRQ][sym as usize] as u32;
        if t == 0 {
            self.bad = true;
            return;
        }
        let q = (f << 14) / t;
        self.g45c648 = self.g45c648.wrapping_add(self.cost(q));
    }

    /// 0x411f8b: order-1 stage.  Chooses between a uniform 8-bit code, the
    /// order-1 context and the order-0 context based on running cost
    /// estimates; queues the statistics updates.
    pub(crate) fn o1_decode(&mut self, ctx: u32, fb: u32) -> u8 {
        let mut single = true; // [ebp-4]
        let ring = (self.g45c650.wrapping_add(1)) & 0xff;
        self.g45c648 = 0;
        let flag = (fb == 0x301) as usize; // [ebp-8]
        self.g45c650 = ring;
        let old = self.ring[ring as usize];
        self.g45c690 = fb;
        let s = self.g45c644.wrapping_sub(old);
        self.g45c644 = s;
        let sym: u8;
        if !(0x6d4250..0xfeff01).contains(&s) {
            sym = self.o1_symbol(ctx);
            if self.g45e39f != 0 {
                self.g45c668 = self.g45c668.wrapping_add(self.g45c648);
            }
        } else if s >= 0x91adc0 {
            let v = self.rc_div(0x100);
            sym = v as u8;
            let lo = v & 0xff;
            self.rc_dec(lo, lo + 1);
            if self.g45e39f != 0 {
                self.g45c668 = self.g45c668.wrapping_add(0x9240);
            }
            self.o1_cost(ctx, sym);
        } else {
            let o0 = 0x302 + flag as u32;
            let ecx;
            let c10;
            if self.avg_a[flag] >= self.avg_b[flag] {
                sym = self.o1_symbol(ctx);
                ecx = self.g45c648;
                self.g45c690 = o0;
                self.g45c648 = 0;
                self.o1_cost(0x200, sym);
                c10 = self.g45c648;
                self.g45c648 = ecx;
            } else {
                self.g45c690 = o0;
                sym = self.o1_symbol(0x200);
                ecx = self.g45c648;
                self.g45c690 = fb;
                self.g45c648 = 0;
                c10 = ecx;
                self.o1_cost(ctx, sym);
            }
            if self.g45e39f != 0 {
                self.g45c668 = self.g45c668.wrapping_add(ecx);
            }
            let i = self.g45e3a1 as usize & 3;
            self.qsym[i] = sym;
            self.ring[self.g45c650 as usize & 0xff] = ecx;
            self.qctx[i] = 0x200;
            self.qfb[i] = o0;
            let a = self.avg_a[flag].wrapping_mul(0x1f) >> 5;
            single = false;
            self.g45c644 = self.g45c644.wrapping_add(ecx);
            self.g45e3a1 = self.g45e3a1.wrapping_add(1);
            self.avg_a[flag] = a.wrapping_add(c10);
        }
        // 0x4121d4
        let i = self.g45e3a1 as usize & 3;
        self.g45e3a1 = self.g45e3a1.wrapping_add(1);
        self.qfb[i] = fb;
        self.qctx[i] = ctx;
        self.qsym[i] = sym;
        let c = self.g45c648;
        if single {
            self.ring[self.g45c650 as usize & 0xff] = c;
            self.g45c644 = self.g45c644.wrapping_add(c);
            let a = self.avg_a[flag].wrapping_mul(0x1f) >> 5;
            self.avg_a[flag] = a.wrapping_add(c);
        }
        let a = self.avg_b[flag].wrapping_mul(0x1f) >> 5;
        self.avg_b[flag] = a.wrapping_add(c);
        sym
    }

    /// 0x412ed2: cost of `sym` in `ctx` (fallback `fb`), queue the update
    pub(crate) fn o1_account(&mut self, ctx: u32, fb: u32, sym: u8) {
        self.g45c690 = fb;
        self.g45c648 = 0;
        self.o1_cost(ctx, sym);
        let i = self.g45e3a1 as usize & 3;
        self.g45e3a1 = self.g45e3a1.wrapping_add(1);
        self.qfb[i] = self.g45c690;
        self.qctx[i] = ctx;
        self.qsym[i] = sym;
        let f = (fb == 0x301) as usize;
        let c = self.g45c648;
        let a = self.avg_a[f].wrapping_mul(0x1f) >> 5;
        self.avg_a[f] = c.wrapping_add(a);
        let a = self.avg_b[f].wrapping_mul(0x1f) >> 5;
        self.avg_b[f] = c.wrapping_add(a);
    }

    /// 0x412f80: cost of `sym` in `ctx` (fallback `fb`) into the average 0x45c640
    pub(crate) fn o1_cost_avg(&mut self, ctx: u32, fb: u32, sym: u8) {
        self.g45c690 = fb;
        self.g45c648 = 0;
        self.o1_cost(ctx, sym);
        let a = self.g45c640.wrapping_mul(0x1f) >> 5;
        self.g45c640 = a.wrapping_add(self.g45c648);
    }

    /// 0x40e3eb: halve the frequencies of `c` and rebuild its tree
    pub(crate) fn o1_halve(&mut self, c: u32) {
        let c = cx(c);
        let f = &mut self.o1t[c][FRQ];
        let mut sum = 0u32;
        // the original works on pairs of frequencies as one dword
        for k in 0..0x80 {
            let w = f[2 * k] as u32 | (f[2 * k + 1] as u32) << 16;
            let v = (w.wrapping_add(0x10001) & 0xfffe_fffe) >> 1;
            f[2 * k] = v as u16;
            f[2 * k + 1] = (v >> 16) as u16;
            sum = sum.wrapping_add(v);
        }
        let [t, f] = &mut self.o1t[c];
        t[1..].copy_from_slice(&f[..255]);
        t[0] = ((sum & 0xffff) + (sum >> 16)) as u16;
        fenwick_build(t);
    }

    /// 0x40e4ff: rescale context `c`
    pub(crate) fn o1_rescale(&mut self, ctx: u32) {
        let c = cx(ctx);
        let bm = self.binmode;
        let f = &mut self.o1t[c][FRQ];
        // text mode: halve rounding up; binary mode: halve, dropping
        // counts <= 0x10 (zero stays zero either way; branch-free so that it
        // vectorises)
        let mut sum = 0u32;
        for w in f.iter_mut() {
            let nw = if bm == 0 {
                w.wrapping_add(1) >> 1
            } else if *w > 0x10 {
                *w >> 1
            } else {
                0
            };
            *w = nw;
            sum = sum.wrapping_add(nw as u32);
        }
        let [t, f] = &mut self.o1t[c];
        t[1..].copy_from_slice(&f[..255]);
        t[0] = sum as u16;
        fenwick_build(t);
        let t0 = t[0] as u32;
        if t0 != 0 {
            let e = self.esc[c].wrapping_add(1) >> 1;
            self.esc[c] = e;
            let mut v = (e as u32) + t0;
            if ctx < 0x200u32.wrapping_shr(bm as u32) {
                v = v.wrapping_mul(0x60);
            } else {
                v <<= 8;
            }
            if self.mmtype == 3 && (t0 as i32) > ((e as u32) << 3) as i32 {
                v <<= 4;
            }
            self.ae38[c] = v;
        }
    }

    /// 0x40e672: add `inc_b[idx]` to symbol `sym` of context `[0x45c690]`
    pub(crate) fn o1_bump(&mut self, sym: u8, idx: u32) {
        let c = cx(self.g45c690);
        let inc = self.inc_b[cx(idx)];
        let [t, f] = &mut self.o1t[c];
        if fen_add(f, t, sym, inc) >= 0x4000 {
            self.o1_halve(c as u32);
        }
    }

    /// 0x40e6d5: update context `ctx` with symbol `sym`
    pub(crate) fn o1_update(&mut self, sym: u8, ctx: u32) {
        let c = cx(ctx);
        let s = sym as usize;
        let di = self.inc_u[c];
        let f = self.o1t[c][FRQ][s];
        let esc = self.esc[c];
        let mut eax = (esc as u32).wrapping_add(f as u32);
        let (ms, mn) = (&mut self.mru_s[c], &mut self.mru_n[c]);
        if *ms == sym {
            eax <<= 5;
            if *mn < 0xf {
                *mn += 1;
            }
        } else {
            *mn = 0;
            *ms = sym;
        }
        let ae = self.ae38[c].wrapping_sub(eax);
        self.ae38[c] = ae;
        let esc = if f == 0 {
            self.o1_bump(sym, ctx);
            self.ba3c[c] = self.ba3c[c].wrapping_add(self.binmode as u32);
            esc.wrapping_add(di)
        } else {
            let k = self.ba3c[c];
            if (self.o1t[c][CUM][0] as u32) <= k.wrapping_mul(esc as u32) {
                self.o1_bump(sym, ctx);
            }
            self.ba3c[c] = k >> 4;
            esc
        };
        self.esc[c] = esc;
        let [t, f] = &mut self.o1t[c];
        let tot = fen_add(f, t, sym, di);
        if esc as i32 + tot as i32 >= 0x4000 || (ae as i32) < 0 {
            self.o1_rescale(ctx);
        }
    }
}
