//! Methods 0x02..=0x07: LZW-style LZ78 (`0x40b5f1` init, `0x40b8df` run,
//! `0x40ba80` dictionary pruning in UnUHARC 0.6b).  Hidden compressor switch
//! `-mw`.
//!
//! Dictionary: `N = 1 << (method + 8)` entries of 5 bytes (`u16 link`,
//! `u16 parent`, `u8 char`).  Entries `0..=255` are the single bytes, code
//! `0x100` = reset, `0x101` = long run.  The first free code after a reset is
//! `0x101`; the code width starts at 9 bits and grows when `next == 1 << bits`.
//!
//! Bit input is MSB first through a 32-bit accumulator (`0x40b704`).
//!
//! Code reading (`0x40b7f3`), with `top = 1 << bits`:
//!
//! * read `x` in `bits-1` bits; if `x + 1 >= top - (next + 1)` one more bit
//!   selects `top - 1 - x` instead of `x` (two codes share a short prefix);
//! * "literal mode" (`lit != 0`, only when `bits != 9`): a flag bit precedes
//!   every code: `0` = 8-bit literal (`lit += 15`), `1` = code as above plus
//!   `0x100` (`lit >>= 1`).  Literal mode is entered (`lit = 1`) whenever a
//!   plain code below `0x100` is read with `bits != 9`.
//!
//! Decoding is classic LZW: a code `<= next` emits its string (KwKwK case
//! when `code == next` and a previous code exists), then entry `next` =
//! (prev, first char of the current string) is added if `prev != 0x100`;
//! `next` is incremented even when nothing is added.  Codes `> next` are
//! silently skipped.  Code `0x101` is a run of `256 + n` copies of an 8-bit
//! byte (`0x40b757`, `n` coded with a 1/2/3-bit prefix and 8/12/16/32 bits),
//! which does not touch `prev`.
//!
//! When the dictionary is full (`next == N`) `0x40ba80` deletes every leaf
//! entry, compacts the survivors breadth-first towards the low indices (parent
//! before child), shrinks the code width while `1 << (bits-1) >= next`, and
//! sets `prev = 0x100`, `next -= 1`.
//!
//! The decoder ignores file boundaries; the whole solid stream is one LZW
//! stream.
//!
//! Speed-ups over a literal transcription (the output is the same):
//!
//! * every entry also records where its string was last written to the output
//!   (`off`, `slen`), so emitting a code is a copy from earlier output rather
//!   than a walk up the parent chain.  An entry's string is the previous
//!   code's string plus one byte, which is exactly what the output holds there
//!   when the two emissions are adjacent (no run in between); otherwise the
//!   entry is marked unknown (`slen == 0`) and the chain walk is used.  Moved
//!   entries take their records with them; the pruning keeps every surviving
//!   string intact.
//! * bits are taken from a 32-bit big-endian window at the current bit
//!   position, with a separate count of bits consumed, instead of a byte loop.

use super::DecodeError;
use std::hint::select_unpredictable;

const NONE: u16 = 0x100;

/// MSB-first bit reader.  `bits` counts the bits consumed; reads past the
/// end yield zeros, and the original's "read a byte past the end" error flag
/// corresponds to `ceil(bits / 8) > input.len()`.
struct BitReader<'a> {
    input: &'a [u8],
    bits: u64,
}

impl BitReader<'_> {
    /// `0x40af5c` sets [0x422b90] = 3 on the first byte read past the end; the
    /// main loop stops at its next check.
    fn exhausted(&self) -> bool {
        self.bits.div_ceil(8) > self.input.len() as u64
    }

    /// The next `n` (1..=25) bits, MSB first, without consuming them.
    #[inline]
    fn peek(&self, n: u32) -> u32 {
        let i = (self.bits >> 3) as usize;
        let w = match self.input.get(i..i.saturating_add(4)) {
            Some(&[a, b, c, d]) => u32::from_be_bytes([a, b, c, d]),
            _ => (0..4).fold(0, |w, k| (w << 8) | *self.input.get(i + k).unwrap_or(&0) as u32),
        };
        // bit offset <= 7, so offset + n <= 32 bits fit the window
        (w << (self.bits & 7)) >> (32 - n)
    }

    #[inline]
    fn skip(&mut self, n: u32) {
        self.bits += n as u64;
    }

    /// `0x40b704`: read `n` (1..=16) bits, MSB first.
    #[inline]
    fn get(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.skip(n);
        v
    }
}

