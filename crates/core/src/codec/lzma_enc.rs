//! LZMA and LZMA2 encoders. The optimal parser follows the one in 7-Zip's
//! LzmaEnc.c, so ratios match the original at the same settings.
use crate::error::*;
use std::hint::select_unpredictable;
use std::io::{self, Read, Write};
use crate::util::prefetch;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

#[derive(Clone, Copy, Debug)]
pub struct LzmaProps {
    pub dict: u32,
    pub lc: u32,
    pub lp: u32,
    pub pb: u32,
    pub fb: usize,
    pub mc: u32,
    /// Optimal parsing (`a=1`) or the fast greedy one.
    pub optimal: bool,
    /// Binary tree match finder, otherwise hash chains.
    pub bt: bool,
    /// Hash length 4, or 5 for hash chains.
    pub hash_bytes: u32,
    /// Tree walking threads besides the encoder's own; 0 = do it inline.
    pub walkers: usize,
    pub end_marker: bool,
}
impl LzmaProps {
    pub fn level(level: u32) -> Self {
        let level = level.min(9);
        let optimal = level >= 5;
        let fb = if level < 7 { 32 } else { 64 };
        LzmaProps {
            dict: if level <= 4 { 1 << (level * 2 + 16) } else if level <= 8 { 1 << (level + 20) } else { 1 << 28 },
            lc: 3,
            lp: 0,
            pb: 2,
            fb,
            mc: (16 + (fb as u32 >> 1)) >> if optimal { 0 } else { 1 },
            optimal,
            bt: optimal,
            hash_bytes: if optimal { 4 } else { 5 },
            walkers: 0,
            end_marker: false,
        }
    }
    /// Shrink the dictionary when the input is known to be smaller.
    pub fn reduce(mut self, size: u64) -> Self {
        if (self.dict as u64) > size {
            let mut d = 4096u32;
            while (d as u64) < size && d < self.dict {
                // Only 2^n and 3*2^n are used, as LZMA2 can store just those.
                d = if d & (d - 1) == 0 { d / 2 * 3 } else { d / 3 * 4 };
            }
            self.dict = d.min(self.dict);
        }
        self
    }
    pub fn blob(&self) -> [u8; 5] {
        let d = self.dict.to_le_bytes();
        [((self.pb * 5 + self.lp) * 9 + self.lc) as u8, d[0], d[1], d[2], d[3]]
    }
    pub fn lzma2_prop(&self) -> u8 {
        (0..40).find(|&p| super::lzma_dec::lzma2_dict(p).unwrap() >= self.dict).unwrap_or(40)
    }
    fn five(&self) -> bool {
        !self.bt && self.hash_bytes >= 5
    }
    /// Rough memory for one encoder, in bytes.
    pub fn mem(&self) -> u64 {
        let d = self.dict as u64;
        d * if self.bt { 8 } else { 4 } + hash_size(self.dict, self.five()) as u64 * 4 + (6 << 20)
    }
}

fn hash_size(dict: u32, five: bool) -> usize {
    let mut h = dict.max(2) - 1;
    h |= h >> 1;
    h |= h >> 2;
    h |= h >> 4;
    h |= h >> 8;
    h |= h >> 16;
    h >>= 1;
    h |= 0xffff;
    if h > 1 << 24 {
        h >>= 1;
    }
    if five {
        h |= (256 << 10) - 1;
    }
    h as usize + 1
}

// ---------------------------------------------------------------- matches

const H2: usize = 1 << 10;
const H3: usize = 1 << 16;
const MAXLEN: usize = 273;

