//! Old zip methods: shrink, reduce, implode.
use super::bits::*;
use crate::error::*;
use crate::io::*;
use crate::lz_read;
use std::io;

pub struct Unshrink {
    b: LsbIn,
    win: Win,
    left: u64,
    done: bool,
    err: Option<io::Error>,
    parent: Vec<u16>,
    suffix: Vec<u8>,
    bits: u32,
    last: Option<u16>,
    last_ch: u8,
    next: usize,
    stack: Vec<u8>,
}
const FREE: u16 = 0xffff;
impl Unshrink {
    pub fn new(r: Rd, size: u64) -> Self {
        Unshrink {
            b: LsbIn::new(ByteIn::new(r)),
            win: Win::new(1 << 16),
            left: size,
            done: size == 0,
            err: None,
            parent: vec![FREE; 8192],
            suffix: (0..8192).map(|i| i as u8).collect(),
            bits: 9,
            last: None,
            last_ch: 0,
            next: 257,
            stack: vec![],
        }
    }
    fn fill(&mut self) -> io::Result<()> {
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            if let Some(c) = self.stack.pop() {
                self.win.put(c);
                self.left -= 1;
                continue;
            }
            let code = self.b.get(self.bits)? as u16;
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if code == 256 {
                match self.b.get(self.bits)? {
                    1 if self.bits < 13 => self.bits += 1,
                    2 => {
                        // Partial clearing: drop codes that are no prefix.
                        let mut used = vec![false; 8192];
                        for i in 257..8192 {
                            if self.parent[i] != FREE {
                                used[self.parent[i] as usize & 8191] = true;
                            }
                        }
                        for i in 257..8192 {
                            if !used[i] {
                                self.parent[i] = FREE;
                            }
                        }
                        self.next = 257;
                    }
                    _ => return Err(bad("Shrink")),
                }
                continue;
            }
            let mut c = code;
            if self.last.is_none() {
                if code > 255 {
                    return Err(bad("Shrink"));
                }
                self.last_ch = code as u8;
                self.stack.push(code as u8);
                self.last = Some(code);
                continue;
            }
            if c > 256 && self.parent[c as usize] == FREE {
                self.stack.push(self.last_ch);
                c = self.last.unwrap();
            }
            while c > 256 {
                if self.stack.len() > 8192 || self.parent[c as usize] == FREE {
                    return Err(bad("Shrink"));
                }
                self.stack.push(self.suffix[c as usize]);
                c = self.parent[c as usize];
            }
            self.last_ch = c as u8;
            self.stack.push(c as u8);
            while self.next < 8192 && self.parent[self.next] != FREE {
                self.next += 1;
            }
            if self.next < 8192 {
                self.parent[self.next] = self.last.unwrap();
                self.suffix[self.next] = self.last_ch;
                self.next += 1;
            }
            self.last = Some(code);
        }
        Ok(())
    }
}
lz_read!(Unshrink);

pub struct Unreduce {
    b: LsbIn,
    win: Win,
    left: u64,
    done: bool,
    err: Option<io::Error>,
    factor: u32,
    sets: Vec<Vec<u8>>,
    last: u8,
    state: u8,
    v: u8,
    len: usize,
}
impl Unreduce {
    pub fn new(r: Rd, factor: u8, size: u64) -> Self {
        Unreduce { b: LsbIn::new(ByteIn::new(r)), win: Win::new(1 << 16), left: size, done: size == 0, err: None, factor: factor as u32, sets: vec![], last: 0, state: 0, v: 0, len: 0 }
    }
    fn out(&mut self, b: u8) {
        self.win.put(b);
        self.left -= 1;
    }
    fn fill(&mut self) -> io::Result<()> {
        if self.sets.is_empty() {
            self.sets = vec![vec![]; 256];
            for i in (0..256).rev() {
                let n = self.b.get(6)?;
                for _ in 0..n {
                    let c = self.b.get(8)? as u8;
                    self.sets[i].push(c);
                }
            }
        }
        self.left -= (self.win.pos - self.win.start) as u64;
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            let s = &self.sets[self.last as usize];
            let c = if s.is_empty() || self.b.get(1)? == 1 {
                self.b.get(8)? as u8
            } else {
                let n = s.len() as u32;
                let bits = if n <= 2 { 1 } else { 32 - (n - 1).leading_zeros() };
                *s.get(self.b.get(bits)? as usize).ok_or_else(|| bad("Reduce"))?
            };
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.last = c;
            let lm = 0xffu8 >> self.factor;
            match self.state {
                0 if c == 0x90 => self.state = 1,
                0 => self.out(c),
                1 if c == 0 => {
                    self.out(0x90);
                    self.state = 0;
                }
                1 => {
                    self.v = c;
                    self.len = (c & lm) as usize;
                    self.state = if c & lm == lm { 2 } else { 3 };
                }
                2 => {
                    self.len += c as usize;
                    self.state = 3;
                }
                _ => {
                    let dist = ((self.v >> (8 - self.factor)) as usize) << 8 | c as usize;
                    let dist = dist + 1;
                    let n = (self.len + 3).min(self.left as usize);
                    // Distances before the start read as zeros.
                    self.win.full = true;
                    let before = self.win.pos;
                    self.win.copy(dist, n);
                    self.left -= (self.win.pos - before) as u64;
                    self.state = 0;
                }
            }
        }
        Ok(())
    }
}
lz_read!(Unreduce);

