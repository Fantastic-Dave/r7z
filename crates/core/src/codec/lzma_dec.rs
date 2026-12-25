//! LZMA and LZMA2 decoders.
use crate::error::*;
use crate::io::*;
use crate::lz_read;
use std::io;

const TOP: u32 = 1 << 24;
const INIT: u16 = 1024;
const STATES: usize = 12;

struct LenProbs {
    choice: u16,
    choice2: u16,
    low: [u16; 16 << 3],
    mid: [u16; 16 << 3],
    high: [u16; 256],
}
impl LenProbs {
    fn new() -> Self {
        LenProbs { choice: INIT, choice2: INIT, low: [INIT; 128], mid: [INIT; 128], high: [INIT; 256] }
    }
}
struct Probs {
    is_match: [u16; 256],
    is_rep: [u16; STATES],
    g0: [u16; STATES],
    g1: [u16; STATES],
    g2: [u16; STATES],
    rep0long: [u16; 256],
    slot: [[u16; 64]; 4],
    spec: [u16; 128],
    align: [u16; 16],
    len: LenProbs,
    rep_len: LenProbs,
    lit: Vec<u16>,
}
impl Probs {
    fn new(lclp: u32) -> Self {
        Probs {
            is_match: [INIT; 256],
            is_rep: [INIT; STATES],
            g0: [INIT; STATES],
            g1: [INIT; STATES],
            g2: [INIT; STATES],
            rep0long: [INIT; 256],
            slot: [[INIT; 64]; 4],
            spec: [INIT; 128],
            align: [INIT; 16],
            len: LenProbs::new(),
            rep_len: LenProbs::new(),
            lit: vec![INIT; 0x300 << lclp],
        }
    }
}

/// Decoder state shared by LZMA and LZMA2.
struct Core {
    p: Box<Probs>,
    lc: u32,
    lp_mask: u32,
    pb_mask: u32,
    state: usize,
    rep: [u32; 4],
    range: u32,
    code: u32,
    /// Total position modulo 2^32, for literal and pos contexts.
    total: u32,
    /// Nothing decoded since a dictionary reset: the byte before is taken as 0.
    fresh: bool,
}

macro_rules! norm {
    ($range:ident, $code:ident, $buf:ident, $ip:ident) => {
        if $range < TOP {
            $range <<= 8;
            $code = ($code << 8) | $buf[$ip] as u32;
            $ip += 1;
        }
    };
}
/// Decode one bit against probability `$p`, running `$zero` or `$one`.
macro_rules! bit {
    ($p:expr, $range:ident, $code:ident, $buf:ident, $ip:ident, $zero:block, $one:block) => {{
        norm!($range, $code, $buf, $ip);
        let pr = &mut $p;
        let t = *pr as u32;
        let bound = ($range >> 11) * t;
        if $code < bound {
            $range = bound;
            *pr = (t + ((2048 - t) >> 5)) as u16;
            $zero
        } else {
            $range -= bound;
            $code -= bound;
            *pr = (t - (t >> 5)) as u16;
            $one
        }
    }};
}
/// One step down a bit tree without a data dependent branch: these bits are
/// close to random, so a branch would be mispredicted half the time.
/// Yields all ones for a 0 bit.
macro_rules! step {
    ($p:expr, $range:ident, $code:ident, $buf:ident, $ip:ident) => {{
        norm!($range, $code, $buf, $ip);
        let pr = &mut $p;
        let t = *pr as u32;
        let bound = ($range >> 11) * t;
        let (c, zero) = $code.overflowing_sub(bound);
        let z = 0u32.wrapping_sub(zero as u32);
        $range = std::hint::select_unpredictable(zero, bound, $range.wrapping_sub(bound));
        $code = std::hint::select_unpredictable(zero, $code, c);
        // t += (2048 - t) >> 5 for a 0, t -= t >> 5 for a 1.
        *pr = t.wrapping_sub((t as i32).wrapping_sub(2017 & z as i32).wrapping_shr(5) as u32) as u16;
        z
    }};
}
macro_rules! tree {
    ($t:expr, $m:ident, $lim:expr, $range:ident, $code:ident, $buf:ident, $ip:ident) => {
        while $m < $lim {
            let z = step!($t[$m], $range, $code, $buf, $ip);
            $m = $m * 2 + 1 - (z & 1) as usize;
        }
    };
}

