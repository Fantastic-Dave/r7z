//! ZPAQ level 1 and 2: the archive brings its own model and the program that
//! undoes its transforms. Written after libzpaq (public domain, Matt Mahoney).
use super::zpaq_tab::*;
use crate::error::*;
use crate::io::*;
use crate::util::check_mem;
use std::io;

fn bad(s: &str) -> Error {
    Error::Data(format!("ZPAQ: {s}"))
}
/// Bytes of the archive, with the place of the next one.
pub struct In {
    src: Source,
    pub pos: u64,
    buf: Vec<u8>,
    at: usize,
}
impl In {
    pub fn new(src: Source, pos: u64) -> Self {
        In { src, pos, buf: vec![], at: 0 }
    }
    #[inline]
    fn get(&mut self) -> io::Result<i32> {
        if self.at == self.buf.len() {
            self.buf = self.src.upto(self.pos, 1 << 16)?;
            self.at = 0;
            if self.buf.is_empty() {
                return Ok(-1);
            }
        }
        self.at += 1;
        self.pos += 1;
        Ok(self.buf[self.at - 1] as i32)
    }
    fn byte(&mut self) -> Result<u8> {
        let c = self.get()?;
        if c < 0 { Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()) } else { Ok(c as u8) }
    }
}

const SIZES: [u8; 10] = [0, 2, 3, 2, 3, 4, 6, 6, 3, 5];

