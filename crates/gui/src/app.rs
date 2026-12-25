//! The window: folder and archive browsing, dialogs, job progress.
use crate::icons::{self, Ic};
use crate::jobs::*;
use crate::ops::{self, group, human, AddOpts};
use crate::shell;
use eframe::egui::*;
use egui_extras::{Column, TableBuilder};
use r7z_core::arc::*;
use r7z_core::extract::{Answer, ExtractOpts, Overwrite};
use r7z_core::update::Edit;
use r7z_core::util::{fmt_time, from_system};
use r7z_core::Error;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

struct Row {
    name: String,
    dir: bool,
    size: Option<u64>,
    packed: Option<u64>,
    mtime: Option<u64>,
    method: String,
    enc: bool,
    /// Disk path, or path inside the archive.
    path: String,
    /// Entry number, absent for folders that exist only as a prefix.
    idx: Option<usize>,
}
struct Level {
    o: Opened,
    sub: String,
}
#[derive(PartialEq, Clone, Copy)]
enum Col {
    Name,
    Size,
    Packed,
    Time,
    Kind,
}
struct ExtractDlg {
    out: String,
    paths: bool,
    overwrite: Overwrite,
    zone: bool,
    from: What,
}
#[derive(Clone)]
enum What {
    /// Items of the open archive.
    Items(Vec<usize>, String),
    Files(Vec<PathBuf>),
}
struct AddDlg {
    path: String,
    kind: usize,
    level: usize,
    method: usize,
    dict: usize,
    solid: usize,
    threads: usize,
    volume: String,
    sfx: bool,
    pw: String,
    pw2: String,
    show: bool,
    names: bool,
    zipcrypto: bool,
    mode: usize,
    delete: bool,
    files: Vec<PathBuf>,
}
const KINDS: [(&str, &str); 13] = [
    ("7z", "7z"),
    ("zip", "zip"),
    ("tar", "tar"),
    ("gzip", "gz"),
    ("bzip2", "bz2"),
    ("xz", "xz"),
    ("zstd", "zst"),
    ("lz4", "lz4"),
    ("brotli", "br"),
    ("lzip", "lz"),
    ("lz5", "lz5"),
    ("lizard", "liz"),
    ("wim", "wim"),
];
const LEVELS: [(u32, &str); 6] = [(0, "Store"), (1, "Fastest"), (3, "Fast"), (5, "Normal"), (7, "Maximum"), (9, "Ultra")];
const DICTS: [u32; 13] = [0, 16, 18, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29];
fn methods(kind: usize) -> &'static [&'static str] {
    match kind {
        0 => &["LZMA2", "LZMA", "PPMd", "BZip2", "Deflate", "ZSTD", "Brotli", "LZ4", "LZ5", "Lizard"],
        1 => &["Deflate", "Deflate64", "BZip2", "LZMA", "PPMd"],
        _ => &[],
    }
}
enum Dlg {
    Extract(ExtractDlg),
    Add(Box<AddDlg>),
    Text { title: String, rows: Vec<(String, String)> },
    Message { title: String, text: String },
    /// Prompt for a name: rename (Some(old)) or new folder.
    Name { old: Option<Row>, text: String, fresh: bool },
    Delete(Vec<String>),
    Launch(usize, String),
    About,
}
pub struct App {
    dir: PathBuf,
    levels: Vec<Level>,
    rows: Vec<Row>,
    sel: BTreeSet<usize>,
    cursor: Option<usize>,
    anchor: usize,
    sort: (Col, bool),
    addr: String,
    filter: String,
    job: Option<Job>,
    /// Run after the current job ends well.
    after: Option<Box<dyn FnOnce(&mut App, &Context)>>,
    dlg: Option<Dlg>,
    status: String,
    /// Started from Explorer for a single task: close when it is done.
    one_shot: bool,
    temps: Vec<TempDir>,
    scroll: bool,
    focus: bool,
    hidden: bool,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, verb: &str, files: Vec<PathBuf>) -> App {
        let ctx = &cc.egui_ctx;
        ctx.all_styles_mut(|s| {
            for (t, f) in s.text_styles.iter_mut() {
                f.size = if *t == TextStyle::Heading { 18.0 } else if *t == TextStyle::Small { 11.0 } else { 13.5 };
            }
            s.spacing.item_spacing = vec2(8.0, 5.0);
            s.spacing.button_padding = vec2(9.0, 4.0);
            s.interaction.selectable_labels = false;
            let c = if s.visuals.dark_mode { Color32::from_gray(218) } else { Color32::from_gray(35) };
            s.visuals.widgets.noninteractive.fg_stroke.color = c;
            s.visuals.widgets.inactive.fg_stroke.color = c;
        });
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map_or(PathBuf::from("."), PathBuf::from);
        let mut a = App {
            dir: home,
            levels: vec![],
            rows: vec![],
            sel: BTreeSet::new(),
            cursor: None,
            anchor: 0,
            sort: (Col::Name, true),
            addr: String::new(),
            filter: String::new(),
            job: None,
            after: None,
            dlg: None,
            status: String::new(),
            one_shot: false,
            temps: vec![],
            scroll: false,
            focus: true,
            hidden: false,
        };
        let first = files.first().and_then(|f| std::path::absolute(f).ok());
        if matches!(verb, "" | "--open") {
            if let Some(f) = first {
                if f.is_dir() {
                    a.dir = f;
                } else {
                    a.dir = f.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    a.open_disk(ctx, f);
                }
            }
        } else if let Some(f) = first {
            a.dir = f.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            a.one_shot = true;
            a.verb(ctx, verb, files);
        }
        a.reload();
        a
    }
    fn verb(&mut self, ctx: &Context, verb: &str, files: Vec<PathBuf>) {
        match verb {
            "--extract" => self.dlg = Some(extract_dlg(What::Files(files.clone()), &self.dir, &files)),
            "--extract-here" => self.extract_files(ctx, files, None, true, Overwrite::Ask, true),
            "--extract-to" => self.extract_files(ctx, files, Some(PathBuf::new()), true, Overwrite::Ask, true),
            "--test" => self.test_files(ctx, files),
            "--add" => self.dlg = Some(add_dlg(files, 0)),
            "--add-7z" | "--add-zip" => {
                let Some(Dlg::Add(d)) = Some(add_dlg(files, (verb == "--add-zip") as usize)) else { return };
                self.start_add(ctx, &d);
            }
            "--hash" => self.run(ctx, "Checksums", move |c| ops::hash(&files, c)),
            v => self.dlg = Some(Dlg::Message { title: "Unknown option".into(), text: v.into() }),
        }
    }
    fn run(&mut self, ctx: &Context, title: &str, f: impl FnOnce(&Ctl) -> r7z_core::Result<Outcome> + Send + 'static) {
        self.after = None;
        self.job = Some(Job::spawn(ctx, title, false, f));
    }

    // ------------------------------------------------------- navigation
    fn open_disk(&mut self, ctx: &Context, p: PathBuf) {
        self.after = None;
        self.job = Some(Job::spawn(ctx, "Opening", true, move |c| Ok(Outcome::Opened(ops::open_file(&p, c)?))));
    }
    fn reload(&mut self) {
        let keep: BTreeSet<String> = self.sel.iter().filter_map(|i| self.rows.get(*i)).map(|r| r.name.clone()).collect();
        self.rows.clear();
        if let Some(l) = self.levels.last() {
            self.rows = arc_rows(&l.o.entries, &l.sub);
            let base: Vec<String> = self.levels.iter().map(|l| if l.sub.is_empty() { l.o.title.clone() } else { format!("{}/{}", l.o.title, l.sub) }).collect();
            self.addr = self.dir.join(base.join("/")).display().to_string();
        } else {
            self.addr = self.dir.display().to_string();
            match std::fs::read_dir(&self.dir) {
                Ok(d) => {
                    for e in d.flatten() {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let m = std::fs::metadata(e.path()).or_else(|_| e.metadata()).ok();
                        if !self.hidden && is_hidden(&name, m.as_ref()) {
                            continue;
                        }
                        let dir = m.as_ref().map_or(false, |m| m.is_dir());
                        self.rows.push(Row {
                            dir,
                            size: m.as_ref().filter(|_| !dir).map(|m| m.len()),
                            packed: None,
                            mtime: m.and_then(|m| m.modified().ok()).map(from_system),
                            method: String::new(),
                            enc: false,
                            path: e.path().to_string_lossy().into_owned(),
                            idx: None,
                            name,
                        });
                    }
                }
                Err(e) => self.status = format!("{}: {e}", self.dir.display()),
            }
        }
        let f = self.filter.to_lowercase();
        if !f.is_empty() {
            self.rows.retain(|r| r.name.to_lowercase().contains(&f));
        }
        self.resort();
        self.sel = self.rows.iter().enumerate().filter(|r| keep.contains(&r.1.name)).map(|r| r.0).collect();
        self.cursor = self.sel.first().copied();
        self.scroll = true;
    }
    fn resort(&mut self) {
        let (c, up) = self.sort;
        self.rows.sort_by(|a, b| {
            let o = match c {
                Col::Name => natural(&a.name, &b.name),
                Col::Size => a.size.cmp(&b.size),
                Col::Packed => a.packed.cmp(&b.packed),
                Col::Time => a.mtime.cmp(&b.mtime),
                Col::Kind => a.kind().cmp(&b.kind()),
            }
            .then_with(|| natural(&a.name, &b.name));
            b.dir.cmp(&a.dir).then(if up { o } else { o.reverse() })
        });
    }
    fn goto(&mut self) {
        self.sel.clear();
        self.filter.clear();
        self.reload();
        self.sel.clear();
        self.cursor = None;
        self.status.clear();
    }
    fn up(&mut self) {
        let mut from;
        if let Some(l) = self.levels.last_mut() {
            if l.sub.is_empty() {
                from = l.o.title.clone();
                self.levels.pop();
                // Leave the gzip layer together with its tar.
                if self.levels.len() == 1 && self.levels[0].o.entries.len() == 1 && from.to_lowercase().ends_with(".tar") {
                    from = self.levels.pop().unwrap().o.title;
                }
            } else {
                let (d, n) = l.sub.rsplit_once('/').unwrap_or(("", &l.sub));
                from = n.to_string();
                l.sub = d.to_string();
            }
        } else {
            from = self.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let Some(p) = self.dir.parent() else { return };
            self.dir = p.to_path_buf();
        }
        self.goto();
        // Stand on the thing just left.
        if let Some(i) = self.rows.iter().position(|r| r.name == from) {
            self.sel.insert(i);
            self.cursor = Some(i);
        }
    }
    fn go_address(&mut self, ctx: &Context) {
        let p = PathBuf::from(self.addr.trim().trim_matches('"'));
        if p.is_dir() {
            self.levels.clear();
            self.dir = p;
            self.goto();
        } else if p.is_file() {
            self.levels.clear();
            self.dir = p.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            self.goto();
            self.open_disk(ctx, p);
        } else {
            self.status = format!("{} does not exist", p.display());
        }
    }
    fn activate(&mut self, ctx: &Context, i: usize) {
        let Some(r) = self.rows.get(i) else { return };
        let Some(l) = self.levels.last_mut() else {
            let p = PathBuf::from(&r.path);
            if r.dir {
                self.dir = p;
                self.goto();
            } else {
                // Not an archive after all: start it with its program.
                let q = p.clone();
                self.job = Some(Job::spawn(ctx, "Opening", true, move |c| match ops::open_file(&p, c) {
                    Ok(o) if !matches!(o.kind, "PE" | "ELF" | "MachO" | "Base64" | "IHex" | "Compound") => Ok(Outcome::Opened(o)),
                    Ok(_) | Err(Error::NotArchive) => Ok(Outcome::Launch(q)),
                    Err(e) => Err(e),
                }));
            }
            return;
        };
        if r.dir {
            l.sub = r.path.clone();
            self.goto();
            return;
        }
        let Some(k) = r.idx else { return };
        if is_arc(&r.name) {
            let (a, pw) = (l.o.arc.clone(), l.o.pw.clone());
            self.job = Some(Job::spawn(ctx, "Opening", true, move |c| Ok(Outcome::Opened(ops::open_nested(&a, &pw, k, c)?))));
        } else if runs_code(&r.name) {
            self.dlg = Some(Dlg::Launch(k, r.name.clone()));
        } else {
            self.view_item(ctx, k);
        }
    }
    fn view_item(&mut self, ctx: &Context, k: usize) {
        let Some(l) = self.levels.last() else { return };
        let (a, pw) = (l.o.arc.clone(), l.o.pw.clone());
        let zone = self.levels[0].o.path.as_deref().and_then(ops::zone_of);
        let Ok(t) = TempDir::new() else { return };
        let out = t.0.clone();
        self.temps.push(t);
        self.job = Some(Job::spawn(ctx, "Opening", true, move |c| {
            let o = ExtractOpts { out: out.clone(), paths: false, overwrite: Overwrite::Always, symlinks: false, mtime: true, zone_id: zone, strip: String::new() };
            ops::extract(&a, &pw, &[k], o, c)?;
            if let Some(e) = c.st.lock().unwrap().log.first() {
                return Err(Error::Msg(e.clone()));
            }
            let f = std::fs::read_dir(&out)?.flatten().next().ok_or(Error::Msg("nothing was extracted".into()))?;
            Ok(Outcome::Launch(f.path()))
        }));
    }

    // ---------------------------------------------------------- actions
    fn picked(&self) -> Vec<&Row> {
        self.sel.iter().filter_map(|i| self.rows.get(*i)).collect()
    }
    fn picked_paths(&self) -> Vec<PathBuf> {
        self.picked().iter().map(|r| PathBuf::from(&r.path)).collect()
    }
    /// Entries meant by the selection; everything shown when nothing is.
    fn items(&self) -> Vec<usize> {
        let Some(l) = self.levels.last() else { return vec![] };
        let p: Vec<String> = if self.sel.is_empty() { if l.sub.is_empty() { return (0..l.o.entries.len()).collect() } else { vec![l.sub.clone()] } } else { self.picked().iter().map(|r| r.path.clone()).collect() };
        select(&l.o.entries, &p)
    }
    fn writable(&self) -> bool {
        self.levels.len() == 1 && self.levels[0].o.path.is_some() && matches!(self.levels[0].o.kind, "7z" | "zip" | "tar" | "wim")
    }
    fn action(&mut self, ctx: &Context, i: Ic) {
        let inside = !self.levels.is_empty();
        match i {
            Ic::Add if inside => {
                if let Some(f) = rfd::FileDialog::new().set_title("Add files to the archive").pick_files() {
                    self.add_inside(ctx, f);
                }
            }
            Ic::Add => {
                let f = self.picked_paths();
                if f.is_empty() {
                    self.status = "Select the files to add first".into();
                } else {
                    self.dlg = Some(add_dlg(f, 0));
                }
            }
            Ic::Extract | Ic::Copy if inside => {
                let l = self.levels.last().unwrap();
                let name = ops::own_folder(Path::new(&self.levels[0].o.title)).to_string_lossy().into_owned();
                let whole = self.sel.is_empty() && l.sub.is_empty();
                let out = if whole { self.dir.join(name) } else { self.dir.clone() };
                self.dlg = Some(extract_dlg(What::Items(self.items(), l.sub.clone()), &out, &[]));
            }
            Ic::Extract => {
                let f: Vec<PathBuf> = self.picked().iter().filter(|r| !r.dir).map(|r| PathBuf::from(&r.path)).collect();
                if f.is_empty() {
                    self.status = "Select an archive first".into();
                } else {
                    self.dlg = Some(extract_dlg(What::Files(f.clone()), &self.dir, &f));
                }
            }
            Ic::Test if inside => {
                let l = self.levels.last().unwrap();
                let (a, pw, w) = (l.o.arc.clone(), l.o.pw.clone(), self.items());
                self.run(ctx, "Testing", move |c| {
                    let (f, b) = ops::test(&a, &pw, &w, c)?;
                    Ok(Outcome::Say(format!("No errors in {f} files, {} bytes", group(b))))
                });
            }
            Ic::Test => {
                let f = self.picked_paths();
                if !f.is_empty() {
                    self.test_files(ctx, f);
                }
            }
            Ic::Copy | Ic::Move if !inside => {
                let f = self.picked_paths();
                if f.is_empty() {
                    return;
                }
                let mv = i == Ic::Move;
                if let Some(d) = rfd::FileDialog::new().set_title(if mv { "Move to" } else { "Copy to" }).set_directory(&self.dir).pick_folder() {
                    self.run(ctx, if mv { "Moving" } else { "Copying" }, move |c| transfer(&f, &d, mv, c));
                    self.after = Some(Box::new(|a, _| a.reload()));
                }
            }
            Ic::Delete => {
                let v: Vec<String> = self.picked().iter().map(|r| r.name.clone()).collect();
                if !v.is_empty() && (!inside || self.writable()) {
                    self.dlg = Some(Dlg::Delete(v));
                }
            }
            Ic::Info => self.info(),
            Ic::Up => self.up(),
            _ => {}
        }
    }
    fn info(&mut self) {
        let mut rows: Vec<(String, String)> = vec![];
        let t = |v: Option<u64>| v.map_or(String::new(), |t| fmt_time(t));
        let p = self.picked();
        if p.len() == 1 {
            let r = p[0];
            rows.push(("Name".into(), r.name.clone()));
            if let Some(s) = r.size {
                rows.push(("Size".into(), format!("{} bytes", group(s))));
            }
            if let Some(s) = r.packed {
                rows.push(("Packed size".into(), format!("{} bytes", group(s))));
            }
            rows.push(("Modified".into(), t(r.mtime)));
            if let (Some(k), Some(l)) = (r.idx, self.levels.last()) {
                let e = &l.o.entries[k];
                rows.push(("Created".into(), t(e.ctime)));
                rows.push(("Accessed".into(), t(e.atime)));
                rows.push(("CRC".into(), e.crc.map_or(String::new(), |c| format!("{c:08X}"))));
                rows.push(("Method".into(), e.method.clone()));
                rows.push(("Encrypted".into(), if e.encrypted { "Yes".into() } else { String::new() }));
                rows.push(("Block".into(), e.block.map_or(String::new(), |b| b.to_string())));
                rows.push(("Link target".into(), e.symlink.clone().or(e.hardlink.clone()).unwrap_or_default()));
                rows.push(("Comment".into(), e.comment.clone()));
            }
        } else if !p.is_empty() {
            rows.push(("Selected".into(), p.len().to_string()));
            rows.push(("Size".into(), format!("{} bytes", group(p.iter().filter_map(|r| r.size).sum()))));
        }
        if let Some(l) = self.levels.last() {
            rows.push(("Archive".into(), l.o.title.clone()));
            rows.push(("Type".into(), l.o.kind.into()));
            rows.push(("Items".into(), l.o.entries.len().to_string()));
            rows.extend(l.o.info.iter().cloned());
        }
        rows.retain(|r| !r.1.is_empty());
        if !rows.is_empty() {
            self.dlg = Some(Dlg::Text { title: "Properties".into(), rows });
        }
    }
    fn test_files(&mut self, ctx: &Context, f: Vec<PathBuf>) {
        self.run(ctx, "Testing", move |c| {
            let (mut n, mut b, mut k) = (0, 0, 0);
            for p in &f {
                let r = ops::open_file(p, c).and_then(|o| ops::test(&o.arc, &o.pw, &(0..o.entries.len()).collect::<Vec<_>>(), c));
                match r {
                    Ok(x) => {
                        k += 1;
                        n += x.0;
                        b += x.1;
                    }
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(e) => c.log(format!("{}: {e}", p.display())),
                }
            }
            Ok(Outcome::Say(format!("No errors in {k} archive{}: {n} files, {} bytes", if k == 1 { "" } else { "s" }, group(b))))
        });
    }
    /// `to`: None = next to the archive, empty = a folder of its own.
    fn extract_files(&mut self, ctx: &Context, f: Vec<PathBuf>, to: Option<PathBuf>, paths: bool, ov: Overwrite, zone: bool) {
        self.run(ctx, "Extracting", move |c| {
            let mut last = Outcome::Done;
            for p in &f {
                let out = match &to {
                    None => p.parent().map(|d| d.to_path_buf()).unwrap_or_default(),
                    Some(d) if d.as_os_str().is_empty() => ops::own_folder(p),
                    Some(d) => d.clone(),
                };
                let o = ExtractOpts { out, paths, overwrite: ov, symlinks: true, mtime: true, zone_id: None, strip: String::new() };
                match ops::extract_file(p, o, zone, c) {
                    Ok(o) => last = o,
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(e) if f.len() == 1 => return Err(e),
                    Err(e) => c.log(format!("{}: {e}", p.display())),
                }
            }
            if f.len() > 1 {
                last = Outcome::Say(format!("{} archives extracted", f.len()));
            }
            Ok(last)
        });
        self.after = Some(Box::new(|a, _| a.reload()));
    }
    fn add_inside(&mut self, ctx: &Context, files: Vec<PathBuf>) {
        if !self.writable() {
            self.status = "This archive cannot be changed".into();
            return;
        }
        let l = &self.levels[0];
        let (p, k, pw, sub) = (l.o.path.clone().unwrap(), l.o.kind, l.o.pw.clone(), l.sub.clone());
        self.run(ctx, "Adding", move |c| {
            let s = ops::scan_into(&files, &sub, c)?;
            let names: std::collections::HashSet<String> = s.items.iter().map(|i| i.e.path.clone()).collect();
            ops::edit(p, k, &pw, Edit::Merge(s, r7z_core::update::Actions::ADD, Box::new(move |n| names.contains(n))), c)
        });
        self.reopen();
    }
    /// Load the changed archive again and return to the same folder.
    fn reopen(&mut self) {
        self.after = Some(Box::new(|a, ctx| {
            let Some(l) = a.levels.pop() else { return };
            let (sub, pw) = (l.sub, l.o.pw.known.lock().unwrap().clone());
            let Some(p) = l.o.path else { return };
            a.levels.clear();
            a.job = Some(Job::spawn(ctx, "Opening", true, move |c| Ok(Outcome::Opened(ops::open_file(&p, c)?))));
            a.after = Some(Box::new(move |a, _| {
                if let Some(l) = a.levels.last_mut() {
                    l.sub = sub;
                    *l.o.pw.known.lock().unwrap() = pw;
                }
                a.goto();
            }));
        }));
    }
    fn delete(&mut self, ctx: &Context) {
        if self.levels.is_empty() {
            let f = self.picked_paths();
            self.run(ctx, "Deleting", move |c| {
                for p in &f {
                    c.file(&p.display().to_string());
                    // Goes to the recycle bin; nothing is removed for good.
                    if let Err(e) = trash::delete(p) {
                        c.log(format!("{}: {e}", p.display()));
                    }
                }
                Ok(Outcome::Done)
            });
            self.after = Some(Box::new(|a, _| a.reload()));
        } else {
            let l = &self.levels[0];
            let (p, k, pw) = (l.o.path.clone().unwrap(), l.o.kind, l.o.pw.clone());
            let v: Vec<String> = self.picked().iter().map(|r| r.path.clone()).collect();
            self.run(ctx, "Deleting", move |c| ops::edit(p, k, &pw, Edit::Delete(Box::new(move |e| v.iter().any(|x| under(&norm(&e.path), x)))), c));
            self.reopen();
        }
    }
    fn rename(&mut self, ctx: &Context, r: &Row, to: &str) {
        let to = to.trim().to_string();
        if to.is_empty() || to.contains(['/', '\\']) || to == r.name || to == "." || to == ".." {
            return;
        }
        if self.levels.is_empty() {
            let from = PathBuf::from(&r.path);
            let dst = from.with_file_name(&to);
            if dst.exists() && dst.to_string_lossy().to_lowercase() != r.path.to_lowercase() {
                self.status = format!("{to} already exists");
            } else if let Err(e) = std::fs::rename(&from, &dst) {
                self.status = e.to_string();
            }
            self.reload();
            return;
        }
        let l = &self.levels[0];
        let (p, k, pw, old) = (l.o.path.clone().unwrap(), l.o.kind, l.o.pw.clone(), r.path.clone());
        let new = old.rsplit_once('/').map_or(to.clone(), |x| format!("{}/{to}", x.0));
        if l.o.entries.iter().any(|e| under(&norm(&e.path), &new)) {
            self.status = format!("{to} already exists");
            return;
        }
        self.run(ctx, "Renaming", move |c| {
            ops::edit(p, k, &pw, Edit::Rename(Box::new(move |n| under(&norm(n), &old).then(|| format!("{new}{}", &norm(n)[old.len()..])))), c)
        });
        self.reopen();
    }
    fn start_add(&mut self, ctx: &Context, d: &AddDlg) {
        let mut w = WriteOpts { level: LEVELS[d.level].0, ..Default::default() };
        if let Some(m) = methods(d.kind).get(d.method).filter(|_| w.level > 0) {
            let mut p = vec![];
            if DICTS[d.dict] > 0 && matches!(*m, "LZMA2" | "LZMA" | "PPMd" | "BZip2") {
                let k = match *m {
                    "PPMd" => "mem",
                    _ => "d",
                };
                let bits = if *m == "BZip2" { DICTS[d.dict].min(19) } else { DICTS[d.dict] };
                p.push((k.to_string(), if *m == "BZip2" { format!("{}k", ((1u32 << bits) / 1000).min(900)) } else { bits.to_string() }));
            }
            w.methods = vec![Method { name: m.to_string(), params: p }];
        }
        w.threads = d.threads;
        w.solid = [None, Some(0), Some(16 << 20), Some(256 << 20), Some(1 << 60)][d.solid];
        if !d.pw.is_empty() && d.kind < 2 {
            w.password = Some(d.pw.clone());
            w.encrypt_headers = d.names && d.kind == 0;
            w.zip_enc = if d.zipcrypto { "ZipCrypto" } else { "AES256" }.into();
        }
        let o = AddOpts { path: PathBuf::from(&d.path), kind: KINDS[d.kind].0.into(), files: d.files.clone(), w, volume: size_of(&d.volume).unwrap_or(0), sfx: d.sfx && d.kind == 0, mode: d.mode, delete: d.delete };
        self.run(ctx, "Compressing", move |c| ops::add(o, c));
        self.after = Some(Box::new(|a, _| a.reload()));
    }

    // ------------------------------------------------------------- jobs
    fn poll(&mut self, ctx: &Context) {
        let Some(j) = &self.job else { return };
        let (end, log) = {
            let mut s = j.ctl.st.lock().unwrap_or_else(|e| e.into_inner());
            let Some(e) = s.end.take() else { return };
            (e, std::mem::take(&mut s.log))
        };
        let title = j.title.clone();
        self.job = None;
        let after = self.after.take();
        match end {
            Ok(o) => {
                let mut said = String::new();
                match o {
                    Outcome::Done => {}
                    Outcome::Say(s) => said = s,
                    Outcome::Opened(o) => {
                        // A lone tar inside gzip and friends is what people want to see.
                        let tar = o.entries.len() == 1 && o.entries[0].path.to_lowercase().ends_with(".tar");
                        let next = (tar && o.path.is_some()).then(|| (o.arc.clone(), o.pw.clone()));
                        self.levels.push(Level { o, sub: String::new() });
                        self.goto();
                        if let Some((a, pw)) = next {
                            self.job = Some(Job::spawn(ctx, "Opening", true, move |c| Ok(Outcome::Opened(ops::open_nested(&a, &pw, 0, c)?))));
                        }
                    }
                    Outcome::Table(t, rows) => self.dlg = Some(Dlg::Text { title: t, rows }),
                    Outcome::Launch(p) => {
                        if let Err(e) = open::that_detached(&p) {
                            self.status = e.to_string();
                        }
                    }
                }
                if let Some(f) = after {
                    f(self, ctx);
                }
                if !log.is_empty() {
                    let more = log.len();
                    self.dlg = Some(Dlg::Message { title: format!("{title}: {more} problem{}", if more == 1 { "" } else { "s" }), text: log.join("\n") });
                } else if self.one_shot && title == "Testing" {
                    self.dlg = Some(Dlg::Message { title: "Test passed".into(), text: said });
                } else if self.one_shot && self.dlg.is_none() && self.job.is_none() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                } else if !said.is_empty() {
                    self.status = said;
                }
            }
            Err(Error::Cancelled | Error::PasswordNeeded) => {
                self.status = format!("{title} was cancelled");
                self.reload();
                if self.one_shot {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            Err(e) => {
                let text = match &e {
                    Error::NotArchive => "This file is not an archive r7z knows.".to_string(),
                    Error::WrongPassword => "The password is wrong, or the archive is damaged.".into(),
                    e => e.to_string(),
                };
                self.dlg = Some(Dlg::Message { title: format!("{title} failed"), text });
                self.reload();
            }
        }
    }
    fn job_ui(&mut self, ctx: &Context) {
        let Some(j) = &mut self.job else { return };
        if j.quiet && j.t0.elapsed() < Duration::from_millis(400) && j.ctl.st.lock().unwrap().ask.is_none() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let c = j.ctl.clone();
        let mut s = c.st.lock().unwrap_or_else(|e| e.into_inner());
        let ask = s.ask.take();
        modal("job", ctx).show(ctx, |ui| {
            ui.set_width(440.0);
            match ask {
                Some(Ask::Password(tx)) => {
                    let hint = r7z_core::fmt::keys::HINT.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    ui.heading(if hint.is_some() { "Key needed" } else { "Password needed" });
                    ui.add_space(6.0);
                    if let Some(h) = &hint {
                        ui.add(Label::new(h).wrap());
                        ui.add_space(6.0);
                        // Paths are easier to check in the open.
                        j.show_pw |= j.input.is_empty();
                    }
                    let r = ui.add(TextEdit::singleline(&mut j.input).password(!j.show_pw).desired_width(f32::INFINITY).hint_text("Password"));
                    if !ui.ctx().memory(|m| m.focused().is_some()) {
                        r.request_focus();
                    }
                    ui.checkbox(&mut j.show_pw, "Show password");
                    let enter = ui.input(|i| i.key_pressed(Key::Enter));
                    let (ok, no) = buttons(ui, "OK", "Cancel");
                    if ok || enter {
                        let _ = tx.send(Some(std::mem::take(&mut j.input)));
                    } else if no || ui.input(|i| i.key_pressed(Key::Escape)) {
                        let _ = tx.send(None);
                    } else {
                        s.ask = Some(Ask::Password(tx));
                    }
                }
                Some(Ask::Overwrite { path, new, old, reply }) => {
                    ui.heading("Replace this file?");
                    ui.add_space(4.0);
                    ui.add(Label::new(path.display().to_string()).wrap());
                    ui.add_space(4.0);
                    let d = |v: (Option<u64>, Option<u64>)| format!("{} bytes, {}", v.0.map_or("?".into(), group), v.1.map_or("no date".into(), fmt_time));
                    Grid::new("ov").num_columns(2).show(ui, |ui| {
                        ui.label("On disk");
                        ui.label(d(old));
                        ui.end_row();
                        ui.label("In archive");
                        ui.label(d(new));
                        ui.end_row();
                    });
                    ui.add_space(8.0);
                    let mut a = None;
                    ui.horizontal(|ui| {
                        for (t, v) in [("Replace", Answer::Yes), ("Replace all", Answer::YesAll), ("Skip", Answer::No), ("Skip all", Answer::NoAll), ("Keep both", Answer::Rename), ("Stop", Answer::Quit)] {
                            if ui.button(t).clicked() {
                                a = Some(v);
                            }
                        }
                    });
                    match a {
                        Some(a) => {
                            let _ = reply.send(a);
                        }
                        None => s.ask = Some(Ask::Overwrite { path, new, old, reply }),
                    }
                }
                None => {
                    ui.heading(&j.title);
                    ui.add_space(4.0);
                    ui.add(Label::new(RichText::new(if s.file.is_empty() { " " } else { &s.file })).truncate());
                    let f = if s.total > 0 { (s.done as f32 / s.total as f32).min(1.0) } else { 0.0 };
                    let mut b = ProgressBar::new(f);
                    if s.total > 0 {
                        b = b.text(format!("{:.0}%", f * 100.0));
                    } else {
                        b = b.animate(true);
                    }
                    ui.add(b);
                    let t = j.t0.elapsed().as_secs_f64();
                    let left = if f > 0.02 && t > 1.0 { format!("about {} left", span(t / f as f64 - t)) } else { String::new() };
                    ui.horizontal(|ui| {
                        ui.label(format!("{} of {}", human(s.done), human(s.total)));
                        ui.separator();
                        ui.label(format!("{}/s", human((s.done as f64 / t.max(0.2)) as u64)));
                        ui.separator();
                        ui.label(format!("{} elapsed", span(t)));
                        if !left.is_empty() {
                            ui.separator();
                            ui.label(left);
                        }
                    });
                    if !s.log.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, format!("{} problems so far", s.log.len()));
                    }
                    ui.add_space(8.0);
                    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                        if ui.add_enabled(!s.cancel, Button::new(if s.cancel { "Stopping" } else { "Cancel" })).clicked() {
                            s.cancel = true;
                            s.paused = false;
                        }
                        if ui.button(if s.paused { "Continue" } else { "Pause" }).clicked() {
                            s.paused = !s.paused;
                        }
                    });
                }
            }
        });
    }

    // ---------------------------------------------------------- dialogs
    fn dialogs(&mut self, ctx: &Context) {
        let Some(mut d) = self.dlg.take() else { return };
        let mut keep = true;
        let mut act: Option<Box<dyn FnOnce(&mut App, &Context)>> = None;
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let r = modal("dlg", ctx).show(ctx, |ui| {
            ui.set_max_height(ctx.content_rect().height() - 60.0);
            match &mut d {
                Dlg::Message { title, text } => {
                    ui.set_width(480.0_f32.min(ctx.content_rect().width() - 60.0));
                    ui.heading(&*title);
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.add(Label::new(&*text).wrap().selectable(true)));
                    if ok_only(ui) || enter {
                        keep = false;
                    }
                }
                Dlg::Text { title, rows } => {
                    ui.set_width(560.0_f32.min(ctx.content_rect().width() - 60.0));
                    ui.heading(&*title);
                    ui.add_space(4.0);
                    ScrollArea::both().max_height((ctx.content_rect().height() - 180.0).max(120.0)).show(ui, |ui| {
                        Grid::new("props").num_columns(2).striped(true).spacing([18.0, 5.0]).show(ui, |ui| {
                            for (k, v) in rows.iter() {
                                ui.label(k);
                                let mono = k.starts_with("SHA") || k.starts_with("CRC") || k.starts_with("XXH") || k.starts_with("BLAKE") || title.starts_with("SHA");
                                ui.add(Label::new(if mono { RichText::new(v).monospace().size(12.0) } else { RichText::new(v) }).selectable(true));
                                ui.end_row();
                            }
                        });
                    });
                    ui.add_space(8.0);
                    let (c, x) = buttons(ui, "Copy", "Close");
                    if c {
                        ctx.copy_text(rows.iter().map(|r| format!("{}\t{}", r.0, r.1)).collect::<Vec<_>>().join("\n"));
                    }
                    if x || enter {
                        keep = false;
                    }
                }
                Dlg::About => {
                    ui.set_width(420.0);
                    ui.heading(format!("r7z {}", env!("CARGO_PKG_VERSION")));
                    ui.label("A file archiver written in Rust, after 7-Zip by Igor Pavlov.");
                    ui.label("Not made or endorsed by the 7-Zip project.");
                    ui.add_space(4.0);
                    ui.label("GNU LGPL 2.1 or later. The RAR decoder follows the unRAR licence: it may not be used to make a RAR compressor.");
                    if ok_only(ui) || enter {
                        keep = false;
                    }
                }
                Dlg::Delete(v) => {
                    ui.set_width(400.0);
                    ui.heading(if v.len() == 1 { "Delete this item?".to_string() } else { format!("Delete {} items?", v.len()) });
                    ui.add_space(4.0);
                    for n in v.iter().take(6) {
                        ui.add(Label::new(&*n).truncate());
                    }
                    if v.len() > 6 {
                        ui.label(format!("and {} more", v.len() - 6));
                    }
                    ui.add_space(4.0);
                    ui.label(if self.levels.is_empty() { "Deleted files go to the recycle bin." } else { "This cannot be undone: the archive is rewritten without it." });
                    let (y, n) = buttons(ui, "Delete", "Cancel");
                    if y || enter {
                        act = Some(Box::new(|a, c| a.delete(c)));
                        keep = false;
                    } else if n {
                        keep = false;
                    }
                }
                Dlg::Launch(k, n) => {
                    ui.set_width(420.0);
                    ui.heading("Run this program?");
                    ui.add_space(4.0);
                    ui.label(format!("{n} can run code on this computer. Open it only if you trust where the archive came from."));
                    let (y, no) = buttons(ui, "Run it", "Cancel");
                    if y {
                        let k = *k;
                        act = Some(Box::new(move |a, c| a.view_item(c, k)));
                        keep = false;
                    } else if no {
                        keep = false;
                    }
                }
                Dlg::Name { old, text, fresh } => {
                    ui.set_width(380.0);
                    ui.heading(if old.is_some() { "Rename" } else { "New folder" });
                    let r = ui.add(TextEdit::singleline(text).desired_width(f32::INFINITY));
                    if std::mem::take(fresh) {
                        r.request_focus();
                    }
                    let (y, n) = buttons(ui, "OK", "Cancel");
                    if y || enter {
                        let (o, t) = (old.take(), text.clone());
                        act = Some(Box::new(move |a, c| match o {
                            Some(r) => a.rename(c, &r, &t),
                            None => {
                                if !t.trim().is_empty() && !t.contains(['/', '\\']) {
                                    if let Err(e) = std::fs::create_dir(a.dir.join(t.trim())) {
                                        a.status = e.to_string();
                                    }
                                    a.reload();
                                }
                            }
                        }));
                        keep = false;
                    } else if n {
                        keep = false;
                    }
                }
                Dlg::Extract(x) => {
                    ui.set_width(480.0_f32.min(ctx.content_rect().width() - 60.0));
                    ui.heading("Extract");
                    ui.add_space(4.0);
                    ui.label("To folder");
                    path_row(ui, &mut x.out, |p| rfd::FileDialog::new().set_directory(p).pick_folder());
                    ui.add_space(6.0);
                    Grid::new("ex").num_columns(2).spacing([14.0, 7.0]).show(ui, |ui| {
                        ui.label("Folders");
                        ComboBox::from_id_salt("p").width(230.0).selected_text(if x.paths { "Keep folder structure" } else { "Put all files in one folder" }).show_ui(ui, |ui| {
                            ui.selectable_value(&mut x.paths, true, "Keep folder structure");
                            ui.selectable_value(&mut x.paths, false, "Put all files in one folder");
                        });
                        ui.end_row();
                        ui.label("Existing files");
                        let ov = [(Overwrite::Ask, "Ask"), (Overwrite::Always, "Replace"), (Overwrite::Skip, "Skip"), (Overwrite::Rename, "Rename the new file"), (Overwrite::RenameOld, "Rename the old file")];
                        ComboBox::from_id_salt("o").width(230.0).selected_text(ov.iter().find(|v| v.0 == x.overwrite).unwrap().1).show_ui(ui, |ui| {
                            for (v, t) in ov {
                                ui.selectable_value(&mut x.overwrite, v, t);
                            }
                        });
                        ui.end_row();
                    });
                    if cfg!(windows) {
                        ui.checkbox(&mut x.zone, "Mark files as downloaded if the archive was");
                    }
                    let (y, n) = buttons(ui, "Extract", "Cancel");
                    if (y || enter) && !x.out.trim().is_empty() {
                        let (out, paths, ov, zone, from) = (PathBuf::from(x.out.trim()), x.paths, x.overwrite, x.zone, x.from.clone());
                        act = Some(Box::new(move |a, c| match from {
                            What::Files(f) => {
                                let many = f.len() > 1;
                                // Several archives each get a folder below the chosen one.
                                if many {
                                    a.run(c, "Extracting", move |ctl| {
                                        for p in &f {
                                            let o = ExtractOpts { out: out.join(ops::own_folder(p).file_name().unwrap_or_default()), paths, overwrite: ov, symlinks: true, mtime: true, zone_id: None, strip: String::new() };
                                            match ops::extract_file(p, o, zone, ctl) {
                                                Err(Error::Cancelled) => return Err(Error::Cancelled),
                                                Err(e) => ctl.log(format!("{}: {e}", p.display())),
                                                _ => {}
                                            }
                                        }
                                        Ok(Outcome::Say(format!("{} archives extracted", f.len())))
                                    });
                                    a.after = Some(Box::new(|a, _| a.reload()));
                                } else {
                                    a.extract_files(c, f, Some(out), paths, ov, zone);
                                }
                            }
                            What::Items(w, strip) => {
                                let Some(l) = a.levels.last() else { return };
                                let (arc, pw) = (l.o.arc.clone(), l.o.pw.clone());
                                let zid = if zone { a.levels[0].o.path.as_deref().and_then(ops::zone_of) } else { None };
                                let o = ExtractOpts { out, paths, overwrite: ov, symlinks: true, mtime: true, zone_id: zid, strip };
                                a.run(c, "Extracting", move |ctl| ops::extract(&arc, &pw, &w, o, ctl));
                            }
                        }));
                        keep = false;
                    } else if n {
                        keep = false;
                    }
                }
                Dlg::Add(x) => {
                    ui.set_width(500.0_f32.min(ctx.content_rect().width() - 50.0));
                    ui.heading("Add to archive");
                    ui.add_space(4.0);
                    let old = x.kind;
                    path_row(ui, &mut x.path, |p| rfd::FileDialog::new().set_directory(p.parent().unwrap_or(p)).set_file_name(p.file_name().unwrap_or_default().to_string_lossy()).save_file());
                    ui.add_space(6.0);
                    ScrollArea::vertical().max_height(ctx.content_rect().height() - 210.0).show(ui, |ui| {
                        Grid::new("ad").num_columns(4).spacing([12.0, 7.0]).show(ui, |ui| {
                            ui.label("Format");
                            combo(ui, "k", &mut x.kind, &KINDS.map(|k| k.0));
                            ui.label("Threads");
                            let mx = r7z_core::util::cpus();
                            ui.add(DragValue::new(&mut x.threads).range(1..=mx).suffix(format!(" of {mx}")));
                            ui.end_row();
                            let lv = !matches!(KINDS[x.kind].0, "tar" | "wim");
                            ui.label("Level");
                            ui.add_enabled_ui(lv, |ui| combo(ui, "l", &mut x.level, &LEVELS.map(|l| l.1)));
                            ui.label("Method");
                            let m = methods(x.kind);
                            x.method = x.method.min(m.len().saturating_sub(1));
                            ui.add_enabled_ui(!m.is_empty() && x.level > 0, |ui| combo(ui, "m", &mut x.method, if m.is_empty() { &["-"] } else { m }));
                            ui.end_row();
                            let mt = m.get(x.method).copied().unwrap_or("");
                            ui.label(if mt == "PPMd" { "Memory" } else { "Dictionary" });
                            let dn: Vec<String> = DICTS.iter().map(|d| if *d == 0 { "By level".into() } else { human(1 << d) }).collect();
                            let dn: Vec<&str> = dn.iter().map(|s| &**s).collect();
                            ui.add_enabled_ui(matches!(mt, "LZMA2" | "LZMA" | "PPMd"), |ui| combo(ui, "d", &mut x.dict, &dn));
                            ui.label("Solid block");
                            ui.add_enabled_ui(x.kind == 0, |ui| combo(ui, "s", &mut x.solid, &["By level", "Off", "16 MB", "256 MB", "Everything"]));
                            ui.end_row();
                            ui.label("Update");
                            combo(ui, "u", &mut x.mode, &["Add and replace", "Update older", "Freshen existing", "Synchronise"]);
                            ui.label("Volume size");
                            ui.add_enabled(x.kind == 0 || x.kind == 1, TextEdit::singleline(&mut x.volume).hint_text("for example 100m").desired_width(120.0));
                            ui.end_row();
                        });
                        ui.add_space(6.0);
                        ui.add_enabled_ui(x.kind < 2, |ui| {
                            Grid::new("pw").num_columns(2).spacing([12.0, 7.0]).show(ui, |ui| {
                                ui.label("Password");
                                ui.add(TextEdit::singleline(&mut x.pw).password(!x.show).desired_width(260.0));
                                ui.end_row();
                                if !x.show {
                                    ui.label("Repeat it");
                                    ui.add(TextEdit::singleline(&mut x.pw2).password(true).desired_width(260.0));
                                    ui.end_row();
                                }
                            });
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut x.show, "Show");
                                if x.kind == 0 {
                                    ui.checkbox(&mut x.names, "Hide file names too");
                                } else {
                                    ui.checkbox(&mut x.zipcrypto, "Old ZipCrypto (weak, for Explorer)");
                                }
                            });
                        });
                        ui.add_enabled(x.kind == 0 && x.volume.is_empty() && ops::stub().is_some(), Checkbox::new(&mut x.sfx, "Self-extracting program"));
                        ui.checkbox(&mut x.delete, "Move the files to the recycle bin afterwards");
                        if ops::one_file(KINDS[x.kind].0) && (x.files.len() > 1 || x.files.iter().any(|f| f.is_dir())) {
                            ui.label("Several files are packed into a tar first.");
                        }
                    });
                    if x.kind != old || x.sfx != x.path.ends_with(".exe") && cfg!(windows) {
                        x.path = with_ext(&x.path, x);
                    }
                    let bad = if x.kind < 2 && !x.show && x.pw != x.pw2 {
                        "The passwords differ"
                    } else if !x.volume.trim().is_empty() && size_of(&x.volume).map_or(true, |v| v < 1 << 16) {
                        "The volume size needs a number and a unit, at least 64k"
                    } else if x.path.trim().is_empty() {
                        "Give the archive a name"
                    } else {
                        ""
                    };
                    ui.colored_label(ui.visuals().error_fg_color, bad);
                    let (y, n) = buttons(ui, "Create", "Cancel");
                    if (y || enter) && bad.is_empty() {
                        act = Some(Box::new(|_, _| {}));
                        keep = false;
                    } else if n {
                        keep = false;
                    }
                }
            }
        });
        if esc || r.should_close() && !matches!(d, Dlg::Add(_)) {
            keep = false;
            act = None;
        }
        if keep {
            self.dlg = Some(d);
            return;
        }
        match (act, d) {
            (Some(_), Dlg::Add(x)) => self.start_add(ctx, &x),
            (Some(f), _) => f(self, ctx),
            (None, _) if self.one_shot => ctx.send_viewport_cmd(ViewportCommand::Close),
            _ => {}
        }
    }

    // ------------------------------------------------------ main window
    fn menu(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let inside = !self.levels.is_empty();
        let any = !self.sel.is_empty();
        let one = self.sel.len() == 1;
        let w = self.writable();
        MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.add(Button::new("Open").shortcut_text("Enter")).clicked() {
                    if let Some(i) = self.cursor {
                        self.activate(&ctx, i);
                    }
                }
                ui.separator();
                if ui.add_enabled(one && (!inside || w), Button::new("Rename...").shortcut_text("F2")).clicked() {
                    self.ask_rename();
                }
                if ui.add_enabled(any && (!inside || w), Button::new("Delete...").shortcut_text("Del")).clicked() {
                    self.action(&ctx, Ic::Delete);
                }
                if ui.add_enabled(!inside, Button::new("New folder...").shortcut_text("F7")).clicked() {
                    self.dlg = Some(Dlg::Name { old: None, text: String::new(), fresh: true });
                }
                ui.separator();
                if ui.add_enabled(any && !inside, Button::new("Checksums")).clicked() {
                    let f = self.picked_paths();
                    self.run(&ctx, "Checksums", move |c| ops::hash(&f, c));
                }
                if ui.button("Properties").clicked() {
                    self.info();
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                if ui.add(Button::new("Select all").shortcut_text("Ctrl+A")).clicked() {
                    self.sel = (0..self.rows.len()).collect();
                }
                if ui.button("Select none").clicked() {
                    self.sel.clear();
                }
                if ui.button("Invert selection").clicked() {
                    self.sel = (0..self.rows.len()).filter(|i| !self.sel.contains(i)).collect();
                }
            });
            ui.menu_button("View", |ui| {
                if ui.checkbox(&mut self.hidden, "Hidden files").clicked() {
                    self.reload();
                }
                if ui.add(Button::new("Refresh").shortcut_text("F5")).clicked() {
                    self.reload();
                }
                ui.separator();
                let mut t = ctx.options(|o| o.theme_preference);
                for (v, n) in [(ThemePreference::System, "Follow the system"), (ThemePreference::Light, "Light"), (ThemePreference::Dark, "Dark")] {
                    if ui.radio_value(&mut t, v, n).clicked() {
                        ctx.set_theme(v);
                    }
                }
            });
            ui.menu_button("Tools", |ui| {
                if ui.button("Benchmark").clicked() {
                    self.run(&ctx, "Benchmark", ops::bench);
                }
                if cfg!(windows) {
                    let on = shell::registered();
                    let mut v = on;
                    if ui.checkbox(&mut v, "Explorer right-click menu").clicked() {
                        let r = if on { shell::unregister() } else { shell::register() };
                        self.status = match r {
                            Ok(()) if on => "Removed from the right-click menu".into(),
                            Ok(()) => "Added to the right-click menu (Windows 11: under Show more options)".into(),
                            Err(e) => e.to_string(),
                        };
                    }
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("About").clicked() {
                    self.dlg = Some(Dlg::About);
                }
            });
        });
    }
    fn ask_rename(&mut self) {
        let Some(i) = self.sel.first().copied().filter(|_| self.sel.len() == 1) else { return };
        let r = &self.rows[i];
        let r = Row { name: r.name.clone(), path: r.path.clone(), method: String::new(), ..*r };
        self.dlg = Some(Dlg::Name { text: r.name.clone(), old: Some(r), fresh: true });
    }
    fn toolbar(&mut self, ui: &mut Ui) {
        let inside = !self.levels.is_empty();
        let any = !self.sel.is_empty();
        let w = self.writable();
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (i, n, on) in [
                (Ic::Add, "Add", if inside { w } else { any }),
                (Ic::Extract, "Extract", inside || any),
                (Ic::Test, "Test", inside || any),
                (Ic::Copy, "Copy", !inside && any),
                (Ic::Move, "Move", !inside && any),
                (Ic::Delete, "Delete", any && (!inside || w)),
                (Ic::Info, "Info", inside || any),
            ] {
                let (r, resp) = ui.allocate_exact_size(vec2(62.0, 52.0), if on { Sense::click() } else { Sense::hover() });
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, on, n));
                let v = ui.style().interact(&resp);
                if on && (resp.hovered() || resp.has_focus()) {
                    ui.painter().rect_filled(r, 5.0, v.weak_bg_fill);
                }
                let dark = ui.visuals().dark_mode;
                icons::paint(ui.painter(), Rect::from_center_size(r.center() - vec2(0.0, 8.0), Vec2::splat(24.0)), i, on, dark);
                let c = if on { ui.visuals().text_color() } else { ui.visuals().weak_text_color().gamma_multiply(0.6) };
                ui.painter().text(r.center_bottom() - vec2(0.0, 5.0), Align2::CENTER_BOTTOM, n, FontId::proportional(12.5), c);
                if resp.clicked() {
                    self.action(&ctx, i);
                }
            }
        });
    }
    fn address(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            let (r, resp) = ui.allocate_exact_size(vec2(26.0, 24.0), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Up one level"));
            if resp.hovered() {
                ui.painter().rect_filled(r, 4.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            icons::paint(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(18.0)), Ic::Up, true, ui.visuals().dark_mode);
            if resp.on_hover_text("Up one level (Backspace)").clicked() {
                self.up();
            }
            let fw = 170.0;
            let a = ui.add(TextEdit::singleline(&mut self.addr).desired_width((ui.available_width() - fw - 16.0).max(80.0)));
            if a.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.go_address(&ctx);
            }
            let f = ui.add(TextEdit::singleline(&mut self.filter).hint_text("Filter by name").desired_width(fw));
            if f.changed() {
                self.reload();
                self.sel.clear();
            }
        });
    }
    fn list(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let inside = !self.levels.is_empty();
        let dark = ui.visuals().dark_mode;
        let mut sort = self.sort;
        let mut open = None;
        let mut menu: Option<Ic> = None;
        let mut rename = false;
        let mods = ui.input(|i| i.modifiers);
        let wide = ui.available_width();
        let mut t = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .auto_shrink(false)
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial((wide - if inside { 460.0 } else { 370.0 }).max(180.0)).at_least(120.0).clip(true))
            .column(Column::initial(100.0).at_least(60.0));
        if inside {
            t = t.column(Column::initial(100.0).at_least(60.0));
        }
        t = t.column(Column::initial(145.0).at_least(80.0).clip(true)).column(Column::remainder().at_least(60.0).clip(true));
        if std::mem::take(&mut self.scroll) {
            t = t.scroll_to_row(self.cursor.unwrap_or(0), None);
        }
        let mut cols = vec![(Col::Name, "Name"), (Col::Size, "Size")];
        if inside {
            cols.push((Col::Packed, "Packed"));
        }
        cols.push((Col::Time, "Modified"));
        cols.push((Col::Kind, if inside { "Method" } else { "Type" }));
        t.header(24.0, |mut h| {
            for (c, n) in &cols {
                let (_, r) = h.col(|ui| {
                    let right = matches!(c, Col::Size | Col::Packed);
                    ui.with_layout(if right { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) }, |ui| {
                        if *c == Col::Time {
                            ui.add_space(8.0);
                        }
                        ui.add(Label::new(RichText::new(*n).strong()).sense(Sense::empty()));
                        if sort.0 == *c {
                            let (q, _) = ui.allocate_exact_size(vec2(8.0, 8.0), Sense::empty());
                            let y = if sort.1 { -2.0 } else { 2.0 };
                            let m = q.center();
                            ui.painter().add(Shape::line(vec![m + vec2(-3.5, -y), m + vec2(0.0, y), m + vec2(3.5, -y)], Stroke::new(1.4, ui.visuals().text_color())));
                        }
                    });
                });
                if r.clicked() {
                    sort = (*c, if sort.0 == *c { !sort.1 } else { true });
                }
            }
        })
        .body(|b| {
            b.rows(23.0, self.rows.len(), |mut row| {
                let i = row.index();
                let r = &self.rows[i];
                row.set_selected(self.sel.contains(&i));
                row.col(|ui| {
                    let (q, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::empty());
                    icons::file(ui.painter(), q, r.dir, is_arc(&r.name), dark);
                    ui.add(Label::new(&*r7z_core::util::printable(&r.name)).truncate().sense(Sense::empty()));
                });
                let num = |ui: &mut Ui, v: Option<u64>| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(Label::new(v.map_or(String::new(), group)).sense(Sense::empty())));
                };
                row.col(|ui| num(ui, r.size));
                if inside {
                    row.col(|ui| num(ui, r.packed));
                }
                row.col(|ui| {
                    ui.add_space(8.0);
                    ui.add(Label::new(r.mtime.map_or(String::new(), fmt_time)).truncate().sense(Sense::empty()));
                });
                row.col(|ui| {
                    ui.add(Label::new(r.kind()).truncate().sense(Sense::empty()));
                });
                let resp = row.response();
                if resp.clicked() {
                    self.focus = true;
                    self.cursor = Some(i);
                    if mods.shift {
                        let (a, b) = (self.anchor.min(i), self.anchor.max(i));
                        if !mods.command {
                            self.sel.clear();
                        }
                        self.sel.extend(a..=b);
                    } else {
                        self.anchor = i;
                        if mods.command {
                            if !self.sel.remove(&i) {
                                self.sel.insert(i);
                            }
                        } else {
                            self.sel = BTreeSet::from([i]);
                        }
                    }
                }
                if resp.double_clicked() {
                    open = Some(i);
                }
                if resp.secondary_clicked() && !self.sel.contains(&i) {
                    self.sel = BTreeSet::from([i]);
                    self.cursor = Some(i);
                    self.anchor = i;
                }
                resp.context_menu(|ui| {
                    if ui.button("Open").clicked() {
                        open = Some(i);
                    }
                    ui.separator();
                    for (ic, n, on) in [(Ic::Extract, "Extract...", true), (Ic::Test, "Test", true), (Ic::Add, "Add to archive...", !inside), (Ic::Delete, "Delete...", true), (Ic::Info, "Properties", true)] {
                        if on && ui.button(n).clicked() {
                            menu = Some(ic);
                        }
                    }
                    if ui.button("Rename...").clicked() {
                        rename = true;
                    }
                });
            });
        });
        if self.rows.is_empty() {
            ui.painter().text(ui.max_rect().center(), Align2::CENTER_CENTER, if self.filter.is_empty() { "This folder is empty" } else { "Nothing matches the filter" }, FontId::proportional(14.0), ui.visuals().weak_text_color());
        }
        if sort != self.sort {
            self.sort = sort;
            self.reload();
        }
        if let Some(m) = menu {
            self.action(&ctx, m);
        }
        if rename && (!inside || self.writable()) {
            self.ask_rename();
        }
        if let Some(i) = open {
            self.activate(&ctx, i);
        }
    }
    fn keys(&mut self, ctx: &Context) {
        if self.dlg.is_some() || self.job.is_some() || ctx.memory(|m| m.focused().is_some()) || ctx.any_popup_open() {
            return;
        }
        let n = self.rows.len();
        let page = 20;
        let (mut mv, mut shift) = (None, false);
        let mut act = None;
        ctx.input(|i| {
            shift = i.modifiers.shift;
            let c = self.cursor.map_or(-1, |c| c as i64);
            for (k, v) in [(Key::ArrowDown, c + 1), (Key::ArrowUp, c - 1), (Key::PageDown, c + page), (Key::PageUp, c - page), (Key::Home, 0), (Key::End, n as i64 - 1)] {
                if i.key_pressed(k) {
                    mv = Some(v.clamp(0, n.max(1) as i64 - 1) as usize);
                }
            }
            for k in [Key::Enter, Key::Backspace, Key::Delete, Key::F2, Key::F5, Key::F7] {
                if i.key_pressed(k) {
                    act = Some(k);
                }
            }
            if i.modifiers.command && i.key_pressed(Key::A) {
                act = Some(Key::A);
            }
        });
        if let Some(m) = mv.filter(|_| n > 0) {
            self.cursor = Some(m);
            if shift {
                self.sel = (self.anchor.min(m)..=self.anchor.max(m)).collect();
            } else {
                self.anchor = m;
                self.sel = BTreeSet::from([m]);
            }
            self.scroll = true;
        }
        match act {
            Some(Key::Enter) => {
                if let Some(i) = self.cursor {
                    self.activate(ctx, i);
                }
            }
            Some(Key::Backspace) => self.up(),
            Some(Key::Delete) => self.action(ctx, Ic::Delete),
            Some(Key::F2) if self.levels.is_empty() || self.writable() => self.ask_rename(),
            Some(Key::F5) => self.reload(),
            Some(Key::F7) if self.levels.is_empty() => self.dlg = Some(Dlg::Name { old: None, text: String::new(), fresh: true }),
            Some(Key::A) => self.sel = (0..n).collect(),
            _ => {}
        }
    }
}
impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        if self.one_shot {
            CentralPanel::default().show(ui, |_| {});
            self.dialogs(&ctx);
            self.job_ui(&ctx);
            return;
        }
        self.keys(&ctx);
        let drop: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !drop.is_empty() && self.job.is_none() && self.dlg.is_none() {
            if !self.levels.is_empty() {
                self.add_inside(&ctx, drop);
            } else if drop.len() == 1 && drop[0].is_file() && is_arc(&drop[0].to_string_lossy()) {
                self.dir = drop[0].parent().map(|p| p.to_path_buf()).unwrap_or_default();
                self.goto();
                self.open_disk(&ctx, drop[0].clone());
            } else {
                self.dlg = Some(add_dlg(drop, 0));
            }
        }
        Panel::top("top").show(ui, |ui| {
            self.menu(ui);
            self.toolbar(ui);
            ui.add_space(2.0);
            self.address(ui);
            ui.add_space(4.0);
        });
        Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                let p = self.picked();
                let size: u64 = if p.is_empty() { self.rows.iter().filter_map(|r| r.size).sum() } else { p.iter().filter_map(|r| r.size).sum() };
                ui.label(if p.is_empty() { if self.rows.len() == 1 { "1 item".into() } else { format!("{} items", self.rows.len()) } } else { format!("{} of {} selected", p.len(), self.rows.len()) });
                ui.separator();
                ui.label(format!("{} bytes", group(size)));
                if let Some(l) = self.levels.last() {
                    ui.separator();
                    ui.label(l.o.kind);
                }
                if !self.status.is_empty() {
                    ui.separator();
                    ui.add(Label::new(&self.status).truncate());
                }
            });
        });
        CentralPanel::default().show(ui, |ui| self.list(ui));
        self.dialogs(&ctx);
        self.job_ui(&ctx);
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let p = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop")));
            let r = ctx.content_rect();
            p.rect_filled(r, 0.0, Color32::from_black_alpha(120));
            p.text(r.center(), Align2::CENTER_CENTER, if self.levels.is_empty() { "Drop to open or compress" } else { "Drop to add to this archive" }, FontId::proportional(20.0), Color32::WHITE);
        }
    }
}

