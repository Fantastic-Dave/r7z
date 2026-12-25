//! Model maintenance: segment starts, mode switch, rescaling, per-symbol
//! context updates and the output side of the text transform.

use super::*;

/// u32 context check of an order-4 bucket
#[inline(always)]
pub(crate) fn o4_ctx(b: &[u8; 32]) -> u32 {
    u32::from_le_bytes([b[28], b[29], b[30], b[31]])
}

impl<'a> Ppm<'a> {
    /// 0x40deb6: start of a segment (every 256 KB / 16 KB, or file start):
    /// reset the order-1 statistics, advance the next boundary and read the
    /// data type of the segment (0..9).
    pub(crate) fn new_segment(&mut self) {
        let bm = self.binmode;
        self.ba3c[..0x209].fill(bm as u32);
        self.ae38[..0x209].fill(0x4000);
        self.mru_s[..0x208].fill(0xff);
        self.mru_n[..0x208].fill(0);
        if bm != 0 {
            self.pair.fill(1);
            self.delta.fill([0; 4]);
        }
        for c in 0..0x209 {
            self.o1t[c][CUM] = [0; 256];
            self.o1t[c][FRQ] = [0; 256];
        }
        let o0 = self.rom.o0tree;
        for c in 0x301..0x30f {
            self.o1t[c][CUM] = o0;
            // all entries but the very last one (0x601fe + 2..0x1c00)
            let n = if c == 0x30e { 255 } else { 256 };
            for x in self.o1t[c][CUM][..n].iter_mut() {
                *x <<= 3;
            }
            self.o1t[c][FRQ] = [8; 256];
        }
        self.esc[..0x209].fill(1);
        self.mflag[..0x148].copy_from_slice(&self.rom.mflag0);
        for c in 0x209..0x301 {
            self.o1_rescale(c); // 0x40e4ff
        }
        self.rescale_o2(); // 0x40d58d
        self.g45c6b0 = 0;
        self.g45c6ac = 0;
        self.g45c6a0 = 0;
        self.g45c6b4 = 0x1ff;
        self.g45c68c = G_CCD4;
        self.g45c688 = 0;
        self.g6b8[..0x290].fill(0); // 0x45c6b8..0x45d0f8
        self.recent = [0; 256];
        self.lastpos = [0; 256];
        self.per = [0; 256];
        self.g45c66c = 0;
        self.g45c674 = 1;
        self.g45c64c = 1;
        self.g45c670 = 0;
        self.ring = [0x9240; 256];
        self.g45c650 = 0xff;
        self.g45c644 = 0x91adc0;
        self.avg_a = [0; 2];
        self.avg_b = [0; 2];
        self.g45c640 = 0;
        self.g45c654 = 0;
        let next;
        if self.fe_on {
            let step = 0x40000u32.wrapping_shr(2 * bm as u32);
            self.seg_end = self.seg_end.wrapping_add(step);
            if self.seg_end > self.total {
                self.seg_end = self.total;
            }
            let mut edx = self.file_idx;
            loop {
                let e = self.fe_get(edx);
                if e >= self.seg_end {
                    break;
                }
                edx = edx.wrapping_add(1);
                let e2 = self.fe_get(edx);
                self.file_idx = self.file_idx.wrapping_add(1);
                if e2 >= self.text_end || e2 >= self.g45d124 || self.bad {
                    break;
                }
            }
            next = self.fe_get(self.file_idx);
        } else {
            next = self.total;
        }
        self.seg_end = next;
        let fi = self.file_idx;
        if fi != 0 {
            let prev = self.fe_get(fi - 1);
            let ecx = next.wrapping_sub(prev); // size of the current file
            let mut edx = prev;
            if fi > 1 {
                edx = prev.wrapping_sub(self.fe_get(fi - 2)); // size of the previous file
            }
            // ([0x45e387] is never set by the decoder, so this is OUTN)
            let esi = self.outn;
            // file-size specific tweaks of the original (benchmark corpus files)
            if edx == 0x8f4d0 && ecx == 0x2d9a22 {
                self.rescale_o4();
                self.rescale_o4();
            }
            if edx == 0x75a45 && ecx == 0x68302 {
                self.rescale_o4();
            }
            if (edx == 0x17e5f8 && ecx == 0x2cc640) || (edx == 0x2cc640 && ecx == 0x6af80) {
                self.rescale_o4();
                self.rescale_o2();
            }
            let clear = (edx == 0x388dc2 && ecx == 0x16dd2e)
                || (edx == 0x7d4c0 && ecx == 0x3c41e)
                || (edx != 0xfb670 && ecx == 0xfb670 && esi >= self.g45d124);
            if clear {
                // only the first 1 MB of the order-4 table and 1.25 MB of
                // the order-2 block are cleared
                for h in 0..0x8000 {
                    self.o4[o4s(h)] = [0; 4];
                }
                self.o2.fill([0; 5]);
                if esi >= self.g45d124 {
                    self.g45e395 = 0xa;
                }
            }
        }
        // data type of this segment
        let v = self.rc_div(10);
        let t = v & 0xff;
        self.rc_dec(t, t + 1);
        self.set_mmtype(v as u8);
    }

