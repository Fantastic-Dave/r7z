//! Encryption used by the archive formats. Primitives come from RustCrypto.
use crate::error::*;
use crate::io::*;
use aes::cipher::{BlockDecryptMut, BlockEncrypt, BlockEncryptMut, KeyInit, KeyIvInit, StreamCipher};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};

pub enum CbcDec {
    A128(cbc::Decryptor<aes::Aes128>),
    A256(cbc::Decryptor<aes::Aes256>),
}
impl CbcDec {
    pub fn new(key: &[u8], iv: &[u8; 16]) -> Self {
        if key.len() == 16 {
            CbcDec::A128(cbc::Decryptor::new(key.into(), iv.into()))
        } else {
            CbcDec::A256(cbc::Decryptor::new(key.into(), iv.into()))
        }
    }
    pub fn run(&mut self, b: &mut [u8]) {
        // Whole runs at once, so the cipher can work on eight blocks in parallel.
        let (c, _) = aes::cipher::inout::InOutBuf::from(b).into_chunks();
        match self {
            CbcDec::A128(d) => d.decrypt_blocks_inout_mut(c),
            CbcDec::A256(d) => d.decrypt_blocks_inout_mut(c),
        }
    }
}
/// Random access to CBC encrypted data: a block needs only the one before.
pub struct CbcSource {
    pub src: Source,
    pub key: [u8; 32],
    pub iv: [u8; 16],
}
impl ReadAt for CbcSource {
    fn read_at(&self, off: u64, out: &mut [u8]) -> io::Result<usize> {
        let skip = (off & 15) as usize;
        let start = off - skip as u64;
        let n = (skip + out.len()).next_multiple_of(16).min(1 << 16);
        let mut iv = self.iv;
        if start > 0 {
            iv.copy_from_slice(&self.src.get(start - 16, 16)?);
        }
        let mut b = self.src.upto(start, n)?;
        b.truncate(b.len() & !15);
        CbcDec::new(&self.key, &iv).run(&mut b);
        let k = b.len().saturating_sub(skip).min(out.len());
        out[..k].copy_from_slice(&b[skip.min(b.len())..][..k]);
        Ok(k)
    }
    fn len(&self) -> u64 {
        self.src.len() & !15
    }
}
/// AES-CBC decryption of a stream made of whole blocks.
pub struct CbcReader {
    r: Rd,
    d: CbcDec,
    buf: Vec<u8>,
    at: usize,
    end: usize,
}
impl CbcReader {
    pub fn new(r: Rd, key: &[u8], iv: &[u8; 16]) -> Self {
        CbcReader { r, d: CbcDec::new(key, iv), buf: vec![0; 1 << 16], at: 0, end: 0 }
    }
}
impl Read for CbcReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at == self.end {
            self.end = read_full(&mut self.r, &mut self.buf)? & !15;
            self.at = 0;
            self.d.run(&mut self.buf[..self.end]);
        }
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

pub fn random(b: &mut [u8]) -> Result<()> {
    getrandom::getrandom(b).map_err(|e| Error::Msg(format!("no random source: {e}")))
}

// ------------------------------------------------------------------- 7z

fn utf16(p: &str) -> Vec<u8> {
    p.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}