impl Core {
    fn new(lc: u32, lp: u32, pb: u32) -> Self {
        Core {
            p: Box::new(Probs::new(lc + lp)),
            lc,
            lp_mask: (1 << lp) - 1,
            pb_mask: (1 << pb) - 1,
            state: 0,
            rep: [0; 4],
            range: 0,
            code: 0,
            total: 0,
            fresh: true,
        }
    }
    fn init_rc(&mut self, inp: &mut ByteIn) -> io::Result<()> {
        if inp.byte()? != 0 {
            return Err(bad("LZMA stream"));
        }
        self.code = 0;
        for _ in 0..4 {
            self.code = self.code << 8 | inp.byte()? as u32;
        }
        self.range = !0;
        if self.code == !0 {
            return Err(bad("LZMA stream"));
        }
        Ok(())
    }
    /// Decode until the window limit or the end marker (returns true).
    fn run(&mut self, win: &mut Win, inp: &mut ByteIn) -> io::Result<bool> {
        let p = &mut *self.p;
        let (mut range, mut code, mut state) = (self.range, self.code, self.state);
        let [mut r0, mut r1, mut r2, mut r3] = self.rep;
        let (lc, lp_mask, pb_mask) = (self.lc, self.lp_mask, self.pb_mask);
        let mut total = self.total;
        let mut marker = false;
        let mut fail = false;
        let wlen = win.buf.len();
        'outer: while win.pos < win.limit {
            // 32 bytes covers the longest symbol; refill once per batch.
            inp.ensure(32)?;
            let safe = if inp.eof { inp.end + 1 } else { inp.end - 31 };
            let buf = &inp.buf[..];
            let mut ip = inp.pos;
            while win.pos < win.limit && ip < safe {
                let ps = (total & pb_mask) as usize;
                let mut is_lit = false;
                bit!(p.is_match[(state << 4 | ps) & 255], range, code, buf, ip, { is_lit = true }, {});
                if is_lit {
                    let prev = if self.fresh { self.fresh = false; 0 } else if win.pos > 0 { win.buf[win.pos - 1] } else if win.full { win.buf[wlen - 1] } else { 0 } as u32;
                    let ctx = (((total & lp_mask) << lc) + (prev >> (8 - lc))) as usize;
                    let lit: &mut [u16; 0x300] = (&mut p.lit[0x300 * ctx..0x300 * ctx + 0x300]).try_into().unwrap();
                    let mut sym = 1usize;
                    if state >= 7 {
                        let mut mb = (win.back(r0 as usize + 1) as usize) << 1;
                        let mut off = 0x100usize;
                        while sym < 0x100 {
                            let b = mb & off;
                            let z = step!(lit[(off + b + sym).min(0x2ff)], range, code, buf, ip);
                            sym = sym * 2 + 1 - (z & 1) as usize;
                            off &= b ^ (z as i32 as isize as usize);
                            mb <<= 1;
                        }
                    } else {
                        tree!(lit, sym, 0x100, range, code, buf, ip);
                    }
                    let wp = win.pos;
                    win.buf[wp] = sym as u8;
                    win.pos = wp + 1;
                    total = total.wrapping_add(1);
                    state = if state < 4 { 0 } else if state < 10 { state - 3 } else { state - 6 };
                    continue;
                }
                let mut len;
                let mut is_match = false;
                bit!(p.is_rep[state], range, code, buf, ip, { is_match = true }, {});
                let lp;
                if is_match {
                    lp = &mut p.len;
                } else {
                    if !win.has(1) {
                        fail = true;
                        inp.pos = ip;
                        break 'outer;
                    }
                    let mut short = false;
                    bit!(p.g0[state], range, code, buf, ip, {
                        bit!(p.rep0long[(state << 4 | ps) & 255], range, code, buf, ip, { short = true }, {});
                    }, {
                        let d;
                        bit!(p.g1[state], range, code, buf, ip, { d = r1 }, {
                            bit!(p.g2[state], range, code, buf, ip, { d = r2 }, { d = r3; r3 = r2; });
                            r2 = r1;
                        });
                        r1 = r0;
                        r0 = d;
                    });
                    if short {
                        state = if state < 7 { 9 } else { 11 };
                        if !win.has(r0 as usize + 1) {
                            fail = true;
                            inp.pos = ip;
                            break 'outer;
                        }
                        let b = win.back(r0 as usize + 1);
                        win.put(b);
                        total = total.wrapping_add(1);
                        continue;
                    }
                    lp = &mut p.rep_len;
                }
                bit!(lp.choice, range, code, buf, ip, {
                    let t: &mut [u16; 8] = (&mut lp.low[ps * 8..ps * 8 + 8]).try_into().unwrap();
                    len = 1usize;
                    tree!(t, len, 8, range, code, buf, ip);
                    len -= 8;
                }, {
                    bit!(lp.choice2, range, code, buf, ip, {
                        let t: &mut [u16; 8] = (&mut lp.mid[ps * 8..ps * 8 + 8]).try_into().unwrap();
                        len = 1usize;
                        tree!(t, len, 8, range, code, buf, ip);
                    }, {
                        len = 1usize;
                        tree!(lp.high, len, 256, range, code, buf, ip);
                        len -= 256 - 16;
                    });
                });
                if is_match {
                    r3 = r2;
                    r2 = r1;
                    r1 = r0;
                    state = if state < 7 { 7 } else { 10 };
                    let t = &mut p.slot[len.min(3)];
                    let mut slot = 1usize;
                    tree!(t, slot, 64, range, code, buf, ip);
                    slot -= 64;
                    if slot < 4 {
                        r0 = slot as u32;
                    } else {
                        let mut n = (slot >> 1) as u32 - 1;
                        let mut d = 2 | (slot as u32 & 1);
                        if slot < 14 {
                            d <<= n;
                            let base = d as usize - slot;
                            let mut m = 1usize;
                            let mut b = 1u32;
                            while n > 0 {
                                let z = step!(p.spec[(base + m) & 127], range, code, buf, ip);
                                m = m * 2 + 1 - (z & 1) as usize;
                                d += b & !z;
                                b <<= 1;
                                n -= 1;
                            }
                        } else {
                            n -= 4;
                            while n > 0 {
                                norm!(range, code, buf, ip);
                                range >>= 1;
                                code = code.wrapping_sub(range);
                                let t = 0u32.wrapping_sub(code >> 31);
                                code = code.wrapping_add(range & t);
                                d = (d << 1).wrapping_add(t.wrapping_add(1));
                                n -= 1;
                            }
                            d <<= 4;
                            let mut m = 1usize;
                            for b in 0..4 {
                                let z = step!(p.align[m & 15], range, code, buf, ip);
                                m = m * 2 + 1 - (z & 1) as usize;
                                d |= (1 << b) & !z;
                            }
                            if d == !0 {
                                norm!(range, code, buf, ip);
                                marker = true;
                                inp.pos = ip;
                                break 'outer;
                            }
                        }
                        r0 = d;
                    }
                } else {
                    state = if state < 7 { 8 } else { 11 };
                }
                let dist = r0 as usize + 1;
                if !win.has(dist) {
                    fail = true;
                    inp.pos = ip;
                    break 'outer;
                }
                len += 2;
                total = total.wrapping_add(len as u32);
                win.copy(dist, len);
            }
            inp.pos = ip;
            inp.check()?;
        }
        self.range = range;
        self.code = code;
        self.state = state;
        self.rep = [r0, r1, r2, r3];
        self.total = total;
        if fail {
            return Err(bad(""));
        }
        inp.check()?;
        Ok(marker)
    }
    fn norm(&mut self, inp: &mut ByteIn) -> io::Result<()> {
        if self.range < TOP {
            self.range <<= 8;
            self.code = self.code << 8 | inp.byte()? as u32;
        }
        Ok(())
    }
}