    /// shared tail of 0x40deb6 / 0x41013c: switch data type
    pub(crate) fn set_mmtype(&mut self, bl: u8) {
        if bl == self.mmtype {
            return;
        }
        self.mmtype = bl;
        let i = bl as u32;
        self.mmctx = rom32(0x4246c8 + 4 * i);
        self.mmper = rom32(0x4246a0 + 4 * i);
        self.g45e38c = rom8(0x424718 + i);
        self.g45e38e = 0;
        self.g45e38b = 0;
        self.ch = 0;
        self.g45e38d = (bl == 5 || bl == 6) as u8;
        if bl > 4 {
            *self.mm = Mm::new(); // 0x412fb0
        }
    }

    /// 0x40d58d: halve (>>2) the order-2 statistics
    pub(crate) fn rescale_o2(&mut self) {
        let n = 0x20000u32.wrapping_shr(self.binmode as u32) as usize;
        for i in 0..n {
            let mut r = self.o2r(i);
            if r[0] == 0 {
                continue;
            }
            let mut bh = 0u8;
            for k in (0..8).rev() {
                let v = r[1 + k] >> 2;
                r[1 + k] = v;
                bh = bh.wrapping_add(v);
            }
            let d = if bh != 0 { ((r[0] as u32 >> 2) + 1) as u8 } else { 0 };
            r[0] = d;
            r[0x11] >>= 1;
            let v = r[0x13] & 0xf;
            r[0x13] = v;
            r[0x12] = bh.wrapping_add(d);
            if r[1 + v as usize] == 0 {
                r[0x13] = 0;
            }
            self.o2_put(i, r);
        }
    }

    /// 0x40d604: halve (>>2) the order-4 statistics, dropping empty buckets
    pub(crate) fn rescale_o4(&mut self) {
        let o4 = &mut self.o4;
        let mut eax = 0usize;
        loop {
            let edi = o4s(eax);
            let mut b = o4_bytes(&o4[edi]);
            if b[0] == 0 {
                eax = (eax & 0x7fff) + 1;
                if eax >= 0x8000 {
                    return;
                }
                continue;
            }
            let mut bh = 0u8;
            for k in (0..12).rev() {
                let v = b[1 + k] >> 2;
                b[1 + k] = v;
                bh = bh.wrapping_add(v);
            }
            if bh == 0 {
                o4[edi] = o4_words(&b);
                // remove: shift the rest of the probe chain down
                let mut dst = edi;
                let mut ebx = eax;
                loop {
                    ebx += 0x8000;
                    if ebx >= O4_N {
                        break;
                    }
                    let src = o4s(ebx);
                    if o4[src][0] as u8 == 0 {
                        break;
                    }
                    o4[dst] = o4[src];
                    dst = src;
                }
                o4[dst][0] &= !0xff;
                // re-examine the same slot
                continue;
            }
            b[0] = ((b[0] as u32 >> 2) + 1) as u8;
            b[0x19] = (b[0x19] & 0x3f) >> 1;
            let v = b[0x1a] & 0xf;
            b[0x1a] = v;
            b[0x1b] = 0;
            if b[1 + v as usize] == 0 {
                b[0x1a] = 0;
            }
            o4[edi] = o4_words(&b);
            eax += 0x8000;
            if eax >= O4_N {
                eax = (eax & 0x7fff) + 1;
                if eax >= 0x8000 {
                    return;
                }
            }
        }
    }

