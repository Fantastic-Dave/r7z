//! `r7z`: a command line that takes 7z's commands and switches.
mod args;
mod bench;
mod out;

use args::*;
use out::*;
use r7z_core::arc::*;
use r7z_core::extract::*;
use r7z_core::scan::*;
use r7z_core::update::*;
use r7z_core::util::*;
use r7z_core::{fmt, hash, Error, Result};

use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub static STOP: AtomicBool = AtomicBool::new(false);
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "Usage: r7z <command> [<switches>...] <archive_name> [<file_names>...] [@listfile]

<Commands>
  a : Add files to archive
  b : Benchmark
  d : Delete files from archive
  e : Extract files from archive (without using directory names)
  h : Calculate hash values for files
  i : Show information about supported formats
  l : List contents of archive
  rn : Rename files in archive
  t : Test integrity of archive
  u : Update files to archive
  x : eXtract files with full paths

<Switches>
  -- : Stop switches and @listfile parsing
  -ai[r[-|0]]{@listfile|!wildcard} : Include archives
  -ax[r[-|0]]{@listfile|!wildcard} : eXclude archives
  -ao{a|s|t|u} : set Overwrite mode
  -an : disable archive_name field
  -bb[0-3] : set output log level
  -bd : disable progress indicator
  -bs{o|e|p}{0|1|2} : set output stream for output/error/progress line
  -bt : show execution time statistics
  -i[r[-|0]]{@listfile|!wildcard} : Include filenames
  -m{Parameters} : set compression Method
    -mmt[N] : set number of CPU threads
    -mx[N] : set compression level: -mx1 (fastest) ... -mx9 (ultra)
  -o{Directory} : set Output directory
  -p{Password} : set Password
  -r[-|0] : Recurse subdirectories for name search
  -sa{a|e|s} : set Archive name mode
  -scrc[CRC32|CRC64|SHA256|SHA1|XXH64|BLAKE2SP|MD5|SHA512|*] : set hash function for x, e, h commands
  -sdel : delete files after compression
  -sfx[{name}] : Create SFX archive
  -si[{name}] : read data from stdin
  -slt : show technical information for l (List) command
  -snl : store symbolic links as links
  -so : write data to stdout
  -spd : disable wildcard matching for file names
  -spe : eliminate duplication of root folder for extract command
  -spf : use fully qualified file paths
  -ssc[-] : set sensitive case mode
  -sse : stop archive creating, if it can't open some input file
  -stl : set archive timestamp from the most recently modified file
  -t{Type} : Set type of archive
  -u[-][p#][q#][r#][x#][y#][z#][!newArchiveName] : Update options
  -v{Size}[b|k|m|g] : Create volumes
  -w[{path}] : assign Work directory
  -x[r[-|0]]{@listfile|!wildcard} : eXclude filenames
  -y : assume Yes on all queries
";

fn main() {
    let argv: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let _ = ctrlc::set_handler(|| {
        if STOP.swap(true, Ordering::SeqCst) {
            std::process::exit(255);
        }
    });
    let t = Instant::now();
    let r = Args::parse(&argv).and_then(|a| {
        out::setup(&a);
        let r = run(&a);
        if a.show_time {
            outln!("\nGlobal Time = {:>10.3}", t.elapsed().as_secs_f64());
        }
        r
    });
    let code = match r {
        Ok(c) => c,
        Err(Error::Cancelled) => {
            errln!("\nBreak signaled");
            255
        }
        Err(e) => {
            errln!("\nError:\n{e}");
            match e {
                Error::Msg(s) if s.starts_with("Command line") || s.starts_with("Incorrect") || s.starts_with("Unknown") => 7,
                _ => 2,
            }
        }
    };
    let _ = std::io::stdout().flush();
    std::process::exit(code);
}

fn run(a: &Args) -> Result<i32> {
    outln!("\nr7z {VERSION} ({}) : 7-Zip in Rust\n {}-bit Threads:{}", std::env::consts::ARCH, usize::BITS, a.threads);
    match a.cmd.as_str() {
        "" | "help" => {
            outln!("\n{HELP}");
            Ok(0)
        }
        "a" | "u" => add(a),
        "d" => delete(a),
        "rn" => rename(a),
        "x" | "e" | "t" => extract(a),
        "l" => list(a),
        "h" => hashes(a),
        "i" => {
            info();
            Ok(0)
        }
        "b" => bench::run(a),
        c => Err(Error::Msg(format!("Command line error: Unsupported command: {c}"))),
    }
}

fn info() {
    outln!("\nFormats:");
    for f in fmt::FORMATS {
        outln!("  {}  {:<10} {}", if f.write { "C" } else { " " }, f.name, f.exts.join(" "));
    }
    outln!("\nCodecs (E = encoder, D = decoder):");
    for c in ["ED Copy", "ED LZMA", "ED LZMA2", "ED PPMD", "ED BZip2", "ED Deflate", "ED Deflate64", "ED ZSTD", "ED BROTLI", "ED LZ4", "ED LZ5", "ED LIZARD", "ED BCJ", "ED BCJ2", "ED Delta", "ED PPC IA64 ARM ARMT SPARC ARM64 RISCV", "ED 7zAES", " D XChaCha20", " D XChaCha20-Poly1305", "ED ZipCrypto", "ED WinZip AES"] {
        outln!("  {c}");
    }
    outln!("\nHashers:\n  {}", hash::NAMES.join(" "));
}

pub fn ask_password(verify: bool) -> Option<String> {
    clear_line();
    if let Some(h) = r7z_core::fmt::keys::HINT.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        eprintln!("\n{h}");
    }
    eprint!("\nEnter password (will not be echoed):");
    let p = rpassword::read_password().ok()?;
    if verify {
        eprint!("Verify password (will not be echoed) :");
        if rpassword::read_password().ok()? != p {
            errln!("Passwords do not match");
            return None;
        }
    }
    Some(p)
}
fn open_opts(a: &Args) -> OpenOpts {
    let given = a.password.clone();
    let cache = Arc::new(Mutex::new(None::<Option<String>>));
    OpenOpts {
        password: Arc::new(move || match &given {
            Some(p) if !p.is_empty() => Some(p.clone()),
            _ => {
                let mut c = cache.lock().unwrap();
                if c.is_none() {
                    *c = Some(if std::io::stdin().is_terminal() || std::env::var_os("R7Z_PW_STDIN").is_some() { ask_password(false) } else { None });
                }
                c.clone().unwrap()
            }
        }),
        threads: a.threads,
        ..Default::default()
    }
}

