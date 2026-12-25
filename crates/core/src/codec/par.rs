//! Compress independent blocks on several threads, writing them in order.
use crate::error::*;
use crate::io::read_chunk;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex};

pub fn ordered<F>(threads: usize, src: &mut dyn Read, block: usize, f: F, out: &mut dyn Write) -> Result<()>
where
    F: Fn(Vec<u8>) -> Result<Vec<u8>> + Send + Sync + Clone,
{
    let mut eof = false;
    let mut next = || {
        if eof {
            return Ok(None);
        }
        let b = read_chunk(src, block)?;
        eof = b.len() < block;
        Ok(if b.is_empty() { None } else { Some(b) })
    };
    ordered_with(threads, &mut next, f, out)
}

/// Same, with jobs produced by a closure on the calling thread.
pub fn ordered_with<F>(threads: usize, next: &mut dyn FnMut() -> Result<Option<Vec<u8>>>, f: F, out: &mut dyn Write) -> Result<()>
where
    F: Fn(Vec<u8>) -> Result<Vec<u8>> + Send + Sync + Clone,
{
    if threads <= 1 {
        while let Some(b) = next()? {
            out.write_all(&f(b)?)?;
        }
        return Ok(());
    }
    std::thread::scope(|s| {
        let (tx, rx) = sync_channel::<(u64, Vec<u8>)>(0);
        let rx = Arc::new(Mutex::new(rx));
        let (dtx, drx) = channel();
        for _ in 0..threads {
            let (rx, dtx, f) = (rx.clone(), dtx.clone(), f.clone());
            s.spawn(move || loop {
                let job = rx.lock().unwrap().recv();
                let Ok((i, b)) = job else { return };
                if dtx.send((i, f(b))).is_err() {
                    return;
                }
            });
        }
        drop(dtx);
        let (mut next_in, mut next_out) = (0u64, 0u64);
        let mut eof = false;
        let mut ready: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        while !eof || next_out < next_in {
            // Keep at most one block per worker in flight.
            while !eof && next_in - next_out < threads as u64 {
                let Some(b) = next()? else {
                    eof = true;
                    break;
                };
                let _ = tx.send((next_in, b));
                next_in += 1;
            }
            if next_out < next_in {
                let (i, r) = drx.recv().map_err(|_| Error::Msg("worker stopped".into()))?;
                ready.insert(i, r?);
                while let Some(b) = ready.remove(&next_out) {
                    out.write_all(&b)?;
                    next_out += 1;
                }
            }
        }
        drop(tx);
        Ok(())
    })
}