    /// 0x40d6d1: switch from text mode to binary mode.  Undo the text
    /// transform on (the recent part of) the history buffer and rebuild the
    /// match hashes and order-4 contexts from it.
    pub(crate) fn to_binary_mode(&mut self) {
        let rom = self.rom;
        let sv138 = self.g45d138;
        let sv120 = self.g45d120;
        let sv104 = self.g45d104;
        let mask = self.mask;
        let mut save = [0u8; 256];
        let mut edx = self.pos;
        for s in save.iter_mut() {
            *s = self.tb(edx);
            edx = (edx + 1) & mask;
        }
        let ecx = (self.dict - 0x140) >> 1;
        let start = (self.pos + 0x140) & mask; // [ebp-0x10]
        let mut edx = (start + ecx) & mask;
        if ecx > self.nbytes {
            edx = 0;
        }
        self.g45e39b = 0;
        let mut eax = start;
        // edx = read position (transformed text), eax = write position
        while edx != self.pos {
            let mut bl = !self.tb(edx);
            let esi = (eax + 1) & mask;
            let st = self.g45e39b;
            if st == 1 {
                let i = (self.g45e39e as u32).wrapping_sub(0xa6).wrapping_mul(0xb);
                let al = !rom8(0x427179u32.wrapping_add(i).wrapping_add(bl as u32));
                self.g45e39b = 0;
                self.tw(eax, al);
                eax = esi;
            } else if bl < 0x80 && st == 0 {
                self.tw(eax, !bl);
                eax = esi;
            } else {
                let edi = (eax + 1) & mask;
                let bh = rom.wclass[bl as usize];
                if bh >= 0xc8 {
                    bl = bl.wrapping_sub(self.g45e39b);
                    self.g45e39b = 0;
                    self.tw(eax, !bl);
                    eax = edi;
                } else if bh == 0x64 {
                    self.g45e39b = 1;
                    self.g45e39e = bl;
                } else if bh == 0x63 {
                    self.g45e39b = 0x20;
                } else {
                    let mut src = rom32(0x426ac3 + 4 * bh as u32);
                    let mut cnt = rom8(0x426c53 + bh as u32);
                    if self.g45e39b != 0 {
                        self.g45e39b = 0;
                        let c = rom8(src).wrapping_add(0x20);
                        src = src.wrapping_add(1);
                        self.tw(eax, c);
                        eax = edi;
                        cnt = cnt.wrapping_sub(1);
                    }
                    loop {
                        let c = rom8(src);
                        self.tw(eax, c);
                        eax = (eax + 1) & mask;
                        src = src.wrapping_add(1);
                        if edx == eax {
                            break;
                        }
                        cnt = cnt.wrapping_sub(1);
                        if cnt == 0 {
                            break;
                        }
                    }
                }
            }
            if edx == eax {
                break;
            }
            edx = (edx + 1) & mask;
        }
        let v = self.g45d140.wrapping_add(eax).wrapping_sub(self.pos) & mask;
        self.g45e39b = 0;
        self.pos = eax;
        self.g45d140 = v;
        let mut e = eax;
        for &s in save.iter() {
            self.tw(e, s);
            e = (e + 1) & mask;
        }
        let mut e = start;
        for _ in 0..0x40 {
            e = e.wrapping_sub(1) & mask;
            self.tw(e, 0);
        }
        let dict = self.dict as usize;
        self.txt.copy_within(0..0x100, dict);
        self.rescale_o4();
        self.o2.fill([0; 5]);
        self.mh1.fill(0xffff_ffff);
        self.mh2.fill(0xffff_ffff);
        self.mlen.fill(0);
        self.mchk.fill(0);
        self.c0 = 0;
        self.c1 = 0;
        self.c2 = 0;
        self.g45e394 = 0;
        self.g45e397 = 0;
        let pos = self.pos;
        let mut esi = if (pos.wrapping_add(self.dict).wrapping_sub(start) & mask) > 0x8000 {
            pos.wrapping_add(0xffff_8000) & mask
        } else {
            0xffff_ffff
        };
        let mut edx = start;
        while edx != self.pos {
            let (c0, c1, c2) = (self.c0, self.c1, self.c2);
            let h1 = (((c0 >> 13) ^ c0) & 0x3ffff) as usize;
            let h2 = (((((c1 >> 15) ^ c1) << 6) ^ (((c0 >> 15) ^ c0) << 4) ^ ((c2 >> 15) ^ c2)) & 0x3ffff) as usize;
            self.mh2[2 * h2 + 1] = self.mh2[2 * h2];
            self.mh2[2 * h2] = edx;
            self.mh1[2 * h1] = edx;
            self.mh1[2 * h1 + 1] = c0;
            let mut learn = false;
            if edx == esi {
                esi = 0xffff_ffff;
                learn = true;
            } else if esi == 0xffff_ffff {
                learn = true;
            }
            if learn {
                self.o4_find_for_update();
                let c = self.tb(edx);
                self.o4_update(c); // 0x40ecc7
            }
            let (c0, c1, c2) = (self.c0, self.c1, self.c2);
            self.c2 = (c2 << 8).wrapping_add(c1 >> 24);
            self.c1 = (c1 << 8).wrapping_add(c0 >> 24);
            let b = self.tb(edx) as u32;
            edx = (edx + 1) & mask;
            self.c0 = (c0 << 8).wrapping_add(b);
        }
        self.g45d138 = sv138;
        self.g45d120 = sv120;
        self.g45d104 = sv104;
        self.init_see();
        self.text_end = 0xffff_ffff;
        self.binmode = 1;
        self.seg_end = self.outn;
    }