struct MatchFinder {
    /// h2 | h3 | main
    head: Vec<u32>,
    son: Vec<u32>,
    mask: u32,
    cyc: usize,
    cyc_size: usize,
    pos: u32,
    bt: bool,
    five: bool,
    fb: usize,
    mc: u32,
    crc: [u32; 256],
}
/// Storage of the binary trees, private or shared between walkers.
trait Son {
    fn at(&self, i: usize) -> u32;
    fn set(&mut self, i: usize, v: u32);
    fn touch(&self, i: usize);
}
struct Private<'a>(&'a mut [u32]);
impl Son for Private<'_> {
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self.0[i]
    }
    #[inline(always)]
    fn set(&mut self, i: usize, v: u32) {
        self.0[i] = v;
    }
    #[inline(always)]
    fn touch(&self, i: usize) {
        prefetch(self.0, i);
    }
}
/// Relaxed atomics compile to plain loads and stores.
struct Shared<'a>(&'a [AtomicU32]);
impl Shared<'_> {
    #[inline(always)]
    fn set(&self, i: usize, v: u32) {
        self.0[i].store(v, Relaxed);
    }
}
impl Son for Shared<'_> {
    #[inline(always)]
    fn touch(&self, i: usize) {
        prefetch(self.0, i);
    }
    #[inline(always)]
    fn at(&self, i: usize) -> u32 {
        self.0[i].load(Relaxed)
    }
    #[inline(always)]
    fn set(&mut self, i: usize, v: u32) {
        self.0[i].store(v, Relaxed);
    }
}
impl MatchFinder {
    fn heads(p: &LzmaProps) -> Self {
        Self::build(p, 0)
    }
    fn new(p: &LzmaProps) -> Self {
        Self::build(p, (p.dict as usize + 1) * if p.bt { 2 } else { 1 })
    }
    fn build(p: &LzmaProps, sons: usize) -> Self {
        let mut crc = [0u32; 256];
        for i in 0..256u32 {
            let mut r = i;
            for _ in 0..8 {
                r = r >> 1 ^ (0xEDB88320 & 0u32.wrapping_sub(r & 1));
            }
            crc[i as usize] = r;
        }
        let hs = hash_size(p.dict, p.five());
        let cyc_size = p.dict as usize + 1;
        MatchFinder {
            head: vec![0; H2 + H3 + hs],
            son: vec![0; sons],
            mask: hs as u32 - 1,
            cyc: 0,
            cyc_size,
            pos: cyc_size as u32,
            bt: p.bt,
            five: p.five(),
            fb: p.fb,
            mc: p.mc,
            crc,
        }
    }
    fn fits(&self, p: &LzmaProps) -> bool {
        self.cyc_size == p.dict as usize + 1 && self.bt == p.bt && self.five == p.five() && self.pos < 1 << 31 && p.dict < 1 << 30
    }
    /// Ready for unrelated data: everything recorded so far is out of reach.
    fn restart(mut self, p: &LzmaProps) -> Self {
        self.pos += self.cyc_size as u32;
        self.cyc = 0;
        self.fb = p.fb;
        self.mc = p.mc;
        self
    }
    fn normalize(&mut self) {
        let sub = self.pos - self.cyc_size as u32;
        for v in self.head.iter_mut().chain(self.son.iter_mut()) {
            *v = v.saturating_sub(sub);
        }
        self.pos -= sub;
    }
    #[inline]
    fn step(&mut self) {
        self.cyc += 1;
        if self.cyc == self.cyc_size {
            self.cyc = 0;
        }
        self.pos += 1;
        if self.pos >= u32::MAX - 1 {
            self.normalize();
        }
    }
    /// Find matches at `cur`; pushes (len, dist-1) with increasing lengths.
    /// With `out` absent only the tables are updated.
    #[inline]
    fn get(&mut self, buf: &[u8], at: usize, end: usize, mut out: Option<&mut Vec<u32>>) {
        let lim = (end - at).min(self.fb);
        if lim < 4 + self.five as usize {
            self.short(buf, at, lim, out);
            self.step();
            return;
        }
        let cur = &buf[at..at + lim];
        let t = self.crc[cur[0] as usize] ^ cur[1] as u32;
        let h2 = t as usize & (H2 - 1);
        let t = t ^ (cur[2] as u32) << 8;
        let h3 = H2 + (t as usize & (H3 - 1));
        let mut t = t ^ self.crc[cur[3] as usize] << 5;
        if self.five {
            t ^= self.crc[cur[4] as usize] << 10;
        }
        let hv = H2 + H3 + (t & self.mask) as usize;
        let pos = self.pos;
        let (c2, c3, c4) = (self.head[h2], self.head[h3], self.head[hv]);
        self.head[h2] = pos;
        self.head[h3] = pos;
        self.head[hv] = pos;
        let mut best = 3;
        if let Some(o) = out.as_deref_mut() {
            best = short_matches(buf, at, lim, self.cyc_size as u32, pos - c2, pos - c3, o).max(3 + self.five as usize);
            if best == lim {
                out = None;
            }
        }
        if self.bt {
            walk(Private(&mut self.son), buf, at, lim, pos, self.cyc, (self.cyc_size as u32, self.cyc_size), self.mc, c4, best, out);
        } else {
            self.son[self.cyc] = c4;
            if let Some(o) = out {
                self.hc_walk(buf, at, lim, c4, best, o);
            }
        }
        self.step();
    }
    /// Fewer than four bytes left: only the short hashes apply.
    fn short(&mut self, buf: &[u8], at: usize, lim: usize, out: Option<&mut Vec<u32>>) {
        self.son[if self.bt { self.cyc * 2 } else { self.cyc }] = 0;
        if self.bt {
            self.son[self.cyc * 2 + 1] = 0;
        }
        if lim < 2 {
            return;
        }
        let cur = &buf[at..at + lim];
        let t = self.crc[cur[0] as usize] ^ cur[1] as u32;
        let h2 = t as usize & (H2 - 1);
        let c = self.head[h2];
        self.head[h2] = self.pos;
        let d = self.pos - c;
        if let Some(o) = out {
            if d < self.cyc_size as u32 {
                let m = &buf[at - d as usize..];
                let n = cur.iter().zip(m).take_while(|(a, b)| a == b).count();
                if n >= 2 {
                    o.extend_from_slice(&[n as u32, d - 1]);
                }
            }
        }
    }
    fn hc_walk(&self, buf: &[u8], at: usize, lim: usize, mut c: u32, mut best: usize, out: &mut Vec<u32>) {
        let cur = &buf[at..at + lim];
        let (pos, cyc, cs) = (self.pos, self.cyc, self.cyc_size);
        // A longer match must agree on the four bytes ending at `best`
        // (which is at least 3); that rejects nearly all candidates.
        let mut tail = quad(buf, at + best - 3);
        for _ in 0..self.mc {
            let d = pos - c;
            if d >= cs as u32 {
                return;
            }
            let d_us = d as usize;
            c = self.son[if d_us > cyc { cyc + cs - d_us } else { cyc - d_us }];
            let from = at - d_us;
            if quad(buf, from + best - 3) == tail {
                let l = common(cur, &buf[from..from + lim], 0);
                if l > best {
                    best = l;
                    out.extend_from_slice(&[l as u32, d - 1]);
                    if l == lim {
                        return;
                    }
                    tail = quad(buf, at + best - 3);
                }
            }
        }
    }
}
/// Matches of two and three bytes, extended; returns the best length.
#[inline]
fn short_matches(buf: &[u8], at: usize, lim: usize, cs: u32, d2: u32, d3: u32, o: &mut Vec<u32>) -> usize {
    let cur = &buf[at..at + lim];
    let mut best = 1;
    let mut d = d2;
    if d < cs {
        let m = &buf[at - d as usize..];
        if m[0] == cur[0] && m[1] == cur[1] {
            best = 2;
            o.extend_from_slice(&[2, d - 1]);
        }
    }
    if d3 != d && d3 < cs {
        let m = &buf[at - d3 as usize..];
        if m[0] == cur[0] && m[1] == cur[1] && m[2] == cur[2] {
            best = 3;
            o.extend_from_slice(&[3, d3 - 1]);
            d = d3;
        }
    }
    if best > 1 {
        let s = at - d as usize;
        best = common(cur, &buf[s..s + lim], best);
        let n = o.len();
        o[n - 2] = best as u32;
    }
    best
}
/// Descend the tree of `cur`'s hash, reporting ever longer matches and
/// making `cur` the new root.
#[inline]
#[allow(clippy::too_many_arguments)]
fn walk<S: Son>(mut son: S, buf: &[u8], at: usize, lim: usize, pos: u32, cyc: usize, (cs, slots): (u32, usize), mut n: u32, mut c: u32, mut best: usize, mut out: Option<&mut Vec<u32>>) {
    let wide = at + lim + 8 <= buf.len();
    let (mut p0, mut p1) = (cyc * 2 + 1, cyc * 2);
    let (mut l0, mut l1) = (0usize, 0usize);
    loop {
        let d = pos - c;
        if n == 0 || d >= cs {
            son.set(p0, 0);
            son.set(p1, 0);
            return;
        }
        n -= 1;
        let du = d as usize;
        let pair = 2 * if du > cyc { cyc + slots - du } else { cyc - du };
        // Both children share a cache line; load them while comparing.
        let kids = [son.at(pair), son.at(pair + 1)];
        // One of them is next, but only the comparison below, which likely
        // waits for memory, tells which. Start loading both.
        for k in kids {
            let e = pos - k;
            if e < cs {
                let e = e as usize;
                son.touch(2 * if e > cyc { cyc + slots - e } else { cyc - e });
                prefetch(buf, at - e + l0.min(l1));
            }
        }
        let from = at - du;
        let mut l = l0.min(l1);
        // Compare eight bytes in one go; near the end of the input there may
        // not be that many.
        if wide {
            let x = word(buf, at + l) ^ word(buf, from + l);
            l = if x != 0 { l + (x.trailing_zeros() >> 3) as usize } else { common(&buf[at..at + lim], &buf[from..from + lim], (l + 8).min(lim)) };
        } else {
            l = common(&buf[at..at + lim], &buf[from..from + lim], l);
        }
        if l > best {
            l = l.min(lim);
            best = l;
            if let Some(o) = out.as_deref_mut() {
                o.extend_from_slice(&[l as u32, d - 1]);
            }
        }
        if l >= lim {
            son.set(p1, kids[0]);
            son.set(p0, kids[1]);
            return;
        }
        let less = buf[from + l] < buf[at + l];
        son.set(select_unpredictable(less, p1, p0), c);
        c = select_unpredictable(less, kids[1], kids[0]);
        p1 = select_unpredictable(less, pair + 1, p1);
        l1 = select_unpredictable(less, l, l1);
        p0 = select_unpredictable(less, p0, pair);
        l0 = select_unpredictable(less, l0, l);
    }
}
#[inline(always)]
fn quad(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
#[inline(always)]
fn word(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}
/// Length of the common prefix, given that the first `i` bytes match.
#[inline]
fn common(a: &[u8], b: &[u8], mut i: usize) -> usize {
    let n = a.len().min(b.len());
    while i + 8 <= n {
        let x = u64::from_le_bytes(a[i..i + 8].try_into().unwrap()) ^ u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        if x != 0 {
            return i + (x.trailing_zeros() >> 3) as usize;
        }
        i += 8;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}

/// Match lists computed ahead by other threads.
///
/// One thread hashes every position and hands it to a walker chosen by the
/// hash value. Positions with different hashes live in different trees, so
/// walkers never touch the same `son` slots and the result is the same as
/// from a single thread, whatever their number.
struct Piped<'s> {
    /// Which walker has each position of the batch.
    owners: Receiver<Vec<u8>>,
    lists: Vec<Receiver<Vec<u32>>>,
    owner: Vec<u8>,
    at: usize,
    cur: Vec<(Vec<u32>, usize)>,
    spare: Vec<SyncSender<Vec<u32>>>,
    _s: std::marker::PhantomData<&'s ()>,
}
enum Finder<'s> {
    /// The finder, and where to leave it when done.
    Own(MatchFinder, Option<&'s mut Option<MatchFinder>>),
    Piped(Piped<'s>),
}
impl Drop for Finder<'_> {
    fn drop(&mut self) {
        if let Finder::Own(m, Some(b)) = self {
            **b = Some(std::mem::replace(m, MatchFinder { head: vec![], son: vec![], ..*m }));
        }
    }
}
impl Finder<'_> {
    #[inline]
    fn get(&mut self, buf: &[u8], at: usize, end: usize, out: &mut Vec<u32>) {
        out.clear();
        match self {
            Finder::Own(m, _) => m.get(buf, at, end, Some(out)),
            Finder::Piped(p) => {
                let (l, at) = p.next();
                let n = l[*at] as usize;
                out.extend_from_slice(&l[*at + 1..*at + 1 + n]);
                *at += n + 1;
            }
        }
    }
    fn skip(&mut self, buf: &[u8], at: usize, end: usize, n: usize) {
        match self {
            Finder::Own(m, _) => {
                for i in 0..n {
                    m.get(buf, at + i, end, None);
                }
            }
            Finder::Piped(p) => {
                for _ in 0..n {
                    let (l, at) = p.next();
                    *at += l[*at] as usize + 1;
                }
            }
        }
    }
}
impl Piped<'_> {
    #[inline]
    fn next(&mut self) -> &mut (Vec<u32>, usize) {
        if self.at == self.owner.len() {
            self.fetch();
        }
        let w = self.owner[self.at] as usize;
        self.at += 1;
        &mut self.cur[w]
    }
    #[cold]
    fn fetch(&mut self) {
        // Both sides cover exactly the same input, so these cannot run dry.
        self.owner = self.owners.recv().expect("match finder");
        self.at = 0;
        for ((c, l), s) in self.cur.iter_mut().zip(&self.lists).zip(&self.spare) {
            let old = std::mem::replace(&mut c.0, l.recv().expect("match finder"));
            let _ = s.try_send(old);
            c.1 = 0;
        }
    }
}
/// Position and the previous ones with the same 2, 3 and 4 byte hashes.
type Task = [u32; 4];
const BATCH: usize = 1 << 13;
/// Batches that may wait in each queue.
const QUEUE: usize = 4;
/// Extra ring slots, so that a walker running ahead never reuses a slot that
/// a slower one may still visit. The hash thread is at most `QUEUE + 2`
/// batches past the slowest walker.
const SLACK: usize = (QUEUE + 4) * BATCH;

