//! Branch converters, delta, byte swap and BCJ2.
use crate::error::*;
use crate::io::*;
use std::io::{self, Read};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Branch {
    X86,
    Ppc,
    Ia64,
    Arm,
    ArmT,
    Sparc,
    Arm64,
    RiscV,
}

pub struct Bra {
    kind: Branch,
    enc: bool,
    pc: u32,
    mask: u32,
}
fn g32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn s32(b: &mut [u8], i: usize, v: u32) {
    b[i..i + 4].copy_from_slice(&v.to_le_bytes())
}
fn g32b(b: &[u8], i: usize) -> u32 {
    g32(b, i).swap_bytes()
}
fn s32b(b: &mut [u8], i: usize, v: u32) {
    s32(b, i, v.swap_bytes())
}

impl Bra {
    pub fn new(kind: Branch, enc: bool, pc: u32) -> Self {
        Bra { kind, enc, pc, mask: 0 }
    }
    #[inline]
    fn cv(&self, v: u32, c: u32) -> u32 {
        if self.enc {
            v.wrapping_add(c)
        } else {
            v.wrapping_sub(c)
        }
    }
    /// Convert in place; returns how many bytes are final. The rest must be
    /// presented again with more data after it.
    pub fn run(&mut self, b: &mut [u8]) -> usize {
        let pc = self.pc;
        let n = match self.kind {
            Branch::X86 => self.x86(b),
            Branch::Arm => {
                let n = b.len() & !3;
                for i in (0..n).step_by(4) {
                    if b[i + 3] == 0xeb {
                        let v = self.cv(g32(b, i), pc.wrapping_add(i as u32 + 8) >> 2);
                        s32(b, i, v & 0xffffff | 0xeb000000);
                    }
                }
                n
            }
            Branch::Arm64 => {
                let n = b.len() & !3;
                for i in (0..n).step_by(4) {
                    let v = g32(b, i);
                    let p = pc.wrapping_add(i as u32);
                    if v & 0xfc000000 == 0x94000000 {
                        s32(b, i, self.cv(v, p >> 2) & 0x03ffffff | 0x94000000);
                    } else if v & 0x9f000000 == 0x90000000 {
                        const FLAG: u32 = 1 << 20;
                        const MASK: u32 = (1 << 24) - (FLAG << 1);
                        let mut v = v.wrapping_sub(0x90000000).wrapping_add(FLAG);
                        if v & MASK != 0 {
                            continue;
                        }
                        let z = self.cv(v & 0xffffffe0 | v >> 26, (p >> 9) & !7);
                        v = v & 0x1f | 0x90000000 | z << 26;
                        v |= 0x00ffffe0 & (z & ((FLAG << 1) - 1)).wrapping_sub(FLAG);
                        s32(b, i, v);
                    }
                }
                n
            }
            Branch::Ppc => {
                let n = b.len() & !3;
                for i in (0..n).step_by(4) {
                    let v = g32b(b, i);
                    if v & 0xfc000003 == 0x48000001 {
                        s32b(b, i, self.cv(v, pc.wrapping_add(i as u32)) & 0x03ffffff | 0x48000000);
                    }
                }
                n
            }
            Branch::Sparc => {
                let n = b.len() & !3;
                for i in (0..n).step_by(4) {
                    let v = g32b(b, i);
                    if v >> 22 == 0x100 || v >> 22 == 0x1ff {
                        let v = self.cv(v << 2, pc.wrapping_add(i as u32)) >> 2;
                        let v = (0u32.wrapping_sub(v >> 22 & 1) << 22) & 0x3fffffff | v & 0x3fffff | 0x40000000;
                        s32b(b, i, v);
                    }
                }
                n
            }
            Branch::ArmT => {
                let mut i = 0;
                while i + 4 <= b.len() {
                    if b[i + 1] & 0xf8 == 0xf0 && b[i + 3] & 0xf8 == 0xf8 {
                        let v = (le16(b, i) as u32 & 0x7ff) << 11 | le16(b, i + 2) as u32 & 0x7ff;
                        let v = self.cv(v, pc.wrapping_add(i as u32 + 4) >> 1);
                        b[i..i + 2].copy_from_slice(&((v >> 11 & 0x7ff | 0xf000) as u16).to_le_bytes());
                        b[i + 2..i + 4].copy_from_slice(&((v & 0x7ff | 0xf800) as u16).to_le_bytes());
                        i += 2;
                    }
                    i += 2;
                }
                i
            }
            Branch::Ia64 => {
                let n = b.len() & !15;
                for i in (0..n).step_by(16) {
                    let m = 0x334b0000u32 >> (b[i] & 0x1e) & 3;
                    if m == 0 {
                        continue;
                    }
                    for slot in m as usize..4 {
                        let o = i + slot * 5 - 5;
                        let w = u64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], 0, 0]);
                        let sh = slot + 4;
                        let mut x = w >> sh;
                        if x >> 37 & 0xf != 5 || x >> 9 & 7 != 0 {
                            continue;
                        }
                        let src = ((x >> 13 & 0xfffff) as u32 | ((x >> 36 & 1) as u32) << 20) << 4;
                        let dst = self.cv(src, pc.wrapping_add(i as u32)) >> 4;
                        x &= !(0x8fffffu64 << 13);
                        x |= ((dst & 0xfffff) as u64) << 13 | ((dst & 0x100000) as u64) << (36 - 20);
                        let w = w & ((1 << sh) - 1) | x << sh;
                        b[o..o + 6].copy_from_slice(&w.to_le_bytes()[..6]);
                    }
                }
                n
            }
            Branch::RiscV => self.riscv(b),
        };
        self.pc = self.pc.wrapping_add(n as u32);
        n
    }

    fn x86(&mut self, b: &mut [u8]) -> usize {
        if b.len() < 5 {
            return 0;
        }
        let ms = |x: u8| x == 0 || x == 0xff;
        let lim = b.len() - 4;
        let mut mask = self.mask & 7;
        let mut i = 0usize;
        let mut prev = 0usize; // position after which `mask` is measured
        loop {
            while i < lim && b[i] & 0xfe != 0xe8 {
                i += 1;
            }
            let d = i - prev;
            if i >= lim {
                self.mask = if d > 2 { 0 } else { mask >> d };
                return i;
            }
            if d > 2 {
                mask = 0;
            } else {
                mask >>= d;
                if mask != 0 && (mask > 4 || mask == 3 || ms(b[i + (mask as usize >> 1) + 1])) {
                    mask = mask >> 1 | 4;
                    i += 1;
                    prev = i;
                    continue;
                }
            }
            if ms(b[i + 4]) {
                let mut v = g32(b, i + 1);
                let cur = self.pc.wrapping_add(i as u32 + 5);
                i += 5;
                v = self.cv(v, cur);
                if mask != 0 {
                    let sh = (mask & 6) << 2;
                    if ms((v >> sh) as u8) {
                        v ^= (0x100u32 << sh).wrapping_sub(1);
                        v = self.cv(v, cur);
                    }
                    mask = 0;
                }
                let o = i - 4;
                b[o..o + 3].copy_from_slice(&v.to_le_bytes()[..3]);
                b[o + 3] = 0u8.wrapping_sub((v >> 24) as u8 & 1);
                prev = i;
            } else {
                mask = mask >> 1 | 4;
                i += 1;
                prev = i;
            }
        }
    }

    fn riscv(&mut self, b: &mut [u8]) -> usize {
        let mut i = 0;
        while i + 8 <= b.len() {
            let pc = self.pc.wrapping_add(i as u32);
            let a = g32(b, i);
            if a & 0xfff == 0xef || a & 0xfff == 0x2ef {
                // JAL with rd = x1 / x5
                if self.enc {
                    let v = (a >> 31 & 1) << 20 | (a >> 21 & 0x3ff) << 1 | (a >> 20 & 1) << 11 | a & 0xff000;
                    let v = v.wrapping_add(pc);
                    b[i + 1] = (v >> 13 & 0xf0) as u8 | b[i + 1] & 0xf;
                    b[i + 2] = (v >> 9) as u8;
                    b[i + 3] = (v >> 1) as u8;
                } else {
                    let v = (b[i + 1] as u32 & 0xf0) << 13 | (b[i + 2] as u32) << 9 | (b[i + 3] as u32) << 1;
                    let v = v.wrapping_sub(pc);
                    let r = a & 0xfff | v << 11 & 1 << 31 | v << 20 & 0x3ff << 21 | v << 9 & 1 << 20 | v & 0xff000;
                    s32(b, i, r);
                }
                i += 4;
            } else if a & 0x7f == 0x17 {
                let c = g32(b, i + 4);
                let special = a & 0xe80 == 0;
                if !special {
                    // AUIPC + instruction that uses the same register.
                    if (c.wrapping_sub(3) ^ a << 8) & 0xf8003 != 0 {
                        i += 6;
                        continue;
                    }
                    if self.enc {
                        let t = (a & 0xfffff000).wrapping_add(((c as i32) >> 20) as u32).wrapping_add(pc);
                        s32(b, i, c << 12 | 0x117);
                        s32b(b, i + 4, t);
                    } else {
                        s32(b, i, c << 12 | 0x117);
                        s32(b, i + 4, a & 0xfffff000 | c >> 20);
                    }
                    i += 8;
                } else {
                    let r = a >> 27;
                    if a.wrapping_sub(0x3117) << 18 >= r & 0x1d {
                        i += 4;
                        continue;
                    }
                    if self.enc {
                        s32(b, i, (r << 7) + 0x17 + (c & 0xfffff000));
                        s32(b, i + 4, a >> 12 | c << 20);
                    } else {
                        let t = g32b(b, i + 4).wrapping_sub(pc);
                        s32(b, i, ((r << 7) + 0x17).wrapping_add(t.wrapping_add(0x800) & 0xfffff000));
                        s32(b, i + 4, a >> 12 | t << 20);
                    }
                    i += 8;
                }
            } else {
                i += 2;
            }
        }
        i
    }
}

