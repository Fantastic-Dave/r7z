//! Telling about newer versions: a bar over the files, and a settings page.
use super::settings::{card, switch};
use super::*;
use crate::look::{icon_button, of};
use std::sync::mpsc::{channel, Receiver};

#[derive(Default)]
pub struct News {
    coming: Option<Receiver<Result<Option<news::Release>, String>>>,
    pub found: Option<news::Release>,
    /// What came of asking by hand.
    said: String,
    by_hand: bool,
    hide: bool,
}
fn seconds() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
impl News {
    pub fn start(&mut self, ctx: &Context, set: &mut Prefs) {
        std::thread::spawn(|| {
            // The installer that started this program may still be closing.
            std::thread::sleep(Duration::from_secs(5));
            news::tidy();
        });
        // A clock that was set back must not stop the asking for good.
        let n = seconds();
        if set.updates && !(set.asked..set.asked.saturating_add(86_400)).contains(&n) {
            self.ask(ctx, set, false);
        }
    }
    fn ask(&mut self, ctx: &Context, set: &mut Prefs, by_hand: bool) {
        self.by_hand |= by_hand;
        if self.coming.is_some() {
            return;
        }
        set.asked = seconds();
        self.said.clear();
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(news::check().map_err(|e| e.to_string()));
            ctx.request_repaint();
        });
        self.coming = Some(rx);
    }
    fn poll(&mut self) {
        let Some(r) = self.coming.as_ref().map(|c| c.try_recv()) else { return };
        let r = match r {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Err("something went wrong".into()),
        };
        self.coming = None;
        // Unasked, a missing network is nobody's business.
        let by_hand = std::mem::take(&mut self.by_hand);
        match r {
            Ok(None) => self.said = "This is the latest version".into(),
            Ok(r) => {
                self.found = r;
                self.hide = false;
            }
            Err(e) if by_hand => self.said = format!("That did not work: {e}"),
            Err(_) => {}
        }
    }
}
impl App {
    fn renew(&mut self, ctx: &Context) {
        let Some(r) = self.news.found.clone() else { return };
        if r.ready() {
            self.run(ctx, "Downloading the update", move |c| Ok(Outcome::Update(news::download(&r, c)?)));
        } else {
            self.look_up(&r.page);
        }
    }
    fn look_up(&mut self, page: &str) {
        if let Err(e) = open::that_detached(page) {
            self.dlg = Some(Dlg::Message { title: "No browser opened".into(), text: format!("{page}\n\n{e}") });
        }
    }
    pub fn news_bar(&mut self, ui: &mut Ui) {
        self.news.poll();
        let Some(r) = self.news.found.clone().filter(|_| !self.news.hide) else { return };
        let ctx = ui.ctx().clone();
        let p = of(ui);
        let fill = if p.dark { Color32::from_rgb(34, 48, 62) } else { Color32::from_rgb(228, 241, 252) };
        Panel::top("news").exact_size(44.0).frame(Frame::NONE.fill(fill).inner_margin(Margin::symmetric(14, 0))).show(ui, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icon_button(ui, Ic::Close, "Not now", true).clicked() {
                    self.news.hide = true;
                }
                if ui.button("What's new").clicked() {
                    self.look_up(&r.page);
                }
                let free = self.job.is_none();
                if ui.add_enabled(free, Button::new(if r.ready() { "Update and restart" } else { "Download" })).clicked() {
                    self.renew(&ctx);
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(format!("r7z {} is available", r.version)).truncate()));
            });
        });
    }
    pub fn updates(&mut self, ui: &mut Ui) {
        self.news.poll();
        let ctx = ui.ctx().clone();
        let about = match &self.news.found {
            _ if self.news.coming.is_some() => "Asking GitHub...".into(),
            Some(r) => format!("Version {} is available", r.version),
            None => self.news.said.clone(),
        };
        card(ui, &format!("r7z {}", news::NOW), &about, |ui| {
            let r = self.news.found.clone();
            let name = match &r { None => "Check now", Some(r) if r.ready() => "Update and restart", _ => "Download" };
            if ui.add_enabled(self.news.coming.is_none() && self.job.is_none(), Button::new(name).min_size(vec2(150.0, 32.0))).clicked() {
                if r.is_some() { self.renew(&ctx) } else { self.news.ask(&ctx, &mut self.look.set, true) }
            }
        });
        card(ui, "Look for updates by itself", "Once a day, when r7z starts. Nothing is installed without asking", |ui| {
            switch(ui, "Look for updates by itself", &mut self.look.set.updates);
        });
        card(ui, "All versions", news::PAGE, |ui| {
            if ui.add(Button::new("Open").min_size(vec2(150.0, 32.0))).clicked() {
                self.look_up(news::PAGE);
            }
        });
        if cfg!(windows) && news::installed().is_none() {
            ui.weak("This copy was not put here by the installer, so it cannot replace itself: download the new version and unpack it over this one.");
        }
    }
}