fn hash_thread(p: LzmaProps, buf: &[u8], owners: SyncSender<Vec<u8>>, to: Vec<SyncSender<Vec<Task>>>) {
    // Only the hash part is used here; the trees belong to the walkers.
    let mut mf = MatchFinder::heads(&p);
    let w = to.len() as u32;
    let mut at = 0;
    let mut hv = [0u32; BATCH];
    let base = mf.pos;
    while at < buf.len() {
        let n = BATCH.min(buf.len() - at);
        let full = n.min(buf.len().saturating_sub(at + 3));
        for (h, c) in hv[..full].iter_mut().zip(buf[at..].windows(4)) {
            let t = mf.crc[c[0] as usize] ^ c[1] as u32 ^ (c[2] as u32) << 8;
            *h = (t ^ mf.crc[c[3] as usize] << 5) & mf.mask;
        }
        let mut own = Vec::with_capacity(n);
        let mut out: Vec<Vec<Task>> = to.iter().map(|_| Vec::with_capacity(n / to.len() + n / 8 + 16)).collect();
        for i in 0..n {
            let pos = base + (at + i) as u32;
            let c = &buf[at + i..];
            let mut task = [pos, 0, 0, 0];
            let mut o = 0;
            if c.len() >= 2 {
                let t = mf.crc[c[0] as usize] ^ c[1] as u32;
                task[1] = std::mem::replace(&mut mf.head[t as usize & (H2 - 1)], pos);
                if i < full {
                    let t = t ^ (c[2] as u32) << 8;
                    if let Some(h) = hv.get(i + 12) {
                        prefetch(&mf.head, H2 + H3 + *h as usize);
                    }
                    task[2] = std::mem::replace(&mut mf.head[H2 + (t as usize & (H3 - 1))], pos);
                    task[3] = std::mem::replace(&mut mf.head[H2 + H3 + hv[i] as usize], pos);
                    o = (hv[i].wrapping_mul(0x9E3779B1) as u64 * w as u64 >> 32) as usize;
                }
            }
            own.push(o as u8);
            out[o].push(task);
        }
        at += n;
        for (t, o) in to.iter().zip(out) {
            if t.send(o).is_err() {
                return;
            }
        }
        if owners.send(own).is_err() {
            return;
        }
    }
}
#[inline(always)]
fn ring(at: usize, cs: usize) -> usize {
    if at < cs { at } else { at % cs }
}
fn walk_thread(p: LzmaProps, buf: &[u8], son: &[AtomicU32], rx: Receiver<Vec<Task>>, tx: SyncSender<Vec<u32>>, spare: Receiver<Vec<u32>>) {
    let cs = p.dict + 1;
    let slots = son.len() / 2;
    while let Ok(tasks) = rx.recv() {
        let mut v = spare.try_recv().unwrap_or_default();
        v.clear();
        for (i, t) in tasks.iter().enumerate() {
            if let Some(n) = tasks.get(i + 3) {
                // Fetch what the next walks will look at first.
                let d = n[0] - n[3];
                if d < cs {
                    prefetch(son, 2 * ring((n[0] - cs - d) as usize, slots));
                    prefetch(buf, (n[0] - cs - d) as usize);
                }
            }
            let slot = v.len();
            v.push(0);
            let at = (t[0] - cs) as usize;
            let lim = (buf.len() - at).min(p.fb);
            let cyc = ring(at, slots);
            let s = Shared(son);
            if lim < 4 {
                s.set(cyc * 2, 0);
                s.set(cyc * 2 + 1, 0);
                let d = t[0] - t[1];
                if lim >= 2 && d < cs {
                    let n = common(&buf[at..], &buf[at - d as usize..buf.len() - d as usize], 0);
                    if n >= 2 {
                        v.extend_from_slice(&[n as u32, d - 1]);
                    }
                }
            } else {
                let best = short_matches(buf, at, lim, cs, t[0] - t[1], t[0] - t[2], &mut v);
                let out = if best == lim { None } else { Some(&mut v) };
                walk(s, buf, at, lim, t[0], cyc, (cs, slots), p.mc, t[3], best.max(3), out);
            }
            v[slot] = (v.len() - slot - 1) as u32;
        }
        if tx.send(v).is_err() {
            return;
        }
    }
}

// ----------------------------------------------------------- range coder

#[derive(Clone)]
struct RangeEnc {
    low: u64,
    range: u32,
    cache: u8,
    cache_size: u64,
    out: Vec<u8>,
}
impl RangeEnc {
    fn new() -> Self {
        RangeEnc { low: 0, range: !0, cache: 0, cache_size: 0, out: Vec::new() }
    }
    fn reset(&mut self) {
        self.low = 0;
        self.range = !0;
        self.cache = 0;
        self.cache_size = 0;
    }
    #[inline]
    fn shift_low(&mut self) {
        if (self.low as u32) < 0xff000000 || self.low >> 32 != 0 {
            let carry = (self.low >> 32) as u8;
            self.out.push(self.cache.wrapping_add(carry));
            while self.cache_size > 0 {
                self.out.push(0xffu8.wrapping_add(carry));
                self.cache_size -= 1;
            }
            self.cache = (self.low >> 24) as u8;
        } else {
            self.cache_size += 1;
        }
        self.low = (self.low & 0xffffff) << 8;
    }
    fn flush(&mut self) {
        for _ in 0..5 {
            self.shift_low();
        }
    }
    #[inline]
    fn bit(&mut self, p: &mut u16, b: u32) {
        let t = *p as u32;
        let bound = (self.range >> 11) * t;
        if b == 0 {
            self.range = bound;
            *p = (t + ((2048 - t) >> 5)) as u16;
        } else {
            self.low += bound as u64;
            self.range -= bound;
            *p = (t - (t >> 5)) as u16;
        }
        if self.range < 1 << 24 {
            self.range <<= 8;
            self.shift_low();
        }
    }
    fn direct(&mut self, v: u32, mut n: u32) {
        while n > 0 {
            n -= 1;
            self.range >>= 1;
            self.low += (self.range & 0u32.wrapping_sub(v >> n & 1)) as u64;
            if self.range < 1 << 24 {
                self.range <<= 8;
                self.shift_low();
            }
        }
    }
    fn tree(&mut self, t: &mut [u16], bits: u32, sym: u32) {
        let mut m = 1usize;
        for i in (0..bits).rev() {
            let b = sym >> i & 1;
            self.bit(&mut t[m], b);
            m = m << 1 | b as usize;
        }
    }
    fn rtree(&mut self, t: &mut [u16], bits: u32, mut sym: u32) {
        let mut m = 1usize;
        for _ in 0..bits {
            let b = sym & 1;
            sym >>= 1;
            self.bit(&mut t[m], b);
            m = m << 1 | b as usize;
        }
    }
    fn pending(&self) -> usize {
        self.out.len() + self.cache_size as usize + 5
    }
}

// -------------------------------------------------------------- encoder

const INIT: u16 = 1024;
const NOPTS: usize = 1 << 11;
const INF: u32 = 1 << 30;
const LIT: u32 = !0;
const REP_COUNT: i32 = 64;