// --------------------------------------------------------------- writing

struct CliProgress {
    bar: Bar,
    total: u64,
    done: u64,
    warns: Vec<(String, String)>,
    files: u64,
    strict: bool,
}
impl Progress for CliProgress {
    fn start(&mut self, p: &str) {
        self.files += 1;
        log(1, &format!("+ {p}"));
        self.bar.name(p);
    }
    fn advance(&mut self, n: u64) -> Result<()> {
        if STOP.load(Ordering::Relaxed) || self.strict && !self.warns.is_empty() {
            return Err(Error::Cancelled);
        }
        self.done += n;
        self.bar.show(self.done, self.total);
        Ok(())
    }
    fn warn(&mut self, p: &str, e: &Error) {
        clear_line();
        errln!("\nWARNING: {e}\n{p}\n");
        self.warns.push((p.into(), e.to_string()));
    }
}

fn archive_path(a: &Args, kind: &mut String) -> Result<PathBuf> {
    let n = a.archive.clone().ok_or(Error::Msg("Command line error: Cannot find archive name".into()))?;
    let has_ext = Path::new(&n).extension().is_some();
    let ext = Path::new(&n).extension().map_or(String::new(), |e| e.to_string_lossy().to_ascii_lowercase());
    if let Some(t) = &a.kind {
        let f = fmt::by_name(t).ok_or(Error::Msg(format!("Unknown archive type: {t}")))?;
        *kind = f.name.into();
    } else if let Some(f) = fmt::by_ext(&ext).filter(|_| a.sfx.is_none()) {
        *kind = f.name.into();
        let can: Vec<&str> = fmt::FORMATS.iter().filter(|f| fmt::can_create(f) && f.exts.contains(&&*ext)).map(|f| f.name).collect();
        if can.iter().any(|k| fmt::is_game(k)) {
            // Several games share an extension; an archive that is there tells.
            if Path::new(&n).is_file() {
                *kind = fmt::open_path(Path::new(&n), &open_opts(a), None)?.kind().into();
            } else if can.len() > 1 {
                return Err(Error::Msg(format!(".{ext} can be several kinds of archive; choose one with -t: {}", can.join(", "))));
            } else {
                *kind = can[0].into();
            }
        }
    } else {
        *kind = "7z".into();
    }
    // Unity's bundles and some others often have no extension.
    if !has_ext && a.kind.is_none() && a.sfx.is_none() && a.archive_mode != 's' && Path::new(&n).is_file() {
        if let Some(k) = fmt::open_path(Path::new(&n), &open_opts(a), None).ok().map(|x| x.kind()).filter(|k| fmt::is_game(k)) {
            *kind = k.into();
            return Ok(PathBuf::from(n));
        }
    }
    if !fmt::FORMATS.iter().any(|f| f.name == *kind && f.write) {
        return Err(Error::Unsupported(format!("creating {kind} archives")));
    }
    let mut p = n.clone();
    let add_ext = match a.archive_mode {
        'e' => false,
        's' => true,
        _ => !has_ext,
    };
    if a.sfx.is_some() {
        if !has_ext && cfg!(windows) {
            p.push_str(".exe");
        }
    } else if add_ext {
        p.push('.');
        p.push_str(fmt::by_name(kind).unwrap().exts[0]);
    }
    Ok(PathBuf::from(p))
}
fn write_opts(a: &Args, kind: &str) -> Result<WriteOpts> {
    let mut o = WriteOpts { threads: a.threads, ..Default::default() };
    a.apply_method(&mut o, kind)?;
    if let Some(p) = &a.password {
        o.password = Some(if p.is_empty() { ask_password(true).ok_or(Error::Cancelled)? } else { p.clone() });
        if !matches!(kind, "7z" | "zip" | "UnrealPak" | "Rpf") {
            return Err(Error::Msg(format!("{kind} archives cannot be encrypted; use 7z or zip")));
        }
    }
    Ok(o)
}
fn sfx_stub(name: &str) -> Result<Vec<u8>> {
    let exe = std::env::current_exe()?;
    let exe = if cfg!(unix) { exe.canonicalize()? } else { exe };
    let dir = exe.parent().unwrap_or(Path::new("."));
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    let n = if name.is_empty() { "r7z-sfx" } else { name };
    for c in [dir.join(format!("{n}{suffix}")), dir.join(n), PathBuf::from(n)] {
        if c.is_file() {
            return Ok(std::fs::read(c)?);
        }
    }
    Err(Error::Msg(format!("Cannot find SFX module: {n}")))
}
fn scan_opts(a: &Args) -> ScanOpts {
    ScanOpts { symlinks: a.symlinks.unwrap_or(false), exclude: a.exclude.clone(), recurse: a.recurse, nocase: a.nocase, full_paths: a.full_paths }
}
fn target(a: &Args, path: PathBuf, kind: String, opts: WriteOpts) -> Result<Target> {
    Ok(Target {
        path,
        opts,
        volumes: a.volumes.clone(),
        sfx: a.sfx.as_deref().map(sfx_stub).transpose()?,
        open: open_opts(a),
        newest_time: a.newest_time,
        work_dir: a.work_dir.clone(),
        kind,
    })
}

