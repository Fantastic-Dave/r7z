//! What the window needs from the operating system: drives, known folders,
//! file icons and type names, the file clipboard, dates, colours and fonts.
use eframe::egui::{Color32, ColorImage};
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub struct Drive {
    pub path: PathBuf,
    pub name: String,
    pub total: u64,
    pub free: u64,
}
/// Whose icon is wanted.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Pic {
    Folder,
    /// Any file with this extension.
    Ext(String),
    /// This very file, folder or drive.
    File(PathBuf),
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::ptr::{null, null_mut};
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Globalization::*;
    use windows_sys::Win32::Graphics::Dwm::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::Storage::FileSystem::*;
    use windows_sys::Win32::System::Com::*;
    use windows_sys::Win32::System::DataExchange::*;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::System::Time::*;
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    fn wide(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain([0]).collect()
    }
    fn text(b: &[u16]) -> String {
        String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())])
    }
    pub fn drives() -> Vec<Drive> {
        let mut v = vec![];
        // SAFETY: plain queries; every buffer is passed with its length.
        unsafe {
            // Empty card readers must not pop up a question.
            let old = windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode(1);
            let set = GetLogicalDrives();
            for i in (0..26).filter(|i| set >> i & 1 != 0) {
                let c = (b'A' + i) as char;
                let path = PathBuf::from(format!("{c}:\\"));
                let w = wide(&path);
                let kind = GetDriveTypeW(w.as_ptr());
                let mut name = [0u16; 262];
                let (mut free, mut total) = (0, 0);
                let there = GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, null_mut()) != 0;
                if there {
                    GetVolumeInformationW(w.as_ptr(), name.as_mut_ptr(), 261, null_mut(), null_mut(), null_mut(), null_mut(), 0);
                }
                let mut n = text(&name);
                if n.is_empty() {
                    n = match kind {
                        2 => "Removable disk",
                        4 => "Network drive",
                        5 => "CD drive",
                        _ => "Local Disk",
                    }
                    .into();
                }
                v.push(Drive { path, name: format!("{n} ({c}:)"), total, free });
            }
            windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode(old);
        }
        v
    }
    pub fn known(id: usize) -> Option<PathBuf> {
        let g = [FOLDERID_Desktop, FOLDERID_Downloads, FOLDERID_Documents, FOLDERID_Pictures, FOLDERID_Music, FOLDERID_Videos][id];
        // SAFETY: the returned string ends in a zero and is freed as asked for.
        unsafe {
            let mut p = null_mut();
            let ok = SHGetKnownFolderPath(&g, 0, null_mut(), &mut p) >= 0 && !p.is_null();
            let r = ok.then(|| {
                let n = (0..).take_while(|i| *p.add(*i) != 0).count();
                PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, n)))
            });
            CoTaskMemFree(p as _);
            r
        }
    }
    fn info(p: &Pic, flags: u32) -> SHFILEINFOW {
        let (path, attr, by) = match p {
            Pic::Folder => (PathBuf::from("folder"), FILE_ATTRIBUTE_DIRECTORY, SHGFI_USEFILEATTRIBUTES),
            Pic::Ext(e) => (PathBuf::from(format!("x.{e}")), FILE_ATTRIBUTE_NORMAL, SHGFI_USEFILEATTRIBUTES),
            Pic::File(f) => (f.clone(), 0, 0),
        };
        // SAFETY: the structure is plain data and passed with its size.
        unsafe {
            let mut i: SHFILEINFOW = std::mem::zeroed();
            SHGetFileInfoW(wide(&path).as_ptr(), attr, &mut i, size_of::<SHFILEINFOW>() as u32, flags | by);
            i
        }
    }
    pub fn type_name(ext: &str, dir: bool) -> String {
        let p = if dir { Pic::Folder } else { Pic::Ext(ext.into()) };
        text(&info(&p, SHGFI_TYPENAME).szTypeName)
    }
    /// Call on a thread of its own: some icons come from slow places.
    pub fn icon(p: &Pic, big: bool) -> Option<ColorImage> {
        // SAFETY: handles are checked, used on this thread only and freed.
        unsafe {
            thread_local!(static COM: i32 = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) });
            COM.with(|_| {});
            let i = info(p, SHGFI_SYSICONINDEX);
            let id = GUID::from_u128(0x46eb5926_582e_4017_9fdf_e8998daa0950);
            let mut list: *mut core::ffi::c_void = null_mut();
            let mut h: HICON = null_mut();
            if SHGetImageList(if big { SHIL_EXTRALARGE } else { SHIL_SMALL } as i32, &id, &mut list) >= 0 && !list.is_null() {
                // IImageList::GetIcon and IUnknown::Release.
                let v = *(list as *const *const usize);
                let get: unsafe extern "system" fn(*mut core::ffi::c_void, i32, u32, *mut HICON) -> i32 = std::mem::transmute(*v.add(10));
                let free: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = std::mem::transmute(*v.add(2));
                get(list, i.iIcon, 1, &mut h);
                free(list);
            }
            if h.is_null() {
                h = info(p, SHGFI_ICON | if big { SHGFI_LARGEICON } else { SHGFI_SMALLICON }).hIcon;
            }
            if h.is_null() {
                return None;
            }
            let r = pixels(h);
            DestroyIcon(h);
            r
        }
    }
    unsafe fn pixels(h: HICON) -> Option<ColorImage> {
        unsafe {
            let mut i: ICONINFO = std::mem::zeroed();
            if GetIconInfo(h, &mut i) == 0 {
                return None;
            }
            let mut b: BITMAP = std::mem::zeroed();
            GetObjectW(i.hbmColor, size_of::<BITMAP>() as i32, &mut b as *mut _ as _);
            let (w, n) = (b.bmWidth.clamp(0, 256), b.bmHeight.clamp(0, 256));
            let dc = GetDC(null_mut());
            let read = |m: HBITMAP| -> Option<Vec<u8>> {
                let mut f: BITMAPINFO = std::mem::zeroed();
                f.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -n, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
                let mut d = vec![0u8; (w * n * 4) as usize];
                (!m.is_null() && !d.is_empty() && GetDIBits(dc, m, 0, n as u32, d.as_mut_ptr() as _, &mut f, DIB_RGB_COLORS) == n).then_some(d)
            };
            let (color, mask) = (read(i.hbmColor), read(i.hbmMask));
            ReleaseDC(null_mut(), dc);
            DeleteObject(i.hbmColor);
            DeleteObject(i.hbmMask);
            let mut d = color?;
            // Old icons have no alpha, only a mask.
            if d.chunks(4).all(|p| p[3] == 0) {
                for (p, m) in d.chunks_mut(4).zip(mask.as_deref().unwrap_or(&[]).chunks(4)) {
                    p[3] = if m[0] == 0 { 255 } else { 0 };
                }
            }
            d.chunks_mut(4).for_each(|p| p.swap(0, 2));
            Some(ColorImage::from_rgba_unmultiplied([w as usize, n as usize], &d))
        }
    }
    pub fn date(t: u64) -> Option<String> {
        // SAFETY: plain conversions into buffers passed with their length.
        unsafe {
            let f = FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
            let (mut u, mut l): (SYSTEMTIME, SYSTEMTIME) = std::mem::zeroed();
            if FileTimeToSystemTime(&f, &mut u) == 0 || SystemTimeToTzSpecificLocalTime(null(), &u, &mut l) == 0 {
                return None;
            }
            let (mut a, mut b) = ([0u16; 80], [0u16; 80]);
            if GetDateFormatEx(null(), DATE_SHORTDATE, &l, null(), a.as_mut_ptr(), 80, null()) == 0 || GetTimeFormatEx(null(), TIME_NOSECONDS, &l, null(), b.as_mut_ptr(), 80) == 0 {
                return None;
            }
            Some(format!("{} {}", text(&a), text(&b)))
        }
    }
    /// The accent colour chosen in Settings, in the shade Windows uses for controls.
    pub fn accent(dark: bool) -> Option<Color32> {
        let k = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Accent").ok()?;
        let b = k.get_raw_value("AccentPalette").ok()?.bytes;
        let c = b.chunks_exact(4).nth(if dark { 1 } else { 4 })?;
        Some(Color32::from_rgb(c[0], c[1], c[2]))
    }
    pub fn round(w: &dyn raw_window_handle::HasWindowHandle) {
        if let Ok(raw_window_handle::RawWindowHandle::Win32(h)) = w.window_handle().map(|h| h.as_raw()) {
            let v = DWMWCP_ROUND;
            // SAFETY: the window is alive; Windows 10 just refuses the attribute.
            unsafe { DwmSetWindowAttribute(h.hwnd.get() as _, DWMWA_WINDOW_CORNER_PREFERENCE as u32, &v as *const _ as _, 4) };
        }
    }
    const CF_HDROP: u32 = 15;
    fn effect() -> u32 {
        // SAFETY: the name ends in a zero.
        unsafe { RegisterClipboardFormatW(windows_sys::w!("Preferred DropEffect")) }
    }
    pub fn copy_files(f: &[PathBuf], cut: bool) -> bool {
        // DROPFILES: where the names begin, a point, a flag, wide characters.
        let mut d: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|x| x.to_le_bytes()).collect();
        for p in f {
            d.extend(wide(p).iter().flat_map(|c| c.to_le_bytes()));
        }
        d.extend([0, 0]);
        // SAFETY: memory is allocated in the size that is copied, and belongs
        // to the clipboard once it has been accepted.
        unsafe {
            // The clipboard wants an owner before it takes anything.
            if OpenClipboard(windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow()) == 0 {
                return false;
            }
            EmptyClipboard();
            let put = |k: u32, d: &[u8]| {
                let h = GlobalAlloc(GMEM_MOVEABLE, d.len());
                let p = if h.is_null() { null_mut() } else { GlobalLock(h) };
                if p.is_null() {
                    return false;
                }
                std::ptr::copy_nonoverlapping(d.as_ptr(), p as *mut u8, d.len());
                GlobalUnlock(h);
                let ok = !SetClipboardData(k, h).is_null();
                if !ok {
                    GlobalFree(h);
                }
                ok
            };
            let ok = put(CF_HDROP, &d);
            put(effect(), &(if cut { 2u32 } else { 5 }).to_le_bytes());
            CloseClipboard();
            ok
        }
    }
    /// Files on the clipboard, and whether they are to be moved.
    pub fn pasted() -> Option<(Vec<PathBuf>, bool)> {
        // SAFETY: the data is read while the clipboard is held open.
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP) == 0 || OpenClipboard(null_mut()) == 0 {
                return None;
            }
            let h = GetClipboardData(CF_HDROP);
            let mut v = vec![];
            if !h.is_null() {
                for i in 0..DragQueryFileW(h, u32::MAX, null_mut(), 0) {
                    let n = DragQueryFileW(h, i, null_mut(), 0) as usize;
                    let mut b = vec![0u16; n + 1];
                    DragQueryFileW(h, i, b.as_mut_ptr(), b.len() as u32);
                    v.push(PathBuf::from(std::ffi::OsString::from_wide(&b[..n])));
                }
            }
            let e = GetClipboardData(effect());
            let mut cut = false;
            if !e.is_null() && GlobalSize(e) >= 4 {
                let p = GlobalLock(e) as *const u32;
                if !p.is_null() {
                    cut = p.read_unaligned() & 2 != 0 && p.read_unaligned() & 1 == 0;
                    GlobalUnlock(e);
                }
            }
            CloseClipboard();
            (!v.is_empty()).then_some((v, cut))
        }
    }
    pub fn has_files() -> bool {
        // SAFETY: a plain question.
        unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
    }
    /// Changes whenever anything is put on the clipboard.
    pub fn clip_count() -> u32 {
        // SAFETY: no arguments.
        unsafe { GetClipboardSequenceNumber() }
    }
    pub fn clip_clear() {
        // SAFETY: opened before it is emptied and closed.
        unsafe {
            if OpenClipboard(null_mut()) != 0 {
                EmptyClipboard();
                CloseClipboard();
            }
        }
    }
    pub fn font(names: &[&str]) -> Option<Vec<u8>> {
        let d = PathBuf::from(std::env::var_os("SystemRoot")?).join("Fonts");
        names.iter().find_map(|n| std::fs::read(d.join(n)).ok())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    #[cfg(target_os = "android")]
    pub fn drives() -> Vec<Drive> {
        let mut v = vec![drive("/storage/emulated/0".into(), "Internal storage".into())];
        // Memory cards and USB sticks are named by their serial numbers.
        for c in std::fs::read_dir("/storage").into_iter().flatten().flatten() {
            let n = c.file_name().to_string_lossy().into_owned();
            if n.len() == 9 && n.as_bytes()[4] == b'-' {
                v.push(drive(c.path(), format!("Memory card {n}")));
            }
        }
        v
    }
    #[cfg(not(target_os = "android"))]
    pub fn drives() -> Vec<Drive> {
        let mut v = vec![drive("/".into(), if cfg!(target_os = "macos") { "Macintosh HD" } else { "File system (/)" }.into())];
        let user = std::env::var("USER").unwrap_or_default();
        let places = if cfg!(target_os = "macos") { vec!["/Volumes".into()] } else { vec![format!("/media/{user}"), format!("/run/media/{user}"), "/mnt".into()] };
        for d in places.iter().filter(|d| !d.ends_with("media/")).flat_map(std::fs::read_dir).flatten().flatten() {
            let p = d.path();
            // Only what is mounted there, and not the system disk again.
            use std::os::unix::fs::MetadataExt;
            let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
            if d.file_type().is_ok_and(|t| t.is_dir()) && dev(&p).is_some() && dev(&p) != p.parent().and_then(dev) {
                v.push(drive(p, d.file_name().to_string_lossy().into_owned()));
            }
        }
        v
    }
    fn drive(path: PathBuf, name: String) -> Drive {
        use std::os::unix::ffi::OsStrExt;
        let (mut total, mut free) = (0, 0);
        if let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) {
            // SAFETY: the path ends in a zero and the structure is plain data.
            unsafe {
                let mut s: libc::statvfs = std::mem::zeroed();
                if libc::statvfs(c.as_ptr(), &mut s) == 0 {
                    total = s.f_blocks as u64 * s.f_frsize as u64;
                    free = s.f_bavail as u64 * s.f_frsize as u64;
                }
            }
        }
        Drive { path, name, total, free }
    }
    pub fn known(id: usize) -> Option<PathBuf> {
        if cfg!(target_os = "android") {
            let p = Path::new("/storage/emulated/0").join(["", "Download", "Documents", "DCIM", "Music", "Movies"][id]);
            return (id > 0 && p.is_dir()).then_some(p);
        }
        let p = PathBuf::from(std::env::var_os("HOME")?).join(["Desktop", "Downloads", "Documents", "Pictures", "Music", if cfg!(target_os = "macos") { "Movies" } else { "Videos" }][id]);
        p.is_dir().then_some(p)
    }
    pub fn type_name(_: &str, _: bool) -> String {
        String::new()
    }
    pub fn icon(_: &Pic, _: bool) -> Option<ColorImage> {
        None
    }
    pub fn date(_: u64) -> Option<String> {
        None
    }
    pub fn accent(_: bool) -> Option<Color32> {
        None
    }
    pub fn round(_: &dyn raw_window_handle::HasWindowHandle) {}
    pub fn copy_files(_: &[PathBuf], _: bool) -> bool {
        false
    }
    pub fn pasted() -> Option<(Vec<PathBuf>, bool)> {
        None
    }
    pub fn has_files() -> bool {
        false
    }
    pub fn clip_count() -> u32 {
        0
    }
    pub fn clip_clear() {}
    pub fn font(names: &[&str]) -> Option<Vec<u8>> {
        let d = ["/usr/share/fonts/truetype/open-sans", "/usr/share/fonts/open-sans", "/usr/share/fonts/truetype/noto", "/usr/share/fonts/opentype/noto", "/usr/share/fonts/noto-cjk", "/usr/share/fonts/noto", "/usr/share/fonts/truetype/dejavu", "/system/fonts", "/System/Library/Fonts", "/System/Library/Fonts/Supplemental"];
        names.iter().find_map(|n| d.iter().find_map(|d| std::fs::read(Path::new(d).join(n)).ok()))
    }
}
pub use imp::*;