#[derive(Clone)]
struct LenEnc {
    choice: u16,
    choice2: u16,
    low: [u16; 128],
    mid: [u16; 128],
    high: [u16; 256],
}
impl LenEnc {
    fn new() -> Self {
        LenEnc { choice: INIT, choice2: INIT, low: [INIT; 128], mid: [INIT; 128], high: [INIT; 256] }
    }
    fn encode(&mut self, rc: &mut RangeEnc, len: usize, ps: usize) {
        let s = (len - 2) as u32;
        if s < 8 {
            rc.bit(&mut self.choice, 0);
            rc.tree(&mut self.low[ps * 8..ps * 8 + 8], 3, s);
        } else if s < 16 {
            rc.bit(&mut self.choice, 1);
            rc.bit(&mut self.choice2, 0);
            rc.tree(&mut self.mid[ps * 8..ps * 8 + 8], 3, s - 8);
        } else {
            rc.bit(&mut self.choice, 1);
            rc.bit(&mut self.choice2, 1);
            rc.tree(&mut self.high, 8, s - 16);
        }
    }
}
type LenPrices = Box<[[u32; 272]; 16]>;

#[derive(Clone)]
struct State {
    is_match: [[u16; 16]; 12],
    is_rep: [u16; 12],
    g0: [u16; 12],
    g1: [u16; 12],
    g2: [u16; 12],
    rep0long: [[u16; 16]; 12],
    slot: [[u16; 64]; 4],
    spec: [u16; 128],
    align: [u16; 16],
    len: LenEnc,
    rep_len: LenEnc,
    lit: Vec<u16>,
    state: usize,
    reps: [u32; 4], // distance (1 based)
}
impl State {
    fn new(p: &LzmaProps) -> Self {
        State {
            is_match: [[INIT; 16]; 12],
            is_rep: [INIT; 12],
            g0: [INIT; 12],
            g1: [INIT; 12],
            g2: [INIT; 12],
            rep0long: [[INIT; 16]; 12],
            slot: [[INIT; 64]; 4],
            spec: [INIT; 128],
            align: [INIT; 16],
            len: LenEnc::new(),
            rep_len: LenEnc::new(),
            lit: vec![INIT; 0x300 << (p.lc + p.lp)],
            state: 0,
            reps: [1; 4],
        }
    }
}

#[derive(Clone, Copy)]
struct Opt {
    price: u32,
    state: u8,
    /// 0: normal, 1: LIT then rep0, >1: match of extra-1, LIT, rep0
    extra: u16,
    len: u32,
    dist: u32,
    reps: [u32; 4],
}

static PRICES: std::sync::OnceLock<[u32; 128]> = std::sync::OnceLock::new();
fn prices() -> &'static [u32; 128] {
    PRICES.get_or_init(|| {
        let mut t = [0u32; 128];
        for i in 0..128u32 {
            let mut w = (i << 4) + 8;
            let mut bits = 0;
            for _ in 0..4 {
                w = w * w;
                bits <<= 1;
                while w >= 1 << 16 {
                    w >>= 1;
                    bits += 1;
                }
            }
            t[i as usize] = (11 << 4) - 15 - bits;
        }
        t
    })
}
#[inline(always)]
fn pr(t: &[u32; 128], p: u16, b: u32) -> u32 {
    t[((p as u32 ^ (0u32.wrapping_sub(b) & 2047)) >> 4) as usize & 127]
}
#[inline(always)]
fn p0(t: &[u32; 128], p: u16) -> u32 {
    t[(p >> 4) as usize & 127]
}
#[inline(always)]
fn p1(t: &[u32; 128], p: u16) -> u32 {
    t[((p ^ 2047) >> 4) as usize & 127]
}
#[inline]
fn lit_price(t: &[u32; 128], probs: &[u16; 0x300], sym: u8) -> u32 {
    let mut s = sym as usize | 0x100;
    let mut r = 0;
    while s > 1 {
        r += pr(t, probs[s >> 1], s as u32 & 1);
        s >>= 1;
    }
    r
}
#[inline]
fn lit_price_m(t: &[u32; 128], probs: &[u16; 0x300], sym: u8, mut mb: u32) -> u32 {
    let mut offs = 0x100u32;
    let mut s = sym as u32 | 0x100;
    let mut r = 0;
    while s < 0x10000 {
        mb <<= 1;
        r += pr(t, probs[((offs + (mb & offs) + (s >> 8)) as usize).min(0x2ff)], s >> 7 & 1);
        s <<= 1;
        offs &= !(mb ^ s);
    }
    r
}
#[inline(always)]
fn slot_of(d: u32) -> u32 {
    if d < 4 {
        return d;
    }
    let n = 31 - d.leading_zeros();
    n * 2 + (d >> (n - 1) & 1)
}
#[inline(always)]
fn lps(len: usize) -> usize {
    (len - 2).min(3)
}
const NEXT_LIT: [u8; 12] = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 4, 5];
const NEXT_MATCH: [u8; 12] = [7, 7, 7, 7, 7, 7, 7, 10, 10, 10, 10, 10];
const NEXT_REP: [u8; 12] = [8, 8, 8, 8, 8, 8, 8, 11, 11, 11, 11, 11];
const NEXT_SHORT: [u8; 12] = [9, 9, 9, 9, 9, 9, 9, 11, 11, 11, 11, 11];

pub(crate) struct Encoder<'a> {
    props: LzmaProps,
    st: State,
    rc: RangeEnc,
    mf: Finder<'a>,
    /// Input window; either the whole block or a sliding buffer.
    win: std::borrow::Cow<'a, [u8]>,
    src: Option<&'a mut dyn Read>,
    end: usize,
    src_eof: bool,
    /// Next byte the match finder will look at.
    mf_at: usize,
    /// How far the match finder is ahead of the encoder.
    ahead: usize,
    /// Position since the last dictionary reset, for contexts.
    pos: u64,
    matches: Vec<u32>,
    longest: usize,
    opt: Vec<Opt>,
    opt_cur: usize,
    opt_end: usize,
    dist_prices: Box<[[u32; 128]; 4]>,
    slot_prices: [[u32; 64]; 4],
    align_prices: [u32; 16],
    len_prices: LenPrices,
    rep_len_prices: LenPrices,
    match_count: u32,
    rep_count: i32,
    dist_slots: usize,
    t: &'static [u32; 128],
}

