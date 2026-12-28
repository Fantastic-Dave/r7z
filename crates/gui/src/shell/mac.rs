//! File associations on a Mac, through Launch Services, and the files Finder
//! hands over.
use crate::types;
use std::collections::HashMap;
use std::ffi::{c_char, c_long, c_uint, c_void, CStr, OsStr};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

type Ref = *const c_void;
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFAllocatorDefault: Ref;
    fn CFRelease(r: Ref);
    fn CFStringCreateWithBytes(a: Ref, b: *const u8, n: c_long, enc: u32, bom: u8) -> Ref;
    fn CFStringGetCString(s: Ref, b: *mut c_char, n: c_long, enc: u32) -> u8;
    fn CFArrayGetCount(a: Ref) -> c_long;
    fn CFArrayGetValueAtIndex(a: Ref, i: c_long) -> Ref;
    fn CFURLCreateFromFileSystemRepresentation(a: Ref, b: *const u8, n: c_long, dir: u8) -> Ref;
    fn CFURLGetFileSystemRepresentation(u: Ref, abs: u8, b: *mut u8, n: c_long) -> u8;
}
#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    static kUTTagClassFilenameExtension: Ref;
    fn UTTypeCreatePreferredIdentifierForTag(class: Ref, tag: Ref, conforms: Ref) -> Ref;
    fn LSSetDefaultRoleHandlerForContentType(t: Ref, role: c_uint, id: Ref) -> i32;
    fn LSCopyAllRoleHandlersForContentType(t: Ref, role: c_uint) -> Ref;
    fn LSCopyDefaultApplicationURLForContentType(t: Ref, role: c_uint, e: *mut Ref) -> Ref;
    fn LSRegisterURL(u: Ref, update: u8) -> i32;
}
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(n: *const c_char) -> *mut c_void;
    fn object_getClass(o: *mut c_void) -> *mut c_void;
    fn sel_registerName(n: *const c_char) -> *const c_void;
    fn class_addMethod(c: *mut c_void, s: *const c_void, f: *const c_void, t: *const c_char) -> i8;
    fn objc_msgSend();
}
const ID: &str = "io.github.fantastic-dave.r7z";
const UTF8: u32 = 0x0800_0100;
const ALL: c_uint = !0;

/// Something of Core Foundation that is ours to give back.
struct Own(Ref);
impl Own {
    fn new(r: Ref) -> Option<Own> {
        (!r.is_null()).then_some(Own(r))
    }
    fn text(s: &str) -> Option<Own> {
        // SAFETY: the bytes are valid for the length given and are copied.
        Own::new(unsafe { CFStringCreateWithBytes(kCFAllocatorDefault, s.as_ptr(), s.len() as c_long, UTF8, 0) })
    }
    fn folder(p: &Path) -> Option<Own> {
        let b = p.as_os_str().as_bytes();
        // SAFETY: as above.
        Own::new(unsafe { CFURLCreateFromFileSystemRepresentation(kCFAllocatorDefault, b.as_ptr(), b.len() as c_long, 1) })
    }
}
impl Drop for Own {
    fn drop(&mut self) {
        // SAFETY: made by a function that gives it to the caller, and released once.
        unsafe { CFRelease(self.0) }
    }
}
/// What macOS calls a type of file. It makes a name up for those it does not know.
fn uti(ext: &str) -> Option<Own> {
    let e = Own::text(ext)?;
    // SAFETY: both are valid texts.
    Own::new(unsafe { UTTypeCreatePreferredIdentifierForTag(kUTTagClassFilenameExtension, e.0, std::ptr::null()) })
}
/// The r7z.app this program is in.
fn bundle() -> io::Result<PathBuf> {
    let p = std::env::current_exe()?.canonicalize()?;
    p.ancestors().find(|a| a.extension() == Some(OsStr::new("app"))).map(|a| a.into()).ok_or_else(|| io::Error::other("this works from r7z.app only"))
}
fn handler(t: &Own) -> Option<PathBuf> {
    // SAFETY: the type is a valid text; no error is asked for.
    let u = Own::new(unsafe { LSCopyDefaultApplicationURLForContentType(t.0, ALL, std::ptr::null_mut()) })?;
    let mut b = [0u8; 1024];
    // SAFETY: the buffer has the length given, and the result ends with a zero.
    let ok = unsafe { CFURLGetFileSystemRepresentation(u.0, 1, b.as_mut_ptr(), b.len() as c_long) } != 0;
    ok.then(|| OsStr::from_bytes(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]).into())
}
fn ours(p: &Path) -> bool {
    p.file_name() == Some(OsStr::new("r7z.app")) || bundle().is_ok_and(|b| b == p)
}

