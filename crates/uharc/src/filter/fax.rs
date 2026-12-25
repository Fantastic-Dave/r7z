//! Fax-image bit-plane transpose (`0x405054` in UnUHARC 0.6b), flags2 bit7,
//! applied to files of exactly 513216 bytes (1728 x 2376, 1 bpp).
//!
//! The stored data is 297 groups of 1728 bytes; byte `c` of group `g` holds
//! column `c` of rows `8g..8g+8` (row `8g` in the MSB).  The decoder rebuilds
//! the row-major bitmap: output row `r`, byte `x` takes bit `7 - (r & 7)` of
//! source bytes `g*1728 + 8x .. +8` (first one into the MSB).
//!
//! The original collects the whole file in a 0x7d4c0-byte buffer before
//! transposing, so there are no streaming effects.

pub const IMAGE_BYTES: usize = 0x7d4c0;

const WIDTH: usize = 1728;
const ROWS: usize = 2376;

pub fn unfilter(data: Vec<u8>) -> Vec<u8> {
    if data.len() != IMAGE_BYTES {
        return data;
    }
    let mut out = Vec::with_capacity(IMAGE_BYTES);
    for r in 0..ROWS {
        let mask = 1u8 << (7 - (r & 7));
        let base = (r >> 3) * WIDTH;
        for x in (0..WIDTH).step_by(8) {
            let src = &data[base + x..base + x + 8];
            let mut b = 0u8;
            for (i, &s) in src.iter().enumerate() {
                if s & mask != 0 {
                    b |= 0x80 >> i;
                }
            }
            out.push(b);
        }
    }
    out
}
