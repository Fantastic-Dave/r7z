//! Brotli through the `brotli` crate, plus the framing of 7-Zip ZS, which
//! puts a small skippable header before each independent piece.
use crate::error::*;
use crate::io::*;
use crate::util::check_mem;
use std::io::{self, Read, Write};

/// `50 2A 4D 18, 8, packed size, "BR", unpacked size in 64 KB units`
pub fn mt_header(h: &[u8]) -> Option<u32> {
    (h.len() >= 16 && le32(h, 0) == 0x184d2a50 && le32(h, 4) == 8 && &h[12..14] == b"BR").then(|| le32(h, 8))
}
pub struct BrotliDecoder {
    d: Option<Box<brotli_decompressor::Decompressor<Rd>>>,
    /// Input between frames; `None` for a plain stream.
    inp: Option<std::sync::Arc<std::sync::Mutex<ByteIn>>>,
}
struct Piece(std::sync::Arc<std::sync::Mutex<ByteIn>>, u64);
impl Read for Piece {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = (b.len() as u64).min(self.1) as usize;
        let n = self.0.lock().map_err(|_| bad(""))?.read(&mut b[..n])?;
        self.1 -= n as u64;
        Ok(n)
    }
}
impl BrotliDecoder {
    pub fn new(mut inp: ByteIn) -> io::Result<Self> {
        let mt = mt_header(inp.peek(16)?).is_some();
        // Ordinary windows are at most 16 MB.
        check_mem(1 << 26)?;
        Ok(if mt { BrotliDecoder { d: None, inp: Some(std::sync::Arc::new(std::sync::Mutex::new(inp))) } } else { BrotliDecoder { d: Some(Box::new(brotli_decompressor::Decompressor::new(Box::new(inp) as Rd, 1 << 16))), inp: None } })
    }
}
impl Read for BrotliDecoder {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if let Some(d) = &mut self.d {
                let n = d.read(out).map_err(|e| if e.kind() == io::ErrorKind::InvalidData { bad("BROTLI") } else { e })?;
                if n > 0 || self.inp.is_none() {
                    return Ok(n);
                }
                self.d = None;
            }
            let a = self.inp.as_ref().unwrap();
            let mut g = a.lock().map_err(|_| bad(""))?;
            let h = g.peek(16)?;
            if h.is_empty() {
                return Ok(0);
            }
            let n = mt_header(h).ok_or_else(|| bad("BROTLI"))?;
            g.skip(16)?;
            drop(g);
            self.d = Some(Box::new(brotli_decompressor::Decompressor::new(Box::new(Piece(a.clone(), n as u64)) as Rd, 1 << 16)));
        }
    }
}
/// `framed` cuts the data into pieces compressed on all threads, as 7-Zip ZS
/// does; a `.br` file is a single plain stream.
pub fn encode(level: u32, threads: usize, framed: bool, src: &mut dyn Read, w: &mut dyn Write) -> Result<()> {
    let q = level.min(11);
    let lg = if q >= 5 { 24 } else { 22 };
    if !framed {
        let mut e = brotli::CompressorWriter::new(w, 1 << 16, q, lg);
        io::copy(src, &mut e)?;
        e.finish()?.flush()?;
        return Ok(());
    }
    let block = if q >= 9 { 16 << 20 } else { 8 << 20 };
    let f = move |b: Vec<u8>| -> Result<Vec<u8>> {
        let mut e = brotli::CompressorWriter::new(Vec::with_capacity(b.len() / 2), 1 << 16, q, lg);
        e.write_all(&b)?;
        let v = e.finish()?;
        let mut o = Vec::with_capacity(v.len() + 16);
        for x in [0x184d2a50, 8, v.len() as u32] {
            o.extend_from_slice(&x.to_le_bytes());
        }
        o.extend_from_slice(b"BR");
        o.extend_from_slice(&(b.len().div_ceil(1 << 16) as u16).to_le_bytes());
        o.extend(v);
        Ok(o)
    };
    super::par::ordered(threads, src, block, f, w)
}
