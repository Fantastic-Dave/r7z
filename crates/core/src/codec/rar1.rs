//! RAR 1.5 decompression, included by `rar.rs` and under the same "unRAR
//! restriction": not to be used to develop a RAR compatible compressor.
use super::*;

const SHORT1: [[u8; 16]; 3] = [[0, 0xa0, 0xd0, 0xe0, 0xf0, 0xf8, 0xfc, 0xfe, 0xff, 0xc0, 0x80, 0x90, 0x98, 0x9c, 0xb0, 0], [1, 3, 4, 4, 5, 6, 7, 8, 8, 4, 4, 5, 6, 6, 0, 0], [1, 4, 4, 4, 5, 6, 7, 8, 8, 4, 4, 5, 6, 6, 4, 0]];
const SHORT2: [[u8; 16]; 3] = [[0, 0x40, 0x60, 0xa0, 0xd0, 0xe0, 0xf0, 0xf8, 0xfc, 0xc0, 0x80, 0x90, 0x98, 0x9c, 0xb0, 0], [2, 3, 3, 3, 4, 4, 5, 6, 6, 4, 4, 5, 6, 6, 0, 0], [2, 3, 3, 4, 4, 4, 5, 6, 6, 4, 4, 5, 6, 6, 4, 0]];
/// How many codes there are of each length.
type Tab = [u8; 13];
const L1: Tab = [0, 0, 2, 1, 2, 2, 4, 5, 4, 4, 8, 0, 224];
const L2: Tab = [0, 0, 0, 5, 2, 2, 4, 5, 4, 4, 8, 2, 220];
const HF: [Tab; 5] = [[0, 0, 0, 0, 8, 8, 8, 9, 0, 0, 0, 0, 224], [0, 0, 0, 0, 0, 4, 40, 16, 16, 4, 0, 47, 130], [0, 0, 0, 0, 0, 2, 5, 46, 64, 116, 24, 0, 0], [0, 0, 0, 0, 0, 0, 2, 14, 202, 33, 6, 0, 0], [0, 0, 0, 0, 0, 0, 0, 0, 255, 2, 0, 0, 0]];

