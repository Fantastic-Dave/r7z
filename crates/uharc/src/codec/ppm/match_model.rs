//! Long-range match model (`0x40f9d0`, `0x41013c`, `0x40e810`).

use super::*;

impl<'a> Ppm<'a> {
    /// 0x40f9d0: try to predict a match; returns true when bytes were copied.
    pub(crate) fn match_model(&mut self) -> bool {
        let (c0, c1, c2) = (self.c0, self.c1, self.c2);
        let mask = self.mask;
        let pos = self.pos;
        let h0 = ((c0 >> 13) ^ c0) & 0x3ffff; // [ebp-0x20]
        let p1 = 2 * h0 as usize; // [ebp-0x28]
        let h2 = ((((c1 >> 15) ^ c1) << 6) ^ (((c0 >> 15) ^ c0) << 4) ^ ((c2 >> 15) ^ c2)) & 0x3ffff;
        let mut ctx: u8 = 0; // [ebp-0x10]
        let mut flag = false; // [ebp-0x14]
        let mut best: u8 = 0; // [ebp-0x1c]
        let chk = self.mchk[h0 as usize]; // [ebp-0x18]
        self.mchk_p = Some(h0);
        let dict = self.dict;
        let cur = if pos < 0x40 { pos + dict } else { pos }; // [ebp-0x2c]
        let mut edi: u32 = 0;
        // the two order-12 candidates (newest in slot 0); slot 1 is tested
        // first, then the list is shifted and slot 0 becomes `pos`
        for slot in [1usize, 0] {
            let raw = self.mh2[2 * h2 as usize + slot];
            let mut ebx = raw;
            if ebx != 0xffff_ffff && (ebx.wrapping_sub(pos) & mask) >= 0x140 {
                if ebx < 0x40 {
                    ebx = ebx.wrapping_add(dict);
                }
                if self.tb(cur.wrapping_sub(0xc)) == self.tb(ebx.wrapping_sub(0xc)) {
                    let len = self.match_len(cur.wrapping_sub(1), ebx.wrapping_sub(1));
                    if len >= best {
                        best = len;
                        edi = raw;
                    }
                }
            }
        }
        self.mh2[2 * h2 as usize + 1] = self.mh2[2 * h2 as usize];
        self.mh2[2 * h2 as usize] = pos;
        let goto_fca4;
        if self.g45d114 != 0 {
            edi = pos.wrapping_sub(self.g45d130) & mask;
            ctx = 0x50 + (self.g45d114 > 2) as u8;
            flag = true;
            goto_fca4 = true;
        } else {
            let thr = if self.g45d134 < 0x10 { 0x30 } else { 0xc };
            if (best as i32) >= thr {
                ctx = 0x15;
                goto_fca4 = true;
            } else {
                goto_fca4 = false;
            }
        }
        if !goto_fca4 {
            // 0x40fbc9
            let mut skip = false;
            if ctx == 0 {
                edi = pos.wrapping_sub(self.g45d130) & mask;
                if (edi.wrapping_sub(pos) & mask) >= 0x104 {
                    let a = edi.wrapping_sub(4) & mask;
                    let v = (self.tb(a + 3) as u32)
                        | (self.tb(a + 2) as u32) << 8
                        | (self.tb(a + 1) as u32) << 16
                        | (self.tb(a) as u32) << 24;
                    if (v & 0xffff) == (c0 & 0xffff)
                        || (v & 0xffff_00ff) == (c0 & 0xffff_00ff)
                        || (v & 0xffff_ff00) == (c0 & 0xffff_ff00)
                    {
                        ctx = 0xb;
                        flag = true;
                        skip = true;
                    }
                }
            }
            if !skip && ctx == 0 {
                let mut go = true;
                if chk >= 0x40 && self.mlen[h0 as usize] == 0 {
                    go = false;
                }
                if go {
                    if self.mh1[p1 + 1] == c0 {
                        edi = self.mh1[p1];
                        ctx = (edi != 0xffff_ffff) as u8;
                    } else if edi != 0xffff_ffff {
                        ctx = 0x1f;
                    }
                }
            }
        }
        // 0x40fca4
        self.mh1[p1] = pos;
        self.mh1[p1 + 1] = c0;
        if ctx == 0 || (edi.wrapping_sub(pos) & mask) < 0x100 {
            self.g45d114 = 0;
            return false;
        }
        let mlen_a = h0 as usize;
        if self.g45d114 == 0 {
            let add: u32 = if self.mlen[mlen_a] != 0 { 0xffff_ffff } else { 0x27 };
            let e = (self.g45e3a2 as u32).wrapping_add(add);
            ctx = (ctx as u32).wrapping_add(e) as u8;
        }
        if let Some(p) = self.pend {
            if self.tb(p) == self.tb(edi) {
                self.match_flag_update(ctx, 2); // 0x40e810
                self.mlen[mlen_a] = 0;
                self.g45d114 = 0;
                return false;
            }
        }
        if self.match_flag(ctx) != 1 {
            self.g45d134 = self.g45d134.wrapping_add(1);
            self.mlen[mlen_a] = 0;
            self.g45d114 = 0;
            return false;
        }
        // decode the match length
        let mut node: u32 = 0xe; // [ebp-0x34]
        let dist = pos.wrapping_sub(edi) & mask; // esi
        let lb: u8; // [ebp-8]: lower bound of the length
        let d138 = self.g45d138;
        if d138 == 0 {
            self.bad = true;
            return false;
        }
        if flag {
            let q = dv(self.g45d120 << 2, d138);
            lb = rom8(0x424280u32.wrapping_add(q));
        } else if self.g45d104 > d138 {
            let q = dv(self.g45d104 << 2, d138);
            lb = rom8(0x424270u32.wrapping_add(q));
        } else {
            let q = dv(self.g45d120 << 2, d138);
            let mut v = rom8(0x424290u32.wrapping_add(q)).wrapping_sub(self.binmode);
            if self.g45e3a0 != 0 {
                v = v.wrapping_shl(1);
            }
            lb = v;
        }
        let sel = if flag {
            let a = self.g45d114;
            (a > 0) as usize + 3 + (a > 2) as usize
        } else {
            let b = self.mlen[mlen_a];
            (b > 0xe) as usize + (b > 0x3e) as usize
        };
        let tab = ML + (sel << 8);
        let mut len: u8; // [ebp-4]
        loop {
            len = (node as u8).wrapping_add(1);
            if lb < len {
                let v = self.rc_div(0x1000) & 0xffff;
                let pa = (tab + node as usize) & (SEE_LEN - 1);
                let p = self.see[pa];
                let (lo, hi);
                if v < p {
                    len = node as u8;
                    lo = 0;
                    hi = p;
                    self.see[pa] = p.wrapping_add(0x1000u32.wrapping_sub(p) >> 4);
                } else {
                    lo = p;
                    hi = 0x1000;
                    self.see[pa] = p.wrapping_sub(p >> 4);
                }
                self.rc_dec(lo, hi);
            }
            let right = (len as u32 > node) as usize;
            node = self.rom.ltree[(2 * node as usize + right) & 0x1ff] as u32;
            if node == 0 {
                break;
            }
        }
        if dist == self.g45d130 {
            self.g45d134 >>= 1;
        } else {
            self.g45d130 = dist;
            self.g45d134 = self.g45d134.wrapping_add(len as u32);
        }
        self.mlen[mlen_a] = len;
        if len != 0xff {
            self.g45d114 = 0;
            self.pend = Some((len as u32).wrapping_add(edi) & mask);
        } else {
            self.pend = None;
            self.g45d114 = self.g45d114.wrapping_add(1);
        }
        let mut rem = len;
        loop {
            let c = self.tb(edi);
            self.output(c); // 0x40fffd
            self.after_symbol(c, rem <= 8); // 0x40f39a
            self.push_hist(c);
            edi = (edi + 1) & self.mask;
            rem = rem.wrapping_sub(1);
            if rem == 0 {
                break;
            }
        }
        true
    }