pub fn associate(want: &[String]) -> io::Result<()> {
    let b = bundle()?;
    // From the disk image it would be gone after the next start.
    if b.starts_with("/Volumes") || b.to_string_lossy().contains("/AppTranslocation/") {
        return Err(io::Error::other("drag r7z to Applications first, and open it from there"));
    }
    if let Some(u) = Own::folder(&b) {
        // SAFETY: a valid address.
        unsafe { LSRegisterURL(u.0, 1) };
    }
    let id = Own::text(ID).ok_or(io::ErrorKind::OutOfMemory)?;
    let mut bad = vec![];
    for (e, _) in types::all() {
        let Some(t) = uti(e) else { continue };
        let on = want.iter().any(|w| w == e);
        let now = handler(&t).is_some_and(|p| ours(&p));
        if on == now {
            continue;
        }
        // SAFETY: valid texts all along; the list keeps its entries while in use.
        unsafe {
            if on {
                if LSSetDefaultRoleHandlerForContentType(t.0, ALL, id.0) != 0 {
                    bad.push(*e);
                }
            } else if let Some(l) = Own::new(LSCopyAllRoleHandlersForContentType(t.0, ALL)) {
                // Another program that can: Apple's own if there is one.
                let mut other: Option<(Ref, bool)> = None;
                for i in 0..CFArrayGetCount(l.0) {
                    let a = CFArrayGetValueAtIndex(l.0, i);
                    let mut s = [0 as c_char; 512];
                    if CFStringGetCString(a, s.as_mut_ptr(), s.len() as c_long, UTF8) == 0 {
                        continue;
                    }
                    let s = CStr::from_ptr(s.as_ptr()).to_string_lossy();
                    let apple = s.to_lowercase().starts_with("com.apple.");
                    if !s.eq_ignore_ascii_case(ID) && other.is_none_or(|o| apple && !o.1) {
                        other = Some((a, apple));
                    }
                }
                if let Some((a, _)) = other {
                    LSSetDefaultRoleHandlerForContentType(t.0, ALL, a);
                }
            }
        }
    }
    if bad.is_empty() { Ok(()) } else { Err(io::Error::other(format!("macOS did not accept {}", bad.join(", ")))) }
}
/// The types that open with r7z.
pub fn associated() -> (Vec<String>, bool) {
    (openers().into_iter().filter(|o| o.1.1).map(|o| o.0.to_string()).collect(), true)
}
/// The program that opens each type now: its name, and whether it is r7z.
pub fn openers() -> HashMap<&'static str, (String, bool)> {
    types::all().map(|(e, _)| {
        let p = uti(e).and_then(|t| handler(&t));
        (*e, p.map_or_else(Default::default, |p| (p.file_stem().unwrap_or_default().to_string_lossy().into_owned(), ours(&p))))
    }).collect()
}

/// Files that came from Finder and wait to be opened.
static CAME: Mutex<Vec<PathBuf>> = Mutex::new(vec![]);
pub static CTX: OnceLock<eframe::egui::Context> = OnceLock::new();
pub fn arrived() -> Option<PathBuf> {
    let mut v = CAME.lock().unwrap_or_else(|e| e.into_inner());
    if v.is_empty() { None } else { Some(v.remove(0)) }
}
type Obj = *mut c_void;
type Sel = *const c_void;
/// The method `application:openURLs:`.
extern "C" fn open_urls(_: Obj, _: Sel, _: Obj, urls: Obj) {
    // SAFETY: AppKit calls this with an array of NSURL. Each message is sent
    // with the arguments and the result its method has.
    unsafe {
        let send = objc_msgSend as *const c_void;
        let count: extern "C" fn(Obj, Sel) -> usize = std::mem::transmute(send);
        let at: extern "C" fn(Obj, Sel, usize) -> Obj = std::mem::transmute(send);
        let is_file: extern "C" fn(Obj, Sel) -> i8 = std::mem::transmute(send);
        let path: extern "C" fn(Obj, Sel) -> *const c_char = std::mem::transmute(send);
        let mut v = CAME.lock().unwrap_or_else(|e| e.into_inner());
        for i in 0..count(urls, sel_registerName(c"count".as_ptr())) {
            let u = at(urls, sel_registerName(c"objectAtIndex:".as_ptr()), i);
            if is_file(u, sel_registerName(c"isFileURL".as_ptr())) == 0 {
                continue;
            }
            let p = path(u, sel_registerName(c"fileSystemRepresentation".as_ptr()));
            if !p.is_null() {
                v.push(OsStr::from_bytes(CStr::from_ptr(p).to_bytes()).into());
            }
        }
    }
    if let Some(c) = CTX.get() {
        c.request_repaint();
    }
}
/// Has macOS hand files over. The window toolkit leaves its delegate without
/// a method for this, so it gets one here, before the app is started: the
/// first file comes even before there is a window.
pub fn listen() {
    // SAFETY: on the main thread, after the toolkit has made the app and its
    // delegate. The method has the type its name stands for.
    unsafe {
        let send = objc_msgSend as *const c_void;
        let get: extern "C" fn(Obj, Sel) -> Obj = std::mem::transmute(send);
        let set: extern "C" fn(Obj, Sel, Obj) = std::mem::transmute(send);
        let app = get(objc_getClass(c"NSApplication".as_ptr()), sel_registerName(c"sharedApplication".as_ptr()));
        let d = get(app, sel_registerName(c"delegate".as_ptr()));
        if d.is_null() {
            return;
        }
        class_addMethod(object_getClass(d), sel_registerName(c"application:openURLs:".as_ptr()), open_urls as *const c_void, c"v@:@@".as_ptr());
        // Which methods there are is only looked at when the delegate is set.
        let s = sel_registerName(c"setDelegate:".as_ptr());
        set(app, s, std::ptr::null_mut());
        set(app, s, d);
    }
}