impl<'a> Encoder<'a> {
    fn build(props: LzmaProps, mf: Finder<'a>, win: std::borrow::Cow<'a, [u8]>, src: Option<&'a mut dyn Read>) -> Self {
        let end = if src.is_some() { 0 } else { win.len() };
        let mut ds = 7;
        while ds < 32 && (props.dict as u64) > 1u64 << ds {
            ds += 1;
        }
        let mut e = Encoder {
            props,
            st: State::new(&props),
            rc: RangeEnc::new(),
            mf,
            end,
            src_eof: src.is_none(),
            win,
            src,
            mf_at: 0,
            ahead: 0,
            pos: 0,
            matches: Vec::with_capacity(600),
            longest: 0,
            opt: vec![Opt { price: INF, state: 0, extra: 0, len: 0, dist: 0, reps: [0; 4] }; NOPTS + 300],
            opt_cur: 0,
            opt_end: 0,
            dist_prices: Box::new([[0; 128]; 4]),
            slot_prices: [[0; 64]; 4],
            align_prices: [0; 16],
            len_prices: Box::new([[0; 272]; 16]),
            rep_len_prices: Box::new([[0; 272]; 16]),
            match_count: 0,
            rep_count: REP_COUNT,
            dist_slots: ds * 2,
            t: prices(),
        };
        e.refresh_all();
        e
    }
    fn refresh_all(&mut self) {
        if self.props.optimal {
            self.fill_dist();
            self.fill_len(false);
            self.fill_len(true);
        }
        self.match_count = 0;
        self.rep_count = REP_COUNT;
    }
    /// Keep at least `NOPTS + 300` bytes of lookahead, sliding if necessary.
    fn feed(&mut self) -> io::Result<()> {
        const LOOK: usize = NOPTS + 600;
        let Some(src) = self.src.as_mut() else { return Ok(()) };
        if self.src_eof || self.end - self.mf_at >= LOOK {
            return Ok(());
        }
        let win = self.win.to_mut();
        let keep = self.props.dict as usize + NOPTS + 300;
        if win.len() - self.end < LOOK && self.mf_at > keep {
            let cut = self.mf_at - keep;
            win.copy_within(cut..self.end, 0);
            self.end -= cut;
            self.mf_at -= cut;
        }
        while self.end - self.mf_at < LOOK && !self.src_eof {
            let e = self.end;
            let n = src.read(&mut win[e..])?;
            self.end += n;
            self.src_eof = n == 0;
        }
        Ok(())
    }
    #[inline]
    fn avail(&self) -> usize {
        self.end - self.mf_at
    }
    fn at_end(&self) -> bool {
        self.ahead == 0 && self.mf_at == self.end
    }
    fn move_pos(&mut self, n: usize) {
        if n > 0 {
            self.mf.skip(&self.win, self.mf_at, self.end, n);
            self.mf_at += n;
            self.ahead += n;
        }
    }
    /// Advance the match finder by one and return the longest match length.
    #[inline]
    fn read_matches(&mut self) -> usize {
        self.mf.get(&self.win, self.mf_at, self.end, &mut self.matches);
        self.mf_at += 1;
        self.ahead += 1;
        let n = self.matches.len();
        if n == 0 {
            return 0;
        }
        let mut len = self.matches[n - 2] as usize;
        if len == self.props.fb {
            let c = self.mf_at - 1;
            let m = c - self.matches[n - 1] as usize - 1;
            let lim = (self.end - c).min(MAXLEN);
            len = common(&self.win[c..c + lim], &self.win[m..m + lim], len);
        }
        len
    }
    fn lit_ctx(&self, pos: u64, prev: u8) -> usize {
        let lp = (pos as usize) & ((1 << self.props.lp) - 1);
        0x300 * ((lp << self.props.lc) + (prev as usize >> (8 - self.props.lc)))
    }
    #[inline]
    fn lits(&self, pos: u64, prev: u8) -> &[u16; 0x300] {
        let c = self.lit_ctx(pos, prev);
        (&self.st.lit[c..c + 0x300]).try_into().unwrap()
    }
    fn fill_len(&mut self, rep: bool) {
        let t = self.t;
        let (e, out) = if rep { (&self.st.rep_len, &mut self.rep_len_prices) } else { (&self.st.len, &mut self.len_prices) };
        let a = p0(t, e.choice);
        let b = p1(t, e.choice);
        let c = b + p0(t, e.choice2);
        let d = b + p1(t, e.choice2);
        let tree = |tr: &[u16], bits: u32, s: usize| {
            let mut s = s | 1 << bits;
            let mut r = 0;
            while s > 1 {
                r += pr(t, tr[s >> 1], s as u32 & 1);
                s >>= 1;
            }
            r
        };
        for ps in 0..1usize << self.props.pb {
            for i in 0..8 {
                out[ps][i] = a + tree(&e.low[ps * 8..ps * 8 + 8], 3, i);
                out[ps][i + 8] = c + tree(&e.mid[ps * 8..ps * 8 + 8], 3, i);
            }
        }
        let top = (self.props.fb + 1).max(18) - 2;
        for i in 16..=top.min(271) {
            out[0][i] = d + tree(&e.high, 8, i - 16);
        }
        for ps in 1..1usize << self.props.pb {
            let (x, y) = out.split_at_mut(ps);
            y[0][16..].copy_from_slice(&x[0][16..]);
        }
    }
    fn fill_dist(&mut self) {
        let t = self.t;
        self.match_count = 0;
        let rprice = |tr: &[u16], bits: u32, mut s: u32| {
            let mut m = 1usize;
            let mut r = 0;
            for _ in 0..bits {
                let b = s & 1;
                s >>= 1;
                r += pr(t, tr[m], b);
                m = m << 1 | b as usize;
            }
            r
        };
        for i in 0..16 {
            self.align_prices[i] = rprice(&self.st.align, 4, i as u32);
        }
        let mut temp = [0u32; 128];
        for i in 4..128u32 {
            let slot = slot_of(i);
            let n = (slot >> 1) - 1;
            let base = (2 | (slot & 1)) << n;
            temp[i as usize] = rprice(&self.st.spec[(base - slot) as usize..], n, i - base);
        }
        for l in 0..4 {
            let sp = &mut self.slot_prices[l];
            for s in 0..self.dist_slots.min(64) {
                let mut m = s | 64;
                let mut r = 0;
                while m > 1 {
                    r += pr(t, self.st.slot[l][m >> 1], m as u32 & 1);
                    m >>= 1;
                }
                if s >= 14 {
                    r += ((s as u32 >> 1) - 1 - 4) << 4;
                }
                sp[s] = r;
            }
            for i in 0..128 {
                self.dist_prices[l][i] = sp[slot_of(i as u32) as usize] + temp[i];
            }
        }
    }
    #[inline]
    fn dist_price(&self, dist: u32, len: usize) -> u32 {
        let l = lps(len);
        if dist < 128 {
            self.dist_prices[l][dist as usize]
        } else {
            self.slot_prices[l][slot_of(dist) as usize & 63] + self.align_prices[dist as usize & 15]
        }
    }
    #[inline]
    fn pure_rep(&self, i: usize, st: usize, ps: usize) -> u32 {
        let t = self.t;
        let g0 = self.st.g0[st];
        if i == 0 {
            return p0(t, g0) + p1(t, self.st.rep0long[st][ps]);
        }
        let r = p1(t, g0);
        let g1 = self.st.g1[st];
        if i == 1 {
            r + p0(t, g1)
        } else {
            r + p1(t, g1) + pr(t, self.st.g2[st], i as u32 - 2)
        }
    }
    #[inline]
    fn rep0_after(&self, st: usize, ps: usize) -> u32 {
        let t = self.t;
        p1(t, self.st.is_match[st][ps]) + p1(t, self.st.rep0long[st][ps]) + p1(t, self.st.is_rep[st]) + p0(t, self.st.g0[st])
    }
    fn backward(&mut self, mut cur: usize) -> (usize, u32) {
        let mut wr = cur + 1;
        self.opt_end = wr;
        loop {
            let Opt { mut dist, len, extra, .. } = self.opt[cur];
            let (mut len, extra) = (len as usize, extra as usize);
            cur -= len;
            if extra > 0 {
                wr -= 1;
                self.opt[wr].len = len as u32;
                cur -= extra;
                len = extra;
                if extra == 1 {
                    self.opt[wr].dist = dist;
                    dist = LIT;
                } else {
                    self.opt[wr].dist = 0;
                    len -= 1;
                    wr -= 1;
                    self.opt[wr].dist = LIT;
                    self.opt[wr].len = 1;
                }
            }
            if cur == 0 {
                self.opt_cur = wr;
                return (len, dist);
            }
            wr -= 1;
            self.opt[wr].dist = dist;
            self.opt[wr].len = len as u32;
        }
    }
    #[inline]
    fn relax(&mut self, i: usize, price: u32, len: usize, dist: u32, extra: usize) {
        let o = &mut self.opt[i];
        if price < o.price {
            o.price = price;
            o.len = len as u32;
            o.dist = dist;
            o.extra = extra as u16;
        }
    }

