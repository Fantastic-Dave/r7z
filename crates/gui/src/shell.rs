//! File associations, each system's own way; on Windows also
//! Explorer integration through per-user registry keys (no DLL in Explorer),
//! and collecting the several processes Explorer starts for a selection.
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// Explorer starts one process per selected file. The first becomes the
/// leader, waits a moment and takes over the names the others leave.
pub fn collect(verb: &str, files: Vec<PathBuf>) -> Option<Vec<PathBuf>> {
    if files.len() != 1 || !cfg!(windows) {
        return Some(files);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("r7z").join("queue").join(verb.trim_start_matches('-'));
    if std::fs::create_dir_all(&base).is_err() {
        return Some(files);
    }
    let lock = base.join("leader");
    if let Ok(m) = std::fs::metadata(&lock).and_then(|m| m.modified()) {
        if SystemTime::now().duration_since(m).map_or(true, |d| d > Duration::from_secs(10)) {
            let _ = std::fs::remove_file(&lock); // left by a crash
        }
    }
    let leader = std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_ok();
    let note = |i: u32| base.join(format!("{}-{i}.txt", std::process::id()));
    if !leader {
        let tmp = base.join(format!("{}.tmp", std::process::id()));
        if std::fs::write(&tmp, files[0].to_string_lossy().as_bytes()).is_ok() && std::fs::rename(&tmp, note(0)).is_ok() {
            // If nobody picks the note up, do the work here.
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                if !note(0).exists() {
                    return None;
                }
            }
            let _ = std::fs::remove_file(note(0));
        }
        return Some(files);
    }
    let mut all = files;
    let mut idle = 0;
    while idle < 4 {
        std::thread::sleep(Duration::from_millis(100));
        idle += 1;
        for e in std::fs::read_dir(&base).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().map_or(false, |x| x == "txt") {
                if let Ok(s) = std::fs::read_to_string(&p) {
                    all.push(s.into());
                    idle = 0;
                }
                let _ = std::fs::remove_file(&p);
            }
        }
    }
    let _ = std::fs::remove_file(&lock);
    all.sort();
    all.dedup();
    Some(all)
}