fn add(a: &Args) -> Result<i32> {
    let mut kind = String::new();
    let stdout_mode = a.stdout;
    let path = if stdout_mode && a.archive.is_none() {
        kind = a.kind.as_deref().and_then(fmt::by_name).map_or("7z", |f| f.name).into();
        PathBuf::from("stdout")
    } else {
        archive_path(a, &mut kind)?
    };
    let o = write_opts(a, &kind)?;
    let mut scan = Scan::new();
    if let Some(n) = &a.stdin {
        let name = if n.is_empty() { path.file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { n.clone() };
        let e = Entry { path: name, mtime: Some(now()), attrib: Some(ATTR_ARCHIVE), mode: if cfg!(unix) { Some(0o100644) } else { None }, ..Default::default() };
        scan.items.push(NewItem { e, src: ItemSrc::Stdin, was: None });
    } else {
        outln!("\nScanning the drive:");
        let so = scan_opts(a);
        let names = if a.files.is_empty() { vec!["*".to_string()] } else { a.files.clone() };
        for f in &names {
            scan.add(f, &so);
        }
        // Never archive the archive into itself.
        let me = std::path::absolute(&path).ok();
        scan.items.retain(|i| !matches!(&i.src, ItemSrc::File(p) if std::path::absolute(p).ok() == me));
        outln!("{}", counts(&scan.items.iter().map(|i| &i.e).collect::<Vec<_>>()));
    }
    let mut errs = 0;
    for (p, e) in std::mem::take(&mut scan.errors) {
        errln!("\nWARNING: {e}\n{p}");
        errs += 1;
    }
    if errs > 0 && a.strict {
        return Err(Error::Cancelled);
    }
    if scan.items.is_empty() && errs > 0 && a.cmd == "a" {
        return Err(Error::Msg("No files to process".into()));
    }
    // foo.tar.gz / foo.tgz from several files: tar them on the way.
    let lname = path.to_string_lossy().to_ascii_lowercase();
    let tarred = matches!(&*kind, "gzip" | "bzip2" | "xz" | "lzma" | "zstd" | "brotli" | "lz4" | "lz5" | "lizard" | "lzip" | "bzip3" | "snappy")
        && (scan.items.len() != 1 || scan.items[0].e.is_dir)
        && (lname.contains(".tar.") || [".tgz", ".tpz", ".tbz", ".tbz2", ".txz", ".tlz", ".tzst", ".tbr", ".tlz4", ".tlz5", ".tliz"].iter().any(|e| lname.ends_with(e)));
    let total: u64 = scan.items.iter().filter_map(|i| i.e.size).sum();
    let mut p = CliProgress { bar: Bar::new(a), total, done: 0, warns: vec![], files: 0, strict: a.strict };
    let sources: Vec<PathBuf> = scan.items.iter().filter_map(|i| if let ItemSrc::File(p) = &i.src { Some(p.clone()) } else { None }).collect();

    if stdout_mode {
        if matches!(&*kind, "7z") {
            return Err(Error::Msg("7z archives cannot be written to stdout; use -txz or -ttar".into()));
        }
        // Zip headers are patched after each item, so buffer the output.
        let mut w = std::io::Cursor::new(Vec::new());
        fmt::create(&kind, scan.items, None, &o, &mut w, &mut p)?;
        clear_line();
        std::io::stdout().write_all(w.get_ref())?;
        return Ok(0);
    }
    if tarred {
        if path.exists() {
            return Err(Error::Msg(format!("{} already exists; compressed tar archives cannot be updated", path.display())));
        }
        outln!("\nCreating archive: {}\n", path.display());
        let td = r7z_core::tmp::TempDir::new()?;
        let t = td.0.join("a.tar");
        let r = (|| -> Result<()> {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&t)?);
            fmt::tar::create(scan.items, None, &o, &mut f, &mut p)?;
            f.flush()?;
            drop(f);
            let n = path.file_name().unwrap().to_string_lossy();
            let base = n.split_once('.').map_or(&*n, |x| x.0).to_string();
            let size = std::fs::metadata(&t)?.len();
            p.total = size;
            p.done = 0;
            let e = Entry { path: format!("{base}.tar"), size: Some(size), mtime: Some(now()), ..Default::default() };
            let mut w = std::io::BufWriter::new(std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?);
            fmt::create(&kind, vec![NewItem { e, src: ItemSrc::File(t.clone()), was: None }], None, &o, &mut w, &mut p)
        })();
        drop(td);
        clear_line();
        if r.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        r?;
        return finish(a, &p, std::fs::metadata(&path)?.len(), 0, sources, errs);
    }

    outln!("\n{} archive: {}\n", if path.exists() { "Updating" } else { "Creating" }, path.display());
    let mut ac = if a.cmd == "a" { Actions::ADD } else { Actions::UPDATE };
    for u in &a.update {
        ac = ac.parse(u)?;
    }
    let pats: Vec<Pattern> = a.files.iter().map(|f| a.pattern(f)).collect();
    let sel = Box::new(move |n: &str| pats.is_empty() || pats.iter().any(|p| p.matches(n, false)));
    let t = target(a, path, kind, o)?;
    let r = r7z_core::update::run(&t, Edit::Merge(scan, ac, sel), &mut p);
    clear_line();
    let s = r?;
    outln!("Items to compress: {}", s.added);
    if s.kept > 0 {
        outln!("Items kept: {}", s.kept);
    }
    finish(a, &p, s.size, s.volumes, sources, errs)
}
fn finish(a: &Args, p: &CliProgress, size: u64, vols: usize, sources: Vec<PathBuf>, errs: usize) -> Result<i32> {
    outln!("\nFiles read from disk: {}", p.files);
    outln!("Archive size: {}", bytes(size));
    if vols > 0 {
        outln!("Volumes: {vols}");
    }
    let bad = p.warns.len() + errs;
    if bad > 0 {
        outln!("\nWARNINGS for files: {bad}");
        return Ok(1);
    }
    if a.delete_after {
        for s in sources {
            if let Err(e) = std::fs::remove_file(&s) {
                errln!("Cannot delete {}: {e}", s.display());
            }
        }
    }
    outln!("Everything is Ok");
    Ok(0)
}
fn delete(a: &Args) -> Result<i32> {
    let mut kind = String::new();
    let path = archive_path(a, &mut kind)?;
    if !path.is_file() {
        return Err(Error::Msg(format!("{}: file not found", path.display())));
    }
    kind = fmt::open_path(&path, &open_opts(a), None)?.kind().into();
    let mut pats: Vec<Pattern> = a.files.iter().map(|f| a.pattern(f)).collect();
    if fmt::is_game(&kind) && !fmt::is_cased(&kind) {
        pats.iter_mut().for_each(|p| p.nocase = true);
    }
    if pats.is_empty() {
        return Err(Error::Msg("Command line error: nothing to delete was named".into()));
    }
    let mut a2 = a.clone();
    if a2.password.is_none() {
        a2.password = None;
    }
    let o = write_opts(&a2, &kind)?;
    let ex = a.exclude.clone();
    let mut p = CliProgress { bar: Bar::new(a), total: 0, done: 0, warns: vec![], files: 0, strict: false };
    let t = target(a, path, kind, o)?;
    outln!("\nUpdating archive: {}\n", t.path.display());
    let s = r7z_core::update::run(&t, Edit::Delete(Box::new(move |e| pats.iter().any(|p| p.matches(&e.path, e.is_dir)) && !ex.iter().any(|x| x.matches(&e.path, e.is_dir)))), &mut p);
    clear_line();
    let s = s?;
    outln!("Delete data from archive: {} items", s.removed);
    if s.removed > 0 {
        outln!("Archive size: {}", bytes(s.size));
    }
    outln!("Everything is Ok");
    Ok(0)
}
fn rename(a: &Args) -> Result<i32> {
    if a.files.is_empty() || a.files.len() % 2 != 0 {
        return Err(Error::Msg("Command line error: rn needs pairs of names: old new".into()));
    }
    let mut kind = String::new();
    let path = archive_path(a, &mut kind)?;
    kind = fmt::open_path(&path, &open_opts(a), None)?.kind().into();
    let pairs: Vec<(String, String)> = a.files.chunks(2).map(|c| (c[0].trim_end_matches('/').to_string(), c[1].trim_end_matches('/').to_string())).collect();
    let o = write_opts(a, &kind)?;
    let game = fmt::is_game(&kind) && !fmt::is_cased(&kind);
    let mut p = CliProgress { bar: Bar::new(a), total: 0, done: 0, warns: vec![], files: 0, strict: false };
    let t = target(a, path, kind, o)?;
    outln!("\nUpdating archive: {}\n", t.path.display());
    let s = r7z_core::update::run(
        &t,
        Edit::Rename(Box::new(move |n| {
            // Games do not tell capitals from small letters.
            let is = |a: &str, b: &str| a == b || game && a.eq_ignore_ascii_case(b);
            pairs.iter().find_map(|(x, y)| match n.split_at_checked(x.len())? {
                (a, "") if is(a, x) => Some(y.clone()),
                (a, r) if is(a, x) && r.starts_with('/') => Some(format!("{y}{r}")),
                _ => None,
            })
        })),
        &mut p,
    );
    clear_line();
    let s = s?;
    outln!("Rename: {} items\nEverything is Ok", s.added);
    Ok(0)
}