pub struct Explode {
    b: LsbIn,
    win: Win,
    left: u64,
    done: bool,
    err: Option<io::Error>,
    lit: Option<Huff>,
    len: Huff,
    dist: Huff,
    low: u32,
    has_lit: bool,
}
impl Explode {
    pub fn new(r: Rd, big: bool, lit: bool, size: u64) -> Result<Self> {
        let mut b = LsbIn::new(ByteIn::new(r));
        let mut tree = |n: usize| -> Result<Huff> {
            let k = b.get(8)? + 1;
            let mut l = Vec::new();
            for _ in 0..k {
                let v = b.get(8)?;
                l.extend(std::iter::repeat((v & 15) as u8 + 1).take((v >> 4) as usize + 1));
            }
            if l.len() != n {
                return data("Implode");
            }
            // Codes run backwards here: longest first, highest symbol first.
            Ok(ReverseTree::build(&l)?)
        };
        let l = if lit { Some(tree(256)?) } else { None };
        let len = tree(64)?;
        let dist = tree(64)?;
        Ok(Explode { b, win: Win::new(1 << 16), left: size, done: size == 0, err: None, lit: l, len, dist, low: if big { 7 } else { 6 }, has_lit: lit })
    }
    fn sym(h: &Huff, b: &mut LsbIn) -> io::Result<u32> {
        b.fill()?;
        // Implode sends inverted bits.
        b.bits = !b.bits;
        let r = h.lsb(b);
        b.bits = !b.bits;
        b.bits &= (1u64 << b.n) - 1;
        r
    }
    fn fill(&mut self) -> io::Result<()> {
        self.left = self.left.checked_sub((self.win.pos - self.win.start) as u64).ok_or_else(|| bad("Implode"))?;
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if self.b.get(1)? == 1 {
                let c = match &self.lit {
                    Some(h) => Self::sym(h, &mut self.b)?,
                    None => self.b.get(8)?,
                };
                self.win.put(c as u8);
                self.left -= 1;
                continue;
            }
            let lo = self.b.get(self.low)?;
            let hi = Self::sym(&self.dist, &mut self.b)?;
            let mut n = Self::sym(&self.len, &mut self.b)? as u64;
            if n == 63 {
                n += self.b.get(8)? as u64;
            }
            n += if self.has_lit { 3 } else { 2 };
            let d = (hi << self.low | lo) as usize + 1;
            let n = n.min(self.left);
            self.win.full = true;
            let before = self.win.pos;
            self.win.copy(d, n as usize);
            self.left -= (self.win.pos - before) as u64;
        }
        Ok(())
    }
}
lz_read!(Explode);
struct ReverseTree;
impl ReverseTree {
    /// Shannon-Fano codes assigned from the last symbol of the longest length
    /// downwards equal canonical codes over inverted bits.
    fn build(l: &[u8]) -> Result<Huff> {
        Huff::new(l, 16, 9, true, true)
    }
}
