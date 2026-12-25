//! LZ4 frames; not a 7-Zip format, but the decoder is here anyway.
use crate::arc::*;
use crate::codec::lzh::lz4_into;
use crate::error::*;
use crate::io::*;
use std::io::{self, Read};

pub struct Lz4 {
    b: ByteIn,
    hist: Vec<u8>,
    at: usize,
    linked: bool,
    bcrc: bool,
    ccrc: bool,
    max: usize,
    legacy: bool,
    on: bool,
    any: bool,
}
impl Lz4 {
    fn new(b: ByteIn) -> Self {
        Lz4 { b, hist: vec![], at: 0, linked: false, bcrc: false, ccrc: false, max: 0, legacy: false, on: false, any: false }
    }
    fn u32(&mut self) -> io::Result<u32> {
        let mut b = [0; 4];
        self.b.read_exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn next(&mut self) -> io::Result<bool> {
        loop {
            if !self.on {
                if self.b.at_end()? {
                    return if self.any { Ok(false) } else { Err(io::ErrorKind::UnexpectedEof.into()) };
                }
                let m = self.u32()?;
                if m & 0xfffffff0 == 0x184d2a50 {
                    let n = self.u32()?;
                    self.b.skip(n as u64)?;
                    continue;
                }
                self.hist.clear();
                self.at = 0;
                self.legacy = m == 0x184c2102;
                if self.legacy {
                    self.max = 8 << 20;
                    self.linked = false;
                    self.bcrc = false;
                    self.ccrc = false;
                } else {
                    if m != 0x184d2204 {
                        return Err(bad("LZ4"));
                    }
                    let (f, d) = (self.b.byte()?, self.b.byte()?);
                    if f >> 6 != 1 || f & 1 != 0 {
                        return Err(Error::Unsupported("LZ4 frame".into()).into());
                    }
                    self.linked = f & 0x20 == 0;
                    self.bcrc = f & 0x10 != 0;
                    self.ccrc = f & 4 != 0;
                    self.max = 1 << (8 + 2 * (d >> 4 & 7).max(4));
                    self.b.skip(if f & 8 != 0 { 9 } else { 1 })?;
                }
                self.on = true;
                self.any = true;
            }
            if self.legacy && self.b.at_end()? {
                return Ok(false);
            }
            let n = self.u32()?;
            if self.legacy && (n == 0x184c2102 || n == 0x184d2204) {
                self.b.pos -= 4;
                self.on = false;
                continue;
            }
            if n == 0 {
                if self.ccrc {
                    self.b.skip(4)?;
                }
                self.on = false;
                continue;
            }
            let raw = !self.legacy && n >> 31 == 1;
            let k = (n & 0x7fffffff) as usize;
            if k > self.max + self.max / 200 + 64 {
                return Err(bad("LZ4"));
            }
            let d = read_chunk(&mut self.b, k)?;
            if d.len() < k {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if self.bcrc {
                self.b.skip(4)?;
            }
            // Keep 64 KB of history for linked blocks.
            let keep = if self.linked { self.hist.len().min(1 << 16) } else { 0 };
            self.hist.drain(..self.hist.len() - keep);
            self.at = keep;
            if raw {
                self.hist.extend(d);
            } else {
                lz4_into(&d, self.max, &mut self.hist)?;
            }
            if self.hist.len() > self.at {
                return Ok(true);
            }
        }
    }
}
impl Read for Lz4 {
    fn read(&mut self, o: &mut [u8]) -> io::Result<usize> {
        if o.is_empty() || self.at == self.hist.len() && !self.next()? {
            return Ok(0);
        }
        let n = o.len().min(self.hist.len() - self.at);
        o[..n].copy_from_slice(&self.hist[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
struct L(Source, Vec<Entry>);
impl Archive for L {
    fn kind(&self) -> &'static str {
        "lz4"
    }
    fn entries(&self) -> &[Entry] {
        &self.1
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn inner(&self) -> Option<usize> {
        self.1[0].path.ends_with(".tar").then_some(0)
    }
    fn stream(&self, _: usize) -> Result<Rd> {
        Ok(Box::new(Lz4::new(ByteIn::new(Box::new(self.0.reader(0, self.0.len()))))))
    }
}
pub fn open(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let e = Entry { path: super::single::inner_name(&o.name, &[(".tlz4", ".tar"), (".lz4", "")]), packed: Some(src.len()), method: "LZ4".into(), ..Default::default() };
    Ok(Box::new(L(src, vec![e])))
}