// --------------------------------------------------------------- reading

struct Ui<'a> {
    a: &'a Args,
    bar: Bar,
    total: u64,
    done: u64,
    archive_len: u64,
    failed: Vec<String>,
}
impl ExtractUi for Ui<'_> {
    fn overwrite(&mut self, p: &Path, e: &Entry) -> Answer {
        if self.a.yes {
            return Answer::YesAll;
        }
        clear_line();
        let m = std::fs::metadata(p).ok();
        errln!("\nWould you like to replace the existing file:\n  Path:     {}", p.display());
        if let Some(m) = m {
            errln!("  Size:     {}\n  Modified: {}", bytes(m.len()), m.modified().map(|t| fmt_time(from_system(t))).unwrap_or_default());
        }
        errln!("with the file from archive:\n  Path:     {}\n  Size:     {}\n  Modified: {}", e.path, e.size.map_or(String::new(), bytes), e.mtime.map(fmt_time).unwrap_or_default());
        loop {
            eprint!("? (Y)es / (N)o / (A)lways / (S)kip all / A(u)to rename all / (Q)uit? ");
            let mut s = String::new();
            if std::io::stdin().read_line(&mut s).unwrap_or(0) == 0 {
                return Answer::Quit;
            }
            return match s.trim().to_ascii_lowercase().as_str() {
                "y" => Answer::Yes,
                "n" => Answer::No,
                "a" => Answer::YesAll,
                "s" => Answer::NoAll,
                "u" => Answer::Rename,
                "q" => Answer::Quit,
                _ => continue,
            };
        }
    }
    fn start(&mut self, p: &str, _e: &Entry) {
        log(1, &format!("{} {p}", if self.a.cmd == "t" { "T" } else { "-" }));
        self.bar.name(p);
    }
    fn progress(&mut self, n: u64) -> Result<()> {
        if STOP.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        self.done += n;
        self.bar.show(self.done, self.total);
        Ok(())
    }
    fn done(&mut self, p: &str, r: Option<&Error>) {
        if let Some(e) = r {
            clear_line();
            errln!("ERROR: {e} : {p}");
            self.failed.push(p.into());
        }
    }
}

