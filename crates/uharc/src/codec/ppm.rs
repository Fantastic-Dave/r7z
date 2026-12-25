//! Methods 0x18..=0x27: UHARC "-mx" PPM decoder (`0x40cdd1` init, `0x40f962` run).
//!
//! This is a bit-exact re-implementation of the decoder in UnUHARC 0.6b.  The
//! original keeps all of its state in fixed global variables and a handful of
//! heap blocks, and many decisions depend on exact integer wrap-around and on
//! the precise layout of those blocks.  It was first transcribed onto a flat
//! byte memory mirroring the original address space (validated byte-for-byte
//! against the original decoder run under an x86 emulator, including the
//! model state at arbitrary points), and then converted to typed state:
//!
//! * globals are struct fields, named after their original address
//!   (`g45c6b0` is the dword at `0x45c6b0`) unless they have a clear meaning;
//! * every table is a typed array indexed by element number.  Where the
//!   original reaches one table through a pointer stored in memory, the field
//!   holds the element index instead;
//! * tables that the original addresses as one block (and where an index may
//!   run from one sub-table into the next) stay one array: all SEE tables and
//!   the match-length models are `Ppm::see`, the two "reject threshold"
//!   tables at `0x45c6b8`/`0x45ccd4` are `Ppm::g6b8`;
//! * read-only data from the original image is converted once into `Rom`;
//! * the placement (not the contents) of a few tables differs for locality:
//!   order-4 probe chains are contiguous (`o4s`), order-1 trees and
//!   frequencies of a context are adjacent.
//!
//! Array sizes are powers of two wherever that is cheap so that indices can
//! be masked instead of bounds checked.  Masks never change an index that
//! valid data can produce; with corrupt input they keep accesses in range
//! (the result is garbage or `DecodeError::Corrupt`, never a panic).
//!
//! A few small loops whose trip count or outcome depends on decoded data
//! are written branch-free (range coder renormalisation, Fenwick tree
//! updates, delta predictor updates).
//!
//! # Stream structure
//!
//! * range coder (`0x419a4d`): 5 priming bytes, 32-bit `code`/`range`,
//!   `range /= total`, `code -= lo*range`, `range = (hi-lo)*range`, byte-wise
//!   normalisation while `range < 2^24` (carry-less decoder side);
//! * first symbol (`0x413a96`): 1 bit "binary mode from the start", otherwise
//!   the position at which the encoder leaves text mode (11-bit groups);
//! * at every segment start (`0x40deb6`; segments are 256 KB in text mode,
//!   16 KB in binary mode, and every file start) the order-1 statistics are
//!   reset and a data type 0..9 is coded (0 = generic, 1..4 = interleaved
//!   delta coding with fixed period, 5..9 = audio/image predictors).  The
//!   match model may also change the type in-stream (`0x41013c`).
//!
//! # Per byte
//!
//! 1. Match model (`0x40f9d0`): candidates from an order-4 hash (`MH1`), a
//!    2-way order-12 hash (`MH2`, verified by comparing up to 64 bytes) and
//!    the last match distance.  A 3-way adaptive symbol per context (82
//!    contexts) says use / reject / change data type; the length (1..255,
//!    255 = continue) is coded with a binary tree of 12-bit probabilities.
//!    The byte predicted after a match is excluded from the next PPM step.
//! 2. Order-4 (`0x41030f`): 2^18 buckets of 32 bytes (12 symbol/frequency
//!    pairs, escape count, flags, 32-bit context check), 8-way probing.  A
//!    deterministic context uses a direct SEE bit; otherwise the escape
//!    frequency comes from a SEE table and up to four symbol frequencies are
//!    corrected by SEE tables (most probable, order-1 MRU, order-2 MPS,
//!    first symbol).
//! 3. Order-2 records (20 bytes, 8 symbols) coded the same way, and in binary
//!    mode an alternative "delta" predictor (`0x40e885`: 8 hashed contexts of
//!    the last bytes / record period predicting one byte); their order is
//!    chosen adaptively.
//! 4. Order-1 / order-0 (`0x411f8b`): 256-entry frequency tables with Fenwick
//!    trees, exclusion of all symbols seen in higher orders, MRU-symbol SEE
//!    bit, SEE escape.  A running code-length estimate (encoder simulation,
//!    `0x412a59`) chooses between order-1, order-0 and flat 8-bit coding, and
//!    in multimedia segments between direct and delta-to-prediction coding.
//! 5. Updates (`0x40ecc7`, `0x40f19a`, `0x40f049`, `0x40eba7`, queued
//!    order-1 updates), output through the text transform (`0x40fffd`), then
//!    context/period/predictor bookkeeping (`0x40f39a`).
//!
//! Text mode: symbols are complemented bytes; values >= 0x80 select
//! dictionary words / capitalisation escapes (tables at `0x42711f`,
//! `0x426ac3`) expanded on output.  On the switch to binary mode the history
//! buffer is re-expanded and the hashes rebuilt (`0x40d6d1`).
//!
//! # Memory
//!
//! No dynamic model allocation exists: all models are fixed-size hash tables
//! that are overwritten (least-used bucket replacement) when full; the
//! history buffer wraps at the dictionary size.  Rescaling halves counts.
//!
//! The original heap block `[0x423684]` (5.25 MB) holds both the order-2
//! records and, from offset 0x140000, the delta predictor tables.  The upper
//! half of the records (contexts >= 0x10000, text mode only) overlaps the
//! delta tables, which are only used in binary mode and are cleared at the
//! first binary segment.  The same sharing is kept here (`Ppm::o2r`).  The
//! tables total about 18.9 MB plus the dictionary, as in the original.
//!
//! # Important globals (original addresses)
//!
//! | address | field | meaning |
//! |---------|-------|---------|
//! | `0x45d0f8/fc/100` | `c0 c1 c2` | last 12 symbols (C0 = most recent 4) |
//! | `0x45d110/118/10c` | `pos mask dict` | history position, mask, size |
//! | `0x45d114/11c/130/134` | `g45d114 pend g45d130 g45d134` | match continuation, pending predicted byte, last distance, reject score |
//! | `0x45d104/120/138` | `g45d104 g45d120 g45d138` | order-4 success statistics used as thresholds |
//! | `0x45d12c/144/13c` | `seg_end file_idx text_end` | next segment end, file index, text-mode end |
//! | `0x45e392`, `0x45e390` | `binmode mmtype` | binary mode flag, data type |
//! | `0x45dd6e`, `0x45e39c` | `excl nex` | exclusion list and its length |
//! | `0x445db4`, `0x446464` | `mflag`, `see[ML..]` | match flag / match length models |
//! | `0x448464..0x45a564` | `see` | SEE tables (see `init_see`, `0x40dbc5`) |
//! | `0x4451a4`, `0x45c644`, `0x4455a4/0x445dac` | `ring g45c644 avg_a avg_b` | code-length ring, sum, averages |
//! | `0x444584/94`, `0x45ae34` | `qfb qctx qsym` | queued order-1 updates |
//! | `0x4445a4`, `0x4455ac`, `0x45c674` | `per lastpos g45c674` | record-period detection |

