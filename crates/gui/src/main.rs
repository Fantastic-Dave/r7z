#![cfg_attr(windows, windows_subsystem = "windows")]
//! r7zfm: file manager for archives.
mod app;
mod icons;
mod jobs;
mod look;
mod ops;
mod shell;
mod sys;
use eframe::egui;
use std::path::PathBuf;

fn main() -> eframe::Result {
    let mut verb = String::new();
    let mut files: Vec<PathBuf> = vec![];
    for a in std::env::args_os().skip(1) {
        let s = a.to_string_lossy();
        if verb.is_empty() && files.is_empty() && s.starts_with("--") {
            verb = s.into_owned();
        } else {
            files.push(a.into());
        }
    }
    match &*verb {
        "--register" | "--unregister" => {
            let usual: Vec<String> = if verb == "--register" { shell::USUAL.iter().map(|t| t.to_string()).collect() } else { vec![] };
            let r = if verb == "--register" { shell::register() } else { shell::unregister() }.and_then(|_| if cfg!(windows) { shell::associate(&usual) } else { Ok(()) });
            if let Err(e) = &r {
                eprintln!("{e}");
            }
            std::process::exit(r.is_err() as i32);
        }
        "" | "--open" => {}
        v => match shell::collect(v, files) {
            Some(f) => files = f,
            None => return Ok(()),
        },
    }
    let small = !matches!(&*verb, "" | "--open");
    let size = if small { [590.0, match &*verb { "--add" => 600.0, "--hash" => 440.0, _ => 330.0 }] } else { app::window_size() };
    let icon = icons::app_icon(64);
    let o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_min_inner_size(if small { [420.0, 260.0] } else { [520.0, 360.0] }).with_decorations(small).with_title("r7z").with_icon(egui::IconData { rgba: icon, width: 64, height: 64 }).with_drag_and_drop(true),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("r7z", o, Box::new(move |cc| Ok(Box::new(app::App::new(cc, &verb, files)))))
}