/// Archives named on the command line, wildcards expanded.
fn archives(a: &Args) -> Vec<PathBuf> {
    let mut v: Vec<String> = a.archive.iter().cloned().collect();
    v.extend(a.include_archives.iter().cloned());
    let mut out = Vec::new();
    for n in v {
        if is_wild(&n) && !Path::new(&n).exists() {
            let mut s = Scan::new();
            s.add(&n, &ScanOpts { recurse: a.recurse, nocase: a.nocase, full_paths: true, ..Default::default() });
            out.extend(s.items.into_iter().filter_map(|i| if let ItemSrc::File(p) = i.src { Some(p) } else { None }));
        } else {
            out.push(PathBuf::from(n));
        }
    }
    out.retain(|p| !a.exclude_archives.iter().any(|x| x.matches(&p.to_string_lossy().replace('\\', "/"), false)));
    // Later volumes are reached through the first one.
    let set: std::collections::HashSet<PathBuf> = out.iter().cloned().collect();
    out.retain(|p| {
        let s = p.to_string_lossy().into_owned();
        let Some((stem, e)) = s.rsplit_once('.') else { return true };
        !(e.len() == 3 && e != "001" && e.bytes().all(|b| b.is_ascii_digit()) && set.contains(&PathBuf::from(format!("{stem}.001"))))
    });
    out
}
fn selected(a: &Args, es: &[Entry]) -> Vec<usize> {
    let pats: Vec<Pattern> = a.files.iter().map(|f| a.pattern(f)).collect();
    (0..es.len())
        .filter(|&i| {
            let e = &es[i];
            (pats.is_empty() || pats.iter().any(|p| p.matches(&e.path, e.is_dir))) && !a.exclude.iter().any(|x| x.matches(&e.path, e.is_dir))
        })
        .collect()
}
fn show_props(p: &Path, arc: &dyn Archive, len: u64) {
    outln!("--\nPath = {}\nType = {}\nPhysical Size = {}", p.display(), arc.kind(), arc.phys_size().unwrap_or(len));
    if let Some(ph) = arc.phys_size().filter(|x| *x < len) {
        if arc.kind() == "7z" {
            outln!("Embedded Stub Size = {}", len - ph);
        } else {
            outln!("Tail Size = {}", len - ph);
        }
    }
    for (k, v) in arc.info() {
        outln!("{k} = {v}");
    }
    outln!("");
}

/// Collects hashes of extracted data for `-scrc` with x/e/t.
struct Tee<'a> {
    r: &'a mut dyn Read,
    h: &'a mut [hash::Hasher],
}
impl Read for Tee<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        let n = self.r.read(b)?;
        for h in self.h.iter_mut() {
            h.update(&b[..n]);
        }
        Ok(n)
    }
}

