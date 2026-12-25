//! LHA methods lh1, lh4-lh7 (also ARJ 1-3) and ARJ method 4; LZO and LZ4
//! block decoders used by SquashFS and friends live here too.
use super::bits::*;
use crate::error::*;
use crate::io::*;
use crate::lz_read;
use std::io;

pub struct Lzh {
    b: MsbIn,
    win: Win,
    left: u64,
    dict: usize,
    pbits: u32,
    np: usize,
    block: u32,
    c: Huff,
    c1: Option<u32>,
    t: Huff,
    t1: Option<u32>,
    done: bool,
    err: Option<io::Error>,
}
impl Lzh {
    pub fn new(r: Rd, dict_bits: u32, size: u64) -> Self {
        let np = if dict_bits > 17 { 32 } else { 17 };
        Lzh {
            b: MsbIn::new(ByteIn::new(r)),
            win: Win::new(1 << dict_bits.max(16)),
            left: size,
            dict: 1 << dict_bits,
            pbits: if dict_bits <= 14 { 4 } else { 5 },
            np,
            block: 0,
            c: Huff::empty(),
            c1: None,
            t: Huff::empty(),
            t1: None,
            done: size == 0,
            err: None,
        }
    }
    fn read_tp(&mut self, num: usize, bits: u32, spec: usize) -> io::Result<()> {
        let n = self.b.get(bits)? as usize;
        self.t1 = None;
        if n == 0 {
            let s = self.b.get(bits)?;
            self.t1 = Some(s);
            return if (s as usize) < num { Ok(()) } else { Err(bad("LZH")) };
        }
        if n > num {
            return Err(bad("LZH"));
        }
        let mut l = [0u8; 40];
        let mut i = 0;
        while i < n {
            self.b.fill()?;
            let mut v = self.b.peek(3);
            self.b.drop(3);
            if v == 7 {
                while self.b.get(1)? == 1 {
                    v += 1;
                    if v > 16 {
                        return Err(bad("LZH"));
                    }
                }
            }
            l[i] = v as u8;
            i += 1;
            if i == spec {
                i += self.b.get(2)? as usize;
            }
        }
        self.t = Huff::new(&l[..num.max(i)], 16, 8, false, false)?;
        Ok(())
    }
    fn tables(&mut self) -> io::Result<()> {
        self.read_tp(19, 5, 3)?;
        let n = self.b.get(9)? as usize;
        self.c1 = None;
        if n == 0 {
            self.c1 = Some(self.b.get(9)?);
        } else {
            if n > 510 {
                return Err(bad("LZH"));
            }
            let mut l = [0u8; 510];
            let mut i = 0;
            while i < n {
                self.b.fill()?;
                let c = match self.t1 {
                    Some(c) => c,
                    None => self.t.msb(&mut self.b)?,
                };
                if c > 2 {
                    l[i] = c as u8 - 2;
                    i += 1;
                    continue;
                }
                i += match c {
                    0 => 1,
                    1 => self.b.get(4)? as usize + 3,
                    _ => self.b.get(9)? as usize + 20,
                };
                if i > n {
                    return Err(bad("LZH"));
                }
            }
            self.c = Huff::new(&l, 16, 10, false, false)?;
        }
        self.read_tp(self.np, self.pbits, usize::MAX)
    }
    fn fill(&mut self) -> io::Result<()> {
        self.left = self.left.checked_sub((self.win.pos - self.win.start) as u64).ok_or_else(|| bad("LZH"))?;
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if self.block == 0 {
                self.block = self.b.get(16)?;
                if self.block == 0 {
                    return Err(bad("LZH"));
                }
                self.tables()?;
            }
            self.block -= 1;
            self.b.fill()?;
            let s = match self.c1 {
                Some(s) => s,
                None => self.c.msb(&mut self.b)?,
            };
            if s < 256 {
                self.win.put(s as u8);
                self.left -= 1;
                continue;
            }
            let len = (s - 256 + 3) as u64;
            self.b.fill()?;
            let mut d = match self.t1 {
                Some(s) => s,
                None => self.t.msb(&mut self.b)?,
            };
            if d > 1 {
                d = (1 << (d - 1)) + self.b.get(d - 1)?;
            }
            if d as usize >= self.dict || len > self.left {
                return Err(bad("LZH"));
            }
            // LHA treats the window as initially full of spaces.
            let dist = d as usize + 1;
            if !self.win.has(dist) {
                return Err(bad("LZH"));
            }
            let at = self.win.pos;
            self.win.copy(dist, len as usize);
            self.left -= (self.win.pos - at) as u64;
        }
        Ok(())
    }
}
lz_read!(Lzh);

