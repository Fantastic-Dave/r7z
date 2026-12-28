//! Colours, fonts and controls after Windows 11.
use crate::icons::{self, Ic};
use crate::sys;
use eframe::egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};
use eframe::egui::*;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    /// Behind the tabs.
    pub strip: Color32,
    /// The active tab and the row with the address.
    pub nav: Color32,
    pub body: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub dim: Color32,
    pub off: Color32,
    pub hover: Color32,
    pub sel: Color32,
    pub field: Color32,
    pub field_line: Color32,
    pub menu: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
}
fn build(dark: bool) -> Pal {
    let g = Color32::from_gray;
    let accent = sys::accent(dark);
    if dark {
        Pal {
            dark,
            strip: g(32),
            nav: g(44),
            body: g(25),
            line: g(48),
            ink: g(255),
            dim: g(170),
            off: g(100),
            hover: Color32::from_white_alpha(16),
            sel: Color32::from_white_alpha(32),
            field: g(56),
            field_line: g(68),
            menu: g(44),
            accent: accent.unwrap_or(Color32::from_rgb(76, 194, 255)),
            on_accent: Color32::BLACK,
        }
    } else {
        Pal {
            dark,
            strip: Color32::from_rgb(228, 232, 238),
            nav: g(247),
            body: g(255),
            line: g(229),
            ink: g(27),
            dim: g(96),
            off: g(165),
            hover: Color32::from_rgb(229, 243, 255),
            sel: Color32::from_rgb(204, 232, 255),
            field: g(255),
            field_line: g(222),
            menu: g(249),
            accent: accent.unwrap_or(Color32::from_rgb(0, 95, 184)),
            on_accent: Color32::WHITE,
        }
    }
}
pub fn pal(dark: bool) -> &'static Pal {
    static P: OnceLock<[Pal; 2]> = OnceLock::new();
    &P.get_or_init(|| [build(false), build(true)])[dark as usize]
}
pub fn of(ui: &Ui) -> &'static Pal {
    pal(ui.visuals().dark_mode)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