    /// Returns (length, back) for the next symbol, planning further ones
    /// into `opt`.
    fn optimum(&mut self) -> (usize, u32) {
        if self.opt_cur != self.opt_end {
            let o = self.opt[self.opt_cur];
            self.opt_cur += 1;
            return (o.len as usize, o.dist);
        }
        self.opt_cur = 0;
        self.opt_end = 0;
        let t = self.t;
        let fb = self.props.fb;
        let pb_mask = (1u64 << self.props.pb) - 1;
        let main = if self.ahead == 0 { self.read_matches() } else { self.longest };
        let full = self.avail() + 1;
        if full < 2 {
            return (1, LIT);
        }
        let avail = full.min(MAXLEN);
        let c = self.mf_at - 1;
        let mut position = self.pos;
        let mut reps = self.st.reps;
        let mut rl = [0usize; 4];
        let mut rmax = 0;
        for i in 0..4 {
            let m = c.wrapping_sub(reps[i] as usize);
            if reps[i] as u64 > self.pos || self.win[c] != self.win[m] || self.win[c + 1] != self.win[m + 1] {
                continue;
            }
            rl[i] = common(&self.win[c..c + avail], &self.win[m..m + avail], 2);
            if rl[i] > rl[rmax] {
                rmax = i;
            }
        }
        if rl[rmax] >= fb {
            let l = rl[rmax];
            self.move_pos(l - 1);
            return (l, rmax as u32);
        }
        if main >= fb {
            let d = self.matches[self.matches.len() - 1] + 4;
            self.move_pos(main - 1);
            return (main, d);
        }
        let cur_b = self.win[c];
        let r0 = reps[0] as usize;
        let mat_b = if r0 as u64 <= self.pos { self.win[c - r0] } else { !cur_b };
        let mut last = rl[rmax].max(main);
        if last < 2 && cur_b != mat_b {
            return (1, LIT);
        }
        let st0 = self.st.state;
        self.opt[0].state = st0 as u8;
        let ps = (position & pb_mask) as usize;
        let prev = if self.pos > 0 { self.win[c - 1] } else { 0 };
        {
            let probs = self.lits(position, prev);
            self.opt[1].price = p0(t, self.st.is_match[st0][ps]) + if st0 >= 7 { lit_price_m(t, probs, cur_b, mat_b as u32) } else { lit_price(t, probs, cur_b) };
        }
        self.opt[1].dist = LIT;
        self.opt[1].extra = 0;
        let match_price = p1(t, self.st.is_match[st0][ps]);
        let rep_price = match_price + p1(t, self.st.is_rep[st0]);
        if mat_b == cur_b && rl[0] == 0 {
            let sp = rep_price + p0(t, self.st.g0[st0]) + p0(t, self.st.rep0long[st0][ps]);
            if sp < self.opt[1].price {
                self.opt[1].price = sp;
                self.opt[1].dist = 0;
            }
            if last < 2 {
                return (1, self.opt[1].dist);
            }
        }
        self.opt[1].len = 1;
        self.opt[0].reps = reps;
        for i in 0..4 {
            if rl[i] < 2 {
                continue;
            }
            let p = rep_price + self.pure_rep(i, st0, ps);
            for l in (2..=rl[i]).rev() {
                let q = p + self.rep_len_prices[ps][l - 2];
                self.relax(l, q, l, i as u32, 0);
            }
        }
        let mut len = (rl[0] + 1).max(2);
        if len <= main {
            let base = match_price + p0(t, self.st.is_rep[st0]);
            let mut o = 0;
            while len > self.matches[o] as usize {
                o += 2;
            }
            loop {
                let d = self.matches[o + 1];
                let q = base + self.len_prices[ps][len - 2] + self.dist_price(d, len);
                self.relax(len, q, len, d + 4, 0);
                if len == self.matches[o] as usize {
                    o += 2;
                    if o == self.matches.len() {
                        break;
                    }
                }
                len += 1;
            }
        }
        let mut cur = 0;
        loop {
            cur += 1;
            if cur == last {
                break;
            }
            if cur >= NOPTS - 64 {
                let mut best = cur;
                let mut price = self.opt[cur].price;
                for j in cur + 1..=last {
                    if price >= self.opt[j].price {
                        price = self.opt[j].price;
                        best = j;
                    }
                }
                self.move_pos(best - cur);
                cur = best;
                break;
            }
            let mut new_len = self.read_matches();
            if new_len >= fb {
                self.longest = new_len;
                break;
            }
            position += 1;
            let co = self.opt[cur];
            let mut prev = cur - co.len as usize;
            let state;
            if co.len == 1 {
                let s = self.opt[prev].state as usize;
                state = if co.dist == 0 { NEXT_SHORT[s] } else { NEXT_LIT[s] } as usize;
                if co.dist == LIT || co.dist == 0 {
                    reps = self.opt[prev].reps;
                }
            } else {
                let d = co.dist;
                if co.extra > 0 {
                    prev -= co.extra as usize;
                    state = if co.extra == 1 { if d < 4 { 8 } else { 7 } } else { 8 };
                } else {
                    let s = self.opt[prev].state as usize;
                    state = if d < 4 { NEXT_REP[s] } else { NEXT_MATCH[s] } as usize;
                }
                let r = self.opt[prev].reps;
                reps = match d {
                    0 => r,
                    1 => [r[1], r[0], r[2], r[3]],
                    2 => [r[2], r[0], r[1], r[3]],
                    3 => [r[3], r[0], r[1], r[2]],
                    _ => [d - 3, r[0], r[1], r[2]],
                };
            }
            self.opt[cur].state = state as u8;
            self.opt[cur].reps = reps;
            let c = self.mf_at - 1;
            let cur_b = self.win[c];
            let r0 = reps[0] as usize;
            let mat_b = if r0 as u64 <= position { self.win[c - r0] } else { !cur_b };
            let ps = (position & pb_mask) as usize;
            let match_price = co.price + p1(t, self.st.is_match[state][ps]);
            let mut lit_p = co.price + p0(t, self.st.is_match[state][ps]);
            let mut next_lit = false;
            let nprice = self.opt[cur + 1].price;
            if nprice < INF && mat_b == cur_b || lit_p > nprice {
                lit_p = 0;
            } else {
                let probs = self.lits(position, self.win[c - 1]);
                lit_p += if state >= 7 { lit_price_m(t, probs, cur_b, mat_b as u32) } else { lit_price(t, probs, cur_b) };
                if lit_p < nprice {
                    let n = &mut self.opt[cur + 1];
                    n.price = lit_p;
                    n.len = 1;
                    n.dist = LIT;
                    n.extra = 0;
                    next_lit = true;
                }
            }
            let rep_price = match_price + p1(t, self.st.is_rep[state]);
            let avail_full = (self.avail() + 1).min(NOPTS - 1 - cur);
            {
                let n = self.opt[cur + 1];
                if state < 7 && mat_b == cur_b && rep_price < n.price && (n.len < 2 || n.dist != 0) {
                    let sp = rep_price + p0(t, self.st.g0[state]) + p0(t, self.st.rep0long[state][ps]);
                    if sp < n.price {
                        let n = &mut self.opt[cur + 1];
                        n.price = sp;
                        n.len = 1;
                        n.dist = 0;
                        n.extra = 0;
                        next_lit = false;
                    }
                }
            }
            if avail_full < 2 {
                continue;
            }
            let avail = avail_full.min(fb);
            // literal, then rep0
            if !next_lit && lit_p != 0 && mat_b != cur_b && avail_full > 2 && r0 as u64 <= position {
                let m = c - r0;
                if self.win[c + 1] == self.win[m + 1] && self.win[c + 2] == self.win[m + 2] {
                    let lim = (fb + 1).min(avail_full);
                    let l = common(&self.win[c..c + lim], &self.win[m..m + lim], 3);
                    let s2 = NEXT_LIT[state] as usize;
                    let ps2 = ((position + 1) & pb_mask) as usize;
                    let p = lit_p + self.rep0_after(s2, ps2) + self.rep_len_prices[ps2][l - 1 - 2];
                    last = last.max(cur + l);
                    self.relax(cur + l, p, l - 1, 0, 1);
                }
            }
            let mut start = 2;
            for ri in 0..4 {
                let r = reps[ri] as usize;
                if r as u64 > position {
                    continue;
                }
                let m = c - r;
                if self.win[c] != self.win[m] || self.win[c + 1] != self.win[m + 1] {
                    continue;
                }
                let l = common(&self.win[c..c + avail], &self.win[m..m + avail], 2);
                last = last.max(cur + l);
                let p = rep_price + self.pure_rep(ri, state, ps);
                for k in (2..=l).rev() {
                    let q = p + self.rep_len_prices[ps][k - 2];
                    self.relax(cur + k, q, k, ri as u32, 0);
                }
                if ri == 0 {
                    start = l + 1;
                }
                let p = p + self.rep_len_prices[ps][l - 2];
                self.then_lit_rep0(cur, c, m, l, avail_full, position, NEXT_REP[state] as usize, 5, p, ri as u32, &mut last);
            }
            if new_len > avail {
                new_len = avail;
                let mut n = 0;
                while new_len > self.matches[n] as usize {
                    n += 2;
                }
                self.matches[n] = new_len as u32;
                self.matches.truncate(n + 2);
            }
            if new_len >= start {
                let base = match_price + p0(t, self.st.is_rep[state]);
                last = last.max(cur + new_len);
                let mut o = 0;
                while start > self.matches[o] as usize {
                    o += 2;
                }
                let mut len = start;
                let mut d = self.matches[o + 1];
                loop {
                    let p = base + self.len_prices[ps][len - 2] + self.dist_price(d, len);
                    self.relax(cur + len, p, len, d + 4, 0);
                    if len == self.matches[o] as usize {
                        self.then_lit_rep0(cur, c, c - d as usize - 1, len, avail_full, position, NEXT_MATCH[state] as usize, 4, p, d + 4, &mut last);
                        o += 2;
                        if o == self.matches.len() {
                            break;
                        }
                        d = self.matches[o + 1];
                    }
                    len += 1;
                }
            }
        }
        for o in &mut self.opt[1..=last] {
            o.price = INF;
        }
        self.backward(cur)
    }
    /// Price "match of `l`, one literal, rep0" as a single step.
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn then_lit_rep0(&mut self, cur: usize, c: usize, m: usize, l: usize, avail_full: usize, position: u64, s2: usize, s3: usize, price: u32, dist: u32, last: &mut usize) {
        let lim = (l + 1 + self.props.fb).min(avail_full);
        let l2 = l + 3;
        if l2 > lim || self.win[c + l2 - 2] != self.win[m + l2 - 2] || self.win[c + l2 - 1] != self.win[m + l2 - 1] {
            return;
        }
        let l2 = common(&self.win[c..c + lim], &self.win[m..m + lim], l2) - l;
        let t = self.t;
        let pbm = (1u64 << self.props.pb) - 1;
        let ps2 = ((position + l as u64) & pbm) as usize;
        let ps3 = (ps2 + 1) & pbm as usize;
        let probs = self.lits(position + l as u64, self.win[c + l - 1]);
        let p = price + p0(t, self.st.is_match[s2][ps2]) + lit_price_m(t, probs, self.win[c + l], self.win[m + l] as u32) + self.rep0_after(s3, ps3) + self.rep_len_prices[ps3][l2 - 1 - 2];
        *last = (*last).max(cur + l + l2);
        self.relax(cur + l + l2, p, l2 - 1, dist, l + 1);
    }

