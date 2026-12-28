//! The window on phones and tablets: larger rows, a tap opens, a long press
//! selects, and what can be done with a selection is at the bottom.
use super::*;

const LINE: f32 = 58.0;

impl App {
    pub fn touch_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let bar = |c| Frame::NONE.fill(c);
        self.back_key(&ctx);
        self.follow(&ctx);
        let [top, bottom, left, right] = sys::insets(&ctx);
        Panel::top("inset").exact_size(top).frame(bar(p.nav)).show_separator_line(false).show(ui, |_| {});
        Panel::bottom("outset").exact_size(bottom).frame(bar(p.nav)).show_separator_line(false).show(ui, |_| {});
        if left > 0.0 {
            Panel::left("left inset").exact_size(left).resizable(false).frame(bar(p.nav)).show_separator_line(false).show(ui, |_| {});
        }
        if right > 0.0 {
            Panel::right("right inset").exact_size(right).resizable(false).frame(bar(p.nav)).show_separator_line(false).show(ui, |_| {});
        }
        if !self.allowed {
            self.allowed = sys::allowed();
            if !self.allowed {
                CentralPanel::default().frame(bar(p.body).inner_margin(24)).show(ui, |ui| self.ask_access(ui));
                ctx.request_repaint_after(Duration::from_millis(500));
                return;
            }
            self.look.refresh();
            self.look.folders = FOLDERS.iter().enumerate().filter_map(|(i, (c, n))| Some((*c, *n, sys::known(i)?))).collect();
            self.reload();
        }
        if self.job.is_none() && self.dlg.is_none() {
            if let Some(f) = sys::incoming() {
                self.settings = None;
                self.receive(&ctx, f);
            }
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
        if self.settings.is_some() {
            self.settings_ui(ui);
        } else {
            Panel::top("nav").exact_size(56.0).frame(bar(p.nav).inner_margin(Margin::symmetric(6, 0))).show_separator_line(false).show(ui, |ui| self.touch_bar(ui));
            self.news_bar(ui);
            self.touch_acts(ui);
            self.touch_said(ui);
            CentralPanel::default().frame(bar(p.body)).show(ui, |ui| {
                if self.at_home() {
                    self.home(ui);
                } else if self.look.icons {
                    self.tiles(ui);
                } else {
                    self.touch_list(ui);
                }
            });
        }
        self.dialogs(&ctx);
        self.job_ui(&ctx);
        self.look.save();
    }
    /// Keeps up with the system: dark or light, and which way up.
    fn follow(&self, ctx: &Context) {
        if let Some(d) = sys::dark() {
            let t = if d { Theme::Dark } else { Theme::Light };
            if ctx.options(|o| o.fallback_theme) != t {
                ctx.options_mut(|o| o.fallback_theme = t);
                ctx.request_repaint();
            }
        }
        let id = Id::unique("follow");
        let now = (ctx.global_style().visuals.dark_mode, ctx.content_rect().size());
        let (last, at) = ctx.data(|d| d.get_temp::<(Option<(bool, Vec2)>, f64)>(id)).unwrap_or_default();
        let time = ctx.input(|i| i.time);
        if last != Some(now) {
            if last.map(|l| l.0) != Some(now.0) {
                sys::bars(now.0);
            }
            ctx.data_mut(|d| d.insert_temp(id, (Some(now), time)));
        }
        // Where the system's bars are is only known a little after a turn.
        if last != Some(now) || time - at < 1.5 {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
    /// The system's way back: out of whatever is open, then up, then out.
    fn back_key(&mut self, ctx: &Context) {
        if !ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::BrowserBack)) {
            return;
        }
        if self.job.is_some() || self.dlg.is_some() || self.settings.is_some() || self.naming.is_some() || ctx.any_popup_open() {
            // All of these know Escape.
            let e = |pressed| Event::Key { key: Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
            ctx.input_mut(|i| i.events.extend([e(true), e(false)]));
        } else if self.seek {
            self.unseek();
        } else if !self.sel.is_empty() {
            self.sel.clear();
        } else if self.at_home() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        } else {
            self.touch_up();
        }
    }
    fn unseek(&mut self) {
        self.seek = false;
        if !self.filter.is_empty() {
            self.filter.clear();
            self.reload();
        }
    }
    /// Up, but not above what belongs to the person.
    fn touch_up(&mut self) {
        self.sel.clear();
        if self.levels.is_empty() && self.look.drives.iter().any(|d| d.path == self.dir) {
            self.visit(Go::Dir(PathBuf::new()));
        } else {
            self.up();
        }
        self.sel.clear();
    }
    fn receive(&mut self, ctx: &Context, get: Box<dyn FnOnce(&Path) -> r7z_core::Result<PathBuf> + Send>) {
        self.levels.clear();
        self.sel.clear();
        self.after = None;
        if let Some(d) = sys::known(1) {
            self.dir = d;
        }
        self.job = Some(Job::spawn(ctx, "Opening", true, move |c| {
            let t = TempDir::new()?;
            let p = get(&t.0)?;
            let mut o = ops::open_file(&p, c)?;
            // A copy: changes to it would be lost, so it is only to be read.
            o.path = None;
            o.temp = Some(t);
            Ok(Outcome::Opened(o))
        }));
    }
    fn ask_access(&mut self, ui: &mut Ui) {
        ui.add_space(ui.available_height() * 0.18);
        ui.vertical_centered(|ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(64.0), Sense::hover());
            icons::file(ui.painter(), r, true, false, of(ui).dark);
            ui.add_space(12.0);
            ui.label(RichText::new("r7z needs to see your files").font(bold(19.0)));
            ui.add_space(6.0);
            ui.add(Label::new("To open archives, unpack them and make new ones, r7z works with the files on this device. Nothing leaves it.").wrap());
            ui.add_space(4.0);
            ui.add(Label::new("Android shows a page next: allow access to all files there, then come back.").wrap());
            ui.add_space(16.0);
            if ui.add_sized([220.0, 44.0], Button::new(RichText::new("Continue").color(of(ui).on_accent)).fill(of(ui).accent)).clicked() {
                sys::ask_access();
            }
        });
    }
    fn touch_bar(&mut self, ui: &mut Ui) {
        let p = of(ui);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let home = self.at_home();
            if self.seek {
                if big(ui, Ic::Back, "Close the search").clicked() {
                    self.unseek();
                }
                let id = Id::unique("search");
                let t = ui.add_sized([ui.available_width() - 6.0, 40.0], edit(&mut self.filter).id(id).hint_text("Search here"));
                if std::mem::take(&mut self.find) {
                    t.request_focus();
                }
                if t.changed() {
                    self.reload();
                    self.sel.clear();
                }
                return;
            }
            if home {
                ui.add_space(10.0);
            } else if big(ui, Ic::Back, "Up one level").clicked() {
                self.touch_up();
            }
            let w = ui.available_width() - if home { 46.0 } else { 3.0 * 46.0 };
            let (r, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
            if home {
                write(ui, r, "r7z", bold(20.0), p.ink, Align::Min);
            } else {
                let c = self.crumbs();
                let above: Vec<&str> = c[..c.len().saturating_sub(1)].iter().map(|c| &*c.0).collect();
                write(ui, r.with_max_y(r.top() + 28.0), &r7z_core::util::printable(c.last().map_or("", |c| &*c.0)), bold(16.0), p.ink, Align::Min);
                write(ui, r.with_min_y(r.top() + 26.0).with_max_y(r.top() + 44.0), &above.join(" › "), font(12.0), p.dim, Align::Min);
                let mut go = None;
                popup(&resp, 260.0, |ui| {
                    if item(ui, Some(Ic::Home), "Home", "", true) {
                        go = Some(Go::Dir(PathBuf::new()));
                    }
                    for (n, g) in &c {
                        if item(ui, Some(Ic::Folder), n, "", true) {
                            go = Some(g.clone());
                        }
                    }
                });
                if let Some(g) = go {
                    self.sel.clear();
                    self.visit(g);
                }
                if big(ui, Ic::Search, "Search").clicked() {
                    self.seek = true;
                    self.find = true;
                }
                let b = big(ui, Ic::Sort, "Sort");
                popup(&b, 200.0, |ui| self.sort_menu(ui));
            }
            let mut act = None;
            let b = big(ui, Ic::More, "More");
            popup(&b, 250.0, |ui| {
                if !home {
                    if self.levels.is_empty() && item(ui, Some(Ic::Folder), "New folder", "", true) {
                        act = Some(Act::NewFolder);
                    }
                    for (v, i, n) in [(true, Ic::Grid, "Large icons"), (false, Ic::List, "Details")] {
                        if self.look.icons != v && item(ui, Some(i), n, "", true) {
                            self.look.icons = v;
                        }
                    }
                    if item(ui, self.hidden.then_some(Ic::Check), "Hidden items", "", true) {
                        self.hidden = !self.hidden;
                        self.look.hidden = self.hidden;
                        self.reload();
                    }
                }
                self.more_menu(ui, &mut act);
            });
            if let Some(a) = act {
                self.perform(&ui.ctx().clone(), a);
            }
        });
    }
    /// What can be done now, within reach of the thumb.
    fn touch_acts(&mut self, ui: &mut Ui) {
        let (inside, n) = (!self.levels.is_empty(), self.sel.len());
        let w = self.writable();
        let picked = self.picked();
        let arcs = n > 0 && picked.iter().all(|r| !r.dir && is_arc(&r.name));
        let mut v: Vec<(Ic, &str, Act)> = vec![];
        if n > 0 {
            if inside || arcs {
                v.push((Ic::Extract, "Extract", Act::Do(Ic::Extract)));
            }
            if !inside {
                v.push((Ic::Add, "Compress", Act::Do(Ic::Add)));
                v.push((Ic::Cut, "Move", Act::Do(Ic::Cut)));
                v.push((Ic::Copy, "Copy", Act::Do(Ic::Copy)));
            }
            if !inside || w {
                v.push((Ic::Delete, "Delete", Act::Do(Ic::Delete)));
            }
        } else if self.clip.is_some() && self.can_paste() {
            v.push((Ic::Paste, if inside { "Add here" } else { "Put here" }, Act::Do(Ic::Paste)));
        } else if inside {
            v.push((Ic::Extract, "Extract all", Act::Do(Ic::Extract)));
            v.push((Ic::Test, "Test", Act::Do(Ic::Test)));
            v.push((Ic::Info, "Details", Act::Do(Ic::Info)));
        }
        if v.is_empty() {
            return;
        }
        let p = of(ui);
        let ctx = ui.ctx().clone();
        let mut act = None;
        Panel::bottom("acts").exact_size(60.0).frame(Frame::NONE.fill(p.nav).inner_margin(Margin::symmetric(6, 0))).show(ui, |ui| {
            let more = n > 0;
            let drop = n == 0 && self.clip.is_some();
            let k = v.len() + (more || drop) as usize;
            let w = ui.available_width() / k as f32;
            let button = |ui: &mut Ui, i: Ic, s: &str| {
                let (r, resp) = flat(ui, vec2(w, 60.0), s, true, false);
                icons::line(ui.painter(), Rect::from_center_size(pos2(r.center().x, r.top() + 22.0), Vec2::splat(20.0)), i, p, true);
                write(ui, r.with_min_y(r.top() + 38.0).with_max_y(r.top() + 54.0), s, font(11.5), p.ink, Align::Center);
                resp
            };
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, s, a) in v {
                    if button(ui, i, s).clicked() {
                        act = Some(a);
                    }
                }
                if drop && button(ui, Ic::Close, "Cancel").clicked() {
                    self.clip = None;
                    self.status.clear();
                }
                if more {
                    let b = button(ui, Ic::More, "More");
                    popup(&b, 270.0, |ui| self.row_menu(ui, &mut act));
                }
            });
        });
        if let Some(a) = act {
            let keep = matches!(a, Act::Do(Ic::Rename | Ic::Delete | Ic::Info));
            let copied = matches!(a, Act::Do(Ic::Cut | Ic::Copy));
            self.perform(&ctx, a);
            if copied {
                self.status = "Now go to the folder it should go to".into();
            }
            if !keep && self.dlg.is_none() {
                self.sel.clear();
            }
        }
    }
    /// The line at the foot of the window, for a few seconds.
    fn touch_said(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let n = self.sel.len();
        let id = Id::unique("said");
        let now = ctx.input(|i| i.time);
        let (s, t) = ctx.data(|d| d.get_temp::<(String, f64)>(id)).unwrap_or_default();
        if s != self.status {
            ctx.data_mut(|d| d.insert_temp(id, (self.status.clone(), now)));
        } else if !s.is_empty() && now - t > 5.0 {
            self.status.clear();
        }
        let s = if n > 0 { format!("{n} selected") } else { self.status.clone() };
        if s.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(1));
        let p = of(ui);
        Panel::bottom("said").exact_size(30.0).frame(Frame::NONE.fill(p.nav).inner_margin(Margin::symmetric(16, 0))).show_separator_line(false).show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.add(Label::new(RichText::new(s).size(12.5)).truncate());
            });
        });
    }
    /// A tap opens, or adds to the selection once there is one.
    pub fn touched(&mut self, i: usize, resp: &Response, act: &mut Option<Act>) {
        if resp.long_touched() || resp.secondary_clicked() {
            if !self.sel.remove(&i) {
                self.sel.insert(i);
            }
            self.cursor = None;
        } else if resp.clicked() {
            // The picture at the left is a handle for selecting.
            let left = resp.interact_pointer_pos().is_some_and(|q| q.x < resp.rect.left() + 54.0) && !self.look.icons;
            if self.sel.is_empty() && !left {
                self.sel = BTreeSet::from([i]);
                *act = Some(Act::Open);
            } else if !self.sel.remove(&i) {
                self.sel.insert(i);
            }
            self.cursor = None;
        }
    }
    fn touch_list(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let (mut act, mut done) = (None, None);
        let all = ui.available_rect_before_wrap();
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut a = ScrollArea::vertical().id_salt("rows").auto_shrink(false);
        if std::mem::take(&mut self.scroll) {
            a = a.vertical_scroll_offset(self.cursor.unwrap_or(0) as f32 * LINE);
        }
        let any = !self.sel.is_empty();
        let o = a.show_rows(ui, LINE, self.rows.len(), |ui, range| {
            for i in range {
                let (r, resp) = ui.allocate_exact_size(vec2(all.width(), LINE), Sense::click());
                let on = self.sel.contains(&i);
                resp.widget_info(|| WidgetInfo::selected(Role::Row, true, on, &self.rows[i].name));
                if on || resp.is_pointer_button_down_on() {
                    ui.painter().rect_filled(r.shrink2(vec2(4.0, 1.0)), 6.0, if on { p.sel } else { p.hover });
                }
                let row = &self.rows[i];
                let pale = self.pale(row);
                self.look.pics.paint(ui, Rect::from_center_size(pos2(r.left() + 32.0, r.center().y), Vec2::splat(32.0)), pic_of(row), is_arc(&row.name), pale);
                let t = Rect::from_min_max(pos2(r.left() + 62.0, r.top() + 8.0), pos2(r.right() - if any { 46.0 } else { 14.0 }, r.top() + 30.0));
                if any {
                    let c = pos2(r.right() - 24.0, r.center().y);
                    if on {
                        ui.painter().circle_filled(c, 10.0, p.accent);
                        icons::line(ui.painter(), Rect::from_center_size(c, Vec2::splat(11.0)), Ic::Check, &Pal { ink: p.on_accent, accent: p.on_accent, ..*p }, true);
                    } else {
                        ui.painter().circle_stroke(c, 9.5, Stroke::new(1.3, p.dim));
                    }
                }
                if self.naming.as_ref().is_some_and(|n| n.0 == i) {
                    self.name_box(ui, t.expand2(vec2(5.0, 3.0)), &mut done);
                    continue;
                }
                write(ui, t, &r7z_core::util::printable(&row.name), font(15.0), if pale { p.dim } else { p.ink }, Align::Min);
                let mut s: Vec<String> = vec![];
                if let Some(n) = row.size.filter(|s| !row.dir || *s > 0) {
                    s.push(human(n));
                }
                if let Some(t) = row.mtime {
                    s.push(sys::short_date(t));
                }
                if row.enc {
                    s.push("encrypted".into());
                }
                write(ui, t.translate(vec2(0.0, 21.0)), &s.join("  ·  "), font(12.0), p.dim, Align::Min);
                self.touched(i, &resp, &mut act);
            }
        });
        let end = o.inner_rect.top() + self.rows.len() as f32 * LINE - o.state.clamped_offset().y;
        self.void(ui, o.inner_rect.with_min_y(end.max(o.inner_rect.top())), &mut act);
        let opens = matches!(act, Some(Act::Open));
        self.finish(&ctx, act, done);
        if opens {
            self.sel.clear();
        }
    }
}
/// A button a finger finds.
fn big(ui: &mut Ui, i: Ic, tip: &str) -> Response {
    let p = of(ui);
    let (r, resp) = flat(ui, vec2(44.0, 44.0), tip, true, false);
    icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(20.0)), i, p, true);
    resp
}
/// A path, and the folders around it to choose from. `file`: the last part is
/// the name of a file to make.
pub fn path_row(ui: &mut Ui, s: &mut String, file: bool) {
    let id = ui.scope_id().with("browse");
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ui.horizontal(|ui| {
        ui.add(edit(s).desired_width(ui.available_width() - 92.0));
        if ui.add_sized([78.0, 32.0], Button::new(if open { "Done" } else { "Folder" })).clicked() {
            open = !open;
        }
    });
    ui.data_mut(|d| d.insert_temp(id, open));
    if !open {
        return;
    }
    let p = Path::new(&*s).to_path_buf();
    let (mut dir, name) = if file { (p.parent().unwrap_or(&p).to_path_buf(), p.file_name().map(|n| n.to_owned())) } else { (p, None) };
    // The folder may be one that is yet to be made.
    let mut new = PathBuf::new();
    while !dir.is_dir() {
        let Some(n) = dir.file_name().map(|n| n.to_owned()) else { break };
        new = if new.as_os_str().is_empty() { n.into() } else { Path::new(&n).join(new) };
        dir.pop();
    }
    let mut to = None;
    let mut list: Vec<String> = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| !n.starts_with('.')).collect();
    list.sort_by(|a, b| natural(a, b));
    Frame::NONE.stroke(Stroke::new(1.0, of(ui).line)).corner_radius(6).inner_margin(4).show(ui, |ui| {
        ScrollArea::vertical().id_salt(id).max_height(210.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(d) = dir.parent().filter(|d| std::fs::read_dir(d).is_ok()) {
                if item(ui, Some(Ic::Up), "Up one level", "", true) {
                    to = Some(d.to_path_buf());
                }
            }
            for n in &list {
                if item(ui, Some(Ic::Folder), n, "", true) {
                    to = Some(dir.join(n));
                }
            }
        });
    });
    if let Some(mut d) = to {
        if !file && !new.as_os_str().is_empty() {
            d.push(new);
        }
        if let Some(n) = name {
            d.push(n);
        }
        *s = d.display().to_string();
    }
}