use super::DecodeError;
use std::sync::OnceLock;

static DG_422BA0: &[u8] = include_bytes!("ppm/dgroup_422ba0.bin");
static DG_429ED2: &[u8] = include_bytes!("ppm/dgroup_429ed2.bin");
const ROM_BASE: u32 = 0x422ba0;

/// byte of the original static data at address `a` (0 outside the image)
pub(crate) fn rom8(a: u32) -> u8 {
    DG_422BA0.get(a.wrapping_sub(ROM_BASE) as usize).copied().unwrap_or(0)
}
pub(crate) fn rom16(a: u32) -> u16 {
    u16::from_le_bytes([rom8(a), rom8(a.wrapping_add(1))])
}
pub(crate) fn rom32(a: u32) -> u32 {
    u32::from_le_bytes([rom8(a), rom8(a.wrapping_add(1)), rom8(a.wrapping_add(2)), rom8(a.wrapping_add(3))])
}

/// Read-only tables of the original image, converted to typed arrays (sizes
/// rounded up to a power of two; the padding is zero).
pub(crate) struct Rom {
    /// `0x429ed4`: code length of a probability `q/2^14`, prefix-summed once
    /// by `0x419ac0`; entry 0x4000 is the (cleared) flag byte after it
    pub(crate) cost: [u16; 0x8000],
    /// `0x42738d`: letter flags of text-mode symbols
    pub(crate) txtf: [u8; 256],
    /// `0x423df0`: SEE table selector by frequency (288 entries)
    pub(crate) lvl_df0: [u32; 512],
    /// `0x4239f0`: SEE table selector by count
    pub(crate) lvl_9f0: [u32; 256],
    /// `0x4239d0`
    pub(crate) o2cnt: [u32; 8],
    /// `0x4239bb`: match model state transitions (21 entries)
    pub(crate) mstate: [u8; 32],
    /// `0x42748d`, `0x4274cd`, `0x42750d`, `0x42754d`: weights by run count
    pub(crate) w48d: [u32; 16],
    pub(crate) w4cd: [u32; 16],
    pub(crate) w50d: [u32; 16],
    pub(crate) w54d: [u32; 16],
    /// `0x4244a0`, `0x4245a0`: halving limits by escape count
    pub(crate) lim4a0: [u8; 256],
    pub(crate) lim5a0: [u8; 256],
    /// `0x42472c`: order-1 delta context by difference
    pub(crate) ctx72c: [u32; 256],
    /// `0x424b2c`, `0x424b3c`, `0x424c3c`: multimedia context quantisers
    pub(crate) q_b2c: [u8; 16],
    pub(crate) q_b3c: [u8; 256],
    pub(crate) q_c3c: [u8; 256],
    /// `0x424d3c`: delay re-selection masks by predictor
    pub(crate) msk_d3c: [u32; 8],
    /// `0x424d54`: error weight (512 entries)
    pub(crate) err_d54: [u32; 512],
    /// `0x425554`, `0x425954`, `0x425d54`, `0x426154`: context hashes of a delta
    pub(crate) h5554: [u32; 256],
    pub(crate) h5954: [u32; 256],
    pub(crate) h5d54: [u32; 256],
    pub(crate) h6154: [u32; 256],
    /// `0x426554`: |error| weight
    pub(crate) e6554: [u32; 256],
    /// `0x4242a0`: match length binary tree
    pub(crate) ltree: [u8; 512],
    /// `0x42711f`: text-mode symbol class
    pub(crate) wclass: [u8; 256],
    /// `0x422ba0`: initial order-0 Fenwick tree of the static contexts
    pub(crate) o0tree: [u16; 256],
    /// `0x42372c`: initial match flag models (82 x 4 u16)
    pub(crate) mflag0: [u16; 0x148],
    /// `0x4236d4`, `0x4236e8`: offsets of the per-phase threshold slots
    pub(crate) per_d4: [u32; 8],
    pub(crate) per_e8: [u32; 32],
}