pub fn font(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn setup(ctx: &Context) {
    let mut f = FontDefinitions::default();
    for (name, files) in [("text", ["segoeui.ttf", "OpenSans-Regular.ttf", "NotoSans-Regular.ttf", "Roboto-Regular.ttf", "SFNS.ttf", "Arial.ttf", "DejaVuSans.ttf"]), ("heavy", ["seguisb.ttf", "OpenSans-SemiBold.ttf", "NotoSans-SemiBold.ttf", "Roboto-Medium.ttf", "SFNS.ttf", "Arial Bold.ttf", "DejaVuSans-Bold.ttf"])] {
        if let Some(d) = sys::font(&files) {
            f.font_data.insert(name.into(), Arc::new(FontData::from_owned(d)));
        }
    }
    let mut chain = f.families[&FontFamily::Proportional].clone();
    if f.font_data.contains_key("text") {
        chain.insert(0, "text".into());
    }
    f.families.insert(FontFamily::Proportional, chain.clone());
    if f.font_data.contains_key("heavy") {
        chain.insert(0, "heavy".into());
    }
    f.families.insert(FontFamily::Name("bold".into()), chain);
    ctx.set_fonts(f);
    for t in [Theme::Light, Theme::Dark] {
        let p = *pal(t == Theme::Dark);
        ctx.style_mut_of(t, |s| {
            s.text_styles = [
                (TextStyle::Small, font(11.0)),
                (TextStyle::Body, font(13.0)),
                (TextStyle::Button, font(13.0)),
                (TextStyle::Heading, bold(18.0)),
                (TextStyle::Monospace, FontId::monospace(12.0)),
            ]
            .into();
            s.interaction.selectable_labels = false;
            s.spacing.item_spacing = vec2(8.0, 6.0);
            s.spacing.button_padding = vec2(12.0, 5.0);
            s.spacing.interact_size.y = 28.0;
            s.spacing.icon_width = 18.0;
            s.spacing.icon_width_inner = 10.0;
            s.spacing.menu_margin = Margin::same(4);
            s.spacing.scroll = style::ScrollStyle { bar_width: 8.0, ..style::ScrollStyle::floating() };
            s.animation_time = 0.08;
            let v = &mut s.visuals;
            v.panel_fill = p.body;
            v.window_fill = p.menu;
            v.window_stroke = Stroke::new(1.0, p.field_line);
            v.window_corner_radius = 8.into();
            v.menu_corner_radius = 8.into();
            v.window_shadow = Shadow { offset: [0, 12], blur: 36, spread: 0, color: Color32::from_black_alpha(if p.dark { 120 } else { 50 }) };
            v.popup_shadow = Shadow { offset: [0, 6], blur: 16, spread: 0, color: Color32::from_black_alpha(if p.dark { 90 } else { 36 }) };
            v.text_edit_bg_color = Some(if p.dark { Color32::from_gray(36) } else { Color32::WHITE });
            v.extreme_bg_color = if p.dark { Color32::from_gray(36) } else { Color32::from_gray(238) };
            v.faint_bg_color = if p.dark { Color32::from_white_alpha(8) } else { Color32::from_black_alpha(8) };
            v.selection.bg_fill = p.accent;
            v.selection.stroke = Stroke::new(1.0, p.on_accent);
            v.hyperlink_color = p.accent;
            v.weak_text_color = Some(p.dim);
            let w = &mut v.widgets;
            w.noninteractive.fg_stroke = Stroke::new(1.0, p.ink);
            w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
            let (a, b, c) = if p.dark { (55, 62, 48) } else { (253, 245, 240) };
            for (x, fill) in [(&mut w.inactive, a), (&mut w.hovered, b), (&mut w.active, c), (&mut w.open, b)] {
                x.bg_fill = Color32::from_gray(fill);
                x.weak_bg_fill = Color32::from_gray(fill);
                x.bg_stroke = Stroke::new(1.0, if p.dark { Color32::from_gray(72) } else { Color32::from_gray(210) });
                x.fg_stroke = Stroke::new(1.0, p.ink);
                x.corner_radius = 4.into();
                x.expansion = 0.0;
            }
        });
    }
}
/// Windows' main font has no Chinese, Japanese or Korean. Their fonts are
/// big, so they are only read when a name needs one.
#[derive(Default)]
pub struct Scripts([bool; 3]);
impl Scripts {
    pub fn need<'a>(&mut self, ctx: &Context, names: impl Iterator<Item = &'a str>) {
        let mut want = [false; 3];
        for c in names.flat_map(str::chars).filter(|c| *c >= '\u{1100}') {
            match c {
                '\u{3040}'..='\u{30ff}' => want[1] = true,
                '\u{1100}'..='\u{11ff}' | '\u{ac00}'..='\u{d7ff}' => want[2] = true,
                '\u{2e80}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}' | '\u{20000}'..='\u{323af}' => want[0] = true,
                _ => {}
            }
        }
        // Japanese comes with characters of its own shape.
        let files: [&[&str]; 3] = [&["msyh.ttc", "simsun.ttc", "NotoSansCJK-Regular.ttc", "PingFang.ttc", "Hiragino Sans GB.ttc", "STHeiti Light.ttc"], &["YuGothM.ttc", "meiryo.ttc", "msgothic.ttc", "NotoSansCJK-Regular.ttc", "ヒラギノ角ゴシック W3.ttc", "Hiragino Sans GB.ttc"], &["malgun.ttf", "NotoSansCJK-Regular.ttc", "AppleSDGothicNeo.ttc"]];
        for i in [1, 0, 2] {
            if want[i] && !std::mem::replace(&mut self.0[i], true) {
                if let Some(d) = sys::font(files[i]) {
                    let fam = |family| InsertFontFamily { family, priority: FontPriority::Lowest };
                    ctx.add_font(FontInsert::new(&format!("cjk{i}"), FontData::from_owned(d), vec![fam(FontFamily::Proportional), fam(FontFamily::Name("bold".into()))]));
                }
            }
        }
    }
}

// --------------------------------------------------------------- controls

