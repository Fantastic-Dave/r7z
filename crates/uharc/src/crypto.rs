//! UHARC 0.6 stream cipher.
//!
//! * Key schedule: `0x40173a` in UnUHARC 0.6b.
//! * Keystream:    `0x40367a`.
//!
//! The contents table is *always* encrypted.  Without a user password the key
//! is derived from the literal string `"UHARC Default Password"`.

use crate::crc;

pub const DEFAULT_PASSWORD: &[u8] = b"UHARC Default Password";

/// 256-byte key produced by the key schedule.
#[derive(Clone)]
pub struct Key(pub [u8; 256]);

impl Key {
    pub fn derive(password: &[u8]) -> Key {
        let mut k = [0u8; 256];
        let len = password.len();
        k[0] = len as u8;
        if len > 0 {
            for i in 0..255 {
                k[1 + i] = password[i % len];
            }
        }
        // 32 rounds: CRC the whole buffer, xor CRC and !CRC into the next two dwords.
        for r in 0..32 {
            let c = crc::update(0xFFFF_FFFF, &k);
            let o = 8 * r;
            let w0 = u32::from_le_bytes(k[o..o + 4].try_into().unwrap()) ^ c;
            let w1 = u32::from_le_bytes(k[o + 4..o + 8].try_into().unwrap()) ^ !c;
            k[o..o + 4].copy_from_slice(&w0.to_le_bytes());
            k[o + 4..o + 8].copy_from_slice(&w1.to_le_bytes());
        }
        Key(k)
    }

    pub fn default_key() -> Key {
        Key::derive(DEFAULT_PASSWORD)
    }
}

/// Keystream state.  A fresh `Cipher` is started for every independently
/// encrypted region (data stream, and each of the three contents-table parts).
pub struct Cipher {
    s: [u8; 256],
    i: u8,
}

impl Cipher {
    pub fn new(key: &Key) -> Cipher {
        Cipher { s: key.0, i: 0 }
    }

    pub fn apply(&mut self, buf: &mut [u8]) {
        let s = &mut self.s;
        let mut i = self.i;
        for b in buf.iter_mut() {
            let a = s[i as usize];
            i = i.wrapping_add(1);
            let c = s[i as usize];
            let v = a.wrapping_add(c);
            s[i as usize] = v;
            *b ^= v;
            let t = i.wrapping_sub(2) as usize;
            s[t] = s[t].wrapping_sub(c);
        }
        self.i = i;
    }
}

pub fn decrypt(key: &Key, data: &[u8]) -> Vec<u8> {
    let mut v = data.to_vec();
    Cipher::new(key).apply(&mut v);
    v
}
