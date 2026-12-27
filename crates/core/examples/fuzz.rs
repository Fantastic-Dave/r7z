//! Mutation fuzzer: `fuzz <seconds> <seed> <out dir> <corpus dir>...`
//! Build with RUSTFLAGS="--cfg r7z_fuzz" so damage passes header checksums.
//!
//! Every case opens a mutated archive and unpacks it to nowhere. Reported are
//! panics (also those the library would catch), more than 600 MB allocated,
//! and cases that take over 10 seconds.
//!
//! With R7Z_FUZZ_WRITE=1 every case changes an archive of a game instead.
use r7z_core::arc::*;
use r7z_core::io::*;
use r7z_core::{fmt, Error, Result};
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Count;
static NOW: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);
static BIG: AtomicUsize = AtomicUsize::new(0);
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size() as i64);
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size() as i64);
        System.alloc_zeroed(l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note(n as i64 - l.size() as i64);
        System.realloc(p, l, n)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        NOW.fetch_sub(l.size() as i64, Relaxed);
        System.dealloc(p, l)
    }
}
fn note(n: i64) {
    let v = NOW.fetch_add(n, Relaxed) + n;
    PEAK.fetch_max(v, Relaxed);
    if v > 5 << 29 {
        // Not println, which allocates.
        let _ = std::io::Write::write_all(&mut std::io::stderr(), b"OUT OF MEMORY, input is in current-*\n");
        unsafe { libc::_exit(4) };
    }
    BIG.fetch_max(n.max(0) as usize, Relaxed);
}
#[global_allocator]
static A: Count = Count;

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}
/// Damage concentrates on the first and last kilobytes, where headers live.
fn mutate(r: &mut Rng, d: &mut Vec<u8>) {
    if d.is_empty() {
        return;
    }
    // Disks are mostly empty: change what is not, and keep the rest in place.
    let disk = d.len() >= 8 << 20;
    for _ in 0..1 + r.below(6) {
        let n = d.len();
        let used = (0..if disk { 5000 } else { 0 }).map(|_| r.below(n)).find(|p| d[*p] != 0);
        let at = match r.below(6) {
            1..6 if disk => used.unwrap_or(0),
            0 | 1 => r.below(n.min(512)),
            2 => n - 1 - r.below(n.min(512)),
            3 => 512 * r.below(n / 512 + 1),
            _ => r.below(n),
        }
        .min(n - 1);
        match r.below(if disk { 7 } else { 10 }) {
            0 | 1 => d[at] ^= 1 << r.below(8),
            2 => d[at] = r.next() as u8,
            3 => d[at] = [0, 1, 0x7f, 0x80, 0xff][r.below(5)],
            4 | 5 => {
                let v: u64 = match r.below(8) {
                    0 => !0,
                    1 => 1 << r.below(64),
                    2 => (1u64 << r.below(64)).wrapping_sub(1),
                    3 => n as u64,
                    4 => r.next(),
                    5 => 0,
                    6 => 0x7fffffff,
                    _ => (n as u64).wrapping_mul(r.below(300) as u64),
                };
                let w = [2, 4, 8][r.below(3)].min(n - at);
                let b = if r.below(3) == 0 { v.to_be_bytes() } else { v.to_le_bytes() };
                let b = if b == v.to_be_bytes() { &b[8 - w..] } else { &b[..w] };
                d[at..at + w].copy_from_slice(b);
            }
            6 => {
                let l = r.below(64).min(n - at);
                let f = r.below(n - l + 1);
                d.copy_within(f..f + l, at);
            }
            7 => d.truncate(at + 1),
            8 => {
                let l = r.below(200);
                let v: Vec<u8> = (0..l).map(|_| r.next() as u8).collect();
                d.splice(at..at, v);
            }
            _ => {
                let l = r.below(200).min(n - at);
                if l < n {
                    d.drain(at..at + l);
                }
            }
        }
    }
}
/// Contents of the files of an archive, as far as they can be read.
fn read_all(a: &mut dyn Archive) -> HashMap<String, Vec<u8>> {
    let mut m = HashMap::new();
    let mut left = 24u64 << 20;
    for i in 0..a.entries().len().min(400) {
        let e = a.entries()[i].clone();
        if e.is_dir || e.size.is_some_and(|n| n > 4 << 20) {
            continue;
        }
        let mut v = vec![];
        if let Ok(r) = a.stream(i) {
            if r.take(left.min(4 << 20)).read_to_end(&mut v).is_ok() {
                left = left.saturating_sub(v.len() as u64);
                // A name that occurs twice says nothing.
                if m.insert(e.path.to_lowercase(), v).is_some() {
                    m.insert(e.path.to_lowercase(), vec![]);
                }
            }
        }
        if left == 0 {
            break;
        }
    }
    m
}
/// Changes a damaged archive of a game. Whatever could be read before and was
/// not touched has to be the same afterwards.
fn case_write(name: &str, d: Vec<u8>, seed: u64, dir: &str) {
    use r7z_core::update::*;
    let mut o = OpenOpts::with_password(&"0123456789abcdef".repeat(4));
    o.name = name.into();
    let path = std::path::Path::new(dir).join(format!("w-{}-{name}", std::process::id()));
    std::fs::write(&path, &d).unwrap();
    let gone = |p: &std::path::Path| { let _ = std::fs::remove_file(p); };
    let Ok(mut a) = fmt::open_path(&path, &o, None) else { return gone(&path) };
    let kind = a.kind();
    if !fmt::is_game(kind) || !a.warnings().is_empty() || a.entries().is_empty() || a.entries().iter().map(|e| e.size.unwrap_or(0)).fold(0u64, u64::saturating_add) > 256 << 20 {
        return gone(&path);
    }
    let before = read_all(&mut *a);
    let mut r = Rng(seed | 1);
    let n = a.entries().len();
    let hit = a.entries()[r.below(n)].path.clone();
    drop(a);
    let (h, what) = (hit.clone(), r.below(4));
    let edit = match what {
        0 => Edit::Delete(Box::new(move |e| e.path == h)),
        1 => Edit::Rename(Box::new(move |p| (p == h).then(|| format!("{p}x")))),
        _ => {
            let mut s = r7z_core::scan::Scan::new();
            let p = if what == 2 { h } else { "new/file.txt".into() };
            let b: Vec<u8> = (0..r.below(3000)).map(|_| r.next() as u8 & 15).collect();
            let f = std::path::Path::new(dir).join(format!("n-{}", std::process::id()));
            std::fs::write(&f, &b).unwrap();
            s.items.push(NewItem { e: Entry { path: p, size: Some(b.len() as u64), ..Default::default() }, src: ItemSrc::File(f), was: None });
            Edit::Merge(s, Actions::ADD, Box::new(|_| true))
        }
    };
    let t = Target { path: path.clone(), kind: kind.into(), opts: WriteOpts { level: [0, 5][r.below(2)], threads: 2, ..Default::default() }, volumes: vec![], sfx: None, open: o.clone(), newest_time: false, work_dir: None };
    let done = run(&t, edit, &mut Quiet);
    match done {
        Err(_) => {
            let same = std::fs::read(&path).ok().as_ref() == Some(&d);
            gone(&path);
            assert!(same, "a failed change left another file");
        }
        Ok(_) => {
            WROTE.fetch_add(1, Relaxed);
            let b = fmt::open_path(&path, &o, Some(kind));
            let Ok(mut b) = b else {
                gone(&path);
                panic!("{kind} {what}: the result does not open: {}", b.err().unwrap());
            };
            let after = read_all(&mut *b);
            drop(b);
            gone(&path);
            let hit = hit.to_lowercase();
            for (k, v) in &before {
                if *k != hit && !k.contains('~') && !v.is_empty() && !matches!(&**k, "header.bin" | "sys/fst.bin") && after.len() < 380 && !k.starts_with('(') && after.get(k).map(|v| bare(v)) != Some(bare(v)) {
                    { println!("  {name}: {k} {} (changed {hit})", v.len()); panic!("{kind} {what}: a file is {} afterwards", if after.contains_key(k) { "different" } else { "missing" }); }
                }
            }
        }
    }
}
/// Some formats do not say where padding begins.
fn bare(v: &[u8]) -> &[u8] {
    &v[..v.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1)]
}
static WROTE: AtomicUsize = AtomicUsize::new(0);
/// The other files of the corpus, for formats that come in several.
static SIBLINGS: std::sync::OnceLock<HashMap<String, Source>> = std::sync::OnceLock::new();
fn case(name: &str, d: Vec<u8>) {
    let mut o = OpenOpts::with_password("password");
    let own = name.to_string();
    o.volumes = Arc::new(move |n| if n == own { None } else { SIBLINGS.get()?.get(n).cloned() });
    o.name = name.into();
    o.threads = 2;
    let src: Source = Arc::new(d);
    let run = |mut a: Box<dyn Archive>| {
        let _ = (a.info(), a.warnings(), a.phys_size());
        // Sum limits for the whole archive.
        let mut left = 48u64 << 20;
        let want: Vec<usize> = (0..a.entries().len().min(3000)).collect();
        let _ = a.extract(&want, &mut |_: usize, e: &Entry, d: Result<&mut dyn Read>| -> Result<()> {
            let _ = r7z_core::extract::clean(&e.path);
            if let Ok(d) = d {
                let mut b = [0; 65536];
                while let Ok(n) = d.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    left = left.saturating_sub(n as u64);
                    if left == 0 {
                        return Err(Error::Cancelled);
                    }
                }
            }
            Ok(())
        });
        for i in want.into_iter().take(3) {
            if let Ok(r) = a.stream(i) {
                let _ = std::io::copy(&mut r.take(1 << 16), &mut std::io::sink());
            }
        }
    };
    if let Ok(a) = fmt::open(src.clone(), &o, None) {
        run(a);
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (secs, seed, out) = (a[1].parse::<u64>().unwrap(), a[2].parse::<u64>().unwrap(), a[3].clone());
    let _ = std::fs::create_dir_all(&out);
    let mut corpus = vec![];
    for d in &a[4..] {
        if std::path::Path::new(d).is_file() {
            corpus.push((d.rsplit('/').next().unwrap().to_string(), std::fs::read(d).unwrap()));
            continue;
        }
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if let Ok(m) = e.metadata() {
                if m.is_file() && m.len() < 40 << 20 {
                    corpus.push((e.file_name().to_string_lossy().into_owned(), std::fs::read(e.path()).unwrap()));
                }
            }
        }
    }
    corpus.sort();
    let _ = SIBLINGS.set(corpus.iter().filter(|c| c.1.len() < 4 << 20).map(|c| (c.0.clone(), Arc::new(c.1.clone()) as Source)).collect());
    let place: Arc<Mutex<String>> = Default::default();
    let p2 = place.clone();
    std::panic::set_hook(Box::new(move |i| {
        let l = i.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let m = i.payload().downcast_ref::<String>().cloned().or(i.payload().downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
        // Locations inside the standard library say little by themselves.
        let bt = if l.contains("crates/core") { String::new() } else { std::backtrace::Backtrace::force_capture().to_string().lines().filter(|x| x.contains("crates/") && x.contains("/src")).take(2).map(|x| x.trim().to_string()).collect::<Vec<_>>().join(" < ") };
        *p2.lock().unwrap() = format!("{l} {bt} [{}]", m.chars().take(60).collect::<String>());
    }));
    // The watchdog names the case in progress when it takes too long.
    let cur: Arc<Mutex<(Instant, String, u64)>> = Arc::new(Mutex::new((Instant::now(), String::new(), 0)));
    let (c2, o2) = (cur.clone(), out.clone());
    std::thread::spawn(move || {
        let mut told = 0;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let c = c2.lock().unwrap();
            if c.0.elapsed() > Duration::from_secs(60) {
                println!("HANG {} case {} (saved in {o2})", c.1, c.2);
                std::process::exit(3);
            }
            if c.0.elapsed() > Duration::from_secs(10) && told != c.2 {
                told = c.2;
                println!("SLOW {} case {}", c.1, c.2);
            }
        }
    });
    if secs == 0 {
        // Replay the files as they are.
        for (n, d) in corpus {
            let t = Instant::now();
            case(&n, d);
            println!("{n}: {:.2} s", t.elapsed().as_secs_f64());
        }
        return;
    }
    let write = std::env::var_os("R7Z_FUZZ_WRITE").is_some();
    let mut seen: HashMap<String, u64> = HashMap::new();
    let t0 = Instant::now();
    let mut n = 0u64;
    while t0.elapsed() < Duration::from_secs(secs) {
        n += 1;
        let mut r = Rng((seed << 40 | n).wrapping_mul(0x9E3779B97F4A7C15) | 1);
        let (name, d) = &corpus[r.below(corpus.len())];
        let mut d = d.clone();
        if !std::env::var("R7Z_FUZZ_WRITE").is_ok_and(|v| v == "clean") {
            mutate(&mut r, &mut d);
        }
        *cur.lock().unwrap() = (Instant::now(), name.clone(), n);
        std::fs::write(format!("{out}/current-{seed}"), &d).unwrap();
        place.lock().unwrap().clear();
        let base = NOW.load(Relaxed);
        PEAK.store(base, Relaxed);
        BIG.store(0, Relaxed);
        let keep = d.clone();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| if write { case_write(name, d, r.next(), &out) } else { case(name, d) }));
        let mut what = std::mem::take(&mut *place.lock().unwrap());
        if what.contains("/registry/") || what.contains("crates/ooz/") {
            what.clear(); // inside a library, where `calm` turns it into an error
        }
        let (peak, big) = (PEAK.load(Relaxed) - base, BIG.load(Relaxed));
        if what.is_empty() && (peak > 600 << 20) {
            what = format!("MEMORY {}", name.rsplit('.').next().unwrap_or(""));
        }
        if !what.is_empty() {
            let c = seen.entry(what.clone()).or_default();
            *c += 1;
            if *c == 1 {
                let f = format!("{out}/{}-{seed}-{n}-{name}", if what.starts_with("MEM") { "mem" } else { "panic" });
                std::fs::write(&f, keep).unwrap();
                println!("{what}\n    {f} peak {} MB, largest {} MB", peak >> 20, big >> 20);
            }
        }
    }
    println!("{n} cases, {} changed, {} distinct problems", WROTE.load(Relaxed), seen.len());
}
