//! Creating and changing archives on disk: `a`, `u`, `d`, `rn`.
use crate::arc::*;
use crate::error::*;
use crate::fmt;
use crate::io::FileSource;
use crate::scan::*;
use std::collections::HashMap;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    Ignore,
    Copy,
    Compress,
    Anti,
}
/// What to do in each situation, named after the letters of `-u`.
#[derive(Clone, Copy, Debug)]
pub struct Actions {
    pub p: Act, // in the archive, not selected
    pub q: Act, // selected, only in the archive
    pub r: Act, // only on disk
    pub x: Act, // archive copy is newer
    pub y: Act, // disk copy is newer
    pub z: Act, // same
    pub w: Act, // cannot tell
}
use Act::*;
impl Actions {
    pub const ADD: Actions = Actions { p: Copy, q: Copy, r: Compress, x: Compress, y: Compress, z: Compress, w: Compress };
    pub const UPDATE: Actions = Actions { p: Copy, q: Copy, r: Compress, x: Copy, y: Compress, z: Copy, w: Compress };
    pub const FRESHEN: Actions = Actions { p: Copy, q: Copy, r: Ignore, x: Copy, y: Compress, z: Copy, w: Compress };
    pub const SYNC: Actions = Actions { p: Copy, q: Ignore, r: Compress, x: Copy, y: Compress, z: Copy, w: Compress };
    /// `p0q1r2x1y2z1w2` on top of the current values.
    pub fn parse(mut self, s: &str) -> Result<Self> {
        let b = s.as_bytes();
        for c in b.chunks(2) {
            let a = match c.get(1) {
                Some(b'0') => Ignore,
                Some(b'1') => Copy,
                Some(b'2') => Compress,
                Some(b'3') => Anti,
                _ => return msg(format!("Incorrect update switch: {s}")),
            };
            match c[0].to_ascii_lowercase() {
                b'p' => self.p = a,
                b'q' => self.q = a,
                b'r' => self.r = a,
                b'x' => self.x = a,
                b'y' => self.y = a,
                b'z' => self.z = a,
                b'w' => self.w = a,
                _ => return msg(format!("Incorrect update switch: {s}")),
            }
        }
        Ok(self)
    }
}

pub enum Edit {
    /// Merge scanned files. The function says whether an existing item was
    /// selected by the user's patterns.
    Merge(Scan, Actions, Box<dyn Fn(&str) -> bool>),
    Delete(Box<dyn Fn(&Entry) -> bool>),
    Rename(Box<dyn Fn(&str) -> Option<String>>),
    /// Change the archive comment only (zip).
    Comment,
}
#[derive(Default)]
pub struct Summary {
    pub added: usize,
    pub kept: usize,
    pub removed: usize,
    pub size: u64,
    pub volumes: usize,
}
pub struct Target {
    pub path: PathBuf,
    pub kind: String,
    pub opts: WriteOpts,
    pub volumes: Vec<u64>,
    /// Stub to put in front of a 7z archive.
    pub sfx: Option<Vec<u8>>,
    pub open: OpenOpts,
    /// Archive time = newest item time.
    pub newest_time: bool,
    pub work_dir: Option<PathBuf>,
}
fn key(p: &str, game: bool) -> String {
    if game || cfg!(windows) { p.to_lowercase() } else { p.to_string() }
}

