//! BZip2.
use super::bits::*;
use crate::error::*;
use crate::io::*;
use std::io::{self, Read, Write};

const RUNA: u32 = 0;
const RUNB: u32 = 1;
const GROUP: usize = 50;

fn crc_tables() -> &'static [[u32; 256]; 8] {
    static T: std::sync::OnceLock<[[u32; 256]; 8]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [[0; 256]; 8];
        for i in 0..256u32 {
            let mut r = i << 24;
            for _ in 0..8 {
                r = if r >> 31 == 1 { r << 1 ^ 0x04c11db7 } else { r << 1 };
            }
            t[0][i as usize] = r;
        }
        for i in 0..256 {
            for k in 1..8 {
                let p = t[k - 1][i];
                t[k][i] = p << 8 ^ t[0][(p >> 24) as usize];
            }
        }
        t
    })
}
fn crc(b: &[u8]) -> u32 {
    let t = crc_tables();
    let mut k = !0u32;
    let mut c = b.chunks_exact(8);
    for x in &mut c {
        let a = k ^ u32::from_be_bytes([x[0], x[1], x[2], x[3]]);
        k = t[7][(a >> 24) as usize] ^ t[6][(a >> 16) as usize & 255] ^ t[5][(a >> 8) as usize & 255] ^ t[4][a as usize & 255] ^ t[3][x[4] as usize] ^ t[2][x[5] as usize] ^ t[1][x[6] as usize] ^ t[0][x[7] as usize];
    }
    for &x in c.remainder() {
        k = k << 8 ^ t[0][(k >> 24 ^ x as u32) as usize];
    }
    !k
}