/// The machine that computes contexts and undoes transforms.
#[derive(Default)]
struct Vm {
    head: Vec<u8>,
    cend: usize,
    code: Vec<u8>,
    a: u32,
    b: u32,
    c: u32,
    d: u32,
    f: bool,
    h: Vec<u32>,
    m: Vec<u8>,
    r: Vec<u32>,
    /// What programs may still run; a loop without end must stop.
    fuel: u64,
}
impl Vm {
    fn read(inp: &mut In) -> Result<Vm> {
        let mut v = Vm::default();
        let n = inp.byte()? as usize | (inp.byte()? as usize) << 8;
        v.head = vec![n as u8, (n >> 8) as u8];
        for _ in 0..5 {
            v.head.push(inp.byte()?);
        }
        for _ in 0..v.head[6] {
            let t = inp.byte()?;
            let s = SIZES.get(t as usize).copied().unwrap_or(0);
            if s == 0 || v.head.len() + s as usize > n {
                return Err(bad("model"));
            }
            v.head.push(t);
            for _ in 1..s {
                v.head.push(inp.byte()?);
            }
        }
        if inp.byte()? != 0 {
            return Err(bad("model"));
        }
        v.head.push(0);
        v.cend = v.head.len();
        let left = (n + 2).checked_sub(v.cend).filter(|x| *x > 0).ok_or_else(|| bad("model"))?;
        for _ in 0..left {
            v.code.push(inp.byte()?);
        }
        if v.code.last() != Some(&0) {
            return Err(bad("model"));
        }
        Ok(v)
    }
    fn memory(&self) -> u64 {
        let p = |b: u8| 1u64 << b.min(40);
        let h = &self.head;
        let mut t = p(h[2]) * 4 + p(h[3]) + p(h[4]) * 4 + p(h[5]);
        let mut c = 7;
        for _ in 0..h[6] {
            let s = p(h[c + 1]);
            t += match h[c] {
                2 => 4 * s,
                3 | 8 => 64 * s + 2048,
                4 => 4 * s + p(h[c + 2]),
                6 => 2 * s,
                7 => 4 * s * h[c + 3] as u64,
                9 => 128 * s,
                _ => 0,
            };
            c += SIZES[h[c] as usize] as usize;
        }
        t
    }
    fn init(&mut self, h: u8, m: u8) -> Result<()> {
        if h > 30 || m > 32 {
            return Err(bad("memory"));
        }
        self.h = vec![0; 1 << h];
        self.m = vec![0; 1 << m];
        self.r = vec![0; 256];
        (self.a, self.b, self.c, self.d, self.f) = (0, 0, 0, 0, false);
        self.fuel = (1 << 26) + 64 * self.m.len() as u64;
        Ok(())
    }
    fn run(&mut self, input: u32, out: &mut Vec<u8>, limit: usize) -> Result<()> {
        let code = &self.code[..];
        let (hm, mm) = (self.h.len() - 1, self.m.len() - 1);
        let (h, m, r) = (&mut self.h[..], &mut self.m[..], &mut self.r[..]);
        let (mut a, mut b, mut c, mut d, mut f) = (input, self.b, self.c, self.d, self.f);
        let mut pc = 0usize;
        let mut fuel = self.fuel.saturating_add(4096);
        let e = || bad("program");
        loop {
            let op = *code.get(pc).ok_or_else(e)?;
            pc += 1;
            fuel = fuel.checked_sub(1).ok_or_else(|| bad("the program does not end"))?;
            macro_rules! arg {
                () => {{
                    let n = *code.get(pc).ok_or_else(e)?;
                    pc += 1;
                    n
                }};
            }
            macro_rules! jump {
                ($if:expr) => {{
                    let n = *code.get(pc).ok_or_else(e)? as i8;
                    pc = if $if { pc.wrapping_add_signed(n as isize + 1) } else { pc + 1 };
                }};
            }
            if op >= 64 && op < 240 {
                let v = match op & 7 {
                    0 => a,
                    1 => b,
                    2 => c,
                    3 => d,
                    4 => m[b as usize & mm] as u32,
                    5 => m[c as usize & mm] as u32,
                    6 => h[d as usize & hm],
                    _ => arg!() as u32,
                };
                match op >> 3 {
                    8 => a = v,
                    9 => b = v,
                    10 => c = v,
                    11 => d = v,
                    12 => m[b as usize & mm] = v as u8,
                    13 => m[c as usize & mm] = v as u8,
                    14 => h[d as usize & hm] = v,
                    16 => a = a.wrapping_add(v),
                    17 => a = a.wrapping_sub(v),
                    18 => a = a.wrapping_mul(v),
                    19 => a = a.checked_div(v).unwrap_or(0),
                    20 => a = a.checked_rem(v).unwrap_or(0),
                    21 => a &= v,
                    22 => a &= !v,
                    23 => a |= v,
                    24 => a ^= v,
                    25 => a <<= v & 31,
                    26 => a >>= v & 31,
                    27 => f = a == v,
                    28 => f = a < v,
                    29 => f = a > v,
                    _ => return Err(e()),
                }
                continue;
            }
            match op {
                56 => break,
                57 => {
                    if out.len() >= limit {
                        return Err(bad("more data than announced"));
                    }
                    out.push(a as u8);
                    fuel = fuel.saturating_add(512);
                }
                59 => a = a.wrapping_add(m[b as usize & mm] as u32).wrapping_add(512).wrapping_mul(773),
                60 => {
                    let x = &mut h[d as usize & hm];
                    *x = x.wrapping_add(a).wrapping_add(512).wrapping_mul(773);
                }
                39 => jump!(f),
                47 => jump!(!f),
                63 => jump!(true),
                55 => r[arg!() as usize] = a,
                7 => a = r[arg!() as usize],
                15 => b = r[arg!() as usize],
                23 => c = r[arg!() as usize],
                31 => d = r[arg!() as usize],
                255 => {
                    let b = code.get(pc..pc + 2).ok_or_else(e)?;
                    pc = le16(b, 0) as usize;
                }
                1..=52 if op & 7 < 5 => {
                    let k = op & 7;
                    let calc = |x: u32| match k {
                        1 => x.wrapping_add(1),
                        2 => x.wrapping_sub(1),
                        3 => !x,
                        _ => 0,
                    };
                    match op >> 3 {
                        0 if k > 0 => a = calc(a),
                        1 if k == 0 => std::mem::swap(&mut a, &mut b),
                        1 => b = calc(b),
                        2 if k == 0 => std::mem::swap(&mut a, &mut c),
                        2 => c = calc(c),
                        3 if k == 0 => std::mem::swap(&mut a, &mut d),
                        3 => d = calc(d),
                        i @ (4 | 5) => {
                            let x = &mut m[if i == 4 { b } else { c } as usize & mm];
                            if k == 0 {
                                let o = *x;
                                *x = a as u8;
                                a = a & !255 | o as u32;
                            } else {
                                *x = calc(*x as u32) as u8;
                            }
                        }
                        6 if k == 0 => std::mem::swap(&mut a, &mut h[d as usize & hm]),
                        6 => h[d as usize & hm] = calc(h[d as usize & hm]),
                        _ => return Err(e()),
                    }
                }
                _ => return Err(e()),
            }
        }
        (self.a, self.b, self.c, self.d, self.f, self.fuel) = (a, b, c, d, f, fuel);
        Ok(())
    }
}