pub struct LzmaDecoder {
    core: Core,
    win: Win,
    pub inp: ByteIn,
    /// Bytes still to produce, if known.
    left: Option<u64>,
    started: bool,
    done: bool,
    err: Option<io::Error>,
}
impl LzmaDecoder {
    /// `props` is the usual 5 byte blob (lc/lp/pb and dictionary size).
    pub fn new(inp: ByteIn, props: &[u8], size: Option<u64>) -> Result<Self> {
        if props.len() < 5 {
            return data("LZMA properties");
        }
        let d = props[0] as u32;
        if d >= 9 * 5 * 5 {
            return unsup("LZMA properties");
        }
        let (lc, lp, pb) = (d % 9, d / 9 % 5, d / 45);
        let dict = le32(props, 1).max(4096) as usize;
        let cap = size.map_or(dict, |s| (dict as u64).min(s) as usize);
        Ok(LzmaDecoder { core: Core::new(lc, lp, pb), win: Win::new(cap), inp, left: size, started: false, done: size == Some(0), err: None })
    }
    fn fill(&mut self) -> io::Result<()> {
        if !self.started {
            self.core.init_rc(&mut self.inp)?;
            self.started = true;
        }
        if let Some(l) = self.left {
            // Matches carried over from the last fill are already in `pos`.
            let had = (self.win.pos - self.win.start) as u64;
            self.win.limit = self.win.limit.min(self.win.pos + l.checked_sub(had).ok_or_else(|| bad(""))?.min(1 << 40) as usize);
        }
        let marker = self.core.run(&mut self.win, &mut self.inp)?;
        let n = (self.win.pos - self.win.start) as u64;
        if let Some(l) = &mut self.left {
            *l -= n;
            if marker && *l != 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if *l == 0 {
                if self.win.rem != 0 {
                    self.win.rem = 0;
                    return Err(bad(""));
                }
                self.core.norm(&mut self.inp)?;
                if !marker && self.core.code != 0 {
                    // An end marker may follow data of known size.
                    self.win_marker()?;
                }
                self.done = true;
            }
        }
        if marker {
            self.done = true;
            if self.core.code != 0 {
                return Err(bad(""));
            }
        }
        Ok(())
    }
    fn win_marker(&mut self) -> io::Result<()> {
        let mut w = Win::new(4096);
        w.full = true;
        w.limit = 1;
        if !self.core.run(&mut w, &mut self.inp)? || self.core.code != 0 {
            return Err(bad(""));
        }
        Ok(())
    }
}
lz_read!(LzmaDecoder);

