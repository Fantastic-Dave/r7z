//! What only Android can answer, asked through its Java side.
use android_activity::AndroidApp;
use eframe::egui;
use jni::objects::{JByteArray, JObject, JString, JValue};
use jni::{JNIEnv, JavaVM};
use r7z_core::{Error, Result};
use std::ffi::OsStr;
use std::io;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static APP: OnceLock<AndroidApp> = OnceLock::new();
pub static CTX: OnceLock<egui::Context> = OnceLock::new();
const FILES: &str = "io.github.fantasticdave.r7z.files";

type Jni<T> = jni::errors::Result<T>;
/// Runs something with Java and the activity. What Java objects are left over
/// goes when it is done, and an exception becomes an error.
fn java<T>(f: impl FnOnce(&mut JNIEnv, &JObject) -> Jni<T>) -> io::Result<T> {
    let a = APP.get().ok_or(io::ErrorKind::NotFound)?;
    // SAFETY: the pointers are those of the running activity, which outlives
    // the window drawn in it.
    let (vm, me) = unsafe { (JavaVM::from_raw(a.vm_as_ptr() as _).map_err(io::Error::other)?, JObject::from_raw(a.activity_as_ptr() as _)) };
    let mut env = vm.attach_current_thread().map_err(io::Error::other)?;
    let r = env.with_local_frame(32, |env| f(env, &me));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    r.map_err(io::Error::other)
}
fn text(env: &mut JNIEnv, o: JObject) -> Jni<Option<String>> {
    if o.is_null() {
        return Ok(None);
    }
    let s = JString::from(o);
    let t = env.get_string(&s)?.into();
    Ok(Some(t))
}
fn api() -> i32 {
    static A: OnceLock<i32> = OnceLock::new();
    *A.get_or_init(|| java(|e, _| e.get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?.i()).unwrap_or(26))
}

