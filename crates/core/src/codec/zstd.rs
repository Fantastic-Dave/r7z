//! Zstandard, on top of the `ruzstd` crate.
use crate::error::bad;
use crate::io::*;
use std::io::{self, Read};

/// Decodes all frames of a stream, skippable ones included.
pub struct ZstdDecoder {
    d: ruzstd::decoding::FrameDecoder,
    inp: ByteIn,
    active: bool,
    any: bool,
}
impl ZstdDecoder {
    pub fn new(inp: ByteIn) -> Self {
        ZstdDecoder { d: ruzstd::decoding::FrameDecoder::new(), inp, active: false, any: false }
    }
    pub fn into_input(self) -> ByteIn {
        self.inp
    }
}
impl Read for ZstdDecoder {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if !self.active {
                let p = self.inp.peek(4)?;
                if p.is_empty() && self.any {
                    return Ok(0);
                }
                let m = le32(p, 0);
                if m & 0xfffffff0 == 0x184d2a50 {
                    self.inp.skip(4)?;
                    let mut n = [0; 4];
                    self.inp.read_exact(&mut n)?;
                    self.inp.skip(u32::from_le_bytes(n) as u64)?;
                    self.any = true;
                    continue;
                }
                if m != 0xfd2fb528 {
                    return if self.any { Ok(0) } else { Err(bad("ZSTD")) };
                }
                self.d.reset(&mut self.inp).map_err(|e| bad(&format!("ZSTD: {e}")))?;
                self.active = true;
                self.any = true;
            }
            while self.d.can_collect() < out.len() && !self.d.is_finished() {
                self.d.decode_blocks(&mut self.inp, ruzstd::decoding::BlockDecodingStrategy::UptoBytes(out.len().max(1 << 17))).map_err(|e| bad(&format!("ZSTD: {e}")))?;
                if self.d.can_collect() > 0 {
                    break;
                }
            }
            let n = self.d.read(out)?;
            if n > 0 {
                return Ok(n);
            }
            if self.d.is_finished() {
                self.active = false;
                if let (Some(a), Some(b)) = (self.d.get_checksum_from_data(), self.d.get_calculated_checksum()) {
                    if a != b {
                        return Err(crate::error::Error::Crc.into());
                    }
                }
            }
        }
    }
}