pub struct Delta {
    dist: usize,
    hist: [u8; 256],
    pos: usize,
    enc: bool,
}
impl Delta {
    pub fn new(dist: usize, enc: bool) -> Self {
        Delta { dist: dist.clamp(1, 256), hist: [0; 256], pos: 0, enc }
    }
    pub fn run(&mut self, b: &mut [u8]) {
        for x in b {
            let old = self.hist[self.pos];
            let v = if self.enc { x.wrapping_sub(old) } else { x.wrapping_add(old) };
            self.hist[self.pos] = if self.enc { *x } else { v };
            *x = v;
            self.pos += 1;
            if self.pos == self.dist {
                self.pos = 0;
            }
        }
    }
}

pub enum Filter {
    Bra(Bra),
    Delta(Delta),
    Swap(usize),
}
impl Filter {
    fn run(&mut self, b: &mut [u8]) -> usize {
        match self {
            Filter::Bra(f) => f.run(b),
            Filter::Delta(f) => {
                f.run(b);
                b.len()
            }
            Filter::Swap(n) => {
                for c in b.chunks_exact_mut(*n) {
                    c.reverse();
                }
                b.len() / *n * *n
            }
        }
    }
}
/// Applies a filter to a stream.
pub struct FilterRead<R> {
    pub r: R,
    f: Filter,
    buf: Vec<u8>,
    at: usize,
    ready: usize,
    end: usize,
    eof: bool,
}
impl<R: Read> FilterRead<R> {
    pub fn new(r: R, f: Filter) -> Self {
        FilterRead { r, f, buf: vec![0; 1 << 16], at: 0, ready: 0, end: 0, eof: false }
    }
}
impl<R: Read> Read for FilterRead<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.ready {
            if self.eof {
                return Ok(0);
            }
            self.buf.copy_within(self.ready..self.end, 0);
            self.end -= self.ready;
            // Consistent even if the read below fails and we are called again.
            self.at = 0;
            self.ready = 0;
            let n = read_full(&mut self.r, &mut self.buf[self.end..])?;
            self.end += n;
            self.at = 0;
            self.ready = self.f.run(&mut self.buf[..self.end]);
            if self.end < self.buf.len() {
                self.eof = true;
                self.ready = self.end; // the tail passes unchanged
            }
        }
        let n = out.len().min(self.ready - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

// ------------------------------------------------------------------ BCJ2

#[inline]
fn bcj2_is(prev: u8, b: u8) -> bool {
    b & 0xfe == 0xe8 || prev == 0x0f && b & 0xf0 == 0x80
}
#[inline]
fn bcj2_idx(prev: u8, b: u8) -> usize {
    match b {
        0xe8 => 2 + prev as usize,
        0xe9 => 1,
        _ => 0,
    }
}
pub struct Bcj2Decoder {
    main: ByteIn,
    call: ByteIn,
    jump: ByteIn,
    rc: ByteIn,
    probs: [u16; 258],
    range: u32,
    code: u32,
    ip: u32,
    prev: u8,
    pend: [u8; 4],
    npend: usize,
    started: bool,
    left: u64,
}
impl Bcj2Decoder {
    pub fn new(main: Rd, call: Rd, jump: Rd, rc: Rd, size: u64) -> Self {
        Bcj2Decoder {
            main: ByteIn::new(main),
            call: ByteIn::new(call),
            jump: ByteIn::new(jump),
            rc: ByteIn::new(rc),
            probs: [1024; 258],
            range: !0,
            code: 0,
            ip: 0,
            prev: 0,
            pend: [0; 4],
            npend: 0,
            started: false,
            left: size,
        }
    }
}
impl Read for Bcj2Decoder {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let want = (out.len() as u64).min(self.left) as usize;
        if want == 0 {
            return Ok(0);
        }
        if !self.started {
            self.started = true;
            if self.rc.byte()? != 0 {
                return Err(bad("BCJ2"));
            }
            for _ in 0..4 {
                self.code = self.code << 8 | self.rc.byte()? as u32;
            }
        }
        let mut n = 0;
        while n < want {
            if self.npend > 0 {
                out[n] = self.pend[4 - self.npend];
                self.npend -= 1;
                n += 1;
                continue;
            }
            let b = self.main.byte()?;
            out[n] = b;
            n += 1;
            self.ip = self.ip.wrapping_add(1);
            let prev = std::mem::replace(&mut self.prev, b);
            if !bcj2_is(prev, b) {
                continue;
            }
            // The final byte of the stream carries no flag that matters.
            if self.range < 1 << 24 {
                self.range <<= 8;
                self.code = self.code << 8 | self.rc.byte()? as u32;
            }
            let p = &mut self.probs[bcj2_idx(prev, b)];
            let t = *p as u32;
            let bound = (self.range >> 11) * t;
            if self.code < bound {
                self.range = bound;
                *p = (t + ((2048 - t) >> 5)) as u16;
            } else {
                self.range -= bound;
                self.code -= bound;
                *p = (t - (t >> 5)) as u16;
                let s = if b == 0xe8 { &mut self.call } else { &mut self.jump };
                let mut v = 0u32;
                for _ in 0..4 {
                    v = v << 8 | s.byte()? as u32;
                }
                self.ip = self.ip.wrapping_add(4);
                self.pend = v.wrapping_sub(self.ip).to_le_bytes();
                self.npend = 4;
                self.prev = self.pend[3];
            }
        }
        self.left -= n as u64;
        Ok(n)
    }
}