/// lh1: adaptive Huffman, 4 KB window.
pub struct Lh1 {
    b: MsbIn,
    win: Win,
    left: u64,
    freq: [u16; T1 + 1],
    prnt: [u16; T1 + N1],
    son: [u16; T1],
    done: bool,
    err: Option<io::Error>,
}
const N1: usize = 256 - 2 + 60;
const T1: usize = N1 * 2 - 1;
const ROOT1: usize = T1 - 1;
impl Lh1 {
    pub fn new(r: Rd, size: u64) -> Self {
        let mut s = Lh1 { b: MsbIn::new(ByteIn::new(r)), win: Win::new(1 << 16), left: size, freq: [0; T1 + 1], prnt: [0; T1 + N1], son: [0; T1], done: size == 0, err: None };
        s.win.buf.fill(b' ');
        s.win.full = true;
        for i in 0..N1 {
            s.freq[i] = 1;
            s.son[i] = (i + T1) as u16;
            s.prnt[i + T1] = i as u16;
        }
        let (mut i, mut j) = (0, N1);
        while j <= ROOT1 {
            s.freq[j] = s.freq[i] + s.freq[i + 1];
            s.son[j] = i as u16;
            s.prnt[i] = j as u16;
            s.prnt[i + 1] = j as u16;
            i += 2;
            j += 1;
        }
        s.freq[T1] = 0xffff;
        s.prnt[ROOT1] = 0;
        s
    }
    fn rebuild(&mut self) {
        let mut j = 0;
        for i in 0..T1 {
            if self.son[i] as usize >= T1 {
                self.freq[j] = (self.freq[i] + 1) / 2;
                self.son[j] = self.son[i];
                j += 1;
            }
        }
        let mut i = 0;
        for j in N1..T1 {
            let f = self.freq[i] + self.freq[i + 1];
            let mut k = j;
            while k > 0 && f < self.freq[k - 1] {
                k -= 1;
            }
            self.freq.copy_within(k..j, k + 1);
            self.freq[k] = f;
            self.son.copy_within(k..j, k + 1);
            self.son[k] = i as u16;
            i += 2;
        }
        for i in 0..T1 {
            let k = self.son[i] as usize;
            self.prnt[k] = i as u16;
            if k < T1 {
                self.prnt[k + 1] = i as u16;
            }
        }
    }
    fn update(&mut self, c: usize) {
        if self.freq[ROOT1] == 0x8000 {
            self.rebuild();
        }
        let mut c = self.prnt[c + T1] as usize;
        loop {
            self.freq[c] += 1;
            let k = self.freq[c];
            let mut l = c + 1;
            if k > self.freq[l] {
                while k > self.freq[l + 1] {
                    l += 1;
                }
                self.freq[c] = self.freq[l];
                self.freq[l] = k;
                let i = self.son[c] as usize;
                self.prnt[i] = l as u16;
                if i < T1 {
                    self.prnt[i + 1] = l as u16;
                }
                let j = self.son[l] as usize;
                self.son[l] = i as u16;
                self.prnt[j] = c as u16;
                if j < T1 {
                    self.prnt[j + 1] = c as u16;
                }
                self.son[c] = j as u16;
                c = l;
            }
            c = self.prnt[c] as usize;
            if c == 0 {
                return;
            }
        }
    }
    fn fill(&mut self) -> io::Result<()> {
        self.left -= (self.win.pos - self.win.start) as u64;
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let mut c = self.son[ROOT1] as usize;
            while c < T1 {
                c = self.son[c + self.b.get(1)? as usize] as usize;
            }
            c -= T1;
            self.update(c);
            if c < 256 {
                self.win.put(c as u8);
                self.left -= 1;
                continue;
            }
            // Six high bits of the position use a fixed prefix code.
            self.b.fill()?;
            let v = self.b.peek(8);
            let (hi, l) = match v {
                0..=0x1f => (0, 3),
                0x20..=0x4f => (1 + (v - 0x20) / 16, 4),
                0x50..=0x8f => (4 + (v - 0x50) / 8, 5),
                0x90..=0xbf => (12 + (v - 0x90) / 4, 6),
                0xc0..=0xef => (24 + (v - 0xc0) / 2, 7),
                _ => (48 + v - 0xf0, 8),
            };
            self.b.drop(l);
            let d = (hi << 6 | self.b.get(6)?) as usize + 1;
            let n = ((c - 256 + 3) as u64).min(self.left) as usize;
            let at = self.win.pos;
            self.win.copy(d, n);
            self.left -= (self.win.pos - at) as u64;
        }
        Ok(())
    }
}
lz_read!(Lh1);