fn rom_tables() -> &'static Rom {
    static ROM: OnceLock<Box<Rom>> = OnceLock::new();
    ROM.get_or_init(|| {
        fn a32<const N: usize>(a: u32, n: usize) -> [u32; N] {
            let mut t = [0u32; N];
            for (i, x) in t.iter_mut().take(n).enumerate() {
                *x = rom32(a + 4 * i as u32);
            }
            t
        }
        fn a8<const N: usize>(a: u32, n: usize) -> [u8; N] {
            let mut t = [0u8; N];
            for (i, x) in t.iter_mut().take(n).enumerate() {
                *x = rom8(a + i as u32);
            }
            t
        }
        fn a16<const N: usize>(a: u32, n: usize) -> [u16; N] {
            let mut t = [0u16; N];
            for (i, x) in t.iter_mut().take(n).enumerate() {
                *x = rom16(a + 2 * i as u32);
            }
            t
        }
        let mut r = Box::new(Rom {
            cost: [0; 0x8000],
            txtf: a8(0x42738d, 256),
            lvl_df0: a32(0x423df0, 288),
            lvl_9f0: a32(0x4239f0, 256),
            o2cnt: a32(0x4239d0, 8),
            mstate: a8(0x4239bb, 21),
            w48d: a32(0x42748d, 16),
            w4cd: a32(0x4274cd, 16),
            w50d: a32(0x42750d, 16),
            w54d: a32(0x42754d, 16),
            lim4a0: a8(0x4244a0, 256),
            lim5a0: a8(0x4245a0, 256),
            ctx72c: a32(0x42472c, 256),
            q_b2c: a8(0x424b2c, 16),
            q_b3c: a8(0x424b3c, 256),
            q_c3c: a8(0x424c3c, 256),
            msk_d3c: a32(0x424d3c, 6),
            err_d54: a32(0x424d54, 512),
            h5554: a32(0x425554, 256),
            h5954: a32(0x425954, 256),
            h5d54: a32(0x425d54, 256),
            h6154: a32(0x426154, 256),
            e6554: a32(0x426554, 256),
            ltree: a8(0x4242a0, 512),
            wclass: a8(0x42711f, 256),
            o0tree: a16(0x422ba0, 256),
            mflag0: a16(0x42372c, 0x148),
            per_d4: a32(0x4236d4, 5),
            per_e8: a32(0x4236e8, 17),
        });
        // 0x419ac0: one-time prefix sum of the cost table at 0x429ed4 (the
        // flag byte at 0x431ed4 that guards it is cleared afterwards, so the
        // entry 0x4000 just past the table reads as its high byte)
        let raw = |k: usize| u16::from_le_bytes([DG_429ED2[2 + 2 * k], DG_429ED2[3 + 2 * k]]);
        let mut acc = 0u16;
        for k in 0..0x4000 {
            acc = if k == 0 { raw(0) } else { acc.wrapping_add(raw(k)) };
            r.cost[k] = acc;
        }
        r.cost[0x4000] = (DG_429ED2[0x8003] as u16) << 8;
        r
    })
}

/// index of an original dword address inside `Ppm::see`
pub(crate) const fn si(a: u32) -> usize {
    ((a - 0x446464) / 4) as usize
}
pub(crate) const ML: usize = si(0x446464); // match length models, 8 x 256
pub(crate) const S_O4BIN: usize = si(0x448464); // order-4 deterministic, 8 x 0x400
pub(crate) const S_O4ESC: usize = si(0x450464); // order-4 escape, 8 x 8 x 32
pub(crate) const S_O2BIN: usize = si(0x452464); // order-2 deterministic, 8 x 32
pub(crate) const S_O4FST: usize = si(0x452864); // order-4 first symbol
pub(crate) const S_O2MRU: usize = si(0x453064); // order-2 order-1 MRU symbol
pub(crate) const S_O1TOT: usize = si(0x453464); // order-1 escape total
pub(crate) const S_O2O2: usize = si(0x4534e4); // order-2 MPS
pub(crate) const S_O4O2: usize = si(0x4554e4); // order-4 order-2 MPS
pub(crate) const S_O1MRU: usize = si(0x4558e4); // order-1 MRU bit
pub(crate) const S_O2ESC: usize = si(0x4578e4); // order-2 escape
pub(crate) const MARKS: usize = si(0x457964); // symbols of the 4 order-2 contexts
pub(crate) const S_O2FST: usize = si(0x457d64); // order-2 first symbol
pub(crate) const S_O4MPS: usize = si(0x458564); // order-4 MPS
pub(crate) const S_O4MRU: usize = si(0x45a564); // order-4 order-1 MRU symbol
pub(crate) const SEE_LEN: usize = 0x8000; // si(0x45ad64) = 0x5240 used

/// index of the `0x45ccd4` table inside `Ppm::g6b8` (after `0x45c6b8`)
pub(crate) const G_CCD4: u32 = (0x45ccd4 - 0x45c6b8) / 4;

pub(crate) const O4_N: usize = 0x40000;
/// order-2 records 0..0x10000 have their own table; records 0x10000..0x20000
/// (text mode only) share memory with the delta tables, as in the original
pub(crate) const O2_LOW: usize = 0x10000;
/// order-1 contexts (0x30f used)
pub(crate) const O1_N: usize = 0x310;
/// Storage slot of order-4 bucket `i` (the original's `[0x423680] + 32*i`).
/// The probe chain of a hash `h` is `h, h + 0x8000, .., h + 7*0x8000`; the
/// slots are interleaved so that a chain occupies 256 contiguous bytes
/// instead of 8 cache lines 1 MB apart.  Only the placement changes.
#[inline(always)]
pub(crate) fn o4s(i: usize) -> usize {
    ((i & 0x7fff) << 3) | ((i >> 15) & 7)
}
pub(crate) const DELTA_N: usize = 0x100000;
/// start of the 8 delta predictor tables (`[0x42369c + 4k]`, offsets from
/// `[0x423684] + 0x140000` in entries of 4 bytes)
pub(crate) const DELTA_BASE: [u32; 8] = [0, 0x10000, 0x30000, 0x50000, 0x60000, 0x70000, 0x80000, 0xf0000];