    /// part of 0x40d6d1 (0x40da89..0x40db24): locate the order-4 bucket of C0
    fn o4_find_for_update(&mut self) {
        let c0 = self.c0;
        self.g45c6a4 = c0;
        let h = ((c0 >> 13) ^ c0) & 0x7fff;
        self.g45c694 = h;
        loop {
            let b = &o4_bytes(&self.o4[o4s(self.g45c694 as usize)]);
            if b[0] == 0 {
                // 16-bit add to the high half at 0x45c696
                let hi = ((self.g45c694 >> 16) as u16).wrapping_add(4);
                self.g45c694 = (self.g45c694 & 0xffff) | (hi as u32) << 16;
                return;
            }
            if o4_ctx(b) == self.g45c6a4 {
                let mut sum = b[0] as u32;
                self.g45e3a3 = 0xff;
                let mut p = 0usize;
                let mut bl = b[1] as u32;
                loop {
                    p += 1;
                    sum += bl;
                    if p >= 0xc {
                        break;
                    }
                    bl = b[p + 1] as u32;
                    if bl == 0 {
                        break;
                    }
                }
                self.g45c678 = sum;
                return;
            }
            self.g45c694 = self.g45c694.wrapping_add(0x8000);
            if self.g45c694 >= 0x40000 {
                return;
            }
        }
    }

    /// `[[0x45d148]] = x` (MPS info of the current order-4 hash)
    #[inline]
    fn set_mchk(&mut self, x: u8) {
        match self.mchk_p {
            Some(i) => self.mchk[i as usize & 0x3ffff] = x,
            None => self.bad = true,
        }
    }

