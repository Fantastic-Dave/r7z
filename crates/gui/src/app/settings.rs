//! The Settings screen, and the window that picks which file types r7z opens.
use super::*;
use crate::look::{bold, flat, font, icon_button, of, write};

/// What the person has chosen, kept with the look of the window.
pub struct Prefs {
    /// Start page, the folder last open, or Downloads.
    pub start: usize,
    pub last: PathBuf,
    pub zoom: u32,
    /// Keep the list of archives opened lately.
    pub remember: bool,
    pub own: bool,
    over: usize,
    pub zone: bool,
    /// Open the folder once something is extracted.
    pub show: bool,
    /// Numbers in KINDS and LEVELS.
    pub kind: usize,
    pub level: usize,
    /// None for all processors.
    pub threads: usize,
    /// Look for a newer version once a day, and when that was last done.
    pub updates: bool,
    pub asked: u64,
}
impl Default for Prefs {
    fn default() -> Prefs {
        Prefs { start: 0, last: PathBuf::new(), zoom: 100, remember: true, own: true, over: 0, zone: true, show: false, kind: 0, level: 3, threads: 0, updates: true, asked: 0 }
    }
}
const OVER: [(Overwrite, &str); 5] = [(Overwrite::Ask, "Ask"), (Overwrite::Always, "Replace"), (Overwrite::Skip, "Skip"), (Overwrite::Rename, "Rename the new file"), (Overwrite::RenameOld, "Rename the old file")];
impl Prefs {
    pub fn overwrite(&self) -> Overwrite {
        OVER[self.over].0
    }
    pub fn read(&mut self, k: &str, v: &str) {
        let n = |max: usize| v.parse::<usize>().ok().filter(|n| *n < max);
        match k {
            "start" => self.start = n(3).unwrap_or(0),
            "last" => self.last = v.into(),
            "zoom" => self.zoom = n(301).unwrap_or(100).clamp(80, 200) as u32,
            "remember" => self.remember = v == "1",
            "own" => self.own = v == "1",
            "over" => self.over = n(OVER.len()).unwrap_or(0),
            "zone" => self.zone = v == "1",
            "show" => self.show = v == "1",
            // By name: the numbers change when formats are added.
            "format" => self.kind = KINDS.iter().position(|k| k.label == v).unwrap_or(0),
            "level" => self.level = n(LEVELS.len()).unwrap_or(3),
            "threads" => self.threads = n(1025).unwrap_or(0),
            "updates" => self.updates = v == "1",
            "asked" => self.asked = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    pub fn text(&self) -> String {
        format!(
            "start={}\nlast={}\nzoom={}\nremember={}\nown={}\nover={}\nzone={}\nshow={}\nformat={}\nlevel={}\nthreads={}\nupdates={}\nasked={}\n",
            self.start, self.last.display(), self.zoom, self.remember as u8, self.own as u8, self.over, self.zone as u8, self.show as u8, KINDS[self.kind].label, self.level, self.threads, self.updates as u8, self.asked
        )
    }
}

const PAGES: [(Ic, &str); 6] = [(Ic::Settings, "General"), (Ic::Extract, "Extracting"), (Ic::Add, "Compressing"), (Ic::Document, "File types"), (Ic::Download, "Updates"), (Ic::Info, "About")];
pub struct Settings {
    page: usize,
    menu: bool,
    types: usize,
    old: bool,
    said: String,
}
impl Settings {
    pub fn new(page: usize) -> Settings {
        let (t, here) = shell::associated();
        Settings { page, menu: shell::registered(), types: t.len(), old: !here, said: String::new() }
    }
}
/// A line of the settings: name, explanation, and something to set it with.
pub fn card(ui: &mut Ui, name: &str, about: &str, add: impl FnOnce(&mut Ui)) {
    let p = of(ui);
    if ui.available_width() < 420.0 {
        // On a phone, one below the other.
        Frame::NONE.fill(if p.dark { Color32::from_gray(43) } else { Color32::from_gray(251) }).stroke(Stroke::new(1.0, p.line)).corner_radius(5).inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(name).font(font(13.5)));
            if !about.is_empty() {
                ui.add(Label::new(RichText::new(about).font(font(12.0)).color(p.dim)).wrap());
            }
            ui.with_layout(Layout::right_to_left(Align::Min), add);
        });
        return;
    }
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 62.0), Sense::hover());
    ui.painter().rect(r, 5.0, if p.dark { Color32::from_gray(43) } else { Color32::from_gray(251) }, Stroke::new(1.0, p.line), StrokeKind::Inside);
    let mut c = ui.new_child(UiBuilder::new().max_rect(r.shrink2(vec2(16.0, 0.0))).layout(Layout::right_to_left(Align::Center)).id_salt(name));
    add(&mut c);
    let t = Rect::from_min_max(pos2(r.left() + 16.0, r.top() + 12.0), pos2(c.min_rect().left() - 12.0, r.top() + 30.0));
    if about.is_empty() {
        write(ui, t.translate(vec2(0.0, 10.0)), name, font(13.5), p.ink, Align::Min);
    } else {
        write(ui, t, name, font(13.5), p.ink, Align::Min);
        write(ui, t.translate(vec2(0.0, 20.0)), about, font(12.0), p.dim, Align::Min);
    }
}
/// A switch as in Windows 11.
pub fn switch(ui: &mut Ui, name: &str, on: &mut bool) -> bool {
    let p = of(ui);
    let (r, mut resp) = ui.allocate_exact_size(vec2(40.0, 20.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, name));
    let q = ui.painter();
    if *on {
        q.rect_filled(r, 10.0, p.accent);
        q.circle_filled(pos2(r.right() - 10.0, r.center().y), 6.0, p.on_accent);
    } else {
        q.rect_stroke(r, 10.0, Stroke::new(1.0, p.dim), StrokeKind::Inside);
        q.circle_filled(pos2(r.left() + 10.0, r.center().y), 5.0, p.dim);
    }
    if resp.has_focus() {
        q.rect_stroke(r.expand(3.0), 12.0, Stroke::new(1.5, p.ink), StrokeKind::Outside);
    }
    write(ui, Rect::from_min_max(r.min - vec2(40.0, 0.0), pos2(r.left() - 10.0, r.bottom())), if *on { "On" } else { "Off" }, font(12.5), p.ink, Align::Max);
    ui.add_space(34.0);
    resp.changed()
}
fn select<T: PartialEq + Copy>(ui: &mut Ui, id: &str, v: &mut T, all: &[(T, &str)]) -> bool {
    let old = *v;
    pull(id).width(190.0).height(360.0).selected_text(all.iter().find(|x| x.0 == *v).map_or("", |x| x.1)).show_ui(ui, |ui| {
        for (x, n) in all {
            ui.selectable_value(v, *x, *n);
        }
    });
    *v != old
}