pub fn start(a: &AndroidApp) {
    let _ = APP.set(a.clone());
    let Some(d) = a.internal_data_path() else { return };
    let tmp = d.join("tmp");
    // Copies of an earlier run that was ended by the system.
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::create_dir_all(&tmp);
    // SAFETY: no other thread is running yet.
    unsafe {
        std::env::set_var("TMPDIR", &tmp);
        std::env::set_var("R7Z_HOME", &d);
    }
    let names = d.join("names");
    let mark = names.join("version");
    if std::fs::read_to_string(&mark).ok().as_deref() != Some(crate::news::NOW) && std::fs::create_dir_all(&names).is_ok() {
        for n in ["cnc.txt.zst", "gta6.txt.zst"] {
            if let Some(mut f) = std::ffi::CString::new(format!("names/{n}")).ok().and_then(|p| a.asset_manager().open(&p)) {
                if let Ok(b) = f.buffer() {
                    let _ = std::fs::write(names.join(n), b);
                }
            }
        }
        let _ = std::fs::write(mark, crate::news::NOW);
    }
}
/// Bars of the system and the keyboard cover parts of the window.
pub fn insets(ctx: &egui::Context) -> [f32; 4] {
    let Some(a) = APP.get() else { return [0.0; 4] };
    let (r, s) = (a.content_rect(), ctx.pixels_per_point());
    let (w, h) = (ctx.content_rect().width() * s, ctx.content_rect().height() * s);
    if r.bottom <= r.top || r.right <= r.left || h <= 0.0 {
        return [0.0; 4];
    }
    [(r.top as f32 / s).clamp(0.0, 200.0), ((h - r.bottom as f32) / s).clamp(0.0, h / s * 0.7), (r.left as f32 / s).clamp(0.0, 200.0), ((w - r.right as f32) / s).clamp(0.0, 200.0)]
}
pub fn dark() -> Option<bool> {
    use android_activity::ndk::configuration::UiModeNight;
    Some(APP.get()?.config().ui_mode_night() == UiModeNight::Yes)
}
#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(level: i32, tag: *const std::ffi::c_char, text: *const std::ffi::c_char) -> i32;
}
/// Writes to the system's log, as an error.
pub fn note(s: &str) {
    if let Ok(t) = std::ffi::CString::new(s.replace('\0', " ")) {
        // SAFETY: both texts end with a zero and outlive the call.
        unsafe { __android_log_write(6, c"r7z".as_ptr(), t.as_ptr()) };
    }
}
/// Which of the manifest's entries for file types are on; see `kinds::PARTS`.
pub fn parts() -> Vec<bool> {
    crate::kinds::PARTS.iter().map(|(id, _, on)| java(|e, me| {
        let (m, c) = part(e, me, id)?;
        e.call_method(&m, "getComponentEnabledSetting", "(Landroid/content/ComponentName;)I", &[JValue::from(&c)])?.i()
    }).map_or(*on, |s| if s == 0 { *on } else { s == 1 })).collect()
}
pub fn set_part(i: usize, on: bool) -> io::Result<()> {
    java(|e, me| {
        let (m, c) = part(e, me, crate::kinds::PARTS[i].0)?;
        // The last: without ending the app.
        e.call_method(&m, "setComponentEnabledSetting", "(Landroid/content/ComponentName;II)V", &[JValue::from(&c), JValue::from(if on { 1 } else { 2 }), JValue::from(1)])?.v()
    })
}
/// Android's keeper of apps, and the name of one entry.
fn part<'a>(e: &mut JNIEnv<'a>, me: &JObject, id: &str) -> Jni<(JObject<'a>, JObject<'a>)> {
    let m = e.call_method(me, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
    let p = e.call_method(me, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
    let n = e.new_string(format!("io.github.fantasticdave.r7z.{id}"))?;
    Ok((m, e.new_object("android/content/ComponentName", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::from(&p), JValue::from(&n)])?))
}
/// Colours the system's bars like the window.
pub fn bars(dark: bool) {
    let _ = java(|e, me| e.call_method(me, "bars", "(Z)V", &[JValue::from(dark)])?.v());
}
pub fn allowed() -> bool {
    java(|e, me| {
        if api() >= 30 {
            return e.call_static_method("android/os/Environment", "isExternalStorageManager", "()Z", &[])?.z();
        }
        let p = e.new_string("android.permission.WRITE_EXTERNAL_STORAGE")?;
        Ok(e.call_method(me, "checkSelfPermission", "(Ljava/lang/String;)I", &[JValue::from(&p)])?.i()? == 0)
    })
    .unwrap_or(false)
}
pub fn ask_access() {
    if api() < 30 {
        let _ = java(|e, me| {
            let p = e.new_string("android.permission.WRITE_EXTERNAL_STORAGE")?;
            let v = e.new_object_array(1, "java/lang/String", &p)?;
            e.call_method(me, "requestPermissions", "([Ljava/lang/String;I)V", &[JValue::from(&v), JValue::Int(1)])?.v()
        });
        return;
    }
    let own = java(|e, me| {
        let name = e.call_method(me, "getPackageName", "()Ljava/lang/String;", &[])?.l()?;
        let name = text(e, name)?.unwrap_or_default();
        let u = uri(e, &format!("package:{name}"))?;
        go(e, me, "android.settings.MANAGE_APP_ALL_FILES_ACCESS_PERMISSION", Some(&u), None)
    });
    if own.is_err() {
        // Some makers leave that page out and have only the list of all apps.
        let _ = java(|e, me| go(e, me, "android.settings.MANAGE_ALL_FILES_ACCESS_PERMISSION", None, None));
    }
}
fn uri<'a>(e: &mut JNIEnv<'a>, s: &str) -> Jni<JObject<'a>> {
    let s = e.new_string(s)?;
    e.call_static_method("android/net/Uri", "parse", "(Ljava/lang/String;)Landroid/net/Uri;", &[JValue::from(&s)])?.l()
}
fn go(e: &mut JNIEnv, me: &JObject, action: &str, u: Option<&JObject>, mime: Option<&str>) -> Jni<()> {
    let a = e.new_string(action)?;
    let i = e.new_object("android/content/Intent", "(Ljava/lang/String;)V", &[JValue::from(&a)])?;
    if let Some(u) = u {
        let m = match mime {
            Some(m) => JObject::from(e.new_string(m)?),
            None => JObject::null(),
        };
        e.call_method(&i, "setDataAndType", "(Landroid/net/Uri;Ljava/lang/String;)Landroid/content/Intent;", &[JValue::from(u), JValue::from(&m)])?;
        // The other app may read this one file.
        e.call_method(&i, "addFlags", "(I)Landroid/content/Intent;", &[JValue::Int(1)])?;
    }
    e.call_method(me, "startActivity", "(Landroid/content/Intent;)V", &[JValue::from(&i)])?.v()
}
/// Opens a web page, or a file with the app for its type.
pub fn launch(p: impl AsRef<OsStr>) -> io::Result<()> {
    let s = p.as_ref().to_string_lossy().into_owned();
    if s.starts_with("https://") {
        return java(|e, me| {
            let u = uri(e, &s)?;
            go(e, me, "android.intent.action.VIEW", Some(&u), None)
        });
    }
    let ext = Path::new(&s).extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    java(|e, me| {
        let map = e.call_static_method("android/webkit/MimeTypeMap", "getSingleton", "()Landroid/webkit/MimeTypeMap;", &[])?.l()?;
        let x = e.new_string(&ext)?;
        let m = e.call_method(&map, "getMimeTypeFromExtension", "(Ljava/lang/String;)Ljava/lang/String;", &[JValue::from(&x)])?.l()?;
        let m = text(e, m)?.unwrap_or("*/*".into());
        let q = e.new_string(&s)?;
        let slash = e.new_string("/")?;
        let q = e.call_static_method("android/net/Uri", "encode", "(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;", &[JValue::from(&q), JValue::from(&slash)])?.l()?;
        let q = text(e, q)?.unwrap_or_default();
        let u = uri(e, &format!("content://{FILES}{q}"))?;
        go(e, me, "android.intent.action.VIEW", Some(&u), Some(&m))
    })
    .map_err(|_| io::Error::other("no app on this device opens this file"))
}
/// A file that another app has handed over since the last question.
pub fn incoming() -> Option<Box<dyn FnOnce(&Path) -> Result<PathBuf> + Send>> {
    let u = java(|e, me| {
        let i = e.call_method(me, "getIntent", "()Landroid/content/Intent;", &[])?.l()?;
        if i.is_null() {
            return Ok(None);
        }
        let a = e.call_method(&i, "getAction", "()Ljava/lang/String;", &[])?.l()?;
        let u = match text(e, a)?.as_deref() {
            Some("android.intent.action.VIEW") => e.call_method(&i, "getData", "()Landroid/net/Uri;", &[])?.l()?,
            Some("android.intent.action.SEND") => {
                let k = e.new_string("android.intent.extra.STREAM")?;
                e.call_method(&i, "getParcelableExtra", "(Ljava/lang/String;)Landroid/os/Parcelable;", &[JValue::from(&k)])?.l()?
            }
            _ => return Ok(None),
        };
        // Taken care of: not again when the window comes back.
        e.call_method(&i, "setAction", "(Ljava/lang/String;)Landroid/content/Intent;", &[JValue::from(&JObject::null())])?;
        if u.is_null() {
            return Ok(None);
        }
        let s = e.call_method(&u, "toString", "()Ljava/lang/String;", &[])?.l()?;
        text(e, s)
    });
    let u = u.ok().flatten()?;
    Some(Box::new(move |to| take(&u, to)))
}
fn take(u: &str, to: &Path) -> Result<PathBuf> {
    let (fd, name) = java(|e, me| {
        let u = uri(e, u)?;
        let r = e.call_method(me, "getContentResolver", "()Landroid/content/ContentResolver;", &[])?.l()?;
        let name = title(e, &r, &u).unwrap_or(None);
        if e.exception_check()? {
            e.exception_clear()?;
        }
        let mode = e.new_string("r")?;
        let f = e.call_method(&r, "openFileDescriptor", "(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;", &[JValue::from(&u), JValue::from(&mode)])?.l()?;
        Ok((e.call_method(&f, "detachFd", "()I", &[])?.i()?, name))
    })
    .map_err(|_| Error::Msg("the other app did not hand over the file".into()))?;
    // SAFETY: detached above, so it is ours alone to close.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    // Only the last part of the name, whatever the other app says.
    let name = name.unwrap_or_default().replace(['/', '\\', '\0'], "_");
    let p = to.join(if matches!(&*name, "" | "." | "..") { "archive" } else { &name });
    io::copy(&mut f, &mut std::fs::File::create(&p)?)?;
    Ok(p)
}
/// The name of a file, as the other app has it.
fn title(e: &mut JNIEnv, r: &JObject, u: &JObject) -> Jni<Option<String>> {
    // Android's own list of files names only pictures and the like before
    // version 10, but knows their paths.
    for k in ["_display_name", "_data"] {
        let n = column(e, r, u, k).unwrap_or(None);
        if e.exception_check()? {
            e.exception_clear()?;
        }
        if let Some(n) = n.as_deref().and_then(|n| n.rsplit('/').next()).filter(|n| !n.is_empty()) {
            return Ok(Some(n.into()));
        }
    }
    let s = e.call_method(u, "getLastPathSegment", "()Ljava/lang/String;", &[])?.l()?;
    Ok(text(e, s)?.map(|s| s.rsplit('/').next().unwrap_or("").to_string()))
}
/// Reads a web page with Android's own client, certificates and proxy.
pub fn fetch(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    if !url.starts_with("https://") {
        return Err(Error::Msg("bad address".into()));
    }
    let mut out = Ok(());
    let code = java(|e, _| {
        let s = e.new_string(url)?;
        let u = e.new_object("java/net/URL", "(Ljava/lang/String;)V", &[JValue::from(&s)])?;
        let c = e.call_method(&u, "openConnection", "()Ljava/net/URLConnection;", &[])?.l()?;
        for m in ["setConnectTimeout", "setReadTimeout"] {
            e.call_method(&c, m, "(I)V", &[JValue::Int(20_000)])?;
        }
        let (k, v) = (e.new_string("User-Agent")?, e.new_string(concat!("r7z/", env!("CARGO_PKG_VERSION")))?);
        e.call_method(&c, "setRequestProperty", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::from(&k), JValue::from(&v)])?;
        let code = e.call_method(&c, "getResponseCode", "()I", &[])?.i()?;
        if code == 200 {
            let i = e.call_method(&c, "getInputStream", "()Ljava/io/InputStream;", &[])?.l()?;
            let b: JByteArray = e.new_byte_array(1 << 16)?;
            let mut buf = vec![0i8; 1 << 16];
            loop {
                let n = e.call_method(&i, "read", "([B)I", &[JValue::from(&b)])?.i()?;
                if n < 0 {
                    break;
                }
                let part = &mut buf[..n as usize];
                e.get_byte_array_region(&b, 0, part)?;
                let bytes: Vec<u8> = part.iter().map(|x| *x as u8).collect();
                if let Err(x) = sink(&bytes) {
                    out = Err(x);
                    break;
                }
            }
        }
        e.call_method(&c, "disconnect", "()V", &[])?;
        Ok(code)
    })
    .map_err(|_| Error::Msg("GitHub could not be reached".into()))?;
    out?;
    match code {
        200 => Ok(()),
        403 | 429 => Err(Error::Msg("too many questions to GitHub from here. Try again in an hour".into())),
        404 => Err(Error::Msg("there is no release to be found".into())),
        c => Err(Error::Msg(format!("GitHub answered with error {c}"))),
    }
}
fn column(e: &mut JNIEnv, r: &JObject, u: &JObject, name: &str) -> Jni<Option<String>> {
    let null = JObject::null();
    let k = e.new_string(name)?;
    let cols = e.new_object_array(1, "java/lang/String", &k)?;
    let c = e.call_method(r, "query", "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;", &[JValue::from(u), JValue::from(&cols), JValue::from(&null), JValue::from(&null), JValue::from(&null)])?.l()?;
    if c.is_null() {
        return Ok(None);
    }
    let mut n = None;
    if e.call_method(&c, "moveToFirst", "()Z", &[])?.z()? {
        let s = e.call_method(&c, "getString", "(I)Ljava/lang/String;", &[JValue::Int(0)])?.l()?;
        n = text(e, s)?;
    }
    e.call_method(&c, "close", "()V", &[])?;
    Ok(n)
}
