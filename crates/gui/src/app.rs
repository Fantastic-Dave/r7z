//! The window: folder and archive browsing, dialogs, job progress.
use crate::icons::{self, Ic};
use crate::look;
use crate::jobs::*;
use crate::ops::{self, group, human, AddOpts};
use crate::{news, shell, sys, types};
mod news_ui;
mod settings;
mod view;
use settings::{Prefs, Settings};
#[cfg(not(target_os = "android"))]
pub use view::window_size;
use eframe::egui::*;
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
    Method,
}
/// Where a tab has been.
#[derive(Clone, PartialEq, Default)]
struct Place {
    /// Empty for the start page.
    dir: PathBuf,
    arc: Option<PathBuf>,
    /// The folder in each of the archives open inside one another.
    subs: Vec<String>,
}
/// All that belongs to one tab. The active one's is in `App` itself.
#[derive(Default)]
struct Tab {
    dir: PathBuf,
    levels: Vec<Level>,
    rows: Vec<Row>,
    sel: BTreeSet<usize>,
    cursor: Option<usize>,
    anchor: usize,
    addr: String,
    filter: String,
    status: String,
    here: Place,
    back: Vec<Place>,
    fwd: Vec<Place>,
}
/// What Copy and Cut put aside.
enum Clip {
    Files(Vec<PathBuf>, bool),
    /// Out of an archive: pasting extracts.
    Items { arc: SharedArc, pw: std::sync::Arc<PwCell>, items: Vec<usize>, strip: String, from: Option<PathBuf> },
}
struct ExtractDlg {
    /// How wide the dialog is; 0 at first.
    wide: f32,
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
    /// How wide the dialog is; 0 at first.
    wide: f32,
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
    /// Leave out the name of the chosen folder.
    inner: bool,
    mount: String,
    /// Of a disc: its name, and the files in it that start a computer.
    disc: [String; 3],
    /// Recovery data, in percent.
    spare: u32,
    files: Vec<PathBuf>,
}
/// What the Compress window can make.
struct Kind {
    label: &'static str,
    kind: &'static str,
    ext: &'static str,
    set: &'static [(&'static str, &'static str)],
}
impl Kind {
    fn game(&self) -> bool {
        r7z_core::fmt::is_game(self.kind)
    }
    /// Whether the level means anything.
    fn packs(&self) -> bool {
        !matches!(self.kind, "tar" | "Par2" | "Ar" | "Cpio" | "Asar" | "Mar" | "UUencode" | "yEnc" | "Base64" | "Z" | "ROMFS" | "FAT" | "VHD" | "VHDX" | "VDI" | "VMDK" | "Parallels" | "Sparse" | "Ecm" | "Sarc" | "Narc" | "U8" | "Nsp" | "Pbp" | "TotalWar" | "Mix" | "Big" | "Meg" | "Iso" | "Xiso" | "Wux" | "Pak" | "Wad" | "Grp" | "GtaImg" | "Pck" | "Vpk" | "RenPy" | "RpgMaker" | "Cyberpunk" | "UnityWebData") && self.set != [("ver", "100")]
    }
}
const fn k(label: &'static str, ext: &'static str) -> Kind {
    Kind { label, kind: label, ext, set: &[] }
}
const fn g(label: &'static str, kind: &'static str, ext: &'static str, set: &'static [(&'static str, &'static str)]) -> Kind {
    Kind { label, kind, ext, set }
}
/// Where a new group starts in the list below.
const GROUPS: [(usize, &str); 4] = [(16, "Other archives"), (35, "Disc images"), (44, "Disks and file systems"), (58, "For games")];
const KINDS: &[Kind] = &[
    k("7z", "7z"),
    k("zip", "zip"),
    k("tar", "tar"),
    k("gzip", "gz"),
    k("bzip2", "bz2"),
    k("xz", "xz"),
    k("zstd", "zst"),
    k("lz4", "lz4"),
    k("brotli", "br"),
    k("lzip", "lz"),
    k("lz5", "lz5"),
    k("lizard", "liz"),
    k("wim", "wim"),
    k("bzip3", "bz3"),
    k("snappy", "sz"),
    g("Recovery data (par2)", "Par2", "par2", &[]),
    g("Cabinet (cab)", "Cab", "cab", &[]),
    g("Cabinet, quick (cab, MSZip)", "Cab", "cab", &[("kind", "mszip")]),
    g("LHA (lzh)", "Lzh", "lzh", &[]),
    g("ARJ (arj)", "Arj", "arj", &[]),
    g("ZOO (zoo)", "Zoo", "zoo", &[]),
    g("ALZip (alz)", "Alz", "alz", &[]),
    g("ALZip (egg)", "Egg", "egg", &[]),
    g("cpio", "Cpio", "cpio", &[]),
    g("ar, Debian package (deb)", "Ar", "a", &[]),
    g("xar", "Xar", "xar", &[]),
    g("Electron app (asar)", "Asar", "asar", &[]),
    g("Mozilla update (mar)", "Mar", "mar", &[]),
    g("compress (Z)", "Z", "Z", &[]),
    g("lzop (lzo)", "lzop", "lzo", &[]),
    g("PPMd (pmd)", "Ppmd", "pmd", &[]),
    g("compress.exe (SZDD)", "MsLZ", "ex_", &[]),
    g("Text for mail (uue)", "UUencode", "uue", &[]),
    g("Text for Usenet (yEnc)", "yEnc", "yenc", &[]),
    g("Text (Base64)", "Base64", "b64", &[]),
    g("ISO disc image", "Iso", "iso", &[]),
    g("Xbox disc (iso)", "Xiso", "iso", &[]),
    g("PSP, PS2 (cso)", "Cso", "cso", &[]),
    g("PSP, PS2 (zso)", "Cso", "zso", &[("kind", "zso")]),
    g("PSP (dax)", "Dax", "dax", &[]),
    g("GameCube, Wii (gcz)", "Gcz", "gcz", &[]),
    g("Wii U (wux)", "Wux", "wux", &[]),
    g("Compressed ISO (isz)", "Isz", "isz", &[]),
    g("CD without error correction (ecm)", "Ecm", "ecm", &[]),
    g("Hyper-V, Windows (vhdx)", "VHDX", "vhdx", &[]),
    g("Virtual PC, Windows (vhd)", "VHD", "vhd", &[]),
    g("Virtual PC, fixed size (vhd)", "VHD", "vhd", &[("kind", "fixed")]),
    g("VirtualBox (vdi)", "VDI", "vdi", &[]),
    g("VMware (vmdk)", "VMDK", "vmdk", &[]),
    g("QEMU (qcow2)", "QCOW", "qcow2", &[]),
    g("Parallels (hdd)", "Parallels", "hdd", &[]),
    g("Apple (dmg)", "Dmg", "dmg", &[]),
    g("Android (simg)", "Sparse", "simg", &[]),
    g("FAT disk (img)", "FAT", "img", &[]),
    g("SquashFS", "SquashFS", "squashfs", &[]),
    g("SquashFS with Zstandard", "SquashFS", "squashfs", &[("kind", "zstd")]),
    g("CramFS", "CramFS", "cramfs", &[]),
    g("ROMFS", "ROMFS", "romfs", &[]),
    g("Skyrim Special Edition (bsa)", "Bsa", "bsa", &[("ver", "105")]),
    g("Skyrim, Fallout 3, New Vegas (bsa)", "Bsa", "bsa", &[("ver", "104")]),
    g("Oblivion (bsa)", "Bsa", "bsa", &[("ver", "103")]),
    g("Morrowind (bsa)", "Bsa", "bsa", &[("ver", "100")]),
    g("Fallout 4, 76 (ba2)", "Ba2", "ba2", &[("ver", "1"), ("kind", "gnrl")]),
    g("Fallout 4, 76 textures (ba2)", "Ba2", "ba2", &[("ver", "1"), ("kind", "dx10")]),
    g("Starfield (ba2)", "Ba2", "ba2", &[("ver", "2"), ("kind", "gnrl")]),
    g("Starfield textures (ba2)", "Ba2", "ba2", &[("ver", "3"), ("kind", "dx10")]),
    g("Fallout 1 (dat)", "Fallout", "dat", &[("ver", "1")]),
    g("Fallout 2 (dat)", "Fallout", "dat", &[("ver", "2")]),
    g("Unreal 4.26 to 5 (pak)", "UnrealPak", "pak", &[("ver", "11")]),
    g("Unreal 4.25 (pak)", "UnrealPak", "pak", &[("ver", "9")]),
    g("Unreal 4.22 to 4.24 (pak)", "UnrealPak", "pak", &[("ver", "8")]),
    g("Unreal 4.16 to 4.19 (pak)", "UnrealPak", "pak", &[("ver", "4")]),
    g("Unreal 4.3 to 4.15 (pak)", "UnrealPak", "pak", &[("ver", "3")]),
    g("GTA V (rpf)", "Rpf", "rpf", &[("ver", "7")]),
    g("GTA IV (rpf)", "Rpf", "rpf", &[("ver", "2")]),
    g("GTA IV (img)", "Rpf", "img", &[("ver", "img3")]),
    g("Red Dead Redemption (rpf)", "Rpf", "rpf", &[("ver", "6")]),
    g("Max Payne 3 (rpf)", "Rpf", "rpf", &[("ver", "4")]),
    g("GTA San Andreas (img)", "GtaImg", "img", &[]),
    g("Baldur's Gate 3 (pak)", "Larian", "pak", &[("ver", "18")]),
    g("Divinity Original Sin 2 (pak)", "Larian", "pak", &[("ver", "13")]),
    g("Cyberpunk 2077 (archive)", "Cyberpunk", "archive", &[]),
    g("The Witcher 3 (bundle)", "Witcher", "bundle", &[]),
    g("RE Engine (pak)", "REEngine", "pak", &[]),
    g("Source engine (vpk)", "Vpk", "vpk", &[("ver", "1")]),
    g("Source engine, version 2 (vpk)", "Vpk", "vpk", &[("ver", "2")]),
    g("Godot 4 (pck)", "Pck", "pck", &[("ver", "2")]),
    g("Godot 3 (pck)", "Pck", "pck", &[("ver", "1")]),
    g("Warcraft III, Diablo II, StarCraft (mpq)", "Mpq", "mpq", &[("ver", "1")]),
    g("World of Warcraft (mpq)", "Mpq", "mpq", &[("ver", "2")]),
    g("Quake, Half-Life (pak)", "Pak", "pak", &[]),
    g("Doom (wad)", "Wad", "wad", &[("ver", "PWAD")]),
    g("Half-Life textures (wad)", "Wad", "wad", &[("ver", "WAD3")]),
    g("Duke Nukem 3D (grp)", "Grp", "grp", &[]),
    g("Ren'Py (rpa)", "RenPy", "rpa", &[("ver", "3.0")]),
    g("RPG Maker VX Ace (rgss3a)", "RpgMaker", "rgss3a", &[("ver", "3")]),
    g("RPG Maker VX (rgss2a)", "RpgMaker", "rgss2a", &[("ver", "1")]),
    g("RPG Maker XP (rgssad)", "RpgMaker", "rgssad", &[("ver", "1")]),
    g("Tiberian Sun, Red Alert 2 (mix)", "Mix", "mix", &[("ver", "ts")]),
    g("Red Alert (mix)", "Mix", "mix", &[("ver", "ra")]),
    g("Command & Conquer 1 (mix)", "Mix", "mix", &[("ver", "td")]),
    g("C&C Renegade (mix)", "Mix", "mix", &[("ver", "renegade")]),
    g("C&C Generals (big)", "Big", "big", &[("ver", "F")]),
    g("C&C 3, Red Alert 3 (big)", "Big", "big", &[("ver", "4")]),
    g("C&C Remastered (meg)", "Meg", "meg", &[("ver", "3")]),
    g("Star Wars: Empire at War (meg)", "Meg", "meg", &[("ver", "1")]),
    g("Total War: Warhammer II, III (pack)", "TotalWar", "pack", &[("ver", "5")]),
    g("Total War: Rome II to Warhammer (pack)", "TotalWar", "pack", &[("ver", "4")]),
    g("Total War: Shogun 2 (pack)", "TotalWar", "pack", &[("ver", "3")]),
    g("Total War: Empire, Napoleon (pack)", "TotalWar", "pack", &[("ver", "0")]),
    g("Dark Souls 2 to Elden Ring (bnd)", "FromSoft", "bnd", &[("ver", "4")]),
    g("Demon's Souls, Dark Souls (bnd)", "FromSoft", "bnd", &[("ver", "3")]),
    g("FromSoftware, one file (dcx)", "Dcx", "dcx", &[]),
    g("The Sims 4 (package)", "Dbpf", "package", &[("ver", "2.1")]),
    g("The Sims 3 (package)", "Dbpf", "package", &[("ver", "2.0")]),
    g("The Sims 2 (package)", "Dbpf", "package", &[("ver", "1.1")]),
    g("SimCity 4 (dat)", "Dbpf", "dat", &[("ver", "1.0")]),
    g("League of Legends (wad)", "Riot", "wad.client", &[]),
    g("Minecraft region (mca)", "Minecraft", "mca", &[]),
    g("CRI, many Japanese games (cpk)", "Cpk", "cpk", &[]),
    g("Kirikiri visual novels (xp3)", "Xp3", "xp3", &[]),
    g("PlayStation 3, 4 (psarc)", "Psarc", "psarc", &[]),
    g("PSP package (pbp)", "Pbp", "pbp", &[]),
    g("Nintendo Switch (sarc)", "Sarc", "sarc", &[("kind", "little")]),
    g("Nintendo Wii U (sarc)", "Sarc", "sarc", &[("kind", "big")]),
    g("Nintendo Switch package (nsp)", "Nsp", "nsp", &[]),
    g("Nintendo Wii (arc)", "U8", "arc", &[]),
    g("Nintendo DS (narc)", "Narc", "narc", &[]),
    g("Nintendo, one file (szs)", "Yaz0", "szs", &[]),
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
    Delete(Vec<String>),
    Launch(usize, String),
    About,
    Types(settings::Types),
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
    here: Place,
    back: Vec<Place>,
    fwd: Vec<Place>,
    /// Going back or forward, which history does not record.
    hold: bool,
    tabs: Vec<Tab>,
    tab: usize,
    /// A name being typed: its row, the text, and whether it has just begun.
    naming: Option<(usize, String, bool)>,
    clip: Option<(Clip, u32)>,
    /// The address is being typed rather than shown as buttons.
    typing: Option<bool>,
    find: bool,
    look: view::Look,
    settings: Option<Settings>,
    /// The search box is open, on phones.
    seek: bool,
    allowed: bool,
    news: news_ui::News,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, verb: &str, files: Vec<PathBuf>) -> App {
        let ctx = &cc.egui_ctx;
        look::setup(ctx);
        sys::round(cc);
        let look = view::Look::load();
        ctx.set_theme(look.theme);
        if let Some(d) = sys::dark() {
            ctx.options_mut(|o| o.fallback_theme = if d { Theme::Dark } else { Theme::Light });
        }
        ctx.set_zoom_factor(look.set.zoom as f32 / 100.0);
        let mut a = App {
            dir: PathBuf::new(),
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
            hidden: look.hidden,
            here: Place::default(),
            back: vec![],
            fwd: vec![],
            hold: false,
            tabs: vec![Tab::default()],
            tab: 0,
            naming: None,
            clip: None,
            typing: None,
            find: false,
            look,
            settings: None,
            seek: false,
            allowed: false,
            news: Default::default(),
        };
        let first = files.first().and_then(|f| std::path::absolute(f).ok());
        if matches!(verb, "" | "--open" | "--updated") {
            if verb == "--updated" {
                a.status = format!("r7z was updated to {}", news::NOW);
            }
            a.news.start(ctx, &mut a.look.set);
            if let Some(f) = first {
                if f.is_dir() {
                    a.dir = f;
                } else {
                    a.dir = f.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                    a.open_disk(ctx, f);
                }
            } else {
                a.dir = match a.look.set.start {
                    1 => Some(a.look.set.last.clone()).filter(|d| d.is_dir()),
                    2 => sys::known(1),
                    _ => None,
                }
                .unwrap_or_default();
            }
        } else if let Some(f) = first {
            a.dir = f.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            a.one_shot = true;
            ALONE.store(true, std::sync::atomic::Ordering::Relaxed);
            a.verb(ctx, verb, files);
        }
        a.reload();
        a.here = a.place();
        a
    }
    fn verb(&mut self, ctx: &Context, verb: &str, files: Vec<PathBuf>) {
        match verb {
            "--extract" => self.dlg = Some(extract_dlg(What::Files(files.clone()), &self.dir, &files, &self.look.set)),
            "--extract-here" => self.extract_files(ctx, files, None, true, self.look.set.overwrite(), self.look.set.zone),
            "--extract-to" => self.extract_files(ctx, files, Some(PathBuf::new()), true, self.look.set.overwrite(), self.look.set.zone),
            "--test" => self.test_files(ctx, files),
            "--add" => self.dlg = Some(add_dlg(files, self.look.set.kind, &self.look.set)),
            "--add-7z" | "--add-zip" => {
                let Some(Dlg::Add(d)) = Some(add_dlg(files, (verb == "--add-zip") as usize, &self.look.set)) else { return };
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
        self.naming = None;
        if let Some(l) = self.levels.last() {
            self.rows = arc_rows(&l.o.entries, &l.sub);
            let base: Vec<String> = self.levels.iter().map(|l| if l.sub.is_empty() { l.o.title.clone() } else { format!("{}/{}", l.o.title, l.sub) }).collect();
            self.addr = self.dir.join(base.join("/")).display().to_string();
        } else if self.at_home() {
            self.addr.clear();
            self.look.refresh();
        } else {
            self.addr = self.dir.display().to_string();
            self.look.set.last = self.dir.clone();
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
                Col::Kind => ext(&a.name).cmp(&ext(&b.name)),
                Col::Method => a.method.cmp(&b.method),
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
        self.typing = None;
        let now = self.place();
        if now != self.here {
            let old = std::mem::replace(&mut self.here, now);
            if !self.hold {
                self.back.push(old);
                self.fwd.clear();
            }
        }
    }
    fn at_home(&self) -> bool {
        self.levels.is_empty() && self.dir.as_os_str().is_empty()
    }
    fn place(&self) -> Place {
        Place { dir: self.dir.clone(), arc: self.levels.first().and_then(|l| l.o.path.clone()), subs: self.levels.iter().map(|l| l.sub.clone()).collect() }
    }
    /// One step back or forward.
    fn travel(&mut self, ctx: &Context, back: bool) {
        if self.job.is_some() {
            return;
        }
        let Some(p) = (if back { self.back.pop() } else { self.fwd.pop() }) else { return };
        let now = self.here.clone();
        if back { self.fwd.push(now) } else { self.back.push(now) }
        self.hold = true;
        let same = p.arc.is_some() && self.levels.first().is_some_and(|l| l.o.path == p.arc);
        self.dir = p.dir.clone();
        if same && p.subs.len() <= self.levels.len() {
            self.levels.truncate(p.subs.len());
            for (l, s) in self.levels.iter_mut().zip(&p.subs) {
                l.sub = s.clone();
            }
            self.goto();
        } else {
            self.levels.clear();
            self.goto();
            if let Some(a) = p.arc {
                self.open_disk(ctx, a);
                let sub = p.subs.into_iter().next().unwrap_or_default();
                self.after = Some(Box::new(move |a, _| {
                    if let (Some(l), false) = (a.levels.first_mut(), sub.is_empty()) {
                        l.sub = sub;
                        a.goto();
                    }
                }));
            }
        }
        self.hold = self.job.is_some();
    }
    fn swap_tab(&mut self, t: &mut Tab) {
        use std::mem::swap;
        swap(&mut self.dir, &mut t.dir);
        swap(&mut self.levels, &mut t.levels);
        swap(&mut self.rows, &mut t.rows);
        swap(&mut self.sel, &mut t.sel);
        swap(&mut self.cursor, &mut t.cursor);
        swap(&mut self.anchor, &mut t.anchor);
        swap(&mut self.addr, &mut t.addr);
        swap(&mut self.filter, &mut t.filter);
        swap(&mut self.status, &mut t.status);
        swap(&mut self.here, &mut t.here);
        swap(&mut self.back, &mut t.back);
        swap(&mut self.fwd, &mut t.fwd);
    }
    fn show_tab(&mut self, i: usize) {
        if self.job.is_some() || i >= self.tabs.len() || i == self.tab {
            return;
        }
        let mut t = Tab::default();
        self.swap_tab(&mut t);
        self.tabs[self.tab] = t;
        let mut t = std::mem::take(&mut self.tabs[i]);
        self.swap_tab(&mut t);
        self.tab = i;
        self.typing = None;
        // The folder may have changed meanwhile.
        self.reload();
    }
    fn new_tab(&mut self, dir: PathBuf) {
        if self.job.is_none() {
            self.tabs.push(Tab { here: Place { dir: dir.clone(), ..Default::default() }, dir, ..Default::default() });
            self.show_tab(self.tabs.len() - 1);
        }
    }
    fn close_tab(&mut self, ctx: &Context, i: usize) {
        if self.job.is_some() {
            return;
        }
        if self.tabs.len() == 1 {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        if i == self.tab {
            self.show_tab(if i + 1 < self.tabs.len() { i + 1 } else { i - 1 });
        }
        self.tabs.remove(i);
        if self.tab > i {
            self.tab -= 1;
        }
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
            if self.at_home() {
                return;
            }
            from = self.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            // Above a drive lies the start page.
            self.dir = self.dir.parent().map(|p| p.to_path_buf()).unwrap_or_default();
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
        if p.as_os_str().is_empty() || self.addr.trim().eq_ignore_ascii_case("home") {
            self.levels.clear();
            self.dir = PathBuf::new();
            self.goto();
            return;
        }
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
        self.levels.len() == 1 && self.levels[0].o.path.is_some() && ops::writable(self.levels[0].o.kind)
    }
    fn action(&mut self, ctx: &Context, i: Ic) {
        let inside = !self.levels.is_empty();
        match i {
            Ic::Add if inside => {
                if let Some(f) = sys::pick_files("Add files to the archive") {
                    self.add_inside(ctx, f);
                }
            }
            Ic::Add => {
                let f = self.picked_paths();
                if f.is_empty() {
                    self.status = "Select the files to add first".into();
                } else {
                    self.dlg = Some(add_dlg(f, self.look.set.kind, &self.look.set));
                }
            }
            Ic::Extract if inside => {
                let l = self.levels.last().unwrap();
                let name = ops::own_folder(Path::new(&self.levels[0].o.title)).to_string_lossy().into_owned();
                let whole = self.sel.is_empty() && l.sub.is_empty();
                let out = if whole { self.dir.join(name) } else { self.dir.clone() };
                self.dlg = Some(extract_dlg(What::Items(self.items(), l.sub.clone()), &out, &[], &self.look.set));
            }
            Ic::Extract => {
                let f: Vec<PathBuf> = self.picked().iter().filter(|r| !r.dir).map(|r| PathBuf::from(&r.path)).collect();
                if f.is_empty() {
                    self.status = "Select an archive first".into();
                } else {
                    self.dlg = Some(extract_dlg(What::Files(f.clone()), &self.dir, &f, &self.look.set));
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
            Ic::CopyTo | Ic::MoveTo if !inside => {
                let f = self.picked_paths();
                if f.is_empty() {
                    return;
                }
                let mv = i == Ic::MoveTo;
                if let Some(d) = sys::pick_folder(if mv { "Move to" } else { "Copy to" }, &self.dir) {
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
            Ic::Copy | Ic::Cut => self.copy(i == Ic::Cut),
            Ic::Paste => self.paste(ctx),
            Ic::Rename => self.ask_rename(),
            Ic::Info => self.info(),
            Ic::Up => self.up(),
            _ => {}
        }
    }
    fn copy(&mut self, cut: bool) {
        if self.sel.is_empty() {
            return;
        }
        let n = self.sel.len();
        let c = if let Some(l) = self.levels.last() {
            if cut {
                return;
            }
            sys::clip_clear();
            Clip::Items { arc: l.o.arc.clone(), pw: l.o.pw.clone(), items: self.items(), strip: l.sub.clone(), from: self.levels[0].o.path.clone() }
        } else {
            let f = self.picked_paths();
            sys::copy_files(&f, cut);
            Clip::Files(f, cut)
        };
        let inside = matches!(c, Clip::Items { .. });
        self.status = format!("{n} item{} {}", if n == 1 { "" } else { "s" }, if inside { "copied: paste into a folder to extract" } else if cut { "cut" } else { "copied" });
        self.clip = Some((c, sys::clip_count()));
    }
    /// Whether something else has been copied since.
    fn own_clip(&self) -> bool {
        self.clip.as_ref().is_some_and(|c| c.1 == sys::clip_count())
    }
    fn can_paste(&self) -> bool {
        !self.at_home() && (self.levels.is_empty() || self.writable()) && (self.own_clip() || sys::has_files())
    }
    fn paste(&mut self, ctx: &Context) {
        if !self.can_paste() {
            return;
        }
        let (files, cut) = match self.clip.as_ref().filter(|_| self.own_clip()) {
            Some((Clip::Files(f, cut), _)) => (f.clone(), *cut),
            Some((Clip::Items { arc, pw, items, strip, from }, _)) => {
                if !self.levels.is_empty() {
                    self.status = "Paste into a folder to extract these files".into();
                    return;
                }
                let (arc, pw, items) = (arc.clone(), pw.clone(), items.clone());
                let o = ExtractOpts { out: self.dir.clone(), paths: true, overwrite: Overwrite::Ask, symlinks: true, mtime: true, zone_id: from.as_deref().and_then(ops::zone_of), strip: strip.clone() };
                self.run(ctx, "Extracting", move |c| ops::extract(&arc, &pw, &items, o, c));
                self.after = Some(Box::new(|a, _| a.reload()));
                return;
            }
            None => match sys::pasted() {
                Some(v) => v,
                None => return,
            },
        };
        if !self.levels.is_empty() {
            self.add_inside(ctx, files);
            return;
        }
        let d = self.dir.clone();
        self.run(ctx, if cut { "Moving" } else { "Copying" }, move |c| transfer(&files, &d, cut, c));
        self.after = Some(Box::new(move |a, _| {
            if cut {
                a.clip = None;
                sys::clip_clear();
            }
            a.reload();
        }));
    }
    fn new_folder(&mut self) {
        if !self.levels.is_empty() || self.at_home() {
            return;
        }
        let name = (1..).map(|i| if i == 1 { "New folder".to_string() } else { format!("New folder ({i})") }).find(|n| !self.dir.join(n).exists()).unwrap();
        if let Err(e) = std::fs::create_dir(self.dir.join(&name)) {
            self.status = e.to_string();
            return;
        }
        self.filter.clear();
        self.reload();
        if let Some(i) = self.rows.iter().position(|r| r.name == name) {
            self.sel = BTreeSet::from([i]);
            self.cursor = Some(i);
            self.scroll = true;
            self.ask_rename();
        }
    }
    fn info(&mut self) {
        let rows = self.facts();
        if !rows.is_empty() {
            self.dlg = Some(Dlg::Text { title: "Properties".into(), rows });
        }
    }
    fn facts(&self) -> Vec<(String, String)> {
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
        rows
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
        // The folder to show afterwards, if that is wanted.
        let one = f.len() == 1;
        let first = f.first().and_then(|p| match &to {
            None => p.parent().map(|d| d.to_path_buf()),
            Some(d) if d.as_os_str().is_empty() => Some(ops::own_folder(p)),
            Some(d) => Some(d.clone()),
        });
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
        let show = (self.look.set.show && !self.one_shot || self.look.set.show && one).then_some(first).flatten();
        self.after = Some(Box::new(move |a, _| {
            a.reload();
            if let Some(d) = show {
                let _ = sys::launch(d);
            }
        }));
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
            a.hold = true;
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
                    if let Err(e) = sys::trash(p) {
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
        let r = &Row { name: r.name.clone(), path: r.path.clone(), method: String::new(), ..*r };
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
        let k = &KINDS[d.kind];
        w.extra = k.set.iter().map(|x| (x.0.into(), x.1.into())).collect();
        if k.kind == "UnrealPak" {
            if !d.mount.trim().is_empty() {
                w.extra.push(("mount".into(), d.mount.trim().into()));
            }
            if !d.pw.trim().is_empty() {
                w.password = Some(d.pw.trim().into());
            }
        }
        if k.kind == "Iso" {
            for (n, v) in ["label", "boot", "efi"].iter().zip(&d.disc) {
                if !v.trim().is_empty() {
                    w.extra.push((n.to_string(), v.trim().into()));
                }
            }
        }
        if k.kind == "Par2" {
            w.extra.push(("red".into(), format!("{}%", d.spare)));
        }
        let o = AddOpts { path: PathBuf::from(&d.path), kind: k.kind.into(), inner: d.inner && k.game(), files: d.files.clone(), w, volume: size_of(&d.volume).unwrap_or(0), sfx: d.sfx && d.kind == 0, mode: d.mode, delete: d.delete };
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
                        if let Some(p) = &o.path {
                            self.look.opened(p);
                        }
                        self.levels.push(Level { o, sub: String::new() });
                        self.goto();
                        if let Some((a, pw)) = next {
                            self.job = Some(Job::spawn(ctx, "Opening", true, move |c| Ok(Outcome::Opened(ops::open_nested(&a, &pw, 0, c)?))));
                        }
                    }
                    Outcome::Table(t, rows) => self.dlg = Some(Dlg::Text { title: t, rows }),
                    Outcome::Update(p) => match news::install(&p) {
                        Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
                        Err(e) => self.dlg = Some(Dlg::Message { title: "The update did not start".into(), text: e.to_string() }),
                    },
                    Outcome::Launch(p) => {
                        if let Err(e) = sys::launch(&p) {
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
    fn settle(&mut self) {
        if self.job.is_none() {
            self.hold = false;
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
        let r = modal("job", ctx).show(ctx, |ui| {
            match ask {
                Some(Ask::Password(tx)) => {
                    let hint = r7z_core::fmt::keys::HINT.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    fit(ui, 340.0, 480.0, hint.as_deref().map(|h| text_width(ui, h)));
                    ui.heading(if hint.is_some() { "Key needed" } else { "Password needed" });
                    ui.add_space(6.0);
                    if let Some(h) = &hint {
                        ui.add(Label::new(h).wrap());
                        ui.add_space(6.0);
                        // Paths are easier to check in the open.
                        j.show_pw |= j.input.is_empty();
                    }
                    let r = ui.add(edit(&mut j.input).password(!j.show_pw).desired_width(f32::INFINITY).hint_text("Password"));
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
                    let d = |v: (Option<u64>, Option<u64>)| format!("{} bytes, {}", v.0.map_or("?".into(), group), v.1.map_or("no date".into(), fmt_time));
                    let name = path.display().to_string();
                    fit(ui, 370.0, 560.0, [text_width(ui, &name), text_width(ui, "Already there") + 16.0 + text_width(ui, &d(old)).max(text_width(ui, &d(new)))]);
                    ui.heading("Replace this file?");
                    ui.add_space(4.0);
                    ui.add(Label::new(name).wrap());
                    ui.add_space(4.0);
                    Grid::new("ov").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                        ui.label("Already there");
                        ui.label(d(old));
                        ui.end_row();
                        ui.label("New one");
                        ui.label(d(new));
                        ui.end_row();
                    });
                    ui.add_space(8.0);
                    let mut a = None;
                    let w = (ui.available_width() - 16.0) / 3.0;
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for line in [[("Replace", Answer::Yes), ("Skip", Answer::No), ("Keep both", Answer::Rename)], [("Replace all", Answer::YesAll), ("Skip all", Answer::NoAll), ("Stop", Answer::Quit)]] {
                        ui.horizontal(|ui| {
                            for (t, v) in line {
                                if ui.add_sized([w, 32.0], Button::new(t)).clicked() {
                                    a = Some(v);
                                }
                            }
                        });
                    }
                    match a {
                        Some(a) => {
                            let _ = reply.send(a);
                        }
                        None => s.ask = Some(Ask::Overwrite { path, new, old, reply }),
                    }
                }
                None => {
                    // One width throughout: the texts change all the time.
                    fit(ui, 460.0, 460.0, []);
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
                    ui.horizontal_wrapped(|ui| {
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
                        if ui.add_enabled_ui(!s.cancel, |ui| ui.add_sized([112.0, 32.0], Button::new(if s.cancel { "Stopping" } else { "Cancel" })).clicked()).inner {
                            s.cancel = true;
                            s.paused = false;
                        }
                        if ui.add_sized([112.0, 32.0], Button::new(if s.paused { "Continue" } else { "Pause" })).clicked() {
                            s.paused = !s.paused;
                        }
                    });
                }
            }
        });
        shrink(ctx, r.response.rect);
    }

    // ---------------------------------------------------------- dialogs
    fn dialogs(&mut self, ctx: &Context) {
        let Some(mut d) = self.dlg.take() else { return };
        let mut keep = true;
        let mut act: Option<Box<dyn FnOnce(&mut App, &Context)>> = None;
        let esc = ctx.input(|i| i.key_pressed(Key::Escape));
        let enter = ctx.input(|i| i.key_pressed(Key::Enter));
        let r = modal("dlg", ctx).show(ctx, |ui| {
            ui.set_max_height(room(ctx).y);
            match &mut d {
                Dlg::Message { title, text } => {
                    fit(ui, 280.0, 520.0, [heading_width(ui, title), text_width(ui, text)]);
                    ui.heading(&*title);
                    ui.add_space(4.0);
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.add(Label::new(&*text).wrap().selectable(true)));
                    if ok_only(ui) || enter {
                        keep = false;
                    }
                }
                Dlg::Text { title, rows } => {
                    let mono = |k: &str| ["SHA", "CRC", "XXH", "BLAKE"].iter().any(|h| k.starts_with(h)) || title.starts_with("SHA");
                    let value = |k: &str, v: &str| if mono(k) { RichText::new(v).monospace().size(12.0) } else { RichText::new(v) };
                    // Names of files can be on the left, as in lists of checksums.
                    let key = rows.iter().take(500).map(|r| text_width(ui, &r.0)).fold(0.0, f32::max).ceil().min(room(ctx).x * 0.4);
                    let wide = rows.iter().take(500).map(|r| if mono(&r.0) { mono_width(ui, &r.1) } else { text_width(ui, &r.1) }).fold(0.0, f32::max);
                    const GAP: f32 = 20.0;
                    const SIDE: f32 = 8.0;
                    fit(ui, 280.0, 720.0, [heading_width(ui, title), key + GAP + wide + 2.0 * SIDE]);
                    ui.heading(&*title);
                    ui.add_space(6.0);
                    ScrollArea::vertical().max_height((room(ctx).y - 120.0).max(120.0)).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let full = ui.available_width();
                        for (n, (k, v)) in rows.iter().enumerate() {
                            let back = ui.painter().add(Shape::Noop);
                            let r = Frame::NONE.inner_margin(Margin::symmetric(SIDE as i8, 6)).show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = GAP;
                                    ui.allocate_ui_with_layout(vec2(key, 0.0), Layout::top_down(Align::Min), |ui| {
                                        ui.set_width(key);
                                        ui.add(Label::new(k).truncate());
                                    });
                                    ui.add(Label::new(value(k, v)).wrap().selectable(true));
                                });
                            });
                            if n % 2 == 1 {
                                let r = Rect::from_min_size(r.response.rect.min, vec2(full, r.response.rect.height()));
                                ui.painter().set(back, Shape::rect_filled(r, 4.0, ui.visuals().faint_bg_color));
                            }
                        }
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
                    fit(ui, 280.0, 420.0, [420.0]);
                    ui.heading(format!("r7z {}", env!("CARGO_PKG_VERSION")));
                    ui.label("A file archiver written in Rust, after 7-Zip by Igor Pavlov.");
                    ui.label("Not made or endorsed by the 7-Zip project.");
                    ui.add_space(4.0);
                    ui.label("GNU LGPL 2.1 or later. The RAR decoder follows the unRAR licence: it may not be used to make a RAR compressor.");
                    if ok_only(ui) || enter {
                        keep = false;
                    }
                }
                Dlg::Types(t) => {
                    if t.show(ui) {
                        keep = false;
                    }
                }
                Dlg::Delete(v) => {
                    let what = if self.levels.is_empty() { if sys::touch() { "This cannot be undone." } else { "Deleted files go to the recycle bin." } } else { "This cannot be undone: the archive is rewritten without it." };
                    let wide = v.iter().take(6).map(|n| text_width(ui, n)).fold(text_width(ui, what), f32::max);
                    fit(ui, 280.0, 520.0, [wide]);
                    ui.heading(if v.len() == 1 { "Delete this item?".to_string() } else { format!("Delete {} items?", v.len()) });
                    ui.add_space(4.0);
                    for n in v.iter().take(6) {
                        ui.add(Label::new(&*n).truncate());
                    }
                    if v.len() > 6 {
                        ui.label(format!("and {} more", v.len() - 6));
                    }
                    ui.add_space(4.0);
                    ui.label(what);
                    let (y, n) = buttons(ui, "Delete", "Cancel");
                    if y || enter {
                        act = Some(Box::new(|a, c| a.delete(c)));
                        keep = false;
                    } else if n {
                        keep = false;
                    }
                }
                Dlg::Launch(k, n) => {
                    fit(ui, 280.0, 460.0, [460.0]);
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
                Dlg::Extract(x) => {
                    // Made for the folder it starts with, and the same while that is changed.
                    if x.wide == 0.0 {
                        x.wide = text_width(ui, &x.out) + PICK;
                    }
                    fit(ui, 360.0, 600.0, [x.wide]);
                    ui.heading("Extract");
                    ui.add_space(4.0);
                    ui.label("To folder");
                    path_row(ui, &mut x.out, false, |p| sys::pick_folder("Extract to", p));
                    ui.add_space(6.0);
                    Grid::new("ex").num_columns(2).spacing([14.0, 7.0]).show(ui, |ui| {
                        ui.label("Folders");
                        pull("p").width(230.0).selected_text(if x.paths { "Keep folder structure" } else { "Put all files in one folder" }).show_ui(ui, |ui| {
                            ui.selectable_value(&mut x.paths, true, "Keep folder structure");
                            ui.selectable_value(&mut x.paths, false, "Put all files in one folder");
                        });
                        ui.end_row();
                        ui.label("Existing files");
                        let ov = [(Overwrite::Ask, "Ask"), (Overwrite::Always, "Replace"), (Overwrite::Skip, "Skip"), (Overwrite::Rename, "Rename the new file"), (Overwrite::RenameOld, "Rename the old file")];
                        pull("o").width(230.0).selected_text(ov.iter().find(|v| v.0 == x.overwrite).unwrap().1).show_ui(ui, |ui| {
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
                    if x.wide == 0.0 {
                        x.wide = (text_width(ui, &x.path) + PICK).min(600.0);
                    }
                    fit(ui, 380.0, 640.0, [x.wide]);
                    ui.heading("Compress");
                    ui.add_space(4.0);
                    let old = x.kind;
                    path_row(ui, &mut x.path, true, |p| sys::save_file(p));
                    ui.add_space(6.0);
                    ScrollArea::vertical().max_height(room(ctx).y - 150.0).show(ui, |ui| {
                        let g = Grid::new("ad").num_columns(if sys::touch() { 2 } else { 4 }).min_col_width(60.0).spacing([12.0, 7.0]).show(ui, |ui| {
                            // Phones have room for one pair a line.
                            let fold = |ui: &mut Ui| if sys::touch() { ui.end_row() };
                            ui.label("Format");
                            pull("k").width(200.0).height(330.0).selected_text(KINDS[x.kind].label).show_ui(ui, |ui| {
                                for (i, k) in KINDS.iter().enumerate() {
                                    if let Some(g) = GROUPS.iter().find(|g| g.0 == i) {
                                        ui.separator();
                                        ui.weak(g.1);
                                    }
                                    ui.selectable_value(&mut x.kind, i, k.label);
                                }
                            });
                            fold(ui);
                            ui.label("Threads");
                            let mx = r7z_core::util::cpus();
                            ui.add(DragValue::new(&mut x.threads).range(1..=mx).suffix(format!(" of {mx}")));
                            ui.end_row();
                            let game = KINDS[x.kind].game();
                            let lv = KINDS[x.kind].packs();
                            ui.label("Level");
                            ui.add_enabled_ui(lv, |ui| combo(ui, "l", &mut x.level, &LEVELS.map(|l| l.1)));
                            let m = methods(x.kind);
                            x.method = x.method.min(m.len().saturating_sub(1));
                            if game {
                                ui.end_row();
                                ui.label("Update");
                                combo(ui, "u", &mut x.mode, &["Add and replace", "Update older", "Freshen existing", "Synchronise"]);
                                ui.end_row();
                                if KINDS[x.kind].kind == "UnrealPak" {
                                    ui.label("Mount point");
                                    ui.add(edit(&mut x.mount).hint_text("../../../").desired_width(200.0));
                                    ui.end_row();
                                    ui.label("AES key");
                                    ui.add(edit(&mut x.pw).hint_text("only if the game needs one").desired_width(200.0));
                                    ui.end_row();
                                }
                                if KINDS[x.kind].kind == "Iso" {
                                    for (v, (n, h)) in x.disc.iter_mut().zip([("Disc name", "DISC"), ("Boot file", "none, or a path on the disc"), ("UEFI boot file", "none, or a path on the disc")]) {
                                        ui.label(n);
                                        ui.add(edit(v).hint_text(h).desired_width(200.0));
                                        ui.end_row();
                                    }
                                }
                                return;
                            }
                            if KINDS[x.kind].kind == "Par2" {
                                ui.end_row();
                                ui.label("Can repair");
                                ui.add(DragValue::new(&mut x.spare).range(1..=100).suffix("% of the data"));
                                ui.end_row();
                                return;
                            }
                            fold(ui);
                            ui.label("Method");
                            ui.add_enabled_ui(!m.is_empty() && x.level > 0, |ui| combo(ui, "m", &mut x.method, if m.is_empty() { &["-"] } else { m }));
                            ui.end_row();
                            let mt = m.get(x.method).copied().unwrap_or("");
                            ui.label(if mt == "PPMd" { "Memory" } else { "Dictionary" });
                            let dn: Vec<String> = DICTS.iter().map(|d| if *d == 0 { "By level".into() } else { human(1 << d) }).collect();
                            let dn: Vec<&str> = dn.iter().map(|s| &**s).collect();
                            ui.add_enabled_ui(matches!(mt, "LZMA2" | "LZMA" | "PPMd"), |ui| combo(ui, "d", &mut x.dict, &dn));
                            fold(ui);
                            ui.label("Solid block");
                            ui.add_enabled_ui(x.kind == 0, |ui| combo(ui, "s", &mut x.solid, &["By level", "Off", "16 MB", "256 MB", "Everything"]));
                            ui.end_row();
                            ui.label("Update");
                            combo(ui, "u", &mut x.mode, &["Add and replace", "Update older", "Freshen existing", "Synchronise"]);
                            fold(ui);
                            ui.label("Volume size");
                            ui.add_enabled(x.kind == 0 || x.kind == 1, edit(&mut x.volume).hint_text("for example 100m").desired_width(160.0));
                            ui.end_row();
                        });
                        // Some formats have more to set than others. It grows for those, and stays.
                        if g.response.rect.width() > x.wide {
                            x.wide = g.response.rect.width();
                            ui.ctx().request_repaint();
                        }
                        ui.add_space(6.0);
                        if KINDS[x.kind].kind == "Par2" {
                            x.delete = false;
                            ui.weak("Keep this file beside the ones it protects.");
                            return;
                        }
                        if KINDS[x.kind].game() {
                            if x.files.iter().any(|f| f.is_dir()) {
                                ui.checkbox(&mut x.inner, "Only what is in the folder, without the folder itself");
                            }
                            if ops::one_file(KINDS[x.kind].kind) && (x.files.len() > 1 || x.files.iter().any(|f| f.is_dir())) {
                                ui.label("Several files are packed into a tar first.");
                            }
                            ui.checkbox(&mut x.delete, if sys::touch() { "Delete the files afterwards" } else { "Move the files to the recycle bin afterwards" });
                            return;
                        }
                        ui.add_enabled_ui(x.kind < 2, |ui| {
                            Grid::new("pw").num_columns(2).min_col_width(text_width(ui, "Dictionary").max(60.0)).spacing([12.0, 7.0]).show(ui, |ui| {
                                ui.label("Password");
                                ui.add(edit(&mut x.pw).password(!x.show).desired_width(260.0));
                                ui.end_row();
                                if !x.show {
                                    ui.label("Repeat it");
                                    ui.add(edit(&mut x.pw2).password(true).desired_width(260.0));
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
                        if !sys::touch() {
                            ui.add_enabled(x.kind == 0 && x.volume.is_empty() && ops::stub().is_some(), Checkbox::new(&mut x.sfx, "Self-extracting program"));
                        }
                        ui.checkbox(&mut x.delete, if sys::touch() { "Delete the files afterwards" } else { "Move the files to the recycle bin afterwards" });
                        if ops::one_file(KINDS[x.kind].kind) && (x.files.len() > 1 || x.files.iter().any(|f| f.is_dir())) {
                            ui.label("Several files are packed into a tar first.");
                        }
                    });
                    if x.kind != old && { x.pw.clear(); x.pw2.clear(); true } || x.sfx != x.path.ends_with(".exe") && cfg!(windows) {
                        x.path = with_ext(&x.path, x);
                    }
                    let bad = if x.kind < 2 && !x.show && x.pw != x.pw2 {
                        "The passwords differ"
                    } else if !x.volume.trim().is_empty() && size_of(&x.volume).map_or(true, |v| v < 1 << 16) {
                        "The volume size needs a number and a unit, at least 64k"
                    } else if r7z_core::fmt::is_single(KINDS[x.kind].kind) && !ops::one_file(KINDS[x.kind].kind) && (x.files.len() > 1 || x.files.iter().any(|f| f.is_dir())) {
                        "This format holds one file only"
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
        shrink(ctx, r.response.rect);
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

}

// --------------------------------------------------------------- helpers

impl Row {
    fn kind(&self) -> String {
        view::type_of(&self.name, self.dir)
    }
    fn how(&self) -> String {
        if self.enc { format!("{} (encrypted)", self.method) } else { self.method.clone() }
    }
}
fn ext(n: &str) -> String {
    n.rsplit_once('.').map_or(String::new(), |x| x.1.to_lowercase())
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
    // Parts of games whose endings alone say little.
    let l = n.to_ascii_lowercase();
    if matches!(&*l, ".build.info" | ".build.config") || l.contains(".win32.") && (l.ends_with(".index") || l.ends_with(".index2")) || l.len() == 14 && l.ends_with(".idx") && l[..10].bytes().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    n.rsplit_once('.').map_or(false, |x| {
        types::opens(&x.1.to_ascii_lowercase())
    })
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
        let n = ui.add_sized([112.0, 32.0], Button::new(no)).clicked();
        let f = ui.visuals().selection.bg_fill;
        let c = ui.visuals().selection.stroke.color;
        (ui.add_sized([112.0, 32.0], Button::new(RichText::new(yes).color(c)).fill(f)).clicked(), n)
    })
    .inner
}
static ALONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// A dialog over the window, or filling it when there is nothing else to show.
fn modal(id: &'static str, ctx: &Context) -> Modal {
    let mut m = Modal::new(Id::unique(id));
    if sys::touch() {
        // Leaves room for the keyboard.
        m.area = m.area.anchor(Align2::CENTER_TOP, vec2(0.0, sys::insets(ctx)[0] + 24.0));
        return m.frame(Frame::window(&ctx.global_style()).inner_margin(18).corner_radius(12));
    }
    if ALONE.load(std::sync::atomic::Ordering::Relaxed) {
        return m.backdrop_color(Color32::TRANSPARENT).frame(Frame::NONE.fill(ctx.global_style().visuals.window_fill).inner_margin(16));
    }
    m.frame(Frame::window(&ctx.global_style()).inner_margin(24).corner_radius(8))
}
/// What a path's field needs beside the text: its edges and "Browse...".
const PICK: f32 = 124.0;
/// How much room a dialog has, edges not counted.
fn room(ctx: &Context) -> Vec2 {
    if ALONE.load(std::sync::atomic::Ordering::Relaxed) {
        // The window follows the dialog, so the screen is the limit.
        return ctx.input(|i| i.viewport().monitor_size).filter(|m| m.x > 400.0 && m.y > 300.0).unwrap_or(vec2(1024.0, 720.0)) * 0.85;
    }
    ctx.content_rect().size() - vec2(44.0, 60.0)
}
/// Makes a dialog as wide as its widest part, within limits. Phones have no
/// room to spare, so there it takes all.
fn fit(ui: &mut Ui, least: f32, most: f32, parts: impl IntoIterator<Item = f32>) {
    let w = parts.into_iter().fold(least, f32::max).ceil().min(most);
    ui.set_width(if sys::touch() { most } else { w }.min(room(ui.ctx()).x));
}
fn width_as(ui: &Ui, s: &str, f: FontId) -> f32 {
    // Enough to know that a long text takes all there is.
    let s = s.lines().take(200).map(|l| l.chars().take(300).collect::<String>()).collect::<Vec<_>>().join("\n");
    ui.painter().layout_no_wrap(s, f, Color32::WHITE).size().x + 1.0
}
fn text_width(ui: &Ui, s: &str) -> f32 {
    width_as(ui, s, TextStyle::Body.resolve(ui.style()))
}
fn heading_width(ui: &Ui, s: &str) -> f32 {
    width_as(ui, s, TextStyle::Heading.resolve(ui.style()))
}
fn mono_width(ui: &Ui, s: &str) -> f32 {
    width_as(ui, s, FontId::monospace(12.0))
}
/// A window with nothing but a dialog in it gets the dialog's size.
fn shrink(ctx: &Context, r: Rect) {
    if !ALONE.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let (id, size) = (Id::unique("shrink"), r.size().ceil());
    // Once for each size: after that, the window is the person's to change.
    if ctx.data(|d| d.get_temp::<Vec2>(id)) != Some(size) {
        ctx.data_mut(|d| d.insert_temp(id, size));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        ctx.request_repaint();
    }
}
fn ok_only(ui: &mut Ui) -> bool {
    ui.add_space(8.0);
    ui.with_layout(Layout::right_to_left(Align::Min), |ui| ui.add_sized([112.0, 32.0], Button::new("OK")).clicked()).inner
}
fn path_row(ui: &mut Ui, s: &mut String, file: bool, pick: impl FnOnce(&Path) -> Option<PathBuf>) {
    if sys::touch() {
        return view::touch::path_row(ui, s, file);
    }
    let tall = ui.spacing().interact_size.y.max(30.0);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), tall), Layout::right_to_left(Align::Center), |ui| {
        // From the right, so that both reach the edges.
        if ui.add_sized([92.0, tall], Button::new("Browse...")).clicked() {
            if let Some(p) = pick(Path::new(&s.clone())) {
                *s = p.display().to_string();
            }
        }
        ui.add_sized([ui.available_width(), tall], edit(s));
    });
}
fn edit(s: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(s).margin(Margin::symmetric(9, 6)).align(Align2::LEFT_CENTER)
}
fn pull(id: &str) -> ComboBox<'_> {
    ComboBox::from_id_salt(id).icon(|ui, r, _, _| icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(10.0)), Ic::Down, look::of(ui), true))
}
fn combo(ui: &mut Ui, id: &str, v: &mut usize, names: &[&str]) {
    pull(id).width(160.0).selected_text(names[(*v).min(names.len() - 1)]).show_ui(ui, |ui| {
        for (i, n) in names.iter().enumerate() {
            ui.selectable_value(v, i, *n);
        }
    });
}
fn extract_dlg(from: What, dir: &Path, files: &[PathBuf], set: &Prefs) -> Dlg {
    let out = match files {
        [f] if set.own => std::path::absolute(ops::own_folder(f)).unwrap_or_default(),
        _ => dir.to_path_buf(),
    };
    Dlg::Extract(ExtractDlg { wide: 0.0, out: out.display().to_string(), paths: true, overwrite: set.overwrite(), zone: set.zone, from })
}
fn add_dlg(files: Vec<PathBuf>, kind: usize, set: &Prefs) -> Dlg {
    let f = std::path::absolute(&files[0]).unwrap_or_else(|_| files[0].clone());
    let dir = f.parent().unwrap_or(Path::new(""));
    // One item gives its name to the archive, several the folder's.
    let base = if files.len() == 1 { if f.is_dir() { f.file_name() } else { f.file_stem() } } else { dir.file_name() };
    let base = base.unwrap_or("archive".as_ref()).to_string_lossy().into_owned();
    let mut d = AddDlg {
        wide: 0.0,
        path: dir.join(format!("{base}.x")).display().to_string(),
        kind,
        level: set.level,
        method: 0,
        dict: 0,
        solid: 0,
        threads: if set.threads == 0 { r7z_core::util::cpus() } else { set.threads.min(r7z_core::util::cpus()) },
        volume: String::new(),
        sfx: false,
        pw: String::new(),
        pw2: String::new(),
        show: false,
        names: false,
        zipcrypto: false,
        mode: 0,
        delete: false,
        inner: true,
        mount: String::new(),
        disc: Default::default(),
        spare: 10,
        files,
    };
    d.path = with_ext(&d.path, &d);
    Dlg::Add(Box::new(d))
}
fn with_ext(p: &str, d: &AddDlg) -> String {
    let stem = p.rsplit_once('.').filter(|x| !x.1.contains(['/', '\\'])).map_or(p, |x| x.0);
    let stem = stem.strip_suffix(".tar").unwrap_or(stem);
    let stem = stem.strip_suffix(".wad").unwrap_or(stem);
    if d.sfx && d.kind == 0 && cfg!(windows) {
        return format!("{stem}.exe");
    }
    let many = d.files.len() > 1 || d.files.iter().any(|f| f.is_dir());
    // gzip and friends keep the original name: notes.txt.gz
    let one = (ops::one_file(KINDS[d.kind].kind) || KINDS[d.kind].kind == "Par2") && !many;
    let stem = if one { Path::new(stem).with_file_name(d.files[0].file_name().unwrap_or_default()).display().to_string() } else { stem.to_string() };
    format!("{stem}{}.{}", if ops::one_file(KINDS[d.kind].kind) && many { ".tar" } else { "" }, KINDS[d.kind].ext)
}
/// Copies or moves files, asking before anything is replaced.
fn transfer(f: &[PathBuf], to: &Path, mv: bool, c: &Ctl) -> r7z_core::Result<Outcome> {
    use r7z_core::extract::ExtractUi;
    struct T<'a> {
        c: &'a Ctl,
        mv: bool,
        all: Option<bool>,
    }
    impl T<'_> {
        fn go(&mut self, a: &Path, b: &Path) -> r7z_core::Result<()> {
            self.c.step(0)?;
            self.c.file(&a.display().to_string());
            let m = std::fs::symlink_metadata(a)?;
            let mut b = b.to_path_buf();
            let old = std::fs::symlink_metadata(&b).ok();
            if old.is_none() && self.mv && std::fs::rename(a, &b).is_ok() {
                return Ok(());
            }
            if m.is_dir() {
                // Folders of the same name grow together.
                if !old.is_some_and(|o| o.is_dir()) {
                    std::fs::create_dir(&b)?;
                }
                for e in std::fs::read_dir(a)?.flatten() {
                    match self.go(&e.path(), &b.join(e.file_name())) {
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        Err(x) => self.c.log(format!("{}: {x}", e.path().display())),
                        _ => {}
                    }
                }
                if self.mv {
                    // Stays if something in it was skipped.
                    let _ = std::fs::remove_dir(a);
                }
                return Ok(());
            }
            if let Some(o) = old {
                if o.is_dir() {
                    return Err(Error::Msg("a folder has this name".into()));
                }
                let yes = match self.all {
                    Some(y) => y,
                    None => {
                        let mut e = Entry::file(b.display().to_string(), m.len());
                        e.mtime = m.modified().ok().map(from_system);
                        match self.c.clone().overwrite(&b, &e) {
                            Answer::Yes => true,
                            Answer::No => false,
                            Answer::YesAll => *self.all.insert(true),
                            Answer::NoAll => *self.all.insert(false),
                            Answer::Rename => {
                                b = free_name(&b);
                                true
                            }
                            Answer::Quit => return Err(Error::Cancelled),
                        }
                    }
                };
                if !yes {
                    return Ok(());
                }
            }
            self.c.step(std::fs::copy(a, &b)?)?;
            if self.mv {
                std::fs::remove_file(a)?;
            }
            Ok(())
        }
    }
    let mut t = T { c, mv, all: None };
    for p in f {
        let mut d = to.join(p.file_name().unwrap_or_default());
        if d == *p {
            if mv {
                continue;
            }
            d = free_name(&d);
        }
        if d.starts_with(p) {
            c.log(format!("{} cannot go into itself", p.display()));
            continue;
        }
        match t.go(p, &d) {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) => c.log(format!("{}: {e}", p.display())),
            _ => {}
        }
    }
    Ok(Outcome::Done)
}
/// "notes - Copy.txt", the way Explorer does it.
fn free_name(p: &Path) -> PathBuf {
    let s = |x: Option<&std::ffi::OsStr>| x.unwrap_or_default().to_string_lossy().into_owned();
    let (stem, x) = if p.is_dir() || p.extension().is_none() { (s(p.file_name()), String::new()) } else { (s(p.file_stem()), format!(".{}", s(p.extension()))) };
    (1..).map(|i| p.with_file_name(if i == 1 { format!("{stem} - Copy{x}") } else { format!("{stem} - Copy ({i}){x}") })).find(|d| !d.exists()).unwrap()
}
