//! Console output: three streams that can be redirected with `-bs`.
use crate::args::Args;
use r7z_core::arc::Entry;
use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::Instant;

static OUT: AtomicU8 = AtomicU8::new(1);
static ERR: AtomicU8 = AtomicU8::new(2);
static LOG: AtomicU8 = AtomicU8::new(0);
static DIRTY: AtomicBool = AtomicBool::new(false);

pub fn setup(a: &Args) {
    let o = a.streams[0].unwrap_or(if a.stdout { 2 } else { 1 });
    OUT.store(o, Ordering::Relaxed);
    ERR.store(a.streams[1].unwrap_or(2), Ordering::Relaxed);
    LOG.store(a.log, Ordering::Relaxed);
}
fn emit(s: u8, t: &str) {
    clear_line();
    // Names come from archives; line breaks and tabs are ours.
    let t: String = t.split_inclusive(['\n', '\t']).map(|l| { let k = l.trim_end_matches(['\n', '\t']); format!("{}{}", r7z_core::util::printable(k), &l[k.len()..]) }).collect();
    // A closed pipe (`| head`) is not an error worth a panic.
    let r = match s {
        1 => writeln!(std::io::stdout().lock(), "{t}"),
        2 => writeln!(std::io::stderr().lock(), "{t}"),
        _ => Ok(()),
    };
    if r.is_err() {
        std::process::exit(255);
    }
}
pub fn out(t: &str) {
    emit(OUT.load(Ordering::Relaxed), t)
}
pub fn err(t: &str) {
    emit(ERR.load(Ordering::Relaxed), t)
}
#[macro_export]
macro_rules! outln { ($($a:tt)*) => { $crate::out::out(&format!($($a)*)) } }
#[macro_export]
macro_rules! errln { ($($a:tt)*) => { $crate::out::err(&format!($($a)*)) } }
pub fn log(level: u8, t: &str) {
    if LOG.load(Ordering::Relaxed) >= level {
        out(t);
    }
}
pub fn clear_line() {
    if DIRTY.swap(false, Ordering::Relaxed) {
        eprint!("\r{}\r", " ".repeat(78));
        let _ = std::io::stderr().flush();
    }
}

pub struct Bar {
    on: bool,
    last: Instant,
    name: String,
}
impl Bar {
    pub fn new(a: &Args) -> Self {
        let on = !a.no_progress && a.streams[2] != Some(0) && std::io::stderr().is_terminal();
        Bar { on, last: Instant::now(), name: String::new() }
    }
    pub fn name(&mut self, n: &str) {
        if self.on {
            self.name = r7z_core::util::printable(n).into_owned();
        }
    }
    pub fn show(&mut self, done: u64, total: u64) {
        if !self.on || self.last.elapsed().as_millis() < 200 {
            return;
        }
        self.last = Instant::now();
        let pc = if total > 0 { format!("{:3}%", (done as f64 / total as f64 * 100.0).min(100.0) as u32) } else { format!("{} MB", done >> 20) };
        let n: String = self.name.chars().rev().take(68).collect::<Vec<_>>().into_iter().rev().collect();
        eprint!("\r{:<78}", format!("{pc} {n}"));
        let _ = std::io::stderr().flush();
        DIRTY.store(true, Ordering::Relaxed);
    }
}

/// `1234567 bytes (1206 KiB)`
pub fn bytes(n: u64) -> String {
    let (v, u) = if n >= 10 << 30 { (n >> 30, "GiB") } else if n >= 10 << 20 { (n >> 20, "MiB") } else { ((n + 1023) >> 10, "KiB") };
    format!("{n} bytes ({v} {u})")
}
pub fn counts(es: &[&Entry]) -> String {
    let d = es.iter().filter(|e| e.is_dir).count();
    let f = es.len() - d;
    let s = es.iter().filter_map(|e| e.size).sum();
    let mut t = String::new();
    if d > 0 {
        t += &format!("{d} folder{}, ", if d == 1 { "" } else { "s" });
    }
    t + &format!("{f} file{}, {}", if f == 1 { "" } else { "s" }, bytes(s))
}