    /// 0x40ecc7: update (or create) the order-4 bucket for symbol `c`
    #[inline(never)]
    pub(crate) fn o4_update(&mut self, c: u8) {
        if self.g45c694 < 0x40000 {
            let bi = o4s(self.g45c694 as usize);
            let mut b = o4_bytes(&self.o4[bi]);
            let mut k = self.g45e3a3 as usize;
            if k == 0xff {
                k = 0;
                while b[k + 0xd] != c {
                    k += 1;
                    if k >= 0xc {
                        break;
                    }
                }
            }
            if self.g45e394 != 0 && k < 0xc {
                let f = (b[k + 1] as i32) >> 6;
                if f > b[0] as i32 {
                    self.g45d104 = self.g45d104.wrapping_add(4);
                }
            }
            if self.g45e397 != 0 {
                let x;
                if k < 0xc {
                    self.g45e39a = 0;
                    self.g45e399 = 0;
                    self.g45e39f = 0;
                    x = b[k + 1] as u32;
                } else {
                    x = b[0] as u32;
                }
                let q = dv(x << 14, self.g45c698);
                self.g45c658 = self.g45c658.wrapping_add(self.cost(q));
            }
            let mut ah = ((self.rom.lim4a0[b[0] as usize] as u32) < self.g45c678) as u8;
            let mut halve = false;
            if k < 0xc {
                let mut al = b[0x19] & 0xc0;
                let fk = b[k + 1] as i32 + 1;
                let half = (b[1] as i32) >> 1;
                if fk < half {
                    al = al.wrapping_add(0x40);
                    if al == 0 {
                        ah = 1;
                    }
                } else {
                    al = (((al as i32) >> 1) & 0xc0) as u8;
                }
                b[0x19] = (b[0x19] & 0x3f) | al;
                if k != 0 {
                    let hi = (b[0x1a] as i32) >> 4;
                    if hi >= 4 && (b[0x1a] & 0xf) == k as u8 {
                        halve = true;
                    }
                }
            }
            if halve || ah != 0 {
                // halves b[0..=12] (count byte included)
                for x in b[..13].iter_mut() {
                    *x = x.wrapping_add(1) >> 1;
                }
            }
            if k < 0xc {
                b[k + 1] = b[k + 1].wrapping_add(2);
                if (b[0x19] & 0x3f) < 0x3f {
                    b[0x19] += 1;
                }
                if (b[0x1a] & 0xf) == k as u8 {
                    if b[0x1a] < 0xf0 {
                        b[0x1a] += 0x10;
                    }
                    if b[0x1b] < 0xf8 {
                        b[0x1b] += 8;
                    }
                } else {
                    b[0x1b] >>= 1;
                    b[0x1a] = k as u8;
                }
                self.g45d120 = self.g45d120.wrapping_add(5);
            } else {
                b[0] = b[0].wrapping_add(2);
                k = 1;
                b[0x1b] >>= 1;
                while b[k + 1] != 0 {
                    k += 1;
                    if k == 0xb {
                        break;
                    }
                }
                if b[k + 1] >= 6 {
                    k = 0;
                } else {
                    b[k + 1] = self.g45e3a4.wrapping_add(2);
                    b[k + 0xd] = c;
                    b[0x1a] = k as u8;
                }
                let f = (b[0x19] & 0x3f) as i32 >> 1;
                b[0x19] = ((b[0x19] & 0xc0) as i32 + f) as u8;
            }
            // keep the symbols sorted by frequency
            while k != 0 {
                let dl = b[k + 1];
                if dl < b[k] {
                    break;
                }
                let dh = b[k + 0xc];
                b[k + 1] = b[k];
                b[k] = dl;
                b[k + 0xc] = b[k + 0xd];
                b[k + 0xd] = dh;
                k -= 1;
                b[0x1a] = b[0x1a].wrapping_sub(1);
            }
            self.g45e3a3 = k as u8;
            self.o4[bi] = o4_words(&b);
            self.g45d138 = self.g45d138.wrapping_add(2);
            if self.g45d138 > 0x800 {
                self.g45d138 >>= 1;
                self.g45d120 >>= 1;
                self.g45d104 >>= 1;
            }
            self.set_mchk(b[0x1a]);
        } else {
            // new bucket: pick the least used slot of the probe chain
            let h = self.g45c694 & 0x7fff;
            self.g45c694 = h;
            let base = h as usize;
            let mut edi = 0usize;
            let mut edx = 0usize;
            loop {
                let e = &o4_bytes(&self.o4[o4s(base + edx)]);
                if e[0] == 0 {
                    edi = edx;
                    break;
                }
                let b = (e[1] as i32) + 1;
                let cur = &o4_bytes(&self.o4[o4s(base + edi)]);
                let t = (cur[1] as i32 > b) as i32 + (cur[0x19] & 0x3f) as i32;
                if ((e[0x19] & 0x3f) as i32) < t {
                    edi = edx;
                }
                edx += 0x8000;
                if edx >= 0x40000 {
                    break;
                }
            }
            if edx < 0x38000 {
                self.o4[o4s(base + edx + 0x8000)][0] &= !0xff;
            }
            let mut nb = [0u8; 32];
            nb[0] = 1;
            nb[0x1a] = 0x20;
            nb[1] = self.g45e3a4.wrapping_add(1);
            nb[0xd] = c;
            nb[28..32].copy_from_slice(&self.g45c6a4.to_le_bytes());
            self.o4[o4s(base + edi)] = o4_words(&nb);
            self.set_mchk(0x20);
        }
    }

    /// 0x40f049: update the order-2 record for `c` (after a deterministic
    /// order-4 hit)
    pub(crate) fn o2_update_light(&mut self, c: u8) {
        let ri = self.g45c69c as usize & 0x1ffff;
        let mut r = self.o2r(ri);
        if r[0] == 0 {
            r = [0; 20];
            r[0] = 2;
            r[1] = 2;
            r[0x12] = 4;
            r[9] = c;
            self.o2_put(ri, r);
            return;
        }
        let mut k = 0usize;
        while r[k + 9] != c {
            k += 1;
            if k >= 8 {
                break;
            }
        }
        o2_halve_if(&mut r, &self.rom.lim5a0);
        r[0x12] = r[0x12].wrapping_add(1);
        if k < 8 {
            r[k + 1] = r[k + 1].wrapping_add(1);
            if (r[0x13] & 0xf) == k as u8 {
                if r[0x13] < 0x40 {
                    r[0x13] += 0x10;
                }
            } else {
                r[0x13] = k as u8;
            }
        } else {
            r[0x11] = r[0x11].wrapping_add(1);
            k = 1;
            r[0] = r[0].wrapping_add(1);
            while r[k + 1] != 0 {
                k += 1;
                if k == 7 {
                    break;
                }
            }
            if r[k + 1] >= 0xc {
                k = 0;
            } else {
                let d = 1u8.wrapping_sub(r[k + 1]);
                r[0x12] = r[0x12].wrapping_add(d);
                r[k + 1] = 1;
                r[k + 9] = c;
                r[0x13] = k as u8;
            }
        }
        self.g45e3a5 = o2_sort(&mut r, k) as u8;
        self.o2_put(ri, r);
    }

