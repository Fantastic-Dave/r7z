//! Pictures drawn as shapes, so they stay sharp at any scale.
use crate::look::Pal;
use eframe::egui::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Ic {
    Add,
    Extract,
    Test,
    Copy,
    Cut,
    Paste,
    CopyTo,
    MoveTo,
    Rename,
    Delete,
    Info,
    Back,
    Forward,
    Up,
    Refresh,
    Search,
    New,
    Sort,
    View,
    Grid,
    List,
    More,
    Pane,
    Home,
    Desktop,
    Download,
    Document,
    Picture,
    Music,
    Video,
    Drive,
    Folder,
    Archive,
    Close,
    Plus,
    Down,
    Right,
    Min,
    Max,
    Restore,
    Check,
    Dot,
    Hash,
    Gauge,
    Tab,
    Settings,
}
/// Thin lines on a grid of 20, one part of some in the accent colour.
pub fn line(p: &Painter, r: Rect, i: Ic, pal: &Pal, on: bool) {
    let s = r.width() / 20.0;
    let at = |x: f32, y: f32| r.min + vec2(x * s, y * s);
    let ink = if on { pal.ink } else { pal.off };
    let hot = if on { pal.accent } else { pal.off };
    let w = 1.15_f32.max(1.3 * s);
    let l = |v: &[(f32, f32)], c: Color32| {
        p.add(Shape::line(v.iter().map(|q| at(q.0, q.1)).collect(), Stroke::new(w, c)));
    };
    let b = |x0: f32, y0: f32, x1: f32, y1: f32, rad: f32, c: Color32| {
        p.rect_stroke(Rect::from_min_max(at(x0, y0), at(x1, y1)), rad * s, Stroke::new(w, c), StrokeKind::Middle);
    };
    let o = |x: f32, y: f32, q: f32, c: Color32| {
        p.circle_stroke(at(x, y), q * s, Stroke::new(w, c));
    };
    // Part of a circle, in degrees from three o'clock, clockwise.
    let arc = |x: f32, y: f32, q: f32, a: f32, e: f32, c: Color32| {
        p.add(Shape::line((0..=24).map(|k| { let t = (a + (e - a) * k as f32 / 24.0).to_radians(); at(x + q * t.cos(), y + q * t.sin()) }).collect(), Stroke::new(w, c)));
    };
    match i {
        Ic::Add => {
            b(3.0, 3.0, 17.0, 7.5, 1.5, ink);
            l(&[(4.2, 7.5), (4.2, 15.5), (5.5, 17.0), (9.0, 17.0)], ink);
            l(&[(15.8, 7.5), (15.8, 9.0)], ink);
            l(&[(8.0, 10.5), (10.5, 10.5)], ink);
            l(&[(14.5, 11.0), (14.5, 18.0)], hot);
            l(&[(11.0, 14.5), (18.0, 14.5)], hot);
        }
        Ic::Extract => {
            b(3.0, 3.0, 17.0, 7.5, 1.5, ink);
            l(&[(4.2, 7.5), (4.2, 15.5), (5.5, 17.0), (8.5, 17.0)], ink);
            l(&[(15.8, 7.5), (15.8, 8.5)], ink);
            l(&[(8.0, 10.5), (10.0, 10.5)], ink);
            l(&[(14.0, 18.0), (14.0, 11.0)], hot);
            l(&[(10.8, 14.0), (14.0, 10.8), (17.2, 14.0)], hot);
        }
        Ic::Test => {
            l(&[(10.0, 2.5), (16.5, 4.8), (16.5, 9.5), (15.2, 13.6), (10.0, 17.5), (4.8, 13.6), (3.5, 9.5), (3.5, 4.8), (10.0, 2.5)], ink);
            l(&[(7.0, 10.0), (9.2, 12.2), (13.2, 7.8)], hot);
        }
        Ic::Copy => {
            b(7.0, 3.0, 16.0, 14.0, 2.0, hot);
            l(&[(4.0, 6.0), (4.0, 15.0), (6.0, 17.0), (13.0, 17.0)], ink);
        }
        Ic::Cut => {
            o(6.0, 15.0, 2.4, hot);
            o(14.0, 15.0, 2.4, hot);
            l(&[(7.2, 12.9), (13.8, 2.5)], ink);
            l(&[(12.8, 12.9), (6.2, 2.5)], ink);
        }
        Ic::Paste => {
            l(&[(7.0, 4.0), (4.5, 4.0), (4.0, 4.5), (4.0, 16.5), (4.5, 17.0), (8.0, 17.0)], ink);
            l(&[(13.0, 4.0), (15.5, 4.0), (16.0, 4.5), (16.0, 6.5)], ink);
            b(7.0, 2.6, 13.0, 5.4, 1.2, ink);
            b(10.0, 8.5, 17.0, 17.5, 1.5, hot);
        }
        Ic::CopyTo | Ic::MoveTo => {
            folder(&l, ink);
            l(&[(8.0, 11.5), (13.5, 11.5)], hot);
            l(&[(11.3, 9.0), (13.8, 11.5), (11.3, 14.0)], hot);
        }
        Ic::Rename => {
            l(&[(9.0, 5.0), (4.0, 5.0), (2.8, 6.2), (2.8, 13.8), (4.0, 15.0), (9.0, 15.0)], ink);
            l(&[(15.0, 5.0), (16.0, 5.0), (17.2, 6.2), (17.2, 13.8), (16.0, 15.0), (15.0, 15.0)], ink);
            l(&[(12.0, 2.5), (12.0, 17.5)], hot);
            l(&[(10.3, 2.5), (13.7, 2.5)], hot);
            l(&[(10.3, 17.5), (13.7, 17.5)], hot);
            l(&[(5.2, 12.2), (7.2, 7.5), (9.2, 12.2)], ink);
        }
        Ic::Delete => {
            l(&[(3.0, 5.0), (17.0, 5.0)], ink);
            l(&[(7.8, 5.0), (7.8, 3.8), (8.8, 2.8), (11.2, 2.8), (12.2, 3.8), (12.2, 5.0)], ink);
            l(&[(4.6, 5.0), (5.6, 16.0), (6.8, 17.2), (13.2, 17.2), (14.4, 16.0), (15.4, 5.0)], ink);
            l(&[(8.4, 8.5), (8.4, 13.5)], ink);
            l(&[(11.6, 8.5), (11.6, 13.5)], ink);
        }
        Ic::Info => {
            o(10.0, 10.0, 7.2, ink);
            l(&[(10.0, 9.0), (10.0, 13.8)], ink);
            p.circle_filled(at(10.0, 6.5), 1.0 * s, ink);
        }
        Ic::Back | Ic::Forward | Ic::Up => {
            let t = |x: f32, y: f32| match i {
                Ic::Back => (x, y),
                Ic::Forward => (20.0 - x, y),
                _ => (y, x),
            };
            l(&[t(3.0, 10.0), t(17.0, 10.0)], ink);
            l(&[t(9.0, 4.0), t(3.0, 10.0), t(9.0, 16.0)], ink);
        }
        Ic::Refresh => {
            arc(10.0, 10.0, 6.6, -10.0, 295.0, ink);
            l(&[(16.6, 4.2), (16.6, 8.6), (12.2, 8.6)], ink);
        }
        Ic::Search => {
            o(8.5, 8.5, 5.3, ink);
            l(&[(12.4, 12.4), (17.2, 17.2)], ink);
        }
        Ic::New => {
            o(10.0, 10.0, 7.2, ink);
            l(&[(10.0, 6.5), (10.0, 13.5)], hot);
            l(&[(6.5, 10.0), (13.5, 10.0)], hot);
        }
        Ic::Sort => {
            l(&[(6.0, 3.5), (6.0, 16.5)], hot);
            l(&[(3.0, 6.5), (6.0, 3.5), (9.0, 6.5)], hot);
            l(&[(14.0, 3.5), (14.0, 16.5)], ink);
            l(&[(11.0, 13.5), (14.0, 16.5), (17.0, 13.5)], ink);
        }
        Ic::View | Ic::List => {
            for y in [5.0, 10.0, 15.0] {
                l(&[(3.0, y), (4.6, y)], if i == Ic::View { hot } else { ink });
                l(&[(7.5, y), (17.0, y)], ink);
            }
        }
        Ic::Grid => {
            for (x, y) in [(3.0, 3.0), (11.5, 3.0), (3.0, 11.5), (11.5, 11.5)] {
                b(x, y, x + 5.5, y + 5.5, 1.0, ink);
            }
        }
        Ic::More => {
            for x in [4.5, 10.0, 15.5] {
                p.circle_filled(at(x, 10.0), 1.35 * s, ink);
            }
        }
        Ic::Pane => {
            b(2.5, 4.0, 17.5, 16.0, 2.0, ink);
            l(&[(11.8, 4.0), (11.8, 16.0)], hot);
            l(&[(13.8, 8.0), (15.6, 8.0)], hot);
            l(&[(13.8, 11.0), (15.6, 11.0)], hot);
        }
        Ic::Home => {
            l(&[(3.0, 9.0), (10.0, 3.0), (17.0, 9.0)], ink);
            l(&[(4.5, 8.0), (4.5, 16.8), (8.0, 16.8), (8.0, 11.8), (12.0, 11.8), (12.0, 16.8), (15.5, 16.8), (15.5, 8.0)], ink);
        }
        Ic::Desktop => {
            b(2.5, 3.5, 17.5, 13.5, 1.5, ink);
            l(&[(10.0, 13.5), (10.0, 17.0)], ink);
            l(&[(6.5, 17.0), (13.5, 17.0)], ink);
        }
        Ic::Download => {
            l(&[(10.0, 3.0), (10.0, 13.5)], ink);
            l(&[(5.5, 9.2), (10.0, 13.7), (14.5, 9.2)], ink);
            l(&[(4.0, 17.0), (16.0, 17.0)], ink);
        }
        Ic::Document => {
            page(&l, ink);
            l(&[(7.0, 10.5), (13.0, 10.5)], ink);
            l(&[(7.0, 13.5), (13.0, 13.5)], ink);
        }
        Ic::Picture => {
            b(3.0, 3.0, 17.0, 17.0, 2.0, ink);
            o(12.8, 7.2, 1.4, ink);
            l(&[(4.0, 16.0), (10.0, 10.2), (16.0, 16.0)], ink);
        }
        Ic::Music => {
            o(5.6, 15.0, 2.2, ink);
            o(14.2, 13.4, 2.2, ink);
            l(&[(7.8, 15.0), (7.8, 5.0), (16.4, 3.2), (16.4, 13.4)], ink);
        }
        Ic::Video => {
            b(2.5, 5.0, 12.8, 15.0, 1.8, ink);
            l(&[(12.8, 9.0), (17.5, 6.2), (17.5, 13.8), (12.8, 11.0)], ink);
        }
        Ic::Drive => {
            b(2.5, 7.0, 17.5, 13.5, 1.8, ink);
            p.circle_filled(at(14.5, 10.3), 1.1 * s, hot);
        }
        Ic::Folder => folder(&l, ink),
        Ic::Archive => {
            b(3.0, 3.0, 17.0, 7.5, 1.5, ink);
            l(&[(4.2, 7.5), (4.2, 15.5), (5.5, 17.0), (14.5, 17.0), (15.8, 15.5), (15.8, 7.5)], ink);
            l(&[(8.0, 10.5), (12.0, 10.5)], ink);
        }
        Ic::Close => {
            l(&[(4.0, 4.0), (16.0, 16.0)], ink);
            l(&[(16.0, 4.0), (4.0, 16.0)], ink);
        }
        Ic::Plus => {
            l(&[(10.0, 3.0), (10.0, 17.0)], ink);
            l(&[(3.0, 10.0), (17.0, 10.0)], ink);
        }
        Ic::Down => l(&[(3.5, 7.0), (10.0, 13.5), (16.5, 7.0)], ink),
        Ic::Right => l(&[(7.0, 3.5), (13.5, 10.0), (7.0, 16.5)], ink),
        Ic::Min => l(&[(3.0, 10.0), (17.0, 10.0)], ink),
        Ic::Max => b(3.5, 3.5, 16.5, 16.5, 2.0, ink),
        Ic::Restore => {
            b(3.5, 6.5, 13.5, 16.5, 2.0, ink);
            l(&[(6.8, 3.5), (15.0, 3.5), (16.5, 5.0), (16.5, 13.2)], ink);
        }
        Ic::Check => l(&[(3.5, 10.5), (8.0, 15.0), (16.5, 5.5)], ink),
        Ic::Dot => {
            p.circle_filled(at(10.0, 10.0), 3.0 * s, ink);
        }
        Ic::Hash => {
            for (a, c) in [((7.5, 3.0), (5.5, 17.0)), ((14.5, 3.0), (12.5, 17.0)), ((3.5, 7.0), (17.0, 7.0)), ((3.0, 13.0), (16.5, 13.0))] {
                l(&[a, c], ink);
            }
        }
        Ic::Gauge => {
            arc(10.0, 12.0, 7.0, -205.0, 25.0, ink);
            l(&[(10.0, 12.0), (13.5, 7.5)], hot);
        }
        Ic::Settings => {
            for k in 0..8 {
                let t = (k as f32 * 45.0).to_radians();
                l(&[(10.0 + 5.6 * t.cos(), 10.0 + 5.6 * t.sin()), (10.0 + 7.8 * t.cos(), 10.0 + 7.8 * t.sin())], ink);
            }
            o(10.0, 10.0, 5.4, ink);
            o(10.0, 10.0, 2.2, hot);
        }
        Ic::Tab => {
            l(&[(2.5, 15.5), (2.5, 6.0), (4.0, 4.5), (9.5, 4.5), (11.0, 6.0), (11.0, 8.0), (17.5, 8.0), (17.5, 15.5), (2.5, 15.5)], ink);
        }
    }
}
fn folder(l: &dyn Fn(&[(f32, f32)], Color32), c: Color32) {
    l(&[(2.5, 14.8), (2.5, 5.2), (3.7, 4.0), (7.6, 4.0), (9.6, 6.0), (16.3, 6.0), (17.5, 7.2), (17.5, 14.8), (16.3, 16.0), (3.7, 16.0), (2.5, 14.8)], c);
}
fn page(l: &dyn Fn(&[(f32, f32)], Color32), c: Color32) {
    l(&[(4.0, 4.0), (5.2, 2.8), (11.5, 2.8), (16.0, 7.2), (16.0, 16.0), (14.8, 17.2), (5.2, 17.2), (4.0, 16.0), (4.0, 4.0)], c);
    l(&[(11.5, 2.8), (11.5, 7.2), (16.0, 7.2)], c);
}
/// Stands in for the system's icon of a file until it is there.
pub fn file(p: &Painter, r: Rect, dir: bool, arc: bool, dark: bool) {
    let s = r.width() / 16.0;
    let q = |x0: f32, y0: f32, x1: f32, y1: f32| Rect::from_min_max(r.min + vec2(x0, y0) * s, r.min + vec2(x1, y1) * s);
    if dir || arc {
        p.rect_filled(q(1.0, 2.5, 7.5, 8.0), 1.4 * s, Color32::from_rgb(226, 160, 44));
        p.rect_filled(q(1.0, 4.0, 15.0, 13.0), 1.4 * s, Color32::from_rgb(233, 172, 56));
        p.rect_filled(q(1.0, 5.2, 15.0, 13.6), 1.5 * s, Color32::from_rgb(255, 206, 92));
        if arc {
            p.rect_filled(q(7.0, 5.2, 9.0, 13.6), 0.0, Color32::from_rgb(120, 128, 140));
            for k in 0..4 {
                let y = 5.8 + k as f32 * 2.0;
                p.rect_filled(q(7.0 + (k % 2) as f32, y, 8.0 + (k % 2) as f32, y + 1.0), 0.0, Color32::from_gray(235));
            }
        }
        return;
    }
    let edge = if dark { Color32::from_gray(120) } else { Color32::from_gray(165) };
    let f = q(3.0, 1.0, 13.0, 15.0);
    p.rect(f, 1.5 * s, if dark { Color32::from_gray(238) } else { Color32::WHITE }, Stroke::new(0.8 * s.min(1.5), edge), StrokeKind::Inside);
    p.add(Shape::convex_polygon(vec![r.min + vec2(9.5, 1.0) * s, r.min + vec2(13.0, 4.5) * s, r.min + vec2(9.5, 4.5) * s], Color32::from_gray(205), Stroke::NONE));
    for y in [7.0, 9.0, 11.0] {
        p.hline((r.left() + 5.0 * s)..=(r.left() + 11.0 * s), r.top() + y * s, Stroke::new(0.7 * s.min(1.5), Color32::from_gray(185)));
    }
}
/// Window icon: a rust-coloured tile holding a box.
pub fn app_icon(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n * n * 4];
    let f = |x: f32, y: f32| -> [f32; 4] {
        // Coordinates in 0..1; returns colour of the topmost shape.
        let r = 0.18;
        let (dx, dy) = ((x - 0.5).abs() - (0.5 - r), (y - 0.5).abs() - (0.5 - r));
        let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
        if d > 0.0 {
            return [0.0; 4];
        }
        let lid = (0.20..0.80).contains(&x) && (0.24..0.40).contains(&y);
        let body = (0.25..0.75).contains(&x) && (0.44..0.78).contains(&y);
        let slot = (0.42..0.58).contains(&x) && (0.50..0.56).contains(&y);
        if (lid || body) && !slot { [255.0, 246.0, 236.0, 255.0] } else { [183.0, 65.0, 14.0, 255.0] }
    };
    for y in 0..n {
        for x in 0..n {
            let mut s = [0f32; 4];
            for k in 0..16 {
                let c = f((x as f32 + (k % 4) as f32 / 4.0 + 0.125) / n as f32, (y as f32 + (k / 4) as f32 / 4.0 + 0.125) / n as f32);
                for j in 0..3 {
                    s[j] += c[j] * c[3] / 255.0;
                }
                s[3] += c[3];
            }
            let a = s[3] / 16.0;
            for j in 0..3 {
                v[(y * n + x) * 4 + j] = if a > 0.0 { (s[j] / 16.0 / (a / 255.0)) as u8 } else { 0 };
            }
            v[(y * n + x) * 4 + 3] = a as u8;
        }
    }
    v
}

#[cfg(test)]
mod tests {
    /// Writes the picture for the packages: `ICON=file cargo test icon -- --ignored`
    #[test]
    #[ignore]
    fn icon() {
        std::fs::write(std::env::var("ICON").unwrap(), super::app_icon(1024)).unwrap();
    }
}
