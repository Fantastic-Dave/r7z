//! Finding files to archive, wildcards, and multi-volume output.
use crate::arc::*;
use crate::error::*;
use crate::util::*;
use std::fs;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// `*` and `?`, case-insensitive on Windows as 7-Zip does it.
pub fn wild(pat: &str, s: &str, nocase: bool) -> bool {
    fn go(p: &[char], s: &[char]) -> bool {
        let (mut i, mut j) = (0, 0);
        let mut star: Option<(usize, usize)> = None;
        while j < s.len() {
            if i < p.len() && (p[i] == '?' || p[i] == s[j]) && p[i] != '*' {
                i += 1;
                j += 1;
            } else if i < p.len() && p[i] == '*' {
                star = Some((i, j));
                i += 1;
            } else if let Some((a, b)) = star {
                star = Some((a, b + 1));
                i = a + 1;
                j = b + 1;
            } else {
                return false;
            }
        }
        p[i..].iter().all(|c| *c == '*')
    }
    let v = |s: &str| -> Vec<char> { if nocase { s.to_lowercase().chars().collect() } else { s.chars().collect() } };
    go(&v(pat), &v(s))
}
pub fn is_wild(s: &str) -> bool {
    s.contains(['*', '?'])
}

/// One `-i`/`-x`/argument pattern.
#[derive(Clone, Debug)]
pub struct Pattern {
    pub pat: String,
    pub recurse: bool,
    pub nocase: bool,
}
impl Pattern {
    /// Matches an item, or any directory above it.
    pub fn matches(&self, path: &str, _dir: bool) -> bool {
        let pat = self.pat.trim_start_matches("./").trim_end_matches('/');
        let np = pat.split('/').count();
        let parts: Vec<&str> = path.split('/').collect();
        let hit = |st: usize| -> bool {
            if st + np > parts.len() {
                return false;
            }
            pat.split('/').zip(&parts[st..]).all(|(p, s)| {
                // `*.*` means everything, as in DOS.
                p == "*.*" || wild(p, s, self.nocase)
            })
        };
        if self.recurse {
            (0..parts.len()).any(hit)
        } else {
            hit(0)
        }
    }
}

pub fn entry_of(path: &str, m: &fs::Metadata, full: &Path) -> Entry {
    let mut e = Entry { path: path.to_string(), is_dir: m.is_dir(), size: Some(if m.is_file() { m.len() } else { 0 }), ..Default::default() };
    e.mtime = m.modified().ok().map(from_system);
    e.atime = m.accessed().ok().map(from_system);
    e.ctime = m.created().ok().map(from_system);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        e.mode = Some(m.mode());
        e.ctime = Some(from_unix(m.ctime(), m.ctime_nsec() as u32));
        e.attrib = Some(if m.is_dir() { ATTR_DIR } else { ATTR_ARCHIVE });
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        e.attrib = Some(m.file_attributes() & 0x7fff);
    }
    if m.file_type().is_symlink() {
        e.symlink = fs::read_link(full).ok().map(|t| t.to_string_lossy().replace('\\', "/"));
    }
    e
}