pub fn run(t: &Target, edit: Edit, prog: &mut dyn Progress) -> Result<Summary> {
    let mut sum = Summary::default();
    // Games find files whatever the case, and often need their old order.
    let game = fmt::is_game(&t.kind);
    let nocase = game && !fmt::is_cased(&t.kind);
    let exists = t.path.exists();
    let old: Option<Box<dyn Archive>> = if exists {
        if !t.volumes.is_empty() {
            return msg("Updating of multivolume archives is not implemented");
        }
        let mut a = fmt::open_path(&t.path, &t.open, None)?;
        if a.kind() != t.kind && game {
            a = fmt::open_path(&t.path, &t.open, Some(&t.kind))?;
        }
        if a.kind() != t.kind {
            return msg(format!("The archive is {}, not {}", a.kind(), t.kind));
        }
        if let Some(c) = a.info().iter().find(|p| p.0 == "Container") {
            return msg(format!("These files are inside an image of the type {}. Extract the image first, change that, and pack it again", c.1));
        }
        if !a.warnings().is_empty() {
            return msg(format!("The archive is damaged and cannot be updated: {}", a.warnings().join("; ")));
        }
        Some(a)
    } else if t.volumes.is_empty() {
        None
    } else {
        if Volumes::path(&t.path, 0).exists() {
            return msg(format!("{} already exists", Volumes::path(&t.path, 0).display()));
        }
        None
    };
    let olds: &[Entry] = old.as_ref().map_or(&[], |a| a.entries());
    let mut items: Vec<NewItem> = Vec::new();
    let keep = |i: usize| NewItem { e: olds[i].clone(), src: if olds[i].is_dir || olds[i].anti { ItemSrc::None } else { ItemSrc::Old(i) }, was: None };
    match edit {
        Edit::Merge(scan, ac, sel) => {
            let mut idx: HashMap<String, usize> = HashMap::new();
            for (i, e) in olds.iter().enumerate() {
                idx.insert(key(&e.path, nocase), i);
            }
            let mut done = vec![false; olds.len()];
            let mut fresh = Vec::new();
            let mut swapped: HashMap<usize, NewItem> = HashMap::new();
            let mut seen: HashMap<String, ()> = HashMap::new();
            for mut n in scan.items {
                let mut place = None;
                if seen.insert(key(&n.e.path, nocase), ()).is_some() {
                    continue;
                }
                let act = match idx.get(&key(&n.e.path, nocase)) {
                    None => ac.r,
                    Some(&i) => {
                        done[i] = true;
                        place = Some(i);
                        let o = &olds[i];
                        // Zip and gzip times are coarse, so allow two seconds.
                        let a = match (o.mtime, n.e.mtime) {
                            (Some(a), Some(b)) if a.abs_diff(b) < 20_000_000 && (a == b || t.kind != "7z") => {
                                if o.size == n.e.size { ac.z } else { ac.w }
                            }
                            (Some(a), Some(b)) => if a > b { ac.x } else { ac.y },
                            _ => ac.w,
                        };
                        if a == Copy && game {
                            done[i] = false;
                            swapped.insert(i, keep(i));
                            sum.kept += 1;
                            continue;
                        }
                        if a == Copy {
                            items.push(keep(i));
                            sum.kept += 1;
                            continue;
                        }
                        a
                    }
                };
                if act == Compress {
                    sum.added += 1;
                    if let Some(i) = place.filter(|_| game) {
                        n.was = Some(i);
                        // The name keeps the letters it had.
                        n.e.path = olds[i].path.clone();
                        swapped.insert(i, n);
                        continue;
                    }
                    fresh.push(n);
                }
            }
            for i in 0..olds.len() {
                if let Some(n) = swapped.remove(&i) {
                    items.push(n);
                    continue;
                }
                if done[i] {
                    continue;
                }
                let a = if sel(&olds[i].path) { ac.q } else { ac.p };
                match a {
                    Copy | Compress => {
                        items.push(keep(i));
                        sum.kept += 1;
                    }
                    Anti => {
                        let mut e = olds[i].clone();
                        e.anti = true;
                        e.size = Some(0);
                        items.push(NewItem { e, src: ItemSrc::None, was: None });
                    }
                    Ignore => sum.removed += 1,
                }
            }
            items.extend(fresh);
        }
        Edit::Delete(f) => {
            for (i, e) in olds.iter().enumerate() {
                if f(e) {
                    sum.removed += 1;
                } else {
                    items.push(keep(i));
                    sum.kept += 1;
                }
            }
            if sum.removed == 0 {
                return Ok(sum);
            }
        }
        Edit::Rename(f) => {
            for i in 0..olds.len() {
                let mut n = keep(i);
                if let Some(p) = f(&n.e.path) {
                    n.e.path = p;
                    sum.added += 1;
                }
                items.push(n);
            }
        }
        Edit::Comment => items = (0..olds.len()).map(keep).collect(),
    }
    // Files on disk may turn out unreadable; what the archive had may not.
    let files = items.iter().filter(|i| matches!(i.src, ItemSrc::Old(_))).count();
    let newest = items.iter().filter(|i| !i.e.is_dir).filter_map(|i| i.e.mtime).max();

    if !t.volumes.is_empty() {
        let mut w = Volumes::new(&t.path, t.volumes.clone());
        let r = write(t, items, None, &mut w, prog);
        sum.volumes = w.count();
        sum.size = w.len;
        if let Err(e) = r {
            let n = w.count();
            drop(w);
            for i in 0..n {
                let _ = fs::remove_file(Volumes::path(&t.path, i));
            }
            return Err(e);
        }
        return Ok(sum);
    }
    // Write beside the target and swap in at the end, so a failure or crash
    // never costs the existing archive.
    let name = t.path.file_name().ok_or(Error::Msg("no archive name".into()))?.to_string_lossy().into_owned();
    let dir = t.work_dir.clone().unwrap_or_else(|| t.path.parent().map(Path::to_path_buf).unwrap_or_default());
    let tmp = dir.join(format!("{name}.tmp{}", std::process::id()));
    let mut oo = fs::OpenOptions::new();
    oo.read(true).write(true).create_new(true);
    #[cfg(unix)]
    if exists {
        std::os::unix::fs::OpenOptionsExt::mode(&mut oo, 0o600);
    }
    let mut f = oo.open(&tmp)?;
    let r = (|| -> Result<u64> {
        let mut w = std::io::BufWriter::with_capacity(1 << 18, &mut f);
        write(t, items, old.as_deref(), &mut w, prog)?;
        let n = w.stream_position()?;
        w.flush()?;
        drop(w);
        f.set_len(n)?;
        f.sync_all()?;
        Ok(n)
    })();
    match r {
        Ok(n) => sum.size = n,
        Err(e) => {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if game {
        // Look at the result before the old archive goes. Damage that nobody
        // noticed in the old one can make the new one unusable.
        let mut o = t.open.clone();
        if let Some(p) = &t.opts.password {
            o.password = OpenOpts::with_password(p).password;
        }
        let ok = fmt::open_as(&tmp, name.clone(), &o, Some(&t.kind)).is_ok_and(|a| a.warnings().is_empty() && a.entries().iter().filter(|e| !e.is_dir).count() >= files);
        if !ok {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return msg("the new archive could not be read back, so nothing was changed; the old one may be damaged");
        }
    }
    if t.newest_time {
        if let Some(m) = newest {
            let _ = f.set_modified(crate::util::to_system(m));
        }
    }
    #[cfg(unix)]
    if exists {
        // A private archive must not become readable by being updated.
        if let Ok(m) = fs::metadata(&t.path) {
            let _ = f.set_permissions(m.permissions());
        }
    }
    drop(f);
    drop(old); // Windows cannot replace an open file
    if fs::rename(&tmp, &t.path).is_err() {
        fs::copy(&tmp, &t.path)?;
        fs::remove_file(&tmp)?;
    }
    #[cfg(unix)]
    if t.sfx.is_some() {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&t.path, fs::Permissions::from_mode(0o755));
    }
    Ok(sum)
}
fn write(t: &Target, items: Vec<NewItem>, old: Option<&dyn Archive>, w: &mut dyn WriteSeek, prog: &mut dyn Progress) -> Result<()> {
    if let Some(s) = &t.sfx {
        w.write_all(s)?;
        w.seek(SeekFrom::Current(0))?;
    } else if let Some(a) = old.filter(|a| a.kind() == "7z") {
        // Keep the stub of a self-extracting archive that is being updated.
        let len = fs::metadata(&t.path)?.len();
        let stub = a.phys_size().map_or(0, |p| len.saturating_sub(p));
        let src = FileSource::open(&t.path)?;
        use crate::io::SourceExt;
        if stub > 0 && stub < 1 << 28 && src.get(0, 2)? != *b"7z" {
            std::io::copy(&mut src.reader(0, stub), w)?;
        }
    }
    fmt::create(&t.kind, items, old, &t.opts, w, prog)
}
