//! Executable filter (`0x40481e` in UnUHARC 0.6b), flags2 bit0, files of at
//! least 1 KB.  Driven per output chunk by `0x404dce`, which keeps up to 4
//! bytes of look-ahead in `0x433da4` and an overshoot count in `0x433dc4`, so
//! that the streaming result equals a single pass over the whole file; this
//! module performs that single pass.
//!
//! Detection at offset 0: `MZ`/`ZM`/`MQ` (DOS/PE), `\x7fELF` (then bytes 18,19
//! must be `03 00`, i386, or the whole filter is switched off) or `FBOV`.
//! Positions `p < size - 15` are processed.
//!
//! **MZ relocation table** (only if `16 <= e_crlc <= 0x2000`, read at offsets
//! 6..7, and `e_lfarlc >= 0x1c` with `e_lfarlc + 4*e_crlc < size`, offsets
//! 24..25): the stored table is byte-planar (all byte 0s, then byte 1s, ...)
//! and delta coded per u16 lane with distance 2 words.  It is rebuilt and
//! written in place.  If `e_crlc` is out of range the E8 scan starts at 8.
//!
//! **E8/E9 scan** (from the end of the MZ table, offset 20 for ELF, 8 for an
//! MZ without valid table, 0 for FBOV).  For each `E8`/`E9` at `p` with a
//! nonzero LE operand `x` (signed) at `p+1`:
//!
//! * PPM archives only (`0x433e36`): `s` = `x` with bytes 0 and 2 swapped; if
//!   `x` or `s` lies in `[-p, size)`, `x = s` (written back);
//! * `0 < x < size`: `x = x - p` (`x == p` gives `-p`), advance 5;
//! * `-p <= x < 0`: `x = x + size`, advance 5;
//! * otherwise, unless the high word is 0, `(size-1) >> 16` or `(-p) >> 16`:
//!   a 128-entry move-to-front table of high words (reset to 0..127 per file)
//!   decodes low word `0x8000+i` as `table[i] - p` (and moves entry `i` to
//!   the front); any other low word `w` is replaced by `0x8000|i` while
//!   `w' = w + p` (then `0x8000+i+p`) is found at index `i`, and the final
//!   value is pushed to the front unless it is in `0x8000..0x8080`;
//!   advance 4.
//! * zero operand / untouched: advance 4.

pub struct Result {
    pub data: Vec<u8>,
    /// The filter accepted the file at offset 0 (this disables the WAV filter
    /// for the file: `[0x433db0] = 0` at `0x4048a6`).
    pub detected: bool,
}