    /// 0x40f19a: update the order-2 record for `c` (after an order-4 escape)
    #[inline(never)]
    pub(crate) fn o2_update(&mut self, c: u8) {
        let ri = self.g45c69c as usize & 0x1ffff;
        let mut r = self.o2r(ri);
        if r[0] == 0 {
            r = [0; 20];
            r[0] = 3;
            r[1] = 3;
            r[0x12] = 6;
            r[9] = c;
            self.o2_put(ri, r);
            return;
        }
        let mut k = self.g45e3a5 as usize;
        if k == 0xff {
            k = 0;
            while r[k + 9] != c {
                k += 1;
                if k >= 8 {
                    break;
                }
            }
        }
        if self.g45e39a != 0 {
            let x;
            if k < 8 {
                self.g45e399 = 0;
                self.g45e39f = 0;
                x = r[k + 1] as u32;
            } else {
                x = r[0] as u32;
            }
            let q = dv(x << 14, self.g45c6a8);
            self.g45c658 = self.g45c658.wrapping_add(self.cost(q));
        }
        o2_halve_if(&mut r, &self.rom.lim5a0);
        r[0x12] = r[0x12].wrapping_add(4);
        if k < 8 {
            self.g45c6ac = self.g45c6ac.wrapping_mul(3) >> 2;
            r[0x11] >>= 1;
            r[k + 1] = r[k + 1].wrapping_add(4);
            if (r[0x13] & 0xf) == k as u8 {
                if r[0x13] < 0xf0 {
                    r[0x13] += 0x10;
                }
            } else {
                r[0x13] = k as u8;
            }
            self.g45d120 = self.g45d120.wrapping_add(5);
        } else {
            k = 1;
            r[0x11] = r[0x11].wrapping_add(1);
            self.g45c6ac = self.g45c6ac.wrapping_add(1);
            r[0] = r[0].wrapping_add(4);
            while r[k + 1] != 0 {
                k += 1;
                if k == 7 {
                    break;
                }
            }
            if r[k + 1] >= 0xc {
                k = 0;
            } else {
                let d = 4u8.wrapping_sub(r[k + 1]);
                r[0x12] = r[0x12].wrapping_add(d);
                r[k + 1] = 4;
                r[k + 9] = c;
                r[0x13] = k as u8;
            }
        }
        self.g45e3a5 = o2_sort(&mut r, k) as u8;
        self.o2_put(ri, r);
        self.g45d138 = self.g45d138.wrapping_add(2);
        if self.g45d138 > 0x800 {
            self.g45d138 >>= 1;
            self.g45d120 >>= 1;
            self.g45d104 >>= 1;
        }
    }