// --------------------------------------------------------------- helpers

impl Row {
    fn kind(&self) -> String {
        if self.idx.is_some() && !self.dir {
            return if self.enc { format!("{} (encrypted)", self.method) } else { self.method.clone() };
        }
        if self.dir {
            return "Folder".into();
        }
        self.name.rsplit_once('.').map_or("File".into(), |x| x.1.to_uppercase())
    }
}
fn norm(p: &str) -> String {
    p.split('/').filter(|c| !c.is_empty() && *c != ".").collect::<Vec<_>>().join("/")
}
fn under(p: &str, top: &str) -> bool {
    p == top || p.strip_prefix(top).map_or(false, |r| r.starts_with('/'))
}
fn select(e: &[Entry], tops: &[String]) -> Vec<usize> {
    let set: std::collections::HashSet<&str> = tops.iter().map(|s| &**s).collect();
    (0..e.len())
        .filter(|i| {
            let p = norm(&e[*i].path);
            set.contains(&*p) || p.match_indices('/').any(|(k, _)| set.contains(&p[..k]))
        })
        .collect()
}
fn arc_rows(e: &[Entry], sub: &str) -> Vec<Row> {
    let mut rows: Vec<Row> = vec![];
    let mut dirs: HashMap<String, usize> = HashMap::new();
    for (i, x) in e.iter().enumerate() {
        let p = norm(&x.path);
        let rel = if sub.is_empty() { &*p } else { match p.strip_prefix(sub).and_then(|r| r.strip_prefix('/')) { Some(r) => r, None => continue } };
        if rel.is_empty() {
            continue;
        }
        let (top, deep) = rel.split_once('/').map_or((rel, false), |x| (x.0, true));
        let dir = deep || x.is_dir;
        if dir {
            let k = *dirs.entry(top.to_string()).or_insert_with(|| {
                rows.push(Row { name: top.into(), dir: true, size: Some(0), packed: Some(0), mtime: None, method: String::new(), enc: false, path: if sub.is_empty() { top.into() } else { format!("{sub}/{top}") }, idx: None });
                rows.len() - 1
            });
            let r = &mut rows[k];
            // Sizes come from the archive and may be nonsense.
            r.size = Some(r.size.unwrap_or(0).saturating_add(x.size.unwrap_or(0)));
            r.packed = Some(r.packed.unwrap_or(0).saturating_add(x.packed.unwrap_or(0)));
            if !deep {
                r.mtime = x.mtime;
                r.idx = Some(i);
            }
            continue;
        }
        rows.push(Row { name: top.into(), dir: false, size: x.size, packed: x.packed, mtime: x.mtime, method: x.method.clone(), enc: x.encrypted, path: p.clone(), idx: Some(i) });
    }
    rows
}
/// 'file9' before 'file10', ignoring case.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().flat_map(char::to_lowercase).peekable(), b.chars().flat_map(char::to_lowercase).peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut p = String::new();
                while let Some(c) = x.next_if(char::is_ascii_digit) {
                    p.push(c);
                }
                let mut q = String::new();
                while let Some(c) = y.next_if(char::is_ascii_digit) {
                    q.push(c);
                }
                let (p, q) = (p.trim_start_matches('0'), q.trim_start_matches('0'));
                let o = p.len().cmp(&q.len()).then(p.cmp(q));
                if o.is_ne() {
                    return o;
                }
            }
            (c, d) => {
                if c != d || c.is_none() {
                    return c.cmp(&d).then(a.cmp(b));
                }
                x.next();
                y.next();
            }
        }
    }
}
fn is_hidden(n: &str, m: Option<&std::fs::Metadata>) -> bool {
    #[cfg(windows)]
    if let Some(m) = m {
        use std::os::windows::fs::MetadataExt;
        return m.file_attributes() & 6 != 0;
    }
    let _ = m;
    !cfg!(windows) && n.starts_with('.')
}
fn is_arc(n: &str) -> bool {
    n.rsplit_once('.').map_or(false, |x| shell::EXTS.contains(&&*x.1.to_ascii_lowercase()))
}
fn runs_code(n: &str) -> bool {
    const X: &[&str] = &[
        "exe", "com", "scr", "bat", "cmd", "pif", "msi", "msp", "mst", "js", "jse", "vbs", "vbe", "wsf", "wsh", "ps1", "psm1", "hta", "lnk", "url", "reg", "jar", "cpl", "msc", "inf", "chm", "hlp", "gadget", "application", "appref-ms", "scf", "sh", "py", "pyw", "desktop", "appimage", "run", "xll", "docm", "xlsm", "pptm", "iso", "img",
        "library-ms", "search-ms", "settingcontent-ms", "website", "diagcab", "one", "svg", "html", "htm", "command", "app",
    ];
    let n = n.trim_end_matches([' ', '.']);
    n.rsplit_once('.').map_or(false, |x| X.contains(&&*x.1.to_ascii_lowercase()))
}
fn size_of(s: &str) -> Option<u64> {
    let s = s.trim().to_ascii_lowercase();
    let k = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let n: u64 = s[..k].parse().ok()?;
    n.checked_mul(match s[k..].trim() {
        "" | "b" => 1,
        "k" | "kb" => 1 << 10,
        "m" | "mb" => 1 << 20,
        "g" | "gb" => 1 << 30,
        _ => return None,
    })
}
fn span(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s < 60 { format!("{s} s") } else if s < 3600 { format!("{}:{:02} min", s / 60, s % 60) } else { format!("{}:{:02} h", s / 3600, s / 60 % 60) }
}
fn buttons(ui: &mut Ui, yes: &str, no: &str) -> (bool, bool) {
    ui.add_space(8.0);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
        let n = ui.add_sized([82.0, 26.0], Button::new(no)).clicked();
        let f = ui.visuals().selection.bg_fill;
        let c = ui.visuals().selection.stroke.color;
        (ui.add_sized([82.0, 26.0], Button::new(RichText::new(yes).color(c)).fill(f)).clicked(), n)
    })
    .inner
}
fn modal(id: &'static str, ctx: &Context) -> Modal {
    Modal::new(Id::unique(id)).frame(Frame::window(&ctx.global_style()).inner_margin(16).corner_radius(8))
}
fn ok_only(ui: &mut Ui) -> bool {
    ui.add_space(8.0);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| ui.add_sized([82.0, 26.0], Button::new("OK")).clicked()).inner
}
fn path_row(ui: &mut Ui, s: &mut String, pick: impl FnOnce(&Path) -> Option<PathBuf>) {
    ui.horizontal(|ui| {
        ui.add(TextEdit::singleline(s).desired_width(ui.available_width() - 90.0));
        if ui.button("Browse...").clicked() {
            if let Some(p) = pick(Path::new(&s.clone())) {
                *s = p.display().to_string();
            }
        }
    });
}
fn combo(ui: &mut Ui, id: &str, v: &mut usize, names: &[&str]) {
    ComboBox::from_id_salt(id).width(130.0).selected_text(names[(*v).min(names.len() - 1)]).show_ui(ui, |ui| {
        for (i, n) in names.iter().enumerate() {
            ui.selectable_value(v, i, *n);
        }
    });
}
fn extract_dlg(from: What, dir: &Path, files: &[PathBuf]) -> Dlg {
    let out = match files {
        [f] => std::path::absolute(ops::own_folder(f)).unwrap_or_default(),
        _ => dir.to_path_buf(),
    };
    Dlg::Extract(ExtractDlg { out: out.display().to_string(), paths: true, overwrite: Overwrite::Ask, zone: true, from })
}
fn add_dlg(files: Vec<PathBuf>, kind: usize) -> Dlg {
    let f = std::path::absolute(&files[0]).unwrap_or_else(|_| files[0].clone());
    let dir = f.parent().unwrap_or(Path::new(""));
    // One item gives its name to the archive, several the folder's.
    let base = if files.len() == 1 { if f.is_dir() { f.file_name() } else { f.file_stem() } } else { dir.file_name() };
    let base = base.unwrap_or("archive".as_ref()).to_string_lossy().into_owned();
    let mut d = AddDlg {
        path: dir.join(format!("{base}.x")).display().to_string(),
        kind,
        level: 3,
        method: 0,
        dict: 0,
        solid: 0,
        threads: r7z_core::util::cpus(),
        volume: String::new(),
        sfx: false,
        pw: String::new(),
        pw2: String::new(),
        show: false,
        names: false,
        zipcrypto: false,
        mode: 0,
        delete: false,
        files,
    };
    d.path = with_ext(&d.path, &d);
    Dlg::Add(Box::new(d))
}
fn with_ext(p: &str, d: &AddDlg) -> String {
    let stem = p.rsplit_once('.').filter(|x| !x.1.contains(['/', '\\'])).map_or(p, |x| x.0);
    let stem = stem.strip_suffix(".tar").unwrap_or(stem);
    if d.sfx && d.kind == 0 && cfg!(windows) {
        return format!("{stem}.exe");
    }
    let many = d.files.len() > 1 || d.files.iter().any(|f| f.is_dir());
    // gzip and friends keep the original name: notes.txt.gz
    let one = ops::one_file(KINDS[d.kind].0) && !many;
    let stem = if one { Path::new(stem).with_file_name(d.files[0].file_name().unwrap_or_default()).display().to_string() } else { stem.to_string() };
    format!("{stem}{}.{}", if ops::one_file(KINDS[d.kind].0) && many { ".tar" } else { "" }, KINDS[d.kind].1)
}
fn transfer(f: &[PathBuf], to: &Path, mv: bool, c: &Ctl) -> r7z_core::Result<Outcome> {
    fn copy(a: &Path, b: &Path, c: &Ctl) -> r7z_core::Result<()> {
        c.step(0)?;
        c.file(&a.display().to_string());
        if std::fs::symlink_metadata(a)?.is_dir() {
            std::fs::create_dir(b)?;
            for e in std::fs::read_dir(a)?.flatten() {
                copy(&e.path(), &b.join(e.file_name()), c)?;
            }
        } else {
            c.step(std::fs::copy(a, b)?)?;
        }
        Ok(())
    }
    for p in f {
        let d = to.join(p.file_name().unwrap_or_default());
        if d.exists() {
            c.log(format!("{} already exists", d.display()));
            continue;
        }
        if d.starts_with(p) {
            c.log(format!("{} cannot go into itself", p.display()));
            continue;
        }
        let r = if mv && std::fs::rename(p, &d).is_ok() {
            Ok(())
        } else {
            // Another drive: copy, then remove the original.
            copy(p, &d, c).and_then(|_| if mv { Ok(if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }?) } else { Ok(()) })
        };
        match r {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => c.log(format!("{}: {e}", p.display())),
            _ => {}
        }
    }
    Ok(Outcome::Done)
}
