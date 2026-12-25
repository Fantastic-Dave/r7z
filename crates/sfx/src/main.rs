//! Stub of a self-extracting archive: finds the 7z data behind itself and
//! unpacks it. It never runs anything from the archive.
use r7z_core::arc::*;
use r7z_core::extract::*;
use r7z_core::fmt::sevenz::{SevenZ, SIG};
use r7z_core::io::*;
use r7z_core::util::printable;
use r7z_core::{Error, Result};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Ui {
    yes: bool,
    total: u64,
    done: u64,
    shown: u64,
    errors: Vec<String>,
}
fn ask(q: &str) -> Option<String> {
    print!("{q}");
    let _ = io::stdout().flush();
    let mut s = String::new();
    if io::stdin().read_line(&mut s).ok()? == 0 { None } else { Some(s.trim().to_string()) }
}
impl ExtractUi for Ui {
    fn overwrite(&mut self, p: &Path, _: &Entry) -> Answer {
        if self.yes {
            return Answer::YesAll;
        }
        loop {
            return match ask(&format!("\r{} already exists. Replace? (Y)es, (N)o, (A)lways, (S)kip all, (Q)uit: ", p.display())).as_deref() {
                Some("y" | "Y") => Answer::Yes,
                Some("n" | "N") => Answer::No,
                Some("a" | "A") => Answer::YesAll,
                Some("s" | "S") => Answer::NoAll,
                Some("q" | "Q") | None => Answer::Quit,
                _ => continue,
            };
        }
    }
    fn start(&mut self, _: &str, _: &Entry) {}
    fn progress(&mut self, n: u64) -> Result<()> {
        self.done += n;
        let pc = self.done * 100 / self.total.max(1);
        if pc != self.shown && io::stdout().is_terminal() {
            self.shown = pc;
            print!("\r{pc:3}%");
            let _ = io::stdout().flush();
        }
        Ok(())
    }
    fn done(&mut self, path: &str, r: Option<&Error>) {
        if let Some(e) = r {
            self.errors.push(format!("{path}: {e}"));
        }
    }
}
fn find(src: &Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut pos = 0;
    let mut err = Error::Msg("no archive is attached to this program".into());
    while pos < src.len().min(256 << 20) {
        let b = src.upto(pos, (1 << 20) + 32)?;
        for i in 0..b.len().saturating_sub(31).min(1 << 20) {
            if b[i..].starts_with(&SIG) && b[i + 6] == 0 {
                match SevenZ::open(src.clone(), pos + i as u64, o) {
                    Ok(a) => return Ok(a),
                    Err(e @ (Error::WrongPassword | Error::PasswordNeeded)) => return Err(e),
                    Err(Error::NotArchive) => {}
                    Err(e) => err = e,
                }
            }
        }
        pos += 1 << 20;
    }
    Err(err)
}
fn run() -> Result<bool> {
    let (mut out, mut pw, mut yes, mut list, mut test) = (None, None, false, false, false);
    for a in std::env::args().skip(1) {
        if let Some(o) = a.strip_prefix("-o") {
            out = Some(PathBuf::from(o));
        } else if let Some(p) = a.strip_prefix("-p") {
            pw = Some(p.to_string());
        } else {
            match &*a {
                "-y" => yes = true,
                "l" => list = true,
                "t" => test = true,
                "x" => {}
                _ => {
                    println!("Self-extracting archive (r7z)\n\n  -o{{dir}}  output folder\n  -p{{pass}} password\n  -y       replace files without asking\n  l        list the contents\n  t        test only");
                    return Ok(true);
                }
            }
        }
    }
    let exe = std::env::current_exe()?;
    let src = FileSource::open(&exe)?;
    let cache = std::sync::Mutex::new(pw);
    let o = OpenOpts {
        password: Arc::new(move || {
            let mut c = cache.lock().unwrap();
            if c.is_none() {
                *c = rpassword::prompt_password("Enter password: ").ok();
            }
            c.clone()
        }),
        ..Default::default()
    };
    let mut a = find(&src, &o)?;
    let total: u64 = a.entries().iter().filter_map(|e| e.size).sum();
    let n = a.entries().iter().filter(|e| !e.is_dir).count();
    if list {
        for e in a.entries() {
            println!("{:>14}  {}{}", if e.is_dir { String::new() } else { e.size.unwrap_or(0).to_string() }, printable(&e.path), if e.is_dir { "/" } else { "" });
        }
        return Ok(true);
    }
    println!("Self-extracting archive: {n} files, {total} bytes");
    let all: Vec<usize> = (0..a.entries().len()).collect();
    if test {
        let mut bad = 0;
        r7z_core::fmt::extract(a.as_mut(), &all, &mut |_: usize, e: &Entry, d: Result<&mut dyn io::Read>| {
            if let Err(x) = d.and_then(|r| Ok(io::copy(r, &mut io::sink())?)) {
                eprintln!("{}: {x}", printable(&e.path));
                bad += 1;
            }
            Ok(())
        })?;
        println!("{}", if bad == 0 { "Everything is Ok".into() } else { format!("Errors: {bad}") });
        return Ok(bad == 0);
    }
    let out = match out {
        Some(o) => o,
        None => {
            let d = exe.with_extension("");
            let d = if d == exe { exe.with_extension("extracted") } else { d };
            if !yes && io::stdin().is_terminal() {
                match ask(&format!("Extract to [{}]: ", d.display())) {
                    Some(s) if !s.is_empty() => PathBuf::from(s),
                    Some(_) => d,
                    None => return Err(Error::Cancelled),
                }
            } else {
                d
            }
        }
    };
    let mut ui = Ui { yes, total, done: 0, shown: 101, errors: vec![] };
    let overwrite = if yes { Overwrite::Always } else { Overwrite::Ask };
    let eo = ExtractOpts { out: out.clone(), paths: true, overwrite, symlinks: true, mtime: true, zone_id: None, strip: String::new() };
    let mut x = Extractor::new(eo, &mut ui);
    r7z_core::fmt::extract(a.as_mut(), &all, &mut x)?;
    x.finish()?;
    let (f, e) = (x.files, x.errors);
    for m in &ui.errors {
        eprintln!("\rERROR: {}", printable(m));
    }
    println!("\r{f} files extracted to {}", out.display());
    Ok(e == 0)
}
fn main() {
    let r = run();
    let code = match &r {
        Ok(true) => 0,
        Ok(false) => 2,
        Err(e) => {
            eprintln!("\nERROR: {e}");
            2
        }
    };
    // Double-clicked on Windows, the window would vanish with the message.
    if cfg!(windows) && std::env::args().len() == 1 && io::stdin().is_terminal() {
        ask("Press Enter to close. ");
    }
    std::process::exit(code);
}
