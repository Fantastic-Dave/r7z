//! Writing extracted items to disk without letting archives escape the
//! output directory.
use crate::arc::*;
use crate::error::*;
use crate::util::*;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overwrite {
    Ask,
    Always,
    Skip,
    /// Give the new file another name.
    Rename,
    /// Move the existing file out of the way.
    RenameOld,
}
pub enum Answer {
    Yes,
    YesAll,
    No,
    NoAll,
    Rename,
    Quit,
}
pub trait ExtractUi {
    fn overwrite(&mut self, existing: &Path, e: &Entry) -> Answer;
    fn start(&mut self, path: &str, e: &Entry);
    /// Err cancels.
    fn progress(&mut self, n: u64) -> Result<()>;
    fn done(&mut self, path: &str, r: Option<&Error>);
}
#[derive(Clone)]
pub struct ExtractOpts {
    pub out: PathBuf,
    /// Keep directories (`x`) or flatten (`e`).
    pub paths: bool,
    pub overwrite: Overwrite,
    pub symlinks: bool,
    pub mtime: bool,
    /// Copied to each extracted file (Windows download marking).
    pub zone_id: Option<Vec<u8>>,
    /// Drop this leading directory from paths (GUI, extracting a subfolder).
    pub strip: String,
}

/// A safe relative path: no roots, no `..`, no names Windows gives a meaning.
pub fn clean(path: &str) -> PathBuf {
    let mut out = PathBuf::new();
    let path = if cfg!(windows) { path.replace('\\', "/") } else { path.to_string() };
    for c in path.split('/') {
        let c = clean_name(c);
        if !c.is_empty() {
            out.push(c);
        }
    }
    if out.as_os_str().is_empty() {
        out.push("_");
    }
    out
}
fn clean_name(c: &str) -> String {
    if c.is_empty() || c == "." || c == ".." {
        return String::new();
    }
    let mut s: String = c.chars().map(|x| if x == '\0' || x == '/' { '_' } else { x }).collect();
    if cfg!(windows) {
        s = s.chars().map(|x| if (x as u32) < 32 || ":*?\"<>|\\".contains(x) { '_' } else { x }).collect();
        let t = s.trim_end_matches(['.', ' ']).len();
        if t < s.len() {
            let n = s.len() - t;
            s.truncate(t);
            s.push_str(&"_".repeat(n));
        }
        let stem = s.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let num = |p: &str| stem.strip_prefix(p).map_or(false, |r| r.len() == 1 && r.as_bytes()[0].is_ascii_digit() && r != "0");
        if matches!(&*stem, "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || num("COM") || num("LPT") || ["COM¹", "COM²", "COM³", "LPT¹", "LPT²", "LPT³"].contains(&&*stem) {
            s.insert(0, '_');
        }
    }
    // Longer names are refused by every common filesystem.
    while s.len() > 255 {
        s.pop();
    }
    s
}
/// Does a link at `at` (relative to the root) pointing to `target` stay inside?
///
/// `..` is accepted only at the start of the target. Behind a name it could
/// climb out of wherever that name, possibly another link, really leads:
/// with `a -> .` the harmless looking `a/..` is the parent of the root.
pub fn link_inside(at: &Path, target: &str) -> bool {
    let t = target.replace('\\', "/");
    if t.starts_with('/') || t.contains([':', '\0']) && cfg!(windows) || t.as_bytes().get(1) == Some(&b':') {
        return false;
    }
    let mut depth = at.components().count() as i64 - 1;
    let mut named = false;
    for c in t.split('/') {
        match c {
            "" | "." => {}
            ".." if named => return false,
            ".." => depth -= 1,
            _ => named = true,
        }
        if depth < 0 {
            return false;
        }
    }
    true
}

