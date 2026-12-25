//! Multimedia predictors for data types 5..9 (`0x412fb0`, `0x412ffa`,
//! `0x413347`).  Types 5/6 are audio-like (adaptive linear predictor with
//! selectable delay), 7..9 image-like (per-channel predictors).
//!
//! A predictor record (`Mm::rec`, 0x7c bytes at `0x43f378` per channel) holds
//! dwords: 0..4 history (deltas), 5..9 weights, 10 last value, 11 last
//! delta, 12..22 error sums of the 11 candidate weight changes, 23..26 error
//! statistics (images), 27 counter, 28..30 context hashes.

use super::*;

/// `|x|` for the 12-bit signed value in the low bits of `x` (the table at
/// `0x43972c`)
#[inline(always)]
fn abs12(x: u32) -> u32 {
    ((((x & 0xfff) << 20) as i32) >> 20).unsigned_abs()
}

/// `cdq; shl edx,4; sbb eax,edx; sar eax,4` = signed division by 16 rounding
/// towards zero
#[inline(always)]
fn sdiv16(s: u32) -> u32 {
    ((s as i32) / 16) as u32
}

/// accumulate |e +- h[i]| for the 11 candidate weight changes
fn update_errs(r: &mut [u32; 31], eax: u32, last: u32) {
    r[12] = r[12].wrapping_add(abs12(eax));
    let hs = [r[0], r[1], r[2], r[3], last];
    for (i, &h) in hs.iter().enumerate() {
        r[13 + 2 * i] = r[13 + 2 * i].wrapping_add(abs12(eax.wrapping_sub(h)));
        r[14 + 2 * i] = r[14 + 2 * i].wrapping_add(abs12(h.wrapping_add(eax)));
    }
}

/// every 16 bytes: nudge the weight whose change gave the smallest error
/// (0x4134cd / 0x413976 compare differently but select the same entry)
fn adapt_weights(r: &mut [u32; 31]) {
    let mut best = r[12];
    r[12] = 0;
    let mut sel = 0usize;
    for k in 1..=10 {
        let v = r[12 + k];
        if v < best {
            best = v;
            sel = k;
        }
        r[12 + k] = 0;
    }
    let w = |k: usize| 5 + k;
    let lt = |r: &[u32; 31], k: usize, v: i32| (r[w(k)] as i32) < v;
    let gt = |r: &[u32; 31], k: usize, v: i32| (r[w(k)] as i32) > v;
    let (k, d) = match sel {
        1 if gt(r, 0, -0x20) => (0, 0xffff_ffff),
        2 if lt(r, 0, 0x20) => (0, 1),
        3 if gt(r, 1, -0x20) => (1, 0xffff_ffff),
        4 if lt(r, 1, 0x20) => (1, 1),
        5 if gt(r, 2, -0x20) => (2, 0xffff_ffff),
        6 if lt(r, 2, 0x20) => (2, 1),
        7 if gt(r, 3, -0x20) => (3, 0xffff_ffff),
        8 if lt(r, 3, 0x20) => (3, 1),
        // the original tests w3 but changes w4
        9 if gt(r, 3, -0x20) => (4, 0xffff_ffff),
        10 if lt(r, 3, 0x20) => (4, 1),
        _ => return,
    };
    r[w(k)] = r[w(k)].wrapping_add(d);
}