/// Text in a box, cut off with dots when it is too long.
pub fn write(ui: &Ui, r: Rect, s: &str, f: FontId, c: Color32, a: Align) -> f32 {
    let mut j = text::LayoutJob::simple_singleline(s.into(), f, c);
    j.wrap = text::TextWrapping::truncate_at_width(r.width().max(1.0));
    let g = ui.painter().layout_job(j);
    let x = match a {
        Align::Min => r.left(),
        Align::Center => r.center().x - g.size().x / 2.0,
        Align::Max => r.right() - g.size().x,
    };
    let w = g.size().x;
    ui.painter().galley(pos2(x, r.center().y - g.size().y / 2.0), g, c);
    w
}
pub fn flat(ui: &mut Ui, size: Vec2, name: &str, on: bool, selected: bool) -> (Rect, Response) {
    let (r, resp) = ui.allocate_exact_size(size, if on { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::selected(Role::Button, on, selected, name));
    let p = of(ui);
    let quiet = if p.dark { Color32::from_white_alpha(18) } else { Color32::from_black_alpha(14) };
    if on && (resp.hovered() || resp.has_focus() || selected) {
        ui.painter().rect_filled(r, 4.0, if resp.is_pointer_button_down_on() { quiet.gamma_multiply(0.6) } else { quiet });
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r, 4.0, Stroke::new(1.5, p.ink), StrokeKind::Inside);
    }
    (r, resp)
}
pub fn icon_button(ui: &mut Ui, i: Ic, tip: &str, on: bool) -> Response {
    let (r, resp) = flat(ui, vec2(34.0, 32.0), tip, on, false);
    icons::line(ui.painter(), Rect::from_center_size(r.center(), Vec2::splat(16.0)), i, of(ui), on);
    resp.on_hover_text(tip)
}
/// A button of the command bar: picture, words, and an arrow if it opens a menu.
pub fn command(ui: &mut Ui, i: Ic, label: &str, on: bool, menu: bool, selected: bool, words: bool) -> Response {
    let p = of(ui);
    let c = if on { p.ink } else { p.off };
    let g = words.then(|| ui.painter().layout_no_wrap(label.into(), font(12.5), c));
    let tw = g.as_ref().map_or(0.0, |g| g.size().x + 8.0);
    let w = 10.0 + 16.0 + tw + if menu { 16.0 } else { 0.0 } + 10.0;
    let (r, resp) = flat(ui, vec2(w, 32.0), label, on, selected);
    icons::line(ui.painter(), Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), Vec2::splat(16.0)), i, p, on);
    if let Some(g) = g {
        ui.painter().galley(pos2(r.left() + 34.0, r.center().y - g.size().y / 2.0), g, c);
    }
    if menu {
        icons::line(ui.painter(), Rect::from_center_size(pos2(r.right() - 14.0, r.center().y + 0.5), Vec2::splat(10.0)), Ic::Down, &Pal { ink: if on { p.dim } else { p.off }, ..*p }, true);
    }
    if words { resp } else { resp.on_hover_text(label) }
}
pub fn split(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(9.0, 32.0), Sense::hover());
    ui.painter().vline(r.center().x, r.shrink2(vec2(0.0, 7.0)).y_range(), Stroke::new(1.0, of(ui).field_line));
}
/// An entry of a menu.
pub fn item(ui: &mut Ui, i: Option<Ic>, s: &str, key: &str, on: bool) -> bool {
    let p = of(ui);
    let w = ui.available_width().max(230.0);
    let (h, key) = if sys::touch() { (42.0, if key.starts_with('•') { key } else { "" }) } else { (30.0, key) };
    let (r, resp) = flat(ui, vec2(w, h), s, on, false);
    if let Some(i) = i {
        icons::line(ui.painter(), Rect::from_center_size(pos2(r.left() + 19.0, r.center().y), Vec2::splat(16.0)), i, p, on);
    }
    let c = if on { p.ink } else { p.off };
    let k = if key.is_empty() { 0.0 } else { write(ui, r.shrink2(vec2(12.0, 0.0)), key, font(12.0), if on { p.dim } else { p.off }, Align::Max) + 12.0 };
    write(ui, Rect::from_min_max(pos2(r.left() + 38.0, r.top()), pos2(r.right() - 12.0 - k, r.bottom())), s, font(13.0), c, Align::Min);
    resp.clicked()
}
pub fn popup(r: &Response, width: f32, add: impl FnOnce(&mut Ui)) {
    Popup::menu(r).gap(4.0).width(width).show(|ui| menu(ui, width, add));
}
pub fn menu(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    ui.set_width(width);
    ui.spacing_mut().item_spacing.y = 2.0;
    add(ui)
}
pub fn rule(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 7.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, of(ui).field_line));
}
/// How full a drive is.
pub fn meter(ui: &Ui, r: Rect, part: f32) {
    let p = of(ui);
    let bg = if p.dark { Color32::from_gray(62) } else { Color32::from_gray(222) };
    ui.painter().rect_filled(r, 2.0, bg);
    let c = if part > 0.9 { if p.dark { Color32::from_rgb(255, 120, 110) } else { Color32::from_rgb(196, 43, 28) } } else { p.accent };
    ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * part.clamp(0.0, 1.0), r.height())), 2.0, c);
}