    /// 0x40f39a: per-symbol bookkeeping after `c` has been decoded
    #[inline(never)]
    pub(crate) fn after_symbol(&mut self, c: u8, dl: bool) {
        let rom = self.rom;
        let x698 = &mut *self.x698;
        for g in self.x698p {
            x698[g as usize & 0x3ffff] = c;
        }
        if dl {
            let cl = (self.nbytes & 1) as usize;
            let o = cl ^ 1;
            self.dd6a[cl] = (self.dd6a[cl].wrapping_add(self.dd6a[cl])) & 0xf;
            self.dd6c[cl] = (self.dd6c[cl].wrapping_add(self.dd6c[cl])) & 0xf;
            self.g45e3a0 = 0;
            if c >= 0x80 {
                if c == 0xff {
                    self.dd6c[cl] = self.dd6c[cl].wrapping_add(1);
                    if self.dd6a[o] == 0xf && self.dd6c[cl] == 0xf {
                        self.g45e3a0 = 2;
                    }
                } else if c <= 0xdf || (0xf2..=0xf6).contains(&c) {
                    self.dd6a[cl] = self.dd6a[cl].wrapping_add(1);
                    if self.dd6c[o] == 0xf && self.dd6a[cl] == 0xf {
                        self.g45e3a0 = 1;
                    }
                }
            }
        }
        if c != 0 && c != 0xff {
            let pos = self.pos;
            let mask = self.mask;
            let mut eax = pos.wrapping_sub(self.lastpos[c as usize]) & mask;
            if eax >= 0x100 {
                eax = pos.wrapping_sub(self.lastpos[c as usize - 1]) & mask;
                if eax >= 0x100 {
                    eax = pos.wrapping_sub(self.lastpos[c as usize + 1]) & mask;
                }
            }
            if eax != 0 && eax < 0x100 {
                self.per[eax as usize] = self.per[eax as usize].wrapping_add(1);
                if eax != self.g45c674 {
                    let pd = self.g45c674;
                    if c == self.hist(pd) {
                        self.per[pd as usize & 0xff] = self.per[pd as usize & 0xff].wrapping_add(1);
                    } else {
                        self.g45c66c = self.g45c66c.wrapping_add(2);
                    }
                    if eax == self.g45c670 {
                        let edx = self.g45c674;
                        if self.per[eax as usize] >= self.per[edx as usize & 0xff] {
                            self.g45c670 = edx;
                            self.g45c674 = eax;
                            if eax > 1 {
                                self.g45c64c = eax;
                            }
                        }
                    } else {
                        self.g45c670 = eax;
                    }
                }
            }
            self.g45c66c = self.g45c66c.wrapping_add(1);
            if self.g45c66c >= 0x28 {
                for p in self.per.iter_mut() {
                    *p >>= 1;
                }
                let e = self.g45c674;
                self.g45c66c = 0;
                self.per[e as usize & 0xff] = self.per[e as usize & 0xff].wrapping_add(1);
                if e == 1 && self.per[1] < 4 {
                    self.per[1] = self.per[1].wrapping_add(e);
                }
            }
            self.lastpos[c as usize] = pos;
        }
        if self.binmode != 0 {
            self.recent[c as usize] = self.pos.wrapping_add(0x40);
        }
        let ty = self.mmtype;
        if ty != 0 {
            let mut al = c.wrapping_sub(self.g45e38b);
            if self.g45e38e != 0 {
                al = al.wrapping_neg();
            }
            if al >= 0x80 {
                self.g45e38e = (self.g45e38e == 0) as u8;
            }
            if ty == 1 {
                let e = self.mmctx.wrapping_sub(0x209) & 0xf;
                self.mmctx = ((rom.q_b2c[e as usize] as u32) << 4)
                    .wrapping_add(rom.q_b3c[al as usize] as u32)
                    .wrapping_add(0x209);
            } else {
                let edx = self.ch << 4;
                if ty == 2 {
                    self.mmctx = (rom.q_b3c[al as usize] as u32).wrapping_add(edx).wrapping_add(0x229);
                } else if ty == 3 {
                    if self.g45e389 != 0 {
                        let d = (c as u32).wrapping_sub(self.c0 >> 16);
                        al = d as u8;
                        let ah = self.g45e38f;
                        self.g45e38e = ah;
                        if ah != 0 {
                            al = al.wrapping_neg();
                        }
                        if al >= 0x80 {
                            self.g45e38e = (self.g45e38e == 0) as u8;
                        }
                    }
                    let ecx = self.g45e38a as usize & 7;
                    if c == self.ty3[ecx] {
                        self.cnt3[ecx] = self.cnt3[ecx].wrapping_add(1);
                    } else {
                        self.cnt3[ecx] >>= 1;
                    }
                    let d = rom.q_c3c[al as usize] as u32;
                    self.mmctx = (self.ch << 5).wrapping_add(d).wrapping_add(0x249);
                } else if ty == 4 {
                    self.mmctx = (rom.q_b3c[al as usize] as u32).wrapping_add(edx).wrapping_add(0x2a9);
                } else {
                    self.mm_update(c, al); // 0x413347
                }
            }
        }
        self.nbytes = self.nbytes.wrapping_add(1);
        self.g45c6b0 = self.g45c6b0.wrapping_add(1);
        let (c0, c1, c2) = (self.c0, self.c1, self.c2);
        if self.binmode == 0 && (4..=6).contains(&c) {
            if (c0 & 0xff) != 0xdf {
                self.c2 = (c2 << 8).wrapping_add(c1 >> 24);
                self.c1 = (c1 << 8).wrapping_add(c0 >> 24);
                self.c0 = (c0 << 8).wrapping_add(0xdf);
            }
        } else {
            self.c2 = (c2 << 8).wrapping_add(c1 >> 24);
            self.c1 = (c1 << 8).wrapping_add(c0 >> 24);
            self.c0 = (c0 << 8).wrapping_add(c as u32);
        }
        if self.mmtype != 0 {
            let n = self.nbytes;
            let d = self.mmper;
            let rem = if d == 0 {
                self.bad = true;
                0
            } else {
                n % d
            };
            let cl = self.g45e38c as u32;
            let esi = self.ch;
            self.ch = rem;
            self.g45e38b = self.c0.wrapping_shr(cl) as u8;
            let ty = self.mmtype;
            if ty == 3 {
                let dl = (n % 6) as usize;
                let c0 = self.c0;
                self.g45e38a = dl as u8;
                let ecx = (c0 & 0xff).wrapping_sub(c0 >> 24).wrapping_add(self.g45e38b as u32);
                let big = self.cnt3[dl] > 8;
                self.ty3[dl] = ecx as u8;
                let al = big && self.g45ae18 < 5;
                self.g45e389 = al as u8;
                if al {
                    self.g45e38f = self.g45e38e;
                    self.mmctx = (esi << 5).wrapping_add(0x259);
                    let x = self.ty3[dl];
                    self.g45e38e = 0;
                    self.g45e38b = x;
                }
                if big {
                    self.g45ae18 = self.g45ae18.wrapping_add(1);
                } else {
                    self.g45ae18 = 0;
                }
            } else if ty >= 5 {
                self.mm_predict(); // 0x412ffa
            }
        }
        let (c0, c1) = (self.c0, self.c1);
        let edx = c0 >> 8;
        self.x698p = [
            ((c0 >> 16) & 0xff00).wrapping_add(c1 >> 24),
            (edx & 0xffff) + 0x10000,
            (edx & 0xff00) + 0x20000 + (c0 & 0xff),
            ((c0 << 8) & 0xff00) + 0x30000 + (c1 & 0xff),
        ];
    }

