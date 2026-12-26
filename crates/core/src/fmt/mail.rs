//! Mail: messages (.eml), saved web pages (.mht) and mailboxes (.mbox).
use super::fs::{Blocks, Cached};
use super::games::Files;
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::sync::Arc;

const DEEP: usize = 30;
struct Mail {
    d: Arc<Vec<u8>>,
    f: Files,
    n: usize,
}
#[derive(Default, Clone)]
struct Head {
    ty: String,
    enc: String,
    name: String,
    boundary: String,
    loc: String,
    subject: String,
}
/// Where the header ends and the body begins.
fn split(b: &[u8]) -> (usize, usize) {
    let mut p = 0;
    for l in b.split_inclusive(|c| *c == b'\n') {
        if matches!(l, b"\n" | b"\r\n") {
            return (p, p + l.len());
        }
        p += l.len();
    }
    (b.len(), b.len())
}
/// "=?utf-8?B?...?=" and the like.
fn words(s: &str) -> String {
    let mut o = String::new();
    let mut r = s;
    while let Some(i) = r.find("=?") {
        let t = &r[i + 2..];
        let p: Vec<&str> = t.splitn(4, '?').collect();
        let Some((d, rest)) = p.get(3).filter(|_| p.len() == 4 && p[1].len() == 1).and_then(|_| Some((p[2], p[3].strip_prefix('=')?))) else {
            o += &r[..i + 2];
            r = t;
            continue;
        };
        if !r[..i].trim().is_empty() || o.is_empty() {
            o += &r[..i];
        }
        let raw = if p[1].eq_ignore_ascii_case("b") { base64(d.as_bytes()) } else { quoted(d.replace('_', " ").as_bytes()) };
        o += &decode(&raw, p[0]);
        r = rest;
    }
    o + r
}
fn decode(b: &[u8], charset: &str) -> String {
    match encoding_rs::Encoding::for_label(charset.split('*').next().unwrap_or("").as_bytes()) {
        Some(e) => e.decode_without_bom_handling(b).0.into_owned(),
        None => text(b),
    }
}
pub(super) fn base64(b: &[u8]) -> Vec<u8> {
    let (mut o, mut acc, mut n) = (Vec::with_capacity(b.len() / 4 * 3), 0u32, 0);
    for c in b {
        let v = match c {
            b'A'..=b'Z' => c - 65,
            b'a'..=b'z' => c - 71,
            b'0'..=b'9' => c + 4,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((acc >> n) as u8);
        }
    }
    o
}
fn quoted(b: &[u8]) -> Vec<u8> {
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'=' {
            let r = &b[i + 1..];
            if r.starts_with(b"\n") {
                i += 2;
                continue;
            }
            if r.starts_with(b"\r\n") {
                i += 3;
                continue;
            }
            if let Some(v) = r.get(..2).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()) {
                o.push(v);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    o
}
/// A parameter such as `name="x"`, also in the forms of RFC 2231.
fn param(v: &str, key: &str) -> Option<String> {
    let mut parts: Vec<(usize, bool, String)> = vec![];
    let mut r = v;
    while let Some(i) = r.find(';') {
        r = r[i + 1..].trim_start();
        let Some((k, t)) = r.split_once('=') else { break };
        let k = k.trim().to_lowercase();
        let t = t.trim_start();
        let (x, rest) = if let Some(q) = t.strip_prefix('"') {
            let mut o = String::new();
            let mut esc = false;
            let mut end = q.len();
            for (i, c) in q.char_indices() {
                if esc {
                    o.push(c);
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    end = i + 1;
                    break;
                } else {
                    o.push(c);
                }
            }
            (o, &q[end..])
        } else {
            let e = t.find(';').unwrap_or(t.len());
            (t[..e].trim().to_string(), &t[e..])
        };
        r = rest;
        if let Some(s) = k.strip_prefix(key) {
            if s.is_empty() {
                return Some(words(&x));
            }
            let Some(s) = s.strip_prefix('*') else { continue };
            let pct = s.is_empty() || s.ends_with('*');
            parts.push((s.trim_end_matches('*').parse().unwrap_or(0), pct, x));
        }
        if parts.len() > 1000 {
            break;
        }
    }
    parts.sort_by_key(|p| p.0);
    let (mut raw, mut cs) = (vec![], "utf-8".to_string());
    for (i, (_, pct, x)) in parts.iter().enumerate() {
        let mut x = x.as_str();
        if i == 0 && *pct {
            if let Some((c, r)) = x.split_once('\'') {
                cs = c.into();
                x = r.split_once('\'').map_or(r, |y| y.1);
            }
        }
        if *pct { raw.extend(quoted(x.replace('=', "=3D").replace('%', "=").as_bytes())) } else { raw.extend(x.as_bytes()) }
    }
    (!parts.is_empty()).then(|| decode(&raw, &cs))
}
fn head(b: &[u8]) -> Head {
    let t = text(&b[..b.len().min(1 << 20)]);
    let mut l: Vec<String> = vec![];
    for x in t.lines() {
        if x.starts_with([' ', '\t']) {
            if let Some(p) = l.last_mut() {
                p.push(' ');
                p.push_str(x.trim_start());
            }
        } else {
            l.push(x.into());
        }
    }
    let get = |k: &str| l.iter().find_map(|x| x.split_once(':').filter(|y| y.0.trim().eq_ignore_ascii_case(k)).map(|y| y.1.trim().to_string())).unwrap_or_default();
    let ct = get("Content-Type");
    let cd = get("Content-Disposition");
    Head {
        ty: ct.split(';').next().unwrap_or("").trim().to_lowercase(),
        enc: get("Content-Transfer-Encoding").to_lowercase(),
        name: param(&cd, "filename").or_else(|| param(&ct, "name")).unwrap_or_default(),
        boundary: param(&ct, "boundary").unwrap_or_default(),
        loc: get("Content-Location"),
        subject: words(&get("Subject")),
    }
}
fn clean(s: &str) -> String {
    let s: String = s.chars().map(|c| if c < ' ' || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
    s.trim().chars().take(180).collect()
}
impl Mail {
    fn part(&mut self, lo: usize, hi: usize, pre: &str, deep: usize) -> Result<()> {
        let d = self.d.clone();
        let (he, bs) = split(&d[lo..hi]);
        let h = head(&d[lo..lo + he]);
        let (bs, mut end) = (lo + bs, hi);
        if self.f.a.items.len() > 1 << 20 {
            return data("too many parts");
        }
        if h.ty.starts_with("multipart/") && !h.boundary.is_empty() && deep < DEEP {
            let mark = format!("--{}", h.boundary);
            let (mut p, mut start) = (bs, None);
            for l in d[bs..hi].split_inclusive(|c| *c == b'\n') {
                let at = p;
                p += l.len();
                let Some(r) = l.strip_prefix(mark.as_bytes()) else { continue };
                if !r.iter().all(|c| matches!(c, b'-' | b' ' | b'\t' | b'\r' | b'\n')) {
                    continue;
                }
                if let Some(s) = start.take() {
                    self.part(s, at.max(s), pre, deep + 1)?;
                }
                if r.starts_with(b"--") {
                    return Ok(());
                }
                start = Some(p);
            }
            if let Some(s) = start {
                self.part(s, hi, pre, deep + 1)?;
            }
            return Ok(());
        }
        // The line break before the mark belongs to the mark.
        if deep > 0 {
            if d[bs..end].ends_with(b"\r\n") {
                end -= 2;
            } else if d[bs..end].ends_with(b"\n") {
                end -= 1;
            }
        }
        self.n += 1;
        if h.ty == "message/rfc822" && h.name.is_empty() && deep < DEEP {
            let name = clean(&head(&d[bs..bs + split(&d[bs..end]).0]).subject);
            let name = if name.is_empty() { format!("message {}", self.n) } else { name };
            return self.part(bs, end, &format!("{pre}{name}/"), deep + 1);
        }
        let mut name = clean(&h.name);
        if name.is_empty() && !h.loc.is_empty() {
            let u = h.loc.split(['?', '#']).next().unwrap_or("");
            name = clean(u.trim_end_matches('/').rsplit('/').next().unwrap_or(""));
        }
        let ext = match &*h.ty {
            "text/html" => "html",
            "text/plain" | "" => "txt",
            "text/css" => "css",
            "image/jpeg" => "jpg",
            "image/svg+xml" => "svg",
            "message/rfc822" => "eml",
            t => t.rsplit('/').next().filter(|x| x.len() < 6 && x.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("bin"),
        };
        if name.is_empty() {
            name = if matches!(ext, "txt" | "html") { format!("message.{ext}") } else { format!("part {}.{ext}", self.n) };
        } else if !name.contains('.') && ext != "txt" {
            name = format!("{name}.{ext}");
        }
        let b = &d[bs..end];
        let (s, m): (Source, _) = match &*h.enc {
            "base64" => (Cached::new(Coded { d: d.clone(), lo: bs, hi: end, q: false, n: base64_len(b) }), "Base64"),
            "quoted-printable" => (Cached::new(Coded { d: d.clone(), lo: bs, hi: end, q: true, n: quoted(b).len() as u64 }), "Quoted"),
            _ => (section(&(d.clone() as Source), bs as u64, (end - bs) as u64), ""),
        };
        let size = s.len();
        let e = self.f.add(&format!("{pre}{name}"), size, s);
        (e.packed, e.method) = (Some((end - bs) as u64), m.into());
        Ok(())
    }
}
fn base64_len(b: &[u8]) -> u64 {
    b.iter().filter(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'-' | b'_')).count() as u64 * 6 / 8
}
struct Coded {
    d: Arc<Vec<u8>>,
    lo: usize,
    hi: usize,
    q: bool,
    n: u64,
}
impl Blocks for Coded {
    fn block_size(&self) -> u64 {
        self.n.max(1)
    }
    fn len(&self) -> u64 {
        self.n
    }
    fn load(&self, _: u64) -> Result<Vec<u8>> {
        let b = &self.d[self.lo..self.hi];
        Ok(if self.q { quoted(b) } else { base64(b) })
    }
}
pub fn looks(h: &[u8]) -> bool {
    // Several header fields of mail, from the first line on.
    let h = &h[..h.len().min(16 << 10)];
    let mut n = 0;
    for (i, l) in h.split(|c| *c == b'\n').enumerate().take(60) {
        let l = l.strip_suffix(b"\r").unwrap_or(l);
        if l.is_empty() {
            break;
        }
        if i == 0 && l.starts_with(b"From ") || l.starts_with(b" ") || l.starts_with(b"\t") {
            continue;
        }
        let Some(k) = l.iter().position(|c| *c == b':').filter(|k| *k > 0 && l[..*k].iter().all(|c| c.is_ascii_graphic())) else { return false };
        let k = l[..k].to_ascii_lowercase();
        n += matches!(&k[..], b"from" | b"to" | b"subject" | b"date" | b"mime-version" | b"message-id" | b"received" | b"content-type" | b"return-path") as u32;
    }
    n >= 3
}
pub fn open(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    if !looks(&s.upto(0, 16 << 10)?) {
        return Err(Error::NotArchive);
    }
    check_mem(s.len())?;
    let d = Arc::new(s.get(0, s.len() as usize)?);
    let mut m = Mail { d: d.clone(), f: Files::new("Mail"), n: 0 };
    if !d.starts_with(b"From ") {
        m.part(0, d.len(), "", 0)?;
        return m.f.a.done();
    }
    // A mailbox: each message begins with "From " after an empty line.
    let (mut at, mut p, mut gap, mut k) = (0, 0, true, 0);
    let mut one = |m: &mut Mail, lo: usize, hi: usize| -> Result<()> {
        let from = lo + d[lo..hi].iter().position(|c| *c == b'\n').map_or(hi - lo, |x| x + 1);
        k += 1;
        let sub = clean(&head(&d[from..from + split(&d[from..hi]).0]).subject);
        m.part(from, hi, &format!("{}/", format!("{k:05} {sub}").trim()), 0)
    };
    for l in d.split_inclusive(|c| *c == b'\n') {
        if gap && p > at && l.starts_with(b"From ") {
            one(&mut m, at, p)?;
            at = p;
        }
        gap = matches!(l, b"\n" | b"\r\n");
        p += l.len();
    }
    one(&mut m, at, d.len())?;
    m.f.a.done()
}