    fn fast(&mut self) -> (usize, u32) {
        let change = |small: u32, big: u32| big >> 7 > small;
        let mut main = if self.ahead == 0 { self.read_matches() } else { self.longest };
        let avail = (self.avail() + 1).min(MAXLEN);
        if avail < 2 {
            return (1, LIT);
        }
        let fb = self.props.fb;
        let c = self.mf_at - 1;
        let (mut rlen, mut ri) = (0, 0);
        for i in 0..4 {
            let r = self.st.reps[i] as usize;
            if r as u64 > self.pos {
                continue;
            }
            let l = common(&self.win[c..c + avail], &self.win[c - r..c - r + avail], 0);
            if l < 2 {
                continue;
            }
            if l >= fb {
                self.move_pos(l - 1);
                return (l, i as u32);
            }
            if l > rlen {
                rlen = l;
                ri = i;
            }
        }
        let mut n = self.matches.len();
        if main >= fb {
            let d = self.matches[n - 1] + 4;
            self.move_pos(main - 1);
            return (main, d);
        }
        let mut md = 0;
        if main >= 2 {
            md = self.matches[n - 1];
            while n > 2 {
                if main != self.matches[n - 4] as usize + 1 || !change(self.matches[n - 3], md) {
                    break;
                }
                n -= 2;
                main -= 1;
                md = self.matches[n - 1];
            }
            if main == 2 && md >= 0x80 {
                main = 1;
            }
        }
        if rlen >= 2 && (rlen + 1 >= main || rlen + 2 >= main && md >= 1 << 9 || rlen + 3 >= main && md >= 1 << 15) {
            self.move_pos(rlen - 1);
            return (rlen, ri as u32);
        }
        if main < 2 || avail <= 2 {
            return (1, LIT);
        }
        let l1 = self.read_matches();
        self.longest = l1;
        if l1 >= 2 {
            let nd = self.matches[self.matches.len() - 1];
            if l1 >= main && nd < md || l1 == main + 1 && !change(md, nd) || l1 > main + 1 || l1 + 1 >= main && main >= 3 && change(nd, md) {
                return (1, LIT);
            }
        }
        let c = self.mf_at - 1;
        for i in 0..4 {
            let r = self.st.reps[i] as usize;
            if r as u64 > self.pos {
                continue;
            }
            let lim = (main - 1).max(2);
            if self.win[c..c + lim] == self.win[c - r..c - r + lim] {
                return (1, LIT);
            }
        }
        self.move_pos(main - 2);
        (main, md + 4)
    }

    /// Encode until the input ends or the limits are near. Returns the number
    /// of input bytes consumed.
    fn code(&mut self, max_unpack: usize, max_pack: usize) -> io::Result<usize> {
        let start = self.pos;
        let pb_mask = (1u64 << self.props.pb) - 1;
        loop {
            if self.opt_cur == self.opt_end {
                self.feed()?;
                if self.at_end() {
                    break;
                }
                let n = (self.pos - start) as usize;
                if n + NOPTS + 300 >= max_unpack || self.rc.pending() + NOPTS * 8 >= max_pack {
                    break;
                }
                if self.props.optimal {
                    if self.match_count >= 64 {
                        self.fill_dist();
                        self.fill_len(false);
                    }
                    if self.rep_count <= 0 {
                        self.rep_count = REP_COUNT;
                        self.fill_len(true);
                    }
                }
            }
            let (len, back) = if self.props.optimal { self.optimum() } else { self.fast() };
            let c = self.mf_at - self.ahead;
            let ps = (self.pos & pb_mask) as usize;
            let s = self.st.state;
            if back == LIT {
                self.rc.bit(&mut self.st.is_match[s][ps], 0);
                let prev = if self.pos > 0 { self.win[c - 1] } else { 0 };
                let ctx = self.lit_ctx(self.pos, prev);
                let probs = &mut self.st.lit[ctx..ctx + 0x300];
                let sym = self.win[c] as u32 | 0x100;
                if s < 7 {
                    let mut m = 1usize;
                    for i in (0..8).rev() {
                        let b = sym >> i & 1;
                        self.rc.bit(&mut probs[m], b);
                        m = m << 1 | b as usize;
                    }
                } else {
                    let mut mb = self.win[c - self.st.reps[0] as usize] as u32;
                    let mut offs = 0x100u32;
                    let mut y = sym;
                    while y < 0x10000 {
                        mb <<= 1;
                        self.rc.bit(&mut probs[(offs + (mb & offs) + (y >> 8)) as usize], y >> 7 & 1);
                        y <<= 1;
                        offs &= !(mb ^ y);
                    }
                }
                self.st.state = NEXT_LIT[s] as usize;
            } else {
                self.rc.bit(&mut self.st.is_match[s][ps], 1);
                if back < 4 {
                    self.rc.bit(&mut self.st.is_rep[s], 1);
                    if back == 0 {
                        self.rc.bit(&mut self.st.g0[s], 0);
                        self.rc.bit(&mut self.st.rep0long[s][ps], (len != 1) as u32);
                    } else {
                        self.rc.bit(&mut self.st.g0[s], 1);
                        let r = self.st.reps;
                        if back == 1 {
                            self.rc.bit(&mut self.st.g1[s], 0);
                            self.st.reps = [r[1], r[0], r[2], r[3]];
                        } else {
                            self.rc.bit(&mut self.st.g1[s], 1);
                            self.rc.bit(&mut self.st.g2[s], back - 2);
                            self.st.reps = if back == 2 { [r[2], r[0], r[1], r[3]] } else { [r[3], r[0], r[1], r[2]] };
                        }
                    }
                    if len == 1 {
                        self.st.state = NEXT_SHORT[s] as usize;
                    } else {
                        self.st.rep_len.encode(&mut self.rc, len, ps);
                        self.rep_count -= 1;
                        self.st.state = NEXT_REP[s] as usize;
                    }
                } else {
                    self.rc.bit(&mut self.st.is_rep[s], 0);
                    self.st.state = NEXT_MATCH[s] as usize;
                    self.st.len.encode(&mut self.rc, len, ps);
                    let d = back - 4;
                    self.dist(d, len);
                    let r = self.st.reps;
                    self.st.reps = [d + 1, r[0], r[1], r[2]];
                    self.match_count += 1;
                }
            }
            self.pos += len as u64;
            self.ahead -= len;
        }
        Ok((self.pos - start) as usize)
    }
    fn dist(&mut self, d: u32, len: usize) {
        let slot = slot_of(d);
        self.rc.tree(&mut self.st.slot[lps(len)], 6, slot);
        if slot >= 4 {
            let n = (slot >> 1) - 1;
            let base = (2 | (slot & 1)) << n;
            if slot < 14 {
                self.rc.rtree(&mut self.st.spec[(base - slot) as usize..], n, d - base);
            } else {
                self.rc.direct((d - base) >> 4, n - 4);
                self.rc.rtree(&mut self.st.align, 4, d & 15);
            }
        }
    }
    fn end_marker(&mut self) {
        let ps = (self.pos & ((1 << self.props.pb) - 1)) as usize;
        let s = self.st.state;
        self.rc.bit(&mut self.st.is_match[s][ps], 1);
        self.rc.bit(&mut self.st.is_rep[s], 0);
        self.st.len.encode(&mut self.rc, 2, ps);
        self.dist(!0, 2);
    }
}