/// Multimedia predictor state (`0x43d72c..0x43f56c`, cleared by `0x412fb0`).
#[derive(Clone)]
pub(crate) struct Mm {
    pub(crate) sel: u32,          // 0x43d72c best of the six predictions
    pub(crate) d730: u32,         // 0x43d730 delay (smoothed)
    pub(crate) d734: u32,         // 0x43d734 delay (instant)
    pub(crate) d738: u32,         // 0x43d738 last value
    pub(crate) d73c: u32,         // 0x43d73c value before
    pub(crate) d740: u32,         // 0x43d740
    pub(crate) d744: u32,         // 0x43d744
    pub(crate) acc: [u32; 0x80],  // 0x43d748 per-delay error
    pub(crate) hist: [u32; 0x80], // 0x43d948 value ring
    pub(crate) pred: [u32; 8],    // 0x43db48 six predictions
    /// 0x43db60: six error rings of 256 entries, entry 256 = their sum
    pub(crate) errs: [[u32; 0x101]; 6],
    /// 0x43f378: predictor records of 0x7c bytes (31 dwords) per channel
    pub(crate) rec: [[u32; 31]; 4],
    pub(crate) sgn: [u8; 4], // 0x43f568
}

impl Mm {
    pub(crate) fn new() -> Mm {
        let mut m = Mm {
            sel: 0,
            d730: 0,
            d734: 2,
            d738: 0,
            d73c: 0,
            d740: 0,
            d744: 0,
            acc: [0; 0x80],
            hist: [0; 0x80],
            pred: [0; 8],
            errs: [[0; 0x101]; 6],
            rec: [[0; 31]; 4],
            sgn: [0; 4],
        };
        for r in m.rec.iter_mut() {
            r[28] = 0xffff_ffff;
            r[29] = 0xffff_ffff;
            r[30] = 0xffff_ffff;
        }
        m
    }
}

/// Order-1 statistics of one context, `[CUM]` = Fenwick tree and `[FRQ]` =
/// frequencies (the original keeps them in two tables; they are always used
/// together).
pub(crate) type O1Ctx = [[u16; 256]; 2];
pub(crate) const CUM: usize = 0;
pub(crate) const FRQ: usize = 1;

