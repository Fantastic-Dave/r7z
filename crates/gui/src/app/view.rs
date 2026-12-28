//! What the window looks like: tabs, address, commands, folders, files and
//! details, after File Explorer in Windows 11.
use super::*;
use crate::look::{bold, command, flat, font, icon_button, item, meter, of, popup, rule, split, write, Pal};
use crate::sys::{Drive, Pic};
use std::sync::mpsc::{channel, Receiver, Sender};

const ROW: f32 = 30.0;
const CELL: Vec2 = vec2(116.0, 116.0);
const WIDTHS: [f32; 6] = [0.0, 158.0, 150.0, 92.0, 92.0, 120.0];

/// How the window is set up, kept from one time to the next.
pub mod touch;
const FOLDERS: [(Ic, &str); 6] = [(Ic::Desktop, "Desktop"), (Ic::Download, "Downloads"), (Ic::Document, "Documents"), (Ic::Picture, "Pictures"), (Ic::Music, "Music"), (Ic::Video, "Videos")];

pub struct Look {
    pub theme: ThemePreference,
    pub hidden: bool,
    pub icons: bool,
    pub pane: bool,
    pub recent: Vec<PathBuf>,
    pub set: Prefs,
    size: [f32; 2],
    cols: [f32; 6],
    saved: String,
    drives: Vec<Drive>,
    coming: Option<Receiver<Vec<Drive>>>,
    folders: Vec<(Ic, &'static str, PathBuf)>,
    pics: Pics,
    scripts: look::Scripts,
    /// How far the list is scrolled, and how much of it shows.
    seen: (f32, f32),
    across: usize,
    typed: (String, f64),
    /// When keys last went to something other than the files.
    busy: f64,
    /// V was pressed on its own.
    v: bool,
}
fn store() -> Option<PathBuf> {
    Some(r7z_core::fmt::keys::home()?.join("r7zfm.txt"))
}
#[cfg(not(target_os = "android"))]
pub fn window_size() -> [f32; 2] {
    Look::read().size
}
impl Look {
    fn read() -> Look {
        let mut l = Look {
            theme: ThemePreference::System,
            hidden: false,
            icons: false,
            pane: false,
            recent: vec![],
            set: Prefs::default(),
            size: [1100.0, 700.0],
            cols: WIDTHS,
            saved: String::new(),
            drives: vec![],
            coming: None,
            folders: vec![],
            pics: Pics::default(),
            scripts: Default::default(),
            seen: (0.0, 400.0),
            across: 1,
            typed: Default::default(),
            busy: 0.0,
            v: false,
        };
        for x in store().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default().lines() {
            let Some((k, v)) = x.split_once('=') else { continue };
            match k {
                "theme" => l.theme = match v { "light" => ThemePreference::Light, "dark" => ThemePreference::Dark, _ => ThemePreference::System },
                "hidden" => l.hidden = v == "1",
                "icons" => l.icons = v == "1",
                "pane" => l.pane = v == "1",
                "recent" if l.recent.len() < 10 => l.recent.push(v.into()),
                "window" => {
                    let n: Vec<f32> = v.split(',').filter_map(|x| x.parse().ok()).collect();
                    if let [w, h] = n[..] {
                        l.size = [w.clamp(520.0, 8000.0), h.clamp(360.0, 5000.0)];
                    }
                }
                "columns" => {
                    for (c, x) in l.cols.iter_mut().zip(v.split(',').filter_map(|x| x.parse::<f32>().ok())) {
                        *c = if x == 0.0 { 0.0 } else { x.clamp(50.0, 3000.0) };
                    }
                }
                k => l.set.read(k, v),
            }
        }
        l
    }
    pub fn load() -> Look {
        let mut l = Look::read();
        l.saved = l.text();
        l.folders = FOLDERS.iter().enumerate().filter_map(|(i, (c, n))| Some((*c, *n, sys::known(i)?))).collect();
        l.refresh();
        l
    }
    fn text(&self) -> String {
        let theme = match self.theme { ThemePreference::Light => "light", ThemePreference::Dark => "dark", _ => "system" };
        let c: Vec<String> = self.cols.iter().map(|c| format!("{c:.0}")).collect();
        let mut s = format!("theme={theme}\nhidden={}\nicons={}\npane={}\nwindow={:.0},{:.0}\ncolumns={}\n", self.hidden as u8, self.icons as u8, self.pane as u8, self.size[0], self.size[1], c.join(","));
        s += &self.set.text();
        for r in &self.recent {
            s += &format!("recent={}\n", r.display());
        }
        s
    }
    fn save(&mut self) {
        let t = self.text();
        if t != self.saved {
            if let Some(p) = store() {
                let _ = std::fs::create_dir_all(p.parent().unwrap_or(&p));
                let _ = std::fs::write(p, &t);
            }
            self.saved = t;
        }
    }
    /// Asks for the drives anew. Sleeping and network drives can take long.
    pub fn refresh(&mut self) {
        if self.coming.is_none() {
            let (tx, rx) = channel();
            std::thread::spawn(move || tx.send(sys::drives()));
            self.coming = Some(rx);
        }
    }
    pub fn opened(&mut self, p: &Path) {
        if !self.set.remember {
            return;
        }
        self.recent.retain(|r| r != p);
        self.recent.insert(0, p.into());
        self.recent.truncate(10);
    }
}

/// The system's icons, fetched by a thread of their own.
#[derive(Default)]
struct Pics {
    have: HashMap<(Pic, bool), Option<TextureHandle>>,
    #[allow(clippy::type_complexity)]
    line: Option<(Sender<(Pic, bool)>, Receiver<((Pic, bool), Option<ColorImage>)>)>,
}
impl Pics {
    fn poll(&mut self, ctx: &Context) {
        if let Some((_, rx)) = &self.line {
            for (k, i) in rx.try_iter() {
                let t = i.map(|i| ctx.load_texture("icon", i, TextureOptions { mipmap_mode: Some(TextureFilter::Linear), ..TextureOptions::LINEAR }));
                self.have.insert(k, t);
            }
        }
        if self.have.len() > 3000 {
            self.have.clear();
        }
    }
    fn paint(&mut self, ui: &Ui, r: Rect, pic: Pic, arc: bool, pale: bool) {
        let big = r.width() > 20.0;
        let dir = pic == Pic::Folder;
        let k = (pic, big);
        if !self.have.contains_key(&k) {
            let ctx = ui.ctx().clone();
            let line = self.line.get_or_insert_with(|| {
                let (tx, get) = channel::<(Pic, bool)>();
                let (put, rx) = channel();
                std::thread::spawn(move || {
                    for k in get {
                        let i = sys::icon(&k.0, k.1);
                        if put.send((k, i)).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                });
                (tx, rx)
            });
            let _ = line.0.send(k.clone());
            self.have.insert(k.clone(), None);
        }
        match self.have.get(&k) {
            Some(Some(t)) => {
                // Small ones are made for this very size: keep them on the pixels.
                let one = ui.ctx().pixels_per_point();
                let mut q = r;
                if !big && (t.resolution()[0] as f32 / one - r.width()).abs() < 3.0 {
                    q = Rect::from_center_size(r.center(), t.resolution_vec2() / one);
                }
                let min = pos2((q.min.x * one).round() / one, (q.min.y * one).round() / one);
                ui.painter().image(t.id(), Rect::from_min_size(min, q.size()), Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE.gamma_multiply(if pale { 0.5 } else { 1.0 }));
            }
            _ => icons::file(ui.painter(), r, dir, arc, ui.visuals().dark_mode),
        }
    }
}
/// "ZIP File", or what the system calls it.
pub fn type_of(name: &str, dir: bool) -> String {
    thread_local!(static T: std::cell::RefCell<HashMap<String, String>> = Default::default());
    let x = if dir { "/".to_string() } else { ext(name) };
    T.with(|t| {
        let mut t = t.borrow_mut();
        if t.len() > 5000 {
            t.clear();
        }
        t.entry(x)
            .or_insert_with_key(|x| {
                let n = sys::type_name(if dir { "" } else { x }, dir);
                if !n.is_empty() {
                    n
                } else if dir {
                    "File folder".into()
                } else if x.is_empty() || x.len() > 12 {
                    "File".into()
                } else {
                    format!("{} File", x.to_uppercase())
                }
            })
            .clone()
    })
}
fn pic_of(r: &Row) -> Pic {
    if r.dir {
        return Pic::Folder;
    }
    let x = ext(&r.name);
    // These carry a picture of their own.
    if r.idx.is_none() && matches!(&*x, "exe" | "lnk" | "ico" | "url" | "cur" | "scr" | "appref-ms") {
        return Pic::File(PathBuf::from(&r.path));
    }
    Pic::Ext(if x.len() > 20 || x.contains(['*', '?', '"', '<', '>', '|', ':', '/', '\\']) { String::new() } else { x })
}
/// Sizes as Explorer lists them.
fn kb(v: u64) -> String {
    format!("{} KB", group(v.div_ceil(1024)))
}

/// What can be done from a menu.
#[derive(Clone, PartialEq)]
enum Act {
    Do(Ic),
    Open,
    InTab,
    ExtractHere,
    ExtractTo,
    Quick(usize),
    Hash,
    CopyPath,
    NewFolder,
    Refresh,
}
/// Where a part of the address leads.
#[derive(Clone)]
enum Go {
    Dir(PathBuf),
    /// Number of open archives, and the folder in the last.
    In(usize, String),
}

impl App {
    pub(super) fn ask_rename(&mut self) {
        let Some(i) = self.sel.first().copied().filter(|_| self.sel.len() == 1 && (self.levels.is_empty() || self.writable())) else { return };
        self.naming = Some((i, self.rows[i].name.clone(), true));
    }
    fn perform(&mut self, ctx: &Context, a: Act) {
        match a {
            Act::Do(i) => self.action(ctx, i),
            Act::Open => {
                if let Some(i) = self.sel.first().copied() {
                    self.activate(ctx, i);
                }
            }
            Act::InTab => {
                let p: Vec<(PathBuf, bool)> = self.picked().iter().map(|r| (PathBuf::from(&r.path), r.dir)).collect();
                for (p, dir) in p.into_iter().take(12) {
                    if dir {
                        self.new_tab(p);
                    } else if self.job.is_none() {
                        self.new_tab(p.parent().map(|p| p.to_path_buf()).unwrap_or_default());
                        self.open_disk(ctx, p);
                    }
                }
            }
            Act::ExtractHere | Act::ExtractTo => {
                let f: Vec<PathBuf> = self.picked().iter().filter(|r| !r.dir).map(|r| PathBuf::from(&r.path)).collect();
                if !f.is_empty() {
                    self.extract_files(ctx, f, (a == Act::ExtractTo).then(PathBuf::new), true, Overwrite::Ask, true);
                }
            }
            Act::Quick(k) => {
                let f = self.picked_paths();
                if let (false, Dlg::Add(d)) = (f.is_empty(), if f.is_empty() { return } else { add_dlg(f.clone(), k, &self.look.set) }) {
                    self.start_add(ctx, &d);
                }
            }
            Act::Hash => {
                let f = self.picked_paths();
                if !f.is_empty() {
                    self.run(ctx, "Checksums", move |c| ops::hash(&f, c));
                }
            }
            Act::CopyPath => {
                let base = self.levels.first().map(|_| self.dir.join(self.levels.iter().map(|l| l.o.title.clone()).collect::<Vec<_>>().join("/")));
                let v: Vec<String> = self.picked().iter().map(|r| base.as_ref().map_or(r.path.clone(), |b| b.join(&r.path).display().to_string())).map(|p| format!("\"{p}\"")).collect();
                ctx.copy_text(v.join("\n"));
            }
            Act::NewFolder => self.new_folder(),
            Act::Refresh => self.reload(),
        }
    }
    fn visit(&mut self, g: Go) {
        if self.job.is_some() {
            return;
        }
        match g {
            Go::Dir(p) => {
                self.levels.clear();
                self.dir = p;
            }
            Go::In(n, sub) => {
                self.levels.truncate(n);
                if let Some(l) = self.levels.last_mut() {
                    l.sub = sub;
                }
            }
        }
        self.goto();
    }
    /// An archive from the start page.
    fn open_from(&mut self, ctx: &Context, p: PathBuf) {
        if !p.is_file() {
            self.status = format!("{} is no longer there", p.display());
            self.look.recent.retain(|r| *r != p);
            return;
        }
        self.levels.clear();
        self.dir = p.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        self.goto();
        self.open_disk(ctx, p);
    }
    /// Opens what Finder has handed over, one after the other.
    #[cfg(target_os = "macos")]
    fn arrived(&mut self, ctx: &Context) {
        let _ = crate::shell::CTX.set(ctx.clone());
        if self.job.is_some() || self.dlg.is_some() {
            return;
        }
        let Some(p) = crate::shell::arrived() else { return };
        self.settings = None;
        let dir = if p.is_dir() { p.clone() } else { p.parent().map(|p| p.to_path_buf()).unwrap_or_default() };
        if !self.at_home() {
            self.new_tab(dir);
        } else if p.is_dir() {
            self.dir = dir;
            self.goto();
        }
        if p.is_file() {
            self.open_from(ctx, p);
        }
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        ctx.request_repaint();
    }
    /// The parts of the address, first to last.
    fn crumbs(&self) -> Vec<(String, Go)> {
        let mut v = vec![];
        if self.at_home() {
            return v;
        }
        let mut p = Some(self.dir.as_path());
        while let Some(d) = p {
            // What is above a phone's storage is no business of the person.
            if let Some(x) = self.look.drives.iter().find(|x| sys::touch() && x.path == d) {
                v.push((x.name.clone(), Go::Dir(d.into())));
                break;
            }
            let n = d.file_name().map_or_else(
                || {
                    let s = d.display().to_string();
                    // "Windows (C:)"
                    self.look.drives.iter().find(|x| x.path == d).map_or(s, |x| x.name.clone())
                },
                |n| n.to_string_lossy().into_owned(),
            );
            v.push((n, Go::Dir(d.into())));
            p = d.parent();
        }
        v.reverse();
        for (i, l) in self.levels.iter().enumerate() {
            v.push((l.o.title.clone(), Go::In(i + 1, String::new())));
            let mut at = String::new();
            for c in l.sub.split('/').filter(|c| !c.is_empty()) {
                at = if at.is_empty() { c.into() } else { format!("{at}/{c}") };
                v.push((c.into(), Go::In(i + 1, at.clone())));
            }
        }
        v
    }
    fn title(dir: &Path, levels: &[Level]) -> String {
        match levels.last() {
            Some(l) => l.sub.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&l.o.title).into(),
            None if dir.as_os_str().is_empty() => "Home".into(),
            None => dir.file_name().map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into_owned()),
        }
    }