    /// 0x40fffd: output a decoded symbol, undoing the text transform
    pub(crate) fn output(&mut self, al: u8) {
        let dl = !al;
        if self.g45e39b == 1 {
            self.g45e39b = 0;
            if self.outn >= self.g45d124 {
                if dl == 0xfe {
                    self.put_byte(0xfe);
                    return;
                }
                self.put_byte(0);
                self.put_byte(0);
                self.put_byte(3);
                self.put_byte(3);
                self.put_byte(dl);
                return;
            }
            let i = (self.g45e39e as u32).wrapping_sub(0xa6).wrapping_mul(0xb);
            let v = rom8(0x427179u32.wrapping_add(i).wrapping_add(dl as u32));
            self.put_byte(v);
            return;
        }
        if self.outn >= self.g45d124 && dl == 0xfe {
            self.g45e39b = 1;
            return;
        }
        if self.outn >= self.sw_pos || (dl < 0x80 && self.g45e39b == 0) {
            self.put_byte(dl);
            return;
        }
        let dh = self.rom.wclass[dl as usize];
        if dh >= 0xc8 {
            let v = dl.wrapping_sub(self.g45e39b);
            self.put_byte(v);
            self.g45e39b = 0;
            return;
        }
        if dh == 0x64 {
            self.g45e39b = 1;
            self.g45e39e = dl;
            return;
        }
        if dh == 0x63 {
            self.g45e39b = 0x20;
            return;
        }
        let mut src = rom32(0x426ac3 + 4 * dh as u32);
        let mut bl = rom8(0x426c53 + dh as u32);
        if self.g45e39b != 0 {
            let a = (!rom8(src)).wrapping_sub(0x20);
            bl = bl.wrapping_sub(1);
            src = src.wrapping_add(1);
            self.put_byte(a);
            self.g45e39b = 0;
        }
        loop {
            let a = !rom8(src);
            src = src.wrapping_add(1);
            self.put_byte(a);
            bl = bl.wrapping_sub(1);
            if bl == 0 {
                break;
            }
        }
    }
}

/// halve the order-2 frequencies (count byte included) when the total
/// exceeds the limit for the escape count
fn o2_halve_if(r: &mut [u8; 20], lim5a0: &[u8; 256]) {
    let lim = lim5a0[r[0] as usize];
    if r[0x12] > lim {
        r[0x12] = 0;
        for j in (0..9).rev() {
            let v = r[j].wrapping_add(1) >> 1;
            r[j] = v;
            r[0x12] = r[0x12].wrapping_add(v);
        }
    }
}

/// move the symbol at `k` up while its frequency is not below its
/// predecessor's; returns the final position
fn o2_sort(r: &mut [u8; 20], mut k: usize) -> usize {
    while k != 0 {
        let dl = r[k + 1];
        if dl < r[k] {
            break;
        }
        let dh = r[k];
        r[k] = dl;
        let s = r[k + 9];
        let bl = r[k + 8];
        r[k + 8] = s;
        r[k + 1] = dh;
        r[k + 9] = bl;
        k -= 1;
        r[0x13] = r[0x13].wrapping_sub(1);
    }
    k
}
