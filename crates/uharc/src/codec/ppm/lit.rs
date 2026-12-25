//! Symbol decoder (`0x41030f`): order-4 hashed contexts, order-2 records and
//! the binary-mode "delta" predictor (`0x40e885`, `0x40eba7`), falling back
//! to the order-1 coder.

use super::*;

/// Context values of one `decode_symbol` call shared with `order2`
/// (the original keeps them in the caller's stack frame).
struct Ctx {
    l50: u8,   // [ebp+0x4a] order-1 MRU symbol
    l3c: u8,   // [ebp+0x5e] order-2 MPS
    l10c: u32, // [ebp-0x72] order-1 context
    c6a4: u32, // order-4 context
    lfc: u32,  // [ebp-0x62]
    l104: u32, // [ebp-0x6a]
    l100: u32, // [ebp-0x66]
    l52: bool,
    l4e: bool,
    a4: Option<u32>, // [ebp-0xa] delta entry
}

impl<'a> Ppm<'a> {
    #[inline]
    fn excl_push(&mut self, s: u8) {
        let n = self.nex;
        self.excl[n as usize] = s;
        self.nex = n.wrapping_add(1);
    }
    #[inline]
    fn excl_contains(&self, s: u8) -> bool {
        self.excl[..self.nex as usize].contains(&s)
    }
    #[inline]
    fn see_bump(&mut self, i: usize, up: bool) {
        let p = &mut self.see[i & (SEE_LEN - 1)];
        if up {
            *p = p.wrapping_add((0x2000u32.wrapping_sub(*p)) >> 6);
        } else {
            *p = p.wrapping_sub(*p >> 6);
        }
    }
    /// `POS <= [0x444da4 + 4*s]` (symbol seen within the last 64 bytes)
    #[inline(always)]
    fn recent(&self, s: u8) -> bool {
        self.pos <= self.recent[s as usize]
    }
    /// symbol occurs in one of the four order-2 contexts (0x457964 marks)
    #[inline(always)]
    fn marked(&self, s: u8) -> bool {
        self.see[MARKS + s as usize] == self.nbytes
    }
    /// SEE adjustment of a frequency: returns the new value if it grows
    #[inline]
    fn see_freq(&self, i: usize, rest: u32, f: u32) -> Option<u32> {
        let p = self.see[i & (SEE_LEN - 1)];
        let d = 0x2000u32.wrapping_sub(p);
        if d == 0 {
            return None;
        }
        let q = dv(rest.wrapping_mul(p), d).wrapping_add(1);
        if q > f {
            Some(q.min(0xff))
        } else {
            None
        }
    }
    /// `[[0x45c68c]]`
    #[inline(always)]
    fn g68c(&self) -> u32 {
        self.g6b8[self.g45c68c as usize & 0x3ff]
    }