pub fn sevenz_key(password: &str, salt: &[u8], cycles: u32) -> [u8; 32] {
    let pw = utf16(password);
    let mut k = [0u8; 32];
    if cycles == 0x3f {
        for (d, s) in k.iter_mut().zip(salt.iter().chain(&pw)) {
            *d = *s;
        }
        return k;
    }
    // Hash many rounds per update; tiny updates would dominate the cost.
    let one = salt.len() + pw.len() + 8;
    let batch = 64usize.min(1 << cycles.min(6));
    let mut buf = Vec::with_capacity(one * batch);
    for _ in 0..batch {
        buf.extend_from_slice(salt);
        buf.extend_from_slice(&pw);
        buf.extend_from_slice(&[0; 8]);
    }
    let mut h = Sha256::new();
    let mut n = 0u64;
    while n < 1 << cycles {
        for i in 0..batch {
            let e = (i + 1) * one;
            buf[e - 8..e].copy_from_slice(&n.to_le_bytes());
            n += 1;
        }
        h.update(&buf);
    }
    k.copy_from_slice(&h.finalize());
    k
}
pub struct SevenAes {
    pub cycles: u32,
    pub salt: Vec<u8>,
    pub iv: [u8; 16],
}
impl SevenAes {
    pub fn parse(p: &[u8]) -> Result<Self> {
        let mut iv = [0; 16];
        if p.is_empty() {
            return Ok(SevenAes { cycles: 0, salt: vec![], iv });
        }
        let cycles = (p[0] & 0x3f) as u32;
        // 2^cycles hash rounds: more than this is an attempt to hang us.
        if cycles > 24 && cycles != 0x3f {
            return unsup("7zAES key strength");
        }
        if p[0] & 0xc0 == 0 {
            return Ok(SevenAes { cycles, salt: vec![], iv });
        }
        if p.len() < 2 {
            return data("7zAES properties");
        }
        let sl = (p[0] >> 7) as usize + (p[1] >> 4) as usize;
        let il = (p[0] >> 6 & 1) as usize + (p[1] & 15) as usize;
        if p.len() != 2 + sl + il {
            return data("7zAES properties");
        }
        iv[..il].copy_from_slice(&p[2 + sl..]);
        Ok(SevenAes { cycles, salt: p[2..2 + sl].to_vec(), iv })
    }
    pub fn fresh() -> Result<Self> {
        let mut iv = [0; 16];
        random(&mut iv)?;
        Ok(SevenAes { cycles: 19, salt: vec![], iv })
    }
    pub fn blob(&self) -> Vec<u8> {
        let mut v = vec![self.cycles as u8 | 0x40, 0x0f];
        v.extend_from_slice(&self.iv);
        v
    }
}
/// AES-256-CBC writer; pads the last block with zeros in `finish`.
pub struct CbcWriter<'a> {
    pub w: &'a mut dyn Write,
    e: cbc::Encryptor<aes::Aes256>,
    buf: Vec<u8>,
}
impl<'a> CbcWriter<'a> {
    pub fn new(w: &'a mut dyn Write, key: &[u8; 32], iv: &[u8; 16]) -> Self {
        CbcWriter { w, e: cbc::Encryptor::new(key.into(), iv.into()), buf: Vec::new() }
    }
    fn go(&mut self) -> io::Result<()> {
        let n = self.buf.len() & !15;
        for c in self.buf[..n].chunks_exact_mut(16) {
            self.e.encrypt_block_mut(c.into());
        }
        self.w.write_all(&self.buf[..n])?;
        self.buf.drain(..n);
        Ok(())
    }
    pub fn finish(mut self) -> io::Result<()> {
        while self.buf.len() % 16 != 0 {
            self.buf.push(0);
        }
        self.go()
    }
}
impl Write for CbcWriter<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(b);
        if self.buf.len() >= 1 << 16 {
            self.go()?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ------------------------------------------------------------------ zip

pub struct ZipCrypto {
    k: [u32; 3],
}
fn crc1(c: u32, b: u8) -> u32 {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        let mut t = [0; 256];
        for i in 0..256u32 {
            let mut r = i;
            for _ in 0..8 {
                r = r >> 1 ^ (0xEDB88320 & 0u32.wrapping_sub(r & 1));
            }
            t[i as usize] = r;
        }
        t
    });
    t[((c ^ b as u32) & 255) as usize] ^ c >> 8
}
impl ZipCrypto {
    pub fn new(pw: &[u8]) -> Self {
        let mut z = ZipCrypto { k: [0x12345678, 0x23456789, 0x34567890] };
        for &b in pw {
            z.up(b);
        }
        z
    }
    fn up(&mut self, b: u8) {
        self.k[0] = crc1(self.k[0], b);
        self.k[1] = self.k[1].wrapping_add(self.k[0] & 255).wrapping_mul(0x8088405).wrapping_add(1);
        self.k[2] = crc1(self.k[2], (self.k[1] >> 24) as u8);
    }
    fn ks(&self) -> u8 {
        let t = (self.k[2] | 2) & 0xffff;
        (t.wrapping_mul(t ^ 1) >> 8) as u8
    }
    pub fn dec(&mut self, b: &mut [u8]) {
        for x in b {
            *x ^= self.ks();
            self.up(*x);
        }
    }
    pub fn enc(&mut self, b: &mut [u8]) {
        for x in b {
            let k = self.ks();
            self.up(*x);
            *x ^= k;
        }
    }
}
pub struct ZipCryptoReader {
    pub r: Rd,
    pub z: ZipCrypto,
}
impl Read for ZipCryptoReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(out)?;
        self.z.dec(&mut out[..n]);
        Ok(n)
    }
}

