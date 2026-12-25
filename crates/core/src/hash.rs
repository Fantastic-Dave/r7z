//! Checksums offered by `h` and used inside containers.
use sha2::Digest;

pub struct Crc64(u64);
fn crc64_tables() -> &'static [[u64; 256]; 8] {
    static T: std::sync::OnceLock<Box<[[u64; 256]; 8]>> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = Box::new([[0u64; 256]; 8]);
        for i in 0..256u64 {
            let mut r = i;
            for _ in 0..8 {
                r = r >> 1 ^ (0xC96C5795D7870F42 & 0u64.wrapping_sub(r & 1));
            }
            t[0][i as usize] = r;
        }
        for k in 1..8 {
            for i in 0..256 {
                let p = t[k - 1][i];
                t[k][i] = p >> 8 ^ t[0][p as usize & 255];
            }
        }
        t
    })
}
impl Default for Crc64 {
    fn default() -> Self {
        Crc64(!0)
    }
}
impl Crc64 {
    pub fn update(&mut self, b: &[u8]) {
        let t = crc64_tables();
        let mut c = self.0;
        let mut it = b.chunks_exact(8);
        for w in &mut it {
            c ^= u64::from_le_bytes(w.try_into().unwrap());
            let x = c.to_le_bytes();
            c = 0;
            for k in 0..8 {
                c ^= t[7 - k][x[k] as usize];
            }
        }
        for &x in it.remainder() {
            c = c >> 8 ^ t[0][(c as u8 ^ x) as usize];
        }
        self.0 = c;
    }
    pub fn finish(&self) -> u64 {
        !self.0
    }
}

pub enum Hasher {
    Crc32(crc32fast::Hasher),
    Crc64(Crc64),
    Xxh64(Box<xxhash_rust::xxh64::Xxh64>),
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
    Sha3(sha3::Sha3_256),
    Blake2sp(Box<Blake2sp>),
}
pub const NAMES: [&str; 10] = ["CRC32", "CRC64", "XXH64", "MD5", "SHA1", "SHA256", "SHA384", "SHA512", "SHA3-256", "BLAKE2sp"];
impl Hasher {
    pub fn new(name: &str) -> Option<Self> {
        Some(match name.to_ascii_uppercase().as_str() {
            "CRC32" => Hasher::Crc32(Default::default()),
            "CRC64" => Hasher::Crc64(Default::default()),
            "XXH64" => Hasher::Xxh64(Box::new(xxhash_rust::xxh64::Xxh64::new(0))),
            "MD5" => Hasher::Md5(Default::default()),
            "SHA1" => Hasher::Sha1(Default::default()),
            "SHA256" => Hasher::Sha256(Default::default()),
            "SHA384" => Hasher::Sha384(Default::default()),
            "SHA512" => Hasher::Sha512(Default::default()),
            "SHA3-256" => Hasher::Sha3(Default::default()),
            "BLAKE2SP" => Hasher::Blake2sp(Default::default()),
            _ => return None,
        })
    }
    pub fn update(&mut self, b: &[u8]) {
        match self {
            Hasher::Crc32(h) => h.update(b),
            Hasher::Crc64(h) => h.update(b),
            Hasher::Xxh64(h) => h.update(b),
            Hasher::Md5(h) => h.update(b),
            Hasher::Sha1(h) => h.update(b),
            Hasher::Sha256(h) => h.update(b),
            Hasher::Sha384(h) => h.update(b),
            Hasher::Sha512(h) => h.update(b),
            Hasher::Sha3(h) => h.update(b),
            Hasher::Blake2sp(h) => h.update(b),
        }
    }
    /// Digest as bytes in the order 7-Zip sums them (CRCs little endian).
    pub fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Crc32(h) => h.finalize().to_le_bytes().to_vec(),
            Hasher::Crc64(h) => h.finish().to_le_bytes().to_vec(),
            Hasher::Xxh64(h) => h.digest().to_le_bytes().to_vec(),
            Hasher::Md5(h) => h.finalize().to_vec(),
            Hasher::Sha1(h) => h.finalize().to_vec(),
            Hasher::Sha256(h) => h.finalize().to_vec(),
            Hasher::Sha384(h) => h.finalize().to_vec(),
            Hasher::Sha512(h) => h.finalize().to_vec(),
            Hasher::Sha3(h) => h.finalize().to_vec(),
            Hasher::Blake2sp(h) => h.finish().to_vec(),
        }
    }
}
/// CRCs print as big endian numbers, the rest as byte strings.
pub fn show(d: &[u8]) -> String {
    if d.len() <= 8 {
        d.iter().rev().map(|b| format!("{b:02X}")).collect()
    } else {
        crate::util::hex(d)
    }
}

