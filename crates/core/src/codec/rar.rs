//! RAR decompression (versions 1.5, 2, 3, 5 and 7).
//!
//! This follows 7-Zip's decoders, which carry the "unRAR restriction": the
//! code may be used to decompress RAR archives but not to develop a RAR
//! compatible compressor. The restriction applies to this file too.
use super::bits::*;
use super::ppmd::{Model, RangeDec, RcSub};
use crate::error::*;
use crate::io::*;
use std::collections::VecDeque;
use std::io::{self, Read};

#[path = "rar1.rs"]
mod rar1;

#[derive(Clone)]
enum Kind {
    Delta(u32),
    E8(bool),
    Arm,
    Itanium,
    Rgb(u32, u32),
    Audio(u32),
}
#[derive(Clone)]
struct Filter {
    start: u64,
    len: usize,
    kind: Kind,
}
/// Sliding window plus the filter stage behind it.
struct Flow {
    win: Vec<u8>,
    /// Size `win` may reach, and the place of `pos` in it.
    dict: usize,
    at: usize,
    pos: u64,
    written: u64,
    file_start: u64,
    filters: VecDeque<Filter>,
    cur: Vec<u8>,
    out: Vec<u8>,
    /// RAR 5 E8 filter wraps at 16 MB, RAR 3 does not.
    v5: bool,
}
impl Flow {
    fn new() -> Self {
        Flow { win: vec![], dict: 0, at: 0, pos: 0, written: 0, file_start: 0, filters: VecDeque::new(), cur: vec![], out: vec![], v5: false }
    }
    fn start(&mut self, size: usize, solid: bool) {
        if !solid || self.dict < size {
            // Old contents need no clearing: distances beyond `pos` are
            // rejected. A buffer larger than the new dictionary must go.
            self.pos = 0;
            self.at = 0;
            self.dict = size;
            if self.win.len() > size {
                self.win = vec![];
            }
        }
        self.file_start = self.pos;
        self.written = self.pos;
        self.filters.clear();
        self.cur.clear();
        self.out.clear();
    }
    /// The window grows with the data up to the dictionary size, so that a
    /// tiny archive cannot demand gigabytes. Until it has reached that size
    /// it never wraps, and growing keeps all positions.
    fn grow(&mut self) -> io::Result<()> {
        let need = self.pos + (1 << 18) + (1 << 14);
        if self.win.len() < self.dict && need > self.win.len() as u64 {
            let n = need.saturating_add(need / 2).max(1 << 20).min(self.dict as u64);
            crate::util::check_mem(n)?;
            self.win.try_reserve_exact(n as usize - self.win.len()).map_err(|_| Error::Msg("Not enough memory".into()))?;
            self.win.resize(n as usize, 0);
        }
        Ok(())
    }
    #[inline]
    fn put(&mut self, b: u8) {
        self.win[self.at] = b;
        self.at += 1;
        if self.at == self.win.len() {
            self.at = 0;
        }
        self.pos += 1;
    }
    #[inline]
    fn copy(&mut self, dist: u64, len: usize) -> bool {
        if dist == 0 || dist > self.pos || dist > self.win.len() as u64 {
            return false;
        }
        let n = self.win.len();
        let mut d = self.at;
        let mut s = if dist as usize > d { d + n - dist as usize } else { d - dist as usize };
        self.pos += len as u64;
        self.at = (d + len) % n;
        if d + len <= n && s + len <= n {
            if dist as usize >= len {
                self.win.copy_within(s..s + len, d);
            } else {
                for i in 0..len {
                    self.win[d + i] = self.win[s + i];
                }
            }
            return true;
        }
        for _ in 0..len {
            self.win[d] = self.win[s];
            d += 1;
            s += 1;
            if d == n {
                d = 0;
            }
            if s == n {
                s = 0;
            }
        }
        true
    }
    /// Must be called before unwritten data could be overwritten.
    fn full(&self) -> bool {
        self.pos - self.written >= (self.win.len() as u64 - 5000).min(1 << 18)
    }
    fn take(&mut self, n: usize, to_cur: bool) {
        let w = self.win.len() as u64;
        let mut left = n;
        while left > 0 {
            let a = (self.written % w) as usize;
            let k = left.min(self.win.len() - a);
            let t = if to_cur { &mut self.cur } else { &mut self.out };
            t.extend_from_slice(&self.win[a..a + k]);
            self.written += k as u64;
            left -= k;
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        while self.written < self.pos {
            let avail = (self.pos - self.written) as usize;
            let Some(f) = self.filters.front() else {
                self.take(avail, false);
                break;
            };
            if self.cur.is_empty() && f.start > self.written {
                let n = avail.min((f.start - self.written) as usize);
                self.take(n, false);
                continue;
            }
            let (st, len) = (f.start, f.len);
            let n = avail.min(len - self.cur.len());
            self.take(n, true);
            if self.cur.len() < len {
                break;
            }
            let mut b = std::mem::take(&mut self.cur);
            // RAR 3 may stack filters on one block.
            while self.filters.front().map_or(false, |f| f.start == st && f.len == b.len()) {
                let f = self.filters.pop_front().unwrap();
                let off = st - self.file_start;
                b = apply(&f.kind, b, off as u32, self.v5)?;
            }
            self.out.extend(b);
        }
        Ok(())
    }
}
fn apply(k: &Kind, mut b: Vec<u8>, off: u32, v5: bool) -> io::Result<Vec<u8>> {
    let n = b.len();
    match *k {
        Kind::Delta(ch) => {
            let ch = ch as usize;
            let mut o = vec![0; n];
            let mut s = 0;
            for c in 0..ch {
                let mut p = 0u8;
                for d in (c..n).step_by(ch) {
                    p = p.wrapping_sub(b[s]);
                    s += 1;
                    o[d] = p;
                }
            }
            return Ok(o);
        }
        Kind::E8(e9) => {
            const FS: u32 = 1 << 24;
            let mask = if e9 { 0xfe } else { 0xff };
            let mut i = 0;
            while i + 4 < n {
                i += 1;
                if b[i - 1] & mask != 0xe8 {
                    continue;
                }
                let mut o = off.wrapping_add(i as u32);
                if v5 {
                    o &= FS - 1;
                }
                let a = le32(&b, i);
                let r = if a < FS {
                    a.wrapping_sub(o)
                } else if a & 0x80000000 != 0 && a.wrapping_add(o) & 0x80000000 == 0 {
                    a.wrapping_add(FS)
                } else {
                    i += 4;
                    continue;
                };
                b[i..i + 4].copy_from_slice(&r.to_le_bytes());
                i += 4;
            }
        }
        Kind::Arm => {
            for i in (0..n & !3).step_by(4) {
                if b[i + 3] == 0xeb {
                    let v = le32(&b, i).wrapping_sub(off.wrapping_add(i as u32) >> 2) & 0xffffff | 0xeb000000;
                    b[i..i + 4].copy_from_slice(&v.to_le_bytes());
                }
            }
        }
        Kind::Itanium => {
            if n > 21 {
                let mut fo = off >> 4;
                for i in (0..(n - 21 + 15) >> 4).map(|x| x * 16) {
                    let m = 0x334B0000u32 >> (b[i] & 0x1e) & 3;
                    if m != 0 {
                        for m in m + 1..=4 {
                            let p = i + m as usize * 5 - 8;
                            if b[p + 3] >> m & 15 == 5 {
                                let raw = le32(&b, p);
                                let v = (raw >> m).wrapping_sub(fo) & 0xfffff;
                                let r = raw & !(0xfffffu32 << m) | v << m;
                                b[p..p + 4].copy_from_slice(&r.to_le_bytes());
                            }
                        }
                    }
                    fo = fo.wrapping_add(1);
                }
            }
        }
        Kind::Rgb(w, r) => {
            let w = w as usize;
            let mut o = vec![0u8; n];
            let mut s = 0;
            for c in 0..3 {
                let mut prev = 0i32;
                for i in (c..n).step_by(3) {
                    let mut p = prev;
                    if i >= w {
                        let ul = o[i - w] as i32;
                        let u = o[i - w + 3] as i32;
                        p = prev + u - ul;
                        let (pa, pb, pc) = ((p - prev).abs(), (p - u).abs(), (p - ul).abs());
                        p = if pa <= pb && pa <= pc { prev } else if pb <= pc { u } else { ul };
                    }
                    o[i] = (p as u8).wrapping_sub(b[s]);
                    s += 1;
                    prev = o[i] as i32;
                }
            }
            for i in (r as usize..n.saturating_sub(2)).step_by(3) {
                let g = o[i + 1];
                o[i] = o[i].wrapping_add(g);
                o[i + 2] = o[i + 2].wrapping_add(g);
            }
            return Ok(o);
        }
        Kind::Audio(ch) => {
            let ch = ch as usize;
            let mut o = vec![0u8; n];
            let mut s = 0;
            for c in 0..ch {
                let (mut pb, mut pd) = (0i32, 0i32);
                let mut dif = [0u32; 7];
                let (mut d1, mut d2) = (0i32, 0i32);
                let mut k = [0i32; 3];
                for (cnt, i) in (c..n).step_by(ch).enumerate() {
                    let d3 = d2;
                    d2 = pd - d1;
                    d1 = pd;
                    let p = (8 * pb + k[0] * d1 + k[1] * d2 + k[2] * d3) >> 3 & 0xff;
                    let cb = b[s];
                    s += 1;
                    let v = (p - cb as i32) as u8;
                    o[i] = v;
                    pd = (v as i32 - pb) as i8 as i32;
                    pb = v as i32;
                    let d = (cb as i8 as i32) << 3;
                    for (x, y) in dif.iter_mut().zip([d, d - d1, d + d1, d - d2, d + d2, d - d3, d + d3]) {
                        *x = x.wrapping_add(y.unsigned_abs());
                    }
                    if cnt & 31 == 0 {
                        adjust(&mut dif, &mut k);
                    }
                }
            }
            return Ok(o);
        }
    }
    Ok(b)
}
/// Nudge the predictor weight whose neighbour did best.
fn adjust(dif: &mut [u32], k: &mut [i32]) {
    let mut m = 0;
    for j in 1..dif.len() {
        if dif[j] < dif[m] {
            m = j;
        }
    }
    dif.fill(0);
    if m > 0 {
        let x = &mut k[(m - 1) / 2];
        if m % 2 == 1 {
            if *x >= -16 {
                *x -= 1;
            }
        } else if *x < 16 {
            *x += 1;
        }
    }
}

const LEN2: [(u32, u32); 8] = [(0, 2), (4, 2), (8, 3), (16, 4), (32, 5), (64, 6), (128, 6), (192, 6)];

/// State kept between the files of a solid archive.
pub struct Rar {
    f: Flow,
    b: MsbIn,
    main: Huff,
    dist: Huff,
    align: Huff,
    len: Huff,
    reps: [u64; 4],
    last_len: usize,
    tables: bool,
    done: bool,
    size: u64,
    given: u64,
    // RAR 2
    lens2: Vec<u8>,
    rep_ptr: usize,
    audio: bool,
    mm: Vec<Huff>,
    chan: usize,
    aud: Vec<Aud>,
    delta: i32,
    // RAR 3
    lens3: Vec<u8>,
    prev_align: u32,
    align_count: u32,
    ppm_on: bool,
    ppm: Option<Box<Model<false>>>,
    rc: (u32, u32, u32),
    esc: u8,
    progs: Vec<Prog>,
    last_prog: usize,
    // RAR 5
    block_end: u64,
    last_block: bool,
    use_align: bool,
    old: Box<rar1::Rar1>,
    ver: Ver,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ver {
    V1,
    V2,
    V3,
    V5,
    V7,
}
#[derive(Clone)]
struct Prog {
    kind: u8,
    len: u32,
    count: u32,
}
#[derive(Default, Clone)]
struct Aud {
    k: [i32; 5],
    d: [i32; 4],
    last_delta: i32,
    dif: [u32; 11],
    count: u32,
    last: u8,
}
fn bits_at(b: &MsbIn) -> u64 {
    b.inp.consumed() * 8 - b.n as u64
}

impl Default for Rar {
    fn default() -> Self {
        Self::new()
    }
}
impl Rar {
    pub fn new() -> Self {
        let h = Huff::empty;
        Rar {
            f: Flow::new(),
            b: MsbIn::new(ByteIn::new(Box::new(io::empty()))),
            main: h(),
            dist: h(),
            align: h(),
            len: h(),
            reps: [0; 4],
            last_len: 0,
            tables: false,
            done: false,
            size: 0,
            given: 0,
            lens2: vec![0; 298 * 4 + 1000],
            rep_ptr: 0,
            audio: false,
            mm: vec![],
            chan: 0,
            aud: vec![],
            delta: 0,
            lens3: vec![0; 404],
            prev_align: 0,
            align_count: 0,
            ppm_on: false,
            ppm: None,
            rc: (0, 0, 0),
            esc: 2,
            progs: vec![],
            last_prog: 0,
            block_end: 0,
            last_block: false,
            use_align: false,
            ver: Ver::V5,
            old: Box::new(rar1::Rar1::new()),
        }
    }
    /// Begin the next file. `dict` is the window size.
    pub fn start(&mut self, inp: Rd, size: u64, dict: u64, solid: bool, ver: Ver) -> Result<()> {
        let dict = match ver {
            Ver::V1 => 1 << 16,
            Ver::V2 => 1 << 20,
            Ver::V3 => 1 << 22,
            _ => dict.max(1 << 18),
        };
        if usize::try_from(dict).is_err() {
            return unsup(format!("RAR dictionary of {} GB", dict >> 30));
        }
        let solid = solid && self.f.pos > 0 && self.ver == ver;
        self.f.start(dict as usize, solid);
        self.f.v5 = matches!(ver, Ver::V5 | Ver::V7);
        self.b = MsbIn::new(ByteIn::new(inp));
        self.ver = ver;
        self.size = size;
        self.given = 0;
        self.done = size == 0 && !matches!(ver, Ver::V3);
        self.last_block = false;
        self.block_end = 0;
        if !solid {
            self.reps = [0; 4];
            self.last_len = 0;
            self.tables = false;
            self.lens2.fill(0);
            self.lens3.fill(0);
            self.rep_ptr = 0;
            self.chan = 0;
            self.delta = 0;
            self.aud = vec![Aud::default(); 4];
            self.ppm_on = false;
            self.esc = 2;
            self.progs.clear();
            self.last_prog = 0;
            *self.old = rar1::Rar1::new();
        }
        self.old.file();
        let r: io::Result<()> = match ver {
            Ver::V2 if !solid && size > 0 => self.tables2(),
            Ver::V3 if !solid || !self.tables => self.tables3().map(|go| self.done = !go),
            _ => Ok(()),
        };
        Ok(r?)
    }
    fn eof(&self) -> io::Result<()> {
        if self.b.overrun() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
    fn step(&mut self) -> io::Result<()> {
        match self.ver {
            Ver::V1 => self.lz1()?,
            Ver::V2 => self.lz2()?,
            Ver::V3 => {
                if self.ppm_on {
                    self.ppm3()?
                } else {
                    self.lz3()?
                }
            }
            _ => self.lz5()?,
        }
        self.f.flush()
    }
    fn slot_len(&mut self, s: u32) -> io::Result<usize> {
        if s < 8 {
            return Ok(s as usize);
        }
        let n = (s >> 2) - 1;
        Ok((((4 | s & 3) << n) + self.b.get(n)?) as usize)
    }

    // ------------------------------------------------------------- RAR 2
    fn tables2(&mut self) -> io::Result<()> {
        self.audio = self.b.get(1)? == 1;
        if self.b.get(1)? == 0 {
            self.lens2.fill(0);
        }
        let n = if self.audio {
            let c = self.b.get(2)? as usize + 1;
            self.mm.clear();
            if self.chan >= c {
                self.chan = 0;
            }
            self.mm.resize_with(c, Huff::empty);
            c * 257
        } else {
            298 + 48 + 28
        };
        let mut l = [0u8; 19];
        for x in &mut l {
            *x = self.b.get(4)? as u8;
        }
        let h = Huff::new(&l, 15, 8, false, false)?;
        let mut v = vec![0u8; self.lens2.len()];
        let mut i = 0;
        while i < n {
            self.b.fill()?;
            let s = h.msb(&mut self.b)?;
            if s < 16 {
                v[i] = (s as u8 + self.lens2[i]) & 15;
                i += 1;
                continue;
            }
            let (x, k) = match s {
                16 if i == 0 => return Err(bad("RAR")),
                16 => (v[i - 1], self.b.get(2)? + 3),
                17 => (0, self.b.get(3)? + 3),
                _ => (0, self.b.get(7)? + 11),
            };
            let e = (i + k as usize).min(n);
            v[i..e].fill(x);
            i = e;
        }
        self.eof()?;
        if self.audio {
            for (i, m) in self.mm.iter_mut().enumerate() {
                *m = Huff::new(&v[i * 257..i * 257 + 257], 15, 9, false, false)?;
            }
        } else {
            self.main = Huff::new(&v[..298], 15, 10, false, false)?;
            self.dist = Huff::new(&v[298..346], 15, 9, false, false)?;
            self.len = Huff::new(&v[346..374], 15, 9, false, false)?;
        }
        self.lens2 = v;
        self.tables = true;
        Ok(())
    }
    fn lz2(&mut self) -> io::Result<()> {
        if !self.tables {
            return Err(bad("RAR"));
        }
        let end = self.f.file_start + self.size;
        self.f.grow()?;
        while !self.f.full() {
            if self.f.pos >= end {
                self.done = true;
                // New tables may follow for the next solid file.
                // Less than 7 bytes cannot hold them and are padding.
                let _ = self.b.inp.ensure(8);
                if (self.b.inp.end.saturating_sub(self.b.inp.pos)) * 8 + self.b.n as usize >= 56 {
                    self.b.fill()?;
                    if self.audio {
                        if self.mm[self.chan].msb(&mut self.b)? == 256 {
                            self.tables2()?;
                        }
                    } else if self.main.msb(&mut self.b)? == 269 {
                        self.tables2()?;
                    }
                }
                return Ok(());
            }
            self.eof()?;
            self.b.fill()?;
            if self.audio {
                let s = self.mm[self.chan].msb(&mut self.b)?;
                if s == 256 {
                    self.tables2()?;
                    continue;
                }
                let v = self.audio2(s as u8);
                self.f.put(v);
                self.chan += 1;
                if self.chan == self.mm.len() {
                    self.chan = 0;
                }
                continue;
            }
            let s = self.main.msb(&mut self.b)?;
            let (dist, mut len);
            match s {
                0..=255 => {
                    self.f.put(s as u8);
                    continue;
                }
                256 => {
                    len = self.last_len;
                    dist = self.reps[(self.rep_ptr + 3) & 3];
                }
                257..=260 => {
                    dist = self.reps[(self.rep_ptr + 4 - (s as usize - 256)) & 3];
                    let l = self.len.msb(&mut self.b)?;
                    len = self.slot_len(l)? + 2;
                    if dist >= 0x101 {
                        len += 1 + (dist >= 0x2000) as usize + (dist >= 0x40000) as usize;
                    }
                }
                261..=268 => {
                    let (a, n) = LEN2[s as usize - 261];
                    dist = (a + self.b.get(n)?) as u64 + 1;
                    len = 2;
                }
                269 => {
                    self.tables2()?;
                    continue;
                }
                _ => {
                    len = self.slot_len(s - 270)? + 3;
                    self.b.fill()?;
                    let d = self.dist.msb(&mut self.b)? as usize;
                    let (base, n) = dist3(d);
                    dist = (base + self.b.get(n)?) as u64 + 1;
                    len += (dist >= 0x2000) as usize + (dist >= 0x40000) as usize;
                }
            }
            self.reps[self.rep_ptr & 3] = dist;
            self.rep_ptr += 1;
            self.last_len = len;
            if !self.f.copy(dist, len) {
                return Err(bad("RAR"));
            }
        }
        Ok(())
    }
    fn audio2(&mut self, x: u8) -> u8 {
        let a = &mut self.aud[self.chan];
        a.d[3] = a.d[2];
        a.d[2] = a.d[1];
        a.d[1] = a.last_delta - a.d[0];
        a.d[0] = a.last_delta;
        let p = (8 * a.last as i32 + a.k[0] * a.d[0] + a.k[1] * a.d[1] + a.k[2] * a.d[2] + a.k[3] * a.d[3] + a.k[4] * self.delta) >> 3;
        let v = (p as u8).wrapping_sub(x);
        let i = (x as i8 as i32) << 3;
        a.dif[0] += i.unsigned_abs();
        for (j, d) in a.d.iter().chain([&self.delta]).enumerate() {
            a.dif[1 + j * 2] += (i - d).unsigned_abs();
            a.dif[2 + j * 2] += (i + d).unsigned_abs();
        }
        a.last_delta = v.wrapping_sub(a.last) as i8 as i32;
        self.delta = a.last_delta;
        a.last = v;
        a.count += 1;
        if a.count & 31 == 0 {
            adjust(&mut a.dif, &mut a.k);
        }
        v
    }

    // ------------------------------------------------------------- RAR 3
    /// False when the stream says it ends here.
    fn tables3(&mut self) -> io::Result<bool> {
        let k = self.b.n & 7;
        self.b.drop(k);
        self.tables = false;
        if self.b.get(1)? == 1 {
            self.ppm_on = true;
            let o = self.b.get(7)?;
            let reset = o & 0x20 != 0;
            let mb = if reset { self.b.get(8)? } else { 0 };
            if o & 0x40 != 0 {
                self.esc = self.b.get(8)? as u8;
            }
            let mut rd = || self.b.get(8).map(|x| x as u8);
            let mut rc = RcSub { next: &mut rd, range: 0, code: 0, low: 0, bot: 1 << 15 };
            rc.init()?;
            self.rc = (rc.range, rc.code, rc.low);
            if reset {
                let mut o = (o & 0x1f) + 1;
                if o > 16 {
                    o = 16 + (o - 16) * 3;
                }
                self.ppm = Some(Box::new(Model::new((mb + 1) << 20, o, 0)?));
            } else if self.ppm.is_none() {
                return Err(bad("RAR PPMd"));
            }
            return Ok(true);
        }
        self.ppm_on = false;
        self.prev_align = 0;
        self.align_count = 0;
        if self.b.get(1)? == 0 {
            self.lens3.fill(0);
        }
        let l = self.level_lens()?;
        let h = Huff::new(&l, 15, 8, false, false)?;
        let mut v = std::mem::take(&mut self.lens3);
        v.resize(404, 0);
        let r = self.read_lens(&h, &mut v, true);
        self.lens3 = v;
        r?;
        self.eof()?;
        let v = &self.lens3;
        self.main = Huff::new(&v[..299], 15, 10, false, false)?;
        self.dist = Huff::new(&v[299..359], 15, 9, false, false)?;
        self.align = Huff::new(&v[359..376], 15, 8, false, false)?;
        self.len = Huff::new(&v[376..404], 15, 9, false, false)?;
        self.tables = true;
        Ok(true)
    }
    fn level_lens(&mut self) -> io::Result<[u8; 20]> {
        let mut l = [0u8; 20];
        let mut i = 0;
        while i < 20 {
            let n = self.b.get(4)?;
            if n == 15 {
                let z = self.b.get(4)? as usize;
                if z != 0 {
                    i += z + 2;
                    continue;
                }
            }
            l[i] = n as u8;
            i += 1;
        }
        Ok(l)
    }
    fn read_lens(&mut self, h: &Huff, v: &mut [u8], add: bool) -> io::Result<()> {
        let mut i = 0;
        while i < v.len() {
            self.b.fill()?;
            let s = h.msb(&mut self.b)?;
            if s < 16 {
                v[i] = if add { (s as u8 + v[i]) & 15 } else { s as u8 };
                i += 1;
                continue;
            }
            let n = if s & 1 == 1 { self.b.get(7)? + 11 } else { self.b.get(3)? + 3 } as usize;
            let x = if s < 18 {
                if i == 0 {
                    return Err(bad("RAR"));
                }
                v[i - 1]
            } else {
                0
            };
            let e = (i + n).min(v.len());
            v[i..e].fill(x);
            i = e;
        }
        Ok(())
    }
    fn lz3(&mut self) -> io::Result<()> {
        if !self.tables {
            return Err(bad("RAR"));
        }
        self.f.grow()?;
        while !self.f.full() {
            if self.f.pos - self.f.file_start > self.size {
                self.done = true;
                return Ok(());
            }
            self.eof()?;
            self.b.fill()?;
            let s = self.main.msb(&mut self.b)?;
            match s {
                0..=255 => {
                    self.f.put(s as u8);
                    continue;
                }
                256 => {
                    if self.b.get(1)? == 0 {
                        // End of file; the flag says whether tables survive.
                        self.tables = self.b.get(1)? == 0;
                        self.done = true;
                        return Ok(());
                    }
                    self.done = !self.tables3()?;
                    return Ok(());
                }
                257 => {
                    let fb = self.b.get(8)?;
                    let mut n = (fb & 7) + 1;
                    if n == 7 {
                        n = self.b.get(8)? + 7;
                    } else if n == 8 {
                        n = self.b.get(16)?;
                    }
                    let mut v = Vec::with_capacity(n as usize);
                    for _ in 0..n {
                        v.push(self.b.get(8)? as u8);
                    }
                    self.eof()?;
                    self.vm_code(fb, v)?;
                    continue;
                }
                258 => {
                    if self.last_len == 0 {
                        return Err(bad("RAR"));
                    }
                }
                259..=262 => {
                    let i = s as usize - 259;
                    self.reps[..=i].rotate_right(1);
                    let l = self.len.msb(&mut self.b)?;
                    self.last_len = self.slot_len(l)? + 2;
                }
                263..=270 => {
                    let (a, n) = LEN2[s as usize - 263];
                    let d = (a + self.b.get(n)?) as u64 + 1;
                    self.reps.rotate_right(1);
                    self.reps[0] = d;
                    self.last_len = 2;
                }
                _ => {
                    let mut len = self.slot_len(s - 271)? + 3;
                    self.b.fill()?;
                    let d = self.dist.msb(&mut self.b)? as usize;
                    let (mut base, n) = dist3(d);
                    if d >= 10 {
                        if n > 4 {
                            base += self.b.get(n - 4)? << 4;
                        }
                        if self.align_count > 0 {
                            self.align_count -= 1;
                            base += self.prev_align;
                        } else {
                            self.b.fill()?;
                            let a = self.align.msb(&mut self.b)?;
                            if a < 16 {
                                self.prev_align = a;
                            } else {
                                self.align_count = 15;
                            }
                            base += self.prev_align;
                        }
                    } else {
                        base += self.b.get(n)?;
                    }
                    let d = base as u64 + 1;
                    len += (d >= 0x2000) as usize + (d >= 0x40000) as usize;
                    self.reps.rotate_right(1);
                    self.reps[0] = d;
                    self.last_len = len;
                }
            }
            if !self.f.copy(self.reps[0], self.last_len) {
                return Err(bad("RAR"));
            }
        }
        Ok(())
    }
    fn ppm_sym(&mut self) -> io::Result<u8> {
        let b = &mut self.b;
        let mut rd = || b.get(8).map(|x| x as u8);
        let mut rc = RcSub { next: &mut rd, range: self.rc.0, code: self.rc.1, low: self.rc.2, bot: 1 << 15 };
        let r = self.ppm.as_mut().ok_or_else(|| bad("RAR PPMd"))?.decode(&mut rc);
        self.rc = (rc.range, rc.code, rc.low);
        if !matches!(r, Ok(Some(_))) {
            // The model is unusable after an error, also for later files.
            self.ppm = None;
        }
        r?.ok_or_else(|| bad("RAR PPMd"))
    }
    fn ppm3(&mut self) -> io::Result<()> {
        self.f.grow()?;
        while !self.f.full() {
            if self.f.pos - self.f.file_start > self.size {
                self.done = true;
                return Ok(());
            }
            // The range coder reads up to four bytes ahead.
            if self.b.inp.pos > self.b.inp.end + 12 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            let c = self.ppm_sym()?;
            if c != self.esc {
                self.f.put(c);
                continue;
            }
            match self.ppm_sym()? {
                0 => {
                    self.done = !self.tables3()?;
                    return Ok(());
                }
                2 => {
                    self.done = true;
                    self.tables = false;
                    return Ok(());
                }
                3 => {
                    let fb = self.ppm_sym()? as u32;
                    let mut n = (fb & 7) + 1;
                    if n == 7 {
                        n = self.ppm_sym()? as u32 + 7;
                    } else if n == 8 {
                        n = (self.ppm_sym()? as u32) << 8;
                        n += self.ppm_sym()? as u32;
                    }
                    let mut v = Vec::new();
                    for _ in 0..n {
                        v.push(self.ppm_sym()?);
                    }
                    self.vm_code(fb, v)?;
                }
                4 => {
                    let mut d = 0u64;
                    for _ in 0..3 {
                        d = d << 8 | self.ppm_sym()? as u64;
                    }
                    let n = self.ppm_sym()? as usize + 32;
                    if !self.f.copy(d + 2, n) {
                        return Err(bad("RAR"));
                    }
                }
                5 => {
                    let n = self.ppm_sym()? as usize + 4;
                    if !self.f.copy(1, n) {
                        return Err(bad("RAR"));
                    }
                }
                _ => self.f.put(c),
            }
        }
        Ok(())
    }
    /// RAR 3 filters are programs for a small virtual machine. Real archives
    /// only contain the handful of stock programs, recognised by checksum.
    fn vm_code(&mut self, fb: u32, v: Vec<u8>) -> io::Result<()> {
        let mut b = MsbIn::new(ByteIn::new(Box::new(io::Cursor::new(v))));
        fn num(b: &mut MsbIn) -> io::Result<u32> {
            Ok(match b.get(2)? {
                0 => b.get(4)?,
                1 => {
                    let v = b.get(8)?;
                    if v >= 16 { v } else { 0xffffff00 | v << 4 | b.get(4)? }
                }
                2 => b.get(16)?,
                _ => b.get(16)? << 16 | b.get(16)?,
            })
        }
        let mut i = self.last_prog;
        if fb & 0x80 != 0 {
            i = num(&mut b)? as usize;
            if i == 0 {
                self.progs.clear();
                self.f.filters.clear();
            } else {
                i -= 1;
            }
        }
        if i > self.progs.len() || i > 8192 {
            return Err(bad("RAR filter"));
        }
        self.last_prog = i;
        let fresh = i == self.progs.len();
        if fresh {
            self.progs.push(Prog { kind: 255, len: 0, count: 0 });
        } else {
            self.progs[i].count += 1;
        }
        let mut st = num(&mut b)?;
        if fb & 0x40 != 0 {
            st = st.wrapping_add(258);
        }
        if fb & 0x20 != 0 {
            self.progs[i].len = num(&mut b)?;
        }
        let len = self.progs[i].len as usize;
        let mut r = [0u32; 7];
        r[4] = len as u32;
        if fb & 0x10 != 0 {
            let m = b.get(7)?;
            for (k, x) in r.iter_mut().enumerate() {
                if m >> k & 1 == 1 {
                    *x = num(&mut b)?;
                }
            }
        }
        if fresh {
            let n = num(&mut b)?;
            if n == 0 || n >= 0x10000 {
                return Err(bad("RAR filter"));
            }
            let mut c = Vec::with_capacity(n as usize);
            for _ in 0..n {
                c.push(b.get(8)? as u8);
            }
            self.progs[i].kind = match (n, crc32fast::hash(&c)) {
                (53, 0xad576887) => 0,
                (57, 0x3cd7e57e) => 1,
                (120, 0x3769893f) => 2,
                (29, 0x0e06077d) => 3,
                (149, 0x1c2c5dc8) => 4,
                (216, 0xbc85e701) => 5,
                _ => 254,
            };
        }
        if b.overrun() {
            return Err(bad("RAR filter"));
        }
        if len == 0 {
            return Ok(());
        }
        let max = 0x3c000;
        let kind = match self.progs[i].kind {
            0 => Kind::E8(false),
            1 => Kind::E8(true),
            2 => Kind::Itanium,
            3 if (1..=1024).contains(&r[0]) && len < max / 2 => Kind::Delta(r[0]),
            4 if r[0] >= 3 && r[0] as usize - 3 <= len && r[1] <= 2 && len < max / 2 => Kind::Rgb(r[0], r[1]),
            5 if (1..=128).contains(&r[0]) && len < max / 2 => Kind::Audio(r[0]),
            254 => return Err(Error::Unsupported("custom RAR filter".into()).into()),
            _ => return Err(bad("RAR filter")),
        };
        if len >= max {
            return Err(bad("RAR filter"));
        }
        let start = self.f.pos + st as u64;
        if self.f.filters.back().map_or(false, |f| start < f.start) || self.f.filters.len() > 8192 {
            return Err(bad("RAR filter"));
        }
        self.f.filters.push_back(Filter { start, len, kind });
        Ok(())
    }

    // ------------------------------------------------------------- RAR 5
    fn block5(&mut self) -> io::Result<()> {
        self.b.align()?;
        let fl = self.b.inp.byte()? as u32;
        let chk = self.b.inp.byte()? as u32;
        let n = fl >> 3 & 3;
        if n == 3 {
            return Err(bad("RAR"));
        }
        let mut size = 0u32;
        let mut x = fl ^ chk;
        for i in 0..=n {
            let v = self.b.inp.byte()? as u32;
            x ^= v;
            size |= v << (8 * i);
        }
        if x != 0x5a {
            return Err(bad("RAR block header"));
        }
        self.last_block = fl & 0x40 != 0;
        self.block_end = (self.b.inp.consumed() * 8 + (size as u64 * 8)).saturating_sub(8) + (fl as u64 & 7) + 1;
        if size == 0 {
            self.block_end = self.b.inp.consumed() * 8;
        }
        if fl & 0x80 == 0 {
            if !self.tables && size > 0 {
                return Err(bad("RAR"));
            }
            return Ok(());
        }
        let l = self.level_lens()?;
        let h = Huff::new(&l, 15, 8, false, false)?;
        let nd = if self.ver == Ver::V7 { 80 } else { 64 };
        let mut v = vec![0u8; 306 + nd + 16 + 44];
        self.read_lens(&h, &mut v, false)?;
        self.eof()?;
        self.main = Huff::new(&v[..306], 15, 11, false, false)?;
        self.dist = Huff::new(&v[306..306 + nd], 15, 9, false, false)?;
        let a = &v[306 + nd..322 + nd];
        self.use_align = a.iter().any(|x| *x != 4);
        self.align = Huff::new(a, 15, 8, false, false)?;
        self.len = Huff::new(&v[322 + nd..], 15, 9, false, false)?;
        self.tables = true;
        Ok(())
    }
    fn wide(&mut self, n: u32) -> io::Result<u64> {
        if n <= 24 {
            return Ok(self.b.get(n)? as u64);
        }
        let hi = self.b.get(n - 24)? as u64;
        Ok(hi << 24 | self.b.get(24)? as u64)
    }
    fn lz5(&mut self) -> io::Result<()> {
        self.f.grow()?;
        while !self.f.full() {
            if self.f.pos - self.f.file_start >= self.size && self.size != u64::MAX {
                // Read on to the end of the last block only for the tables.
                self.done = true;
                return Ok(());
            }
            if bits_at(&self.b) >= self.block_end {
                self.eof()?;
                if self.last_block {
                    self.done = true;
                    return Ok(());
                }
                self.block5()?;
                continue;
            }
            self.b.fill()?;
            let s = self.main.msb(&mut self.b)?;
            let len;
            match s {
                0..=255 => {
                    self.f.put(s as u8);
                    continue;
                }
                256 => {
                    let mut num = || -> io::Result<u32> {
                        let n = self.b.get(2)? + 1;
                        let mut v = 0;
                        for i in 0..n {
                            v |= self.b.get(8)? << (8 * i);
                        }
                        Ok(v)
                    };
                    let st = num()?;
                    let n = num()? as usize;
                    let kind = match self.b.get(3)? {
                        0 => Kind::Delta(self.b.get(5)? + 1),
                        1 => Kind::E8(false),
                        2 => Kind::E8(true),
                        3 => Kind::Arm,
                        _ => return Err(Error::Unsupported("RAR filter".into()).into()),
                    };
                    let start = self.f.pos + st as u64;
                    if n > 1 << 22 || self.f.filters.back().map_or(false, |f| start < f.start + f.len as u64) {
                        return Err(bad("RAR filter"));
                    }
                    if n > 0 {
                        self.f.filters.push_back(Filter { start, len: n, kind });
                    }
                    continue;
                }
                257 => {
                    len = self.last_len;
                    if len == 0 {
                        continue;
                    }
                }
                258..=261 => {
                    self.reps[..=s as usize - 258].rotate_right(1);
                    let l = self.len.msb(&mut self.b)?;
                    len = self.slot_len(l)? + 2;
                }
                _ => {
                    let mut l = self.slot_len(s - 262)? + 2;
                    self.b.fill()?;
                    let d = self.dist.msb(&mut self.b)?;
                    let mut v = d as u64;
                    if d >= 4 {
                        let n = (d - 2) >> 1;
                        v = (2 | d as u64 & 1) << n;
                        if n < 4 {
                            v += self.b.get(n)? as u64;
                        } else {
                            l += (n >= 7) as usize + (n >= 12) as usize + (n >= 17) as usize;
                            if self.use_align {
                                v += self.wide(n - 4)? << 4;
                                self.b.fill()?;
                                v += self.align.msb(&mut self.b)? as u64;
                            } else {
                                v += self.wide(n)?;
                            }
                        }
                    }
                    self.reps.rotate_right(1);
                    self.reps[0] = v + 1;
                    len = l;
                }
            }
            self.last_len = len;
            if !self.f.copy(self.reps[0], len) {
                return Err(bad("RAR"));
            }
        }
        self.eof()
    }
}
fn dist3(d: usize) -> (u32, u32) {
    static T: std::sync::OnceLock<Vec<(u32, u32)>> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        let mut v = Vec::new();
        let mut s = 0;
        for i in 0..60u32 {
            let n = if i < 4 { 0 } else if i < 34 { i / 2 - 1 } else if i < 48 { 16 } else { 18 };
            v.push((s, n));
            s += 1 << n;
        }
        v
    });
    t[d.min(59)]
}
/// Reads the current file.
impl Read for Rar {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let left = self.size - self.given;
            if (self.given > 0 || !self.f.out.is_empty()) && left == 0 {
                // Finish the stream so a solid successor starts clean.
                while !self.done {
                    self.f.out.clear();
                    self.step()?;
                }
                return Ok(0);
            }
            if !self.f.out.is_empty() {
                let n = out.len().min(self.f.out.len()).min(left.min(1 << 40) as usize);
                out[..n].copy_from_slice(&self.f.out[..n]);
                self.f.out.drain(..n);
                self.given += n as u64;
                return Ok(n);
            }
            if self.done {
                return if left == 0 || self.size == u64::MAX { Ok(0) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
            }
            self.step()?;
        }
    }
}
