//! Toolbar pictures drawn as shapes, so they stay sharp at any scale.
use eframe::egui::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Ic {
    Add,
    Extract,
    Test,
    Copy,
    Move,
    Delete,
    Info,
    Up,
}
pub fn paint(p: &Painter, r: Rect, i: Ic, on: bool, dark: bool) {
    let s = r.width() / 24.0;
    let at = |x: f32, y: f32| r.min + vec2(x * s, y * s);
    let a = |c: Color32| if on { c } else { c.gamma_multiply(0.35) };
    let ink = a(if dark { Color32::from_gray(205) } else { Color32::from_gray(75) });
    let st = |c| Stroke::new(1.9 * s, c);
    let line = |v: &[(f32, f32)], c| {
        p.add(Shape::line(v.iter().map(|q| at(q.0, q.1)).collect(), st(c)));
    };
    let (green, blue, red, amber) = if dark {
        (a(Color32::from_rgb(110, 200, 120)), a(Color32::from_rgb(110, 170, 245)), a(Color32::from_rgb(240, 115, 105)), a(Color32::from_rgb(235, 185, 90)))
    } else {
        (a(Color32::from_rgb(35, 135, 60)), a(Color32::from_rgb(30, 100, 200)), a(Color32::from_rgb(200, 50, 45)), a(Color32::from_rgb(180, 120, 10)))
    };
    match i {
        Ic::Add => {
            line(&[(12.0, 4.0), (12.0, 20.0)], green);
            line(&[(4.0, 12.0), (20.0, 12.0)], green);
        }
        Ic::Extract => {
            line(&[(4.0, 13.0), (4.0, 20.0), (20.0, 20.0), (20.0, 13.0)], ink);
            line(&[(12.0, 15.0), (12.0, 3.5)], blue);
            line(&[(7.5, 8.0), (12.0, 3.5), (16.5, 8.0)], blue);
        }
        Ic::Test => line(&[(4.0, 13.0), (9.5, 18.5), (20.0, 6.0)], green),
        Ic::Copy => {
            line(&[(8.0, 16.0), (4.0, 16.0), (4.0, 3.5), (15.0, 3.5), (15.0, 7.0)], ink);
            line(&[(9.0, 8.0), (20.0, 8.0), (20.0, 20.5), (9.0, 20.5), (9.0, 8.0)], blue);
        }
        Ic::Move => {
            line(&[(3.5, 12.0), (20.0, 12.0)], blue);
            line(&[(14.0, 6.0), (20.0, 12.0), (14.0, 18.0)], blue);
        }
        Ic::Delete => {
            line(&[(5.0, 5.0), (19.0, 19.0)], red);
            line(&[(19.0, 5.0), (5.0, 19.0)], red);
        }
        Ic::Info => {
            p.circle_stroke(at(12.0, 12.0), 8.6 * s, st(amber));
            line(&[(12.0, 11.0), (12.0, 16.5)], amber);
            p.circle_filled(at(12.0, 7.8), 1.3 * s, amber);
        }
        Ic::Up => {
            line(&[(12.0, 20.0), (12.0, 4.5)], ink);
            line(&[(6.0, 10.5), (12.0, 4.5), (18.0, 10.5)], ink);
        }
    }
}
/// Small picture in front of a name.
pub fn file(p: &Painter, r: Rect, dir: bool, arc: bool, dark: bool) {
    let c = r.center();
    if dir {
        let b = Rect::from_center_size(c + vec2(0.0, 1.0), vec2(14.0, 10.0));
        let col = if dark { Color32::from_rgb(214, 172, 84) } else { Color32::from_rgb(232, 186, 82) };
        p.rect_filled(Rect::from_min_size(b.min - vec2(0.0, 2.0), vec2(6.0, 4.0)), 1.0, col);
        p.rect_filled(b, 1.5, col);
    } else {
        let b = Rect::from_center_size(c, vec2(10.0, 13.0));
        let line = if dark { Color32::from_gray(140) } else { Color32::from_gray(150) };
        let fill = if arc { if dark { Color32::from_rgb(70, 100, 150) } else { Color32::from_rgb(196, 214, 244) } } else if dark { Color32::from_gray(60) } else { Color32::WHITE };
        p.rect(b, 1.5, fill, Stroke::new(1.0, line), StrokeKind::Inside);
        if arc {
            for k in 0..3 {
                p.line_segment([b.center_top() + vec2(-1.5, 2.5 + k as f32 * 3.5), b.center_top() + vec2(1.5, 2.5 + k as f32 * 3.5)], Stroke::new(1.0, line));
            }
        }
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