impl App {
    pub fn settings_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let Some(mut s) = self.settings.take() else { return };
        let p = of(ui);
        let mut stay = !(self.dlg.is_none() && !ctx.any_popup_open() && ctx.input(|i| i.key_pressed(Key::Escape)));
        let bar = |c| Frame::NONE.fill(c);
        let tab = self.tab;
        let tabs = self.tabs.len();
        if !sys::touch() {
            Panel::top("strip").exact_size(42.0).frame(bar(p.strip)).show_separator_line(false).show(ui, |ui| self.strip(ui));
        }
        // Choosing or opening a tab leaves the settings.
        stay &= self.tab == tab && self.tabs.len() == tabs;
        let wide = ui.available_width() > 640.0;
        Panel::left("pages").exact_size(if wide { 220.0 } else { 56.0 }).frame(bar(p.nav).inner_margin(Margin { left: 8, right: 8, top: 10, bottom: 8 })).show_separator_line(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                if icon_button(ui, Ic::Back, "Back (Esc)", true).clicked() {
                    stay = false;
                }
                if wide {
                    ui.label(RichText::new("Settings").font(bold(15.0)));
                }
            });
            ui.add_space(8.0);
            ui.spacing_mut().item_spacing.y = 3.0;
            for (i, (c, n)) in PAGES.iter().enumerate() {
                let (r, resp) = flat(ui, vec2(ui.available_width(), 36.0), n, true, s.page == i);
                if s.page == i {
                    ui.painter().rect_filled(Rect::from_center_size(pos2(r.left() + 1.5, r.center().y), vec2(3.0, 16.0)), 2.0, p.accent);
                }
                icons::line(ui.painter(), Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), Vec2::splat(17.0)), *c, p, true);
                if wide {
                    write(ui, Rect::from_min_max(pos2(r.left() + 42.0, r.top()), r.max), n, font(13.0), p.ink, Align::Min);
                }
                if resp.clicked() {
                    s.page = i;
                    s.said.clear();
                }
            }
        });
        CentralPanel::default().frame(bar(p.body)).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                Frame::NONE.inner_margin(if sys::touch() { Margin::symmetric(14, 14) } else { Margin { left: 28, right: 28, top: 18, bottom: 24 } }).show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(860.0));
                    ui.spacing_mut().item_spacing.y = 5.0;
                    ui.label(RichText::new(PAGES[s.page].1).font(bold(22.0)));
                    ui.add_space(8.0);
                    match s.page {
                        0 => self.general(ui, &mut s),
                        1 => self.extracting(ui),
                        2 => self.compressing(ui),
                        3 => self.file_types(ui, &mut s),
                        4 => self.updates(ui),
                        _ => {
                            ui.label(format!("r7z {}", env!("CARGO_PKG_VERSION")));
                            ui.label("A file archiver written in Rust, after 7-Zip by Igor Pavlov. Not made or endorsed by the 7-Zip project.");
                            ui.label("GNU LGPL 2.1 or later. The RAR decoder follows the unRAR licence: it may not be used to make a RAR compressor.");
                            ui.add_space(8.0);
                            ui.label(format!("{} formats can be opened.", r7z_core::fmt::FORMATS.len()));
                            if let Some(d) = r7z_core::fmt::keys::home() {
                                ui.add(Label::new(format!("Settings, keys and name lists are kept in {}", d.display())).selectable(true));
                            }
                        }
                    }
                    if !s.said.is_empty() {
                        ui.add_space(6.0);
                        ui.label(&s.said);
                    }
                });
            });
        });
        if stay {
            self.settings = Some(s);
        } else {
            self.focus = true;
            self.reload();
        }
    }
    fn general(&mut self, ui: &mut Ui, s: &mut Settings) {
        let l = &mut self.look;
        card(ui, "Theme", "", |ui| {
            if select(ui, "theme", &mut l.theme, &[(ThemePreference::System, if cfg!(windows) { "Same as Windows" } else { "Same as the system" }), (ThemePreference::Light, "Light"), (ThemePreference::Dark, "Dark")]) {
                ui.ctx().set_theme(l.theme);
            }
        });
        card(ui, "Size of text and buttons", "On top of the scaling the system does", |ui| {
            if select(ui, "zoom", &mut l.set.zoom, &[(80, "80%"), (90, "90%"), (100, "100%"), (110, "110%"), (125, "125%"), (150, "150%"), (175, "175%"), (200, "200%")]) {
                ui.ctx().set_zoom_factor(l.set.zoom as f32 / 100.0);
            }
        });
        card(ui, "When r7z starts, show", "", |ui| {
            select(ui, "start", &mut l.set.start, &[(0, "Home"), (1, "The folder last open"), (2, "Downloads")]);
        });
        card(ui, "Show files as", "", |ui| {
            select(ui, "icons", &mut l.icons, &[(false, "Details"), (true, "Large icons")]);
        });
        card(ui, "Details pane", "Facts about the selected file at the right", |ui| {
            switch(ui, "Details pane", &mut l.pane);
        });
        card(ui, "Hidden items", "Show files that the system hides", |ui| {
            if switch(ui, "Hidden items", &mut l.hidden) {
                self.hidden = l.hidden;
            }
        });
        card(ui, "Remember recent archives", "Listed on the Home page. Turning this off clears the list", |ui| {
            if switch(ui, "Remember recent archives", &mut l.set.remember) && !l.set.remember {
                l.recent.clear();
            }
        });
        if cfg!(windows) {
            card(ui, "Explorer's right-click menu", "In Windows 11 it is under Show more options", |ui| {
                let mut on = s.menu;
                if switch(ui, "Explorer's right-click menu", &mut on) {
                    match if on { shell::register() } else { shell::unregister() } {
                        Ok(()) => s.menu = on,
                        Err(e) => s.said = format!("The menu could not be changed: {e}"),
                    }
                }
            });
        }
    }
    fn extracting(&mut self, ui: &mut Ui) {
        let l = &mut self.look.set;
        card(ui, "A folder for each archive", "Suggest a new folder named after the archive", |ui| {
            switch(ui, "A folder for each archive", &mut l.own);
        });
        card(ui, "If a file exists already", "", |ui| {
            let all: Vec<(usize, &str)> = OVER.iter().enumerate().map(|(i, o)| (i, o.1)).collect();
            select(ui, "over", &mut l.over, &all);
        });
        card(ui, "Open the folder afterwards", "", |ui| {
            switch(ui, "Open the folder afterwards", &mut l.show);
        });
        if cfg!(windows) {
            card(ui, "Mark files from the internet", "Windows then warns before it runs programs out of downloaded archives", |ui| {
                switch(ui, "Mark files from the internet", &mut l.zone);
            });
        }
    }
    fn compressing(&mut self, ui: &mut Ui) {
        let l = &mut self.look.set;
        card(ui, "Usual format", "What the Compress window starts with", |ui| {
            let all: Vec<(usize, &str)> = KINDS.iter().enumerate().map(|(i, k)| (i, k.label)).collect();
            select(ui, "kind", &mut l.kind, &all);
        });
        card(ui, "Usual level", "Higher makes smaller files and takes longer", |ui| {
            let all: Vec<(usize, &str)> = LEVELS.iter().enumerate().map(|(i, k)| (i, k.1)).collect();
            select(ui, "level", &mut l.level, &all);
        });
        card(ui, "Processors to use", "Fewer keeps the computer quicker for other work, and takes less memory", |ui| {
            let mx = r7z_core::util::cpus();
            let names: Vec<String> = (0..=mx).map(|n| if n == 0 { format!("All ({mx})") } else { n.to_string() }).collect();
            let all: Vec<(usize, &str)> = names.iter().enumerate().map(|(i, n)| (i, &**n)).collect();
            l.threads = l.threads.min(mx);
            select(ui, "threads", &mut l.threads, &all);
        });
    }
    fn file_types(&mut self, ui: &mut Ui, s: &mut Settings) {
        #[cfg(target_os = "android")]
        return self.parts(ui, s);
        #[cfg(not(target_os = "android"))]
        self.list_types(ui, s)
    }
    /// Android asks which app to use. Here is what it may ask for.
    #[cfg(target_os = "android")]
    fn parts(&mut self, ui: &mut Ui, s: &mut Settings) {
        ui.add(Label::new("Offer r7z when another app opens or shares these files. Android then asks which app to use: pick r7z, and Always if it lets you.").wrap());
        ui.add_space(6.0);
        let id = Id::unique("parts");
        // Asking Android at every frame would be a waste.
        let mut on = ui.ctx().data(|d| d.get_temp::<Vec<bool>>(id)).unwrap_or_else(crate::droid::parts);
        for (i, (_, name, _)) in crate::kinds::PARTS.iter().enumerate() {
            let about = match types::groups().iter().find(|g| g.name == *name) {
                Some(g) if g.shared => "Types that other apps use too, such as jar, apk, docx, pdf and epub".into(),
                Some(g) => format!("{} types: {} and others", g.types.len(), g.types.iter().take(5).map(|t| t.0).collect::<Vec<_>>().join(", ")),
                None => "Many apps hand over rarer formats without saying what they are".into(),
            };
            card(ui, name, &about, |ui| {
                if switch(ui, name, &mut on[i]) {
                    s.said.clear();
                    if let Err(e) = crate::droid::set_part(i, on[i]) {
                        s.said = format!("That did not work: {e}");
                        on = crate::droid::parts();
                    }
                }
            });
        }
        ui.ctx().data_mut(|d| d.insert_temp(id, on));
    }
    #[cfg(not(target_os = "android"))]
    fn list_types(&mut self, ui: &mut Ui, s: &mut Settings) {
        if self.dlg.is_none() {
            // Back from the window below, or just arrived.
            if ui.ctx().data_mut(|d| std::mem::take(d.get_temp_mut_or_default::<bool>(Id::unique("types changed")))) {
                let page = s.page;
                *s = Settings::new(page);
            }
        }
        let n = s.types;
        let word = if cfg!(windows) { "is offered for" } else { "opens" };
        let about = if s.old { "Set up for another copy of r7z. Choose again to use this one".into() } else if n == 0 { "No file types chosen yet".into() } else { format!("r7z {word} {n} file types") };
        card(ui, "File associations", &about, |ui| {
            if ui.add_sized([150.0, 32.0], Button::new("Choose file types...")).clicked() {
                self.dlg = Some(Dlg::Types(Types::new()));
            }
        });
        if !cfg!(windows) {
            ui.add_space(4.0);
            ui.add(Label::new(RichText::new(if cfg!(target_os = "macos") { "This is for your account only. A type goes back to another program when you untick it here, or with Get Info > Open with > Change All in Finder." } else { "This is for your account only. A type goes back to the program it had before when you untick it here, or in your desktop's own settings." }).weak()).wrap());
            return;
        }
        card(ui, "Default apps in Windows", "Where Windows keeps the program that opens each type", |ui| {
            if ui.add_enabled(n > 0, Button::new("Open").min_size(vec2(150.0, 32.0))).clicked() {
                if let Err(e) = shell::choose() {
                    s.said = format!("Windows' settings did not open: {e}. Open Settings, Apps, Default apps, and look for r7z.");
                }
            }
        });
        ui.add_space(4.0);
        ui.weak("Types that no program opens yet go to r7z at once. For the rest, Windows 10 and 11 let only you change the program, in their own settings: r7z signs up for the types you choose, then takes you there to confirm.");
    }
}