impl<'a> Ppm<'a> {
    /// 0x412ffa: compute the prediction (and order-1 context) for the next byte
    pub(crate) fn mm_predict(&mut self) {
        // ([0x45ade4], the length of a prediction replay queue at
        // [0x45ade8], is never set by the decoder: no replay, no recording)
        let n = self.nbytes;
        let ty = self.mmtype;
        let m = &mut *self.mm;
        let mut ebx: u32;
        if ty < 7 {
            m.pred[0] = 0;
            let eax = m.d738;
            m.pred[1] = eax;
            let e1 = (n.wrapping_sub(m.d730) & 0x7f) as usize;
            m.pred[2] = eax.wrapping_add(eax).wrapping_sub(m.d73c);
            let r = &mut m.rec[0];
            r[4] = m.hist[e1];
            r[3] = r[2];
            r[2] = r[1];
            r[1] = r[11].wrapping_sub(r[0]);
            r[0] = r[11];
            let mut s = r[5].wrapping_mul(r[0]);
            s = s.wrapping_add(r[10] << 4);
            s = s.wrapping_add(r[6].wrapping_mul(r[1]));
            s = s.wrapping_add(r[7].wrapping_mul(r[2]));
            s = s.wrapping_add(r[8].wrapping_mul(r[3]));
            s = s.wrapping_add(r[9].wrapping_mul(r[4]));
            m.pred[3] = sdiv16(s);
            m.pred[4] = m.hist[e1];
            m.pred[5] = m.hist[(n.wrapping_sub(m.d734) & 0x7f) as usize];
            // the low byte of prediction `sel`
            let sel = m.sel as usize;
            let mut al = m.pred.get(sel).copied().unwrap_or(0) as u8;
            if sel >= 4 {
                al = al.wrapping_add(m.d738 as u8);
            }
            self.g45e38b = al;
            if ty == 5 {
                ebx = 0x2e9;
                self.g45e38b = self.g45e38b.wrapping_add(0x80);
            } else {
                ebx = 0x2ed;
            }
            let r = &m.rec[0];
            if r[28] == 0 {
                ebx = ebx.wrapping_add(1);
            } else if r[29] == 0 {
                ebx = ebx.wrapping_add(2);
            } else if r[30] == 0 {
                ebx = ebx.wrapping_add(3);
            }
        } else {
            let ch = self.ch;
            let r = &mut m.rec[ch as usize & 3];
            r[3] = r[2];
            r[2] = r[1];
            r[1] = r[11].wrapping_sub(r[0]);
            r[0] = r[11];
            let mut s = r[5].wrapping_mul(r[0]);
            s = s.wrapping_add(r[10] << 4);
            s = s.wrapping_add(r[6].wrapping_mul(r[1]));
            s = s.wrapping_add(r[7].wrapping_mul(r[2]));
            s = s.wrapping_add(r[8].wrapping_mul(r[3]));
            s = s.wrapping_add(r[9].wrapping_mul(m.d740));
            m.pred[0] = sdiv16(s);
            let al = if r[23] > r[24] { r[10] as u8 } else { m.pred[0] as u8 };
            self.g45e38b = al;
            if ty == 7 {
                ebx = ch.wrapping_add(0x2f1);
                self.g45e38b = self.g45e38b.wrapping_add(0x80);
                if r[28] == 0 {
                    ebx = ebx.wrapping_add(2);
                } else if r[29] == 0 {
                    ebx = ebx.wrapping_add(4);
                } else if r[30] == 0 {
                    ebx = ebx.wrapping_add(6);
                }
            } else if ty == 8 {
                ebx = if r[28] != 0 { ch } else { 2 };
                ebx = ebx.wrapping_add(0x2f9);
            } else {
                ebx = if r[28] != 0 { ch } else { 4 };
                ebx = ebx.wrapping_add(0x2fc);
            }
            self.g45e38e = m.sgn[ch as usize & 3];
        }
        self.mmctx = ebx;
    }

