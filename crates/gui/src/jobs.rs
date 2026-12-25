//! Background work: one thread per job, talking to the window through a
//! shared state.
use r7z_core::arc::*;
use r7z_core::extract::{Answer, ExtractUi};
use r7z_core::{Error, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub enum Ask {
    Password(Sender<Option<String>>),
    Overwrite { path: PathBuf, new: (Option<u64>, Option<u64>), old: (Option<u64>, Option<u64>), reply: Sender<Answer> },
}
#[derive(Default)]
pub struct State {
    pub file: String,
    pub total: u64,
    pub done: u64,
    pub files: u64,
    pub log: Vec<String>,
    pub ask: Option<Ask>,
    pub cancel: bool,
    pub paused: bool,
    pub end: Option<Result<Outcome>>,
}
pub enum Outcome {
    /// Nothing to show beyond the log.
    Done,
    /// Say this when finished.
    Say(String),
    Opened(Opened),
    Table(String, Vec<(String, String)>),
    /// A temporary copy to open with its program.
    Launch(PathBuf),
}
pub struct Opened {
    pub arc: SharedArc,
    pub entries: Arc<Vec<Entry>>,
    pub kind: &'static str,
    pub title: String,
    /// The file on disk, for the outermost archive.
    pub path: Option<PathBuf>,
    pub info: Vec<(String, String)>,
    pub pw: Arc<PwCell>,
    /// Holds the temporary copy of a nested archive while it is open.
    #[allow(dead_code)]
    pub temp: Option<TempDir>,
}
pub type SharedArc = Arc<Mutex<Box<dyn Archive>>>;

/// Remembers the password of one archive and knows which job may ask for it.
#[derive(Default)]
pub struct PwCell {
    pub known: Mutex<Option<String>>,
    pub asker: Mutex<Option<Ctl>>,
}
impl PwCell {
    pub fn opts(self: &Arc<Self>) -> OpenOpts {
        let me = self.clone();
        OpenOpts {
            password: Arc::new(move || {
                let mut k = me.known.lock().unwrap();
                if k.is_none() {
                    let c = me.asker.lock().unwrap().clone()?;
                    *k = c.password();
                }
                k.clone()
            }),
            ..Default::default()
        }
    }
}

#[derive(Clone)]
pub struct Ctl {
    pub st: Arc<Mutex<State>>,
    pub ctx: egui::Context,
    /// Limits repaint requests to a sensible rate.
    last: Arc<Mutex<Instant>>,
}
use eframe::egui;
impl Ctl {
    fn poke(&self) {
        let mut l = self.last.lock().unwrap();
        if l.elapsed() > Duration::from_millis(50) {
            *l = Instant::now();
            self.ctx.request_repaint();
        }
    }
    pub fn password(&self) -> Option<String> {
        let (tx, rx) = channel();
        self.st.lock().unwrap().ask = Some(Ask::Password(tx));
        self.ctx.request_repaint();
        rx.recv().ok().flatten()
    }
    pub fn total(&self, n: u64) {
        let mut s = self.st.lock().unwrap();
        s.total = n;
        s.done = 0;
    }
    pub fn file(&self, f: &str) {
        self.st.lock().unwrap().file = f.into();
        self.poke();
    }
    pub fn log(&self, s: String) {
        let mut st = self.st.lock().unwrap();
        // A damaged archive can produce an error for each of its files.
        if st.log.len() < 10_000 {
            st.log.push(s);
        }
    }
    pub fn step(&self, n: u64) -> Result<()> {
        loop {
            let mut s = self.st.lock().unwrap();
            if s.cancel {
                return Err(Error::Cancelled);
            }
            if !s.paused {
                s.done += n;
                break;
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(100));
        }
        self.poke();
        Ok(())
    }
}
impl Progress for Ctl {
    fn start(&mut self, p: &str) {
        self.st.lock().unwrap().files += 1;
        self.file(p);
    }
    fn advance(&mut self, n: u64) -> Result<()> {
        self.step(n)
    }
    fn warn(&mut self, p: &str, e: &Error) {
        self.log(format!("{p}: {e}"));
    }
}
impl ExtractUi for Ctl {
    fn overwrite(&mut self, p: &Path, e: &Entry) -> Answer {
        let (tx, rx) = channel();
        let m = std::fs::metadata(p).ok();
        let old = (m.as_ref().map(|m| m.len()), m.and_then(|m| m.modified().ok()).map(r7z_core::util::from_system));
        self.st.lock().unwrap().ask = Some(Ask::Overwrite { path: p.into(), new: (e.size, e.mtime), old, reply: tx });
        self.ctx.request_repaint();
        rx.recv().unwrap_or(Answer::Quit)
    }
    fn start(&mut self, p: &str, _: &Entry) {
        self.st.lock().unwrap().files += 1;
        self.file(p);
    }
    fn progress(&mut self, n: u64) -> Result<()> {
        self.step(n)
    }
    fn done(&mut self, p: &str, r: Option<&Error>) {
        if let Some(e) = r {
            self.log(format!("{p}: {e}"));
        }
    }
}
pub struct Job {
    pub title: String,
    pub ctl: Ctl,
    pub t0: Instant,
    /// Quick jobs (opening an archive) show no window at first.
    pub quiet: bool,
    /// What the user typed into the pending question.
    pub input: String,
    pub show_pw: bool,
}
impl Job {
    pub fn spawn(ctx: &egui::Context, title: impl Into<String>, quiet: bool, f: impl FnOnce(&Ctl) -> Result<Outcome> + Send + 'static) -> Job {
        let ctl = Ctl { st: Default::default(), ctx: ctx.clone(), last: Arc::new(Mutex::new(Instant::now())) };
        let c = ctl.clone();
        std::thread::Builder::new()
            .stack_size(16 << 20)
            .spawn(move || {
                // A bug in one format must not take the window down.
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&c)));
                let r = r.unwrap_or_else(|_| Err(Error::Msg("Internal error; the archive may be damaged".into())));
                c.st.lock().unwrap_or_else(|e| e.into_inner()).end = Some(r);
                c.ctx.request_repaint();
            })
            .expect("thread");
        Job { title: title.into(), ctl, t0: Instant::now(), quiet, input: String::new(), show_pw: false }
    }
}

/// A private temporary directory, removed when dropped.
pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new() -> Result<TempDir> {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        for i in 0..100u128 {
            let d = std::env::temp_dir().join(format!("r7zfm-{}-{:x}", std::process::id(), t.wrapping_add(i * 7919)));
            #[allow(unused_mut)]
            let mut b = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            // Fails if the name exists, so nobody can prepare it for us.
            if b.create(&d).is_ok() {
                return Ok(TempDir(d));
            }
        }
        Err(Error::Msg("cannot create a temporary folder".into()))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