    /// 0x41030f
    pub(crate) fn decode_symbol(&mut self) {
        let rom = self.rom;
        let bm = self.binmode != 0;
        let mut esc = true; // [ebp+0x56]
        let mut mru_upd = true; // [ebp+0x62]
        let mut l40 = bm; // [ebp+0x5a]
        let c0 = self.c0;
        let c6a4 = if self.g45e3a0 == 2 {
            let c1 = self.c1;
            ((c0 >> 8) & 0xff) + ((c0 >> 16) & 0xff00) + ((c1 << 8) & 0xff0000) + (c1 & 0xff00_0000)
        } else {
            c0
        };
        self.g45c6a4 = c6a4;
        let lfc: u32 = if c6a4 & 0xc0 == 0xc0 { 0x10 } else { 0 }; // [ebp-0x62]
        self.g45c694 = ((c6a4 >> 13) ^ c6a4) & 0x7fff;
        let add = if !bm && rom.txtf[((c6a4 >> 16) & 0xff) as usize] != 0 { 0x10000 } else { 0 };
        let c69c = (c6a4 & 0xffff) + add;
        self.g45c69c = c69c;
        self.g45e394 = 0;
        self.g45e397 = 0;
        self.g45e39a = 0;
        self.g45e399 = 0;
        self.g45e39f = 0;
        self.g45e39d = 0;
        self.g45e393 = 0;
        self.g45e398 = 0;
        self.nex = 0;
        self.g45c658 = 0;
        self.g45c668 = 0;
        self.g45e3a1 = 0;
        self.g45e3a4 = 0;
        let o2i = c69c as usize & 0x1ffff; // ebx
        if let Some(p) = self.pend.take() {
            self.nex = 1;
            self.excl[0] = self.tb(p);
        }
        let c64c = self.g45c64c;
        if self.g45c674 > 1 || (c64c as u8).wrapping_sub(2) <= 2 {
            let mut edi = c64c;
            let mut ecx = c64c;
            if c64c <= 4 {
                edi = rom.per_d4[c64c as usize].wrapping_add(rm(self.nbytes, c64c));
            }
            if c64c <= 0x10 {
                ecx = rom.per_e8[c64c as usize].wrapping_add(rm(self.nbytes, c64c));
            }
            self.g45c68c = G_CCD4.wrapping_add(edi);
            self.g45c688 = ecx;
        }
        if l40 {
            let a = self.avg_b[0];
            let b = self.avg_b[1];
            l40 = if self.g45e38d != 0 { a.wrapping_mul(0x1f) < b << 5 } else { a < b };
        }
        let mut l76 = self.mmtype != 0 && !(self.g45c674 > 4 && self.g68c() > 0x3fe);
        let l52 = l40 && l76;
        let l4e = l52 && self.g45c640 < self.g45c654;
        let mut l10c = c6a4 & 0xff; // [ebp-0x72]
        if !bm && rom.txtf[((c6a4 >> 8) & 0xff) as usize] != 0 {
            l10c += 0x100;
        }
        let rec = self.o2r(o2i);
        let l104 = rom.w50d[(rec[0x13] >> 4) as usize]; // [ebp-0x6a]
        let l100 = rom.w4cd[(self.mru_n[l10c as usize] & 0xf) as usize]; // [ebp-0x66]
        let l3c = rec.get(9 + (rec[0x13] & 0xf) as usize).copied().unwrap_or(0); // [ebp+0x5e]
        let l50 = self.mru_s[l10c as usize]; // [ebp+0x4a]
        let n = self.nbytes;
        let (x698, see) = (&*self.x698, &mut *self.see);
        for g in self.x698p {
            see[MARKS + x698[g as usize & 0x3ffff] as usize] = n;
        }
        let mut l108 = 0u32; // [ebp-0x6e]
        let mut l28 = 0u8; // [ebp+0x72]
        let mut sym = 0u8; // [ebp+0x66]
        let mut bucket; // [ebp-0x76]

        // ---------------- order 4 ----------------
        'o4: loop {
            bucket = o4s(self.g45c694 as usize);
            if self.o4[bucket][0] as u8 == 0 {
                self.g45c694 = self.g45c694.wrapping_add(0x40000);
                break 'o4;
            }
            if (self.o4[bucket][3] >> 32) as u32 != c6a4 {
                self.g45c694 = self.g45c694.wrapping_add(0x8000);
                if self.g45c694 >= 0x40000 {
                    break 'o4;
                }
                continue;
            }
            // local copy: the SEE corrections below are undone after decoding
            let mut b = o4_bytes(&self.o4[bucket]);
            let mut f0 = 0xcu32; // [ebp-0x56]
            let mut ec = 0xcu32; // [ebp-0x52]
            self.g45e3a3 = 0xff;
            let mut k = 0usize;
            let mut sum = b[0] as u32;
            let mut fk = b[1] as u32;
            loop {
                let s = b[0xd + k];
                if s == l50 {
                    f0 = k as u32;
                }
                if s == l3c {
                    ec = k as u32;
                }
                sum += fk;
                k += 1;
                if k >= 0xc {
                    break;
                }
                fk = b[k + 1] as u32;
                if fk == 0 {
                    break;
                }
            }
            let b1a = b[0x1a] as u32;
            l108 = rom.w54d[(b1a >> 4) as usize];
            l28 = b[0xd + (b1a & 0xf) as usize];
            self.g45c678 = sum;
            // decide whether to skip this order
            if self.g45c6a0 == 0 && self.g45c674 > 1 && self.g45d104 <= self.g45d138 && self.g68c() > 0x3fe {
                let q = b1a >> 4;
                let e = ((b[0x1b] as u32) << 6).wrapping_mul(q);
                if e < self.g6b8[self.g45c688 as usize & 0x3ff] {
                    break 'o4;
                }
            }
            if rec[0] != 0 && (bm || rec[0x13] >= 0x30) {
                let b19 = b[0x19] as u32;
                if b19 & 0x38 == 0 {
                    let e = (rec[0x12] as u32).wrapping_mul((b19 & 4) + b[1] as u32 + (b[0x1a] as u32 >> 4));
                    let a = (rec[1] as u32 + (rec[0x13] as u32 >> 4)).wrapping_mul(self.g45c678);
                    if e < a {
                        break 'o4;
                    }
                }
                if rec[0x13] >= 0x60 && (rec[0x13] as u32 >> 2) > b[0x1a] as u32 {
                    break 'o4;
                }
            }
            self.g45e394 = 1;
            self.g45c6b0 = self.g45c6b0.wrapping_add(1);
            let c678 = self.g45c678;
            let mut c698 = c678;
            // symbols still allowed (the MPS index is always < 12)
            let mut mask = [false; 16];
            mask[..12].fill(true);
            if self.nex != 0 {
                let x = self.excl[0];
                let mut j = 0usize;
                loop {
                    if x == b[j + 0xd] {
                        c698 = c698.wrapping_sub(b[j + 1] as u32);
                        mask[j] = false;
                        break;
                    }
                    j += 1;
                    if b[j + 1] == 0 || j >= 0xc {
                        break;
                    }
                }
            }
            self.g45c698 = c698;
            if b[0] as u32 >= c698 {
                break 'o4;
            }
            self.g45e397 = l52 as u8;
            self.g45e394 = (!l4e) as u8;
            if l4e {
                break 'o4;
            }
            let mut see_esc = 0usize; // esi
            if b[2] == 0 {
                // single symbol: binary decision
                let s0 = b[0xd];
                let mut edx = b[1] as u32;
                let mut eax = 0u32;
                if s0 == l3c {
                    edx += rec[0x13] as u32 >> 4;
                    eax = 1;
                }
                if s0 == l50 {
                    eax |= 1;
                    edx += self.mru_n[l10c as usize] as u32;
                }
                if rec[7] != 0 && self.g45c6b0 < 6 {
                    eax |= 0x10;
                }
                if bm {
                    if self.recent(s0) {
                        eax |= 0x100;
                    }
                    if s0 == c6a4 as u8 {
                        eax |= 2;
                    }
                } else if rom.txtf[s0 as usize] != 0 {
                    eax |= 2;
                }
                if edx < 0x1e {
                    let esi_ = c6a4 & 0xe0;
                    eax |= esi_;
                    if bm {
                        if esi_ == ((c6a4 >> 8) & 0xe0) {
                            eax |= 8;
                        }
                        if esi_ == (s0 & 0xe0) as u32 {
                            eax |= 4;
                        }
                    } else {
                        eax |= ((rom.txtf[((c6a4 >> 8) & 0xff) as usize] as u32) << 2)
                            + ((rom.txtf[(c6a4 & 0xff) as usize] as u32) << 3);
                    }
                }
                if self.marked(s0) {
                    eax |= 0x200;
                }
                let pa = S_O4BIN.wrapping_add((rom.lvl_df0[edx as usize & 0x1ff] << 10).wrapping_add(eax) as usize);
                let v = self.rc_div(0x2000) & 0xffff;
                let p = self.see[pa & (SEE_LEN - 1)];
                if v < p {
                    esc = false;
                    self.g45e3a3 = 0;
                    sym = s0;
                    self.rc_dec(0, p);
                } else {
                    self.g45e3a3 = 0xc;
                    self.excl_push(s0);
                    self.rc_dec(p, 0x2000);
                }
                see_esc = pa;
            } else {
                let ecx = c698.wrapping_sub(b[0] as u32);
                let mut p42 = 0usize;
                let mut p3a = 0usize;
                let mut p2e = 0usize;
                let mut pedi = 0usize;
                let k2a = if self.g45d104 < self.g45d138 { (b[0x1a] & 0xf) as u32 } else { 0xc };
                let mut t = c698;
                if ecx < 0x80 {
                    let (edx, eax);
                    if bm {
                        let l2a = (c6a4 >> 8) & 0xe0;
                        edx = ((c6a4 & 0xe0) == l2a) as u32;
                        eax = (c6a4 & 0xc0) >> 5;
                    } else {
                        let l2a = (rom.txtf[((c6a4 >> 8) & 0xff) as usize] as u32) * 2;
                        edx = (rom.txtf[(c6a4 & 0xff) as usize] as u32) * 4 + l2a;
                        eax = ((c6a4 & 0xff) == 0xdf) as u32;
                    }
                    let idx = eax + edx + ((rec[7] != 0) as u32) * 8 + ((self.g45c6b0 >= 6) as u32) * 16;
                    let pa = S_O4ESC.wrapping_add(
                        (rom.lvl_9f0[b[0] as usize] << 8)
                            .wrapping_add(rom.lvl_9f0[ecx as usize & 0xff] << 5)
                            .wrapping_add(idx) as usize,
                    );
                    t = dv(ecx << 13, self.see[pa & (SEE_LEN - 1)]) + 1;
                    see_esc = pa;
                }
                // SEE corrections of selected symbol frequencies
                if mask[k2a as usize & 0xf] {
                    let cc = b[(k2a as usize & 0xf) + 1] as u32;
                    let bc = c698.wrapping_sub(cc);
                    let mut b8 = 0u32;
                    let mut e =
                        (b[0x1b] as u32 >> 4).wrapping_add(cc.wrapping_sub((cc == 2) as u32)).wrapping_add(l108);
                    if l28 == l3c {
                        b8 = 0x40;
                        e = e.wrapping_add(l104);
                    }
                    if l28 == l50 {
                        b8 |= 0x80;
                        e = e.wrapping_add(l100);
                    }
                    let mut x = dv(e << 4, bc.wrapping_add(e));
                    if k2a != 0 {
                        x |= 0x100;
                    }
                    if l28 & 0xc0 == 0xc0 {
                        x |= 0x20;
                    }
                    if self.recent(l28) {
                        x |= 0x200;
                    }
                    if self.marked(l28) {
                        x |= 0x400;
                    }
                    p2e = S_O4MPS.wrapping_add((lfc | x | b8) as usize);
                    if let Some(q) = self.see_freq(p2e, bc, cc) {
                        t = t.wrapping_add(q - cc);
                        b[(k2a as usize & 0xf) + 1] = q as u8;
                    }
                }
                if mask[f0 as usize] && k2a != f0 {
                    let d8 = b[f0 as usize + 1] as u32;
                    let b4 = c698.wrapping_sub(d8);
                    let e = d8.wrapping_add(l100);
                    let mut x = dv(e << 4, b4.wrapping_add(e));
                    if l50 & 0xc0 == 0xc0 {
                        x |= 0x20;
                    }
                    if l50 == l3c {
                        x |= 0x40;
                    }
                    if self.recent(l50) {
                        x |= 0x80;
                    }
                    if self.marked(l50) {
                        x |= 0x100;
                    }
                    x |= lfc;
                    p3a = S_O4MRU.wrapping_add(x as usize);
                    if let Some(q) = self.see_freq(p3a, b4, d8) {
                        t = t.wrapping_add(q - d8);
                        b[f0 as usize + 1] = q as u8;
                    }
                }
                if mask[ec as usize] && k2a != ec && f0 != ec {
                    let d0 = b[ec as usize + 1] as u32;
                    let b0 = c698.wrapping_sub(d0);
                    let e = d0.wrapping_add(l104);
                    let mut x = dv(e << 4, b0.wrapping_add(e));
                    if l3c & 0xc0 == 0xc0 {
                        x |= 0x20;
                    }
                    if self.recent(l3c) {
                        x |= 0x40;
                    }
                    if self.marked(l3c) {
                        x |= 0x80;
                    }
                    x |= lfc;
                    pedi = S_O4O2.wrapping_add(x as usize);
                    if let Some(q) = self.see_freq(pedi, b0, d0) {
                        t = t.wrapping_add(q - d0);
                        b[ec as usize + 1] = q as u8;
                    }
                }
                if mask[0] && k2a != 0 && f0 != 0 && ec != 0 {
                    let e0 = b[1] as u32;
                    let mut x = dv(e0 << 4, c698);
                    let s0 = b[0xd];
                    if s0 & 0xc0 == 0xc0 {
                        x |= 0x20;
                    }
                    if self.recent(s0) {
                        x |= 0x80;
                    }
                    if self.marked(s0) {
                        x |= 0x100;
                    }
                    x |= lfc;
                    p42 = S_O4FST.wrapping_add(x as usize);
                    let mut q = (c698.wrapping_mul(self.see[p42 & (SEE_LEN - 1)]) >> 13) + 1;
                    if q >= 0x100 {
                        q = 0xff;
                    }
                    t = t.wrapping_add(q.wrapping_sub(e0));
                    b[1] = q as u8;
                }
                // decode
                let v = self.rc_div(t) & 0xffff;
                let mut cum = 0u32;
                let mut e4 = 0u32;
                let mut k = 0usize;
                while k < 0xc {
                    if mask[k] {
                        let f = b[k + 1] as u32;
                        if f == 0 {
                            k = 0xc;
                            break;
                        }
                        e4 = cum + f;
                        if v < e4 {
                            esc = false;
                            sym = b[k + 0xd];
                            break;
                        }
                        self.excl_push(b[k + 0xd]);
                        cum = e4;
                    }
                    k += 1;
                }
                self.g45e3a3 = k as u8;
                let hi = if k == 0xc { self.rc_t } else { e4 };
                self.rc_dec(cum, hi);
                let got = k as u32;
                if p42 != 0 {
                    self.see_bump(p42, got == 0);
                }
                if p3a != 0 {
                    self.see_bump(p3a, got == f0);
                }
                if pedi != 0 {
                    self.see_bump(pedi, got == ec);
                }
                if p2e != 0 {
                    self.see_bump(p2e, got == k2a);
                }
            }
            // 0x4110e5
            if see_esc != 0 {
                self.see_bump(see_esc, !esc);
            }
            break 'o4;
        }