fn rd16(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn rd32(d: &[u8], o: usize) -> i32 {
    i32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}
fn wr16(d: &mut [u8], o: usize, v: u16) {
    d[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn wr32(d: &mut [u8], o: usize, v: i32) {
    d[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

/// `ppm` = archive method is PPM (`0x42251f[method] == 4`, i.e. 0x18..=0x27).
pub fn unfilter(data: Vec<u8>, ppm: bool) -> Result {
    let mut data = data;
    let size = data.len() as i32;
    let lim = size - 15; // [ebp-0x18] for a single chunk at position 0
    if data.len() < 4 || lim <= 0 {
        return Result { data, detected: false };
    }
    let w = rd16(&data, 0);
    let mut mz = w == 0x5a4d || w == 0x4d5a || w == 0x514d; // 0x433e35
    let elf = rd32(&data, 0) as u32 == 0x464c_457f; // 0x433e34
    let fbov = rd32(&data, 0) as u32 == 0x564f_4246;
    if !(fbov || mz || elf) {
        return Result { data, detected: false };
    }
    let unchanged = |data: Vec<u8>| Result { data, detected: true };

    let mut p: i32 = 0;
    if elf {
        while p < 0x14 && p < lim {
            let b = data[p as usize];
            if (p == 0x12 && b != 3) || (p == 0x13 && b != 0) {
                return unchanged(data); // [0x433dd8] = 0
            }
            p += 1;
        }
    }

    // MZ header: relocation count and table offset.
    let mut da8: u32 = 0; // count, then end of table
    let mut d94: u32 = 0; // table offset
    while mz && p < 0x1a && p < lim {
        let b = data[p as usize] as u32;
        match p {
            6 => da8 = b,
            7 => {
                da8 += b << 8;
                mz = (0x10..=0x2000).contains(&da8);
            }
            0x18 => d94 = b,
            0x19 => {
                d94 += b << 8;
                da8 = d94.wrapping_add(da8 << 2);
                mz = d94 >= 0x1c && da8 < size as u32;
            }
            _ => {}
        }
        p += 1;
    }

    // Output assembly as done by 0x404dce: bytes written directly by the
    // filter, then buf[d8c .. d8c + size - d88].
    let mut prefix: Vec<u8> = Vec::new();
    let mut d88: usize = 0;
    let mut d8c: usize = 0;
    if mz && p >= 0x1a {
        while (p as u32) < d94 && p < lim {
            p += 1;
        }
        if p as u32 == d94 && p != 0 {
            prefix.extend_from_slice(&data[..p as usize]);
            d88 += p as usize;
            d8c += p as usize;
        }
        let mut planar: Vec<u8> = Vec::new(); // 0x433d90
        while (p as u32) < da8 && p < lim {
            planar.push(data[p as usize]);
            p += 1;
        }
        if p as u32 == da8 {
            let n = (da8 - d94) as usize;
            let mut tab = vec![0u8; n]; // 0x433db8
            let mut src = 0usize;
            for lane in 0..4 {
                let mut j = lane;
                while j < n {
                    tab[j] = planar[src];
                    src += 1;
                    j += 4;
                }
            }
            let m = ((n as u32) >> 1).wrapping_sub(1);
            let mut c = 2u32;
            while c <= m {
                let i = 2 * c as usize;
                let v = rd16(&tab, i).wrapping_add(rd16(&tab, i - 4));
                wr16(&mut tab, i, v);
                c += 1;
            }
            prefix.extend_from_slice(&tab);
            let k = n.min(p as usize);
            mz = false;
            d88 += k;
            d8c += k;
        } else {
            d88 += (p as usize).min(planar.len());
        }
    }
    let _ = mz;

    // E8/E9 scan.
    let mut mtf: [u16; 128] = std::array::from_fn(|i| i as u16); // 0x433040
    while p < lim {
        let pu = p as usize;
        let b = data[pu];
        if b != 0xe8 && b != 0xe9 {
            p += 1;
            continue;
        }
        let o = pu + 1;
        let mut x = rd32(&data, o);
        let mut adv = 4;
        if x != 0 {
            let np = p.wrapping_neg();
            if ppm {
                let u = x as u32;
                let s = (((u as i32) >> 16) as u32 & 0xff)
                    .wrapping_add(u & 0xff00_ff00)
                    .wrapping_add((u << 16) & 0x00ff_0000) as i32;
                if (x >= np && x < size) || (s >= np && s < size) {
                    adv = 5;
                    x = s;
                    wr32(&mut data, o, s);
                }
            }
            if x > 0 && x < size {
                let e = if x == p { 0 } else { x };
                adv = 5;
                wr32(&mut data, o, e.wrapping_sub(p));
            } else if x < 0 && x >= np {
                adv = 5;
                wr32(&mut data, o, x.wrapping_add(size));
            } else {
                let hi = rd16(&data, o + 2);
                if hi != 0 && hi != ((size - 1) >> 16) as u16 && hi != (np >> 16) as u16 {
                    let lo = rd16(&data, o);
                    let idx = (lo as u32).wrapping_add(0xffff_8000);
                    if idx < 0x80 {
                        let idx = idx as usize;
                        let v = mtf[idx];
                        wr16(&mut data, o, (v as i16 as i32).wrapping_sub(p) as u16);
                        if idx != 0 {
                            mtf.copy_within(0..idx, 1);
                            mtf[0] = v;
                        }
                    } else {
                        let mut v = lo.wrapping_add(p as u16);
                        while let Some(k) = mtf.iter().position(|&t| t == v) {
                            let code = 0x8000u16 | k as u16;
                            wr16(&mut data, o, code);
                            v = code.wrapping_add(p as u16);
                        }
                        if (v as i16) >= (0x8080u16 as i16) {
                            mtf.copy_within(0..127, 1);
                            mtf[0] = v;
                        }
                    }
                }
            }
        }
        p += adv;
    }

    if prefix.is_empty() && d88 == 0 {
        return unchanged(data);
    }
    let len = data.len().saturating_sub(d88);
    prefix.extend_from_slice(&data[d8c..(d8c + len).min(data.len())]);
    unchanged(prefix)
}
