//! r7zfm: file manager for archives.
mod app;
#[cfg(target_os = "android")]
mod droid;
mod icons;
mod jobs;
mod kinds;
mod look;
mod news;
mod ops;
mod shell;
mod sys;
mod types;
#[cfg(not(target_os = "android"))]
use eframe::egui;
#[cfg(not(target_os = "android"))]
use std::path::PathBuf;

#[cfg(not(target_os = "android"))]
pub fn desktop() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}
/// Draws the window again: something has come from outside.
#[cfg(target_os = "android")]
pub fn nudge() {
    if let Some(c) = droid::CTX.get() {
        c.request_repaint();
    }
}
/// The app on a phone or tablet.
#[cfg(target_os = "android")]
pub fn android(a: android_activity::AndroidApp) {
    std::panic::set_hook(Box::new(|p| droid::note(&p.to_string())));
    droid::start(&a);
    let o = eframe::NativeOptions { android_app: Some(a), ..Default::default() };
    let r = eframe::run_native("r7z", o, Box::new(move |cc| {
        let _ = droid::CTX.set(cc.egui_ctx.clone());
        Ok(Box::new(app::App::new(cc, "", vec![])))
    }));
    if let Err(e) = r {
        droid::note(&format!("stopped: {e}"));
    }
    // Android keeps the process, in which no second window can be made.
    std::process::exit(0);
}
#[cfg(not(target_os = "android"))]
fn run() -> eframe::Result {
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
                // Types named after the option are set in place of the usual ones.
                let named: Vec<String> = files.iter().filter_map(|f| f.to_str()).map(|f| f.trim_start_matches('.').to_lowercase()).filter(|f| types::all().any(|t| t.0 == f)).collect();
                let v = if !on {
                    vec![]
                } else if !named.is_empty() {
                    named
                } else if cfg!(target_os = "macos") {
                    // There, r7z has types from the start that nobody else opens.
                    types::usual().map(String::from).chain(had.into_iter().filter(|t| !types::usual().any(|u| u == t))).collect()
                } else if plain { types::usual().map(String::from).collect() } else { had };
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
        // For the scripts in tools/: lists of the file types.
        "--print-linux-entry" => {
            let own: Vec<_> = types::own().collect();
            print!("{}", kinds::linux_entry("r7zfm", "Icon=r7z\n", &kinds::mimes(own.into_iter())));
            return Ok(());
        }
        // With little weight, so that what the system knows better goes first.
        "--print-linux-types" => {
            print!("{}", kinds::linux_types(types::own(), 40));
            return Ok(());
        }
        "--print-mac-types" => {
            print!("{}", kinds::mac_types());
            return Ok(());
        }
        // Who opens what, for the tests.
        "--print-openers" => {
            let mut v: Vec<_> = shell::openers().into_iter().collect();
            v.sort();
            v.iter().for_each(|(e, (n, us))| println!("{e}\t{}\t{n}", if *us { "r7z" } else { "-" }));
            return Ok(());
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
    // Near what it will be: the window then takes the size of its dialog.
    let size = if small { match &*verb { "--add" => [560.0, 480.0], "--extract" => [400.0, 240.0], _ => [492.0, 192.0] } } else { app::window_size() };
    let icon = icons::app_icon(64);
    let o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size(size).with_min_inner_size(if small { [280.0, 120.0] } else if sys::touch() { [320.0, 360.0] } else { [520.0, 360.0] }).with_decorations(small).with_title("r7z").with_icon(egui::IconData { rgba: icon, width: 64, height: 64 }).with_drag_and_drop(true),
        centered: true,
        ..Default::default()
    };
    let make: eframe::AppCreator<'_> = Box::new(move |cc| Ok(Box::new(app::App::new(cc, &verb, files))));
    #[cfg(target_os = "macos")]
    {
        // By hand, to get in between: see `shell::listen`.
        let l = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
        shell::listen();
        let mut a = eframe::create_native("r7z", o, make, &l);
        l.run_app(&mut a)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    eframe::run_native("r7z", o, make)
}