#[derive(Default)]
struct Comp {
    limit: u32,
    cxt: usize,
    a: u32,
    b: u32,
    c: usize,
    cm: Vec<u32>,
    ht: Vec<u8>,
    a16: Vec<u16>,
}
struct Model {
    c8: u32,
    hmap4: u32,
    p: [i32; 256],
    h: [u32; 256],
    k: Vec<Comp>,
    /// Kind and parameters of each component.
    q: Vec<[u8; 6]>,
}
struct Tab {
    squash: [u16; 4096],
    stretch: Vec<i16>,
}
fn tab() -> &'static Tab {
    static T: std::sync::OnceLock<Tab> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = Tab { squash: [0; 4096], stretch: vec![0; 32768] };
        t.squash[1376..2720].copy_from_slice(&SSQUASHT);
        t.squash[2720..].fill(32767);
        let mut k = 16384;
        for (i, n) in STDT.iter().enumerate() {
            for _ in 0..*n {
                t.stretch[k] = i as i16;
                k += 1;
            }
        }
        for i in 0..16384 {
            t.stretch[i] = -t.stretch[32767 - i];
        }
        t
    })
}
fn squash(x: i32) -> i32 {
    tab().squash[(x + 2048) as usize & 4095] as i32
}
fn cminit(s: usize) -> u32 {
    let n = |i: usize| SNS[s * 4 + i] as u32;
    ((n(3) * 2 + 1) << 22) / (n(2) + n(3) + 1)
}
fn clamp2k(x: i32) -> i32 {
    x.clamp(-2048, 2047)
}
fn clamp512k(x: i32) -> i32 {
    x.clamp(-(1 << 19), (1 << 19) - 1)
}
fn find(ht: &mut [u8], bits: u32, cxt: u32) -> usize {
    let chk = (cxt >> bits.min(31)) as u8;
    let h0 = (cxt as usize * 16) & (ht.len() - 16);
    let (h1, h2) = (h0 ^ 16, h0 ^ 32);
    for h in [h0, h1, h2] {
        if ht[h] == chk {
            return h;
        }
    }
    let p = |h: usize| ht[h + 1];
    let h = if p(h0) <= p(h1) && p(h0) <= p(h2) {
        h0
    } else if p(h1) < p(h2) {
        h1
    } else {
        h2
    };
    ht[h..h + 16].fill(0);
    ht[h] = chk;
    h
}
impl Model {
    fn new(z: &mut Vm) -> Result<Model> {
        z.init(z.head[2], z.head[3])?;
        let st = |x: u32| tab().stretch[x as usize & 32767] as i32;
        let mut m = Model { c8: 1, hmap4: 1, p: [0; 256], h: [0; 256], k: vec![], q: vec![] };
        let mut at = 7;
        for i in 0..z.head[6] as usize {
            let t = z.head[at] as usize;
            let mut q = [0u8; 6];
            q[..SIZES[t] as usize].copy_from_slice(&z.head[at..at + SIZES[t] as usize]);
            at += SIZES[t] as usize;
            let mut c = Comp::default();
            let bits = q[1] as u32;
            let e = || bad("model");
            if t != 1 && t != 5 && bits > 30 || t == 3 && bits > 26 {
                return Err(e());
            }
            let below = |x: u8| if (x as usize) < i { Ok(()) } else { Err(e()) };
            match t {
                1 => m.p[i] = (q[1] as i32 - 128) * 4,
                2 => {
                    c.cm = vec![0x80000000; 1 << bits];
                    c.limit = q[2] as u32 * 4;
                }
                3 => {
                    c.limit = 1023;
                    c.cm = (0..256).map(cminit).collect();
                    c.ht = vec![0; 64 << bits];
                }
                4 => {
                    if q[2] > 32 {
                        return Err(e());
                    }
                    c.cm = vec![0; 1 << bits];
                    c.ht = vec![0; 1 << q[2]];
                    c.ht[0] = 1;
                }
                5 => {
                    below(q[1])?;
                    below(q[2])?;
                }
                6 => {
                    below(q[2])?;
                    below(q[3])?;
                    c.c = 1 << bits;
                    c.a16 = vec![32768; 1 << bits];
                }
                7 => {
                    below(q[2])?;
                    let n = q[3] as usize;
                    if n < 1 || n > i - q[2] as usize {
                        return Err(e());
                    }
                    c.c = 1 << bits;
                    c.cm = vec![65536 / n as u32; n << bits];
                }
                8 => {
                    below(q[2])?;
                    c.ht = vec![0; 64 << bits];
                    for j in 0..256 {
                        c.cm.push(1 << 15);
                        c.cm.push(clamp512k(st(cminit(j) >> 8) * 1024) as u32);
                    }
                }
                _ => {
                    below(q[2])?;
                    if q[3] as u32 > q[4] as u32 * 4 {
                        return Err(e());
                    }
                    c.limit = q[4] as u32 * 4;
                    c.cm = (0..32usize << bits).map(|j| (squash((j as i32 & 31) * 64 - 992) as u32) << 17 | q[3] as u32).collect();
                }
            }
            m.k.push(c);
            m.q.push(q);
        }
        Ok(m)
    }
    fn predict(&mut self) -> i32 {
        let t = tab();
        let st = |x: u32| t.stretch[x as usize & 32767] as i32;
        let (c8, hm) = (self.c8, self.hmap4);
        let p = &mut self.p;
        for (i, (c, q)) in self.k.iter_mut().zip(&self.q).enumerate() {
            let h = self.h[i];
            let mask = c.cm.len().wrapping_sub(1);
            match q[0] {
                1 => {}
                2 => {
                    c.cxt = (h ^ hm) as usize & mask;
                    p[i] = st(c.cm[c.cxt] >> 17);
                }
                3 => {
                    if c8 == 1 || c8 & 0xf0 == 16 {
                        c.c = find(&mut c.ht, q[1] as u32 + 2, h.wrapping_add(16 * c8));
                    }
                    c.cxt = c.ht[c.c + (hm as usize & 15)] as usize;
                    p[i] = st(c.cm[c.cxt] >> 8);
                }
                4 => {
                    if c.a == 0 {
                        p[i] = 0;
                    } else {
                        c.c = c.ht[c.limit.wrapping_sub(c.b) as usize & (c.ht.len() - 1)] as usize >> (7 - c.cxt) & 1;
                        p[i] = st((SDT2K[c.a as usize] * (1 - 2 * c.c as i32)) as u32 & 32767);
                    }
                }
                5 => p[i] = (p[q[1] as usize] * q[3] as i32 + p[q[2] as usize] * (256 - q[3] as i32)) >> 8,
                6 => {
                    c.cxt = h.wrapping_add(c8 & q[5] as u32) as usize & (c.c - 1);
                    let w = c.a16[c.cxt] as i32;
                    p[i] = (w * p[q[2] as usize] + (65536 - w) * p[q[3] as usize]) >> 16;
                }
                7 => {
                    let m = q[3] as usize;
                    c.cxt = (h.wrapping_add(c8 & q[5] as u32) as usize & (c.c - 1)) * m;
                    let j = q[2] as usize;
                    let s = c.cm[c.cxt..c.cxt + m].iter().zip(&p[j..j + m]).fold(0i32, |s, (w, p)| s.wrapping_add((*w as i32 >> 8) * p));
                    p[i] = clamp2k(s >> 8);
                }
                8 => {
                    if c8 == 1 || c8 & 0xf0 == 16 {
                        c.c = find(&mut c.ht, q[1] as u32 + 2, h.wrapping_add(16 * c8));
                    }
                    c.cxt = c.ht[c.c + (hm as usize & 15)] as usize;
                    let (a, b) = (c.cm[c.cxt * 2] as i32, c.cm[c.cxt * 2 + 1] as i32);
                    p[i] = clamp2k(a.wrapping_mul(p[q[2] as usize]).wrapping_add(b * 64) >> 16);
                }
                _ => {
                    let base = h.wrapping_add(c8).wrapping_mul(32) as usize;
                    let pq = (p[q[2] as usize] + 992).clamp(0, 1983);
                    let (w, k) = ((pq & 63) as u32, base.wrapping_add(pq as usize >> 6));
                    let g = |k: usize| c.cm[k & mask] >> 10;
                    p[i] = st((g(k) * (64 - w) + g(k.wrapping_add(1)) * w) >> 13);
                    c.cxt = k.wrapping_add(w as usize >> 5) & mask;
                }
            }
        }
        squash(p[self.k.len() - 1])
    }
    fn update(&mut self, y: i32, z: &mut Vm) -> Result<()> {
        let p = &self.p;
        let hm = self.hmap4 as usize & 15;
        for (i, (c, q)) in self.k.iter_mut().zip(&self.q).enumerate() {
            match q[0] {
                2 | 9 => {
                    let v = &mut c.cm[c.cxt];
                    let n = *v & 0x3ff;
                    let e = y * 32767 - (*v >> 17) as i32;
                    *v = v.wrapping_add((e.wrapping_mul(SDT[n as usize]) & -1024) as u32).wrapping_add((n < c.limit) as u32);
                }
                3 => {
                    let b = &mut c.ht[c.c + hm];
                    *b = SNS[*b as usize * 4 + y as usize];
                    let v = &mut c.cm[c.cxt];
                    *v = v.wrapping_add(((y * 32767 - (*v >> 8) as i32) >> 2) as u32);
                }
                4 => {
                    if c.c as i32 != y {
                        c.a = 0;
                    }
                    let k = c.ht.len() - 1;
                    let l = c.limit as usize & k;
                    c.ht[l] = c.ht[l].wrapping_mul(2).wrapping_add(y as u8);
                    c.cxt += 1;
                    if c.cxt == 8 {
                        c.cxt = 0;
                        c.limit = c.limit.wrapping_add(1) & k as u32;
                        let at = self.h[i] as usize & (c.cm.len() - 1);
                        if c.a == 0 {
                            c.b = c.limit.wrapping_sub(c.cm[at]);
                            if c.b as usize & k != 0 {
                                let g = |x: u32| c.ht[x as usize & k];
                                while c.a < 255 && g(c.limit.wrapping_sub(c.a + 1)) == g(c.limit.wrapping_sub(c.a + 1).wrapping_sub(c.b)) {
                                    c.a += 1;
                                }
                            }
                        } else {
                            c.a += (c.a < 255) as u32;
                        }
                        c.cm[at] = c.limit;
                    }
                }
                6 => {
                    let e = (y * 32767 - squash(p[i])) * q[4] as i32 >> 5;
                    let w = c.a16[c.cxt] as i32 + ((e * (p[q[2] as usize] - p[q[3] as usize]) + (1 << 12)) >> 13);
                    c.a16[c.cxt] = w.clamp(0, 65535) as u16;
                }
                7 => {
                    let e = (y * 32767 - squash(p[i])) * q[4] as i32 >> 4;
                    let (m, j) = (q[3] as usize, q[2] as usize);
                    for (w, p) in c.cm[c.cxt..c.cxt + m].iter_mut().zip(&p[j..j + m]) {
                        *w = clamp512k(*w as i32 + ((e.wrapping_mul(*p).wrapping_add(1 << 12)) >> 13)) as u32;
                    }
                }
                8 => {
                    let e = y * 32767 - squash(p[i]);
                    let w = &mut c.cm[c.cxt * 2..c.cxt * 2 + 2];
                    w[0] = clamp512k(w[0] as i32 + ((e * p[q[2] as usize] + (1 << 12)) >> 13)) as u32;
                    w[1] = clamp512k(w[1] as i32 + ((e + 16) >> 5)) as u32;
                    c.ht[c.c + hm] = SNS[c.cxt * 4 + y as usize];
                }
                _ => {}
            }
        }
        self.c8 = self.c8 * 2 + y as u32;
        let hm = self.hmap4;
        if self.c8 >= 256 {
            z.run(self.c8 - 256, &mut vec![], 0)?;
            (self.hmap4, self.c8) = (1, 1);
            let k = z.h.len() - 1;
            for i in 0..self.k.len() {
                self.h[i] = z.h[i & k];
            }
        } else if (16..32).contains(&self.c8) {
            self.hmap4 = (hm & 15) << 5 | (y as u32) << 4 | 1;
        } else {
            self.hmap4 = hm & 0x1f0 | (hm & 15) * 2 + y as u32 & 15;
        }
        Ok(())
    }
}

