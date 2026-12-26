#![cfg_attr(windows, windows_subsystem = "windows")]
//! Installer of r7z for the current user, without administrator rights.
//!
//! The programs are a 7z archive behind this one, followed by a mark and the
//! place where it starts. Without them this is the uninstaller.
#[cfg(windows)]
mod place;
#[cfg(windows)]
mod window;

#[cfg(windows)]
fn main() {
    // Libraries only from Windows' own folder, never from Downloads.
    unsafe {
        use windows::Win32::System::LibraryLoader::*;
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    std::process::exit(run());
}
#[cfg(windows)]
fn run() -> i32 {
    let (mut quiet, mut dir, mut remove, mut bare) = (false, None, None, false);
    let mut a = std::env::args_os().skip(1);
    while let Some(x) = a.next() {
        let s = x.to_string_lossy().into_owned();
        match &*s {
            "/S" | "/s" | "--quiet" => quiet = true,
            "--bare" => bare = true,
            "--remove" => remove = a.next().map(std::path::PathBuf::from),
            _ => {
                if let Some(d) = s.strip_prefix("/D=") {
                    dir = Some(std::path::PathBuf::from(d));
                } else {
                    window::say("Options:\n\n/S\tinstall or uninstall without a window\n/D=folder\twhere to install\n--bare\twith /S: no shortcuts, menu entries or file types");
                    return 2;
                }
            }
        }
    }
    if let Some(d) = remove {
        return done(place::remove(&d).map(|_| "r7z was removed. Its settings are still in %APPDATA%\\r7z."), quiet);
    }
    if place::payload().is_none() {
        if !quiet && !window::sure("Remove r7z from this computer?\n\nArchives and settings are kept.") {
            return 1;
        }
        return match place::leave(quiet) {
            Ok(()) => 0,
            Err(e) => done(Err(e), quiet),
        };
    }
    if !quiet {
        return window::show(dir);
    }
    let mut w = place::Wish::now(dir);
    if bare {
        w.start = false;
        w.desk = false;
        w.menu = false;
        w.types = false;
        w.path = false;
    }
    done(place::install(&w, &mut |_| {}).map(|_| ""), true)
}
#[cfg(windows)]
fn done(r: Result<&str, String>, quiet: bool) -> i32 {
    match r {
        Ok(s) => {
            if !quiet {
                window::say(s);
            }
            0
        }
        Err(e) => {
            if !quiet {
                window::say(&e);
            }
            eprintln!("{e}");
            1
        }
    }
}
#[cfg(not(windows))]
fn main() {
    eprintln!("This installer is for Windows.");
    std::process::exit(2);
}
