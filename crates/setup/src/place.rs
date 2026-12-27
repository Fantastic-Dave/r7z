//! Putting r7z on the computer and taking it off again.
use r7z_core::arc::*;
use r7z_core::extract::*;
use r7z_core::fmt::sevenz::SevenZ;
use r7z_core::io::*;
use std::io::{Read, Seek, SeekFrom};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use winreg::enums::*;
use winreg::RegKey;

type Res<T> = std::result::Result<T, String>;
const ENTRY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\r7z";
/// Names of all that was installed, one a line.
const LIST: &str = "installed.txt";
const NO_WINDOW: u32 = 0x0800_0000;

fn user() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}
/// Where the archive behind this program starts, and where it ends.
pub fn payload() -> Option<(u64, u64)> {
    let mut f = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let n = f.seek(SeekFrom::End(-16)).ok()?;
    let mut b = [0; 16];
    f.read_exact(&mut b).ok()?;
    let at = u64::from_le_bytes(b[8..].try_into().unwrap());
    (b.starts_with(b"r7zSETUP") && at < n).then_some((at, n))
}
/// Where it is installed now.
pub fn present() -> Option<PathBuf> {
    let d: String = user().open_subkey(ENTRY).ok()?.get_value("InstallLocation").ok()?;
    Some(PathBuf::from(d)).filter(|d| d.is_absolute())
}
/// What to install, and how.
#[derive(Clone)]
pub struct Wish {
    pub dir: PathBuf,
    pub start: bool,
    pub desk: bool,
    pub menu: bool,
    pub types: bool,
    pub path: bool,
}
impl Wish {
    /// Usual choices, or those in force if it is installed already.
    pub fn now(dir: Option<PathBuf>) -> Wish {
        let old = present();
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_default();
        let new = old.is_none();
        let has = |k: &str| user().open_subkey(k).is_ok();
        Wish {
            start: new || link(&FOLDERID_Programs).is_some_and(|l| l.exists()),
            desk: !new && link(&FOLDERID_Desktop).is_some_and(|l| l.exists()),
            menu: new || has("Software\\Classes\\*\\shell\\r7z"),
            types: new || has("Software\\r7z\\Capabilities"),
            path: old.as_ref().is_some_and(|d| path_has(d)),
            dir: dir.or(old).unwrap_or_else(|| base.join("Programs").join("r7z")),
        }
    }
}
struct Ui<'a> {
    say: &'a mut dyn FnMut(u32),
    total: u64,
    done: u64,
    bad: Option<String>,
}
impl ExtractUi for Ui<'_> {
    fn overwrite(&mut self, _: &Path, _: &Entry) -> Answer {
        Answer::YesAll
    }
    fn start(&mut self, _: &str, _: &Entry) {}
    fn progress(&mut self, n: u64) -> r7z_core::Result<()> {
        self.done += n;
        (self.say)((self.done * 100 / self.total.max(1)).min(100) as u32);
        Ok(())
    }
    fn done(&mut self, path: &str, r: Option<&r7z_core::Error>) {
        if let Some(e) = r {
            self.bad.get_or_insert(format!("{path}: {e}"));
        }
    }
}
/// Whether a name from a list is a plain path below the folder.
fn plain(n: &str) -> bool {
    !n.is_empty() && !n.contains(':') && Path::new(n).components().all(|c| matches!(c, Component::Normal(_)))
}
/// Programs in use cannot be replaced.
fn free(p: &Path) -> bool {
    !p.is_file() || std::fs::OpenOptions::new().write(true).open(p).is_ok()
}
/// Waits a while until none of the programs in the folder runs.
pub fn idle(d: &Path) -> bool {
    (0..100).any(|i| {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(100));
        }
        listed(d).iter().all(|n| free(&d.join(n)))
    })
}
pub fn install(w: &Wish, say: &mut dyn FnMut(u32)) -> Res<()> {
    let e = |x: &dyn std::fmt::Display| x.to_string();
    let d = &w.dir;
    if !d.is_absolute() || d.parent().is_none() {
        return Err("Choose a folder with its full path, not a whole drive.".into());
    }
    let me = std::env::current_exe().map_err(|x| e(&x))?;
    let (at, end) = payload().ok_or("This installer is damaged. Download it again.")?;
    // A folder with other things in it must not be mixed up with r7z.
    let ours = d.join(LIST).is_file() || d.join("r7zfm.exe").is_file();
    if !ours && std::fs::read_dir(d).is_ok_and(|mut r| r.next().is_some()) {
        return Err(format!("{} has other files in it. Choose an empty folder or a new one.", d.display()));
    }
    let src = FileSource::open(&me).map_err(|x| e(&x))?;
    let src = section(&src, at, end - at);
    let mut a = SevenZ::open(src, 0, &OpenOpts::default()).map_err(|x| format!("This installer is damaged: {x}. Download it again."))?;
    let names: Vec<String> = a.entries().iter().filter(|x| !x.is_dir).map(|x| x.path.replace('/', "\\")).collect();
    for n in names.iter().map(|n| &**n).chain(["uninstall.exe"]) {
        if !free(&d.join(n)) {
            return Err(format!("{n} is in use. Close r7z and try again."));
        }
    }
    std::fs::create_dir_all(d).map_err(|x| format!("{}: {x}\n\nChoose a folder you may write to.", d.display()))?;
    let old = listed(d);
    let total: u64 = a.entries().iter().filter_map(|x| x.size).sum();
    let mut ui = Ui { say, total, done: 0, bad: None };
    let o = ExtractOpts { out: d.clone(), paths: true, overwrite: Overwrite::Always, symlinks: false, mtime: true, zone_id: None, strip: String::new() };
    let all: Vec<usize> = (0..a.entries().len()).collect();
    let mut x = Extractor::new(o, &mut ui);
    let r = r7z_core::fmt::extract(a.as_mut(), &all, &mut x).and_then(|_| x.finish().map(|_| ()));
    r.map_err(|x| e(&x))?;
    if let Some(b) = ui.bad {
        return Err(b);
    }
    // The uninstaller is this program without the archive.
    let mut un = std::fs::File::open(&me).map_err(|x| e(&x))?.take(at);
    let mut f = std::fs::File::create(d.join("uninstall.exe")).map_err(|x| e(&x))?;
    std::io::copy(&mut un, &mut f).map_err(|x| e(&x))?;
    drop(f);
    std::fs::write(d.join(LIST), names.join("\n")).map_err(|x| e(&x))?;
    // Files of an earlier version that are gone from this one.
    for n in old.iter().filter(|n| !names.contains(n)) {
        let _ = std::fs::remove_file(d.join(n));
    }
    let k = user().create_subkey(ENTRY).map_err(|x| e(&x))?.0;
    let un = d.join("uninstall.exe").display().to_string();
    let icon = d.join("r7zfm.exe").display().to_string();
    let set = |n: &str, v: &str| k.set_value(n, &v);
    set("DisplayName", "r7z")
        .and_then(|_| set("DisplayVersion", env!("CARGO_PKG_VERSION")))
        .and_then(|_| set("Publisher", "r7z"))
        .and_then(|_| set("DisplayIcon", &icon))
        .and_then(|_| set("InstallLocation", &d.display().to_string()))
        .and_then(|_| set("UninstallString", &format!("\"{un}\"")))
        .and_then(|_| set("QuietUninstallString", &format!("\"{un}\" /S")))
        .and_then(|_| k.set_value("EstimatedSize", &((total / 1024) as u32)))
        .and_then(|_| k.set_value("NoModify", &1u32))
        .and_then(|_| k.set_value("NoRepair", &1u32))
        .map_err(|x| e(&x))?;
    let mut bad = vec![];
    for (id, on, n) in [(&FOLDERID_Programs, w.start, "Start menu"), (&FOLDERID_Desktop, w.desk, "desktop")] {
        let Some(l) = link(id) else { continue };
        if !on {
            let _ = std::fs::remove_file(l);
        } else if let Err(x) = shortcut(&l, &d.join("r7zfm.exe")) {
            bad.push(format!("the shortcut for the {n} ({})", x.message()));
        }
    }
    if set_path(d, w.path).is_err() {
        bad.push("the PATH".into());
    }
    let fm = |v: &str| Command::new(d.join("r7zfm.exe")).arg(v).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
    if !fm(if w.menu { "--register-menu" } else { "--unregister-menu" }) {
        bad.push("the right-click menu".into());
    }
    if !fm(if w.types { "--register-types" } else { "--unregister-types" }) {
        bad.push("the file types".into());
    }
    if bad.is_empty() { Ok(()) } else { Err(format!("r7z is installed, but this did not work: {}.", bad.join(", "))) }
}
fn listed(d: &Path) -> Vec<String> {
    std::fs::read_to_string(d.join(LIST)).unwrap_or_default().lines().filter(|n| plain(n)).map(String::from).collect()
}
fn link(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        Some(PathBuf::from(s?).join("r7z.lnk"))
    }
}
fn shortcut(l: &Path, to: &Path) -> windows::core::Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let s: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        s.SetPath(&HSTRING::from(to))?;
        s.SetDescription(&HSTRING::from("Opens and makes archives"))?;
        s.cast::<IPersistFile>()?.Save(&HSTRING::from(l), true)
    }
}
fn same(a: &str, d: &Path) -> bool {
    a.trim_end_matches('\\').eq_ignore_ascii_case(d.display().to_string().trim_end_matches('\\'))
}
fn path_has(d: &Path) -> bool {
    user().open_subkey("Environment").and_then(|k| k.get_value::<String, _>("Path")).is_ok_and(|p| p.split(';').any(|x| same(x, d)))
}
/// Adds the folder to this user's PATH or takes it out, and touches nothing
/// else in it.
fn set_path(d: &Path, on: bool) -> std::io::Result<()> {
    if path_has(d) == on {
        return Ok(());
    }
    let k = user().create_subkey("Environment")?.0;
    let (old, ty): (String, _) = match k.get_raw_value("Path") {
        Ok(v) => (k.get_value("Path")?, v.vtype),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (String::new(), REG_EXPAND_SZ),
        Err(e) => return Err(e),
    };
    let mut v: Vec<String> = if old.is_empty() { vec![] } else { old.split(';').filter(|x| !same(x, d)).map(String::from).collect() };
    if on {
        if v.last().is_some_and(|x| x.is_empty()) {
            v.pop();
        }
        v.push(d.display().to_string());
    }
    let b: Vec<u8> = v.join(";").encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect();
    k.set_raw_value("Path", &winreg::RegValue { bytes: b.into(), vtype: ty })?;
    let env = HSTRING::from("Environment");
    unsafe { SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(env.as_ptr() as isize), SMTO_ABORTIFHUNG, 2000, None) };
    Ok(())
}
/// A program cannot delete itself: a copy in the folder for temporary files
/// does the work.
pub fn leave(quiet: bool) -> Res<()> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let d = me.parent().ok_or("no folder")?;
    if !d.join(LIST).is_file() {
        return Err("There is no r7z beside this program to remove.".into());
    }
    let t = std::env::temp_dir().join(format!("r7z-uninstall-{}", std::process::id()));
    std::fs::create_dir(&t).map_err(|e| e.to_string())?;
    let c = t.join("uninstall.exe");
    std::fs::copy(&me, &c).map_err(|e| e.to_string())?;
    let mut x = Command::new(&c);
    x.current_dir(&t).arg("--remove").arg(d);
    if quiet {
        x.arg("--quiet");
    }
    x.spawn().map(|_| ()).map_err(|e| e.to_string())
}
pub fn remove(d: &Path) -> Res<()> {
    if !d.is_absolute() || !d.join(LIST).is_file() {
        return Err("There is no r7z in that folder.".into());
    }
    let names = listed(d);
    for n in &names {
        if !free(&d.join(n)) {
            return Err(format!("{n} is in use. Close r7z and try again."));
        }
    }
    // Unless another copy has taken its place, forget it in the registry too.
    if present().is_none_or(|p| same(&p.display().to_string(), d)) {
        let _ = Command::new(d.join("r7zfm.exe")).arg("--unregister").creation_flags(NO_WINDOW).status();
        for id in [&FOLDERID_Programs, &FOLDERID_Desktop] {
            if let Some(l) = link(id) {
                let _ = std::fs::remove_file(l);
            }
        }
        let _ = user().delete_subkey_all(ENTRY);
    }
    let _ = set_path(d, false);
    let mut left = vec![];
    let mut dirs = std::collections::BTreeSet::new();
    for n in names.iter().map(|n| &**n).chain(["uninstall.exe", LIST]) {
        let p = d.join(n);
        // The program that started this one may still be closing.
        let gone = (0..50).any(|i| {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            std::fs::remove_file(&p).is_ok() || !p.exists()
        });
        if !gone {
            left.push(n.to_string());
        }
        let mut q = Path::new(n).parent();
        while let Some(x) = q.filter(|x| !x.as_os_str().is_empty()) {
            dirs.insert(d.join(x));
            q = x.parent();
        }
    }
    // Only folders that are empty now go: files put there since are kept.
    for x in dirs.iter().rev() {
        let _ = std::fs::remove_dir(x);
    }
    let _ = std::fs::remove_dir(d);
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    if left.is_empty() { Ok(()) } else { Err(format!("These files could not be deleted: {}", left.join(", "))) }
}
pub fn open(what: &str, arg: &str) {
    let (w, a) = (HSTRING::from(what), HSTRING::from(arg));
    unsafe { ShellExecuteW(None, PCWSTR::null(), &w, &a, PCWSTR::null(), SW_SHOWNORMAL) };
}