/// One block, read segment by segment.
pub struct Block {
    pub inp: In,
    z: Vm,
    m: Option<Model>,
    low: u32,
    high: u32,
    cur: u32,
    /// Undoing the transform: 0 not known yet, 1 none, 5 a program.
    post: u8,
    pp: Vm,
    begun: bool,
}
const TAG: [u8; 13] = [0x37, 0x6b, 0x53, 0x74, 0xa0, 0x31, 0x83, 0xd3, 0x8c, 0xb2, 0x28, 0xb0, 0xd3];
pub fn is_start(h: &[u8]) -> bool {
    h.starts_with(b"zPQ") && matches!(h.get(3), Some(1 | 2)) || h.starts_with(&TAG) && h[13..].starts_with(b"zPQ")
}
/// The next block at or after `pos`.
pub fn next_block(src: &Source, mut pos: u64) -> Result<Option<Block>> {
    loop {
        let b = src.upto(pos, 1 << 16)?;
        if b.len() < 5 {
            return Ok(None);
        }
        let mut full = TAG.to_vec();
        full.extend(b"zPQ");
        let k = if is_start(&b) { Some(if b[0] == b'z' { 3 } else { 16 }) } else { b.windows(16).position(|w| w == full).map(|k| k + 16) };
        let Some(k) = k else {
            if b.len() < 1 << 16 {
                return Ok(None);
            }
            pos += b.len() as u64 - 15;
            continue;
        };
        let mut inp = In::new(src.clone(), pos + k as u64);
        let l = inp.byte()?;
        if !matches!(l, 1 | 2) || inp.byte()? != 1 {
            return unsup("ZPAQ level");
        }
        let z = Vm::read(&mut inp)?;
        if l == 1 && z.head[6] == 0 {
            return Err(bad("model"));
        }
        return Ok(Some(Block { inp, z, m: None, low: 0, high: 0, cur: 0, post: 0, pp: Vm::default(), begun: false }));
    }
}
impl Block {
    /// Name and comment of the next segment; none at the end of the block.
    pub fn segment(&mut self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        match self.inp.byte()? {
            1 => {}
            255 => return Ok(None),
            _ => return Err(bad("segment")),
        }
        let mut s = || {
            let mut v = vec![];
            loop {
                match self.inp.byte()? {
                    0 => return Ok::<_, Error>(v),
                    _ if v.len() > 1 << 16 => return Err(bad("name")),
                    c => v.push(c),
                }
            }
        };
        let r = (s()?, s()?);
        if self.inp.byte()? != 0 { Err(bad("segment")) } else { Ok(Some(r)) }
    }
    fn begin(&mut self) -> Result<()> {
        self.begun = true;
        let n = self.z.memory();
        check_mem(n)?;
        if n > 16 << 30 {
            return Err(bad("memory"));
        }
        if self.z.head[6] != 0 {
            self.m = Some(Model::new(&mut self.z)?);
            (self.low, self.high) = (1, !0);
        }
        Ok(())
    }
    fn four(&mut self) -> Result<()> {
        for _ in 0..4 {
            self.cur = self.cur << 8 | self.inp.byte()? as u32;
        }
        Ok(())
    }
    fn bit(&mut self, p: u32) -> Result<i32> {
        if self.cur < self.low || self.cur > self.high {
            return Err(bad("damaged data"));
        }
        let mid = self.low + ((self.high - self.low) as u64 * p as u64 >> 16) as u32;
        let y = self.cur <= mid;
        if y {
            self.high = mid;
        } else {
            self.low = mid + 1;
        }
        while (self.high ^ self.low) < 0x1000000 {
            self.high = self.high << 8 | 255;
            self.low <<= 8;
            self.low += (self.low == 0) as u32;
            self.cur = self.cur << 8 | self.inp.byte()? as u32;
        }
        Ok(y as i32)
    }
    /// One byte, or -1 at the end of the segment.
    fn byte(&mut self) -> Result<i32> {
        if self.m.is_none() {
            if self.cur == 0 {
                self.four()?;
                if self.cur == 0 {
                    return Ok(-1);
                }
            }
            self.cur -= 1;
            return Ok(self.inp.byte()? as i32);
        }
        if self.cur == 0 {
            self.four()?;
        }
        if self.bit(0)? != 0 {
            return if self.cur != 0 { Err(bad("end of data")) } else { Ok(-1) };
        }
        let mut c = 1i32;
        while c < 256 {
            let p = self.m.as_mut().unwrap().predict() * 2 + 1;
            let y = self.bit(p as u32)?;
            c = c * 2 + y;
            self.m.as_mut().unwrap().update(y, &mut self.z)?;
        }
        Ok(c - 256)
    }
    /// The segment's data and its SHA-1, if it has one.
    pub fn read(&mut self, limit: usize, stop: usize) -> Result<(Vec<u8>, Option<[u8; 20]>)> {
        if !self.begun {
            self.begin()?;
        }
        let mut out = vec![];
        if self.post == 0 {
            let e = || bad("transform");
            let get = |s: &mut Self| u8::try_from(s.byte()?).map_err(|_| e());
            match get(self)? {
                0 => self.post = 1,
                1 => {
                    let n = get(self)? as usize | (get(self)? as usize) << 8;
                    if n == 0 {
                        return Err(e());
                    }
                    for _ in 0..n {
                        let c = get(self)?;
                        self.pp.code.push(c);
                    }
                    self.pp.init(self.z.head[4], self.z.head[5])?;
                    self.post = 5;
                }
                _ => return Err(e()),
            }
        }
        loop {
            let c = self.byte()?;
            if self.post == 5 {
                self.pp.run(c as u32, &mut out, limit)?;
            } else if c >= 0 {
                if out.len() >= limit {
                    return Err(bad("more data than announced"));
                }
                out.push(c as u8);
            }
            if c < 0 {
                break;
            }
            if out.len() >= stop {
                return Ok((out, None));
            }
        }
        let c = self.inp.byte()?;
        Ok((out, self.sum(c)?))
    }
    /// Passes over the segment. Only before anything of the block is read.
    pub fn skip(&mut self) -> Result<()> {
        let mut c;
        if self.z.head[6] != 0 {
            let mut cur = 0u32;
            while cur == 0 {
                cur = self.inp.byte()? as u32;
            }
            while cur != 0 {
                cur = cur << 8 | self.inp.byte()? as u32;
            }
            loop {
                c = self.inp.byte()?;
                if c != 0 {
                    break;
                }
            }
        } else {
            loop {
                self.cur = 0;
                self.four()?;
                if self.cur == 0 {
                    break;
                }
                let to = self.inp.pos + self.cur as u64;
                self.inp = In::new(self.inp.src.clone(), to);
            }
            c = self.inp.byte()?;
        }
        self.sum(c).map(|_| ())
    }
    fn sum(&mut self, c: u8) -> Result<Option<[u8; 20]>> {
        match c {
            254 => Ok(None),
            253 => {
                let mut s = [0; 20];
                for x in &mut s {
                    *x = self.inp.byte()?;
                }
                Ok(Some(s))
            }
            _ => Err(bad("end of segment")),
        }
    }
}
