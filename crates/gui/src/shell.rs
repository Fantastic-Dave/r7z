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

/// What can be associated: extensions with the names Explorer shows for them.
/// Types that belong to other programs (documents, programs, phone apps) are
/// not offered.
pub const TYPES: &[(&str, &[(&str, &str)])] = &[
    (
        "Archives",
        &[
            ("7z", "7z archive"), ("zip", "ZIP archive"), ("zipx", "ZIP archive"), ("rar", "RAR archive"), ("001", "Split archive"), ("tar", "TAR archive"), ("gz", "GZip archive"), ("tgz", "TAR.GZ archive"), ("bz2", "BZip2 archive"), ("tbz2", "TAR.BZ2 archive"),
            ("xz", "XZ archive"), ("txz", "TAR.XZ archive"), ("lzma", "LZMA archive"), ("zst", "Zstandard archive"), ("tzst", "TAR.ZST archive"), ("lz4", "LZ4 archive"), ("br", "Brotli archive"), ("lz", "LZip archive"), ("bz3", "BZip3 archive"), ("sz", "Snappy archive"),
            ("cab", "Cabinet archive"), ("arj", "ARJ archive"), ("lzh", "LZH archive"), ("lha", "LHA archive"), ("z", "Compress archive"), ("cpio", "CPIO archive"), ("rpm", "RPM package"), ("deb", "Debian package"), ("xar", "XAR archive"), ("uha", "UHA archive"),
            ("ace", "ACE archive"), ("arc", "ARC archive"), ("zoo", "ZOO archive"), ("zpaq", "ZPAQ archive"), ("alz", "ALZip archive"), ("egg", "EGG archive"), ("sit", "StuffIt archive"), ("sitx", "StuffIt X archive"), ("cpt", "Compact Pro archive"), ("hqx", "BinHex file"),
            ("lzx", "LZX archive"), ("lzo", "LZOP archive"), ("lrz", "Lrzip archive"), ("par2", "PAR2 recovery data"), ("warc", "Web archive"),
        ],
    ),
    (
        "Disc images",
        &[
            ("iso", "Disc image"), ("bin", "Raw disc image"), ("cue", "Disc cue sheet"), ("mdf", "Alcohol disc image"), ("mds", "Alcohol disc image"), ("nrg", "Nero disc image"), ("ccd", "CloneCD image"), ("cdi", "DiscJuggler image"), ("gdi", "Dreamcast image"), ("chd", "CHD image"),
            ("cso", "Compressed ISO"), ("zso", "Compressed ISO"), ("dax", "Compressed ISO"), ("isz", "Compressed ISO"), ("ecm", "ECM image"), ("daa", "PowerISO image"), ("gbi", "gBurner image"), ("uif", "MagicISO image"), ("cif", "Easy CD Creator image"), ("c2d", "WinOnCD image"),
            ("b5t", "BlindWrite image"), ("b6t", "BlindWrite image"), ("toast", "Toast image"), ("udf", "UDF image"), ("rvz", "GameCube or Wii image"), ("wia", "Wii image"), ("wbfs", "Wii image"), ("gcz", "GameCube image"), ("gcm", "GameCube image"), ("wux", "Wii U image"), ("xiso", "Xbox image"),
        ],
    ),
    (
        "Disks",
        &[
            ("wim", "Windows image"), ("esd", "Windows image"), ("swm", "Split Windows image"), ("vhd", "Virtual disk"), ("vhdx", "Virtual disk"), ("vmdk", "VMware disk"), ("vdi", "VirtualBox disk"), ("qcow2", "QEMU disk"), ("dmg", "Mac disk image"), ("img", "Disk image"), ("squashfs", "SquashFS image"), ("btrfs", "Btrfs image"), ("xfs", "XFS image"),
            ("e01", "EnCase image"), ("ima", "Floppy image"), ("imd", "Floppy image"), ("d88", "Floppy image"), ("adf", "Amiga disk"), ("hdf", "Amiga disk"), ("dms", "Amiga disk"), ("luks", "Encrypted disk"),
        ],
    ),
    (
        "Games",
        &[
            ("pak", "Game archive"), ("vpk", "Source engine archive"), ("bsa", "Bethesda archive"), ("ba2", "Bethesda archive"), ("rpf", "Rockstar archive"), ("mpq", "Blizzard archive"), ("mix", "Command & Conquer archive"), ("big", "Command & Conquer archive"), ("meg", "Petroglyph archive"), ("wad", "WAD archive"), ("grp", "Build engine archive"), ("pck", "Godot archive"), ("utoc", "Unreal archive"),
            ("bundle", "Game bundle"), ("unity3d", "Unity bundle"), ("assets", "Unity assets"), ("rpa", "Ren'Py archive"), ("rgssad", "RPG Maker archive"), ("rgss2a", "RPG Maker archive"), ("rgss3a", "RPG Maker archive"), ("cpk", "CRI archive"), ("xp3", "Kirikiri archive"), ("package", "Sims package"),
            ("psarc", "PlayStation archive"), ("sarc", "Nintendo archive"), ("szs", "Nintendo archive"), ("narc", "Nintendo DS archive"), ("nds", "Nintendo DS game"), ("dcx", "FromSoftware archive"), ("mca", "Minecraft region"), ("nsp", "Switch package"), ("xci", "Switch card"), ("cia", "3DS package"), ("3ds", "3DS game"), ("pbp", "PSP package"),
        ],
    ),
];
/// More that a double click opens inside r7z.
pub const MORE: &[&str] = &["apk", "appx", "archive", "asar", "chm", "ciso", "crx", "eml", "ha", "hdr", "hyp", "ipa", "j", "jar", "liz", "lsv", "lz5", "mar", "mbox", "mht", "mhtml", "msi", "ova", "pit", "pkg", "rz", "sc2map", "sc2replay", "sea", "simg", "sqz", "taz", "tlz4", "uc2", "ucas", "uu", "uue", "w3m", "w3x", "xpi", "xxe", "yenc"];
/// Ticked at first.
pub const USUAL: &[&str] = &["7z", "zip", "rar", "001", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "lzma", "zst", "tzst", "lz4", "cab", "arj", "lzh", "lha", "z", "wim", "uha", "ace", "arc", "zpaq"];

