use r7z_core::codec::*;
use r7z_core::io::*;
use std::io::Read;

fn rng(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}
/// Inputs that hit different paths: empty, tiny, runs, text, noise, mixtures.
fn samples() -> Vec<Vec<u8>> {
    let mut s = 88172645463325252u64;
    let mut v = vec![vec![], vec![7], b"ab".to_vec(), b"aaa".to_vec(), vec![0; 300_000]];
    v.push((0..200_000).map(|_| rng(&mut s) as u8).collect());
    let words = ["alpha", "beta", "gamma", "delta", " ", "\n", "the quick", "e8 call", "zip"];
    let mut t = Vec::new();
    while t.len() < 3_000_000 {
        t.extend_from_slice(words[rng(&mut s) as usize % words.len()].as_bytes());
        if rng(&mut s) % 50 == 0 {
            let n = rng(&mut s) as usize % 200;
            t.extend((0..n).map(|_| rng(&mut s) as u8));
        }
        if rng(&mut s) % 400 == 0 {
            t.extend(std::iter::repeat(b'x').take(rng(&mut s) as usize % 3000));
        }
    }
    v.push(t);
    let mut code = Vec::new();
    while code.len() < 400_000 {
        code.push([0xe8, 0xe9, 0x0f, 0x85, 0x48, 0x8b][rng(&mut s) as usize % 6]);
        code.extend_from_slice(&((rng(&mut s) % 60000) as u32).to_le_bytes());
    }
    v.push(code);
    v
}
fn rd(v: &[u8]) -> Rd {
    Box::new(std::io::Cursor::new(v.to_vec()))
}
fn all(mut r: impl Read) -> Vec<u8> {
    let mut v = Vec::new();
    r.read_to_end(&mut v).unwrap();
    v
}