fn extract(a: &Args) -> Result<i32> {
    let list = archives(a);
    if list.is_empty() {
        return Err(Error::Msg("Command line error: Cannot find archive name".into()));
    }
    outln!("\nScanning the drive for archives:");
    let mut total_len = 0;
    for p in &list {
        total_len += std::fs::metadata(p).map_err(|e| Error::Msg(format!("{}: {e}", p.display())))?.len();
    }
    outln!("{} file{}, {}", list.len(), if list.len() == 1 { "" } else { "s" }, bytes(total_len));
    let test = a.cmd == "t";
    let (mut files, mut dirs, mut size, mut open_err, mut arc_err, mut errors) = (0u64, 0u64, 0u64, 0, 0, 0u64);
    let mut warned = false;
    let many = list.len() > 1;
    for p in &list {
        let len = std::fs::metadata(p)?.len();
        outln!("\n{} archive: {}", if test { "Testing" } else { "Extracting" }, p.display());
        let o = open_opts(a);
        let mut arc = match fmt::open_path(p, &o, a.kind.as_deref()) {
            Ok(x) => x,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => {
                errln!("ERROR: {}\n{}\n", p.display(), if matches!(e, Error::WrongPassword | Error::PasswordNeeded) { "Cannot open encrypted archive. Wrong password?".to_string() } else { e.to_string() });
                open_err += 1;
                continue;
            }
        };
        show_props(p, arc.as_ref(), len);
        for w in arc.warnings() {
            errln!("WARNING: {w}");
            warned = true;
        }
        let want = selected(a, arc.entries());
        let total = want.iter().filter_map(|&i| arc.entries()[i].size).sum();
        let mut ui = Ui { a, bar: Bar::new(a), total, done: 0, archive_len: len, failed: vec![] };
        let _ = ui.archive_len;
        let mut hs: Vec<(String, Vec<Vec<u8>>)> = Vec::new();
        let r;
        if test || a.stdout {
            let mut n = (0u64, 0u64, 0u64, 0u64);
            let mut buf = vec![0u8; 1 << 17];
            let names = a.hashes.clone();
            let so = a.stdout && !test;
            r = fmt::extract(arc.as_mut(), &want, &mut |_i: usize, e: &Entry, d: Result<&mut dyn Read>| -> Result<()> {
                ui.start(&e.path, e);
                if e.is_dir {
                    n.1 += 1;
                    return Ok(());
                }
                let mut h: Vec<_> = names.iter().filter_map(|n| hash::Hasher::new(n)).collect();
                let res = (|| -> Result<()> {
                    let d = d?;
                    let mut t = Tee { r: d, h: &mut h };
                    n.0 += 1;
                    loop {
                        let k = t.read(&mut buf)?;
                        if k == 0 {
                            return Ok(());
                        }
                        n.2 += k as u64;
                        if so {
                            std::io::stdout().write_all(&buf[..k]).map_err(|_| Error::Cancelled)?;
                        }
                        ui.progress(k as u64)?;
                    }
                })();
                if !h.is_empty() {
                    hs.push((e.path.clone(), h.into_iter().map(|h| h.finish()).collect()));
                }
                match res {
                    Err(Error::Cancelled) => Err(Error::Cancelled),
                    Err(er) => {
                        n.3 += 1;
                        ui.done(&e.path, Some(&er));
                        Ok(())
                    }
                    Ok(()) => Ok(()),
                }
            });
            files += n.0;
            dirs += n.1;
            size += n.2;
            errors += n.3;
            if n.3 > 0 {
                arc_err += 1;
            }
        } else {
            let stem = p.file_name().unwrap_or_default().to_string_lossy();
            let stem = stem.rsplit_once('.').map_or(&*stem, |x| x.0).to_string();
            let mut out = PathBuf::from(a.out.replace('*', &stem));
            if out.as_os_str().is_empty() {
                out = PathBuf::from(".");
            }
            // -spe: archive "x" holding only the folder "x" goes to its parent.
            if a.elim_root && a.out.ends_with('*') && arc.entries().iter().all(|e| e.path == stem || e.path.starts_with(&format!("{stem}/"))) {
                out.pop();
            }
            let zone = if cfg!(windows) && a.zone { std::fs::read(format!("{}:Zone.Identifier", p.display())).ok() } else { None };
            let eo = ExtractOpts {
                out,
                paths: a.cmd == "x",
                overwrite: if a.yes && a.overwrite == Overwrite::Ask { Overwrite::Always } else { a.overwrite },
                symlinks: a.symlinks.unwrap_or(true),
                mtime: true,
                zone_id: zone,
                strip: String::new(),
            };
            let mut ex = Extractor::new(eo, &mut ui);
            r = fmt::extract(arc.as_mut(), &want, &mut ex).and_then(|_| ex.finish());
            files += ex.files;
            dirs += ex.dirs;
            size += ex.bytes;
            errors += ex.errors;
            if ex.errors > 0 {
                arc_err += 1;
            }
        }
        clear_line();
        match r {
            Ok(()) => {
                if ui.failed.is_empty() {
                    outln!("Everything is Ok");
                } else {
                    outln!("\nSub items Errors: {}", ui.failed.len());
                }
            }
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => {
                errln!("ERROR: {e}");
                errors += 1;
                arc_err += 1;
            }
        }
        if !hs.is_empty() {
            for (n, d) in &hs {
                for x in d {
                    outln!("{}  {n}", hash::show(x));
                }
            }
        }
    }
    if many {
        outln!("\nArchives: {}\nOK archives: {}", list.len(), list.len() - open_err - arc_err);
    }
    if open_err > 0 {
        outln!("Can't open as archive: {open_err}");
    }
    if errors > 0 {
        outln!("\nArchives with Errors: {arc_err}\nSub items Errors: {errors}");
    }
    outln!("");
    if dirs > 0 {
        outln!("Folders: {dirs}");
    }
    outln!("Files: {files}\nSize:       {size}\nCompressed: {total_len}");
    Ok(if open_err > 0 || errors > 0 { 2 } else if warned { 1 } else { 0 })
}