/// Order-4 buckets and order-2 records are stored as little-endian words
/// rather than byte arrays only because `vec![x; n]` gets zero pages from the
/// allocator (instead of writing every element) just for arrays of at most
/// 16 elements; the code works on byte copies of them.
pub(crate) type O4W = [u64; 4];
pub(crate) type O2W = [u32; 5];
#[inline(always)]
pub(crate) fn o4_bytes(w: &O4W) -> [u8; 32] {
    let mut b = [0u8; 32];
    for (c, x) in b.chunks_exact_mut(8).zip(w) {
        c.copy_from_slice(&x.to_le_bytes());
    }
    b
}
#[inline(always)]
pub(crate) fn o4_words(b: &[u8; 32]) -> O4W {
    let mut w = [0u64; 4];
    for (x, c) in w.iter_mut().zip(b.chunks_exact(8)) {
        *x = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
    }
    w
}
#[inline(always)]
pub(crate) fn o2_bytes(w: &O2W) -> [u8; 20] {
    let mut b = [0u8; 20];
    for (c, x) in b.chunks_exact_mut(4).zip(w) {
        c.copy_from_slice(&x.to_le_bytes());
    }
    b
}
#[inline(always)]
pub(crate) fn o2_words(b: &[u8; 20]) -> O2W {
    let mut w = [0u32; 5];
    for (x, c) in w.iter_mut().zip(b.chunks_exact(4)) {
        *x = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    w
}

/// zero-filled boxed array, allocated directly on the heap
fn boxed<T: Copy, const N: usize>(v: T) -> Box<[T; N]> {
    match vec![v; N].into_boxed_slice().try_into() {
        Ok(b) => b,
        Err(_) => unreachable!(),
    }
}

pub(crate) struct Ppm<'a> {
    pub(crate) rom: &'static Rom,
    inp: &'a [u8],
    ip: usize,
    overrun: usize,
    pub(crate) out: Vec<u8>,
    pub(crate) bad: bool,

    // ---- range coder ----
    pub(crate) code: u32,  // 0x4749d8
    pub(crate) range: u32, // 0x4749dc
    pub(crate) rc_t: u32,  // 0x45c67c

    // ---- heap blocks ----
    /// `[0x42367c]` history buffer, dict + 0x100 (first 0x100 bytes mirrored)
    pub(crate) txt: Vec<u8>,
    /// `[0x423680]` order-4 buckets: [0] escape count, [1..13] frequencies,
    /// [13..25] symbols, [25] flags, [26] MPS index | run << 4, [27],
    /// [28..32] context
    /// (stored as little-endian words: see [`o4_bytes`])
    pub(crate) o4: Box<[O4W; O4_N]>,
    /// `[0x423684]` order-2 records 0..0x10000: [0] escape count, [1..9]
    /// frequencies, [9..17] symbols, [17] escapes, [18] total, [19] MPS
    /// index | run << 4 (records 0x10000.. are in `delta`, see `o2r`)
    pub(crate) o2: Box<[O2W; O2_LOW]>,
    /// `[0x423684] + 0x140000`: delta predictor entries (misses, hits,
    /// predicted byte, confidence), binary mode only; in text mode the first
    /// 0x50000 entries hold order-2 records 0x10000..0x20000 (5 entries each)
    pub(crate) delta: Box<[[u8; 4]; DELTA_N]>,
    /// `[0x423688]` match hash 1: (position, context) pairs
    pub(crate) mh1: Box<[u32; 0x80000]>,
    /// `[0x42368c]` match hash 2: two positions per hash
    pub(crate) mh2: Box<[u32; 0x80000]>,
    pub(crate) mlen: Box<[u8; 0x40000]>, // [0x423690] last match length per hash
    pub(crate) mchk: Box<[u8; 0x40000]>, // [0x423694] order-4 MPS info per hash
    pub(crate) x698: Box<[u8; 0x40000]>, // [0x423698] last symbol of 4 order-2 contexts
    /// order-1 Fenwick trees `[0x4236bc]` and frequencies `[0x4236c0]` (0x30f
    /// contexts used), escape counts `[0x4236c8]` (0x301 used)
    pub(crate) o1t: Box<[O1Ctx; O1_N]>,
    pub(crate) esc: Box<[u16; 0x400]>,
    /// `[0x45d128]` file end offsets (followed by the zero padding of the
    /// original allocation); `fe_on` = list present
    pub(crate) fe: Vec<u32>,
    pub(crate) fe_on: bool,

    // ---- tables ----
    pub(crate) see: Box<[u32; SEE_LEN]>,
    /// `0x45c6b8` (0x187 dwords) followed by `0x45ccd4` (0x109 dwords)
    pub(crate) g6b8: Box<[u32; 0x400]>,
    pub(crate) ba3c: Box<[u32; 0x400]>,  // 0x45ba3c order-1 deterministic factor
    pub(crate) ae38: Box<[u32; 0x400]>,  // 0x45ae38 order-1 rescale budget
    pub(crate) inc_b: Box<[u16; 0x400]>, // 0x45d166 fallback increment
    pub(crate) inc_u: Box<[u16; 0x400]>, // 0x45d768 increment
    pub(crate) mru_s: Box<[u8; 0x400]>,  // 0x45e086 MRU symbol per context
    pub(crate) mru_n: Box<[u8; 0x400]>,  // 0x45dd85 MRU run per context
    pub(crate) recent: [u32; 256],       // 0x444da4 last position + 0x40
    pub(crate) lastpos: [u32; 256],      // 0x4455ac last position
    pub(crate) per: [u32; 256],          // 0x4445a4 period histogram
    pub(crate) ring: [u32; 256],         // 0x4451a4 code-length ring
    pub(crate) mflag: [u16; 0x400],      // 0x445db4 match flag models
    pub(crate) excl: [u8; 256],          // 0x45dd6e excluded symbols
    pub(crate) pair: [u8; 0x80],         // 0x45ad64 delta success pairs
    pub(crate) didx: [u32; 8],           // 0x446044 delta table indices
    pub(crate) qfb: [u32; 4],            // 0x444584 queued fallback contexts
    pub(crate) qctx: [u32; 4],           // 0x444594 queued contexts
    pub(crate) qsym: [u8; 4],            // 0x45ae34 queued symbols
    pub(crate) avg_a: [u32; 2],          // 0x4455a4
    pub(crate) avg_b: [u32; 2],          // 0x445dac
    pub(crate) cnt3: [u32; 8],           // 0x44316c
    pub(crate) ty3: [u8; 8],             // 0x45d160
    pub(crate) dd6a: [u8; 2],            // 0x45dd6a
    pub(crate) dd6c: [u8; 2],            // 0x45dd6c
    pub(crate) x698p: [u32; 4],          // 0x45d150.. indices into x698
    pub(crate) mm: Box<Mm>,

    // ---- scalars ----
    pub(crate) outn: u32,     // 0x434528 bytes output
    pub(crate) total: u32,    // 0x434514 total output length
    pub(crate) sw_pos: u32,   // 0x4228be switch position as read
    pub(crate) kennedy: bool, // 0x4228bd header flags2 & 0x40
    pub(crate) c0: u32,       // 0x45d0f8
    pub(crate) c1: u32,       // 0x45d0fc
    pub(crate) c2: u32,       // 0x45d100
    pub(crate) dict: u32,     // 0x45d10c
    pub(crate) pos: u32,      // 0x45d110
    pub(crate) mask: u32,     // 0x45d118
    pub(crate) g45d104: u32,
    pub(crate) g45d114: u32,
    /// 0x45d11c: history index of the byte predicted after a match
    pub(crate) pend: Option<u32>,
    pub(crate) g45d120: u32,
    pub(crate) g45d124: u32,
    pub(crate) seg_end: u32, // 0x45d12c
    pub(crate) g45d130: u32,
    pub(crate) g45d134: u32,
    pub(crate) g45d138: u32,
    pub(crate) text_end: u32, // 0x45d13c
    pub(crate) g45d140: u32,
    pub(crate) file_idx: u32, // 0x45d144
    /// 0x45d148: `mchk` entry of the current order-4 hash
    pub(crate) mchk_p: Option<u32>,
    /// 0x45d14c: entry of `pair` used by the delta predictor
    pub(crate) pair_p: Option<u32>,
    pub(crate) nbytes: u32, // 0x45ae1c symbols coded
    pub(crate) mmctx: u32,  // 0x45ae20
    pub(crate) mmper: u32,  // 0x45ae24
    pub(crate) ch: u32,     // 0x45ae2c
    pub(crate) g45ae14: u32,
    pub(crate) g45ae18: u32,
    pub(crate) imgq_n: u32, // 0x45ade4 (never set by the decoder)
    pub(crate) g45c640: u32,
    pub(crate) g45c644: u32,
    pub(crate) g45c648: u32,
    pub(crate) g45c64c: u32,
    pub(crate) g45c650: u32,
    pub(crate) g45c654: u32,
    pub(crate) g45c658: u32,
    pub(crate) g45c668: u32,
    pub(crate) g45c66c: u32,
    pub(crate) g45c670: u32,
    pub(crate) g45c674: u32,
    pub(crate) g45c678: u32,
    pub(crate) g45c688: u32, // index into g6b8
    pub(crate) g45c68c: u32, // index into g6b8
    pub(crate) g45c690: u32,
    pub(crate) g45c694: u32,
    pub(crate) g45c698: u32,
    pub(crate) g45c69c: u32,
    pub(crate) g45c6a0: u32,
    pub(crate) g45c6a4: u32,
    pub(crate) g45c6a8: u32,
    pub(crate) g45c6ac: u32,
    pub(crate) g45c6b0: u32,
    pub(crate) g45c6b4: u32,
    pub(crate) binmode: u8, // 0x45e392
    pub(crate) mmtype: u8,  // 0x45e390
    pub(crate) nex: u8,     // 0x45e39c
    pub(crate) g45e389: u8,
    pub(crate) g45e38a: u8,
    pub(crate) g45e38b: u8,
    pub(crate) g45e38c: u8,
    pub(crate) g45e38d: u8,
    pub(crate) g45e38e: u8,
    pub(crate) g45e38f: u8,
    pub(crate) g45e391: u8,
    pub(crate) g45e393: u8,
    pub(crate) g45e394: u8,
    pub(crate) g45e395: u8,
    pub(crate) g45e396: u8,
    pub(crate) g45e397: u8,
    pub(crate) g45e398: u8,
    pub(crate) g45e399: u8,
    pub(crate) g45e39a: u8,
    pub(crate) g45e39b: u8,
    pub(crate) g45e39d: u8,
    pub(crate) g45e39e: u8,
    pub(crate) g45e39f: u8,
    pub(crate) g45e3a0: u8,
    pub(crate) g45e3a1: u8,
    pub(crate) g45e3a2: u8,
    pub(crate) g45e3a3: u8,
    pub(crate) g45e3a4: u8,
    pub(crate) g45e3a5: u8,
}

