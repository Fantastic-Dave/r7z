//! Method 0x01: run-length coding (`0x40b504` in UnUHARC 0.6b).
//!
//! Hidden compressor switch `-mr`.  An escape byte `e` starts at `0xED`.
//! Bytes other than `e` and `e+1` are literals.  After an escape byte a second
//! byte `c` follows:
//!
//! * escape `e`  : emit `c` three times;
//! * escape `e+1`:
//!   * `c` in 0..=1 : emit literal `e+c` once, then `e -= 0x40`;
//!   * `c` in 2..=3 : emit literal `e+c-2` twice, then `e -= 0x40`;
//!   * `c == 0xFF`  : 16-bit LE count, then the byte to repeat;
//!   * otherwise    : `c` is the count, then the byte to repeat.
//!
//! Note: the escape is updated *after* the emitted value is computed.

use super::DecodeError;

pub fn decode(input: &[u8], out_len: usize) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::with_capacity(out_len);
    let mut pos = 0usize;
    let mut next = || -> Result<u8, DecodeError> {
        let b = *input.get(pos).ok_or(DecodeError::InputExhausted)?;
        pos += 1;
        Ok(b)
    };
    let mut esc: u8 = 0xED;
    while out.len() < out_len {
        let b = next()?;
        let d = b.wrapping_sub(esc);
        if d > 1 {
            out.push(b);
            continue;
        }
        let c = next()?;
        if d == 0 {
            out.extend_from_slice(&[c, c, c]);
            continue;
        }
        match c {
            0 | 1 => {
                out.push(esc.wrapping_add(c));
                esc = esc.wrapping_sub(0x40);
            }
            2 | 3 => {
                let v = esc.wrapping_add(c).wrapping_sub(2);
                out.extend_from_slice(&[v, v]);
                esc = esc.wrapping_sub(0x40);
            }
            0xFF => {
                let lo = next()? as usize;
                let hi = next()? as usize;
                let v = next()?;
                out.resize(out.len() + (lo | hi << 8), v);
            }
            n => {
                let v = next()?;
                out.resize(out.len() + n as usize, v);
            }
        }
    }
    out.truncate(out_len);
    Ok(out)
}
