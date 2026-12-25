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

pub const EXTS: &[&str] = &[
    "7z", "zip", "zipx", "jar", "rar", "001", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "lzma", "zst", "tzst", "lz4", "tlz4", "lz5", "liz", "br", "lz", "z", "taz",
    "cab", "iso", "udf", "arj", "lzh", "lha", "cpio", "rpm", "deb", "wim", "swm", "esd", "dmg", "vhd", "vhdx", "vmdk", "vdi", "qcow2", "squashfs", "xar", "pkg", "chm", "msi", "img",
    "uha", "ace", "zoo", "arc", "ha", "j", "uc2", "sqz", "hyp", "lzx", "dms", "adf", "hdf", "alz", "egg", "sit", "sitx", "sea", "cpt", "hqx", "pit", "zpaq", "rz", "lrz",
    "lzo", "warc", "mar", "bin", "cue", "gdi", "ccd", "mds", "mdf", "nrg", "cdi", "chd", "cso", "ciso", "zso", "isz", "ecm", "e01", "simg", "ova", "asar", "crx", "xpi", "apk",
    "ipa", "appx", "hdr", "vpk", "bsa", "rpf", "utoc", "ucas", "pak", "ba2", "mpq", "w3x", "w3m", "sc2map", "sc2replay", "rpa", "rgssad", "rgss2a", "rgss3a", "bundle", "unity3d", "assets", "lsv", "archive", "grp", "wad", "pck", "eml", "mbox", "mht", "mhtml", "uu", "uue", "xxe", "yenc",
];

#[cfg(windows)]
mod reg {
    use super::EXTS;
    use std::io;
    use winreg::enums::*;
    use winreg::RegKey;

    fn set(k: &str, name: &str, v: &str) -> io::Result<()> {
        RegKey::predef(HKEY_CURRENT_USER).create_subkey(format!("Software\\Classes\\{k}"))?.0.set_value(name, &v)
    }
    pub fn register() -> io::Result<()> {
        let exe = std::env::current_exe()?.display().to_string();
        // Explorer evaluates this for every file, so only the usual types.
        const COMMON: [&str; 28] = ["7z", "zip", "rar", "001", "tar", "gz", "tgz", "bz2", "xz", "txz", "zst", "lz4", "cab", "iso", "wim", "jar", "deb", "rpm", "arj", "lzh", "vhd", "vhdx", "uha", "ace", "zpaq", "sit", "cue", "chd"];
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
        // Offer to open archives; the user picks the default in Windows.
        set("r7z.Archive", "", "Archive")?;
        set("r7z.Archive\\DefaultIcon", "", &format!("{exe},0"))?;
        set("r7z.Archive\\shell\\open\\command", "", &format!("\"{exe}\" \"%1\""))?;
        for e in EXTS {
            set(&format!(".{e}\\OpenWithProgids"), "r7z.Archive", "")?;
        }
        Ok(())
    }
    pub fn unregister() -> io::Result<()> {
        let c = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Software\\Classes", KEY_ALL_ACCESS)?;
        // Only keys made by `register` are touched.
        for k in ["*\\shell\\r7z", "Directory\\shell\\r7z", "r7z.Archive"] {
            match c.delete_subkey_all(k) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        for e in EXTS {
            if let Ok(k) = c.open_subkey_with_flags(format!(".{e}\\OpenWithProgids"), KEY_ALL_ACCESS) {
                let _ = k.delete_value("r7z.Archive");
            }
        }
        Ok(())
    }
    pub fn registered() -> bool {
        RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Classes\\*\\shell\\r7z").is_ok()
    }
}
#[cfg(not(windows))]
mod reg {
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
}
pub use reg::*;