/// What opens each type now: its name, and whether that is r7z.
type Openers = HashMap<&'static str, (String, bool)>;
/// The window with the list of file types.
pub struct Types {
    on: BTreeSet<&'static str>,
    was: BTreeSet<&'static str>,
    now: Openers,
    /// Asking the system about hundreds of types takes a moment.
    coming: Option<std::sync::mpsc::Receiver<Openers>>,
    asked: f64,
    find: String,
    group: usize,
    done: bool,
    said: String,
}
impl Types {
    pub fn new() -> Types {
        let have: std::collections::HashSet<String> = shell::associated().0.into_iter().collect();
        let was: BTreeSet<_> = types::all().map(|t| t.0).filter(|t| have.contains(*t)).collect();
        let mut on = was.clone();
        // Nothing chosen yet. A Mac gives r7z what nobody else opens by itself.
        if was.is_empty() || cfg!(target_os = "macos") && !["zip", "7z", "gz", "tar"].iter().any(|t| was.contains(t)) {
            on.extend(types::usual());
        }
        Types { on, was, now: Default::default(), coming: None, asked: -10.0, find: String::new(), group: 0, done: false, said: String::new() }
    }
    fn ask(&mut self, ctx: &Context) {
        if let Some(r) = self.coming.as_ref().and_then(|c| c.try_recv().ok()) {
            self.now = r;
            self.coming = None;
        }
        // Again now and then: the answer changes in Windows' settings.
        let time = ctx.input(|i| i.time);
        if self.coming.is_none() && time - self.asked > 3.0 {
            self.asked = time;
            let (tx, rx) = std::sync::mpsc::channel();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(shell::openers());
                c.request_repaint();
            });
            self.coming = Some(rx);
        }
        ctx.request_repaint_after(Duration::from_secs(3));
    }
    /// Draws it, and says whether it is finished with.
    pub fn show(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        self.ask(&ctx);
        ui.set_width(640.0_f32.min(ctx.content_rect().width() - 44.0));
        ui.heading("File associations");
        ui.horizontal(|ui| {
            ui.label("Tick the types r7z should open.");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(edit(&mut self.find).hint_text("Find a type").desired_width(160.0)));
        });
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for (i, g) in types::groups().iter().enumerate() {
                let n = g.types.iter().filter(|t| self.on.contains(t.0)).count();
                if ui.selectable_label(self.group == i && self.find.is_empty(), format!("{} ({n}/{})", g.name, g.types.len())).clicked() {
                    self.group = i;
                    self.find.clear();
                }
            }
        });
        let f = self.find.trim().trim_start_matches('.').to_lowercase();
        let list: Vec<_> = types::groups().iter().enumerate().filter(|(i, _)| !f.is_empty() || *i == self.group).flat_map(|(_, g)| &g.types).filter(|t| f.is_empty() || t.0.contains(&f) || t.1.to_lowercase().contains(&f)).collect();
        let shared = f.is_empty() && types::groups()[self.group].shared;
        if shared {
            ui.add(Label::new(RichText::new(if cfg!(windows) { "Windows or other programs use these too. Tick one only if r7z should open it instead of them." } else { "Other programs use these too. Tick one only if r7z should open it instead of them." }).color(p.dim)).wrap());
        }
        let tall = (ctx.content_rect().height() - 360.0).clamp(90.0, 380.0);
        Frame::NONE.stroke(Stroke::new(1.0, p.line)).corner_radius(4).inner_margin(Margin::same(4)).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical().id_salt((self.group, f.is_empty())).max_height(tall).min_scrolled_height(tall).auto_shrink(false).show_rows(ui, 30.0, list.len(), |ui, rows| {
                for t in &list[rows] {
                    let mut on = self.on.contains(t.0);
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, 4.0, p.hover);
                    }
                    let mut c = ui.new_child(UiBuilder::new().max_rect(r.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)).id_salt(t.0));
                    let hit = c.checkbox(&mut on, format!(".{}", t.0)).changed();
                    if resp.clicked() {
                        on = !on;
                    }
                    if hit || resp.clicked() {
                        if on { self.on.insert(t.0) } else { self.on.remove(t.0) };
                        self.done = false;
                    }
                    write(ui, Rect::from_min_max(pos2(r.left() + 125.0, r.top()), pos2(r.left() + 335.0, r.bottom())), t.1, font(13.0), p.ink, Align::Min);
                    let q = Rect::from_min_max(pos2(r.left() + 345.0, r.top()), pos2(r.right() - 6.0, r.bottom()));
                    match self.now.get(t.0) {
                        None => {}
                        Some((_, true)) => drop(write(ui, q, "Opens with r7z", font(12.5), p.accent, Align::Min)),
                        Some((n, _)) if n.is_empty() => drop(write(ui, q, "No program chosen", font(12.5), p.off, Align::Min)),
                        Some((n, _)) => drop(write(ui, q, &format!("Opens with {n}"), font(12.5), p.dim, Align::Min)),
                    }
                }
                if list.is_empty() {
                    ui.weak("No such type here");
                }
            });
        });
        ui.horizontal(|ui| {
            if ui.button("Tick these").clicked() {
                self.on.extend(list.iter().map(|t| t.0));
                self.done = false;
            }
            if ui.button("Untick these").clicked() {
                list.iter().for_each(|t| drop(self.on.remove(t.0)));
                self.done = false;
            }
            ui.separator();
            if ui.button("All but shared types").clicked() {
                self.on.extend(types::usual());
                self.done = false;
            }
            if ui.button("None").clicked() {
                self.on.clear();
                self.done = false;
            }
            ui.weak(format!("{} of {}", self.on.len(), types::all().count()));
        });
        ui.add_space(2.0);
        ui.add(Label::new(if !self.said.is_empty() { &*self.said } else if !cfg!(windows) { "The ticked types will open with r7z in your account." } else { "Types without a program open with r7z at once. For the others Windows shows its page for r7z next, where you confirm." }).wrap());
        let (y, n) = buttons(ui, if self.on.is_empty() { "Remove" } else if cfg!(windows) { "Continue" } else { "Apply" }, if self.done { "Close" } else { "Cancel" });
        if y {
            let v: Vec<String> = self.on.iter().map(|t| t.to_string()).collect();
            let r = if self.on != self.was || !shell::associated().1 { shell::associate(&v) } else { Ok(()) };
            self.now = shell::openers();
            let rest = self.on.iter().filter(|t| !self.now.get(*t).is_some_and(|o| o.1)).count();
            self.said = match r.and_then(|_| if rest == 0 { Ok(()) } else { shell::choose() }) {
                Err(e) => format!("That did not work: {e}"),
                Ok(()) if v.is_empty() => "r7z is no longer set for any type.".into(),
                Ok(()) if rest == 0 => "Done: all of these types open with r7z.".into(),
                Ok(()) if !cfg!(windows) => format!("{} types open with r7z now. The system kept another program for the other {rest}, as the list shows.", self.on.len() - rest),
                Ok(()) => format!("{} types open with r7z now. The other {rest} belong to another program: on Windows' page, press Set default at the top (Set defaults by app on Windows 10), or pick r7z for single types. This list follows along.", self.on.len() - rest),
            };
            self.was = self.on.clone();
            self.done = true;
            self.asked = -10.0;
            ctx.data_mut(|d| d.insert_temp(Id::unique("types changed"), true));
        }
        n
    }
}