#[cfg(windows)]
mod reg {
    use crate::types;
    use std::collections::{HashMap, HashSet};
    use std::io;
    use winreg::enums::*;
    use winreg::RegKey;
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, SHChangeNotify, ASSOCSTR_EXECUTABLE, ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_PROGID, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn set(k: &str, name: &str, v: &str) -> io::Result<()> {
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!("Software\\Classes\\{k}"))?.0.set_value(name, &v)
    }
    pub fn register() -> io::Result<()> {
        let exe = std::env::current_exe()?.display().to_string();
        // Explorer evaluates this for every file, so only the usual types.
        const COMMON: &[&str] = &["tbz2", "tzst", "lzma", "br", "lha", "z", "arc", "sitx", "vmdk", "qcow2", "img", "nrg", "mdf", "rpf", "pak", "bsa", "ba2", "mpq", "cso", "rvz", "7z", "zip", "rar", "001", "tar", "gz", "tgz", "bz2", "xz", "txz", "zst", "lz4", "cab", "iso", "wim", "jar", "deb", "rpm", "arj", "lzh", "vhd", "vhdx", "uha", "ace", "zpaq", "sit", "cue", "chd"];
        let arcs = COMMON.iter().map(|e| format!("System.FileExtension:=\".{e}\"")).collect::<Vec<_>>().join(" OR ");
        let menu: [(&str, &str, bool); 9] = [
            ("--open", "Open archive", true),
            ("--extract", "Extract files...", true),
            ("--extract-here", "Extract here", true),
            ("--extract-to", "Extract to its own folder", true),
            ("--test", "Test archive", true),
            ("--add", "Add to archive...", false),
            ("--add-7z", "Add to .7z", false),
            ("--add-zip", "Add to .zip", false),
            ("--hash", "Checksums", false),
        ];
        for class in ["*", "Directory"] {
            let base = format!("{class}\\shell\\r7z");
            set(&base, "MUIVerb", "r7z")?;
            set(&base, "Icon", &exe)?;
            set(&base, "SubCommands", "")?;
            for (i, (verb, label, only)) in menu.iter().enumerate() {
                if *only && class == "Directory" {
                    continue;
                }
                let k = format!("{base}\\shell\\{i:02}{}", verb.trim_start_matches('-'));
                set(&k, "MUIVerb", label)?;
                if *only {
                    set(&k, "AppliesTo", &arcs)?;
                }
                set(&format!("{k}\\command"), "", &format!("\"{exe}\" {verb} \"%1\""))?;
            }
        }
        Ok(())
    }
    pub fn unregister() -> io::Result<()> {
        // Only keys made by `register` are touched.
        for k in ["*\\shell\\r7z", "Directory\\shell\\r7z"] {
            drop_key(&format!("Software\\Classes\\{k}"))?;
        }
        Ok(())
    }
    fn drop_key(k: &str) -> io::Result<()> {
        match RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(k) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
    /// Removes a key only if nothing is left in it.
    fn drop_empty(k: &str) {
        let u = RegKey::predef(HKEY_CURRENT_USER);
        if u.open_subkey(k).is_ok_and(|k| k.enum_keys().next().is_none() && k.enum_values().next().is_none()) {
            let _ = u.delete_subkey(k);
        }
    }
    const CAPS: &str = "Software\\r7z\\Capabilities";
    /// Tells Windows which types r7z can open, the way Windows 10 and 11 want
    /// it: listed under RegisteredApplications for this user. Which program
    /// opens a type stays the choice of the person, made in Windows' settings.
    ///
    /// A type nobody else opens gets r7z as its default right away, as any
    /// installer may do; a choice made in Windows' settings always goes first.
    pub fn associate(types: &[String]) -> io::Result<()> {
        let u = RegKey::predef(HKEY_CURRENT_USER);
        let classes = u.create_subkey("Software\\Classes")?.0;
        let exe = std::env::current_exe()?.display().to_string();
        let open = format!("\"{exe}\" \"%1\"");
        // Asked before anything is written, which would change the answers.
        let free: HashSet<&str> = types.iter().map(|t| &**t).filter(|t| unowned(t)).collect();
        // Whatever is there from before, of any version.
        let old: HashSet<String> = classes.enum_keys().flatten().filter_map(|k| k.strip_prefix("r7z.").map(String::from)).collect();
        for e in old.iter().filter(|e| !types.contains(e)) {
            drop_key(&format!("Software\\Classes\\r7z.{e}"))?;
            let ext = format!("Software\\Classes\\.{e}");
            if let Ok(k) = u.open_subkey_with_flags(format!("{ext}\\OpenWithProgids"), KEY_SET_VALUE) {
                let _ = k.delete_value(format!("r7z.{e}"));
            }
            clear_default(&u, e);
            drop_empty(&format!("{ext}\\OpenWithProgids"));
            drop_empty(&ext);
        }
        drop_key(CAPS)?;
        let names: HashMap<&str, &str> = types::all().copied().collect();
        for e in types {
            let name = names.get(&**e).copied().unwrap_or("Archive");
            let id = format!("r7z.{e}");
            let k = classes.create_subkey(&id)?.0;
            k.set_value("", &name)?;
            k.set_value("FriendlyTypeName", &name)?;
            k.create_subkey("DefaultIcon")?.0.set_value("", &format!("\"{exe}\",0"))?;
            k.create_subkey("shell\\open\\command")?.0.set_value("", &open)?;
            let a = k.create_subkey("Application")?.0;
            a.set_value("ApplicationName", &"r7z")?;
            a.set_value("ApplicationDescription", &"Opens and makes archives")?;
            a.set_value("ApplicationIcon", &format!("{exe},0"))?;
            let x = classes.create_subkey(format!(".{e}"))?.0;
            x.create_subkey("OpenWithProgids")?.0.set_value(&id, &"")?;
            if free.contains(&**e) {
                x.set_value("", &id)?;
            } else {
                clear_default(&u, e);
            }
        }
        // The program itself, as "Open with" lists it.
        let app = "Applications\\r7zfm.exe";
        drop_key(&format!("Software\\Classes\\{app}"))?;
        if types.is_empty() {
            if let Ok(k) = u.open_subkey_with_flags("Software\\RegisteredApplications", KEY_SET_VALUE) {
                let _ = k.delete_value("r7z");
            }
            drop_empty("Software\\r7z");
        } else {
            set(app, "FriendlyAppName", "r7z")?;
            set(&format!("{app}\\shell\\open\\command"), "", &open)?;
            let sup = classes.create_subkey(format!("{app}\\SupportedTypes"))?.0;
            let caps = u.create_subkey(CAPS)?.0;
            caps.set_value("ApplicationName", &"r7z")?;
            caps.set_value("ApplicationDescription", &"Opens, tests and makes archives, disc images and game files")?;
            caps.set_value("ApplicationIcon", &format!("{exe},0"))?;
            let f = caps.create_subkey("FileAssociations")?.0;
            for t in types {
                f.set_value(format!(".{t}"), &format!("r7z.{t}"))?;
                sup.set_value(format!(".{t}"), &"")?;
            }
            u.create_subkey("Software\\RegisteredApplications")?.0.set_value("r7z", &CAPS)?;
        }
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
        Ok(())
    }
    /// Whether no other program opens this type, now or by an older rule.
    fn unowned(ext: &str) -> bool {
        // Looked up for this user and for everybody: the merged view shows only one.
        let taken = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].iter().any(|h| {
            let v: String = RegKey::predef(*h).open_subkey(format!("Software\\Classes\\.{ext}")).and_then(|k| k.get_value("")).unwrap_or_default();
            !v.is_empty() && !v.starts_with("r7z.")
        });
        let (who, us) = opener(ext);
        !taken && (who.is_empty() || us)
    }
    /// Takes back the default of a type if it is r7z's.
    fn clear_default(u: &RegKey, ext: &str) {
        if let Ok(k) = u.open_subkey_with_flags(format!("Software\\Classes\\.{ext}"), KEY_READ | KEY_SET_VALUE) {
            if k.get_value::<String, _>("").is_ok_and(|v| v.starts_with("r7z.")) {
                let _ = k.delete_value("");
            }
        }
    }
    /// The types offered to Windows, and whether they lead to this program.
    pub fn associated() -> (Vec<String>, bool) {
        let u = RegKey::predef(HKEY_CURRENT_USER);
        let Ok(k) = u.open_subkey(format!("{CAPS}\\FileAssociations")) else { return (vec![], true) };
        let v: Vec<String> = k.enum_values().flatten().map(|v| v.0.trim_start_matches('.').to_string()).collect();
        let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
        let here = v.first().and_then(|t| u.open_subkey(format!("Software\\Classes\\r7z.{t}\\shell\\open\\command")).ok()).and_then(|k| k.get_value::<String, _>("").ok()).is_none_or(|c| c.contains(&exe));
        (v, here)
    }
    /// The program that opens this type now: its name, and whether it is r7z.
    fn opener(ext: &str) -> (String, bool) {
        let w: Vec<u16> = format!(".{ext}").encode_utf16().chain([0]).collect();
        let ask = |what| {
            let mut b = [0u16; 512];
            let mut n = b.len() as u32;
            // 0x400: leave out Windows' offer to look for a program.
            let r = unsafe { AssocQueryStringW(0x400, what, w.as_ptr(), std::ptr::null(), b.as_mut_ptr(), &mut n) };
            if r == 0 { String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]) } else { String::new() }
        };
        let id = ask(ASSOCSTR_PROGID);
        // Chosen under "Open with", it goes by the program instead of the type.
        let us = id.starts_with("r7z.") || std::env::current_exe().is_ok_and(|e| e.to_string_lossy().eq_ignore_ascii_case(&ask(ASSOCSTR_EXECUTABLE)));
        (ask(ASSOCSTR_FRIENDLYAPPNAME), us)
    }
    pub fn openers() -> HashMap<&'static str, (String, bool)> {
        types::all().map(|t| (t.0, opener(t.0))).collect()
    }
    /// Windows' page where the person chooses. Older versions of Windows 10
    /// and 11 show the list of all programs instead of r7z's own page.
    pub fn choose() -> io::Result<()> {
        open::that_detached("ms-settings:defaultapps?registeredAppUser=r7z")
    }
    pub fn registered() -> bool {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Classes\\*\\shell\\r7z").is_ok()
    }
}
/// The right-click menu is for Explorer only.
#[cfg(not(windows))]
mod menu {
    use std::io;
    pub fn register() -> io::Result<()> {
        Err(io::Error::other("the right-click menu is available on Windows only"))
    }
    pub fn unregister() -> io::Result<()> {
        register()
    }
    pub fn registered() -> bool {
        false
    }
    /// Elsewhere r7z makes the choice itself, so nothing is left to confirm.
    pub fn choose() -> io::Result<()> {
        Ok(())
    }
}
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
/// Android has the types in the app's manifest; see `droid::parts`.
#[cfg(target_os = "android")]
mod phone {
    pub fn associate(_: &[String]) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub fn associated() -> (Vec<String>, bool) {
        (vec![], true)
    }
    pub fn openers() -> std::collections::HashMap<&'static str, (String, bool)> {
        Default::default()
    }
}
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(windows))]
pub use menu::*;
#[cfg(target_os = "android")]
pub use phone::*;
#[cfg(windows)]
pub use reg::*;
