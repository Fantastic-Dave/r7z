//! Multimedia delta filter (`0x404665` in UnUHARC 0.6b), flags2 bit1.
//!
//! Despite the name it handles three formats, matched against 36-byte
//! templates (`?` = 0x3f is a wildcard):
//!
//! * `0x4222b3` – BMP: `"BM"`, planes 1, 24 bpp, compression 0 → stride 3;
//! * `0x4222fb` – Creative Voice File (VOC, 8-bit codec 0 block) → stride 1;
//! * `0x4222d7` – RIFF/WAVE PCM: channels (byte 22) must be 1 or 2, bits
//!   (byte 34) 8 or 16 → stride = channels * (bits / 8).
//!
//! Bytes `0..36` are passed through unchanged.  From offset 36 on each byte
//! is decoded independently per stride lane `k = pos % stride`:
//!
//! ```text
//! v   = in            (or -in if lane k's sign flag is set)
//! if in >= 0x80: toggle lane k's sign flag
//! out = v + out[pos - stride]          (0 before offset 36)
//! ```
//!
//! The state (position, stride, history, sign flags) persists across the
//! output chunks of one file, so processing the whole file at once is
//! equivalent to the streaming original.

const BMP: &[u8; 36] = b"BM????????????????????????\x01\x00\x18\x00\x00\x00\x00\x00??";
const VOC: &[u8; 36] = b"Creative Voice File\x1a\x1a\x00\x0a\x01\x29\x11\x01????\x00????";
const WAV: &[u8; 36] = b"RIFF????WAVEfmt ????\x01\x00?\x00???????????\x00";

pub fn unfilter(data: Vec<u8>) -> Vec<u8> {
    let mut data = data;
    // per-file flags 0x433e31 (BMP), 0x433e30 (VOC), 0x433e32 (WAV)
    let (mut bmp, mut voc, mut wav) = (true, true, true);
    let mut ch: u8 = 0; // 0x433e37
    let mut shift: u8 = 0; // 0x433e33
    let mut hist: u32 = 0; // 0x433da0
    let mut sign = [false; 4]; // 0x433dac
    let mut pos = 0usize;
    while pos < data.len() && pos < 36 {
        let b = data[pos];
        if bmp && BMP[pos] != b'?' && BMP[pos] != b {
            bmp = false;
        }
        if voc && VOC[pos] != b'?' && VOC[pos] != b {
            voc = false;
        }
        if wav && WAV[pos] != b'?' && WAV[pos] != b {
            wav = false;
        }
        if !bmp && !voc && !wav {
            return data;
        }
        if pos == 22 {
            hist = 0;
            sign = [false; 4];
            ch = b;
            if wav && ch != 1 && ch != 2 {
                return data;
            }
        }
        if pos == 34 {
            if bmp {
                ch = 3;
            }
            if voc {
                ch = 1;
            }
            if wav {
                if b == 0x10 {
                    ch = ch.wrapping_add(ch);
                } else if b != 8 {
                    return data;
                }
            }
            shift = ch.wrapping_shl(3).wrapping_sub(8);
        }
        pos += 1;
    }
    let stride = ch as usize;
    if pos < data.len() && stride == 0 {
        // idiv by zero in the original; cannot happen for a matched header.
        return data;
    }
    while pos < data.len() {
        let c = data[pos];
        let k = pos % stride;
        let mut v = c;
        if sign[k] {
            v = v.wrapping_neg();
        }
        if c >= 0x80 {
            sign[k] = !sign[k];
        }
        let pred = (hist >> (shift & 31)) as u8;
        let o = v.wrapping_add(pred);
        data[pos] = o;
        hist = (hist << 8).wrapping_add(o as u32);
        pos += 1;
    }
    data
}