impl<'a> Ppm<'a> {
    // ---- I/O (0x40b093 / 0x40b178) ----
    #[inline]
    pub(crate) fn get_byte(&mut self) -> u32 {
        match self.inp.get(self.ip) {
            Some(&b) => {
                self.ip += 1;
                b as u32
            }
            None => {
                self.overrun += 1;
                if self.overrun > 64 {
                    self.bad = true;
                }
                0
            }
        }
    }
    #[inline]
    pub(crate) fn put_byte(&mut self, b: u8) {
        self.out.push(b);
        self.outn = self.outn.wrapping_add(1);
    }

    // ---- range coder ----
    /// `range /= t; return code / range` (t stored in `[0x45c67c]`).
    #[inline]
    pub(crate) fn rc_div(&mut self, t: u32) -> u32 {
        self.rc_t = t;
        if t == 0 {
            self.bad = true;
            return 0;
        }
        let r = self.range / t;
        self.range = r;
        if r == 0 {
            self.bad = true;
            return 0;
        }
        self.code / r
    }
    /// Consume the interval `[lo, hi)` (`[0x45c680]`, `[0x45c684]`).
    #[inline]
    pub(crate) fn rc_dec(&mut self, lo: u32, hi: u32) {
        let r = self.range;
        let mut code = self.code.wrapping_sub(lo.wrapping_mul(r));
        let mut rng = hi.wrapping_sub(lo).wrapping_mul(r);
        // normalisation: shift in `n` = 0..3 bytes at once (same result as
        // the byte loop below, without its unpredictable trip count)
        let n = rng.leading_zeros() / 8;
        if let (true, Some(w)) = (n < 4, self.inp.get(self.ip..self.ip.wrapping_add(4))) {
            let w = u32::from_be_bytes([w[0], w[1], w[2], w[3]]) as u64;
            let sh = 8 * n;
            self.code = (((code as u64) << sh) | (w >> (32 - sh))) as u32;
            self.range = rng << sh;
            self.ip += n as usize;
            return;
        }
        while rng < 0x100_0000 {
            let b = self.get_byte();
            code = (code << 8) | b;
            rng <<= 8;
            if self.bad {
                break;
            }
        }
        self.code = code;
        self.range = rng;
    }

    // ---- helpers for common expressions ----
    /// history byte at index `i` (0 outside the buffer)
    #[inline(always)]
    pub(crate) fn tb(&self, i: u32) -> u8 {
        self.txt.get(i as usize).copied().unwrap_or(0)
    }
    /// store a history byte at index `i`
    #[inline(always)]
    pub(crate) fn tw(&mut self, i: u32, v: u8) {
        if let Some(b) = self.txt.get_mut(i as usize) {
            *b = v;
        }
    }
    /// history byte at `pos - back`
    #[inline(always)]
    pub(crate) fn hist(&self, back: u32) -> u8 {
        self.tb(self.pos.wrapping_sub(back) & self.mask)
    }
    /// division that flags (instead of panicking on) a zero divisor
    #[inline]
    pub(crate) fn qdiv(&mut self, a: u32, b: u32) -> u32 {
        if b == 0 {
            self.bad = true;
            0
        } else {
            a / b
        }
    }
    /// the log-cost table, prefix-summed by `0x419ac0`
    #[inline(always)]
    pub(crate) fn cost(&self, idx: u32) -> u32 {
        self.rom.cost[idx as usize & 0x7fff] as u32
    }
    /// store the new symbol in the history (0x40f39a callers)
    #[inline]
    pub(crate) fn push_hist(&mut self, c: u8) {
        let pos = self.pos;
        self.tw(pos, c);
        if pos < 0x100 {
            self.tw(pos.wrapping_add(self.dict), c);
        }
        self.pos = pos.wrapping_add(1) & self.mask;
    }
    /// file end entry `i` (zero in the padding after the list)
    #[inline]
    pub(crate) fn fe_get(&mut self, i: u32) -> u32 {
        match self.fe.get(i as usize) {
            Some(&v) => v,
            None => {
                self.bad = true;
                0
            }
        }
    }
}

/// `a / b` without the divide-by-zero trap (only reachable with corrupt data)
#[inline(always)]
pub(crate) fn dv(a: u32, b: u32) -> u32 {
    a.checked_div(b).unwrap_or(0)
}
#[inline(always)]
pub(crate) fn rm(a: u32, b: u32) -> u32 {
    a.checked_rem(b).unwrap_or(0)
}

mod lit;
mod match_model;
mod mm;
mod o1;
mod update;

