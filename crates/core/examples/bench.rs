//! `bench <file> <level>`: raw LZMA2 speed on a file.
use r7z_core::{codec::*, io::*};
use std::{io::Read, time::Instant};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = std::fs::read(&a[1]).unwrap();
    let l: u32 = a[2].parse().unwrap();
    let th: usize = a[3].parse().unwrap();
    let p = lzma_enc::LzmaProps::level(l).reduce(d.len() as u64);
    let t = Instant::now();
    let mut o = Vec::new();
    lzma_enc::lzma2_encode(lzma_enc::Lzma2Opts::new(p, th), Some(d.len() as u64), &mut &d[..], &mut o).unwrap();
    println!("lzma2 enc {} -> {}  {:.2} MB/s", d.len(), o.len(), d.len() as f64 / 1e6 / t.elapsed().as_secs_f64());
    let t = Instant::now();
    let mut r = lzma_dec::Lzma2Decoder::new(ByteIn::new(Box::new(std::io::Cursor::new(o))), p.lzma2_prop(), Some(d.len() as u64)).unwrap();
    let mut v = Vec::new();
    r.read_to_end(&mut v).unwrap();
    assert!(v == d);
    println!("lzma2 dec {:.1} MB/s", d.len() as f64 / 1e6 / t.elapsed().as_secs_f64());
}