struct Lzw {
    n: u32,
    link: Vec<u16>,   // +0
    parent: Vec<u16>, // +2
    ch: Vec<u8>,      // +4
    off: Vec<u32>,    // output offset of a copy of the entry's string
    slen: Vec<u16>,   // its length; 0 = unknown
    bits: u32,        // [0x434554]
    prev: u32,        // [0x434534]
    lit: u32,         // [0x434550]
    next: u32,        // [0x43454c]
}

const BAD: DecodeError = DecodeError::Corrupt("lz78 dictionary index out of range");

impl Lzw {
    fn chk(&self, i: u32) -> Result<usize, DecodeError> {
        if i < self.n { Ok(i as usize) } else { Err(BAD) }
    }

    /// `0x40b6ba`
    fn reset(&mut self) {
        for i in 0..0x102usize {
            self.link[i] = NONE;
            self.parent[i] = NONE;
            self.ch[i] = i as u8;
        }
        self.bits = 9;
        self.prev = 0x100;
        self.lit = 0;
        self.next = 0x101;
    }

    /// `0x40b7f3`.  The flag and extra bits are peeked along with the code and
    /// consumed only when present, so no branch depends on the stream (the
    /// original reads them conditionally; the bits taken are the same).
    #[inline]
    fn read_code(&mut self, br: &mut BitReader) -> u32 {
        let top = 1u32 << self.bits;
        let lim = top.wrapping_sub(self.next.wrapping_add(1));
        let xb = self.bits - 1;
        // `v` = x (`bits - 1` bits) then the possible extra bit; when
        // `x + 1 >= lim` the extra bit is part of the code and, if set,
        // selects `top - 1 - x` (two codes share a short prefix).
        let code = |v: u32| {
            let x = v >> 1;
            let long = x.wrapping_add(1) >= lim;
            let d = select_unpredictable(long && v & 1 != 0, top.wrapping_sub(1).wrapping_sub(x), x);
            (d, xb + long as u32)
        };
        if self.lit != 0 && self.bits != 9 {
            // flag bit: 0 = 8-bit literal, 1 = code + 0x100
            let v = br.peek(xb + 2);
            let is_lit = v >> (xb + 1) == 0;
            let c = br.peek(9) & 0xff;
            let (d, n) = code(v & ((2 << xb) - 1));
            br.skip(select_unpredictable(is_lit, 9, 1 + n));
            self.lit = select_unpredictable(is_lit, self.lit.wrapping_add(15), self.lit >> 1);
            select_unpredictable(is_lit, c, d.wrapping_add(0x100))
        } else {
            let (d, n) = code(br.peek(xb + 1));
            br.skip(n);
            if d < 0x100 && self.bits != 9 {
                self.lit = 1;
            }
            d
        }
    }

    /// Advance `next` to the following free slot (`link == 0`).
    fn advance_free(&mut self) -> Result<(), DecodeError> {
        loop {
            self.next += 1;
            let j = self.chk(self.next)?;
            if self.link[j] == 0 {
                return Ok(());
            }
        }
    }

    #[inline]
    fn move_entry(&mut self, from: usize, to: usize) {
        self.link[to] = self.link[from];
        self.parent[to] = self.parent[from];
        self.ch[to] = self.ch[from];
        self.off[to] = self.off[from];
        self.slen[to] = self.slen[from];
    }

