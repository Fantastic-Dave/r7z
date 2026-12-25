//! Parallel LZMA2 decoding. Blocks that begin with a dictionary reset are
//! independent, so they are found by walking the chunk headers first.
use super::lzma_dec::*;
use crate::error::*;
use crate::io::*;
use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::mpsc::{sync_channel, Receiver};

#[derive(Clone, Copy)]
struct Block {
    off: u64,
    pack: u64,
    unpack: u64,
}
pub struct Lzma2Mt {
    src: Source,
    prop: u8,
    blocks: VecDeque<Block>,
    running: VecDeque<Receiver<io::Result<Vec<u8>>>>,
    max: usize,
    cur: Vec<u8>,
    at: usize,
    failed: bool,
}
impl Lzma2Mt {
    /// None when the stream has a single block or blocks too big to buffer.
    pub fn new(src: Source, prop: u8, size: u64, threads: usize) -> Result<Option<Self>> {
        if size < 1 << 21 {
            return Ok(None);
        }
        let mut blocks: Vec<Block> = Vec::new();
        let mut off = 0u64;
        let mut h = [0u8; 6];
        loop {
            let n = src.read_at(off, &mut h)?;
            if n == 0 {
                return Ok(None); // truncated: let the plain decoder report it
            }
            let c = h[0];
            if c == 0 {
                break;
            }
            let (pack, unpack, reset) = if c < 0x80 {
                if c > 2 || n < 3 {
                    return Ok(None);
                }
                let u = be16(&h, 1) as u64 + 1;
                (3 + u, u, c == 1)
            } else {
                if n < 6 {
                    return Ok(None);
                }
                let u = ((c as u64 & 31) << 16 | be16(&h, 1) as u64) + 1;
                (be16(&h, 3) as u64 + 1 + if c >= 0xc0 { 6 } else { 5 }, u, c >= 0xe0)
            };
            if reset {
                blocks.push(Block { off, pack: 0, unpack: 0 });
            }
            let Some(b) = blocks.last_mut() else { return Ok(None) };
            b.pack += pack;
            b.unpack += unpack;
            off += pack;
        }
        if blocks.len() < 2 || blocks.iter().map(|b| b.unpack).sum::<u64>() != size {
            return Ok(None);
        }
        let big = blocks.iter().map(|b| b.unpack * 2 + b.pack).max().unwrap();
        let max = threads.min((crate::util::physical_memory() / 3 / big) as usize).min(blocks.len());
        if max < 2 {
            return Ok(None);
        }
        Ok(Some(Lzma2Mt { src, prop, blocks: blocks.into(), running: VecDeque::new(), max, cur: vec![], at: 0, failed: false }))
    }
}
impl Read for Lzma2Mt {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.failed {
            return Ok(0);
        }
        while self.at == self.cur.len() {
            while self.running.len() < self.max {
                let Some(b) = self.blocks.pop_front() else { break };
                let (tx, rx) = sync_channel(1);
                let (src, prop) = (self.src.clone(), self.prop);
                std::thread::spawn(move || {
                    let run = || -> io::Result<Vec<u8>> {
                        // The missing end byte is supplied after the block.
                        let r = src.reader(b.off, b.pack).chain(io::Cursor::new([0u8]));
                        let mut d = Lzma2Decoder::new(ByteIn::new(Box::new(r)), prop, Some(b.unpack))?;
                        let mut v = Vec::with_capacity(b.unpack as usize);
                        d.read_to_end(&mut v)?;
                        if v.len() as u64 != b.unpack {
                            return Err(bad(""));
                        }
                        Ok(v)
                    };
                    let _ = tx.send(run());
                });
                self.running.push_back(rx);
            }
            self.cur = vec![];
            self.at = 0;
            let Some(rx) = self.running.pop_front() else { return Ok(0) };
            match rx.recv().unwrap_or_else(|_| Err(bad(""))) {
                Ok(v) => self.cur = v,
                Err(e) => {
                    self.failed = true;
                    return Err(e);
                }
            }
        }
        let n = out.len().min(self.cur.len() - self.at);
        out[..n].copy_from_slice(&self.cur[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