/// Whether this is for fingers: a phone or tablet, or a test of that window.
pub fn touch() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| cfg!(target_os = "android") || std::env::var_os("R7Z_TOUCH").is_some())
}
#[cfg(target_os = "android")]
pub use crate::droid::{allowed, ask_access, bars, dark, incoming, insets, launch};
/// Whether the system is set to dark, where the window toolkit cannot tell.
#[cfg(not(target_os = "android"))]
pub fn dark() -> Option<bool> {
    None
}
/// What the system needs of the window: top, bottom, left and right.
#[cfg(not(target_os = "android"))]
pub fn insets(_: &eframe::egui::Context) -> [f32; 4] {
    [0.0; 4]
}
/// Whether the files of the device may be seen.
#[cfg(not(target_os = "android"))]
pub fn allowed() -> bool {
    true
}
#[cfg(not(target_os = "android"))]
pub fn ask_access() {}
#[cfg(not(target_os = "android"))]
pub fn bars(_: bool) {}
/// A file another app wants opened: its name and a copy of it.
#[cfg(not(target_os = "android"))]
pub fn incoming() -> Option<Box<dyn FnOnce(&Path) -> r7z_core::Result<PathBuf> + Send>> {
    None
}
/// Opens a file, folder or web page with the program for it.
#[cfg(not(target_os = "android"))]
pub fn launch(p: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
    open::that_detached(p)
}
#[cfg(not(target_os = "android"))]
mod ask {
    use super::*;
    pub fn pick_files(title: &str) -> Option<Vec<PathBuf>> {
        rfd::FileDialog::new().set_title(title).pick_files()
    }
    pub fn pick_folder(title: &str, d: &Path) -> Option<PathBuf> {
        rfd::FileDialog::new().set_title(title).set_directory(d).pick_folder()
    }
    pub fn save_file(p: &Path) -> Option<PathBuf> {
        rfd::FileDialog::new().set_directory(p.parent().unwrap_or(p)).set_file_name(p.file_name().unwrap_or_default().to_string_lossy()).save_file()
    }
    /// To the recycle bin; nothing is removed for good.
    pub fn trash(p: &Path) -> Result<(), String> {
        trash::delete(p).map_err(|e| e.to_string())
    }
}
/// Phones have no windows for this and no bin: see `touch.rs`.
#[cfg(target_os = "android")]
mod ask {
    use super::*;
    pub fn pick_files(_: &str) -> Option<Vec<PathBuf>> {
        None
    }
    pub fn pick_folder(_: &str, _: &Path) -> Option<PathBuf> {
        None
    }
    pub fn save_file(_: &Path) -> Option<PathBuf> {
        None
    }
    pub fn trash(p: &Path) -> Result<(), String> {
        let m = std::fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        if m.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.map_err(|e| e.to_string())
    }
}
pub use ask::*;

/// Date and time the short way, as Explorer has them.
pub fn short_date(t: u64) -> String {
    imp::date(t).unwrap_or_else(|| {
        let s = r7z_core::util::fmt_time(t);
        s[..s.len().min(16)].to_string()
    })
}