fn with_encoder<T>(props: LzmaProps, data: &[u8], f: impl FnOnce(Encoder) -> T) -> T {
    let w = props.walkers.min(16);
    if w > 0 && data.len() > 1 << 16 && props.bt && data.len() as u64 + (props.dict as u64) < u32::MAX as u64 {
        let son: Vec<AtomicU32> = zeroed_atomics((props.dict as usize + 1 + SLACK).min(data.len()) * 2);
        std::thread::scope(|s| {
            let (otx, owners) = sync_channel(8);
            let (mut to, mut lists, mut spare) = (vec![], vec![], vec![]);
            for _ in 0..w {
                let (ttx, trx) = sync_channel(QUEUE);
                let (ltx, lrx) = sync_channel(QUEUE);
                let (stx, srx) = sync_channel(QUEUE);
                let son = &son[..];
                s.spawn(move || walk_thread(props, data, son, trx, ltx, srx));
                to.push(ttx);
                lists.push(lrx);
                spare.push(stx);
            }
            s.spawn(move || hash_thread(props, data, otx, to));
            let cur = vec![(Vec::new(), 0); w];
            f(Encoder::build(props, Finder::Piped(Piped { owners, lists, owner: vec![], at: 0, cur, spare, _s: Default::default() }), data.into(), None))
        })
    } else {
        // Small blocks would spend much time on fresh, cold tables, so each
        // thread keeps its last ones.
        thread_local!(static KEEP: std::cell::RefCell<Option<MatchFinder>> = const { std::cell::RefCell::new(None) });
        let mf = match KEEP.take() {
            Some(m) if m.fits(&props) => m.restart(&props),
            _ => MatchFinder::new(&props),
        };
        let mut back = None;
        let r = f(Encoder::build(props, Finder::Own(mf, Some(&mut back)), data.into(), None));
        if let Some(m) = back.filter(|m| m.son.len() < 1 << 20) {
            KEEP.set(Some(m));
        }
        r
    }
}
/// Fresh zero pages from the system, untouched until used.
fn zeroed_atomics(n: usize) -> Vec<AtomicU32> {
    let v = std::mem::ManuallyDrop::new(vec![0u32; n]);
    // SAFETY: AtomicU32 has the size, alignment and validity of u32.
    unsafe { Vec::from_raw_parts(v.as_ptr() as *mut AtomicU32, v.len(), v.capacity()) }
}

/// Raw LZMA stream from a reader. The caller stores `props.blob()`.
pub fn lzma_encode(props: LzmaProps, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let win = vec![0u8; (props.dict as usize) + (props.dict as usize / 2).max(1 << 19) + 8192];
    let mut e = Encoder::build(props, Finder::Own(MatchFinder::new(&props), None), win.into(), Some(src));
    loop {
        let n = e.code(1 << 20, 1 << 22)?;
        // Everything but the undecided carry bytes can go out.
        out.write_all(&e.rc.out)?;
        e.rc.out.clear();
        if n == 0 {
            break;
        }
    }
    if props.end_marker {
        e.end_marker();
    }
    e.rc.flush();
    out.write_all(&e.rc.out)?;
    Ok(())
}
pub fn lzma_encode_mem(props: LzmaProps, data: &[u8]) -> Vec<u8> {
    with_encoder(props, data, |mut e| {
        while e.code(1 << 30, usize::MAX).unwrap_or(0) > 0 {}
        if props.end_marker {
            e.end_marker();
        }
        e.rc.flush();
        e.rc.out
    })
}

/// One independent LZMA2 block (starts with a dictionary reset, no end byte).
pub fn lzma2_block(props: LzmaProps, data: &[u8], stop: &dyn Fn(usize) -> bool) -> Vec<u8> {
    const MAX_UNPACK: usize = 1 << 21;
    const MAX_PACK: usize = 1 << 16;
    let mut out = Vec::with_capacity(data.len() / 3 + 64);
    if data.is_empty() {
        return out;
    }
    with_encoder(props, data, |mut e| {
        let mut at = 0;
        let mut need_state = true;
        let mut need_props = true;
        let mut first = true;
        while at < data.len() {
            let saved = e.st.clone();
            e.rc.reset();
            e.rc.out.clear();
            // Prices were computed from the state as it is, no refresh needed.
            let n = e.code(MAX_UNPACK, MAX_PACK).unwrap_or(0);
            e.rc.flush();
            let pack = e.rc.out.len();
            if pack + 6 < n + 3 * n.div_ceil(1 << 16) && pack <= MAX_PACK {
                let mode = if first { 3 } else if need_props { 2 } else if need_state { 1 } else { 0 };
                out.push(0x80 | mode << 5 | ((n - 1) >> 16) as u8);
                out.extend_from_slice(&((n - 1) as u16).to_be_bytes());
                out.extend_from_slice(&((pack - 1) as u16).to_be_bytes());
                if mode >= 2 {
                    out.push(props.blob()[0]);
                }
                out.extend_from_slice(&e.rc.out);
                need_state = false;
                need_props = false;
            } else {
                let mut rest = &data[at..at + n];
                let mut head = first;
                while !rest.is_empty() {
                    let k = rest.len().min(1 << 16);
                    out.push(if head { 1 } else { 2 });
                    head = false;
                    out.extend_from_slice(&((k - 1) as u16).to_be_bytes());
                    out.extend_from_slice(&rest[..k]);
                    rest = &rest[k..];
                }
                // A copy chunk leaves the decoder's LZMA state untouched, but
                // the next LZMA chunk must reset it, so start from scratch.
                let _ = saved;
                e.st = State::new(&props);
                e.refresh_all();
                need_state = true;
            }
            first = false;
            at += n;
            if stop(n) {
                break;
            }
        }
    });
    out
}

/// How a stream is cut into blocks and how many are coded at once.
#[derive(Clone, Copy, Debug)]
pub struct Lzma2Opts {
    pub props: LzmaProps,
    pub block: u64,
    pub threads: usize,
}
impl Lzma2Opts {
    pub fn new(props: LzmaProps, threads: usize) -> Self {
        let block = ((props.dict as u64) * 4).clamp(1 << 20, 1 << 28).max(props.dict as u64);
        Lzma2Opts { props, block, threads: threads.max(1) }
    }
    /// Workers that fit in half of physical memory.
    pub fn workers(&self, size: Option<u64>) -> usize {
        let blocks = size.map_or(u64::MAX, |s| s.div_ceil(self.block)).max(1);
        let per = self.props.mem() + self.block + self.block / 2;
        let fit = (crate::util::physical_memory() / 2 / per).max(1);
        // One block with walkers keeps about three processors busy. Fewer
        // blocks at once also means less memory.
        let t = if self.props.bt { (self.threads as u64).div_ceil(3) } else { self.threads as u64 };
        blocks.min(fit).min(t).max(1) as usize
    }
    /// Walkers per block, given the number of blocks at once.
    pub fn walkers(&self, workers: usize) -> usize {
        if self.threads < 2 || !self.props.bt { 0 } else { (self.threads / workers.max(1)).clamp(2, 4) }
    }
}

pub fn lzma2_encode(o: Lzma2Opts, size: Option<u64>, src: &mut dyn Read, out: &mut dyn Write) -> Result<()> {
    let workers = o.workers(size);
    let mut props = o.props;
    props.walkers = o.walkers(workers);
    super::par::ordered(workers, src, o.block as usize, move |b| Ok(lzma2_block(props, &b, &|_| false)), out)?;
    out.write_all(&[0])?;
    Ok(())
}