/// ARJ method 4 ("fastest").
pub struct Arj4 {
    b: MsbIn,
    win: Win,
    left: u64,
    done: bool,
    err: Option<io::Error>,
}
impl Arj4 {
    pub fn new(r: Rd, size: u64) -> Self {
        Arj4 { b: MsbIn::new(ByteIn::new(r)), win: Win::new(1 << 16), left: size, done: size == 0, err: None }
    }
    fn var(&mut self, st: u32, end: u32) -> io::Result<u32> {
        // Unary width, then that many bits on top of a running base.
        let (mut w, mut base) = (st, 0);
        while w < end && self.b.get(1)? == 1 {
            base += 1 << w;
            w += 1;
        }
        Ok(base + self.b.get(w)?)
    }
    fn fill(&mut self) -> io::Result<()> {
        self.left -= (self.win.pos - self.win.start) as u64;
        while self.win.room() > 0 {
            if self.left == 0 {
                self.done = true;
                return Ok(());
            }
            if self.b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let l = self.var(0, 7)?;
            if l == 0 {
                let c = self.b.get(8)? as u8;
                self.win.put(c);
                self.left -= 1;
                continue;
            }
            let d = self.var(9, 13)? as usize + 1;
            let n = l as u64 + 2;
            if n > self.left || !self.win.has(d) {
                return Err(bad("ARJ"));
            }
            let at = self.win.pos;
            self.win.copy(d, n as usize);
            self.left -= (self.win.pos - at) as u64;
        }
        Ok(())
    }
}
lz_read!(Arj4);