fn attr_text(e: &Entry) -> String {
    let a = e.attrib.unwrap_or(0) | if e.is_dir { ATTR_DIR } else { 0 };
    [(ATTR_DIR, 'D'), (1, 'R'), (2, 'H'), (4, 'S'), (0x20, 'A')].iter().map(|(b, c)| if a & b != 0 { *c } else { '.' }).collect()
}
fn mode_text(m: u32) -> String {
    let t = match m >> 12 {
        4 => 'd',
        10 => 'l',
        2 => 'c',
        6 => 'b',
        1 => 'p',
        12 => 's',
        _ => '-',
    };
    let mut s = String::from(t);
    for i in (0..9).rev() {
        s.push(if m >> i & 1 == 1 { b"xwr"[i % 3] as char } else { '-' });
    }
    s
}
fn list(a: &Args) -> Result<i32> {
    let names = archives(a);
    if names.is_empty() {
        return Err(Error::Msg("Command line error: Cannot find archive name".into()));
    }
    let mut bad = 0;
    let mut all = (0u64, 0u64, 0usize, 0usize);
    for p in &names {
        outln!("\nListing archive: {}\n", p.display());
        let len = match std::fs::metadata(p) {
            Ok(m) => m.len(),
            Err(e) => {
                errln!("ERROR: {}: {e}", p.display());
                bad += 1;
                continue;
            }
        };
        let arc = match fmt::open_path(p, &open_opts(a), a.kind.as_deref()) {
            Ok(x) => x,
            Err(e) => {
                errln!("ERROR: {} : {}", p.display(), if matches!(e, Error::WrongPassword | Error::PasswordNeeded) { "Cannot open encrypted archive. Wrong password?".to_string() } else { e.to_string() });
                bad += 1;
                continue;
            }
        };
        show_props(p, arc.as_ref(), len);
        for w in arc.warnings() {
            errln!("WARNING: {w}\n");
        }
        let es = arc.entries();
        let want = selected(a, es);
        if a.technical {
            outln!("----------");
            for i in want {
                let e = &es[i];
                let n = |v: Option<u64>| v.map_or(String::new(), |x| x.to_string());
                let t = |v: Option<u64>| v.map_or(String::new(), fmt_time_full);
                outln!("Path = {}", e.path);
                outln!("Folder = {}", if e.is_dir { "+" } else { "-" });
                outln!("Size = {}\nPacked Size = {}", n(e.size), n(e.packed));
                outln!("Modified = {}", t(e.mtime));
                if e.ctime.is_some() {
                    outln!("Created = {}", t(e.ctime));
                }
                if e.atime.is_some() {
                    outln!("Accessed = {}", t(e.atime));
                }
                let mut at = attr_text(e).replace('.', "");
                if let Some(m) = e.mode {
                    at += &format!(" {}", mode_text(m));
                }
                outln!("Attributes = {}", at.trim());
                outln!("CRC = {}", e.crc.map_or(String::new(), |c| format!("{c:08X}")));
                outln!("Encrypted = {}", if e.encrypted { "+" } else { "-" });
                outln!("Method = {}", e.method);
                if let Some(b) = e.block {
                    outln!("Block = {b}");
                }
                for (k, v) in [("Symbolic Link", e.symlink.as_deref()), ("Hard Link", e.hardlink.as_deref()), ("Comment", Some(&*e.comment)), ("User", Some(&*e.user)), ("Group", Some(&*e.group))] {
                    if let Some(v) = v.filter(|v| !v.is_empty()) {
                        outln!("{k} = {v}");
                    }
                }
                if e.anti {
                    outln!("Anti = +");
                }
                outln!("");
            }
            continue;
        }
        let line = "------------------- ----- ------------ ------------  ------------------------";
        outln!("   Date      Time    Attr         Size   Compressed  Name\n{line}");
        let mut s = (0u64, 0u64, 0usize, 0usize);
        let mut newest = None;
        for i in want {
            let e = &es[i];
            let n = |v: Option<u64>| v.map_or(String::new(), |x| x.to_string());
            outln!("{:19} {} {:>12} {:>12}  {}", e.mtime.map(fmt_time).unwrap_or_default(), attr_text(e), n(e.size), n(e.packed), e.path);
            s.0 += e.size.unwrap_or(0);
            s.1 += e.packed.unwrap_or(0);
            if e.is_dir { s.3 += 1 } else { s.2 += 1 }
            newest = newest.max(e.mtime);
        }
        let mut t = format!("{} file{}", s.2, if s.2 == 1 { "" } else { "s" });
        if s.3 > 0 {
            t += &format!(", {} folder{}", s.3, if s.3 == 1 { "" } else { "s" });
        }
        outln!("{line}\n{:19}       {:>12} {:>12}  {t}", newest.map(fmt_time).unwrap_or_default(), s.0, s.1);
        all.0 += s.0;
        all.1 += s.1;
        all.2 += s.2;
        all.3 += s.3;
    }
    if names.len() > 1 {
        outln!("\nArchives: {}\nFiles: {}\nFolders: {}\nSize: {}\nCompressed: {}", names.len(), all.2, all.3, all.0, all.1);
    }
    if bad > 0 {
        outln!("\nErrors: {bad}");
    }
    Ok(if bad > 0 { 2 } else { 0 })
}