pub struct Extractor<'a> {
    o: ExtractOpts,
    ui: &'a mut dyn ExtractUi,
    made: HashSet<PathBuf>,
    dir_times: Vec<(PathBuf, Entry)>,
    links: Vec<(PathBuf, PathBuf, Entry, String)>,
    /// Files made (or deliberately kept) in this run; hard links may only
    /// point to these.
    ours: HashSet<PathBuf>,
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub errors: u64,
    policy: Overwrite,
    buf: Vec<u8>,
}
impl<'a> Extractor<'a> {
    pub fn new(o: ExtractOpts, ui: &'a mut dyn ExtractUi) -> Self {
        let policy = o.overwrite;
        Extractor { o, ui, made: HashSet::new(), dir_times: vec![], links: vec![], ours: HashSet::new(), files: 0, dirs: 0, bytes: 0, errors: 0, policy, buf: vec![0; 1 << 17] }
    }
    fn mkdirs(&mut self, rel: &Path) -> Result<()> {
        if self.made.contains(rel) {
            return Ok(());
        }
        let mut p = self.o.out.clone();
        fs::create_dir_all(long(&p))?;
        for c in rel.components() {
            if let Component::Normal(c) = c {
                p.push(c);
                match fs::symlink_metadata(long(&p)) {
                    // Never write through a link that sits below the root.
                    Ok(m) if m.is_dir() => {}
                    Ok(m) if m.file_type().is_symlink() => return msg(format!("{}: a link is in the way", p.display())),
                    Ok(_) => return msg(format!("{}: a file is in the way", p.display())),
                    Err(_) => fs::create_dir(long(&p))?,
                }
            }
        }
        self.made.insert(rel.to_path_buf());
        Ok(())
    }
    /// No directory on the way to `rel` is a link.
    fn real(&self, rel: &Path) -> bool {
        let mut p = self.o.out.clone();
        rel.parent().into_iter().flat_map(|d| d.components()).all(|c| {
            p.push(c);
            fs::symlink_metadata(long(&p)).map_or(false, |m| m.is_dir())
        })
    }
    /// Decide what to do about an existing file; None means skip.
    fn settle(&mut self, p: PathBuf, e: &Entry) -> Result<Option<PathBuf>> {
        let Ok(m) = fs::symlink_metadata(long(&p)) else { return Ok(Some(p)) };
        if m.is_dir() {
            return msg(format!("{}: a directory is in the way", p.display()));
        }
        let mut pol = self.policy;
        if pol == Overwrite::Ask {
            pol = match self.ui.overwrite(&p, e) {
                Answer::Yes => Overwrite::Always,
                Answer::YesAll => {
                    self.policy = Overwrite::Always;
                    Overwrite::Always
                }
                Answer::No => Overwrite::Skip,
                Answer::NoAll => {
                    self.policy = Overwrite::Skip;
                    Overwrite::Skip
                }
                Answer::Rename => {
                    self.policy = Overwrite::Rename;
                    Overwrite::Rename
                }
                Answer::Quit => return Err(Error::Cancelled),
            };
        }
        match pol {
            Overwrite::Skip => Ok(None),
            Overwrite::Rename => Ok(Some(free_name(&p))),
            Overwrite::RenameOld => {
                fs::rename(long(&p), long(&free_name(&p)))?;
                Ok(Some(p))
            }
            _ => {
                // Unlink first so links and read-only files are replaced, not
                // written through.
                #[cfg(windows)]
                if m.permissions().readonly() {
                    let mut pr = m.permissions();
                    #[allow(clippy::permissions_set_readonly_false)]
                    pr.set_readonly(false);
                    let _ = fs::set_permissions(long(&p), pr);
                }
                fs::remove_file(long(&p))?;
                Ok(Some(p))
            }
        }
    }
    fn one(&mut self, e: &Entry, data: Result<&mut dyn Read>, rel: &Path) -> Result<()> {
        let full = self.o.out.join(rel);
        if e.is_dir {
            if self.o.paths {
                self.mkdirs(rel)?;
                self.dir_times.push((full, e.clone()));
            }
            self.dirs += 1;
            return Ok(());
        }
        let data = data?;
        if let Some(parent) = rel.parent() {
            self.mkdirs(parent)?;
        }
        if e.anti {
            // "Delete this file": follows the overwrite policy like any
            // other change to an existing file.
            if fs::symlink_metadata(long(&full)).is_ok() {
                let pol = self.policy;
                if matches!(pol, Overwrite::Ask | Overwrite::Always) {
                    if let Some(p) = self.settle(full, e)? {
                        let _ = fs::remove_file(long(&p));
                    }
                }
            }
            return Ok(());
        }
        if e.is_symlink() && self.o.symlinks {
            let t = match &e.symlink {
                Some(t) => t.clone(),
                None => {
                    let v = crate::io::slurp(data, 1 << 16)?;
                    text(&v)
                }
            };
            self.files += 1;
            if !link_inside(rel, &t) {
                return msg(format!("Dangerous link path was ignored : {} -> {t}", e.path));
            }
            self.links.push((full, rel.to_path_buf(), e.clone(), t));
            return Ok(());
        }
        self.ours.insert(rel.to_path_buf());
        let Some(full) = self.settle(full, e)? else { return Ok(()) };
        let mut linked = false;
        if let Some(h) = &e.hardlink {
            let mut t = clean(h);
            if !self.o.strip.is_empty() {
                t = clean(h.strip_prefix(&self.o.strip).unwrap_or(h).trim_start_matches('/'));
            }
            if !self.o.paths {
                t = PathBuf::from(t.file_name().unwrap_or_default());
            }
            let from = self.o.out.join(&t);
            // Never expose a file that was there before under a new name.
            let plain = self.ours.contains(&t) && self.real(&t) && fs::symlink_metadata(long(&from)).map_or(false, |m| m.is_file());
            if plain && from != full && (fs::hard_link(long(&from), long(&full)).is_ok() || fs::copy(long(&from), long(&full)).is_ok()) {
                self.files += 1;
                return Ok(());
            }
            linked = true;
        }
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(long(&full))?;
        let mut n = 0u64;
        let r = loop {
            match data.read(&mut self.buf) {
                Ok(0) => break Ok(()),
                Ok(k) => {
                    f.write_all(&self.buf[..k])?;
                    n += k as u64;
                    self.ui.progress(k as u64)?;
                }
                Err(er) if er.kind() == std::io::ErrorKind::Interrupted => {}
                Err(er) => break Err(Error::from(er)),
            }
        };
        self.files += 1;
        self.bytes += n;
        if n == 0 && matches!(r, Err(Error::WrongPassword | Error::PasswordNeeded | Error::Unsupported(_))) {
            drop(f);
            let _ = fs::remove_file(long(&full));
            return r;
        }
        if linked && n == 0 && r.is_ok() && e.size != Some(0) {
            drop(f);
            let _ = fs::remove_file(long(&full));
            return msg(format!("The file this link belongs to was not extracted: {}", e.hardlink.as_deref().unwrap_or("")));
        }
        meta(&f, &full, e, self.o.mtime);
        drop(f);
        if cfg!(windows) {
            if let Some(z) = &self.o.zone_id {
                let mut s = full.into_os_string();
                s.push(":Zone.Identifier");
                let _ = fs::write(s, z);
            }
        }
        r
    }
    /// Create postponed links and fix directory times.
    pub fn finish(&mut self) -> Result<()> {
        for (full, _, e, t) in std::mem::take(&mut self.links) {
            let r = match self.settle(full, &e) {
                Ok(Some(p)) => make_link(&p, &t).map_err(Error::from),
                Ok(None) => continue,
                Err(x) => Err(x),
            };
            if let Err(x) = r {
                self.errors += 1;
                self.ui.done(&e.path, Some(&x));
            }
        }
        for (p, e) in std::mem::take(&mut self.dir_times).into_iter().rev() {
            #[cfg(unix)]
            if let Some(m) = e.mode {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(d) = fs::symlink_metadata(&p).map(|d| d.permissions().mode()) {
                    let _ = fs::set_permissions(&p, fs::Permissions::from_mode(m & allowed(d) | 0o700));
                }
            }
            if self.o.mtime {
                set_dir_time(&p, &e);
            }
        }
        Ok(())
    }
}
impl Sink for Extractor<'_> {
    fn item(&mut self, _i: usize, e: &Entry, data: Result<&mut dyn Read>) -> Result<()> {
        let mut p = &e.path[..];
        if !self.o.strip.is_empty() {
            p = p.strip_prefix(&self.o.strip[..]).unwrap_or(p).trim_start_matches('/');
            if p.is_empty() {
                return Ok(());
            }
        }
        if !self.o.paths {
            p = p.rsplit('/').next().unwrap_or(p);
        }
        let rel = clean(p);
        self.ui.start(&e.path, e);
        match self.one(e, data, &rel) {
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(er @ Error::Io(_)) if is_fatal(&er) => Err(er),
            Err(er) => {
                self.errors += 1;
                self.ui.done(&e.path, Some(&er));
                Ok(())
            }
            Ok(()) => {
                self.ui.done(&e.path, None);
                Ok(())
            }
        }
    }
}
fn is_fatal(e: &Error) -> bool {
    match e {
        Error::Io(e) => matches!(e.kind(), std::io::ErrorKind::StorageFull),
        _ => false,
    }
}
pub fn free_name(p: &Path) -> PathBuf {
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1u64..).map(|i| p.with_file_name(format!("{stem}_{i}{ext}"))).find(|q| fs::symlink_metadata(long(q)).is_err()).unwrap()
}
#[cfg(unix)]
fn make_link(p: &Path, t: &str) -> std::io::Result<()> {
    std::os::unix::fs::symlink(t, p)
}
#[cfg(windows)]
fn make_link(p: &Path, t: &str) -> std::io::Result<()> {
    let t2 = t.replace('/', "\\");
    let dir = p.parent().map_or(false, |d| d.join(&t2).is_dir());
    if dir {
        std::os::windows::fs::symlink_dir(&t2, p)
    } else {
        std::os::windows::fs::symlink_file(&t2, p)
    }
}
fn times(e: &Entry) -> fs::FileTimes {
    let mut t = fs::FileTimes::new();
    if let Some(m) = e.mtime {
        t = t.set_modified(to_system(m)).set_accessed(e.atime.map_or_else(std::time::SystemTime::now, to_system));
    }
    #[cfg(windows)]
    if let Some(c) = e.ctime {
        t = std::os::windows::fs::FileTimesExt::set_created(t, to_system(c));
    }
    t
}
/// Permission bits the umask lets through, judged by a file just created.
#[cfg(unix)]
fn allowed(made: u32) -> u32 {
    let rw = made & 0o666;
    rw | (rw & 0o444) >> 2
}
fn meta(f: &fs::File, _p: &Path, e: &Entry, mtime: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(m) = e.mode {
            // Set-uid and friends are never restored, and the user's umask,
            // visible in the mode of the new file, stays in force.
            let d = f.metadata().map_or(0o600, |d| d.permissions().mode());
            let _ = f.set_permissions(fs::Permissions::from_mode(m & allowed(d)));
        } else if e.attrib.unwrap_or(0) & ATTR_READONLY != 0 {
            let _ = f.set_permissions(fs::Permissions::from_mode(0o444));
        }
    }
    if mtime && e.mtime.is_some() {
        let _ = f.set_times(times(e));
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let a = e.attrib.unwrap_or(0) & 0x27;
        if a & !ATTR_ARCHIVE != 0 {
            let w: Vec<u16> = long(_p).as_os_str().encode_wide().chain([0]).collect();
            unsafe { windows_sys::Win32::Storage::FileSystem::SetFileAttributesW(w.as_ptr(), a) };
        }
    }
}
fn set_dir_time(p: &Path, e: &Entry) {
    if e.mtime.is_none() {
        return;
    }
    #[cfg(unix)]
    let f = fs::File::open(p);
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new().access_mode(0x100).custom_flags(0x02000000).open(long(p))
    };
    if let Ok(f) = f {
        let _ = f.set_times(times(e));
    }
}
/// Paths over 260 characters need the verbatim prefix on Windows.
pub fn long(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.to_string_lossy();
        if s.len() > 200 && !s.starts_with("\\\\") {
            if let Ok(a) = std::path::absolute(p) {
                return PathBuf::from(format!("\\\\?\\{}", a.display()));
            }
        }
    }
    p.to_path_buf()
}