#[test]
fn lzma_round_trip() {
    for (i, s) in samples().iter().enumerate() {
        for l in [1, 5, 9] {
            let p = lzma_enc::LzmaProps { dict: 1 << 20, ..lzma_enc::LzmaProps::level(l) };
            let mut o = Vec::new();
            lzma_enc::lzma_encode(p, &mut &s[..], &mut o).unwrap();
            println!("lzma sample {i} level {l}: {} -> {}", s.len(), o.len());
            let d = lzma_dec::LzmaDecoder::new(ByteIn::new(rd(&o)), &p.blob(), Some(s.len() as u64)).unwrap();
            assert!(all(d) == *s, "sample {i} level {l}");
            let p = lzma_enc::LzmaProps { end_marker: true, dict: 1 << 16, ..p };
            let mut o = Vec::new();
            lzma_enc::lzma_encode(p, &mut &s[..], &mut o).unwrap();
            let d = lzma_dec::LzmaDecoder::new(ByteIn::new(rd(&o)), &p.blob(), None).unwrap();
            assert!(all(d) == *s, "marker sample {i} level {l}");
        }
    }
}
#[test]
fn lzma2_round_trip() {
    for (i, s) in samples().iter().enumerate() {
        for (l, t) in [(1, 1), (5, 1), (5, 4), (9, 2)] {
            let p = lzma_enc::LzmaProps { dict: 1 << 18, ..lzma_enc::LzmaProps::level(l) };
            let mut o = Vec::new();
            lzma_enc::lzma2_encode(lzma_enc::Lzma2Opts::new(p, t), Some(s.len() as u64), &mut &s[..], &mut o).unwrap();
            println!("s{i} l{l} t{t} {} -> {} head {:02x?}", s.len(), o.len(), &o[..o.len().min(8)]);
            let d = lzma_dec::Lzma2Decoder::new(ByteIn::new(rd(&o)), p.lzma2_prop(), Some(s.len() as u64)).unwrap();
            assert!(all(d) == *s, "sample {i} level {l} threads {t}");
        }
    }
}
#[test]
fn ppmd_round_trip() {
    for (i, s) in samples().iter().enumerate() {
        for (o, m) in [(6, 1u32 << 24), (32, 1 << 20), (4, 1 << 16), (2, 1 << 11)] {
            let mut out = Vec::new();
            ppmd::ppmd7_encode(o, m, &mut &s[..], &mut out).unwrap();
            let mut p = vec![o as u8];
            p.extend_from_slice(&m.to_le_bytes());
            assert!(all(ppmd::Ppmd7Decoder::new(rd(&out), &p, s.len() as u64).unwrap()) == *s, "H {i} {o} {m}");
        }
        for (o, m, r) in [(8, 16, 0), (16, 1, 1), (4, 1, 0)] {
            let mut out = Vec::new();
            ppmd::ppmd8_encode(o, m, r, &mut &s[..], &mut out).unwrap();
            assert!(all(ppmd::Ppmd8Decoder::new(ByteIn::new(rd(&out)), None).unwrap()) == *s, "I {i} {o} {m} {r}");
        }
    }
}
#[test]
fn deflate_round_trip() {
    for (i, s) in samples().iter().enumerate() {
        for (l, d64) in [(1, false), (5, false), (7, false), (5, true)] {
            let mut o = Vec::new();
            deflate::deflate(deflate::DeflateProps::level(l, d64), 2, &mut &s[..], &mut o).unwrap();
            assert!(all(deflate::Inflate::new(ByteIn::new(rd(&o)), d64)) == *s, "{i} {l} {d64}");
        }
    }
}
#[test]
fn bzip2_round_trip() {
    for (i, s) in samples().iter().enumerate() {
        for (l, t) in [(1, 1), (9, 3)] {
            let mut o = Vec::new();
            bzip2::bzip2_encode(bzip2::Bzip2Props::level(l), t, &mut &s[..], &mut o).unwrap();
            assert!(all(bzip2::Bzip2Decoder::new(ByteIn::new(rd(&o)), t)) == *s, "{i} {l}");
        }
    }
}
#[test]
fn filters_round_trip() {
    use filters::*;
    for s in samples() {
        for k in [Branch::X86, Branch::Ppc, Branch::Ia64, Branch::Arm, Branch::ArmT, Branch::Sparc, Branch::Arm64, Branch::RiscV] {
            let e = all(FilterRead::new(&s[..], Filter::Bra(Bra::new(k, true, 0))));
            let d = all(FilterRead::new(&e[..], Filter::Bra(Bra::new(k, false, 0))));
            assert!(d == s, "{k:?}");
        }
        for n in [1, 4, 256] {
            let e = all(FilterRead::new(&s[..], Filter::Delta(Delta::new(n, true))));
            assert!(all(FilterRead::new(&e[..], Filter::Delta(Delta::new(n, false)))) == s);
        }
        let mut m = &s[..];
        let mut e = Bcj2Reader::new(&mut m, Some(s.len() as u64));
        let mut a = vec![];
        e.read_to_end(&mut a).unwrap();
        let (b, c, r) = (e.call, e.jump, e.rc);
        assert!(all(Bcj2Decoder::new(rd(&a), rd(&b), rd(&c), rd(&r), s.len() as u64)) == s);
    }
}

/// Threads must not change the output, also when the dictionary wraps.
#[test]
fn lzma2_threads_same_output() {
    use r7z_core::codec::lzma_enc::*;
    let mut x = 7u64;
    let mut d = Vec::new();
    while d.len() < 3_000_000 {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let r = (x >> 33) as usize;
        if d.len() > 5000 && r & 3 != 0 {
            let dist = 1 + (r >> 8) % d.len().min(1 << (8 + (r >> 3 & 15)));
            for _ in 0..3 + (r >> 2 & 31) {
                d.push(d[d.len() - dist]);
            }
        } else {
            d.push((r >> 4) as u8 & 63);
        }
    }
    for dict in [1 << 16, 1 << 18, 1 << 22] {
        let p = LzmaProps { dict, ..LzmaProps::level(5) };
        let one = lzma2_block(p, &d, &|_| false);
        for walkers in [1, 2, 3, 4, 7] {
            for _ in 0..3 {
                assert!(lzma2_block(LzmaProps { walkers, ..p }, &d, &|_| false) == one, "dict {dict} walkers {walkers}");
            }
        }
    }
}