    /// number of equal bytes (at most 64) going backwards from `a` and `b`
    #[inline]
    fn match_len(&self, a: u32, b: u32) -> u8 {
        let (a, b) = (a as usize, b as usize);
        if a >= 0x3f && b >= 0x3f && a < self.txt.len() && b < self.txt.len() {
            // compare 8 bytes at a time, from the top down (the byte at the
            // highest address is the most significant one of a LE word)
            let w = |c: &[u8]| match c.try_into() {
                Ok(c) => u64::from_le_bytes(c),
                Err(_) => 0,
            };
            let x = self.txt[a - 0x3f..=a].rchunks_exact(8);
            let y = self.txt[b - 0x3f..=b].rchunks_exact(8);
            let mut n = 0u32;
            for (cx, cy) in x.zip(y) {
                let d = w(cx) ^ w(cy);
                if d != 0 {
                    return (n + d.leading_zeros() / 8) as u8;
                }
                n += 8;
            }
            n as u8
        } else {
            let mut n = 0u32;
            while n < 0x40 && self.tb((a as u32).wrapping_sub(n)) == self.tb((b as u32).wrapping_sub(n)) {
                n += 1;
            }
            n as u8
        }
    }

    /// 0x41013c: 3-way "match" symbol for context `ctx`: 0 = change data
    /// type (then retry), 1 = use match, 2 = reject.
    pub(crate) fn match_flag(&mut self, ctx: u8) -> u8 {
        loop {
            let base = 4 * ctx as usize;
            let tot = self.mflag[base + 3] as u32;
            let v = self.rc_div(tot) as u16;
            let mut k = 3u8;
            let mut ebx = base + 3;
            loop {
                ebx -= 1;
                k -= 1;
                if v >= self.mflag[ebx] || k == 0 {
                    break;
                }
            }
            let lo = self.mflag[ebx] as u32;
            let hi = self.mflag[ebx + 1] as u32;
            self.rc_dec(lo, hi);
            if k != 0 {
                self.match_flag_update(ctx, k);
                return k;
            }
            if self.bad {
                return 2;
            }
            let v = self.rc_div(10);
            let t = v & 0xff;
            self.rc_dec(t, t + 1);
            self.set_mmtype(v as u8);
        }
    }

    /// 0x40e810
    pub(crate) fn match_flag_update(&mut self, ctx: u8, k: u8) {
        let a = 4 * ctx as usize;
        let m = &mut self.mflag[a..a + 4];
        if k == 1 {
            m[2] = m[2].wrapping_add(0x20);
        }
        m[3] = m[3].wrapping_add(0x20);
        if m[3] >= 0x4000 {
            let edx = m[2] as i32;
            let ecx = m[1] as i32;
            let c = ((edx - ecx + 1) >> 1) as u32;
            let s = (((m[3] as i32) - edx + 1) >> 1) as u32;
            let c = c.wrapping_add(m[1] as u32);
            let s = s.wrapping_add(c);
            m[2] = c as u16;
            m[3] = s as u16;
        }
        let i = (self.g45e3a2 as usize) * 2 + k as usize;
        self.g45e3a2 = self.rom.mstate[i & 0x1f];
    }
}