/// LZO1X block.
pub fn lzo1x(b: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut o: Vec<u8> = Vec::with_capacity(max);
    let mut i = 0;
    let e = || Error::Data("LZO".into());
    let g = |i: &mut usize| -> Result<usize> {
        let v = *b.get(*i).ok_or_else(e)?;
        *i += 1;
        Ok(v as usize)
    };
    let long = |i: &mut usize, base: usize| -> Result<usize> {
        let mut n = 0;
        loop {
            let v = g(i)?;
            if v != 0 {
                return Ok(n + base + v);
            }
            n += 255;
            if n > max + 255 {
                return Err(e());
            }
        }
    };
    let lits = |o: &mut Vec<u8>, i: &mut usize, n: usize| -> Result<()> {
        o.extend_from_slice(b.get(*i..*i + n).ok_or_else(e)?);
        *i += n;
        if o.len() > max { Err(e()) } else { Ok(()) }
    };
    // `state`: literals copied by the last instruction (4 = a long run)
    let mut state = 0;
    if *b.first().ok_or_else(e)? > 17 {
        let n = g(&mut i)? - 17;
        lits(&mut o, &mut i, n)?;
        state = n.min(4);
    }
    loop {
        let t = g(&mut i)?;
        let (n, d, tail);
        if t >= 64 {
            n = (t >> 5) + 1;
            d = (g(&mut i)? << 3) + (t >> 2 & 7) + 1;
            tail = t & 3;
        } else if t >= 32 {
            n = if t & 31 == 0 { long(&mut i, 31)? } else { t & 31 } + 2;
            let v = g(&mut i)? | g(&mut i)? << 8;
            d = (v >> 2) + 1;
            tail = v & 3;
        } else if t >= 16 {
            n = if t & 7 == 0 { long(&mut i, 7)? } else { t & 7 } + 2;
            let v = g(&mut i)? | g(&mut i)? << 8;
            let x = (t & 8) << 11 | v >> 2;
            if x == 0 {
                return Ok(o);
            }
            d = x + 0x4000;
            tail = v & 3;
        } else if state == 0 {
            let k = if t == 0 { long(&mut i, 15)? } else { t } + 3;
            lits(&mut o, &mut i, k)?;
            state = 4;
            continue;
        } else {
            let v = g(&mut i)?;
            n = if state == 4 { 3 } else { 2 };
            d = (v << 2) + (t >> 2) + 1 + if state == 4 { 2048 } else { 0 };
            tail = t & 3;
        }
        if d > o.len() || o.len() + n > max {
            return Err(e());
        }
        for _ in 0..n {
            o.push(o[o.len() - d]);
        }
        lits(&mut o, &mut i, tail)?;
        state = tail;
    }
}
/// LZ4 block.
pub fn lz4(b: &[u8], max: usize) -> Result<Vec<u8>> {
    let mut o: Vec<u8> = Vec::with_capacity(max);
    lz4_into(b, max, &mut o)?;
    Ok(o)
}
/// Appends to `o`, whose contents serve as history.
pub fn lz4_into(b: &[u8], max: usize, o: &mut Vec<u8>) -> Result<()> {
    let e = || Error::Data("LZ4".into());
    let lim = o.len() + max;
    let mut i = 0;
    while i < b.len() {
        let t = b[i];
        i += 1;
        let ext = |i: &mut usize, n: usize| -> Result<usize> {
            let mut n = n;
            if n == 15 {
                loop {
                    let v = *b.get(*i).ok_or_else(e)?;
                    *i += 1;
                    n += v as usize;
                    if v != 255 {
                        break;
                    }
                }
            }
            Ok(n)
        };
        let n = ext(&mut i, (t >> 4) as usize)?;
        o.extend_from_slice(b.get(i..i.saturating_add(n)).ok_or_else(e)?);
        i += n;
        if o.len() > lim {
            return Err(e());
        }
        if i >= b.len() {
            break;
        }
        let d = le16(b, i) as usize;
        i += 2;
        let n = ext(&mut i, (t & 15) as usize)? + 4;
        if d == 0 || d > o.len() || o.len() + n > lim {
            return Err(e());
        }
        for _ in 0..n {
            o.push(o[o.len() - d]);
        }
    }
    Ok(())
}
/// Apple Data Compression, from old disk images.
pub fn adc(b: &[u8], max: usize) -> Result<Vec<u8>> {
    let e = || Error::Data("ADC".into());
    let mut o: Vec<u8> = Vec::with_capacity(max);
    let mut i = 0;
    while i < b.len() && o.len() < max {
        let c = b[i] as usize;
        i += 1;
        if c & 0x80 != 0 {
            let n = (c & 0x7f) + 1;
            o.extend_from_slice(b.get(i..i + n).ok_or_else(e)?);
            i += n;
            continue;
        }
        let (n, d) = if c & 0x40 != 0 {
            i += 2;
            ((c & 0x3f) + 4, be16(b, i - 2) as usize)
        } else {
            i += 1;
            ((c >> 2 & 15) + 3, (c & 3) << 8 | *b.get(i - 1).ok_or_else(e)? as usize)
        };
        if d + 1 > o.len() {
            return Err(e());
        }
        for _ in 0..n {
            o.push(o[o.len() - d - 1]);
        }
    }
    Ok(o)
}