#[cfg(windows)]
mod reg {
    use super::TYPES;
    use std::io;
    use winreg::enums::*;
    use winreg::RegKey;
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, SHChangeNotify, ASSOCSTR_FRIENDLYAPPNAME, ASSOCSTR_PROGID, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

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
    pub fn associate(types: &[String]) -> io::Result<()> {
        let u = RegKey::predef(HKEY_CURRENT_USER);
        let exe = std::env::current_exe()?.display().to_string();
        let open = format!("\"{exe}\" \"%1\"");
        drop_key("Software\\Classes\\r7z.Archive")?; // of earlier versions
        drop_key(CAPS)?;
        for (e, name) in TYPES.iter().flat_map(|g| g.1) {
            let id = format!("r7z.{e}");
            let with = format!("Software\\Classes\\.{e}\\OpenWithProgids");
            if !types.iter().any(|t| t == e) {
                drop_key(&format!("Software\\Classes\\{id}"))?;
                if let Ok(k) = u.open_subkey_with_flags(&with, KEY_SET_VALUE) {
                    let _ = k.delete_value(&id);
                    let _ = k.delete_value("r7z.Archive");
                    drop(k);
                    drop_empty(&with);
                    drop_empty(&format!("Software\\Classes\\.{e}"));
                }
                continue;
            }
            set(&id, "", name)?;
            set(&id, "FriendlyTypeName", name)?;
            set(&format!("{id}\\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
            set(&format!("{id}\\Application"), "ApplicationName", "r7z")?;
            set(&format!("{id}\\Application"), "ApplicationDescription", "Opens and makes archives")?;
            set(&format!("{id}\\Application"), "ApplicationIcon", &format!("{exe},0"))?;
            set(&format!("{id}\\shell\\open\\command"), "", &open)?;
            let k = u.create_subkey(&with)?.0;
            k.set_value(&id, &"")?;
            let _ = k.delete_value("r7z.Archive");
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
            let caps = u.create_subkey(CAPS)?.0;
            caps.set_value("ApplicationName", &"r7z")?;
            caps.set_value("ApplicationDescription", &"Opens, tests and makes archives, disc images and game files")?;
            caps.set_value("ApplicationIcon", &format!("{exe},0"))?;
            let f = caps.create_subkey("FileAssociations")?.0;
            for t in types {
                f.set_value(format!(".{t}"), &format!("r7z.{t}"))?;
                set(&format!("{app}\\SupportedTypes"), &format!(".{t}"), "")?;
            }
            u.create_subkey("Software\\RegisteredApplications")?.0.set_value("r7z", &CAPS)?;
        }
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, std::ptr::null(), std::ptr::null()) };
        Ok(())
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
    pub fn opener(ext: &str) -> (String, bool) {
        let w: Vec<u16> = format!(".{ext}").encode_utf16().chain([0]).collect();
        let ask = |what| {
            let mut b = [0u16; 512];
            let mut n = b.len() as u32;
            // 0x400: leave out Windows' offer to look for a program.
            let r = unsafe { AssocQueryStringW(0x400, what, w.as_ptr(), std::ptr::null(), b.as_mut_ptr(), &mut n) };
            if r == 0 { String::from_utf16_lossy(&b[..(n as usize).clamp(1, b.len()) - 1]) } else { String::new() }
        };
        let id = ask(ASSOCSTR_PROGID);
        (ask(ASSOCSTR_FRIENDLYAPPNAME), id.starts_with("r7z."))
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
    pub fn associate(_: &[String]) -> io::Result<()> {
        Err(io::Error::other("file types can be set on Windows only"))
    }
    pub fn associated() -> (Vec<String>, bool) {
        (vec![], true)
    }
    pub fn opener(_: &str) -> (String, bool) {
        (String::new(), false)
    }
    pub fn choose() -> io::Result<()> {
        associate(&[])
    }
}
pub use reg::*;
