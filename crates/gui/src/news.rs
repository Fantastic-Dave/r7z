//! Newer versions of r7z: asks GitHub for the latest release, downloads its
//! installer and hands over to it.
//!
//! Nothing about the computer is sent but what any web request shows. The
//! installer is only run if it comes from r7z's own releases and its SHA-256
//! is the one GitHub gives for it.
use crate::jobs::*;
use r7z_core::fmt::json;
use r7z_core::hash::Hasher;
use r7z_core::{Error, Result};
use std::io::Write;
use std::path::PathBuf;

pub const NOW: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/Fantastic-Dave/r7z/releases/latest";
const FILES: &str = "https://github.com/Fantastic-Dave/r7z/releases/download/";
pub const PAGE: &str = "https://github.com/Fantastic-Dave/r7z/releases";
const SETUP: &str = "r7z-setup-x64.exe";
const LARGEST: u64 = 300 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    setup: Option<Setup>,
}
#[derive(Clone, Debug, PartialEq)]
struct Setup {
    url: String,
    size: u64,
    sha256: String,
}
fn number(v: &str) -> Option<[u32; 3]> {
    let mut n = v.strip_prefix('v').unwrap_or(v).split('.');
    let mut one = || n.next().filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))?.parse().ok();
    let v = [one()?, one()?, one()?];
    n.next().is_none().then_some(v)
}
fn read(b: &[u8]) -> Option<Release> {
    let j = json::parse(b)?;
    let tag = j.get("tag_name")?.str()?;
    let version = number(tag)?.map(|n| n.to_string()).join(".");
    let setup = j.get("assets").map_or(&[][..], |a| a.arr()).iter().find_map(|a| {
        if a.get("name")?.str()? != SETUP {
            return None;
        }
        let url = a.get("browser_download_url")?.str()?;
        let sha256 = a.get("digest")?.str()?.strip_prefix("sha256:")?.to_lowercase();
        let size = a.get("size")?.u64()?;
        let good = url == format!("{FILES}{tag}/{SETUP}") && sha256.len() == 64 && sha256.bytes().all(|c| c.is_ascii_hexdigit()) && (1..=LARGEST).contains(&size);
        good.then(|| Setup { url: url.into(), size, sha256 })
    });
    Some(Release { page: format!("{PAGE}/tag/{tag}"), version, setup })
}
/// The latest release if it is newer than this program.
pub fn check() -> Result<Option<Release>> {
    let mut b = vec![];
    fetch(LATEST, &mut |d| {
        b.extend(d);
        if b.len() > 4 << 20 { Err(Error::Msg("the answer is too long".into())) } else { Ok(()) }
    })?;
    let r = read(&b).ok_or(Error::Msg("GitHub's answer was not understood".into()))?;
    Ok((number(&r.version) > number(NOW)).then_some(r))
}
/// Whether this copy was put here by the installer, which can then renew it.
pub fn installed() -> Option<PathBuf> {
    let d = std::env::current_exe().ok()?.parent()?.to_path_buf();
    (cfg!(windows) && d.join("installed.txt").is_file() && d.join("uninstall.exe").is_file()).then_some(d)
}
impl Release {
    /// Whether it can be put in place from here, or only looked at.
    pub fn ready(&self) -> bool {
        self.setup.is_some() && installed().is_some()
    }
}
fn store() -> Option<PathBuf> {
    Some(r7z_core::fmt::keys::home()?.join("update"))
}
/// Removes the installer of the last update.
pub fn tidy() {
    if let Some(d) = store() {
        let _ = std::fs::remove_file(d.join(SETUP));
        let _ = std::fs::remove_dir(d);
    }
}
pub fn download(r: &Release, c: &Ctl) -> Result<PathBuf> {
    let s = r.setup.as_ref().ok_or(Error::Msg("this release has no installer".into()))?;
    let d = store().ok_or(Error::Msg("no settings folder".into()))?;
    std::fs::create_dir_all(&d)?;
    let p = d.join(SETUP);
    let _ = std::fs::remove_file(&p);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&p)?;
    c.total(s.size);
    c.file(&format!("r7z {}", r.version));
    let mut h = Hasher::new("SHA256").ok_or(Error::Msg("no SHA-256".into()))?;
    let mut n = 0;
    let got = fetch(&s.url, &mut |b| {
        n += b.len() as u64;
        if n > s.size {
            return Err(Error::Msg("the download is longer than it should be".into()));
        }
        h.update(b);
        f.write_all(b)?;
        c.step(b.len() as u64)
    });
    let sum: String = h.finish().iter().map(|b| format!("{b:02x}")).collect();
    let r = got.and_then(|_| f.sync_all().map_err(Error::from)).and_then(|_| if n == s.size && sum == s.sha256 { Ok(p.clone()) } else { Err(Error::Msg("the download is incomplete or not the file that was published. Nothing was changed".into())) });
    drop(f);
    if r.is_err() {
        tidy();
    }
    r
}
/// Starts the installer, which waits for this program to end.
pub fn install(p: &PathBuf) -> std::io::Result<()> {
    let d = installed().ok_or(std::io::ErrorKind::NotFound)?;
    let mut to = std::ffi::OsString::from("/D=");
    to.push(d);
    std::process::Command::new(p).arg("--update").arg(to).spawn().map(|_| ())
}

