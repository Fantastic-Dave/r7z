//! The things the file manager can do, as functions run inside a job.
use crate::jobs::*;
use r7z_core::arc::*;
use r7z_core::extract::*;
use r7z_core::scan::*;
use r7z_core::update::{self, Actions, Edit, Target};
use r7z_core::{fmt, io::*, util::*, Error, Result};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn wrap(a: Box<dyn Archive>, title: String, path: Option<PathBuf>, pw: Arc<PwCell>, temp: Option<TempDir>, c: &Ctl) -> Opened {
    for w in a.warnings() {
        c.log(w);
    }
    Opened { entries: Arc::new(a.entries().to_vec()), kind: a.kind(), info: a.info(), arc: Arc::new(Mutex::new(a)), title, path, pw, temp }
}
/// Open an archive from disk; compressed tar files open to the tar itself.
pub fn open_file(p: &Path, c: &Ctl) -> Result<Opened> {
    let pw = Arc::new(PwCell::default());
    *pw.asker.lock().unwrap() = Some(c.clone());
    *pw.dir.lock().unwrap() = p.parent().map(Into::into);
    c.file(&p.display().to_string());
    let a = fmt::open_path(p, &pw.opts(), None)?;
    Ok(wrap(a, p.file_name().unwrap_or_default().to_string_lossy().into_owned(), Some(p.into()), pw, None, c))
}
/// Open item `i` of an archive as an archive.
pub fn open_nested(a: &SharedArc, pw: &Arc<PwCell>, i: usize, c: &Ctl) -> Result<Opened> {
    *pw.asker.lock().unwrap() = Some(c.clone());
    let g = a.lock().unwrap_or_else(|e| e.into_inner());
    let e = g.entries()[i].clone();
    let name = e.path.rsplit('/').next().unwrap_or("").to_string();
    let cell = Arc::new(PwCell::default());
    *cell.asker.lock().unwrap() = Some(c.clone());
    *cell.dir.lock().unwrap() = pw.dir.lock().unwrap().clone();
    let mut o = cell.opts();
    o.name = name.clone();
    if let Some(s) = g.source(i) {
        drop(g);
        return Ok(wrap(fmt::open(s, &o, None)?, name, None, cell, None, c));
    }
    drop(g);
    let t = TempDir::new()?;
    let f = t.0.join("inner");
    c.total(e.size.unwrap_or(0));
    c.file(&name);
    {
        let mut w = std::fs::File::create(&f)?;
        read_items(a, &[i], &mut |_: usize, _: &Entry, d: Result<&mut dyn Read>| {
            pump(d?, &mut w, c)?;
            Ok(())
        })?;
    }
    Ok(wrap(fmt::open(FileSource::open(&f)?, &o, None)?, name, None, cell, Some(t), c))
}
fn read_items(a: &SharedArc, want: &[usize], s: &mut dyn Sink) -> Result<()> {
    r7z_core::fmt::extract(a.lock().unwrap_or_else(|e| e.into_inner()).as_mut(), want, s)
}
fn pump(r: &mut dyn Read, w: &mut dyn Write, c: &Ctl) -> Result<u64> {
    let mut b = vec![0; 1 << 17];
    let mut t = 0;
    loop {
        let n = r.read(&mut b)?;
        if n == 0 {
            return Ok(t);
        }
        w.write_all(&b[..n])?;
        t += n as u64;
        c.step(n as u64)?;
    }
}
fn forget_wrong(pw: &PwCell, c: &Ctl) {
    let st = c.st.lock().unwrap();
    if st.log.iter().any(|l| l.contains("Wrong password") || l.contains("CRC Failed")) {
        *pw.known.lock().unwrap() = None;
    }
}
/// The mark that says "this came from the internet".
pub fn zone_of(p: &Path) -> Option<Vec<u8>> {
    if !cfg!(windows) {
        return None;
    }
    let mut n = p.as_os_str().to_owned();
    n.push(":Zone.Identifier");
    std::fs::read(PathBuf::from(n)).ok().filter(|v| v.len() < 1 << 16)
}
pub fn extract(a: &SharedArc, pw: &Arc<PwCell>, want: &[usize], o: ExtractOpts, c: &Ctl) -> Result<Outcome> {
    *pw.asker.lock().unwrap() = Some(c.clone());
    {
        let g = a.lock().unwrap_or_else(|e| e.into_inner());
        c.total(want.iter().filter_map(|i| g.entries()[*i].size).sum());
    }
    let out = o.out.clone();
    let mut ui = c.clone();
    let mut x = Extractor::new(o, &mut ui);
    let r = read_items(a, want, &mut x);
    let r2 = x.finish();
    let files = x.files;
    forget_wrong(pw, c);
    r?;
    r2?;
    Ok(Outcome::Say(format!("{files} files extracted to {}", out.display())))
}
pub fn test(a: &SharedArc, pw: &Arc<PwCell>, want: &[usize], c: &Ctl) -> Result<(u64, u64)> {
    *pw.asker.lock().unwrap() = Some(c.clone());
    {
        let g = a.lock().unwrap_or_else(|e| e.into_inner());
        c.total(want.iter().filter_map(|i| g.entries()[*i].size).sum());
    }
    let (mut files, mut bytes) = (0, 0);
    read_items(a, want, &mut |_: usize, e: &Entry, d: Result<&mut dyn Read>| {
        c.file(&e.path);
        match d.and_then(|r| pump(r, &mut std::io::sink(), c)) {
            Ok(n) => {
                files += !e.is_dir as u64;
                bytes += n;
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(x) => c.log(format!("{}: {x}", e.path)),
        }
        Ok(())
    })?;
    forget_wrong(pw, c);
    Ok((files, bytes))
}

#[derive(Clone)]
pub struct AddOpts {
    pub path: PathBuf,
    pub kind: String,
    /// Leave out the names of the folders in `files`.
    pub inner: bool,
    pub files: Vec<PathBuf>,
    pub w: WriteOpts,
    pub volume: u64,
    pub sfx: bool,
    pub mode: usize, // add, update, freshen, sync
    pub delete: bool,
}
pub fn stub() -> Option<PathBuf> {
    let d = std::env::current_exe().ok()?.parent()?.join(if cfg!(windows) { "r7z-sfx.exe" } else { "r7z-sfx" });
    d.is_file().then_some(d)
}
pub fn add(mut o: AddOpts, c: &Ctl) -> Result<Outcome> {
    let given = o.files.clone();
    if o.inner {
        let mut v = vec![];
        for f in o.files {
            if f.is_dir() {
                for e in std::fs::read_dir(&f)? {
                    v.push(e?.path());
                }
            } else {
                v.push(f);
            }
        }
        v.sort();
        o.files = v;
    }
    let mut scan = Scan::new();
    c.file("Looking for files");
    for f in &o.files {
        scan.add(&std::path::absolute(f)?.to_string_lossy(), &ScanOpts { nocase: cfg!(windows), ..Default::default() });
    }
    let me = std::path::absolute(&o.path).ok();
    scan.items.retain(|i| !matches!(&i.src, ItemSrc::File(p) if std::path::absolute(p).ok() == me));
    for (p, e) in std::mem::take(&mut scan.errors) {
        c.log(format!("{p}: {e}"));
    }
    if scan.items.is_empty() {
        return Err(Error::Msg("There is nothing to add".into()));
    }
    let bytes: u64 = scan.items.iter().filter_map(|i| i.e.size).sum();
    c.total(bytes);
    let single = one_file(&o.kind);
    if fmt::is_single(&o.kind) && !one_file(&o.kind) && (scan.items.len() != 1 || scan.items[0].e.is_dir) {
        return Err(Error::Msg("This format holds one file only".into()));
    }
    let mut w = c.clone();
    let size;
    if single && (scan.items.len() != 1 || scan.items[0].e.is_dir) {
        // Several files need a tar around them first.
        if o.path.exists() {
            return Err(Error::Msg(format!("{} already exists", o.path.display())));
        }
        let t = TempDir::new()?;
        let tar = t.0.join("a.tar");
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tar)?);
        fmt::tar::create(scan.items, None, &o.w, &mut f, &mut w)?;
        f.flush()?;
        drop(f);
        let n = std::fs::metadata(&tar)?.len();
        c.total(n);
        let stem = o.path.file_name().unwrap_or_default().to_string_lossy().split('.').next().unwrap_or("a").to_string();
        let e = Entry { path: format!("{stem}.tar"), size: Some(n), mtime: Some(now()), ..Default::default() };
        let mut out = std::io::BufWriter::new(std::fs::OpenOptions::new().write(true).create_new(true).open(&o.path)?);
        let r = fmt::create(&o.kind, vec![NewItem { e, src: ItemSrc::File(tar), was: None }], None, &o.w, &mut out, &mut w).and_then(|_| Ok(out.flush()?));
        drop(out);
        if r.is_err() {
            let _ = std::fs::remove_file(&o.path);
        }
        r?;
        size = std::fs::metadata(&o.path)?.len();
    } else {
        let names: Vec<String> = o.files.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
        let sel = move |n: &str| names.iter().any(|x| n == x || n.strip_prefix(x.as_str()).map_or(false, |r| r.starts_with('/')));
        let ac = [Actions::ADD, Actions::UPDATE, Actions::FRESHEN, Actions::SYNC][o.mode.min(3)];
        let sfx = if o.sfx { Some(std::fs::read(stub().ok_or(Error::Msg("r7z-sfx is missing next to this program".into()))?)?) } else { None };
        let mut open = o.w.password.as_deref().map_or(OpenOpts::default(), OpenOpts::with_password);
        open.name = o.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let t = Target { path: o.path.clone(), kind: o.kind.clone(), opts: o.w.clone(), volumes: if o.volume > 0 { vec![o.volume] } else { vec![] }, sfx, open, newest_time: false, work_dir: None };
        size = update::run(&t, Edit::Merge(scan, ac, Box::new(sel)), &mut w)?.size;
    }
    if o.delete && c.st.lock().unwrap().log.is_empty() {
        for f in &given {
            if let Err(e) = crate::sys::trash(f) {
                c.log(format!("{}: {e}", f.display()));
            }
        }
    }
    Ok(Outcome::Say(format!("{} created: {} from {}", o.path.file_name().unwrap_or_default().to_string_lossy(), human(size), human(bytes))))
}
/// Formats that hold a single file; several go into a tar first.
pub fn one_file(kind: &str) -> bool {
    matches!(kind, "gzip" | "bzip2" | "xz" | "zstd" | "lz4" | "brotli" | "lzip" | "lz5" | "lizard" | "lzma" | "bzip3" | "snappy" | "Z" | "lzop" | "Ppmd")
}
/// Archives that can be changed.
pub fn writable(kind: &str) -> bool {
    matches!(kind, "7z" | "zip" | "tar" | "wim") || fmt::is_game(kind) && !fmt::is_single(kind)
}
/// Delete, rename or add inside an open archive.
pub fn edit(path: PathBuf, kind: &str, pw: &Arc<PwCell>, e: Edit, c: &Ctl) -> Result<Outcome> {
    *pw.asker.lock().unwrap() = Some(c.clone());
    let mut open = pw.opts();
    open.name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let kn = pw.known.lock().unwrap().clone();
    let t = Target { path, kind: kind.into(), opts: WriteOpts { password: kn, ..Default::default() }, volumes: vec![], sfx: None, open, newest_time: false, work_dir: None };
    update::run(&t, e, &mut c.clone())?;
    Ok(Outcome::Done)
}
/// Scan files so that they land in folder `sub` of an archive.
pub fn scan_into(files: &[PathBuf], sub: &str, c: &Ctl) -> Result<Scan> {
    let mut s = Scan::new();
    for f in files {
        s.add(&std::path::absolute(f)?.to_string_lossy(), &ScanOpts { nocase: cfg!(windows), ..Default::default() });
    }
    if !sub.is_empty() {
        for i in &mut s.items {
            i.e.path = format!("{sub}/{}", i.e.path);
        }
    }
    c.total(s.bytes);
    Ok(s)
}
pub const HASHES: [&str; 7] = ["CRC32", "CRC64", "XXH64", "SHA1", "SHA256", "SHA3-256", "BLAKE2sp"];
pub fn hash(files: &[PathBuf], c: &Ctl) -> Result<Outcome> {
    let mut s = Scan::new();
    for f in files {
        s.add(&std::path::absolute(f)?.to_string_lossy(), &ScanOpts::default());
    }
    c.total(s.bytes);
    let mut rows = vec![];
    let v: Vec<_> = s.items.iter().filter_map(|i| if let ItemSrc::File(p) = &i.src { Some((i.e.path.clone(), p.clone())) } else { None }).collect();
    for (name, p) in &v {
        c.file(name);
        let mut h: Vec<_> = HASHES.iter().filter_map(|n| Some((n, r7z_core::hash::Hasher::new(n)?))).collect();
        let r = std::fs::File::open(p).map_err(Error::from).and_then(|mut f| {
            let mut b = vec![0; 1 << 18];
            loop {
                let n = f.read(&mut b)?;
                if n == 0 {
                    return Ok(());
                }
                for x in &mut h {
                    x.1.update(&b[..n]);
                }
                c.step(n as u64)?;
            }
        });
        match r {
            Ok(()) => {
                if v.len() == 1 {
                    rows.push(("Name".into(), name.clone()));
                    rows.push(("Size".into(), format!("{} bytes", group(std::fs::metadata(p)?.len()))));
                    rows.extend(h.into_iter().map(|(n, h)| (n.to_string(), r7z_core::hash::show(&h.finish()))));
                } else {
                    let d = h.into_iter().find(|x| *x.0 == "SHA256").map(|x| r7z_core::hash::show(&x.1.finish())).unwrap_or_default();
                    rows.push((name.clone(), d));
                }
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => c.log(format!("{name}: {e}")),
        }
    }
    Ok(Outcome::Table(if v.len() == 1 { "Checksums".into() } else { "SHA-256 checksums".into() }, rows))
}
pub fn human(n: u64) -> String {
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u < 5 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 { format!("{n} B") } else { format!("{v:.*} {}", if v < 10.0 { 2 } else if v < 100.0 { 1 } else { 0 }, ["", "KB", "MB", "GB", "TB", "PB"][u]) }
}
pub fn group(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push(' ');
        }
        o.push(c);
    }
    o
}
/// "Extract to <name>": a folder named after the archive, never an existing file.
pub fn own_folder(p: &Path) -> PathBuf {
    let n = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let l = n.to_lowercase();
    let mut s = n.clone();
    for e in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".7z.001", ".zip.001", ".part1.rar", ".part01.rar"] {
        if l.ends_with(e) {
            s = n[..n.len() - e.len()].into();
        }
    }
    if s == n {
        s = n.rsplit_once('.').map_or(format!("{n}~"), |x| x.0.to_string());
    }
    let s = s.trim_end_matches([' ', '.']).to_string();
    p.with_file_name(if s.is_empty() { "extracted".into() } else { s })
}
/// Unpack a whole archive file; a compressed tar goes straight to its files.
pub fn extract_file(p: &Path, mut o: ExtractOpts, keep_zone: bool, c: &Ctl) -> Result<Outcome> {
    let mut a = open_file(p, c)?;
    if keep_zone {
        o.zone_id = zone_of(p);
    }
    let inner = a.arc.lock().unwrap().inner();
    if let Some(i) = inner.filter(|_| a.entries.len() == 1 && a.entries[0].path.to_lowercase().ends_with(".tar")) {
        a = open_nested(&a.arc.clone(), &a.pw.clone(), i, c)?;
    }
    let all: Vec<usize> = (0..a.entries.len()).collect();
    extract(&a.arc, &a.pw, &all, o, c)
}
pub fn bench(c: &Ctl) -> Result<Outcome> {
    use r7z_core::codec::{lzma_dec::*, lzma_enc::*};
    let th = cpus();
    let n = 32usize << 20;
    // Text-like data: words from a small random vocabulary.
    let mk = |seed: u64| {
        let mut x = seed * 2 + 0x9e3779b97f4a7c15;
        let mut r = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let words: Vec<Vec<u8>> = (0..6000).map(|_| (0..2 + r() % 9).map(|_| b'a' + (r() % 26) as u8).collect()).collect();
        let mut v = Vec::with_capacity(n + 16);
        while v.len() < n {
            let k = (r() % 6000).min(r() % 6000) as usize;
            v.extend_from_slice(&words[k]);
            v.push(b' ');
        }
        v.truncate(n);
        v
    };
    let src: Vec<Vec<u8>> = (0..th as u64).map(mk).collect();
    let p = LzmaProps { dict: 1 << 24, ..LzmaProps::level(5) };
    c.total((n * th * 2) as u64);
    c.file("Compressing");
    let t = std::time::Instant::now();
    let packed: Vec<Vec<u8>> = std::thread::scope(|s| {
        let h: Vec<_> = src.iter().map(|d| s.spawn(move || lzma_encode_mem(p, d))).collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let te = t.elapsed().as_secs_f64();
    c.step((n * th) as u64)?;
    c.file("Decompressing");
    let t = std::time::Instant::now();
    let ok: Vec<bool> = std::thread::scope(|s| {
        let h: Vec<_> = packed
            .iter()
            .zip(&src)
            .map(|(d, o)| {
                s.spawn(move || {
                    let mut v = vec![];
                    let r = LzmaDecoder::new(ByteIn::new(Box::new(std::io::Cursor::new(d.clone()))), &p.blob(), Some(n as u64));
                    r.is_ok_and(|mut r| r.read_to_end(&mut v).is_ok()) && v == *o
                })
            })
            .collect();
        h.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let td = t.elapsed().as_secs_f64();
    if !ok.iter().all(|x| *x) {
        return Err(Error::Msg("The benchmark data did not survive the round trip; check this computer's memory".into()));
    }
    let mb = (n * th) as f64 / 1048576.0;
    let pk: usize = packed.iter().map(|p| p.len()).sum();
    Ok(Outcome::Table(
        "Benchmark".into(),
        vec![
            ("Method".into(), "LZMA, normal level, 16 MB dictionary".into()),
            ("Threads".into(), th.to_string()),
            ("Compressing".into(), format!("{:.1} MB/s", mb / te)),
            ("Decompressing".into(), format!("{:.1} MB/s", mb / td)),
            ("Ratio".into(), format!("{:.1}%", pk as f64 / (n * th) as f64 * 100.0)),
        ],
    ))
}