    /// `0x40ba80`: delete leaves and compact the dictionary.
    fn rebuild(&mut self) -> Result<(), DecodeError> {
        // Pass 1 (descending): mark parents, free leaves, build child lists
        // (link = first child, parent = next sibling).
        let mut i = self.next.wrapping_sub(1);
        while i >= 0x102 {
            let iu = self.chk(i)?;
            let p = self.chk(self.parent[iu] as u32)?;
            if p != iu {
                // The steps below as selects (leaf or not is unpredictable),
                // all from the values read up front: with p != i the three
                // writes do not overlap.
                let (lp, li) = (self.link[p], self.link[iu]);
                let leaf = li == NONE;
                let lp = if lp == NONE { 0 } else { lp }; // mark the parent
                let head = if lp == 0 { NONE } else { lp }; // its child list so far
                self.link[iu] = select_unpredictable(leaf, 0, if li == 0 { NONE } else { li });
                self.parent[iu] = select_unpredictable(leaf, p as u16, head);
                self.link[p] = select_unpredictable(leaf, lp, i as u16);
                if leaf && i < self.next {
                    self.next = i;
                }
                i -= 1;
                continue;
            }
            if self.link[p] == NONE {
                self.link[p] = 0;
            }
            if self.link[iu] == NONE {
                self.link[iu] = 0;
                if i < self.next {
                    self.next = i;
                }
            } else {
                if self.link[iu] == 0 {
                    self.link[iu] = NONE;
                }
                if self.link[p] == 0 {
                    self.link[p] = NONE;
                }
                self.parent[iu] = self.link[p];
                self.link[p] = i as u16;
            }
            i -= 1;
        }
        // Pass 2: roots with a "marked" (0) link become empty lists.
        for j in 0..0x102usize {
            if self.link[j] == 0 {
                self.link[j] = NONE;
            }
        }
        // Pass 3: breadth-first relocation of surviving entries into free slots.
        let mut i = 0u32;
        while i < self.next {
            let iu = i as usize;
            let c = self.link[iu] as u32;
            if c != NONE as u32 && c > self.next {
                let cu = self.chk(c)?;
                let to = self.chk(self.next)?;
                self.move_entry(cu, to);
                self.link[iu] = self.next as u16;
                self.link[cu] = 0;
                self.advance_free()?;
            }
            let s = self.parent[iu] as u32;
            if s != NONE as u32 && s > self.next {
                let su = self.chk(s)?;
                let to = self.chk(self.next)?;
                self.move_entry(su, to);
                self.parent[iu] = self.next as u16;
                self.link[su] = 0;
                self.advance_free()?;
            }
            i += 1;
        }
        // Pass 4: turn child lists back into parent pointers.
        let mut i = 0u32;
        while i < self.next {
            let iu = i as usize;
            let mut c = self.link[iu];
            self.link[iu] = NONE;
            let mut guard = 0u32;
            while c != NONE {
                let cu = self.chk(c as u32)?;
                let nx = self.parent[cu];
                self.parent[cu] = i as u16;
                c = nx;
                guard += 1;
                if guard > self.n {
                    return Err(DecodeError::Corrupt("lz78 child list cycle"));
                }
            }
            i += 1;
        }
        Ok(())
    }
}

/// `0x40b757`: long run of one byte, written at `out[*w..]`.
fn run(br: &mut BitReader, out: &mut [u8], w: &mut usize, out_len: usize) {
    let n: u32 = if br.get(1) != 0 {
        br.get(8)
    } else if br.get(1) != 0 {
        br.get(12).wrapping_add(0x100)
    } else if br.get(1) != 0 {
        br.get(16).wrapping_add(0x1100)
    } else {
        let lo = br.get(16);
        let hi = br.get(16);
        lo.wrapping_add(hi << 16).wrapping_add(0x1100)
    };
    let b = br.get(8) as u8;
    let count = n.wrapping_add(0x100) as usize;
    // Bytes past out_len are discarded anyway.
    let count = count.min(out_len.saturating_sub(*w));
    out[*w..*w + count].fill(b);
    *w += count;
}

