//! Files in text form: uuencode, xxencode and yEnc, several in one text or
//! with other text around them.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io;

#[derive(Clone, Copy, PartialEq)]
enum Code {
    Uu,
    Xx,
    B64,
    Y,
}
struct Part {
    lo: usize,
    hi: usize,
    /// Where it goes in the file, for yEnc.
    at: u64,
    crc: Option<u32>,
}
struct Coded {
    d: Vec<u8>,
    items: Vec<Entry>,
    parts: Vec<(Code, Vec<Part>)>,
}
fn lines(d: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    let mut p = 0;
    d.split_inclusive(|c| *c == b'\n').map(move |l| {
        let at = p;
        p += l.len();
        let l = l.strip_suffix(b"\n").unwrap_or(l);
        (at, l.strip_suffix(b"\r").unwrap_or(l))
    })
}
fn uu_line(l: &[u8], xx: bool, o: &mut Vec<u8>) {
    let v = |c: Option<&u8>| -> u32 {
        let c = *c.unwrap_or(if xx { &b'+' } else { &b' ' }) as u32;
        if !xx {
            return c.wrapping_sub(32) & 63;
        }
        match c as u8 {
            b'+' => 0,
            b'-' => 1,
            b'0'..=b'9' => c - 48 + 2,
            b'A'..=b'Z' => c - 65 + 12,
            b'a'..=b'z' => c - 97 + 38,
            _ => 0,
        }
    };
    let n = v(l.first()) as usize;
    let end = o.len() + n;
    for k in 0..n.div_ceil(3) {
        let i = 1 + k * 4;
        let x = v(l.get(i)) << 18 | v(l.get(i + 1)) << 12 | v(l.get(i + 2)) << 6 | v(l.get(i + 3));
        o.extend_from_slice(&x.to_be_bytes()[1..]);
    }
    o.truncate(end);
}
fn b64(l: &[u8], acc: &mut (u32, u32), o: &mut Vec<u8>) {
    for c in l {
        let v = match c {
            b'A'..=b'Z' => c - 65,
            b'a'..=b'z' => c - 71,
            b'0'..=b'9' => c + 4,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        *acc = (acc.0 << 6 | v as u32, acc.1 + 6);
        if acc.1 >= 8 {
            acc.1 -= 8;
            o.push((acc.0 >> acc.1) as u8);
        }
    }
}
fn arg<'a>(l: &'a str, k: &str) -> Option<&'a str> {
    let i = l.find(&format!(" {k}="))? + k.len() + 2;
    Some(if k == "name" { l[i..].trim() } else { l[i..].split(' ').next().unwrap() })
}
pub fn is_uu(h: &[u8]) -> bool {
    let h = &h[..h.len().min(16 << 10)];
    lines(h).any(|(_, l)| begin(l).is_some())
}
/// "begin 644 name"
fn begin(l: &[u8]) -> Option<(bool, u32, String)> {
    let (b, r) = if let Some(r) = l.strip_prefix(b"begin-base64 ") { (true, r) } else { (false, l.strip_prefix(b"begin ")?) };
    let r = text(r);
    let (m, n) = r.split_once(' ')?;
    if !(3..=6).contains(&m.len()) || n.trim().is_empty() {
        return None;
    }
    Some((b, u32::from_str_radix(m, 8).ok()?, n.trim().to_string()))
}
pub fn open_uu(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    check_mem(src.len())?;
    let d = src.get(0, src.len() as usize)?;
    let (mut items, mut parts) = (vec![], vec![]);
    let mut cur: Option<(Entry, Code, usize)> = None;
    for (at, l) in lines(&d) {
        if let Some((e, c, lo)) = &mut cur {
            if *lo == 0 {
                *lo = at;
                // xxencode has no first letter; its lines have small letters.
                if *c == Code::Uu && l.len() > 1 && l.iter().all(|x| x.is_ascii_alphanumeric() || matches!(x, b'+' | b'-')) && (l[0] == b'h' || l.iter().any(|x| x.is_ascii_lowercase())) {
                    *c = Code::Xx;
                }
            }
            if l == b"end" && *c != Code::B64 || l.starts_with(b"====") && *c == Code::B64 {
                let mut e = std::mem::take(e);
                let (c, p) = (*c, Part { lo: *lo, hi: at, at: 0, crc: None });
                e.packed = Some((at - *lo) as u64);
                e.size = Some(count(c, &d[*lo..at]));
                items.push(e);
                parts.push((c, vec![p]));
                cur = None;
            }
            continue;
        }
        if let Some((b, m, n)) = begin(l) {
            let mut e = Entry::file(n.replace('\\', "/"), 0);
            e.mode = Some(m & 0o777 | 0o100000);
            e.method = if b { "Base64" } else { "UU" }.into();
            cur = Some((e, if b { Code::B64 } else { Code::Uu }, 0));
        }
        if items.len() > 1 << 20 {
            return data("too many files");
        }
    }
    if let Some((mut e, c, lo)) = cur.filter(|c| c.2 > 0) {
        e.size = Some(count(c, &d[lo..]));
        items.push(e);
        parts.push((c, vec![Part { lo, hi: d.len(), at: 0, crc: None }]));
    }
    done("UUencode", d, items, parts)
}
fn count(c: Code, d: &[u8]) -> u64 {
    if c == Code::B64 {
        return d.iter().filter(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/')).count() as u64 * 6 / 8;
    }
    let mut n = 0;
    let mut o = vec![];
    for (_, l) in lines(d) {
        o.clear();
        // Only the length matters: the first letter.
        uu_line(&l[..l.len().min(1)], c == Code::Xx, &mut o);
        n += o.len() as u64;
    }
    n
}
pub fn is_yenc(h: &[u8]) -> bool {
    lines(&h[..h.len().min(16 << 10)]).any(|(_, l)| l.starts_with(b"=ybegin "))
}
pub fn open_yenc(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    check_mem(src.len())?;
    let d = src.get(0, src.len() as usize)?;
    let (mut items, mut parts): (Vec<Entry>, Vec<(Code, Vec<Part>)>) = (vec![], vec![]);
    let mut names = std::collections::HashMap::new();
    // Entry, start of the data, offset in the file, part of several.
    let mut cur: Option<(usize, usize, u64, bool)> = None;
    for (at, l) in lines(&d) {
        if !l.starts_with(b"=y") {
            if let Some(c) = cur.as_mut().filter(|c| c.1 == 0) {
                c.1 = at;
            }
            continue;
        }
        let t = text(l);
        if t.starts_with("=ybegin ") {
            let size = arg(&t, "size").and_then(|x| x.parse().ok()).unwrap_or(0u64);
            let name = arg(&t, "name").unwrap_or("file").replace(['/', '\\'], "_");
            let i = *names.entry((name.clone(), size)).or_insert(items.len());
            if i == items.len() {
                let mut e = Entry::file(name, size);
                e.method = "yEnc".into();
                items.push(e);
                parts.push((Code::Y, vec![]));
            }
            cur = Some((i, 0, 0, arg(&t, "part").is_some()));
        } else if let Some(c) = &mut cur {
            if t.starts_with("=ypart ") {
                c.2 = arg(&t, "begin").and_then(|x| x.parse::<u64>().ok()).unwrap_or(1).max(1) - 1;
            } else if t.starts_with("=yend") {
                let crc = arg(&t, if c.3 { "pcrc32" } else { "crc32" }).and_then(|x| u32::from_str_radix(x, 16).ok());
                let lo = if c.1 == 0 { at } else { c.1 };
                *items[c.0].packed.get_or_insert(0) += (at - lo) as u64;
                parts[c.0].1.push(Part { lo, hi: at, at: c.2, crc });
                cur = None;
            }
        }
    }
    let max = d.len() as u64;
    if items.iter().any(|e| e.size.unwrap_or(0) > max * 4096) {
        return data("yEnc size");
    }
    done("yEnc", d, items, parts)
}
fn done(kind: &'static str, d: Vec<u8>, items: Vec<Entry>, parts: Vec<(Code, Vec<Part>)>) -> Result<Box<dyn Archive>> {
    if items.is_empty() {
        return Err(Error::NotArchive);
    }
    Ok(Box::new(Text { kind, c: Coded { d, items, parts } }))
}
struct Text {
    kind: &'static str,
    c: Coded,
}
impl Archive for Text {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.c.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let (code, ps) = &self.c.parts[i];
        let mut o: Vec<u8> = vec![];
        if *code == Code::Y {
            let size = self.c.items[i].size.unwrap_or(0);
            let mut ps: Vec<&Part> = ps.iter().collect();
            ps.sort_by_key(|p| p.at);
            for p in ps {
                if p.at != o.len() as u64 {
                    return data("a part of the file is missing");
                }
                let from = o.len();
                for (_, l) in lines(&self.c.d[p.lo..p.hi]) {
                    // A line that begins with a dot was given a second one.
                    let l = if l.starts_with(b"..") { &l[1..] } else { l };
                    let mut esc = false;
                    for c in l {
                        if *c == b'=' && !esc {
                            esc = true;
                            continue;
                        }
                        o.push(c.wrapping_sub(if std::mem::take(&mut esc) { 106 } else { 42 }));
                    }
                }
                if p.crc.is_some_and(|c| c != crc32fast::hash(&o[from..])) && !cfg!(r7z_fuzz) {
                    return Err(Error::Crc);
                }
            }
            if o.len() as u64 != size {
                return data("a part of the file is missing");
            }
        } else {
            let mut acc = (0, 0);
            for p in ps {
                for (_, l) in lines(&self.c.d[p.lo..p.hi]) {
                    match code {
                        Code::B64 => b64(l, &mut acc, &mut o),
                        _ => uu_line(l, *code == Code::Xx, &mut o),
                    }
                }
            }
        }
        Ok(Box::new(io::Cursor::new(o)))
    }
}