#[cfg(target_os = "android")]
use crate::droid::fetch;
#[cfg(not(any(windows, target_os = "android")))]
fn fetch(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let a = ["-q", "-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "20", "--max-redirs", "5", "-A", concat!("r7z/", env!("CARGO_PKG_VERSION")), "--", url];
    let mut c = Command::new("curl").args(a).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_| Error::Msg("curl is needed for this and was not found".into()))?;
    let mut o = c.stdout.take().unwrap();
    let mut b = vec![0; 1 << 16];
    let r = loop {
        match o.read(&mut b) {
            Ok(0) => break Ok(()),
            Ok(n) => if let Err(e) = sink(&b[..n]) { break Err(e) },
            Err(e) => break Err(e.into()),
        }
    };
    if r.is_err() {
        let _ = c.kill();
    }
    let s = c.wait()?;
    r?;
    if s.success() { Ok(()) } else { Err(Error::Msg("GitHub could not be reached".into())) }
}
/// Windows' own web client, with its certificates and proxy settings.
#[cfg(windows)]
fn fetch(url: &str, sink: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Networking::WinHttp::*;
    struct H(*mut core::ffi::c_void);
    impl Drop for H {
        fn drop(&mut self) {
            // SAFETY: the handle is open and closed only here.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
    let w = |s: &str| -> Vec<u16> { s.encode_utf16().chain([0]).collect() };
    let fail = |at: &str| {
        let e = std::io::Error::last_os_error();
        Error::Msg(format!("GitHub could not be reached ({at}, error {})", e.raw_os_error().unwrap_or(0)))
    };
    let (host, path) = url.strip_prefix("https://").and_then(|u| u.split_once('/')).ok_or(Error::Msg("bad address".into()))?;
    let (agent, host, path, get) = (w(concat!("r7z/", env!("CARGO_PKG_VERSION"))), w(host), w(&format!("/{path}")), w("GET"));
    // SAFETY: handles are checked before use and closed in turn; strings end
    // in a zero and outlive the calls; buffers are passed with their length.
    unsafe {
        let open = |h: *mut core::ffi::c_void, at: &str| if h.is_null() { Err(fail(at)) } else { Ok(H(h)) };
        // Windows' proxy settings, unless the environment names another.
        let own = std::env::var("HTTPS_PROXY").ok().map(|p| p.trim_start_matches("http://").trim_end_matches('/').to_string()).filter(|p| !p.is_empty() && !p.contains(['@', '/', ' ', ';']));
        let own = own.map(|p| w(&p));
        let (how, by) = own.as_ref().map_or((WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null()), |p| (WINHTTP_ACCESS_TYPE_NAMED_PROXY, p.as_ptr()));
        let s = open(WinHttpOpen(agent.as_ptr(), how, by, null(), 0), "start")?;
        WinHttpSetTimeouts(s.0, 20_000, 20_000, 30_000, 30_000);
        let c = open(WinHttpConnect(s.0, host.as_ptr(), 443, 0), "connection")?;
        // Certificates are checked, and nothing leads from https to http.
        let r = open(WinHttpOpenRequest(c.0, get.as_ptr(), path.as_ptr(), null(), null(), null(), WINHTTP_FLAG_SECURE), "request")?;
        if WinHttpSendRequest(r.0, null(), 0, null(), 0, 0, 0) == 0 {
            return Err(fail("sending"));
        }
        if WinHttpReceiveResponse(r.0, null_mut()) == 0 {
            return Err(fail("answer"));
        }
        let (mut code, mut n) = (0u32, 4u32);
        if WinHttpQueryHeaders(r.0, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, null(), &mut code as *mut u32 as _, &mut n, null_mut()) == 0 {
            return Err(fail("status"));
        }
        match code {
            200 => {}
            404 => return Err(Error::Msg("there is no release to be found".into())),
            403 | 429 => return Err(Error::Msg("too many questions to GitHub from here. Try again in an hour".into())),
            c => return Err(Error::Msg(format!("GitHub answered with error {c}"))),
        }
        let mut b = vec![0u8; 1 << 16];
        loop {
            let mut n = 0;
            if WinHttpReadData(r.0, b.as_mut_ptr() as _, b.len() as u32, &mut n) == 0 {
                return Err(fail("reading"));
            }
            if n == 0 {
                return Ok(());
            }
            sink(&b[..n as usize])?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn answer(tag: &str, url: &str, digest: &str) -> Vec<u8> {
        format!(r#"{{"tag_name":"{tag}","body":"a\r\n\"b\"","assets":[{{"name":"other.zip","size":3}},{{"name":"r7z-setup-x64.exe","size":1000,"digest":{digest},"browser_download_url":"{url}"}}]}}"#).into_bytes()
    }
    #[test]
    fn releases() {
        let sum = format!("\"sha256:{}\"", "ab".repeat(32));
        let url = format!("{FILES}v1.2.3/{SETUP}");
        let r = read(&answer("v1.2.3", &url, &sum)).unwrap();
        assert_eq!(r.version, "1.2.3");
        assert!(r.setup.is_some());
        // Elsewhere, for another version, or without a checksum: not run.
        for (u, d) in [("https://github.com/Someone/r7z/releases/download/v1.2.3/r7z-setup-x64.exe", &*sum), (&format!("{FILES}v1.2.2/{SETUP}"), &sum), (&url.replace("https", "http"), &sum), (&url, "null"), (&url, "\"sha256:abc\""), (&url, "\"md5:00\"")] {
            assert!(read(&answer("v1.2.3", u, d)).unwrap().setup.is_none(), "{u} {d}");
        }
        for t in ["v1.2", "v1.2.3.4", "latest", "v1.2.x", "v1..3", "../v1.2.3", "v1.2.99999999999"] {
            assert!(read(&answer(t, &url, &sum)).is_none(), "{t}");
        }
        assert!(read(b"<html>").is_none());
    }
    #[test]
    fn order() {
        assert!(number("v0.10.0") > number("0.9.9"));
        assert!(number("1.0.0") > number("0.99.99"));
        assert!(number(NOW).is_some());
    }
}