/// A byte list kept roughly in order of use.
#[derive(Clone)]
struct List {
    v: [u32; 256],
    n: [u32; 256],
}
impl List {
    fn reset(&mut self) {
        for (i, x) in self.v.iter_mut().enumerate() {
            *x = *x & !0xff | (7 - i as u32 / 32);
        }
        self.n = [0; 256];
        for i in 0..7 {
            self.n[i] = (7 - i as u32) * 32;
        }
    }
    /// Takes the value at `at` and moves it up; `max` is the use count that
    /// starts a new round.
    fn hit(&mut self, at: usize, max: u32) -> u32 {
        loop {
            let c = self.v[at];
            let k = &mut self.n[c as usize & 0xff];
            let to = *k as usize & 0xff;
            *k += 1;
            let c = c + 1;
            if c & 0xff != 0 && c & 0xff <= max {
                self.v[at] = self.v[to];
                self.v[to] = c;
                return c;
            }
            self.reset();
        }
    }
}
#[derive(Clone)]
pub struct Rar1 {
    set: List,
    set_b: List,
    set_c: List,
    set_a: [u32; 256],
    flags: u32,
    left: i32,
    st: bool,
    lcount: u32,
    plc: u32,
    plc_b: u32,
    ln: [u32; 3],
    huf: u32,
    buf60: usize,
    max3: u32,
    nhfb: u32,
    nlzb: u32,
    reps: [u32; 4],
    rp: usize,
    last: (u32, u32),
    start: bool,
}
impl Rar1 {
    pub fn new() -> Self {
        let mk = |f: &dyn Fn(u32) -> u32| List { v: std::array::from_fn(|i| f(i as u32)), n: [0; 256] };
        let mut r = Rar1 {
            set: mk(&|i| i << 8),
            set_b: mk(&|i| i << 8),
            set_c: mk(&|i| (i.wrapping_neg() & 0xff) << 8),
            set_a: std::array::from_fn(|i| i as u32),
            flags: 0,
            left: 0,
            st: false,
            lcount: 0,
            plc: 0x3500,
            plc_b: 0,
            ln: [0; 3],
            huf: 0,
            buf60: 1,
            max3: 0x2001,
            nhfb: 0x80,
            nlzb: 0x80,
            reps: [0; 4],
            rp: 0,
            last: (0, 0),
            start: true,
        };
        r.set_b.reset();
        r
    }
    /// The parts that start anew with every file of a solid archive.
    pub fn file(&mut self) {
        (self.flags, self.left, self.st, self.lcount, self.start) = (0, 0, false, 0, true);
    }
}
fn num(b: &mut MsbIn, t: &Tab) -> io::Result<u32> {
    b.fill()?;
    let (mut v, mut sum) = (b.peek(12), 0);
    for i in 2..13u32 {
        let n = t[i as usize] as u32;
        let c = n << (12 - i);
        if v < c {
            b.drop(i);
            return Ok((v >> (12 - i)) + sum);
        }
        v -= c;
        sum += n;
    }
    Err(bad("RAR"))
}
impl Rar {
    pub(super) fn lz1(&mut self) -> io::Result<()> {
        let end = self.f.file_start + self.size;
        self.f.grow()?;
        if self.old.start {
            self.old.start = false;
            self.flags1()?;
            self.old.left = 8;
        }
        while !self.f.full() {
            if self.f.pos >= end {
                self.done = true;
                return Ok(());
            }
            self.eof()?;
            if !self.old.st {
                let long = if self.bit1()? {
                    self.old.nlzb > self.old.nhfb
                } else if !self.bit1()? {
                    self.short1(end)?;
                    continue;
                } else {
                    self.old.nlzb <= self.old.nhfb
                };
                if long {
                    self.long1(end)?;
                    continue;
                }
            }
            self.huff1(end)?;
        }
        Ok(())
    }
    /// The next bit of the flag byte.
    fn bit1(&mut self) -> io::Result<bool> {
        self.old.left -= 1;
        if self.old.left < 0 {
            self.flags1()?;
            self.old.left = 7;
        }
        let r = self.old.flags & 0x80 != 0;
        self.old.flags <<= 1;
        Ok(r)
    }
    fn flags1(&mut self) -> io::Result<()> {
        let at = num(&mut self.b, &HF[2])? as usize;
        if at < 256 {
            self.old.flags = self.old.set_c.hit(at, 0xff).wrapping_sub(1) >> 8;
        }
        Ok(())
    }
    fn copy1(&mut self, dist: u32, len: u32, end: u64) -> io::Result<()> {
        if len == 0 || end - self.f.pos < len as u64 || !self.f.copy(dist as u64 + 1, len as usize) {
            return Err(bad("RAR"));
        }
        Ok(())
    }
    fn rep1(&mut self, dist: u32, len: u32, end: u64) -> io::Result<()> {
        self.old.reps[self.old.rp] = dist;
        self.old.rp = (self.old.rp + 1) & 3;
        self.old.last = (dist, len);
        self.copy1(dist, len, end)
    }
    fn short1(&mut self, end: u64) -> io::Result<()> {
        self.old.huf = 0;
        let (ld, ll) = self.old.last;
        if self.old.lcount == 2 {
            if self.b.get(1)? == 1 {
                return self.copy1(ld, ll, end);
            }
            self.old.lcount = 0;
        }
        self.b.fill()?;
        let v = self.b.peek(8);
        let t = if self.old.ln[0] < 37 { &SHORT1 } else { &SHORT2 };
        let l = &t[self.old.buf60];
        let Some(k) = (0..15).find(|&k| (v ^ t[0][k] as u32) >> (8 - l[k].min(8)) == 0 && l[k] > 0) else { return Err(bad("RAR")) };
        self.b.drop(l[k] as u32);
        if k == 9 {
            self.old.lcount += 1;
            return self.copy1(ld, ll, end);
        }
        self.old.lcount = 0;
        let (dist, mut len);
        if k == 14 {
            len = num(&mut self.b, &L2)? + 5;
            dist = 0x8000 + self.b.get(15)? - 1;
            self.old.last = (dist, len);
            return self.copy1(dist, len, end);
        } else if k > 9 {
            dist = self.old.reps[self.old.rp.wrapping_sub(k - 9) & 3];
            len = num(&mut self.b, &L1)?;
            if len == 0xff && k == 10 {
                self.old.buf60 ^= 3;
                return Ok(());
            }
            if dist >= 256 {
                len += 1 + (dist >= self.old.max3 - 1) as u32;
            }
        } else {
            len = k as u32;
            let a = &mut self.old.ln[0];
            *a += len;
            *a -= *a >> 4;
            let at = num(&mut self.b, &HF[2])? as usize & 0xff;
            dist = self.old.set_a[at];
            if at > 0 {
                self.old.set_a.swap(at, at - 1);
            }
        }
        self.rep1(dist, len + 2, end)
    }
    fn long1(&mut self, end: u64) -> io::Result<()> {
        let o = &mut self.old;
        o.huf = 0;
        o.nlzb += 16;
        if o.nlzb > 0xff {
            o.nlzb = 0x90;
            o.nhfb >>= 1;
        }
        let old2 = o.ln[1];
        let mut len = if old2 >= 64 {
            num(&mut self.b, if old2 < 122 { &L1 } else { &L2 })?
        } else {
            self.b.fill()?;
            let v = self.b.peek(16);
            if v < 0x100 {
                self.b.drop(16);
                v
            } else {
                let n = v.leading_zeros() - 16;
                self.b.drop(n + 1);
                n
            }
        };
        o.ln[1] += len;
        o.ln[1] -= o.ln[1] >> 5;
        let t = if o.plc_b >= 0x2900 { 2 } else { (o.plc_b >= 0x700) as usize };
        let at = num(&mut self.b, &HF[t])?;
        o.plc_b += at;
        o.plc_b -= o.plc_b >> 8;
        let d = o.set_b.hit(at as usize & 0xff, 0xff);
        let dist = (d & 0xff00) >> 1 | self.b.get(7)?;
        let old3 = o.ln[2];
        if len != 1 && len != 4 {
            if len == 0 && dist <= o.max3 {
                o.ln[2] += 1;
                o.ln[2] -= o.ln[2] >> 8;
            } else {
                o.ln[2] = o.ln[2].saturating_sub(1);
            }
        }
        len += 3 + (dist >= o.max3) as u32 + if dist <= 256 { 8 } else { 0 };
        o.max3 = if old3 > 0xb0 || o.plc >= 0x2a00 && old2 < 0x40 { 0x7f00 } else { 0x2001 };
        self.rep1(dist.wrapping_sub(1), len, end)
    }
    fn huff1(&mut self, end: u64) -> io::Result<()> {
        let o = &mut self.old;
        let t = [0x0e00, 0x3600, 0x5e00, 0x7600].iter().filter(|x| o.plc >= **x).count();
        let mut at = num(&mut self.b, &HF[t])?;
        if o.st {
            if at == 0 {
                if self.b.get(1)? == 1 {
                    o.huf = 0;
                    o.st = false;
                    return Ok(());
                }
                let len = self.b.get(1)? + 3;
                let d = num(&mut self.b, &HF[2])? << 5 | self.b.get(5)?;
                if d == 0 {
                    return Err(bad("RAR"));
                }
                return self.copy1(d - 1, len, end);
            }
            at -= 1;
        } else {
            o.huf += 1;
            if o.huf > 16 && o.left == 0 {
                o.st = true;
            }
        }
        at &= 0xff;
        o.plc += at;
        o.plc -= o.plc >> 8;
        o.nhfb += 16;
        if o.nhfb > 0xff {
            o.nhfb = 0x90;
            o.nlzb >>= 1;
        }
        self.f.put((o.set.v[at as usize] >> 8) as u8);
        o.set.hit(at as usize, 0xa1);
        Ok(())
    }
}
