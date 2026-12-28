#![cfg_attr(windows, windows_subsystem = "windows")]
//! r7zfm: file manager for archives.
mod app;
mod icons;
mod jobs;
mod look;
mod news;
mod ops;
mod shell;
mod sys;
mod types;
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
        "--register" | "--unregister" | "--register-menu" | "--unregister-menu" | "--register-types" | "--unregister-types" => {
            let on = verb.starts_with("--r");
            let menu = || if on { shell::register() } else { shell::unregister() };
            let kinds = || {
                // Types chosen before stay as they are.
                let had = shell::associated().0;
                // The first choice of older versions was nobody's own.
                let plain = had.is_empty() || had.len() == types::OLD.len() && had.iter().all(|t| types::OLD.contains(&&**t));
                let v = if !on { vec![] } else if plain { types::usual().map(String::from).collect() } else { had };
                shell::associate(&v)
            };
            let r = match verb.rsplit('-').next() {
                Some("menu") => menu(),
                Some("types") => kinds(),
                _ => menu().and_then(|_| kinds()),
            };
            if let Err(e) = &r {
                eprintln!("{e}");
            }
            std::process::exit(r.is_err() as i32);
        }
        "" | "--open" => {}
        // Started again by the installer.
        "--updated" => files.clear(),
        v => match shell::collect(v, files) {
            Some(f) => files = f,
            None => return Ok(()),
        },
    }
    let small = !matches!(&*verb, "" | "--open" | "--updated");
    let size = if small { [590.0, match &*verb { "--add" => 600.0, "--hash" => 440.0, _ => 330.0 }] } else { app::window_size() };
    let icon = icons::app_icon(64);
    let o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_min_inner_size(if small { [420.0, 260.0] } else { [520.0, 360.0] }).with_decorations(small).with_title("r7z").with_icon(egui::IconData { rgba: icon, width: 64, height: 64 }).with_drag_and_drop(true),
        centered: true,
        ..Default::default()
    };
    eframe::run_native("r7z", o, Box::new(move |cc| Ok(Box::new(app::App::new(cc, &verb, files)))))
}