    // --------------------------------------------------- tabs and title bar
    pub fn strip(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let all = ui.max_rect();
        let maxed = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        // The bar itself lies below all else on it.
        let bar = ui.interact(all, Id::unique("bar"), Sense::click_and_drag());
        if bar.drag_started_by(PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if bar.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maxed));
        }
        let mut x = all.right();
        for (i, n) in [(Ic::Close, "Close"), (if maxed { Ic::Restore } else { Ic::Max }, if maxed { "Restore" } else { "Maximize" }), (Ic::Min, "Minimize")] {
            let r = Rect::from_min_max(pos2(x - 46.0, all.top()), pos2(x, all.top() + 34.0));
            x -= 46.0;
            let resp = ui.interact(r, Id::unique(("win", n)), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, n));
            let mut c = *p;
            if resp.hovered() {
                let f = if i == Ic::Close { c.ink = Color32::WHITE; Color32::from_rgb(196, 43, 28) } else if p.dark { Color32::from_white_alpha(20) } else { Color32::from_black_alpha(16) };
                ui.painter().rect_filled(r, 0.0, f);
            }
            icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(12.0)), i, &c, true);
            if resp.clicked() {
                ctx.send_viewport_cmd(match i {
                    Ic::Close => ViewportCommand::Close,
                    Ic::Min => ViewportCommand::Minimized(true),
                    _ => ViewportCommand::Maximized(!maxed),
                });
            }
        }
        let n = self.tabs.len();
        let room = x - all.left() - 8.0 - 40.0 - 40.0;
        let w = (room / n as f32).clamp(60.0, 240.0);
        let (mut show, mut close) = (None, None);
        for i in 0..n {
            let r = Rect::from_min_size(pos2(all.left() + 8.0 + i as f32 * w, all.top() + 8.0), vec2(w - 2.0, all.height() - 8.0));
            if r.right() > x - 40.0 {
                break;
            }
            let on = i == self.tab;
            let (name, home, arc) = if on { (Self::title(&self.dir, &self.levels), self.at_home(), !self.levels.is_empty()) } else { let t = &self.tabs[i]; (Self::title(&t.dir, &t.levels), t.levels.is_empty() && t.dir.as_os_str().is_empty(), !t.levels.is_empty()) };
            let resp = ui.interact(r, Id::unique(("tab", i)), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, &name));
            if on {
                ui.painter().rect_filled(r, CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }, p.nav);
            } else if resp.hovered() {
                ui.painter().rect_filled(r.with_max_y(r.bottom() - 4.0), 6.0, if p.dark { Color32::from_white_alpha(14) } else { Color32::from_black_alpha(12) });
            }
            if !on && i + 1 != self.tab && i + 1 < n {
                ui.painter().vline(r.right() + 1.0, (r.top() + 8.0)..=(r.bottom() - 10.0), Stroke::new(1.0, if p.dark { Color32::from_gray(70) } else { Color32::from_gray(190) }));
            }
            let q = Rect::from_center_size(pos2(r.left() + 18.0, r.center().y - 1.0), Vec2::splat(16.0));
            if home {
                icons::line(ui.painter(), q, Ic::Home, p, true);
            } else {
                self.look.pics.paint(ui, q, if arc { Pic::Ext("zip".into()) } else { Pic::Folder }, arc, false);
            }
            write(ui, Rect::from_min_max(pos2(r.left() + 34.0, r.top()), pos2(r.right() - 32.0, r.bottom() - 2.0)), &name, font(12.5), p.ink, Align::Min);
            let xr = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y - 1.0), Vec2::splat(22.0));
            let cx = ui.interact(xr, Id::unique(("shut", i)), Sense::click());
            cx.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Close tab"));
            if cx.hovered() {
                ui.painter().rect_filled(xr, 4.0, if p.dark { Color32::from_white_alpha(24) } else { Color32::from_black_alpha(20) });
            }
            if on || resp.hovered() || cx.hovered() {
                icons::line(ui.painter(), Rect::from_center_size(xr.center(), Vec2::splat(9.0)), Ic::Close, p, true);
            }
            if cx.clicked() || resp.middle_clicked() {
                close = Some(i);
            } else if resp.clicked() {
                show = Some(i);
            }
        }
        let r = Rect::from_center_size(pos2((all.left() + 8.0 + n as f32 * w).min(x - 38.0) + 20.0, all.top() + 23.0), vec2(30.0, 28.0));
        let plus = ui.interact(r, Id::unique("plus"), Sense::click());
        plus.widget_info(|| WidgetInfo::labeled(Role::Button, true, "New tab"));
        if plus.hovered() {
            ui.painter().rect_filled(r, 4.0, if p.dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(14) });
        }
        icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(12.0)), Ic::Plus, p, true);
        if plus.on_hover_text("New tab (Ctrl+T)").clicked() {
            self.new_tab(PathBuf::new());
        }
        if let Some(i) = close {
            self.close_tab(&ctx, i);
        } else if let Some(i) = show {
            self.show_tab(i);
        }
    }
    /// Without a frame of the system's the edges are ours to drag.
    fn edges(&self, ctx: &Context) {
        let (at, down, maxed) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.primary_pressed(), i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)));
        let (Some(q), false) = (at, maxed) else { return };
        let (r, m) = (ctx.content_rect(), 5.0);
        if !r.contains(q) {
            return;
        }
        let (w, e, n, s) = (q.x < r.left() + m, q.x > r.right() - m, q.y < r.top() + m, q.y > r.bottom() - m);
        use viewport::ResizeDirection as D;
        let (d, c) = match (n, s, w, e) {
            (true, _, true, _) => (D::NorthWest, CursorIcon::ResizeNorthWest),
            (true, _, _, true) => (D::NorthEast, CursorIcon::ResizeNorthEast),
            (_, true, true, _) => (D::SouthWest, CursorIcon::ResizeSouthWest),
            (_, true, _, true) => (D::SouthEast, CursorIcon::ResizeSouthEast),
            (true, ..) => (D::North, CursorIcon::ResizeNorth),
            (_, true, ..) => (D::South, CursorIcon::ResizeSouth),
            (_, _, true, _) => (D::West, CursorIcon::ResizeWest),
            (_, _, _, true) => (D::East, CursorIcon::ResizeEast),
            _ => return,
        };
        ctx.set_cursor_icon(c);
        if down {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(d));
        }
    }

    // -------------------------------------------------- address and commands
    fn nav(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if icon_button(ui, Ic::Back, "Back (Alt+Left)", !self.back.is_empty()).clicked() {
                self.travel(&ctx, true);
            }
            if icon_button(ui, Ic::Forward, "Forward (Alt+Right)", !self.fwd.is_empty()).clicked() {
                self.travel(&ctx, false);
            }
            if icon_button(ui, Ic::Up, "Up one level (Alt+Up)", !self.at_home()).clicked() {
                self.up();
            }
            if icon_button(ui, Ic::Refresh, "Refresh (F5)", true).clicked() {
                self.reload();
            }
            ui.add_space(4.0);
            let fw = (ui.available_width() * 0.3).clamp(130.0, 260.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - fw - 8.0, 32.0), Sense::hover());
            self.address(ui, r);
            ui.add_space(4.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
            field(ui, r, p, false);
            let hint = format!("Search {}", Self::title(&self.dir, &self.levels));
            let id = Id::unique("search");
            let on = !self.at_home();
            let t = TextEdit::singleline(&mut self.filter).id(id).hint_text(hint).frame(Frame::NONE).margin(Margin::ZERO).align(Align2::LEFT_CENTER);
            let q = Rect::from_min_max(r.min + vec2(10.0, 0.0), r.max - vec2(34.0, 0.0));
            let f = ui.add_enabled_ui(on, |ui| ui.put(q, t)).inner;
            if f.has_focus() {
                field(ui, r, p, true);
            }
            if std::mem::take(&mut self.find) {
                f.request_focus();
            }
            if f.changed() {
                self.reload();
                self.sel.clear();
            }
            let empty = self.filter.is_empty();
            let xr = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), Vec2::splat(24.0));
            let b = ui.interact(xr, Id::unique("unfind"), Sense::click());
            if !empty && b.hovered() {
                ui.painter().rect_filled(xr, 4.0, p.hover);
            }
            icons::line(ui.painter(), Rect::from_center_size(xr.center(), Vec2::splat(if empty { 15.0 } else { 9.0 })), if empty { Ic::Search } else { Ic::Close }, &Pal { ink: p.dim, ..*p }, true);
            if b.clicked() {
                if empty {
                    f.request_focus();
                } else {
                    self.filter.clear();
                    self.reload();
                }
            }
        });
    }
    fn address(&mut self, ui: &mut Ui, r: Rect) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        field(ui, r, p, self.typing.is_some());
        let mut ui = ui.new_child(UiBuilder::new().max_rect(r.shrink2(vec2(4.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
        let ui = &mut ui;
        if let Some(fresh) = self.typing {
            let id = Id::unique("address");
            let t = ui.put(r.shrink2(vec2(12.0, 0.0)), TextEdit::singleline(&mut self.addr).id(id).frame(Frame::NONE).margin(Margin::ZERO).align(Align2::LEFT_CENTER));
            if fresh {
                t.request_focus();
                pick(ui, id, 0, self.addr.chars().count());
                self.typing = Some(false);
            } else if t.lost_focus() {
                self.typing = None;
                if ui.input(|i| i.key_pressed(Key::Enter)) {
                    self.go_address(&ctx);
                } else {
                    self.reload();
                }
            }
            return;
        }
        let back = ui.interact(r, Id::unique("crumbs"), Sense::click());
        back.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, "Address"));
        if back.hovered() {
            ctx.set_cursor_icon(CursorIcon::Text);
        }
        if back.clicked() {
            self.typing = Some(true);
        }
        ui.spacing_mut().item_spacing.x = 1.0;
        let mut go = None;
        let (hr, h) = flat(ui, vec2(30.0, 26.0), "Home", true, false);
        icons::line(ui.painter(), Rect::from_center_size(hr.center(), Vec2::splat(16.0)), if self.at_home() { Ic::Home } else if self.levels.is_empty() { Ic::Folder } else { Ic::Archive }, p, true);
        if h.on_hover_text("Home").clicked() {
            go = Some(Go::Dir(PathBuf::new()));
        }
        let c = self.crumbs();
        let f = font(13.0);
        let w: Vec<f32> = c.iter().map(|c| ui.painter().layout_no_wrap(c.0.clone(), f.clone(), p.ink).size().x.min(260.0) + 14.0 + 15.0).collect();
        // The last parts matter most when there is no room for all.
        let room = ui.available_width() - 30.0;
        let mut from = c.len();
        let mut sum = 0.0;
        while from > 0 && (sum + w[from - 1] <= room || from == c.len()) {
            from -= 1;
            sum += w[from];
        }
        let arrow = |ui: &mut Ui| {
            let (q, _) = ui.allocate_exact_size(vec2(14.0, 26.0), Sense::hover());
            icons::line(ui.painter(), Rect::from_center_size(q.center(), Vec2::splat(9.0)), Ic::Right, &Pal { ink: p.dim, ..*p }, true);
        };
        arrow(ui);
        if self.at_home() {
            ui.add_space(5.0);
            ui.label("Home");
        }
        if from > 0 {
            let (q, m) = flat(ui, vec2(26.0, 26.0), "More folders", true, false);
            icons::line(ui.painter(), Rect::from_center_size(q.center(), Vec2::splat(14.0)), Ic::More, p, true);
            popup(&m, 240.0, |ui| {
                for (n, g) in c[..from].iter().rev() {
                    if item(ui, Some(Ic::Folder), n, "", true) {
                        go = Some(g.clone());
                    }
                }
            });
            arrow(ui);
        }
        for (i, (n, g)) in c.iter().enumerate().skip(from) {
            let (q, b) = flat(ui, vec2((w[i] - 15.0).min(ui.available_width()).max(20.0), 26.0), n, true, false);
            write(ui, q.shrink2(vec2(7.0, 0.0)), n, f.clone(), p.ink, Align::Min);
            if b.clicked() {
                go = Some(g.clone());
            }
            if i + 1 < c.len() {
                arrow(ui);
            }
        }
        if let Some(g) = go {
            self.visit(g);
        }
    }
    fn commands(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let (inside, any, one, home, w) = (!self.levels.is_empty(), !self.sel.is_empty(), self.sel.len() == 1, self.at_home(), self.writable());
        let wide = ui.available_width();
        let words = wide > 880.0;
        let mut act = None;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let b = command(ui, Ic::New, "New", !home, true, false, true);
            popup(&b, 230.0, |ui| {
                if item(ui, Some(Ic::Folder), "Folder", "Ctrl+Shift+N", !inside) {
                    act = Some(Act::NewFolder);
                }
                if item(ui, Some(Ic::Add), if inside { "Add files..." } else { "Archive from selection..." }, "", if inside { w } else { any }) {
                    act = Some(Act::Do(Ic::Add));
                }
            });
            split(ui);
            let paste = self.can_paste();
            for (i, n, on) in [
                (Ic::Cut, "Cut (Ctrl+X)", any && !inside),
                (Ic::Copy, "Copy (Ctrl+C)", any),
                (Ic::Paste, "Paste (Ctrl+V)", paste),
                (Ic::Rename, "Rename (F2)", one && (!inside || w)),
                (Ic::Delete, "Delete (Del)", any && (!inside || w)),
            ] {
                if wide > 660.0 && icon_button(ui, i, n, on).clicked() {
                    act = Some(Act::Do(i));
                }
            }
            if wide > 660.0 {
                split(ui);
            }
            for (i, n, on) in [(Ic::Extract, "Extract", inside || any), (Ic::Add, if inside { "Add files" } else { "Compress" }, if inside { w } else { any }), (Ic::Test, "Test", inside || any)] {
                if command(ui, i, n, on, false, false, words || i == Ic::Extract).clicked() {
                    act = Some(Act::Do(i));
                }
            }
            split(ui);
            let b = command(ui, Ic::Sort, "Sort", !home, true, false, words);
            popup(&b, 200.0, |ui| self.sort_menu(ui));
            let b = command(ui, Ic::View, "View", true, true, false, words);
            popup(&b, 230.0, |ui| self.view_menu(ui));
            let b = icon_button(ui, Ic::More, "See more", true);
            popup(&b, 270.0, |ui| self.more_menu(ui, &mut act));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.available_width() > 90.0 && command(ui, Ic::Pane, "Details", true, false, self.look.pane, words).clicked() {
                    self.look.pane = !self.look.pane;
                }
            });
        });
        if let Some(a) = act {
            self.perform(&ctx, a);
        }
    }
    fn sort_menu(&mut self, ui: &mut Ui) {
        let mut s = self.sort;
        for (c, n) in self.columns() {
            if item(ui, (s.0 == c).then_some(Ic::Dot), n, "", true) {
                s.0 = c;
            }
        }
        rule(ui);
        for (up, n) in [(true, "Ascending"), (false, "Descending")] {
            if item(ui, (s.1 == up).then_some(Ic::Dot), n, "", true) {
                s.1 = up;
            }
        }
        if s != self.sort {
            self.sort = s;
            self.reload();
        }
    }
    fn view_menu(&mut self, ui: &mut Ui) {
        for (v, i, n) in [(true, Ic::Grid, "Large icons"), (false, Ic::List, "Details")] {
            if item(ui, Some(i), n, if self.look.icons == v { "•" } else { "" }, true) {
                self.look.icons = v;
                self.scroll = true;
            }
        }
        rule(ui);
        if item(ui, self.look.pane.then_some(Ic::Check), "Details pane", "Alt+Shift+P", true) {
            self.look.pane = !self.look.pane;
        }
        if item(ui, self.hidden.then_some(Ic::Check), "Hidden items", "", true) {
            self.hidden = !self.hidden;
            self.look.hidden = self.hidden;
            self.reload();
        }
        rule(ui);
        for (v, n) in [(ThemePreference::System, "Theme of the system"), (ThemePreference::Light, "Light"), (ThemePreference::Dark, "Dark")] {
            if item(ui, (self.look.theme == v).then_some(Ic::Dot), n, "", true) {
                self.look.theme = v;
                ui.ctx().set_theme(v);
            }
        }
    }
    fn more_menu(&mut self, ui: &mut Ui, act: &mut Option<Act>) {
        let ctx = ui.ctx().clone();
        let (inside, any, home) = (!self.levels.is_empty(), !self.sel.is_empty(), self.at_home());
        // Nothing to select there, and phones have no room to say so.
        if !(home && sys::touch()) {
            if item(ui, None, "Select all", "Ctrl+A", !home) {
                self.sel = (0..self.rows.len()).collect();
            }
            if item(ui, None, "Select none", "", any) {
                self.sel.clear();
            }
            if item(ui, None, "Invert selection", "", !home) {
                self.sel = (0..self.rows.len()).filter(|i| !self.sel.contains(i)).collect();
            }
            rule(ui);
            for (i, n) in [(Ic::CopyTo, "Copy to folder..."), (Ic::MoveTo, "Move to folder...")] {
                if !sys::touch() && item(ui, Some(i), n, "", any && !inside) {
                    *act = Some(Act::Do(i));
                }
            }
            if item(ui, Some(Ic::Hash), "Checksums", "", any && !inside) {
                *act = Some(Act::Hash);
            }
            if item(ui, Some(Ic::Info), "Properties", "Alt+Enter", any || inside) {
                *act = Some(Act::Do(Ic::Info));
            }
            rule(ui);
        }
        if item(ui, Some(Ic::Gauge), "Benchmark", "", true) {
            self.run(&ctx, "Benchmark", ops::bench);
        }
        if item(ui, Some(Ic::Settings), "Settings", "Ctrl+,", true) {
            self.settings = Some(Settings::new(0));
        }
        if item(ui, None, "About r7z", "", true) {
            self.dlg = Some(Dlg::About);
        }
    }

    // ------------------------------------------------------------- side bar
    fn side(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let mut go = None;
        let mut tab = None;
        let here = self.levels.is_empty().then(|| self.dir.clone());
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut entry = |ui: &mut Ui, h: f32, name: &str, to: &Path, draw: &mut dyn FnMut(&mut Ui, Rect)| {
                let on = here.as_deref() == Some(to);
                let (r, resp) = flat(ui, vec2(ui.available_width(), h), name, true, on);
                if on {
                    ui.painter().rect_filled(Rect::from_center_size(pos2(r.left() + 1.5, r.center().y), vec2(3.0, 16.0)), 2.0, p.accent);
                }
                draw(ui, r);
                if resp.clicked() {
                    go = Some(to.to_path_buf());
                }
                if resp.middle_clicked() {
                    tab = Some(to.to_path_buf());
                }
                resp.context_menu(|ui| {
                    if item(ui, Some(Ic::Tab), "Open in new tab", "", true) {
                        tab = Some(to.to_path_buf());
                    }
                });
            };
            let plain = |ui: &mut Ui, r: Rect, i: Ic, n: &str| {
                icons::line(ui.painter(), Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), Vec2::splat(16.0)), i, p, true);
                write(ui, Rect::from_min_max(pos2(r.left() + 42.0, r.top()), r.max - vec2(6.0, 0.0)), n, font(13.0), p.ink, Align::Min);
            };
            entry(ui, 32.0, "Home", Path::new(""), &mut |ui, r| plain(ui, r, Ic::Home, "Home"));
            rule(ui);
            for (i, n, d) in &self.look.folders {
                entry(ui, 32.0, n, d, &mut |ui, r| plain(ui, r, *i, n));
            }
            rule(ui);
            let pics = &mut self.look.pics;
            for d in &self.look.drives {
                let h = if d.total > 0 { 48.0 } else { 32.0 };
                entry(ui, h, &d.name, &d.path, &mut |ui, r| {
                    let c = pos2(r.left() + 22.0, r.top() + 16.0);
                    if cfg!(windows) {
                        pics.paint(ui, Rect::from_center_size(c, Vec2::splat(16.0)), Pic::File(d.path.clone()), false, false);
                    } else {
                        icons::line(ui.painter(), Rect::from_center_size(c, Vec2::splat(16.0)), Ic::Drive, p, true);
                    }
                    let q = Rect::from_min_max(pos2(r.left() + 42.0, r.top()), pos2(r.right() - 8.0, r.top() + 30.0));
                    write(ui, q, &d.name, font(13.0), p.ink, Align::Min);
                    if d.total > 0 {
                        meter(ui, Rect::from_min_size(pos2(q.left(), r.top() + 27.0), vec2(q.width(), 3.0)), 1.0 - d.free as f32 / d.total as f32);
                        write(ui, Rect::from_min_size(pos2(q.left(), r.top() + 32.0), vec2(q.width(), 12.0)), &format!("{} free of {}", human(d.free), human(d.total)), font(10.5), p.dim, Align::Min);
                    }
                });
            }
        });
        if let Some(d) = tab {
            self.new_tab(d);
        } else if let Some(d) = go {
            if d.as_os_str().is_empty() || d.is_dir() {
                self.visit(Go::Dir(d));
            } else {
                self.status = format!("{} is not available", d.display());
            }
        }
        let _ = ctx;
    }

    // ----------------------------------------------------------- start page
    fn home(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let (mut go, mut open) = (None, None);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::NONE.inner_margin(Margin { left: 20, right: 20, top: 14, bottom: 20 }).show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let head = |ui: &mut Ui, s: &str| {
                    ui.add_space(4.0);
                    ui.label(RichText::new(s).font(bold(13.5)));
                    ui.add_space(2.0);
                };
                let full = ui.available_width();
                let k = (full / 246.0).floor().max(1.0);
                let size = vec2(((full - (k - 1.0) * 6.0) / k).floor().min(300.0), 64.0);
                let tile = |ui: &mut Ui, name: &str| {
                    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(r, 4.0, p.hover);
                    }
                    (r, resp)
                };
                head(ui, "Quick access");
                ui.horizontal_wrapped(|ui| {
                    for (i, n, d) in &self.look.folders {
                        let (r, resp) = tile(ui, n);
                        let q = Rect::from_center_size(pos2(r.left() + 36.0, r.center().y), Vec2::splat(44.0));
                        if cfg!(windows) {
                            self.look.pics.paint(ui, q, Pic::File(d.clone()), false, false);
                        } else {
                            icons::file(ui.painter(), q, true, false, p.dark);
                            icons::line(ui.painter(), Rect::from_center_size(q.center() + vec2(0.0, 4.0), Vec2::splat(16.0)), *i, &Pal { ink: Color32::from_rgb(140, 92, 14), accent: Color32::from_rgb(140, 92, 14), ..*p }, true);
                        }
                        let t = Rect::from_min_max(pos2(r.left() + 68.0, r.top() + 13.0), r.max - vec2(8.0, 32.0));
                        write(ui, t, n, font(13.0), p.ink, Align::Min);
                        write(ui, t.translate(vec2(0.0, 19.0)), &d.parent().map_or(String::new(), |d| d.display().to_string()), font(11.5), p.dim, Align::Min);
                        if resp.clicked() {
                            go = Some(d.clone());
                        }
                    }
                });
                head(ui, "Drives");
                ui.horizontal_wrapped(|ui| {
                    for d in &self.look.drives {
                        let (r, resp) = tile(ui, &d.name);
                        let q = Rect::from_center_size(pos2(r.left() + 36.0, r.center().y), Vec2::splat(44.0));
                        if cfg!(windows) {
                            self.look.pics.paint(ui, q, Pic::File(d.path.clone()), false, false);
                        } else {
                            icons::line(ui.painter(), q.shrink(4.0), Ic::Drive, p, true);
                        }
                        let t = Rect::from_min_max(pos2(r.left() + 68.0, r.top() + 7.0), pos2(r.right() - 12.0, r.top() + 23.0));
                        if d.total > 0 {
                            write(ui, t, &d.name, font(13.0), p.ink, Align::Min);
                            meter(ui, Rect::from_min_size(pos2(t.left(), r.top() + 28.0), vec2(t.width(), 10.0)), 1.0 - d.free as f32 / d.total as f32);
                            write(ui, t.translate(vec2(0.0, 36.0)), &format!("{} free of {}", human(d.free), human(d.total)), font(11.5), p.dim, Align::Min);
                        } else {
                            write(ui, t.translate(vec2(0.0, 17.0)), &d.name, font(13.0), p.ink, Align::Min);
                        }
                        if resp.clicked() {
                            go = Some(d.path.clone());
                        }
                    }
                });
                head(ui, "Recent archives");
                if self.look.recent.is_empty() {
                    ui.colored_label(p.dim, "Archives you open will show up here.");
                }
                ui.spacing_mut().item_spacing.y = 0.0;
                for f in &self.look.recent {
                    let n = f.file_name().unwrap_or_default().to_string_lossy();
                    let (r, resp) = ui.allocate_exact_size(vec2(full, 32.0), Sense::click());
                    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &*n));
                    if resp.hovered() || resp.has_focus() {
                        ui.painter().rect_filled(r, 4.0, p.hover);
                    }
                    self.look.pics.paint(ui, Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), Vec2::splat(16.0)), Pic::Ext(ext(&n)), true, false);
                    let half = r.left() + full * 0.45;
                    write(ui, Rect::from_min_max(pos2(r.left() + 36.0, r.top()), pos2(half - 10.0, r.bottom())), &n, font(13.0), p.ink, Align::Min);
                    write(ui, Rect::from_min_max(pos2(half, r.top()), r.max - vec2(8.0, 0.0)), &f.parent().map_or(String::new(), |d| d.display().to_string()), font(12.5), p.dim, Align::Min);
                    if resp.clicked() {
                        open = Some(f.clone());
                    }
                }
            });
        });
        if let Some(d) = go {
            self.visit(Go::Dir(d));
        } else if let Some(f) = open {
            self.open_from(&ctx, f);
        }
    }

    // ---------------------------------------------------------------- files
    fn columns(&self) -> Vec<(Col, &'static str)> {
        let mut v = vec![(Col::Name, "Name"), (Col::Time, "Date modified"), (Col::Kind, "Type"), (Col::Size, "Size")];
        if !self.levels.is_empty() {
            v.push((Col::Packed, "Packed size"));
            v.push((Col::Method, "Method"));
        }
        v
    }
    fn click(&mut self, i: usize, m: Modifiers) {
        self.focus = true;
        self.cursor = Some(i);
        if m.shift {
            let (a, b) = (self.anchor.min(i), self.anchor.max(i));
            if !m.command {
                self.sel.clear();
            }
            self.sel.extend(a..=b);
            return;
        }
        self.anchor = i;
        if !m.command {
            self.sel = BTreeSet::from([i]);
        } else if !self.sel.remove(&i) {
            self.sel.insert(i);
        }
    }
    /// Is waiting to be moved elsewhere.
    fn pale(&self, r: &Row) -> bool {
        r.idx.is_none() && matches!(&self.clip, Some((Clip::Files(f, true), _)) if f.iter().any(|p| p.as_os_str() == &*r.path))
    }
    fn backdrop(&self, ui: &Ui, r: Rect, i: usize, resp: &Response) {
        let p = of(ui);
        let on = self.sel.contains(&i);
        if on || resp.hovered() {
            let c = match (on, resp.hovered(), p.dark) {
                (true, true, true) => Color32::from_white_alpha(42),
                (true, ..) => p.sel,
                _ => p.hover,
            };
            ui.painter().rect_filled(r, 4.0, c);
        }
        if self.cursor == Some(i) && !on {
            ui.painter().rect_stroke(r, 4.0, Stroke::new(1.0, p.dim), StrokeKind::Inside);
        }
    }
    /// Clicks and the menu of a row or tile.
    fn respond(&mut self, i: usize, resp: &Response, act: &mut Option<Act>) {
        if sys::touch() {
            return self.touched(i, resp, act);
        }
        let m = resp.ctx.input(|i| i.modifiers);
        if resp.clicked() {
            self.click(i, m);
        }
        if resp.double_clicked() {
            self.sel = BTreeSet::from([i]);
            *act = Some(Act::Open);
        }
        if resp.middle_clicked() && self.levels.is_empty() && (self.rows[i].dir || is_arc(&self.rows[i].name)) {
            self.sel = BTreeSet::from([i]);
            *act = Some(Act::InTab);
        }
        if resp.secondary_clicked() && !self.sel.contains(&i) {
            self.click(i, Modifiers::NONE);
        }
        Popup::context_menu(resp).width(270.0).show(|ui| look::menu(ui, 270.0, |ui| self.row_menu(ui, act)));
    }
    fn row_menu(&mut self, ui: &mut Ui, act: &mut Option<Act>) {
        let (inside, w, one) = (!self.levels.is_empty(), self.writable(), self.sel.len() == 1);
        let mut a = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (i, n, on) in [(Ic::Cut, "Cut", !inside), (Ic::Copy, "Copy", true), (Ic::Rename, "Rename", one && (!inside || w)), (Ic::Delete, "Delete", !inside || w)] {
                if icon_button(ui, i, n, on).clicked() {
                    a = Some(Act::Do(i));
                }
            }
        });
        rule(ui);
        let p = self.picked();
        let arcs = !p.is_empty() && p.iter().all(|r| !r.dir && is_arc(&r.name));
        let first = p.first().map_or(String::new(), |r| r.name.clone());
        let mut add = |ui: &mut Ui, i: Option<Ic>, s: &str, k: &str, x: Act| {
            if item(ui, i, s, k, true) {
                a = Some(x);
            }
        };
        if one {
            add(ui, Some(Ic::Folder), "Open", "Enter", Act::Open);
        }
        if !inside && !sys::touch() && p.iter().all(|r| r.dir || is_arc(&r.name)) {
            add(ui, Some(Ic::Tab), "Open in new tab", "", Act::InTab);
        }
        rule(ui);
        if inside {
            add(ui, Some(Ic::Extract), "Extract...", "", Act::Do(Ic::Extract));
        } else if arcs {
            add(ui, Some(Ic::Extract), "Extract...", "", Act::Do(Ic::Extract));
            add(ui, None, "Extract here", "", Act::ExtractHere);
            let to = if one { format!("Extract to \"{}\"", ops::own_folder(Path::new(&first)).display()) } else { "Extract each to its own folder".into() };
            add(ui, None, &to, "", Act::ExtractTo);
        }
        if !inside {
            add(ui, Some(Ic::Add), "Compress...", "", Act::Do(Ic::Add));
            add(ui, None, "Compress to .7z", "", Act::Quick(0));
            add(ui, None, "Compress to .zip", "", Act::Quick(1));
        }
        rule(ui);
        if inside || arcs {
            add(ui, Some(Ic::Test), "Test", "", Act::Do(Ic::Test));
        }
        if !inside {
            add(ui, Some(Ic::Hash), "Checksums", "", Act::Hash);
        }
        add(ui, Some(Ic::Copy), "Copy as path", "Ctrl+Shift+C", Act::CopyPath);
        add(ui, Some(Ic::Info), "Properties", "Alt+Enter", Act::Do(Ic::Info));
        if a.is_some() {
            *act = a;
            ui.close();
        }
    }
    /// The empty space around the files.
    fn void(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        if r.height() < 1.0 || r.width() < 1.0 {
            return;
        }
        let resp = ui.interact(r, Id::unique("void"), Sense::click());
        if resp.clicked() || resp.secondary_clicked() {
            self.sel.clear();
            self.cursor = None;
        }
        if self.rows.is_empty() {
            let p = of(ui);
            ui.painter().text(pos2(r.center().x, r.top() + 60.0), Align2::CENTER_CENTER, if self.filter.is_empty() { "This folder is empty." } else { "No items match your search." }, font(13.0), p.dim);
        }
        let paste = self.can_paste();
        let inside = !self.levels.is_empty();
        Popup::context_menu(&resp).width(240.0).show(|ui| {
            look::menu(ui, 240.0, |ui| {
                if item(ui, Some(Ic::Refresh), "Refresh", "F5", true) {
                    *act = Some(Act::Refresh);
                }
                if item(ui, Some(Ic::Paste), "Paste", "Ctrl+V", paste) {
                    *act = Some(Act::Do(Ic::Paste));
                }
                if item(ui, Some(Ic::Folder), "New folder", "Ctrl+Shift+N", !inside) {
                    *act = Some(Act::NewFolder);
                }
                if inside && item(ui, Some(Ic::Extract), "Extract...", "", true) {
                    *act = Some(Act::Do(Ic::Extract));
                }
                rule(ui);
                self.view_menu(ui);
            })
        });
    }
    /// The box in which a name is changed. Returns true once it is done.
    fn name_box(&mut self, ui: &mut Ui, r: Rect, done: &mut Option<(usize, String)>) {
        let Some((i, t, fresh)) = &mut self.naming else { return };
        let id = Id::unique("name");
        let p = of(ui);
        ui.painter().rect(r, 2.0, if p.dark { Color32::from_gray(36) } else { Color32::WHITE }, Stroke::new(1.0, p.accent), StrokeKind::Inside);
        let mut c = ui.new_child(UiBuilder::new().max_rect(r));
        c.spacing_mut().interact_size.y = 10.0;
        let e = c.put(r.shrink2(vec2(5.0, 1.0)), TextEdit::singleline(t).id(id).frame(Frame::NONE).margin(Margin::ZERO).align(Align2::LEFT_CENTER).font(font(13.0)));
        if std::mem::take(fresh) {
            e.request_focus();
            let n = t.chars().count();
            let stem = if self.rows.get(*i).is_some_and(|r| r.dir) { n } else { t.rfind('.').filter(|k| *k > 0).map_or(n, |k| t[..k].chars().count()) };
            pick(ui, id, 0, stem);
        } else if e.lost_focus() {
            if !ui.input(|i| i.key_pressed(Key::Escape)) {
                *done = Some((*i, t.clone()));
            }
            self.naming = None;
        }
    }
    fn list(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let cols = self.columns();
        let mut act = None;
        let mut done = None;
        let mut sort = self.sort;
        let all = ui.available_rect_before_wrap();
        let mut w: Vec<f32> = self.look.cols[..cols.len()].to_vec();
        if w[0] == 0.0 {
            w[0] = (all.width() - w[1..].iter().sum::<f32>() - 14.0).max(200.0);
        }
        let total = w.iter().sum::<f32>() + 8.0;
        let mut xs = vec![all.left() + 4.0];
        for x in &w {
            xs.push(xs.last().unwrap() + x);
        }
        // The keyboard may have moved out of sight.
        let mut jump = None;
        if std::mem::take(&mut self.scroll) {
            let (at, h) = self.look.seen;
            let y = self.cursor.unwrap_or(0) as f32 * ROW;
            jump = Some(if self.cursor.is_none() || y < at { y } else if y + ROW > at + h { y + ROW - h } else { at });
        }
        ScrollArea::horizontal().id_salt("across").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let (hr, _) = ui.allocate_exact_size(vec2(total.max(all.width()), 30.0), Sense::hover());
            let dx = hr.left() - all.left();
            for (i, (c, n)) in cols.iter().enumerate() {
                let r = Rect::from_min_max(pos2(xs[i] + dx, hr.top() + 1.0), pos2(xs[i + 1] + dx, hr.bottom() - 1.0));
                let resp = ui.interact(r, Id::unique(("head", i)), Sense::click());
                resp.widget_info(|| WidgetInfo::labeled(Role::ColumnHeader, true, *n));
                if resp.hovered() {
                    ui.painter().rect_filled(r.shrink2(vec2(2.0, 0.0)), 4.0, p.hover);
                }
                let right = matches!(c, Col::Size | Col::Packed);
                write(ui, r.shrink2(vec2(if i == 0 { 10.0 } else { 9.0 }, 0.0)), n, font(12.0), p.dim, if right { Align::Max } else { Align::Min });
                if sort.0 == *c {
                    let q = Rect::from_center_size(pos2(r.center().x, r.top() + 4.0), Vec2::splat(8.0));
                    let m = q.center();
                    let y = if sort.1 { -1.6 } else { 1.6 };
                    ui.painter().add(Shape::line(vec![m + vec2(-3.2, -y), m + vec2(0.0, y), m + vec2(3.2, -y)], Stroke::new(1.1, p.dim)));
                }
                if resp.clicked() {
                    sort = (*c, if sort.0 == *c { !sort.1 } else { true });
                }
                let edge = Rect::from_center_size(pos2(r.right(), hr.center().y), vec2(8.0, hr.height()));
                let e = ui.interact(edge, Id::unique(("edge", i)), Sense::click_and_drag()).on_hover_cursor(CursorIcon::ResizeHorizontal);
                ui.painter().vline(r.right(), (hr.top() + 7.0)..=(hr.bottom() - 7.0), Stroke::new(1.0, if e.hovered() || e.dragged() { p.dim } else { p.line }));
                if e.dragged() {
                    self.look.cols[i] = (w[i] + e.drag_delta().x).clamp(60.0, 3000.0);
                }
                if e.double_clicked() {
                    self.look.cols[i] = WIDTHS[i];
                }
            }
            ui.painter().hline(hr.x_range(), hr.bottom(), Stroke::new(1.0, p.line));
            let mut a = ScrollArea::vertical().id_salt("rows").auto_shrink(false);
            if let Some(y) = jump {
                a = a.vertical_scroll_offset(y);
            }
            let o = a.show_rows(ui, ROW, self.rows.len(), |ui, range| {
                for i in range {
                    let (r, resp) = ui.allocate_exact_size(vec2(total.max(all.width()), ROW), Sense::click());
                    let on = self.sel.contains(&i);
                    resp.widget_info(|| WidgetInfo::selected(Role::Row, true, on, &self.rows[i].name));
                    let back = Rect::from_min_max(r.min + vec2(4.0, 1.0), pos2(r.left() + total.min(all.width() - 6.0).max(total - 4.0), r.bottom() - 1.0));
                    self.backdrop(ui, back, i, &resp);
                    let row = &self.rows[i];
                    let pale = self.pale(row);
                    let q = Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), Vec2::splat(16.0));
                    self.look.pics.paint(ui, q, pic_of(row), is_arc(&row.name), pale);
                    let cell = |k: usize| Rect::from_min_max(pos2(xs[k] + dx + 9.0, r.top()), pos2(xs[k + 1] + dx - 9.0, r.bottom()));
                    let nr = cell(0).with_min_x(r.left() + 38.0);
                    let editing = self.naming.as_ref().is_some_and(|n| n.0 == i);
                    if !editing {
                        write(ui, nr, &r7z_core::util::printable(&row.name), font(13.0), if pale { p.dim } else { p.ink }, Align::Min);
                    }
                    let c = p.dim;
                    let size = |v: Option<u64>| v.map_or(String::new(), kb);
                    for (k, (col, _)) in cols.iter().enumerate().skip(1) {
                        let (s, a) = match col {
                            Col::Time => (row.mtime.map_or(String::new(), sys::short_date), Align::Min),
                            Col::Kind => (row.kind(), Align::Min),
                            Col::Size => (size(row.size.filter(|s| !row.dir || *s > 0)), Align::Max),
                            Col::Packed => (size(row.packed.filter(|s| !row.dir || *s > 0)), Align::Max),
                            _ => (row.how(), Align::Min),
                        };
                        if !s.is_empty() {
                            write(ui, cell(k), &s, font(12.5), c, a);
                        }
                    }
                    if editing {
                        self.name_box(ui, nr.expand2(vec2(5.0, -3.0)), &mut done);
                    } else {
                        self.respond(i, &resp, &mut act);
                    }
                }
            });
            self.look.seen = (o.state.clamped_offset().y, o.inner_rect.height());
            self.look.across = 1;
            let end = o.inner_rect.top() + self.rows.len() as f32 * ROW - o.state.clamped_offset().y;
            self.void(ui, o.inner_rect.with_min_y(end.max(o.inner_rect.top())), &mut act);
        });
        if sort != self.sort {
            self.sort = sort;
            self.reload();
        }
        self.finish(&ctx, act, done);
    }
    fn tiles(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let (mut act, mut done) = (None, None);
        let all = ui.available_rect_before_wrap();
        let k = ((all.width() - 16.0) / CELL.x).floor().max(1.0) as usize;
        self.look.across = k;
        let mut a = ScrollArea::vertical().id_salt("tiles").auto_shrink(false);
        if std::mem::take(&mut self.scroll) {
            let (at, h) = self.look.seen;
            let y = (self.cursor.unwrap_or(0) / k) as f32 * CELL.y;
            a = a.vertical_scroll_offset(if self.cursor.is_none() || y < at { y } else if y + CELL.y > at + h { y + CELL.y - h } else { at });
        }
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let n = self.rows.len();
        let o = a.show_rows(ui, CELL.y, n.div_ceil(k), |ui, range| {
            for y in range {
                let (line, _) = ui.allocate_exact_size(vec2(all.width(), CELL.y), Sense::hover());
                for i in (y * k)..((y + 1) * k).min(n) {
                    let r = Rect::from_min_size(line.min + vec2(8.0 + (i % k) as f32 * CELL.x, 0.0), CELL).shrink(3.0);
                    let resp = ui.interact(r, Id::unique(("tile", i)), Sense::click());
                    let on = self.sel.contains(&i);
                    resp.widget_info(|| WidgetInfo::selected(Role::ListItem, true, on, &self.rows[i].name));
                    self.backdrop(ui, r, i, &resp);
                    let row = &self.rows[i];
                    let pale = self.pale(row);
                    self.look.pics.paint(ui, Rect::from_center_size(pos2(r.center().x, r.top() + 36.0), Vec2::splat(48.0)), pic_of(row), is_arc(&row.name), pale);
                    let t = Rect::from_min_max(pos2(r.left() + 5.0, r.top() + 68.0), r.max - vec2(5.0, 4.0));
                    if self.naming.as_ref().is_some_and(|n| n.0 == i) {
                        self.name_box(ui, t.with_max_y(t.top() + 24.0), &mut done);
                        continue;
                    }
                    let mut j = text::LayoutJob::simple(r7z_core::util::printable(&row.name).into_owned(), font(12.5), if pale { p.dim } else { p.ink }, t.width());
                    j.wrap.max_rows = 2;
                    j.wrap.break_anywhere = !row.name.contains([' ', '-']);
                    j.halign = Align::Center;
                    let g = ui.painter().layout_job(j);
                    ui.painter().galley(pos2(t.center().x, t.top()), g, p.ink);
                    self.respond(i, &resp.on_hover_text(&row_tip(&self.rows[i])), &mut act);
                }
            }
        });
        self.look.seen = (o.state.clamped_offset().y, o.inner_rect.height());
        let end = o.inner_rect.top() + n.div_ceil(k) as f32 * CELL.y - o.state.clamped_offset().y;
        self.void(ui, o.inner_rect.with_min_y(end.max(o.inner_rect.top())), &mut act);
        self.finish(&ctx, act, done);
    }
    fn finish(&mut self, ctx: &Context, act: Option<Act>, done: Option<(usize, String)>) {
        if let Some((i, t)) = done {
            if let Some(r) = self.rows.get(i) {
                let r = Row { name: r.name.clone(), path: r.path.clone(), method: String::new(), ..*r };
                self.rename(ctx, &r, &t);
                if let Some(i) = self.rows.iter().position(|r| r.name == t.trim()) {
                    self.sel = BTreeSet::from([i]);
                    self.cursor = Some(i);
                }
            }
        }
        if let Some(a) = act {
            self.perform(ctx, a);
        }
    }

    // -------------------------------------------------------------- details
    fn pane(&mut self, ui: &mut Ui) {
        let p = of(ui);
        let one = self.sel.first().copied().filter(|_| self.sel.len() == 1).and_then(|i| self.rows.get(i));
        let picked = one.is_some();
        let (name, kind, pic, arc) = match one {
            Some(r) => (r.name.clone(), r.kind(), pic_of(r), is_arc(&r.name)),
            None if self.sel.len() > 1 => (format!("{} items selected", self.sel.len()), String::new(), Pic::Ext(String::new()), false),
            None => {
                let n = self.rows.len();
                let c = if self.at_home() { String::new() } else { format!("{n} item{}", if n == 1 { "" } else { "s" }) };
                (Self::title(&self.dir, &self.levels), c, if self.levels.is_empty() { Pic::Folder } else { Pic::Ext(ext(&self.levels[0].o.title)) }, !self.levels.is_empty())
            }
        };
        let facts = self.facts();
        let ctx = ui.ctx().clone();
        let mut act = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            Frame::NONE.inner_margin(Margin::symmetric(18, 14)).show(ui, |ui| {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::hover());
                self.look.pics.paint(ui, Rect::from_center_size(r.center(), Vec2::splat(64.0)), pic, arc, false);
                ui.add(Label::new(RichText::new(&*r7z_core::util::printable(&name)).font(bold(14.5))).wrap().selectable(true));
                if !kind.is_empty() {
                    ui.colored_label(p.dim, kind);
                }
                if self.sel.is_empty() && self.levels.is_empty() {
                    if !self.at_home() {
                        ui.add_space(8.0);
                        ui.colored_label(p.dim, "Select a file to see more about it.");
                    }
                    return;
                }
                ui.add_space(6.0);
                if ui.add_sized([ui.available_width(), 32.0], Button::new("Extract")).clicked() {
                    act = Some(Act::Do(Ic::Extract));
                }
                ui.add_space(8.0);
                ui.label(RichText::new("Details").font(bold(13.0)));
                ui.spacing_mut().item_spacing.y = 2.0;
                for (k, v) in facts.iter().filter(|f| f.0 != "Name" || !picked) {
                    ui.add_space(5.0);
                    ui.label(RichText::new(k).size(11.5).color(p.dim));
                    let s: String = v.chars().take(600).collect();
                    ui.add(Label::new(RichText::new(&*r7z_core::util::printable(&s)).size(12.5)).wrap().selectable(true));
                }
            });
        });
        if let Some(a) = act {
            self.perform(&ctx, a);
        }
    }
    fn foot(&mut self, ui: &mut Ui) {
        let pal = of(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 14.0;
            let small = |s: String| RichText::new(s).size(12.0).color(pal.dim);
            if !self.at_home() {
                let n = self.rows.len();
                ui.label(small(format!("{n} item{}", if n == 1 { "" } else { "s" })));
                let p = self.picked();
                if !p.is_empty() {
                    let size: u64 = p.iter().filter_map(|r| r.size).sum();
                    let one = p.len() == 1;
                    ui.label(small(format!("{} item{} selected{}", p.len(), if one { "" } else { "s" }, if size > 0 { format!("  {}", human(size)) } else { String::new() })));
                }
                if let Some(l) = self.levels.last() {
                    ui.label(small(format!("{} archive", l.o.kind)));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (v, i, n) in [(true, Ic::Grid, "Large icons"), (false, Ic::List, "Details")] {
                    let (r, b) = flat(ui, vec2(26.0, 22.0), n, true, self.look.icons == v);
                    icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(13.0)), i, pal, true);
                    if b.on_hover_text(n).clicked() {
                        self.look.icons = v;
                        self.scroll = true;
                    }
                }
                ui.add_space(8.0);
                if !self.status.is_empty() {
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(small(self.status.clone()).color(pal.ink)).truncate()));
                }
            });
        });
    }

    // ------------------------------------------------------------- keyboard
    fn keys(&mut self, ctx: &Context) {
        let time = ctx.input(|i| i.time);
        if self.dlg.is_some() || self.job.is_some() || self.naming.is_some() || ctx.any_popup_open() {
            self.look.busy = time;
            return;
        }
        // These work from the search box as well.
        let hit = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let (alt, ctrl, both) = (Modifiers::ALT, Modifiers::COMMAND, Modifiers::COMMAND | Modifiers::SHIFT);
        if hit(ctrl, Key::Comma) {
            self.settings = Some(Settings::new(0));
        } else if hit(both, Key::N) {
            self.new_folder();
        } else if hit(ctrl, Key::T) {
            self.new_tab(PathBuf::new());
        } else if hit(ctrl, Key::W) {
            self.close_tab(ctx, self.tab);
        } else if hit(both, Key::Tab) {
            self.show_tab((self.tab + self.tabs.len() - 1) % self.tabs.len());
        } else if hit(ctrl, Key::Tab) {
            self.show_tab((self.tab + 1) % self.tabs.len());
        } else if hit(ctrl, Key::L) || hit(alt, Key::D) || hit(Modifiers::NONE, Key::F4) {
            self.typing = Some(true);
        } else if hit(ctrl, Key::F) || hit(ctrl, Key::E) || hit(Modifiers::NONE, Key::F3) {
            self.find = !self.at_home();
        } else if hit(alt | Modifiers::SHIFT, Key::P) {
            self.look.pane = !self.look.pane;
        }
        let (b, f) = ctx.input(|i| (i.pointer.button_pressed(PointerButton::Extra1), i.pointer.button_pressed(PointerButton::Extra2)));
        if b || hit(alt, Key::ArrowLeft) {
            self.travel(ctx, true);
        } else if f || hit(alt, Key::ArrowRight) {
            self.travel(ctx, false);
        } else if hit(alt, Key::ArrowUp) {
            self.up();
        }
        if hit(Modifiers::NONE, Key::F5) {
            self.reload();
        }
        if ctx.memory(|m| m.focused().is_some()) {
            self.look.busy = time;
            return;
        }
        if self.at_home() {
            return;
        }
        let n = self.rows.len();
        let k = self.look.across as i64;
        let page = (self.look.seen.1 / if k > 1 { CELL.y } else { ROW }).floor().max(1.0) as i64 * k;
        let (mut mv, mut act, mut typed, mut now) = (None, None, String::new(), 0.0);
        let mut m = Modifiers::NONE;
        ctx.input(|i| {
            m = i.modifiers;
            now = i.time;
            let c = self.cursor.map_or(-k, |c| c as i64);
            let mut steps = vec![(Key::ArrowDown, c + k), (Key::ArrowUp, c - k), (Key::PageDown, c + page), (Key::PageUp, c - page), (Key::Home, 0), (Key::End, n as i64 - 1)];
            if k > 1 {
                steps.extend([(Key::ArrowRight, c + 1), (Key::ArrowLeft, c - 1)]);
            }
            for (key, v) in steps {
                if i.key_pressed(key) {
                    mv = Some(v.clamp(0, n.max(1) as i64 - 1) as usize);
                }
            }
            for e in &i.events {
                act = match e {
                    Event::Copy => Some(Act::Do(Ic::Copy)),
                    Event::Cut => Some(Act::Do(Ic::Cut)),
                    // Of Ctrl+V with files on the clipboard only the release arrives.
                    Event::Key { key: Key::V, pressed, .. } => {
                        if *pressed || std::mem::take(&mut self.look.v) || now - self.look.busy < 0.5 {
                            self.look.v = *pressed;
                            continue;
                        }
                        Some(Act::Do(Ic::Paste))
                    }
                    Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.command && modifiers.shift => Some(Act::CopyPath),
                    Event::Key { key: Key::Enter, pressed: true, modifiers, .. } => Some(if modifiers.alt { Act::Do(Ic::Info) } else { Act::Open }),
                    Event::Key { key: Key::Delete, pressed: true, .. } => Some(Act::Do(Ic::Delete)),
                    Event::Key { key: Key::F2, pressed: true, .. } => Some(Act::Do(Ic::Rename)),
                    Event::Key { key: Key::Backspace, pressed: true, .. } => Some(Act::Do(Ic::Up)),
                    Event::Text(t) if !m.command && !m.alt => {
                        typed += t;
                        continue;
                    }
                    _ => continue,
                };
            }
        });
        if hit(ctrl, Key::A) {
            self.sel = (0..n).collect();
        }
        if hit(Modifiers::NONE, Key::Escape) {
            self.sel.clear();
        }
        // Letters go to the name that begins with them.
        if !typed.trim().is_empty() && n > 0 {
            let t = &mut self.look.typed;
            if now - t.1 > 1.0 {
                t.0.clear();
            }
            t.1 = now;
            t.0 += &typed.to_lowercase();
            // The same letter again goes to the next one.
            let mut w = t.0.clone();
            let c = w.chars().next().unwrap();
            let step = w.chars().all(|x| x == c);
            if step {
                w = c.to_string();
            }
            let from = self.cursor.map_or(0, |c| c + step as usize);
            mv = (0..n).map(|i| (from + i) % n).find(|i| self.rows[*i].name.to_lowercase().starts_with(&w)).or(mv);
        }
        if let Some(i) = mv.filter(|_| n > 0) {
            self.cursor = Some(i);
            if m.shift && typed.is_empty() {
                self.sel = (self.anchor.min(i)..=self.anchor.max(i)).collect();
            } else {
                self.anchor = i;
                self.sel = BTreeSet::from([i]);
            }
            self.scroll = true;
        }
        if let Some(a) = act {
            self.perform(ctx, a);
        }
    }
}
fn row_tip(r: &Row) -> String {
    let mut s = format!("{}\n{}", r.name, r.kind());
    if let Some(v) = r.size.filter(|_| !r.dir) {
        s += &format!("\nSize: {}", human(v));
    }
    if let Some(t) = r.mtime {
        s += &format!("\nDate modified: {}", sys::short_date(t));
    }
    s
}
/// Box around the address and the search.
fn field(ui: &Ui, r: Rect, p: &Pal, active: bool) {
    let c = if active { if p.dark { Color32::from_gray(31) } else { Color32::WHITE } } else { p.field };
    if active {
        // Only the frame: the text is already there.
        ui.painter().rect_stroke(r, 4.0, Stroke::new(1.0, p.field_line), StrokeKind::Inside);
        ui.painter().hline((r.left() + 3.0)..=(r.right() - 3.0), r.bottom() - 1.0, Stroke::new(2.0, p.accent));
    } else {
        ui.painter().rect(r, 4.0, c, Stroke::new(1.0, p.field_line), StrokeKind::Inside);
    }
}
fn pick(ui: &Ui, id: Id, a: usize, b: usize) {
    let mut s = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    s.cursor.set_char_range(Some(text::CCursorRange::two(text::CCursor::new(a), text::CCursor::new(b))));
    s.store(ui.ctx(), id);
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.settle();
        if sys::touch() && !self.one_shot {
            return self.touch_ui(ui);
        }
        if self.one_shot {
            CentralPanel::default().frame(Frame::NONE.fill(ui.visuals().window_fill)).show(ui, |_| {});
            self.dialogs(&ctx);
            self.job_ui(&ctx);
            return;
        }
        self.look.pics.poll(&ctx);
        if let Some(rx) = &self.look.coming {
            match rx.try_recv() {
                Ok(d) => {
                    self.look.drives = d;
                    self.look.coming = None;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.look.coming = None,
                _ => ctx.request_repaint_after(Duration::from_millis(60)),
            }
        }
        self.look.scripts.need(&ctx, self.rows.iter().map(|r| &*r.name));
        self.edges(&ctx);
        #[cfg(target_os = "macos")]
        self.arrived(&ctx);
        if self.settings.is_some() {
            self.settings_ui(ui);
            self.dialogs(&ctx);
            self.job_ui(&ctx);
            self.look.save();
            return;
        }
        self.keys(&ctx);
        let drop: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !drop.is_empty() && self.job.is_none() && self.dlg.is_none() {
            if !self.levels.is_empty() {
                self.add_inside(&ctx, drop);
            } else if drop.len() == 1 && drop[0].is_file() && is_arc(&drop[0].to_string_lossy()) {
                self.open_from(&ctx, drop[0].clone());
            } else {
                self.dlg = Some(add_dlg(drop, self.look.set.kind, &self.look.set));
            }
        }
        let p = of(ui);
        let bar = |c| Frame::NONE.fill(c);
        Panel::top("strip").exact_size(42.0).frame(bar(p.strip)).show_separator_line(false).show(ui, |ui| self.strip(ui));
        Panel::top("nav").exact_size(48.0).frame(bar(p.nav).inner_margin(Margin::symmetric(8, 0))).show_separator_line(false).show(ui, |ui| self.nav(ui));
        Panel::top("commands").exact_size(48.0).frame(bar(p.body).inner_margin(Margin::symmetric(8, 0))).show(ui, |ui| self.commands(ui));
        self.news_bar(ui);
        Panel::bottom("foot").exact_size(28.0).frame(bar(p.body).inner_margin(Margin::symmetric(14, 0))).show_separator_line(false).show(ui, |ui| self.foot(ui));
        let wide = ui.available_width();
        if wide > 680.0 {
            Panel::left("side").default_size(212.0).size_range(150.0..=380.0).resizable(true).frame(bar(p.body).inner_margin(Margin { left: 6, right: 6, top: 8, bottom: 0 })).show(ui, |ui| self.side(ui));
        }
        if self.look.pane && wide > 760.0 && !self.at_home() {
            Panel::right("details").default_size(270.0).size_range(200.0..=460.0).resizable(true).frame(bar(p.body)).show(ui, |ui| self.pane(ui));
        }
        CentralPanel::default().frame(bar(p.body)).show(ui, |ui| {
            if self.at_home() {
                self.home(ui);
            } else if self.look.icons {
                self.tiles(ui);
            } else {
                self.list(ui);
            }
        });
        self.dialogs(&ctx);
        self.job_ui(&ctx);
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            let q = ctx.layer_painter(LayerId::new(Order::Foreground, Id::unique("drop")));
            let r = ctx.content_rect();
            q.rect_filled(r, 0.0, Color32::from_black_alpha(120));
            q.text(r.center(), Align2::CENTER_CENTER, if self.levels.is_empty() { "Drop to open or compress" } else { "Drop to add to this archive" }, bold(20.0), Color32::WHITE);
        }
        let (maxed, down) = ctx.input(|i| (i.viewport().maximized.unwrap_or(false), i.pointer.any_down()));
        if !maxed && !down {
            self.look.size = ctx.content_rect().size().into();
        }
        if !down {
            self.look.save();
        }
    }
}
