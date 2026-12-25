//! CRC-32 (IEEE 802.3, reflected, poly 0xEDB88320).
//!
//! UHARC keeps the *running* register (initialised to `0xFFFFFFFF`) and only
//! complements it when comparing (`0x403035` in UnUHARC 0.6b).
//!
//! [`update`] uses slicing-by-8: eight 256-entry tables let the loop fold in
//! eight bytes per step instead of one.

const POLY: u32 = 0xEDB8_8320;

const fn make_tables() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { POLY ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut s = 1;
    while s < 8 {
        let mut i = 0;
        while i < 256 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xff) as usize];
            i += 1;
        }
        s += 1;
    }
    t
}

static TABLES: [[u32; 256]; 8] = make_tables();

/// The classic single-byte table (`TABLES[0]`), as used by the original.
pub static TABLE: [u32; 256] = TABLES[0];

/// Update a running (non-complemented) CRC register.
#[inline]
pub fn update(mut reg: u32, data: &[u8]) -> u32 {
    let t = &TABLES;
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        let lo = reg ^ u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        let hi = u32::from_le_bytes([c[4], c[5], c[6], c[7]]);
        reg = t[7][(lo & 0xff) as usize]
            ^ t[6][((lo >> 8) & 0xff) as usize]
            ^ t[5][((lo >> 16) & 0xff) as usize]
            ^ t[4][(lo >> 24) as usize]
            ^ t[3][(hi & 0xff) as usize]
            ^ t[2][((hi >> 8) & 0xff) as usize]
            ^ t[1][((hi >> 16) & 0xff) as usize]
            ^ t[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        reg = t[0][((reg ^ b as u32) & 0xff) as usize] ^ (reg >> 8);
    }
    reg
}

/// Standard CRC-32 of `data` (what is stored per file in the archive).
pub fn crc32(data: &[u8]) -> u32 {
    !update(0xFFFF_FFFF, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytewise(mut reg: u32, data: &[u8]) -> u32 {
        for &b in data {
            reg = TABLE[((reg ^ b as u32) & 0xff) as usize] ^ (reg >> 8);
        }
        reg
    }

    #[test]
    fn known_values() {
        assert_eq!(crc32(b"A"), 0xD3D9_9E8B);
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn slicing_matches_bytewise() {
        let mut x = 0x1234_5678u32;
        let data: Vec<u8> = (0..1000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        for len in 0..data.len() {
            for start in [0usize, 1, 3, 7] {
                if start <= len {
                    let s = &data[start..len];
                    assert_eq!(update(0xFFFF_FFFF, s), bytewise(0xFFFF_FFFF, s));
                    assert_eq!(update(0x0BAD_F00D, s), bytewise(0x0BAD_F00D, s));
                }
            }
        }
    }
}