/// Splits x86 code into the four BCJ2 streams (main, call, jump, rc).
/// BCJ2 encoder. Reading yields the main stream; the three small streams
/// collect in memory until the end.
pub struct Bcj2Reader<'a> {
    src: &'a mut dyn Read,
    size: Option<u64>,
    probs: [u16; 258],
    low: u64,
    range: u32,
    cache: u8,
    csize: u64,
    buf: Vec<u8>,
    at: usize,
    end: usize,
    eof: bool,
    done: bool,
    ip: u64,
    prev: u8,
    main: Vec<u8>,
    main_at: usize,
    /// Length of the main stream so far.
    pub total: u64,
    pub call: Vec<u8>,
    pub jump: Vec<u8>,
    pub rc: Vec<u8>,
}
impl<'a> Bcj2Reader<'a> {
    pub fn new(src: &'a mut dyn Read, size: Option<u64>) -> Self {
        Bcj2Reader {
            src,
            size,
            probs: [1024; 258],
            low: 0,
            range: !0,
            cache: 0,
            csize: 1,
            buf: vec![0; 1 << 18],
            at: 0,
            end: 0,
            eof: false,
            done: false,
            ip: 0,
            prev: 0,
            main: Vec::new(),
            main_at: 0,
            total: 0,
            call: vec![],
            jump: vec![],
            rc: vec![],
        }
    }
    fn shift(&mut self) {
        if (self.low as u32) < 0xff000000 || self.low >> 32 != 0 {
            let c = (self.low >> 32) as u8;
            let mut t = self.cache;
            while self.csize > 0 {
                self.rc.push(t.wrapping_add(c));
                t = 0xff;
                self.csize -= 1;
            }
            self.cache = (self.low >> 24) as u8;
        }
        self.csize += 1;
        self.low = (self.low & 0xffffff) << 8;
    }
    /// Work through one buffer of input.
    fn fill(&mut self) -> io::Result<()> {
        const LIMIT: u32 = 0x0f << 24;
        self.main.clear();
        self.main_at = 0;
        self.buf.copy_within(self.at..self.end, 0);
        self.end -= self.at;
        self.at = 0;
        if !self.eof {
            let n = read_full(&mut self.src, &mut self.buf[self.end..])?;
            self.eof = self.end + n < self.buf.len();
            self.end += n;
        }
        while self.at < self.end && (self.eof || self.end - self.at >= 5) {
            let b = self.buf[self.at];
            self.at += 1;
            self.ip += 1;
            self.main.push(b);
            let pv = std::mem::replace(&mut self.prev, b);
            if !bcj2_is(pv, b) {
                continue;
            }
            let mut conv = false;
            if self.end - self.at >= 4 {
                let rel = g32(&self.buf, self.at);
                let dest = (self.ip + 4).wrapping_add(rel as i32 as u64);
                conv = dest < self.size.unwrap_or(u64::MAX) && (rel.wrapping_add(LIMIT) >> 1) < LIMIT && self.ip > 1;
            }
            let p = &mut self.probs[bcj2_idx(pv, b)];
            let t = *p as u32;
            let bound = (self.range >> 11) * t;
            if !conv {
                self.range = bound;
                *p = (t + ((2048 - t) >> 5)) as u16;
            } else {
                self.low += bound as u64;
                self.range -= bound;
                *p = (t - (t >> 5)) as u16;
                let rel = g32(&self.buf, self.at);
                self.ip += 4;
                self.prev = self.buf[self.at + 3];
                self.at += 4;
                let abs = rel.wrapping_add(self.ip as u32).to_be_bytes();
                if b == 0xe8 { &mut self.call } else { &mut self.jump }.extend_from_slice(&abs);
            }
            if self.range < 1 << 24 {
                self.range <<= 8;
                self.shift();
            }
        }
        if self.eof && self.at == self.end {
            for _ in 0..5 {
                self.shift();
            }
            self.done = true;
        }
        self.total += self.main.len() as u64;
        Ok(())
    }
}
impl Read for Bcj2Reader<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.main_at == self.main.len() {
            if self.done || out.is_empty() {
                return Ok(0);
            }
            self.fill()?;
        }
        let n = out.len().min(self.main.len() - self.main_at);
        out[..n].copy_from_slice(&self.main[self.main_at..self.main_at + n]);
        self.main_at += n;
        Ok(n)
    }
}