/// One block after Huffman/MTF decoding, before the inverse BWT.
struct Raw {
    tt: Vec<u32>,
    orig: u32,
    crc: u32,
    randomized: bool,
    nocrc: bool,
}
struct Parser {
    b: MsbIn,
    level: u32,
    combined: u32,
    started: bool,
    pub ended: bool,
    streams: u32,
    nsis: bool,
}
impl Parser {
    fn start(&mut self) -> io::Result<()> {
        let h = self.b.get(24)?;
        let l = self.b.get(8)?;
        if h != 0x425a68 || !(0x31..=0x39).contains(&l) {
            return Err(Error::NotArchive.into());
        }
        self.level = l - 0x30;
        self.combined = 0;
        Ok(())
    }
    fn next(&mut self) -> io::Result<Option<Raw>> {
        if self.nsis {
            self.level = 9;
            if self.b.get(8)? != 0x31 {
                self.ended = true;
                return Ok(None);
            }
            return self.block(0).map(Some);
        }
        if !self.started {
            self.start()?;
            self.started = true;
        }
        loop {
            let magic = (self.b.get(24)? as u64) << 24 | self.b.get(24)? as u64;
            let crc = self.b.get(32)?;
            if magic == 0x177245385090 {
                if self.b.overrun() {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                if crc != self.combined {
                    return Err(Error::Crc.into());
                }
                self.streams += 1;
                self.b.align()?;
                // Concatenated streams follow directly.
                let p = self.b.inp.peek(4)?;
                if p.len() == 4 && &p[..3] == b"BZh" && (b'1'..=b'9').contains(&p[3]) {
                    self.start()?;
                    continue;
                }
                self.ended = true;
                return Ok(None);
            }
            if magic != 0x314159265359 {
                return Err(if self.b.overrun() { io::ErrorKind::UnexpectedEof.into() } else { bad("BZip2") });
            }
            self.combined = self.combined.rotate_left(1) ^ crc;
            return self.block(crc).map(Some);
        }
    }
    fn block(&mut self, crc: u32) -> io::Result<Raw> {
        let max = self.level as usize * 100_000;
        let b = &mut self.b;
        let randomized = !self.nsis && b.get(1)? == 1;
        let orig = b.get(24)?;
        let used = b.get(16)?;
        let mut mtf = [0u8; 256];
        let mut n = 0;
        for i in 0..16 {
            if used >> (15 - i) & 1 == 1 {
                let m = b.get(16)?;
                for j in 0..16 {
                    if m >> (15 - j) & 1 == 1 {
                        mtf[n] = (i * 16 + j) as u8;
                        n += 1;
                    }
                }
            }
        }
        if n == 0 {
            return Err(bad("BZip2"));
        }
        let alpha = n + 2;
        let tables = b.get(3)? as usize;
        let nsel = b.get(15)? as usize;
        if !(2..=6).contains(&tables) || nsel == 0 {
            return Err(bad("BZip2"));
        }
        let mut order = [0u8, 1, 2, 3, 4, 5];
        let mut sel = Vec::with_capacity(nsel);
        for _ in 0..nsel {
            let mut j = 0;
            while b.get(1)? == 1 {
                j += 1;
                if j >= tables {
                    return Err(bad("BZip2"));
                }
            }
            order[..=j].rotate_right(1);
            sel.push(order[0]);
        }
        let mut hs = Vec::new();
        for _ in 0..tables {
            let mut len = b.get(5)? as i32;
            let mut l = [0u8; 258];
            for x in &mut l[..alpha] {
                loop {
                    if !(1..=20).contains(&len) {
                        return Err(bad("BZip2"));
                    }
                    b.fill()?;
                    let v = b.peek(2);
                    if v < 2 {
                        b.drop(1);
                        break;
                    }
                    b.drop(2);
                    len += if v == 2 { 1 } else { -1 };
                }
                *x = len as u8;
            }
            hs.push(Huff::new(&l[..alpha], 20, 10, false, false)?);
        }
        let mut tt: Vec<u32> = Vec::with_capacity(max);
        let eob = alpha as u32 - 1;
        let (mut run, mut bit) = (0usize, 0u32);
        let mut gi = 0;
        'all: loop {
            let h = &hs[*sel.get(gi).ok_or_else(|| bad("BZip2"))? as usize];
            gi += 1;
            for _ in 0..GROUP {
                b.fill()?;
                let s = h.msb(b)?;
                if s <= RUNB {
                    if bit > 20 {
                        return Err(bad("BZip2"));
                    }
                    run += (s as usize + 1) << bit;
                    bit += 1;
                    continue;
                }
                if run > 0 {
                    if tt.len() + run > max {
                        return Err(bad("BZip2"));
                    }
                    tt.resize(tt.len() + run, mtf[0] as u32);
                    run = 0;
                    bit = 0;
                }
                if s == eob {
                    break 'all;
                }
                let i = s as usize - 1;
                let v = mtf[i];
                if i < 16 {
                    // Mostly short moves; not worth a library call.
                    let mut j = i & 15;
                    while j > 0 {
                        mtf[j] = mtf[j - 1];
                        j -= 1;
                    }
                } else {
                    mtf.copy_within(0..i, 1);
                }
                mtf[0] = v;
                if tt.len() >= max {
                    return Err(bad("BZip2"));
                }
                tt.push(v as u32);
            }
            if b.overrun() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        if orig as usize >= tt.len() {
            return Err(if b.overrun() { io::ErrorKind::UnexpectedEof.into() } else { bad("BZip2") });
        }
        Ok(Raw { tt, orig, crc, randomized, nocrc: self.nsis })
    }
}

const RNUMS: [u16; 512] = include!("bz_rnums.in");

fn unbwt(mut r: Raw) -> Result<Vec<u8>> {
    let n = r.tt.len();
    let mut c = [0u32; 256];
    for &x in &r.tt {
        c[x as usize & 255] += 1;
    }
    let mut s = 0;
    for x in &mut c {
        s += std::mem::replace(x, s);
    }
    for i in 0..n {
        let v = r.tt[i] as usize & 255;
        r.tt[c[v] as usize] |= (i as u32) << 8;
        c[v] += 1;
    }
    let mut out = Vec::with_capacity(n + n / 4);
    let mut p = r.tt[r.orig as usize] >> 8;
    let (mut run, mut last) = (0, 256u32);
    let (mut ri, mut rl) = (0usize, RNUMS[0] as i32 - 2);
    for _ in 0..n {
        let e = r.tt[p as usize];
        let mut ch = e & 255;
        p = e >> 8;
        if r.randomized {
            if rl == 0 {
                ch ^= 1;
                ri = (ri + 1) & 511;
                rl = RNUMS[ri] as i32;
            }
            rl -= 1;
        }
        if run == 4 {
            out.resize(out.len() + ch as usize, last as u8);
            run = 0;
            last = 256;
            continue;
        }
        if ch == last {
            run += 1;
        } else {
            run = 1;
            last = ch;
        }
        out.push(ch as u8);
    }
    if !r.nocrc && crc(&out) != r.crc {
        return Err(Error::Crc);
    }
    Ok(out)
}

enum Pending {
    Done(Result<Vec<u8>>),
    Running(std::thread::JoinHandle<Result<Vec<u8>>>),
}
/// Huffman decoding is sequential; the BWT of several blocks runs in parallel.
pub struct Bzip2Decoder {
    p: Parser,
    threads: usize,
    ready: std::collections::VecDeque<Pending>,
    cur: Vec<u8>,
    at: usize,
    err: Option<io::Error>,
}
impl Bzip2Decoder {
    pub fn new(inp: ByteIn, threads: usize) -> Self {
        Bzip2Decoder {
            p: Parser { b: MsbIn::new(inp), level: 0, combined: 0, started: false, ended: false, streams: 0, nsis: false },
            threads: threads.clamp(1, 32),
            ready: Default::default(),
            cur: vec![],
            at: 0,
            err: None,
        }
    }
    /// The variant in NSIS installers: no headers, one byte 0x31 per block,
    /// 0x17 at the end, no checksums.
    pub fn nsis(inp: ByteIn) -> Self {
        let mut d = Self::new(inp, 1);
        d.p.nsis = true;
        d
    }
    pub fn input(&mut self) -> &mut ByteIn {
        &mut self.p.b.inp
    }
}
impl Read for Bzip2Decoder {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.cur.len() {
            let full = self.ready.len() >= self.threads.min(8);
            if full || self.p.ended || self.err.is_some() {
                if let Some(b) = self.ready.pop_front() {
                    self.cur = match b {
                        Pending::Done(r) => r?,
                        Pending::Running(h) => h.join().unwrap_or_else(|_| data("BZip2"))?,
                    };
                    self.at = 0;
                    continue;
                }
            }
            if let Some(e) = self.err.take() {
                self.p.ended = true;
                return Err(e);
            }
            if self.p.ended {
                return Ok(0);
            }
            match self.p.next() {
                Ok(Some(r)) if self.threads > 1 => {
                    // The next block is parsed while this one is untangled.
                    self.ready.push_back(Pending::Running(std::thread::spawn(move || unbwt(r))));
                }
                Ok(Some(r)) => self.ready.push_back(Pending::Done(unbwt(r))),
                Ok(None) => {}
                Err(e) => self.err = Some(e),
            }
        }
        let n = out.len().min(self.cur.len() - self.at);
        out[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

// -------------------------------------------------------------- encoder

/// Cyclic suffix sort by prefix doubling over buckets, after a 2 byte radix
/// pass. Returns the BWT and the index of the original rotation.
fn bwt(b: &[u8]) -> (Vec<u8>, u32) {
    let n = b.len();
    if n == 1 {
        return (b.to_vec(), 0);
    }
    let mut d = b.to_vec();
    d.extend_from_within(..n.min(64));
    while d.len() < n + 64 {
        let k = d.len();
        d.push(d[k - n]);
    }
    let key2 = |i: usize| (d[i] as usize) << 8 | d[i + 1] as usize;
    let mut start = vec![0u32; 65537];
    for i in 0..n {
        start[key2(i) + 1] += 1;
    }
    for i in 0..65536 {
        start[i + 1] += start[i];
    }
    let mut sa = vec![0u32; n];
    {
        let mut at = start.clone();
        for i in 0..n {
            let k = key2(i);
            sa[at[k] as usize] = i as u32;
            at[k] += 1;
        }
    }
    let k8 = |i: u32, o: usize| u64::from_be_bytes(d[i as usize + o..i as usize + o + 8].try_into().unwrap());
    // Most data is settled by comparing a few words.
    let mut groups: Vec<(u32, u32)> = Vec::new();
    let mut keyed: Vec<(u64, u64, u32)> = Vec::new();
    for w in 0..65536 {
        let (s, e) = (start[w] as usize, start[w + 1] as usize);
        if e - s < 2 {
            continue;
        }
        keyed.clear();
        keyed.extend(sa[s..e].iter().map(|&i| (k8(i, 2), k8(i, 10), i)));
        keyed.sort_unstable();
        let mut g = s;
        for j in 0..keyed.len() {
            sa[s + j] = keyed[j].2;
            if j + 1 == keyed.len() || (keyed[j].0, keyed[j].1) != (keyed[j + 1].0, keyed[j + 1].1) {
                if s + j + 1 - g > 1 {
                    groups.push((g as u32, (s + j + 1) as u32));
                }
                g = s + j + 1;
            }
        }
    }
    if !groups.is_empty() {
        // Ranks for doubling from depth 18.
        let mut rank = vec![0u32; n];
        for (i, &p) in sa.iter().enumerate() {
            rank[p as usize] = i as u32;
        }
        for &(s, e) in &groups {
            for i in s..e {
                rank[sa[i as usize] as usize] = s;
            }
        }
        let mut h = 18usize;
        let mut tmp: Vec<(u32, u32)> = Vec::new();
        while !groups.is_empty() && h < 2 * n {
            let mut next = Vec::new();
            let mut upd: Vec<(u32, u32)> = Vec::new();
            for &(s, e) in &groups {
                tmp.clear();
                tmp.extend(sa[s as usize..e as usize].iter().map(|&p| (rank[(p as usize + h) % n], p)));
                tmp.sort_unstable();
                let mut g = s;
                for j in 0..tmp.len() {
                    let i = s + j as u32;
                    sa[i as usize] = tmp[j].1;
                    if j > 0 && tmp[j].0 != tmp[j - 1].0 {
                        if i - g > 1 {
                            next.push((g, i));
                        }
                        g = i;
                    }
                    upd.push((tmp[j].1, g));
                }
                if e - g > 1 {
                    next.push((g, e));
                }
            }
            // Ranks change only between rounds so every group sees one depth.
            for (p, r) in upd {
                rank[p as usize] = r;
            }
            groups = next;
            h *= 2;
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut orig = 0;
    for (i, &p) in sa.iter().enumerate() {
        if p == 0 {
            orig = i as u32;
            out.push(b[n - 1]);
        } else {
            out.push(b[p as usize - 1]);
        }
    }
    (out, orig)
}

/// A block as a bit string: (bytes, bit count, crc).
fn encode_block(rle: &[u8], crc: u32, passes: u32) -> (Vec<u8>, u32) {
    let (bw, orig) = bwt(rle);
    let mut used = [false; 256];
    for &x in rle {
        used[x as usize] = true;
    }
    let mut mtf: Vec<u8> = (0..=255u8).filter(|&i| used[i as usize]).collect();
    let alpha = mtf.len() + 2;
    let mut syms: Vec<u16> = Vec::with_capacity(bw.len() / 2);
    let mut run = 0usize;
    let flush = |run: &mut usize, syms: &mut Vec<u16>| {
        while *run > 0 {
            *run -= 1;
            syms.push(if *run & 1 == 1 { RUNB as u16 } else { RUNA as u16 });
            *run >>= 1;
        }
    };
    for &x in &bw {
        if mtf[0] == x {
            run += 1;
            continue;
        }
        flush(&mut run, &mut syms);
        let i = mtf.iter().position(|&y| y == x).unwrap();
        mtf.copy_within(0..i, 1);
        mtf[0] = x;
        syms.push(i as u16 + 1);
    }
    flush(&mut run, &mut syms);
    syms.push(alpha as u16 - 1);
    let mut o = MsbOut::default();
    o.put(0x314159, 24);
    o.put(0x265359, 24);
    o.put(crc >> 16, 16);
    o.put(crc & 0xffff, 16);
    o.put(0, 1);
    o.put(orig, 24);
    let mut hi = 0;
    for i in 0..16 {
        hi = hi << 1 | used[i * 16..i * 16 + 16].iter().any(|&u| u) as u32;
    }
    o.put(hi, 16);
    for i in 0..16 {
        if hi >> (15 - i) & 1 == 1 {
            o.put(used[i * 16..i * 16 + 16].iter().fold(0, |a, &u| a << 1 | u as u32), 16);
        }
    }
    let n = syms.len();
    let max_t = match n {
        0..=199 => 2,
        200..=599 => 3,
        600..=1199 => 4,
        1200..=2399 => 5,
        _ => 6,
    };
    let mut best: Option<(u64, Vec<Vec<u8>>, Vec<u8>)> = None;
    for nt in if passes > 1 { 2.max(max_t - 2)..=max_t } else { max_t..=max_t } {
        // Seed tables with contiguous symbol ranges of similar weight.
        let mut f = vec![0u32; alpha];
        for &s in &syms {
            f[s as usize] += 1;
        }
        let mut lens = vec![vec![15u8; alpha]; nt];
        let (mut left, mut a) = (n as u32, 0);
        for t in 0..nt {
            let want = left / (nt - t) as u32;
            let (mut e, mut sum) = (a, 0);
            while e < alpha && (sum < want || e == a) {
                sum += f[e];
                e += 1;
            }
            if t == nt - 1 {
                e = alpha;
            }
            for i in a..e {
                lens[t][i] = 0;
            }
            left -= sum.min(left);
            a = e.min(alpha);
        }
        let mut sel = Vec::new();
        let iters = 4 + passes.min(7);
        for it in 0..iters {
            let mut fr = vec![vec![0u32; alpha]; nt];
            sel.clear();
            for g in syms.chunks(GROUP) {
                let mut cost = [0u32; 6];
                for t in 0..nt {
                    let l = &lens[t];
                    cost[t] = g.iter().map(|&s| l[s as usize] as u32).sum();
                }
                let t = (0..nt).min_by_key(|&t| cost[t]).unwrap();
                sel.push(t as u8);
                for &s in g {
                    fr[t][s as usize] += 1;
                }
            }
            let _ = it;
            for t in 0..nt {
                for x in &mut fr[t] {
                    *x = (*x).max(1);
                }
                code_lengths(&fr[t], 17, &mut lens[t]);
            }
        }
        let mut bits = 0u64;
        for (g, &t) in syms.chunks(GROUP).zip(&sel) {
            bits += g.iter().map(|&s| lens[t as usize][s as usize] as u64).sum::<u64>();
        }
        for l in &lens {
            bits += 5 + alpha as u64 + l.windows(2).map(|w| 2 * w[0].abs_diff(w[1]) as u64).sum::<u64>();
        }
        if best.as_ref().map_or(true, |b| bits < b.0) {
            best = Some((bits, lens, sel));
        }
    }
    let (_, lens, sel) = best.unwrap();
    o.put(lens.len() as u32, 3);
    o.put(sel.len() as u32, 15);
    let mut order = [0u8, 1, 2, 3, 4, 5];
    for &t in &sel {
        let j = order.iter().position(|&x| x == t).unwrap();
        order[..=j].rotate_right(1);
        o.put((1 << (j + 1)) - 2, j as u32 + 1);
    }
    for l in &lens {
        let mut cur = l[0];
        o.put(cur as u32, 5);
        for &x in l {
            while cur < x {
                o.put(2, 2);
                cur += 1;
            }
            while cur > x {
                o.put(3, 2);
                cur -= 1;
            }
            o.put(0, 1);
        }
    }
    let cs: Vec<_> = lens.iter().map(|l| codes(l, false)).collect();
    for (g, &t) in syms.chunks(GROUP).zip(&sel) {
        for &s in g {
            o.put(cs[t as usize][s as usize], lens[t as usize][s as usize] as u32);
        }
    }
    let total = o.out.len() as u32 * 8 + o.n;
    let pad = (8 - o.n % 8) % 8;
    o.put(0, pad);
    (o.out, total)
}

pub struct Bzip2Props {
    pub block: u32, // in 100k units
    pub passes: u32,
}
impl Bzip2Props {
    pub fn level(l: u32) -> Self {
        Bzip2Props { block: if l >= 5 { 9 } else { (l.max(1) * 2 - 1).min(9) }, passes: if l >= 9 { 7 } else if l >= 7 { 2 } else { 1 } }
    }
}

pub fn bzip2_encode(p: Bzip2Props, threads: usize, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let max = p.block as usize * 100_000 - 19;
    let mut buf = vec![0u8; 1 << 16];
    let (mut at, mut end) = (0, 0);
    let mut eof = false;
    let t = &crc_tables()[0];
    let passes = p.passes;
    // Jobs are [crc:4][rle data]; results are [crc:4][bits:4][data].
    let mut next = || -> Result<Option<Vec<u8>>> {
        let mut o = vec![0u8; 4];
        o.reserve(max + 8);
        let mut crc = !0u32;
        let (mut last, mut run) = (256u32, 0u32);
        loop {
            if at == end {
                if eof {
                    break;
                }
                end = read_full(src, &mut buf)?;
                at = 0;
                eof = end < buf.len();
                continue;
            }
            if o.len() - 4 >= max && !(run >= 4 && buf[at] as u32 == last && run < 259) {
                break;
            }
            let x = buf[at];
            at += 1;
            crc = crc << 8 ^ t[(crc >> 24 ^ x as u32) as usize];
            if x as u32 == last && run < 259 {
                run += 1;
                if run <= 4 {
                    o.push(x);
                    if run == 4 {
                        o.push(0);
                    }
                } else {
                    *o.last_mut().unwrap() += 1;
                }
            } else {
                last = x as u32;
                run = 1;
                o.push(x);
            }
        }
        if o.len() == 4 {
            return Ok(None);
        }
        o[..4].copy_from_slice(&(!crc).to_le_bytes());
        Ok(Some(o))
    };
    struct Join<'a> {
        o: MsbOut,
        w: &'a mut dyn Write,
        combined: u32,
    }
    impl Write for Join<'_> {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            let (crc, bits) = (le32(b, 0), le32(b, 4));
            self.combined = self.combined.rotate_left(1) ^ crc;
            let d = &b[8..];
            for &x in &d[..bits as usize / 8] {
                self.o.put(x as u32, 8);
            }
            let r = bits % 8;
            if r > 0 {
                self.o.put(d[bits as usize / 8] as u32 >> (8 - r), r);
            }
            self.w.write_all(&self.o.out)?;
            self.o.out.clear();
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut j = Join { o: MsbOut::default(), w: out, combined: 0 };
    j.o.put(0x425a, 16);
    j.o.put(0x6830 + p.block, 16);
    super::par::ordered_with(
        threads,
        &mut next,
        move |job| {
            let crc = le32(&job, 0);
            let (d, bits) = encode_block(&job[4..], crc, passes);
            let mut r = Vec::with_capacity(d.len() + 8);
            r.extend_from_slice(&crc.to_le_bytes());
            r.extend_from_slice(&bits.to_le_bytes());
            r.extend_from_slice(&d);
            Ok(r)
        },
        &mut j,
    )?;
    j.o.put(0x177245, 24);
    j.o.put(0x385090, 24);
    j.o.put(j.combined >> 16, 16);
    j.o.put(j.combined & 0xffff, 16);
    let pad = (8 - j.o.n % 8) % 8;
    j.o.put(0, pad);
    j.w.write_all(&j.o.out)?;
    Ok(())
}
