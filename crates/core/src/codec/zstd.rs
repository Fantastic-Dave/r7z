//! Zstandard, on top of the `zstd-native` crate (a Rust port of libzstd).
use crate::error::*;
use crate::io::*;
use crate::util::check_mem;
use std::io::{self, Read, Write};
use zstd_native as z;

/// Decodes all frames of a stream, skippable ones included, and stops
/// quietly at anything else that follows them.
pub struct ZstdDecoder {
    d: z::StreamDecoder,
    inp: ByteIn,
    any: bool,
    inside: bool,
}
impl ZstdDecoder {
    pub fn new(inp: ByteIn) -> Self {
        let mut d = z::StreamDecoder::new();
        // Frames may ask for windows of up to 2 GB.
        d.set_window_log_max((20..=31).rev().find(|l| check_mem(1 << l).is_ok()).unwrap_or(20));
        d.set_ignore_checksum(cfg!(r7z_fuzz)).ok();
        ZstdDecoder { d, inp, any: false, inside: false }
    }
}
fn err(e: z::Error) -> io::Error {
    if e == z::Error::Truncated { io::ErrorKind::UnexpectedEof.into() } else { bad(&format!("ZSTD: {e}")) }
}
impl Read for ZstdDecoder {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.inside {
                let p = self.inp.peek(4)?;
                let m = if p.len() == 4 { le32(p, 0) } else { 0 };
                if m & 0xfffffff0 != 0x184d2a50 && m != 0xfd2fb528 {
                    return if self.any { Ok(0) } else { Err(bad("ZSTD")) };
                }
                self.any = true;
            }
            self.inp.ensure(1)?;
            let b = &self.inp.buf[self.inp.pos..self.inp.end];
            let eof = b.is_empty();
            let p = self.d.decode(b, out).map_err(err)?;
            self.inp.pos += p.read;
            self.inside = !p.at_frame_boundary;
            if p.written > 0 {
                return Ok(p.written);
            }
            if eof && self.inside {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
    }
}

pub fn encode(level: i32, threads: usize, size: Option<u64>, src: &mut dyn Read, w: &mut dyn Write) -> Result<()> {
    let mut e = z::Encoder::new(w, level);
    e.set_libzstd_identical(false)?;
    if let Some(s) = size {
        e.set_pledged_src_size(Some(s))?;
    } else {
        e.set_checksum(true)?;
    }
    if threads > 1 {
        e.set_workers(threads as u32)?;
    }
    if level >= 20 {
        e.set_long_distance_matching(z::LongDistanceMatching::Enabled)?;
    }
    io::copy(&mut io::BufReader::with_capacity(1 << 17, src), &mut e)?;
    e.finish()?.flush()?;
    Ok(())
}