/// BLAKE2sp: eight BLAKE2s leaves joined by a root node (used by RAR 5).
/// The `blake2` crate has no tree parameters, so the compression is here.
pub struct Blake2sp {
    leaf: [B2s; 8],
    buf: Vec<u8>,
}
#[derive(Clone)]
struct B2s {
    h: [u32; 8],
    t: u64,
    buf: [u8; 64],
    n: usize,
}
const IV: [u32; 8] = [0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19];
const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];
impl B2s {
    fn new(node: u32, depth: u32) -> Self {
        let mut h = IV;
        h[0] ^= 32 | 8 << 16 | 2 << 24; // digest 32, fanout 8, depth 2
        h[2] ^= node;
        h[3] ^= depth << 16 | 32 << 24; // node depth, inner length 32
        B2s { h, t: 0, buf: [0; 64], n: 0 }
    }
    fn block(&mut self, last: bool, last_node: bool) {
        let mut m = [0u32; 16];
        for (x, c) in m.iter_mut().zip(self.buf.chunks_exact(4)) {
            *x = u32::from_le_bytes(c.try_into().unwrap());
        }
        let mut v = [0u32; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..].copy_from_slice(&IV);
        v[12] ^= self.t as u32;
        v[13] ^= (self.t >> 32) as u32;
        if last {
            v[14] = !v[14];
        }
        if last_node {
            v[15] = !v[15];
        }
        for s in &SIGMA {
            let mut g = |a: usize, b: usize, c: usize, d: usize, i: usize| {
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[i] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(16);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(12);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[i + 1] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(8);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(7);
            };
            g(0, 4, 8, 12, 0);
            g(1, 5, 9, 13, 2);
            g(2, 6, 10, 14, 4);
            g(3, 7, 11, 15, 6);
            g(0, 5, 10, 15, 8);
            g(1, 6, 11, 12, 10);
            g(2, 7, 8, 13, 12);
            g(3, 4, 9, 14, 14);
        }
        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
    }
    fn update(&mut self, mut b: &[u8]) {
        while !b.is_empty() {
            if self.n == 64 {
                self.t += 64;
                self.block(false, false);
                self.n = 0;
            }
            let k = b.len().min(64 - self.n);
            self.buf[self.n..self.n + k].copy_from_slice(&b[..k]);
            self.n += k;
            b = &b[k..];
        }
    }
    fn finish(mut self, last_node: bool) -> [u8; 32] {
        self.t += self.n as u64;
        self.buf[self.n..].fill(0);
        self.block(true, last_node);
        let mut o = [0; 32];
        for (c, h) in o.chunks_exact_mut(4).zip(self.h) {
            c.copy_from_slice(&h.to_le_bytes());
        }
        o
    }
}
impl Default for Blake2sp {
    fn default() -> Self {
        Blake2sp { leaf: std::array::from_fn(|i| B2s::new(i as u32, 0)), buf: vec![] }
    }
}
impl Blake2sp {
    pub fn update(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 1 << 14 {
            let n = self.buf.len() / 512 * 512;
            self.eat(n);
        }
    }
    fn eat(&mut self, n: usize) {
        for (i, c) in self.buf[..n].chunks(64).enumerate() {
            self.leaf[i & 7].update(c);
        }
        self.buf.drain(..n);
    }
    pub fn finish(mut self) -> [u8; 32] {
        let n = self.buf.len();
        self.eat(n);
        let mut root = B2s::new(0, 1);
        for (i, l) in self.leaf.into_iter().enumerate() {
            root.update(&l.finish(i == 7));
        }
        root.finish(true)
    }
}