#[derive(Clone, Default)]
pub struct ScanOpts {
    /// Store links as links instead of following them.
    pub symlinks: bool,
    pub exclude: Vec<Pattern>,
    pub recurse: bool,
    pub nocase: bool,
    pub full_paths: bool,
}
pub struct Scan {
    pub items: Vec<NewItem>,
    pub errors: Vec<(String, Error)>,
    pub bytes: u64,
}
impl Scan {
    pub fn new() -> Self {
        Scan { items: vec![], errors: vec![], bytes: 0 }
    }
    fn push(&mut self, full: &Path, name: &str, o: &ScanOpts) -> Option<bool> {
        if o.exclude.iter().any(|x| x.matches(name, false)) {
            return None;
        }
        let m = fs::symlink_metadata(full).and_then(|m| if m.file_type().is_symlink() && !o.symlinks { fs::metadata(full) } else { Ok(m) });
        let m = match m {
            Ok(m) => m,
            Err(e) => {
                self.errors.push((full.display().to_string(), e.into()));
                return None;
            }
        };
        if !(m.is_file() || m.is_dir() || m.file_type().is_symlink()) {
            return None; // devices, sockets, pipes
        }
        let e = entry_of(name, &m, full);
        self.bytes += e.size.unwrap_or(0);
        let src = if m.is_dir() {
            ItemSrc::None
        } else if let Some(t) = &e.symlink {
            ItemSrc::Mem(t.clone().into_bytes())
        } else {
            ItemSrc::File(full.to_path_buf())
        };
        let mut e = e;
        if let Some(t) = &e.symlink {
            e.size = Some(t.len() as u64);
        }
        let d = m.is_dir();
        self.items.push(NewItem { e, src, was: None });
        Some(d)
    }
    fn tree(&mut self, full: &Path, name: &str, o: &ScanOpts, depth: usize) {
        if self.push(full, name, o) != Some(true) {
            return;
        }
        if depth > 200 {
            self.errors.push((full.display().to_string(), Error::Msg("too deep, possibly a link loop".into())));
            return;
        }
        for (p, n) in self.list(full) {
            self.tree(&p, &format!("{name}/{n}"), o, depth + 1);
        }
    }
    fn list(&mut self, dir: &Path) -> Vec<(PathBuf, String)> {
        let d = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        match fs::read_dir(d) {
            Ok(r) => {
                let mut v: Vec<_> = r.flatten().map(|e| (dir.join(e.file_name()), e.file_name().to_string_lossy().into_owned())).collect();
                v.sort_by(|a, b| a.1.cmp(&b.1));
                v
            }
            Err(e) => {
                self.errors.push((d.display().to_string(), e.into()));
                vec![]
            }
        }
    }
    /// Add what a command line argument refers to.
    pub fn add(&mut self, arg: &str, o: &ScanOpts) {
        let a = if cfg!(windows) { arg.replace('\\', "/") } else { arg.to_string() };
        let trimmed = a.trim_end_matches('/');
        let (dir, last) = trimmed.rsplit_once('/').map_or(("", trimmed), |(d, l)| (if d.is_empty() { "/" } else { d }, l));
        // Relative names keep their directories; absolute ones, `./x` and
        // `../x` are stored from the last component on.
        let keep = o.full_paths || !(a.starts_with("./") || a.starts_with('/') || a.get(1..2) == Some(":") || a.split('/').any(|c| c == ".."));
        let prefix = if keep && !dir.is_empty() { format!("{}/", dir.trim_start_matches('/')) } else { String::new() };
        if is_wild(last) || last == "." || last.is_empty() {
            let base = PathBuf::from(if last == "." { trimmed } else { dir });
            let pat = if last == "." || last.is_empty() { "*" } else { last };
            self.glob(&base, &prefix, pat, o, 0);
        } else if o.recurse && fs::symlink_metadata(&a).is_err() {
            self.glob(Path::new(dir), &prefix, last, o, 0);
        } else {
            self.tree(Path::new(trimmed), &format!("{prefix}{last}"), o, 0);
        }
    }
    fn glob(&mut self, base: &Path, prefix: &str, pat: &str, o: &ScanOpts, depth: usize) {
        for (p, n) in self.list(base) {
            if pat == "*.*" || wild(pat, &n, o.nocase) {
                self.tree(&p, &format!("{prefix}{n}"), o, 0);
            } else if o.recurse && depth < 200 && p.is_dir() {
                self.glob(&p, &format!("{prefix}{n}/"), pat, o, depth + 1);
            }
        }
    }
}
impl Default for Scan {
    fn default() -> Self {
        Self::new()
    }
}

/// Output split into `name.001`, `name.002`, ... The last size repeats.
pub struct Volumes {
    base: PathBuf,
    sizes: Vec<u64>,
    files: Vec<fs::File>,
    pos: u64,
    pub len: u64,
}
impl Volumes {
    pub fn new(base: &Path, sizes: Vec<u64>) -> Self {
        Volumes { base: base.to_path_buf(), sizes, files: vec![], pos: 0, len: 0 }
    }
    fn size(&self, i: usize) -> u64 {
        self.sizes[i.min(self.sizes.len() - 1)]
    }
    pub fn path(base: &Path, i: usize) -> PathBuf {
        let mut s = base.as_os_str().to_owned();
        s.push(format!(".{:03}", i + 1));
        s.into()
    }
    pub fn count(&self) -> usize {
        self.files.len()
    }
}
impl Write for Volumes {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let (mut i, mut st) = (0, 0);
        while self.pos >= st + self.size(i) {
            st += self.size(i);
            i += 1;
        }
        while self.files.len() <= i {
            let p = Self::path(&self.base, self.files.len());
            self.files.push(fs::OpenOptions::new().read(true).write(true).create_new(true).open(p)?);
        }
        let off = self.pos - st;
        let n = (b.len() as u64).min(self.size(i) - off) as usize;
        self.files[i].seek(SeekFrom::Start(off))?;
        self.files[i].write_all(&b[..n])?;
        self.pos += n as u64;
        self.len = self.len.max(self.pos);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Seek for Volumes {
    fn seek(&mut self, p: SeekFrom) -> io::Result<u64> {
        self.pos = match p {
            SeekFrom::Start(n) => n,
            SeekFrom::Current(n) => (self.pos as i64 + n) as u64,
            SeekFrom::End(n) => (self.len as i64 + n) as u64,
        };
        Ok(self.pos)
    }
}