    /// 0x413347: update the predictors with the decoded byte `sym` (`delta` is
    /// the sign-folded difference to the prediction)
    pub(crate) fn mm_update(&mut self, sym: u8, delta: u8) {
        if self.g45e391 == 0 && self.g45ae14 < self.imgq_n {
            return;
        }
        let rom = self.rom;
        let n = self.nbytes;
        let ty = self.mmtype;
        let m = &mut *self.mm;
        if ty < 7 {
            let ecx: u32 = if ty == 6 { sym as i8 as i32 as u32 } else { (sym as u32).wrapping_sub(0x80) };
            let e14 = ecx.wrapping_sub(m.d738); // [ebp-0x14]
            let eax = (((m.pred[3] as u8).wrapping_sub(ecx as u8) as i8 as i32) << 4) as u32;
            let r = &mut m.rec[0];
            let last = r[4];
            update_errs(r, eax, last);
            let al = (ecx as u8).wrapping_sub(r[10] as u8);
            r[27] = r[27].wrapping_add(1);
            r[10] = ecx;
            r[11] = al as i8 as i32 as u32;
            if r[27] as u8 & 0xf == 0 {
                adapt_weights(r);
            }
            m.hist[(n & 0x7f) as usize] = e14;
            let sel = m.sel as usize;
            if rom.msk_d3c[sel & 7] & n == 0 {
                // choose the best delay
                let mut best: u32 = 0xffff; // [ebp-0x20]
                m.d730 = 2;
                m.d734 = 2;
                let h = |i: u32| m.hist[(i & 0x7f) as usize];
                for ebx in 2..0x7cu32 {
                    let d1 = h(n.wrapping_sub(1)).wrapping_sub(h(n.wrapping_sub(1).wrapping_sub(ebx)));
                    let d0 = h(n).wrapping_sub(h(n.wrapping_sub(ebx)));
                    let mut s = abs12(d0).wrapping_add(abs12(d1));
                    let d2 = h(n.wrapping_sub(2)).wrapping_sub(h(n.wrapping_sub(2).wrapping_sub(ebx)));
                    s = s.wrapping_add(abs12(d2));
                    let acc = (m.acc[ebx as usize].wrapping_mul(0xd) >> 4).wrapping_add(s);
                    m.acc[ebx as usize] = acc;
                    if acc < m.acc[m.d730 as usize & 0x7f] {
                        m.d730 = ebx;
                    }
                    if s < best {
                        best = s;
                        m.d734 = ebx;
                    }
                }
            }
            // choose the best of six predictions
            let errs = [
                ecx.wrapping_sub(m.pred[0]),
                ecx.wrapping_sub(m.pred[1]),
                ecx.wrapping_sub(m.pred[2]),
                ecx.wrapping_sub(m.pred[3]),
                e14.wrapping_sub(m.pred[4]),
                e14.wrapping_sub(m.pred[5]),
            ];
            m.sel = 0;
            let ni = (n & 0xff) as usize;
            for (k, &err) in errs.iter().enumerate() {
                let ring = &mut m.errs[k];
                let old = ring[ni];
                ring[0x100] = ring[0x100].wrapping_sub(old);
                let v = rom.err_d54[(err & 0x1ff) as usize];
                ring[ni] = v;
                ring[0x100] = ring[0x100].wrapping_add(v);
                if (ring[0x100] as i32) < (m.errs[m.sel as usize][0x100] as i32) {
                    m.sel = k as u32;
                }
            }
            m.d73c = m.d738;
            m.d738 = ecx;
            let r = &mut m.rec[0];
            r[28] = (r[28] << 8).wrapping_add(delta as u32);
            r[29] = (r[29] << 8).wrapping_add(rom.h5554[delta as usize]);
            r[30] = (r[30] << 8).wrapping_add(rom.h5d54[delta as usize]);
        } else {
            let ch = self.ch as usize & 3;
            m.sgn[ch] = self.g45e38e;
            let ecx: u32 = if ty >= 8 { sym as i8 as i32 as u32 } else { (sym as u32).wrapping_sub(0x80) };
            let p = m.pred[0] as u8;
            let eax = ((p.wrapping_sub(ecx as u8) as i8 as i32) << 4) as u32;
            let l = m.d740;
            let r = &mut m.rec[ch];
            update_errs(r, eax, l);
            let a = p.wrapping_sub(ecx as u8);
            r[23] = r[23].wrapping_add(rom.e6554[a as usize]);
            let a = (r[10] as u8).wrapping_sub(ecx as u8);
            r[24] = r[24].wrapping_add(rom.e6554[a as usize]);
            let d = ((ecx as u8).wrapping_sub(r[10] as u8) as i8) as i32 as u32;
            r[11] = d;
            m.d740 = d;
            r[10] = ecx;
            r[27] = r[27].wrapping_add(1);
            if r[27] as u8 & 0xf == 0 {
                adapt_weights(r);
                if r[27] as u8 == 0 {
                    r[23] = r[23].wrapping_sub(r[25]);
                    r[25] = r[23];
                    r[24] = r[24].wrapping_sub(r[26]);
                    r[26] = r[24];
                }
            }
            if ty == 9 {
                std::mem::swap(&mut m.d740, &mut m.d744);
            }
            let r = &mut m.rec[ch];
            r[28] = (r[28] << 8).wrapping_add(delta as u32);
            if ty == 7 {
                r[29] = (r[29] << 8).wrapping_add(rom.h5954[delta as usize]);
                r[30] = (r[30] << 8).wrapping_add(rom.h6154[delta as usize]);
            }
        }
    }
}