/// Decode a PPM ("-mx") stream of `out_len` bytes, assuming header
/// `flags2 & 0x40` is clear.  Archive extraction uses [`decode_with_flags2`].
pub fn decode(method: u8, input: &[u8], out_len: usize, file_ends: Option<&[u32]>) -> Result<Vec<u8>, DecodeError> {
    decode_with_flags2(method, input, out_len, file_ends, 0)
}

/// Like [`decode`], but honours archive header `flags2` bit 6 (set by the
/// compressor for one specific spreadsheet file, "kennedy.xls" of the
/// Canterbury corpus, which is coded with a special transform).  Without it
/// such archives decode incorrectly; all other data is unaffected.
pub fn decode_with_flags2(
    method: u8,
    input: &[u8],
    out_len: usize,
    file_ends: Option<&[u32]>,
    flags2: u8,
) -> Result<Vec<u8>, DecodeError> {
    if !(0x18..=0x27).contains(&method) {
        return Err(DecodeError::UnknownMethod(method));
    }
    let mut st = Box::new(Ppm::new(method, input, out_len as u32, file_ends, flags2));
    st.run()?;
    Ok(std::mem::take(&mut st.out))
}

impl<'a> Ppm<'a> {
    /// state of `0x40cdd1` (all other globals start at zero)
    fn new(method: u8, input: &'a [u8], out_len: u32, file_ends: Option<&[u32]>, flags2: u8) -> Ppm<'a> {
        let dict = 1u32 << ((method as u32 - 0x18) % 16 + 10);
        let mut st = Ppm {
            rom: rom_tables(),
            inp: input,
            ip: 0,
            overrun: 0,
            out: Vec::with_capacity(out_len as usize),
            bad: false,
            code: 0,
            range: 0,
            rc_t: 0,
            txt: vec![0u8; (dict + 0x100) as usize],
            o4: boxed([0u64; 4]),
            o2: boxed([0u32; 5]),
            delta: boxed([0u8; 4]),
            mh1: boxed(0xffff_ffff),
            mh2: boxed(0xffff_ffff),
            mlen: boxed(0),
            mchk: boxed(0),
            x698: boxed(0),
            o1t: boxed([[0; 256]; 2]),
            esc: boxed(0),
            fe: Vec::new(),
            fe_on: false,
            see: boxed(0),
            g6b8: boxed(0),
            ba3c: boxed(0),
            ae38: boxed(0),
            inc_b: boxed(0),
            inc_u: boxed(0),
            mru_s: boxed(0),
            mru_n: boxed(0),
            recent: [0; 256],
            lastpos: [0; 256],
            per: [0; 256],
            ring: [0; 256],
            mflag: [0; 0x400],
            excl: [0; 256],
            pair: [0; 0x80],
            didx: [0; 8],
            qfb: [0; 4],
            qctx: [0; 4],
            qsym: [0; 4],
            avg_a: [0; 2],
            avg_b: [0; 2],
            cnt3: [0; 8],
            ty3: [0; 8],
            dd6a: [0; 2],
            dd6c: [0; 2],
            // 0x45d150..0x45d15c = [0x423698] + 0, 0x10000, 0x20000, 0x30000
            x698p: [0, 0x10000, 0x20000, 0x30000],
            mm: Box::new(Mm::new()),
            outn: 0,
            total: out_len,
            sw_pos: 0,
            kennedy: flags2 & 0x40 != 0,
            c0: 0,
            c1: 0,
            c2: 0,
            dict,
            pos: 0,
            mask: dict - 1,
            g45d104: 1,
            g45d114: 0,
            pend: None,
            g45d120: 1,
            g45d124: 0xffff_ffff,
            seg_end: 0,
            g45d130: 0xffff_ffff,
            g45d134: 0,
            g45d138: 1,
            text_end: 0xffff_ffff,
            g45d140: 0,
            file_idx: 0,
            mchk_p: None,
            pair_p: None,
            nbytes: 0,
            mmctx: 0,
            mmper: 0,
            ch: 0,
            g45ae14: 0,
            g45ae18: 0,
            imgq_n: 0,
            g45c640: 0,
            g45c644: 0,
            g45c648: 0,
            g45c64c: 0,
            g45c650: 0,
            g45c654: 0,
            g45c658: 0,
            g45c668: 0,
            g45c66c: 0,
            g45c670: 0,
            g45c674: 0,
            g45c678: 0,
            g45c688: 0,
            g45c68c: 0,
            g45c690: 0,
            g45c694: 0,
            g45c698: 0,
            g45c69c: 0,
            g45c6a0: 0,
            g45c6a4: 0,
            g45c6a8: 0,
            g45c6ac: 0,
            g45c6b0: 0,
            g45c6b4: 0,
            binmode: 0,
            mmtype: 0,
            nex: 0,
            g45e389: 0,
            g45e38a: 0,
            g45e38b: 0,
            g45e38c: 0,
            g45e38d: 0,
            g45e38e: 0,
            g45e38f: 0,
            g45e391: 0,
            g45e393: 0,
            g45e394: 0,
            g45e395: 0,
            g45e396: 0,
            g45e397: 0,
            g45e398: 0,
            g45e399: 0,
            g45e39a: 0,
            g45e39b: 0,
            g45e39d: 0,
            g45e39e: 0,
            g45e39f: 0,
            g45e3a0: 0,
            g45e3a1: 0,
            g45e3a2: 0,
            g45e3a3: 0,
            g45e3a4: 0,
            g45e3a5: 0,
        };
        st.init(file_ends);
        st
    }

    /// the table initialisation of 0x40cdd1
    fn init(&mut self, file_ends: Option<&[u32]>) {
        // order-1 tables: contexts 0x209..0x300 have escape count 1
        for e in self.esc[0x209..0x301].iter_mut() {
            *e = 1;
        }
        self.inc_u[..0x301].fill(0x20);
        self.inc_b[..0x301].fill(0x10);
        self.inc_u[0x2f9..0x301].fill(0xa);
        self.inc_b[0x2e9..0x301].fill(8);
        self.inc_b[0x200] = 6;
        self.ba3c[..0x301].fill(1);
        self.ae38[..0x301].fill(0x4000);
        self.mru_s[..0x300].fill(0xff);
        self.init_see(); // 0x40dbc5
                         // file ends list (0x40807f): the original block is 4n+16 bytes,
                         // page aligned, and is the last allocation
        if let Some(f) = file_ends {
            let cap = ((4 * f.len() + 16 + 0xfff) & !0xfff) / 4;
            self.fe = Vec::with_capacity(cap);
            self.fe.extend_from_slice(f);
            self.fe.resize(cap, 0);
            self.fe_on = true;
        }
        // special case for a 1029744-byte file (flags2 bit 6 only)
        if self.fe_on && self.kennedy {
            self.g45d124 = 0;
            let n = file_ends.map(|f| f.len() as u32).unwrap_or(0);
            for i in 0..n {
                let e = self.fe_get(i);
                if e.wrapping_sub(self.g45d124) == 0xfb670 {
                    break;
                }
                self.g45d124 = e;
            }
        }
        self.g45e395 = if self.g45d124 == 0 { 10 } else { 0 };
    }

    /// 0x40dbc5: initialise the secondary estimation tables
    pub(crate) fn init_see(&mut self) {
        let f = |x: u32| x.wrapping_shl(13) >> 6;
        let see = &mut self.see;
        for k in 0..0x20u32 {
            for j in 0..16u32 {
                let x = (k & 4).wrapping_add(rom32(0x42758d + 4 * j)).wrapping_add(((k >= 16) as u32) * 8);
                let i = (16 * k + j) as usize;
                see[S_O2FST + i] = f(x);
                see[S_O4FST + i] = f(x);
            }
            see[S_O2ESC + k as usize] = 0x1000;
            see[S_O1TOT + k as usize] = rom32(0x427651 + 4 * k) << 7;
        }
        let mut ebx = 0usize;
        for u in 0..0x80u32 {
            for j in 0..16u32 {
                let t = rom32(0x4275cd + 4 * j);
                let a8 = ((u >= 8) as u32) * 4;
                let a16 = ((u >= 16) as u32) * 4;
                let a64 = ((u >= 64) as u32) * 4;
                let b16 = (u >= 16) as u32;
                if u < 16 {
                    see[S_O2MRU + ebx] = f(t.wrapping_add(a8));
                }
                if u < 32 {
                    see[S_O4MRU + ebx] = f(t.wrapping_add(a16));
                }
                if u < 16 {
                    see[S_O4O2 + ebx] = f(t.wrapping_add(a8));
                }
                see[S_O1MRU + ebx] = f(t.wrapping_add(a64));
                see[S_O2O2 + ebx] = f(b16.wrapping_add(t).wrapping_add(a64));
                see[S_O4MPS + ebx] = f(a64.wrapping_add(b16).wrapping_add(t));
                ebx += 1;
            }
        }
        for a in 0..8u32 {
            for b in 0..8u32 {
                for c in 0..32u32 {
                    let mut v = 0x1000u32;
                    if a > b {
                        v = v.wrapping_sub(rom32(0x42760d + 4 * (a - b)));
                    }
                    if b > a {
                        v = v.wrapping_add(rom32(0x42760d + 4 * (b - a)));
                    }
                    see[S_O4ESC + (a * 0x100 + b * 0x20 + c) as usize] = v;
                }
            }
            for c in 0..0x20u32 {
                let x = rom32(0x42762d + 4 * ((c & 1) + a));
                see[S_O2BIN + (a * 0x20 + c) as usize] = f(x);
            }
            for c in 0..0x400u32 {
                let x = rom32(0x42762d + 4 * ((c & 1) + a));
                see[S_O4BIN + (a * 0x400 + c) as usize] = f(x);
            }
            for k in 0..0x100u32 {
                see[ML + (a * 0x100 + k) as usize] = 0x800;
            }
        }
    }

    /// 0x40f962
    fn run(&mut self) -> Result<(), DecodeError> {
        // 0x419a4d
        self.code = 0;
        self.range = 0xffff_ffff;
        for _ in 0..5 {
            let b = self.get_byte();
            self.code = (self.code << 8) | b;
        }
        self.read_switch_pos(); // 0x413a96
        loop {
            if self.outn >= self.text_end {
                self.to_binary_mode(); // 0x40d6d1
            }
            if self.outn >= self.seg_end {
                self.new_segment(); // 0x40deb6
            }
            if !self.match_model() {
                self.decode_symbol();
            }
            if self.bad {
                return Err(DecodeError::Corrupt("ppm: invalid data"));
            }
            if self.outn >= self.total {
                break;
            }
        }
        if self.out.len() as u32 > self.total {
            let t = self.total as usize;
            self.out.truncate(t);
        }
        Ok(())
    }

    /// 0x413a96: one bit "starts in binary mode"; otherwise the position of the
    /// switch to binary mode as 11-bit groups.
    fn read_switch_pos(&mut self) {
        let bit = self.rc_div(2);
        self.binmode = bit as u8;
        let b = bit & 0xff;
        self.rc_dec(b, b + 1);
        if self.binmode != 0 {
            return;
        }
        let mut shift = 0u32;
        loop {
            let v = self.rc_div(0x800) & 0xffff;
            self.rc_dec(v, v + 1);
            self.sw_pos = self.sw_pos.wrapping_add(v.wrapping_shl(shift));
            let more = self.rc_div(2) & 0xffff;
            self.rc_dec(more, more + 1);
            shift += 11;
            if more == 0 {
                break;
            }
        }
        self.text_end = self.sw_pos;
    }
}