        // ---------------- 0x41112f ----------------
        'done: {
            if !esc {
                let f = o4_bytes(&self.o4[bucket])[(self.g45e3a3 as usize + 1) & 0x1f];
                if f < 7 {
                    self.o2_update_light(sym);
                }
                break 'done;
            }
            let a4 = if bm { self.delta_lookup() } else { None }; // [ebp-0xa]
            let mut l54 = true; // [ebp+0x46]
            let mut l2c = false; // [ebp+0x6e]
            self.g45c6b0 >>= 3;
            if let Some(a) = a4 {
                self.g45c6a0 = self.g45c6a0.wrapping_add(2);
                let e = self.de(a as usize);
                let e0 = e[0] as i32;
                let e1 = e[1] as i32;
                let e3 = e[3] & 0x7f;
                let v = rec[0x13] >= 0x90 || (e0 * 5 > e1 * 3 && e3 <= 2);
                self.g45e39d = v as u8;
            } else {
                self.g45e39d = 1;
            }
            let cx = Ctx { l50, l3c, l10c, c6a4, lfc, l104, l100, l52, l4e, a4 };
            loop {
                if self.g45e39d != 0 || l2c {
                    l54 = false;
                    let v = self.g45c6ac == 0
                        || self.o2r(o2i)[0x11] == 0
                        || (self.g45c6b4 < 0xffff && self.g68c() <= 0x3fe);
                    self.g45e39d = v as u8;
                    if v && self.o2r(o2i)[0] != 0 {
                        self.order2(o2i, &cx, &mut esc, &mut sym);
                    }
                }
                // 0x411961
                if l2c {
                    break;
                }
                self.g45e393 = esc as u8;
                if esc {
                    l2c = true;
                    let mut cl = true;
                    if !bm {
                        self.g45e393 = 0;
                    }
                    if let Some(a) = a4 {
                        self.g45c6a0 >>= 2;
                        let e = self.de(a as usize);
                        let e2 = e[2];
                        if self.excl_contains(e2) {
                            cl = false;
                            let e0 = e[0] as i32;
                            let e1 = e[1] as i32;
                            if e0 > 3 || (e1 >> 6) > e0 {
                                self.g45e393 = 0;
                            }
                        }
                        if cl {
                            self.g45e399 = l52 as u8;
                            if !l4e {
                                let mut arr = match self.pair_p {
                                    Some(p) => {
                                        let p = p as usize & 0x7e;
                                        [self.pair[p] as u32, self.pair[p + 1] as u32]
                                    }
                                    None => [e[0] as u32, e[1] as u32],
                                };
                                let e3 = e[3] as u32;
                                arr[1] = arr[1].wrapping_add(rom.w4cd[((e3 >> 3) & 0xf) as usize]);
                                arr[(e2 == l28) as usize] = arr[(e2 == l28) as usize].wrapping_add(l108);
                                arr[(e2 == l3c) as usize] = arr[(e2 == l3c) as usize].wrapping_add(l104);
                                arr[(e2 == l50) as usize] = arr[(e2 == l50) as usize].wrapping_add(l100);
                                let t = arr[0].wrapping_add(arr[1]);
                                let v = self.rc_div(t) & 0xffff;
                                let ga = self.g45c68c as usize & 0x3ff;
                                let gb = self.g45c688 as usize & 0x3ff;
                                if v < arr[0] {
                                    if self.g45e398 != 0 {
                                        self.g6b8[ga] >>= 1;
                                        self.g6b8[gb] >>= 1;
                                        self.g45c6b4 = (self.g45c6b4 >> 1) + 0xff;
                                    }
                                    self.excl_push(e2);
                                    self.rc_dec(0, arr[0]);
                                } else {
                                    if self.g45e398 != 0 {
                                        let old = self.g45c6b4;
                                        self.g6b8[ga] = self.g6b8[ga].wrapping_add(old);
                                        self.g45c6b4 = old << 1;
                                        self.g6b8[gb] = self.g6b8[gb].wrapping_add(old);
                                        if self.g45c6b4 > 0xffff {
                                            self.g45c6b4 = 0xffff;
                                        }
                                    }
                                    esc = false;
                                    sym = e2;
                                    self.rc_dec(arr[0], t);
                                }
                            }
                        }
                    }
                }
                // 0x411bc6
                if !esc || !l54 {
                    break;
                }
            }
            // ---------------- 0x411bd6: order 1 ----------------
            if !esc {
                break 'done;
            }
            mru_upd = false;
            self.g45e39f = l52 as u8;
            let mut ecx = l10c;
            let mut l1c = 0u8; // [ebp+0x7e]
            let mut l60 = 0u32; // [ebp+0x3a]
            let mut l5c = 0u32; // [ebp+0x3e]
            if bm {
                l1c = self.hist(self.g45c674);
                if self.g45c674 > 1 && self.g68c() != 0 {
                    ecx = l1c as u32 + 0x100;
                    mru_upd = true;
                }
                if l76 {
                    l76 = self.g45e38e != 0;
                    l1c = self.g45e38b;
                    l60 = self.mmctx;
                    l5c = self.mmtype as u32 + 0x304;
                } else {
                    let h = self.hist(self.g45c674.wrapping_mul(2));
                    l60 = rom.ctx72c[l1c.wrapping_sub(h) as usize].wrapping_add(0x201);
                    l5c = 0x304;
                }
            }
            let nex = self.nex as usize;
            if l40 {
                self.excl_map(nex, l1c, l76, false);
                let s = self.o1_decode(l60, l5c);
                sym = if l76 { l1c.wrapping_sub(s) } else { l1c.wrapping_add(s) };
                self.excl_map(nex, l1c, l76, true);
                self.o1_account(ecx, 0x301, sym);
            } else {
                let s = self.o1_decode(ecx, 0x301);
                sym = s;
                if bm {
                    let d = if l76 { l1c.wrapping_sub(s) } else { s.wrapping_sub(l1c) };
                    self.excl_map(nex, l1c, l76, false);
                    self.o1_account(l60, l5c, d);
                }
            }
        }

        // ---------------- 0x411e02: updates ----------------
        self.o4_update(sym);
        if self.g45e39d != 0 {
            self.o2_update(sym);
        }
        if self.g45e393 != 0 {
            self.delta_update(sym);
        }
        if l52 {
            let mut al = sym.wrapping_sub(self.g45e38b);
            if self.g45e38e != 0 {
                al = al.wrapping_neg();
            }
            let edx = self.mmtype as u32 + 0x304;
            let eax = self.mmctx;
            self.nex = 0;
            self.o1_cost_avg(eax, edx, al);
            if self.g45e39f != 0 {
                self.g45c658 = self.g45c658.wrapping_add(self.g45c668);
            }
            self.g45c654 = (self.g45c654.wrapping_mul(0x1f) >> 5).wrapping_add(self.g45c658);
        }
        loop {
            let i = self.g45e3a1.wrapping_sub(1);
            self.g45e3a1 = i;
            if i == 0xff {
                break;
            }
            let i = i as usize & 3;
            self.g45c690 = self.qfb[i];
            let ctx = self.qctx[i];
            let s = self.qsym[i];
            if ctx == 0x200 {
                self.o1_bump(s, ctx);
            } else {
                self.o1_update(s, ctx);
            }
        }
        self.output(sym);
        if mru_upd {
            let c = l10c as usize & 0x3ff;
            if self.mru_s[c] == sym {
                if self.mru_n[c] < 0xf {
                    self.mru_n[c] += 1;
                }
            } else {
                self.mru_n[c] = 0;
                self.mru_s[c] = sym;
            }
        }
        self.after_symbol(sym, true);
        self.push_hist(sym);
    }

    /// map the exclusion list to/from delta space around `base`
    /// (`neg`: x -> base - x, else x -> x - base; `back` inverts)
    fn excl_map(&mut self, n: usize, base: u8, neg: bool, back: bool) {
        for x in self.excl[..n].iter_mut() {
            *x = if neg {
                base.wrapping_sub(*x)
            } else if back {
                x.wrapping_add(base)
            } else {
                x.wrapping_sub(base)
            };
        }
    }

    /// 0x4111fe..0x411961: order-2 coding attempt
    #[inline(never)]
    fn order2(&mut self, o2i: usize, cx: &Ctx, esc: &mut bool, sym: &mut u8) {
        let rom = self.rom;
        let bm = self.binmode != 0;
        // local copy: the SEE corrections below are undone after decoding
        let mut r = self.o2r(o2i);
        let mut mask = [false; 16];
        mask[..8].fill(true);
        let mut cnt = 0u32; // [ebp-0x6]
        let mut f8 = 8u32; // [ebp-0x5e]
        let mut tot = r[0x12] as u32; // [ebp-0x2]
                                      // the exclusion list as a bitmap (it does not change during the scan)
        let mut ex = [0u64; 4];
        for &s in &self.excl[..self.nex as usize] {
            ex[(s >> 6) as usize] |= 1 << (s & 63);
        }
        let mut k = 0usize;
        loop {
            let s = r[9 + k];
            cnt += 1;
            if s == cx.l50 {
                f8 = k as u32;
            }
            if (ex[(s >> 6) as usize] >> (s & 63)) & 1 != 0 {
                tot = tot.wrapping_sub(r[k + 1] as u32);
                mask[k] = false;
            }
            k += 1;
            if r[k + 1] == 0 || k >= 8 {
                break;
            }
        }
        self.g45c6a8 = tot;
        self.g45e3a5 = 0xff;
        if tot << 2 <= (r[0] as u32) * 5 {
            return;
        }
        if ((r[0x11] as u32) << 2).wrapping_add(self.g45c6ac) >= 0x10 {
            return;
        }
        self.g45e39a = cx.l52 as u8;
        if cx.l4e {
            return;
        }
        let c6a8 = tot;
        let c6a4 = cx.c6a4;
        let mut see = 0usize; // esi
        let a4e2 = cx.a4.map(|a| self.de(a as usize)[2]);
        if r[2] == 0 {
            let s9 = r[9];
            let mut eax = r[1] as u32 >> 1;
            let mut ecx = 0u32;
            if s9 == cx.l50 {
                eax += self.mru_n[cx.l10c as usize & 0x3ff] as u32;
                ecx = 1;
            }
            if eax < 0x10 {
                let edx = if bm {
                    (c6a4 & 0xc0) >> 5
                } else {
                    (rom.txtf[((c6a4 >> 8) & 0xff) as usize] as u32) * 2 + (rom.txtf[(c6a4 & 0xff) as usize] as u32) * 4
                };
                ecx |= edx;
            }
            if bm && self.recent(s9) {
                ecx |= 8;
            }
            if self.marked(s9) {
                ecx |= 0x10;
            }
            let pa = S_O2BIN.wrapping_add((rom.lvl_df0[eax as usize & 0x1ff] << 5).wrapping_add(ecx) as usize);
            let v = self.rc_div(0x2000) & 0xffff;
            let p = self.see[pa & (SEE_LEN - 1)];
            if v < p {
                *esc = false;
                self.g45e3a5 = 0;
                self.g45e3a4 = 1;
                *sym = s9;
                self.rc_dec(0, p);
            } else {
                self.g45e3a5 = 8;
                self.excl_push(s9);
                self.rc_dec(p, 0x2000);
            }
            see = pa;
        } else {
            let mut pe = 0usize; // [ebp+0xe]
            let mut p16 = 0usize; // [ebp+0x16]
            let mut pedi = 0usize;
            let k7c = if self.g45d104 < self.g45d138 { (r[0x13] & 0xf) as u32 } else { 8 };
            let mut t = c6a8;
            if cnt < 8 {
                let e = c6a8.wrapping_sub(r[0] as u32);
                if e < 0x10 {
                    let idx =
                        rom.o2cnt[cnt as usize].wrapping_add(e & 0xc).wrapping_add((r[0x12] as u32 == c6a8) as u32);
                    let pa = S_O2ESC.wrapping_add(idx as usize);
                    t = dv(e << 13, self.see[pa & (SEE_LEN - 1)]) + 1 + (r[0] as u32 >> 1);
                    see = pa;
                }
            }
            let mut l80 = 0u32;
            if mask[k7c as usize & 0xf] {
                l80 = r[(k7c as usize & 0xf) + 1] as u32;
                let mut edi = 0u32;
                let l78 = c6a8.wrapping_sub(l80);
                let mut e = l80.wrapping_add(cx.l104);
                if cx.l3c == cx.l50 {
                    edi = 0x80;
                    e = e.wrapping_add(cx.l100);
                }
                let mut x = dv(e << 4, l78.wrapping_add(e));
                if k7c != 0 {
                    x |= 0x100;
                }
                if cx.l3c & 0xc0 == 0xc0 {
                    x |= 0x20;
                }
                if a4e2 == Some(cx.l3c) {
                    x |= 0x40;
                }
                if self.recent(cx.l3c) {
                    x |= 0x200;
                }
                if self.marked(cx.l3c) {
                    x |= 0x400;
                }
                x |= edi | cx.lfc;
                pedi = S_O2O2.wrapping_add(x as usize);
                if let Some(q) = self.see_freq(pedi, l78, l80) {
                    t = t.wrapping_add(q - l80);
                    r[(k7c as usize & 0xf) + 1] = q as u8;
                }
            }
            let mut l88 = 0u32;
            if mask[f8 as usize] && k7c != f8 {
                l88 = r[f8 as usize + 1] as u32;
                let l74 = c6a8.wrapping_sub(l88);
                let e = l88.wrapping_add(cx.l100);
                let mut x = dv(e << 4, l74.wrapping_add(e));
                if cx.l50 & 0xc0 == 0xc0 {
                    x |= 0x20;
                }
                if self.recent(cx.l50) {
                    x |= 0x40;
                }
                if self.marked(cx.l50) {
                    x |= 0x80;
                }
                x |= cx.lfc;
                p16 = S_O2MRU.wrapping_add(x as usize);
                if let Some(q) = self.see_freq(p16, l74, l88) {
                    t = t.wrapping_add(q - l88);
                    r[f8 as usize + 1] = q as u8;
                }
            }
            let mut l90 = 0u32;
            if mask[0] && k7c != 0 && f8 != 0 {
                l90 = r[1] as u32;
                let mut x = dv(l90 << 4, c6a8);
                let s9 = r[9];
                if s9 & 0xc0 == 0xc0 {
                    x |= 0x20;
                }
                if a4e2 == Some(s9) {
                    x |= 0x40;
                }
                if self.recent(s9) {
                    x |= 0x80;
                }
                if self.marked(s9) {
                    x |= 0x100;
                }
                x |= cx.lfc;
                pe = S_O2FST.wrapping_add(x as usize);
                let mut q = (c6a8.wrapping_mul(self.see[pe & (SEE_LEN - 1)]) >> 13) + 1;
                if q >= 0x100 {
                    q = 0xff;
                }
                t = t.wrapping_add(q.wrapping_sub(l90));
                r[1] = q as u8;
            }
            let v = self.rc_div(t) & 0xffff;
            let mut cum = 0u32;
            let mut e2 = 0u32;
            let mut k = 0usize;
            while k < 8 {
                if mask[k] {
                    let f = r[k + 1] as u32;
                    if f == 0 {
                        k = 8;
                        break;
                    }
                    e2 = cum + f;
                    if v < e2 {
                        *esc = false;
                        *sym = r[k + 9];
                        break;
                    }
                    self.excl_push(r[k + 9]);
                    cum = e2;
                }
                k += 1;
            }
            self.g45e3a5 = k as u8;
            let hi = if k == 8 { self.rc_t } else { e2 };
            self.rc_dec(cum, hi);
            let got = k as u32;
            if pe != 0 {
                r[1] = l90 as u8;
                self.see_bump(pe, got == 0);
            }
            if p16 != 0 {
                r[f8 as usize + 1] = l88 as u8;
                self.see_bump(p16, got == f8);
            }
            if pedi != 0 {
                r[(k7c as usize & 0xf) + 1] = l80 as u8;
                self.see_bump(pedi, got == k7c);
            }
            if !*esc && (r[(got as usize + 1) & 0xf] as u32) << 2 >= c6a8 {
                self.g45e3a4 = (c6a8 > 0x10) as u8 + 1;
            }
        }
        if see != 0 {
            self.see_bump(see, !*esc);
        }
    }

    /// 0x40e885: binary-mode "delta" predictor lookup; returns the index of
    /// the best entry (4 bytes: misses, hits, predicted byte, confidence)
    #[inline(never)]
    pub(crate) fn delta_lookup(&mut self) -> Option<u32> {
        let mut best = 0u32;
        let mut bl = 8u8;
        self.pair_p = None;
        let c0 = self.c0;
        let c1 = self.c1;
        let edx = c0 >> 8;
        let esi = c0 >> 16;
        let mut bh = 0u8;
        let eax = if c0 & 0xffff_0000 == 0xffff_0000 {
            0x10000
        } else if c0 & 0xffff == 0xffff {
            0x20000
        } else if c0 & 0xff00_0000 == 0xff00_0000 {
            0x30000
        } else if c0 & 0xff_0000 == 0xff_0000 {
            0x40000
        } else if c0 & 0xff00 == 0xff00 {
            0x50000
        } else if c0 & 0xff == 0xff {
            0x60000
        } else {
            0
        };
        let ecx = esi & 0xff00;
        let b0 = c0 & 0xff;
        self.didx[0] = (c1 >> 24) + ecx;
        self.didx[1] = edx & 0xffff;
        self.didx[2] = esi & 0xffff;
        self.didx[3] = (edx & 0xff00) + b0;
        self.didx[4] = ecx + (edx & 0xff);
        self.didx[5] = ecx + b0;
        self.didx[6] = (c1 & 0xffff).wrapping_add(eax);
        if b0 == 0xff {
            // 16-bit increments of the high halves at 0x44604a / 0x44604e
            for d in &mut self.didx[1..3] {
                *d = (*d & 0xffff) | (((*d >> 16) as u16).wrapping_add(1) as u32) << 16;
            }
        }
        let c64c = self.g45c64c;
        let cl = self.hist(c64c);
        let b4 = self.hist(c64c.wrapping_mul(2));
        let ph = if self.g45e395 as u32 == c64c {
            if c0 & 0xff == 1 {
                bh = 8;
            }
            ((c0 >> 16) == 0xf6ff) as u32
        } else if c64c == 0 {
            self.bad = true;
            0
        } else {
            self.nbytes % c64c
        };
        let v = (ph << 8).wrapping_add(cl.wrapping_sub(b4) as u32);
        self.didx[7] = v;
        let t7 = DELTA_BASE[7].wrapping_add(v) as usize & (DELTA_N - 1);
        self.delta[t7][2] = cl.wrapping_add(cl).wrapping_sub(b4);
        while bh < 8 {
            let e = self.de(self.delta_entry(bh as usize));
            if e[0] != 0 && e[3] < 0x80 {
                // score hits * 256 * confidence / misses (< 2^23); `sc > best`
                // is tested as `num >= (best + 1) * misses` (< 2^31), so the
                // division is only done for a new best
                let (num, d) = (((e[1] as u32) << 8) * e[3] as u32, e[0] as u32);
                if num >= (best + 1) * d {
                    best = num / d;
                    bl = bh;
                }
            }
            bh += 1;
        }
        if bl < 8 {
            let ei = self.delta_entry(bl as usize);
            let e = self.de(ei);
            let e0 = e[0];
            let e1 = e[1];
            if e1 > e0 || (e[3] & 0x7f) > 1 {
                if c64c > 1 {
                    self.g45e398 = (bl == 7) as u8;
                }
                if e0 == 2 && e1.wrapping_sub(3) < 4 {
                    let i = ((e1 as u32) << 3).wrapping_sub(0x18).wrapping_add(bl as u32);
                    self.pair_p = Some(i.wrapping_mul(2));
                }
                if e0 == 3 && e1.wrapping_sub(4) < 4 {
                    let i = ((e1 as u32) << 3).wrapping_sub(0x20).wrapping_add(bl as u32);
                    self.pair_p = Some(i.wrapping_mul(2).wrapping_add(0x40));
                }
                self.g45e396 = bl;
                return Some(ei as u32);
            }
        }
        if self.g45c674 > 1 {
            let a = self.g45c68c as usize & 0x3ff;
            self.g6b8[a] >>= 1;
        }
        None
    }

    /// delta predictor entry `i`
    #[inline(always)]
    fn de(&self, i: usize) -> [u8; 4] {
        self.delta[i & (DELTA_N - 1)]
    }
    /// order-2 record `i` (0..0x20000); the upper half lives in the memory
    /// of the delta tables, like in the original
    #[inline(always)]
    pub(crate) fn o2r(&self, i: usize) -> [u8; 20] {
        if i < O2_LOW {
            o2_bytes(&self.o2[i])
        } else {
            let d = ((i - O2_LOW) * 5) & 0x7ffff;
            let mut r = [0u8; 20];
            for (k, c) in r.chunks_exact_mut(4).enumerate() {
                c.copy_from_slice(&self.delta[d + k]);
            }
            r
        }
    }
    #[inline(always)]
    pub(crate) fn o2_put(&mut self, i: usize, r: [u8; 20]) {
        if i < O2_LOW {
            self.o2[i] = o2_words(&r);
        } else {
            let d = ((i - O2_LOW) * 5) & 0x7ffff;
            for (k, c) in r.chunks_exact(4).enumerate() {
                self.delta[d + k] = [c[0], c[1], c[2], c[3]];
            }
        }
    }

    #[inline]
    fn delta_entry(&self, k: usize) -> usize {
        DELTA_BASE[k & 7].wrapping_add(self.didx[k & 7]) as usize & (DELTA_N - 1)
    }

    /// 0x40eba7: update the delta predictor entries with the decoded byte
    #[inline(never)]
    pub(crate) fn delta_update(&mut self, c: u8) {
        for bh in 0..8u8 {
            let ei = self.delta_entry(bh as usize);
            let e = self.de(ei);
            if e[0] != 0 && bh == self.g45e396 {
                if self.g45e399 != 0 {
                    let x = if c == e[2] {
                        self.g45e39f = 0;
                        e[1] as u32
                    } else {
                        e[0] as u32
                    };
                    let q = dv(x << 14, e[0] as u32 + e[1] as u32);
                    let cst = self.cost(q);
                    self.g45c658 = self.g45c658.wrapping_add(cst);
                }
                if let Some(p) = self.pair_p {
                    let p = p as usize & 0x7e;
                    let i = (c == e[2]) as usize;
                    self.pair[p + i] = self.pair[p + i].wrapping_add(1);
                    if self.pair[p + 1] >= 0xfe || self.pair[p] >= 0xfe {
                        self.pair[p] = self.pair[p].wrapping_add(1) >> 1;
                        self.pair[p + 1] = self.pair[p + 1].wrapping_add(1) >> 1;
                    }
                }
            }
            // a new entry starts with one hit and one miss
            self.delta[ei] = if e[0] == 0 { [2, 2, c, 0] } else { delta_step(e, c) };
        }
    }
}

/// the per-entry part of 0x40eba7: count a hit or miss of the predicted byte
/// (written with selects: whether `c` was predicted is not predictable)
#[inline(always)]
fn delta_step(e: [u8; 4], c: u8) -> [u8; 4] {
    let (e0, e1, e2, e3) = (e[0], e[1], e[2], e[3] & 0x7f);
    let half = |x: u8| x.wrapping_add(1) >> 1;
    // predicted byte seen
    let hv = e1 >= 0xfe;
    let h0 = if hv { half(e0) } else { e0 };
    let h1 = if hv { half(e1) } else { e1 }.wrapping_add(1);
    let h3 = if e3 < 0x7f { e3 + 1 } else { e3 };
    // another byte: count a miss, replace the prediction once unconfident
    let mv = e0 >= 0xfe;
    let m0 = if mv { half(e0) } else { e0 }.wrapping_add(1);
    let m1 = if mv { half(e1) } else { e1 };
    let low = e3 < 2;
    let m2 = if low { c } else { e2 };
    let m3 = if low { 0 } else { e3 >> 1 }.wrapping_add(0x80);
    if c == e2 {
        [h0, h1, e2, h3]
    } else {
        [m0, m1, m2, m3]
    }
}
