//! `b`: LZMA speed in the units 7-Zip uses.
use crate::args::Args;
use crate::outln;
use r7z_core::codec::{lzma_dec::*, lzma_enc::*};
use r7z_core::io::ByteIn;
use r7z_core::Result;
use std::io::Read;
use std::time::Instant;

/// Compressible pseudo-random data, similar in spirit to 7-Zip's generator:
/// literals mixed with repeats at log-distributed distances.
fn data(n: usize, seed: u32) -> Vec<u8> {
    let (mut a, mut b) = (362436069u32 ^ seed, 521288629u32);
    let mut rnd = || {
        a = 36969u32.wrapping_mul(a & 0xffff).wrapping_add(a >> 16);
        b = 18000u32.wrapping_mul(b & 0xffff).wrapping_add(b >> 16);
        (a << 16).wrapping_add(b)
    };
    let mut v: Vec<u8> = Vec::with_capacity(n + 300);
    while v.len() < n {
        let r = rnd();
        if r & 1 == 0 || v.is_empty() {
            v.push((r >> 1) as u8 & if r & 0x200 == 0 { 0x3f } else { 0xff });
        } else {
            let len = 1 + (rnd() & ((1 << (1 + (r >> 1 & 3))) - 1)) as usize;
            let bits = (rnd() % 24).min(31);
            let d = (rnd() & ((1 << bits) - 1)) as usize % v.len() + 1;
            for _ in 0..len {
                v.push(v[v.len() - d]);
            }
        }
    }
    v.truncate(n);
    v
}
pub fn run(a: &Args) -> Result<i32> {
    let bits: u32 = a.method.iter().find(|m| m.0 == "d").and_then(|m| m.1.trim_end_matches('m').parse().ok()).unwrap_or(25).clamp(18, 28);
    let th = a.threads;
    outln!("\nBenchmark threads: {th}\n\n{:>5} | {:>12} {:>8} | {:>12} {:>8}", "Dict", "Compress", "GIPS", "Decompress", "GIPS");
    let (mut tc, mut td, mut n) = (0.0, 0.0, 0);
    for d in 22.min(bits)..=bits {
        let size = (1usize << d) + (1 << (d - 2));
        let p = LzmaProps { dict: 1 << d, ..LzmaProps::level(5) };
        let run = |f: &(dyn Fn(usize) -> u64 + Sync)| -> (f64, u64) {
            let t = Instant::now();
            let mut sum = 0;
            std::thread::scope(|s| {
                let h: Vec<_> = (0..th).map(|i| s.spawn(move || f(i))).collect();
                for x in h {
                    sum += x.join().unwrap();
                }
            });
            (t.elapsed().as_secs_f64(), sum)
        };
        let src: Vec<Vec<u8>> = (0..th).map(|i| data(size, i as u32)).collect();
        let packed: Vec<std::sync::Mutex<Vec<u8>>> = (0..th).map(|_| Default::default()).collect();
        let (sc, _) = run(&|i| {
            *packed[i].lock().unwrap() = lzma_encode_mem(p, &src[i]);
            0
        });
        let loops = 4;
        let (sd, bad) = run(&|i| {
            let k = packed[i].lock().unwrap().clone();
            let mut bad = 0;
            for _ in 0..loops {
                let mut o = Vec::with_capacity(size);
                let r = LzmaDecoder::new(ByteIn::new(Box::new(std::io::Cursor::new(k.clone()))), &p.blob(), Some(size as u64)).map(|mut r| r.read_to_end(&mut o));
                bad += (r.is_err() || o != src[i]) as u64;
            }
            bad
        });
        if bad > 0 {
            outln!("Decoding error: this computer may have a hardware problem");
            return Ok(2);
        }
        let pk: usize = packed.iter().map(|p| p.lock().unwrap().len()).sum();
        let total = (size * th) as f64;
        // The same cost model as 7-Zip, so numbers can be compared roughly.
        let t = ((d as f64) - 18.0) * 2.0;
        let gc = (870.0 + t * t * 5.0 / 4.0) * total / sc / 1e9;
        let gd = (pk as f64 * 190.0 + total * 4.0) * loops as f64 / sd / 1e9;
        outln!("{d:>4}: | {:>8.1} MB/s {gc:>8.2} | {:>8.1} MB/s {gd:>8.2}", total / sc / 1e6, total * loops as f64 / sd / 1e6);
        tc += gc;
        td += gd;
        n += 1;
    }
    outln!("----------------------------------------\nAverage GIPS: compress {:.2}, decompress {:.2}, total {:.2}", tc / n as f64, td / n as f64, (tc + td) / 2.0 / n as f64);
    Ok(0)
}