fn hashes(a: &Args) -> Result<i32> {
    let names: Vec<String> = if a.hashes.is_empty() { vec!["CRC32".into()] } else { a.hashes.clone() };
    outln!("\nScanning");
    let mut scan = Scan::new();
    let mut o = scan_opts(a);
    o.full_paths = true;
    let mut files: Vec<String> = a.archive.iter().cloned().collect();
    files.extend(a.files.iter().cloned());
    if files.is_empty() {
        files.push("*".into());
    }
    for f in &files {
        scan.add(f, &o);
    }
    outln!("{}\n", counts(&scan.items.iter().map(|i| &i.e).collect::<Vec<_>>()));
    let width = |n: &str| hash::Hasher::new(n).unwrap().finish().len() * 2;
    let ws: Vec<usize> = names.iter().map(|n| width(n)).collect();
    let mut head = String::new();
    let mut line = String::new();
    for (n, w) in names.iter().zip(&ws) {
        head += &format!("{n:<w$} ");
        line += &format!("{} ", "-".repeat(*w));
    }
    outln!("{head}{:>13}  Name\n{line}-------------  ------------", "Size");
    // Sums over all files, wide enough for the carries: digest + 8 bytes.
    let mut sums: Vec<(Vec<u8>, Vec<u8>)> = ws.iter().map(|w| (vec![0; w / 2 + 4], vec![0; w / 2 + 4])).collect();
    let addto = |d: &mut Vec<u8>, s: &[u8]| {
        let mut c = 0u32;
        for i in 0..d.len() {
            c += d[i] as u32 + s.get(i).copied().unwrap_or(0) as u32;
            d[i] = c as u8;
            c >>= 8;
        }
    };
    let (mut n, mut dirs, mut size, mut errs) = (0, 0, 0u64, scan.errors.len());
    for (p, e) in &scan.errors {
        errln!("ERROR: {e} : {p}");
    }
    let mut buf = vec![0u8; 1 << 18];
    for it in &scan.items {
        let mut digests: Vec<Vec<u8>> = ws.iter().map(|w| vec![0; w / 2]).collect();
        let mut row = String::new();
        if it.e.is_dir {
            dirs += 1;
            row = format!("{}{:>13}  {}/", " ".repeat(line.len()), "", it.e.path);
        } else {
            let mut hs: Vec<_> = names.iter().map(|n| hash::Hasher::new(n).unwrap()).collect();
            let mut len = 0u64;
            let r = (|| -> Result<()> {
                let mut r = open_src(&it.src, None)?;
                loop {
                    if STOP.load(Ordering::Relaxed) {
                        return Err(Error::Cancelled);
                    }
                    let k = r.read(&mut buf)?;
                    if k == 0 {
                        return Ok(());
                    }
                    len += k as u64;
                    for h in &mut hs {
                        h.update(&buf[..k]);
                    }
                }
            })();
            if let Err(e) = r {
                if matches!(e, Error::Cancelled) {
                    return Err(e);
                }
                errln!("ERROR: {e} : {}", it.e.path);
                errs += 1;
                continue;
            }
            n += 1;
            size += len;
            for (i, h) in hs.into_iter().enumerate() {
                digests[i] = h.finish();
                row += &hash::show(&digests[i]);
                row.push(' ');
                addto(&mut sums[i].0, &digests[i]);
            }
            row += &format!("{len:>13}  {}", it.e.path);
        }
        outln!("{row}");
        for (i, nm) in names.iter().enumerate() {
            let mut h = hash::Hasher::new(nm).unwrap();
            let mut pre = [0u8; 16];
            pre[0] = it.e.is_dir as u8;
            h.update(&pre);
            h.update(&digests[i]);
            for c in it.e.path.encode_utf16() {
                h.update(&c.to_le_bytes());
            }
            addto(&mut sums[i].1, &h.finish());
        }
    }
    outln!("{line}-------------  ------------");
    let sum = |v: &[u8], w: usize| format!("{}-{}", hash::show(&v[..w / 2]), hash::show(&v[w / 2..]));
    if n != 1 {
        outln!("\nFolders: {dirs}\nFiles: {n}\nSize: {size}\n");
        for (i, nm) in names.iter().enumerate() {
            outln!("{nm:<6} for data:              {}", sum(&sums[i].0, ws[i]));
            outln!("{nm:<6} for data and names:    {}", sum(&sums[i].1, ws[i]));
        }
    } else {
        outln!("\nSize: {size}\n");
        for (i, nm) in names.iter().enumerate() {
            outln!("{nm:<6} for data:              {}", hash::show(&sums[i].0[..ws[i] / 2]));
        }
    }
    if errs > 0 {
        outln!("\nErrors: {errs}");
        return Ok(2);
    }
    outln!("\nEverything is Ok");
    Ok(0)
}