pub enum Ctr {
    A128(ctr::Ctr128LE<aes::Aes128>),
    A192(ctr::Ctr128LE<aes::Aes192>),
    A256(ctr::Ctr128LE<aes::Aes256>),
}
/// WinZip AES state; strength 1..=3.
pub struct WzAes {
    ctr: Ctr,
    pub mac: Hmac<Sha1>,
    pub verify: [u8; 2],
}
impl WzAes {
    pub fn new(pw: &[u8], salt: &[u8], strength: u8) -> Self {
        let kl = 8 + strength as usize * 8;
        let mut dk = vec![0u8; kl * 2 + 2];
        pbkdf2::pbkdf2_hmac::<Sha1>(pw, salt, 1000, &mut dk);
        let mut iv = [0u8; 16];
        iv[0] = 1;
        let k = &dk[..kl];
        let ctr = match strength {
            1 => Ctr::A128(ctr::Ctr128LE::new(k.into(), &iv.into())),
            2 => Ctr::A192(ctr::Ctr128LE::new(k.into(), &iv.into())),
            _ => Ctr::A256(ctr::Ctr128LE::new(k.into(), &iv.into())),
        };
        WzAes { ctr, mac: <Hmac<Sha1> as Mac>::new_from_slice(&dk[kl..kl * 2]).unwrap(), verify: [dk[kl * 2], dk[kl * 2 + 1]] }
    }
    pub fn xor(&mut self, b: &mut [u8]) {
        match &mut self.ctr {
            Ctr::A128(c) => c.apply_keystream(b),
            Ctr::A192(c) => c.apply_keystream(b),
            Ctr::A256(c) => c.apply_keystream(b),
        }
    }
}
/// Decrypts and checks the trailing authentication code.
pub struct WzReader {
    pub r: Rd,
    pub left: u64,
    pub a: Option<WzAes>,
}
impl Read for WzReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            if let Some(a) = self.a.take() {
                let mut t = [0; 10];
                self.r.read_exact(&mut t)?;
                if a.mac.finalize().into_bytes()[..10] != t {
                    return Err(Error::Crc.into());
                }
            }
            return Ok(0);
        }
        let n = (out.len() as u64).min(self.left) as usize;
        let n = self.r.read(&mut out[..n])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.left -= n as u64;
        let a = self.a.as_mut().unwrap();
        a.mac.update(&out[..n]);
        a.xor(&mut out[..n]);
        Ok(n)
    }
}

// ------------------------------------------------------------------ rar

/// RAR 3.x key and IV.
pub fn rar3_key(password: &str, salt: Option<&[u8]>) -> ([u8; 16], [u8; 16]) {
    let mut raw = utf16(password);
    raw.truncate(127 * 2);
    if let Some(s) = salt {
        raw.extend_from_slice(s);
    }
    let mut h = Sha1::new();
    let mut iv = [0; 16];
    for i in 0..1u32 << 18 {
        h.update(&raw);
        h.update(&i.to_le_bytes()[..3]);
        if i % (1 << 14) == 0 {
            iv[(i >> 14) as usize] = h.clone().finalize()[19];
        }
    }
    let d = h.finalize();
    let mut k = [0; 16];
    for i in 0..16 {
        k[i] = d[i / 4 * 4 + 3 - i % 4];
    }
    (k, iv)
}
/// RAR 5 keys: (AES key, hash key, password check).
pub fn rar5_keys(password: &str, salt: &[u8], lg: u32) -> ([u8; 32], [u8; 32], [u8; 8]) {
    let prf = <Hmac<Sha256> as Mac>::new_from_slice(password.as_bytes()).unwrap();
    let mut m = prf.clone();
    m.update(salt);
    m.update(&[0, 0, 0, 1]);
    let mut u: [u8; 32] = m.finalize().into_bytes().into();
    let mut f = u;
    let mut out = [[0u8; 32]; 3];
    let counts = [(1u32 << lg) - 1, 16, 16];
    for (o, &c) in out.iter_mut().zip(&counts) {
        for _ in 0..c {
            let mut m = prf.clone();
            m.update(&u);
            u = m.finalize().into_bytes().into();
            for i in 0..32 {
                f[i] ^= u[i];
            }
        }
        *o = f;
    }
    let mut chk = [0u8; 8];
    for i in 0..32 {
        chk[i & 7] ^= out[2][i];
    }
    (out[0], out[1], chk)
}
pub fn hmac_sha256(key: &[u8], b: &[u8]) -> [u8; 32] {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).unwrap();
    m.update(b);
    m.finalize().into_bytes().into()
}
pub fn aes128_ecb(key: &[u8; 16], block: &mut [u8; 16]) {
    aes::Aes128::new(key.into()).encrypt_block(block.into());
}