pub fn lzma2_dict(p: u8) -> Option<u32> {
    match p {
        0..=39 => Some((2 | (p as u32 & 1)) << (p / 2 + 11)),
        40 => Some(!0),
        _ => None,
    }
}

pub struct Lzma2Decoder {
    core: Core,
    win: Win,
    pub inp: ByteIn,
    unpack: usize,
    pack_end: u64,
    copy: bool,
    need: u8, // 2 = dict reset, 1 = props, 0 = ok
    done: bool,
    err: Option<io::Error>,
}
impl Lzma2Decoder {
    pub fn new(inp: ByteIn, prop: u8, size: Option<u64>) -> Result<Self> {
        let Some(dict) = lzma2_dict(prop) else { return unsup("LZMA2 properties") };
        let cap = size.map_or(dict as u64, |s| s.min(dict as u64)) as usize;
        Ok(Lzma2Decoder { core: Core::new(3, 0, 2), win: Win::new(cap), inp, unpack: 0, pack_end: 0, copy: false, need: 2, done: false, err: None })
    }
    fn fill(&mut self) -> io::Result<()> {
        // `unpack` excludes match tails already emitted by begin().
        let carried = self.win.pos - self.win.start;
        self.unpack = self.unpack.checked_sub(carried).ok_or_else(|| bad(""))?;
        while self.win.room() > 0 {
            if self.unpack == 0 {
                if self.win.rem > 0 {
                    return Err(bad(""));
                }
                if !self.copy && self.pack_end != 0 {
                    self.core.norm(&mut self.inp)?;
                    if self.core.code != 0 || self.inp.consumed() != self.pack_end {
                        return Err(bad(""));
                    }
                }
                let c = self.inp.byte()?;
                if c == 0 {
                    self.done = true;
                    return Ok(());
                }
                let mut h = || self.inp.byte().map(|b| b as usize);
                if c < 0x80 {
                    if c > 2 {
                        return Err(bad("LZMA2 chunk"));
                    }
                    self.unpack = (h()? << 8 | h()?) + 1;
                    self.copy = true;
                    if c == 1 {
                        self.need = self.need.min(1);
                        self.reset_dict();
                    } else if self.need == 2 {
                        return Err(bad("LZMA2 chunk"));
                    }
                } else {
                    self.unpack = ((c as usize & 31) << 16 | h()? << 8 | h()?) + 1;
                    let pack = (h()? << 8 | h()?) + 1;
                    let mode = c >> 5 & 3;
                    if mode == 3 {
                        self.need = 0;
                        self.reset_dict();
                    } else if self.need == 2 || self.need == 1 && mode < 2 {
                        return Err(bad("LZMA2 chunk"));
                    }
                    if mode >= 2 {
                        let d = self.inp.byte()? as u32;
                        let (lc, lp, pb) = (d % 9, d / 9 % 5, d / 45);
                        if d >= 225 || lc + lp > 4 {
                            return Err(bad("LZMA2 properties"));
                        }
                        self.need = 0;
                        let (t, f) = (self.core.total, self.core.fresh);
                        self.core = Core::new(lc, lp, pb);
                        self.core.total = t;
                        self.core.fresh = f;
                    } else if mode == 1 {
                        let (t, f) = (self.core.total, self.core.fresh);
                        let c = &self.core;
                        let (lc, lp, pb) = (c.lc, c.lp_mask.count_ones(), c.pb_mask.count_ones());
                        self.core = Core::new(lc, lp, pb);
                        self.core.total = t;
                        self.core.fresh = f;
                    }
                    self.copy = false;
                    self.pack_end = self.inp.consumed() + pack as u64;
                    self.core.init_rc(&mut self.inp)?;
                }
            }
            let n = self.unpack.min(self.win.room());
            if self.copy {
                self.inp.ensure(1)?;
                let k = n.min(self.inp.end - self.inp.pos);
                if k == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                let p = self.win.pos;
                self.win.buf[p..p + k].copy_from_slice(&self.inp.buf[self.inp.pos..self.inp.pos + k]);
                self.inp.pos += k;
                self.win.pos += k;
                self.core.total = self.core.total.wrapping_add(k as u32);
                self.unpack -= k;
                self.core.fresh = false;
            } else {
                let lim = self.win.limit;
                self.win.limit = self.win.pos + n;
                let r = self.core.run(&mut self.win, &mut self.inp);
                self.win.limit = lim;
                if r? {
                    return Err(bad(""));
                }
                self.unpack -= n;
                if self.unpack > 0 && self.win.rem > self.unpack {
                    return Err(bad(""));
                }
            }
        }
        Ok(())
    }
    fn reset_dict(&mut self) {
        // Old contents stay in the buffer until drained; only validity resets.
        // Matches reaching past the reset are damaged data that we tolerate.
        self.core.total = 0;
        self.core.fresh = true;
    }
}
lz_read!(Lzma2Decoder);