pub fn decode(method: u8, input: &[u8], out_len: usize, _file_ends: Option<&[u32]>) -> Result<Vec<u8>, DecodeError> {
    if !(2..=7).contains(&method) {
        return Err(DecodeError::UnknownMethod(method));
    }
    let n = 1u32 << (method as u32 + 8);
    let nu = n as usize;
    let mut d = Lzw {
        n,
        link: vec![0; nu],
        parent: vec![0; nu],
        ch: vec![0; nu],
        off: vec![0; nu],
        slen: vec![0; nu],
        bits: 9,
        prev: 0x100,
        lit: 0,
        next: 0x101,
    };
    let mut br = BitReader { input, bits: 0 };
    // Output is written at `w`.  Emitting starts below `out_len` and adds at
    // most one string (< n bytes) plus a byte, and copies run in 16-byte
    // chunks, so this much slack keeps every write in bounds.
    let mut out: Vec<u8> = vec![0; out_len + nu + 32];
    let mut w = 0usize;
    let mut stack = vec![0u8; nu];
    // The previous code's emission, out[last..last_end].
    let (mut last, mut last_end) = (0usize, usize::MAX);

    'reset: loop {
        d.reset();
        loop {
            if w >= out_len {
                break 'reset;
            }
            if br.exhausted() {
                return Err(DecodeError::InputExhausted);
            }
            let code = d.read_code(&mut br);
            if code > d.next {
                continue;
            }
            if code == 0x100 {
                continue 'reset;
            }
            if code == 0x101 {
                run(&mut br, &mut out, &mut w, out_len);
                continue;
            }
            let known = code < d.next || d.prev == 0x100;
            let e = d.chk(if known { code } else { d.prev })?;
            let start = w;
            let first;
            if d.parent[e] == NONE {
                first = d.ch[e];
                out[w] = first;
                w += 1;
            } else if d.slen[e] != 0 {
                // Copy from the earlier output; the source ends before `start`,
                // and bytes copied past the string's end are overwritten later.
                let (o, l) = (d.off[e] as usize, d.slen[e] as usize);
                let mut k = 0;
                while k < l {
                    out.copy_within(o + k..o + k + 16, w + k);
                    k += 16;
                }
                w += l;
                first = out[start];
            } else {
                // Walk to the root, storing characters backwards at the end of `stack`.
                let mut e = e;
                let mut pos = nu; // edx: start of the stored suffix
                while d.parent[e] != NONE {
                    if pos == 0 {
                        return Err(DecodeError::Corrupt("lz78 string longer than dictionary"));
                    }
                    pos -= 1;
                    stack[pos] = d.ch[e];
                    e = d.chk(d.parent[e] as u32)?;
                }
                first = d.ch[e];
                if pos == 0 {
                    return Err(DecodeError::Corrupt("lz78 string longer than dictionary"));
                }
                pos -= 1;
                stack[pos] = first;
                let l = nu - pos;
                out[w..w + l].copy_from_slice(&stack[pos..]);
                w += l;
            }
            if !known {
                out[w] = first;
                w += 1;
            }
            if d.prev != 0x100 {
                let j = d.chk(d.next)?;
                d.link[j] = NONE;
                d.ch[j] = first;
                d.parent[j] = d.prev as u16;
                // string(prev) + first is at out[last..start + 1] if adjacent
                let l = start - last + 1;
                let ok = last_end == start && l < nu && last <= u32::MAX as usize;
                d.off[j] = if ok { last as u32 } else { 0 };
                d.slen[j] = if ok { l as u16 } else { 0 };
            }
            (last, last_end) = (start, w);
            d.next += 1;
            if (1u32 << d.bits) == d.next {
                d.bits += 1;
            }
            d.prev = code;
            if d.next == n {
                d.rebuild()?;
                while (1u32 << (d.bits - 1)) >= d.next {
                    d.bits -= 1;
                }
                d.prev = 0x100;
                d.next -= 1;
            }
        }
    }
    out.truncate(out_len);
    Ok(out)
}
