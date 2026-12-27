//! xar, compound files (msi, doc), chm, NSIS installers, executables.
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzma_dec::*, msft::Lzx};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::{Arc, Mutex};

// ------------------------------------------------------------------- xar

pub struct Xar {
    signed: bool,
    items: Vec<Entry>,
    data: Vec<Option<(Source, String, Option<(String, String)>)>>,
    main: Option<usize>,
}
/// Just enough XML: tags, attributes and text of a table of contents.
struct Node {
    tag: String,
    attr: String,
    text: String,
    kids: Vec<Node>,
}
fn xml(s: &str) -> Node {
    let mut st = vec![Node { tag: String::new(), attr: String::new(), text: String::new(), kids: vec![] }];
    let mut r = s;
    while let Some(i) = r.find('<') {
        st.last_mut().unwrap().text += &unesc(&r[..i]);
        r = &r[i + 1..];
        let Some(j) = r.find('>') else { break };
        let t = &r[..j];
        r = &r[j + 1..];
        if t.starts_with(['?', '!']) {
            continue;
        }
        if t.starts_with('/') {
            if st.len() > 1 {
                let n = st.pop().unwrap();
                st.last_mut().unwrap().kids.push(n);
            }
            continue;
        }
        let closed = t.ends_with('/');
        let t = t.trim_end_matches('/');
        let (tag, attr) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        let n = Node { tag: tag.into(), attr: attr.into(), text: String::new(), kids: vec![] };
        if closed || st.len() > 500 {
            st.last_mut().unwrap().kids.push(n);
        } else {
            st.push(n);
        }
    }
    while st.len() > 1 {
        let n = st.pop().unwrap();
        st.last_mut().unwrap().kids.push(n);
    }
    st.pop().unwrap()
}
fn unesc(s: &str) -> String {
    if !s.contains('&') {
        return s.into();
    }
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}
impl Node {
    fn get(&self, t: &str) -> Option<&Node> {
        self.kids.iter().find(|k| k.tag == t)
    }
    fn val(&self, t: &str) -> &str {
        self.get(t).map_or("", |n| n.text.trim())
    }
    fn at(&self, a: &str) -> String {
        self.attr.split(&format!("{a}=\"")).nth(1).and_then(|s| s.split('"').next()).map_or(String::new(), unesc)
    }
}
fn iso_time(s: &str) -> Option<FileTime> {
    let n: Vec<u32> = s.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect();
    if n.len() < 6 { None } else { Some(from_unix(unix_from_civil(n[0] as i64, n[1], n[2], n[3], n[4], n[5]), 0)) }
}
pub fn open_xar(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 28)?;
    if &h[..4] != b"xar!" {
        return Err(Error::NotArchive);
    }
    let hs = be16(&h, 4) as u64;
    let (zl, ul) = (be64(&h, 8), be64(&h, 16));
    if ul > 1 << 30 || zl > src.len() {
        return data("xar header");
    }
    let mut t = vec![];
    Inflate::new(ByteIn::new(Box::new(src.reader(hs + 2, zl))), false).take(ul).read_to_end(&mut t)?;
    let heap = hs + zl;
    let x = xml(&String::from_utf8_lossy(&t));
    let toc = x.get("xar").and_then(|x| x.get("toc")).ok_or(Error::Data("xar table of contents".into()))?;
    let mut a = Xar { items: vec![], data: vec![], main: None, signed: toc.get("signature").is_some() || toc.get("x-signature").is_some() };
    let mut ids: HashMap<String, (String, usize)> = HashMap::new();
    fn walk(n: &Node, pre: &str, a: &mut Xar, src: &Source, heap: u64, ids: &mut HashMap<String, (String, usize)>) {
        for f in n.kids.iter().filter(|k| k.tag == "file") {
            let name = f.get("name").map_or(String::new(), |n| if n.at("enctype") == "base64" { text(&super::disk::unb64(&n.text)) } else { n.text.clone() });
            let mut e = Entry { path: format!("{pre}{}", name.replace('/', "_")), ..Default::default() };
            let ty = f.get("type");
            let tv = ty.map_or("", |t| t.text.trim());
            e.is_dir = tv == "directory";
            e.mtime = iso_time(f.val("mtime"));
            e.ctime = iso_time(f.val("ctime"));
            e.atime = iso_time(f.val("atime"));
            e.user = f.val("user").into();
            e.group = f.val("group").into();
            if let Ok(m) = u32::from_str_radix(f.val("mode"), 8) {
                e.mode = Some(m & 0o7777 | if e.is_dir { 0o040000 } else if tv == "symlink" { 0o120000 } else { 0o100000 });
            }
            if tv == "symlink" {
                e.symlink = Some(f.val("link").to_string());
            }
            let mut d = None;
            if let Some(x) = f.get("data") {
                let p = |k| x.val(k).parse::<u64>().unwrap_or(0);
                e.size = Some(p("size"));
                e.packed = Some(p("length"));
                let enc = x.get("encoding").map_or(String::new(), |n| n.at("style"));
                e.method = enc.rsplit('/').next().unwrap_or("").trim_start_matches("x-").into();
                let ck = x.get("extracted-checksum").map(|c| (c.at("style").to_ascii_uppercase(), c.text.trim().to_ascii_lowercase()));
                d = Some((section(src, heap.saturating_add(p("offset")), p("length")), enc, ck));
            } else if let Some(k) = ty.filter(|_| tv == "hardlink").map(|t| t.at("link")).filter(|k| k != "original") {
                if let Some((p, i)) = ids.get(&k) {
                    e.hardlink = Some(p.clone());
                    e.size = a.items[*i].size;
                    d = a.data[*i].clone();
                }
            }
            let path = e.path.clone();
            ids.insert(f.at("id"), (path.clone(), a.items.len()));
            if name == "Payload" {
                a.main = Some(a.items.len());
            }
            a.items.push(e);
            a.data.push(d);
            walk(f, &format!("{path}/"), a, src, heap, ids);
        }
    }
    walk(toc, "", &mut a, &src, heap, &mut ids);
    Ok(Box::new(a))
}
struct HashCheck<R> {
    r: R,
    h: Option<crate::hash::Hasher>,
    want: String,
}
impl<R: Read> Read for HashCheck<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        if n == 0 && !b.is_empty() {
            if let Some(h) = self.h.take() {
                if hex(&h.finish()) != self.want {
                    return Err(Error::Crc.into());
                }
            }
        } else if let Some(h) = &mut self.h {
            h.update(&b[..n]);
        }
        Ok(n)
    }
}
impl Archive for Xar {
    fn kind(&self) -> &'static str {
        "Xar"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn info(&self) -> Vec<(String, String)> {
        if self.signed { vec![("Signed".into(), "+".into())] } else { vec![] }
    }
    fn inner(&self) -> Option<usize> {
        self.main
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some((s, enc, ck)) = &self.data[i] else { return Ok(Box::new(io::empty())) };
        let size = self.items[i].size.unwrap_or(0);
        let r = |o: u64| -> Rd { Box::new(s.reader(o, s.len().saturating_sub(o))) };
        let d: Rd = match enc.rsplit('/').next().unwrap_or("") {
            "" | "octet-stream" => r(0),
            "x-gzip" => Box::new(Inflate::new(ByteIn::new(r(2)), false)),
            "x-bzip2" => Box::new(Bzip2Decoder::new(ByteIn::new(r(0)), 2)),
            "x-xz" => Box::new(super::xz::XzReader::new(ByteIn::new(r(0)))),
            "x-lzma" => {
                let h = s.get(0, 13)?;
                if h[0] == 0xfd {
                    Box::new(super::xz::XzReader::new(ByteIn::new(r(0))))
                } else {
                    Box::new(LzmaDecoder::new(ByteIn::new(r(13)), &h[..5], Some(size))?)
                }
            }
            e => return unsup(e),
        };
        let (h, want) = match ck {
            Some((n, v)) => (crate::hash::Hasher::new(n), v.clone()),
            None => (None, String::new()),
        };
        Ok(Box::new(HashCheck { r: Exact { r: d, left: size }, h, want }))
    }
}

// ------------------------------------------------------- compound document

pub fn is_com(h: &[u8]) -> bool {
    h.starts_with(&[0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1])
}
fn msi_name(n: &[u16]) -> Option<String> {
    // Windows Installer packs two characters into one code unit.
    const C: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
    let mut s = String::new();
    let mut any = false;
    for &c in n {
        match c {
            0x3800..=0x47ff => {
                any = true;
                let v = c - 0x3800;
                s.push(C[v as usize & 63] as char);
                s.push(C[v as usize >> 6] as char);
            }
            0x4800..=0x483f => {
                any = true;
                s.push(C[c as usize - 0x4800] as char);
            }
            0x4840 => {
                any = true;
                s.push('!');
            }
            c => s.push(char::from_u32(c as u32).filter(|c| !c.is_control())?),
        }
    }
    any.then_some(s)
}
pub fn open_com(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 512)?;
    if !is_com(&h) {
        return Err(Error::NotArchive);
    }
    let (sb, mb) = (le16(&h, 30) as u32, le16(&h, 32) as u32);
    if !(9..=16).contains(&sb) || !(2..=sb).contains(&mb) {
        return data("compound document header");
    }
    let ss = 1u64 << sb;
    let at = |s: u32| (s as u64 + 1) * ss;
    let nfat = le32(&h, 44) as usize;
    let mut difat: Vec<u32> = (0..109).map(|i| le32(&h, 76 + i * 4)).collect();
    let mut d = le32(&h, 68);
    let mut hops = 0;
    while d < 0xfffffff0 && hops < 1 << 16 {
        let b = src.get(at(d), ss as usize)?;
        let n = ss as usize / 4 - 1;
        difat.extend((0..n).map(|i| le32(&b, i * 4)));
        d = le32(&b, n * 4);
        hops += 1;
    }
    let mut fat: Vec<u32> = vec![];
    for s in difat.into_iter().take(nfat).filter(|s| *s < 0xfffffff0) {
        fat.extend(src.get(at(s), ss as usize)?.chunks_exact(4).map(|c| le32(c, 0)));
    }
    let chain = |fat: &[u32], mut s: u32, unit: u64, off: &dyn Fn(u32) -> u64| -> Result<Vec<(u64, u64, Option<u64>)>> {
        let mut v: Vec<(u64, u64, Option<u64>)> = vec![];
        let mut lo = 0;
        while s < 0xfffffff0 {
            let p = off(s);
            match v.last_mut() {
                Some(l) if l.2.unwrap() + l.1 == p => l.1 += unit,
                _ => v.push((lo, unit, Some(p))),
            }
            lo += unit;
            if lo / unit > fat.len() as u64 + 1 {
                return data("compound document chain");
            }
            s = *fat.get(s as usize).ok_or(Error::Data("compound document chain".into()))?;
        }
        Ok(v)
    };
    let mk = |s: u32| -> Result<Source> {
        let x = chain(&fat, s, ss, &at)?;
        let n = x.iter().map(|x| x.1).sum();
        Ok(Extents::new(&src, x, n))
    };
    let dir = mk(le32(&h, 48))?;
    let dir = dir.get(0, dir.len().min(1 << 28) as usize)?;
    let mfs = mk(le32(&h, 60))?;
    let mfat: Vec<u32> = mfs.get(0, mfs.len().min(1 << 28) as usize)?.chunks_exact(4).map(|c| le32(c, 0)).collect();
    let mini = mk(le32(&dir, 116))?;
    let mut a = Ranges::new("Compound");
    let e = |i: u32| dir.get(i as usize * 128..i as usize * 128 + 128);
    let mut msi = false;
    // (entry, path); siblings form a red-black tree
    let root = e(0).ok_or(Error::Data("compound document".into()))?;
    let mut st = vec![(le32(root, 76), String::new())];
    let mut seen = std::collections::HashSet::new();
    let mut found = vec![];
    while let Some((i, pre)) = st.pop() {
        if i == !0 || !seen.insert(i) {
            continue;
        }
        let Some(d) = e(i) else { continue };
        st.push((le32(d, 68), pre.clone()));
        st.push((le32(d, 72), pre.clone()));
        let n: Vec<u16> = (0..(le16(d, 64) as usize / 2).saturating_sub(1).min(31)).map(|k| le16(d, k * 2)).collect();
        let name = match msi_name(&n) {
            Some(s) => {
                msi = true;
                s
            }
            None => n.iter().map(|c| if *c < 32 { format!("[{c}]") } else { char::from_u32(*c as u32).unwrap_or('_').to_string() }).collect(),
        };
        let path = format!("{pre}{}", name.replace('/', "_"));
        let ty = d[66];
        if ty == 1 {
            st.push((le32(d, 76), format!("{path}/")));
        }
        found.push((path, ty, d));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, ty, d) in found {
        let size = le64(d, 120) & if sb == 9 { 0xffffffff } else { !0 };
        let mut en = Entry::file(path, size);
        en.mtime = Some(le64(d, 108)).filter(|t| *t != 0);
        en.ctime = Some(le64(d, 100)).filter(|t| *t != 0);
        if ty == 1 {
            en.is_dir = true;
            en.size = Some(0);
            a.add(en, None);
            continue;
        }
        let s = le32(d, 116);
        let x = if size == 0 {
            None
        } else if size < le32(&h, 56) as u64 {
            let ms = 1u64 << mb;
            Some(Extents::new(&mini, chain(&mfat, s, ms, &|s| s as u64 * ms)?, size))
        } else {
            Some(Extents::new(&src, chain(&fat, s, ss, &at)?, size))
        };
        a.add(en, x);
    }
    if msi {
        a.kind = "msi";
        a.main = None;
    }
    a.done()
}

// ------------------------------------------------------------------- chm

pub struct Chm {
    items: Vec<Entry>,
    /// (section, offset)
    at: Vec<(usize, u64)>,
    src: Source,
    base: u64,
    /// By section number; `None` is stored or unknown.
    lzx: Vec<Option<Arc<ChmLzx>>>,
    kind: &'static str,
}
struct ChmLzx {
    data: Source,
    offs: Vec<u64>,
    window: u32,
    reset: u64,
    size: u64,
    cur: Mutex<Option<(u64, Vec<u8>)>>,
}
impl ReadAt for ChmLzx {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || b.is_empty() {
            return Ok(0);
        }
        let unit = self.reset << 15;
        let i = off / unit;
        let mut c = self.cur.lock().unwrap();
        if c.as_ref().map_or(true, |c| c.0 != i) {
            // Every reset interval decodes on its own.
            let mut l = Lzx::new(self.window, false)?;
            let mut v = vec![];
            for k in 0..self.reset {
                let f = i * self.reset + k;
                if f << 15 >= self.size {
                    break;
                }
                let s = *self.offs.get(f as usize).ok_or_else(|| bad("CHM"))?;
                let e = self.offs.get(f as usize + 1).copied().unwrap_or(self.data.len());
                let n = (self.size - (f << 15)).min(1 << 15) as usize;
                let d = self.data.get(s, e.saturating_sub(s).min(1 << 16) as usize)?;
                v.extend(l.chunk(&d, n, k > 0)?);
            }
            *c = Some((i, v));
        }
        let v = &c.as_ref().unwrap().1;
        let o = (off % unit) as usize;
        let n = b.len().min(v.len().saturating_sub(o));
        if n == 0 {
            return Err(bad("CHM"));
        }
        b[..n].copy_from_slice(&v[o..o + n]);
        Ok(n)
    }
    fn len(&self) -> u64 {
        self.size
    }
}
/// Entries of a listing chunk: name, section, offset, size.
type ChmRaw = Vec<(String, u64, u64, u64)>;
fn chm_list(b: &[u8], mut p: usize, end: usize, raw: &mut ChmRaw) -> Result<()> {
    let b = b.get(..end).ok_or(Error::Data("CHM directory".into()))?;
    let e = || Error::Data("CHM directory".into());
    let vi = |p: &mut usize| -> Result<u64> {
        let mut v = 0u64;
        loop {
            let x = *b.get(*p).ok_or_else(e)?;
            *p += 1;
            v = v << 7 | (x & 0x7f) as u64;
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
    };
    while p < end {
        let l = vi(&mut p)? as usize;
        let nm = text(b.get(p..p.saturating_add(l)).ok_or_else(e)?);
        p += l;
        raw.push((nm, vi(&mut p)?, vi(&mut p)?, vi(&mut p)?));
    }
    Ok(())
}
pub fn open_chm(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 0x60)?;
    if &h[..4] != b"ITSF" {
        return Err(Error::NotArchive);
    }
    let ver = le32(&h, 4);
    let dir = le64(&h, 0x48);
    let base = if ver >= 3 { le64(&h, 0x58) } else { dir + le64(&h, 0x50) };
    let ih = src.get(dir, 0x54)?;
    if &ih[..4] != b"ITSP" {
        return data("CHM directory");
    }
    let (hl, cs, n) = (le32(&ih, 8) as u64, le32(&ih, 16) as u64, le32(&ih, 0x2c) as u64);
    if !(64..=1 << 20).contains(&cs) {
        return data("CHM directory");
    }
    let mut raw = vec![];
    for i in 0..n {
        let b = src.get(dir + hl + i * cs, cs as usize)?;
        if &b[..4] == b"PMGL" {
            chm_list(&b, 20, cs as usize - le32(&b, 4).min(cs as u32 - 20) as usize, &mut raw)?;
        }
    }
    chm_open("Chm", src, base, raw)
}
/// Microsoft Help 2 (.hxs): the same idea with other headers.
pub fn open_hxs(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 0x28)?;
    if &h[..8] != b"ITOLITLS" || le32(&h, 8) != 1 {
        return Err(Error::NotArchive);
    }
    let (hs, n) = (le32(&h, 12) as u64, le32(&h, 16));
    if hs != 0x28 || n != 5 {
        return data("HXS header");
    }
    let t = src.get(hs, 80 + 0xa0)?;
    let post = hs + 80;
    let caol = post + le32(&t, 80 + 4) as u64;
    let c = src.get(caol, 12)?;
    if &c[..4] != b"CAOL" {
        return data("HXS header");
    }
    if le32(&c, 8) != 0x50 {
        return unsup("HXS index file");
    }
    let c = src.get(caol, 0x50)?;
    if &c[0x30..0x34] != b"ITSF" {
        return data("HXS header");
    }
    let base = le64(&c, 0x40);
    let (d, dl) = (le64(&t, 16), le64(&t, 24));
    let ih = src.get(d, 0x20)?;
    if &ih[..4] != b"IFCM" {
        return data("HXS directory");
    }
    let (cs, n) = (le32(&ih, 8) as u64, le32(&ih, 0x18) as u64);
    if !(64..=1 << 20).contains(&cs) || n.saturating_mul(cs) > dl {
        return data("HXS directory");
    }
    let mut raw = vec![];
    for i in 0..n {
        let b = src.get(d + 0x20 + i * cs, cs as usize)?;
        if &b[..4] == b"AOLL" {
            chm_list(&b, 0x30, (cs as usize).saturating_sub(le32(&b, 4) as usize).max(0x30), &mut raw)?;
        }
    }
    chm_open("Hxs", src, base, raw)
}
fn chm_open(kind: &'static str, src: Source, base: u64, raw: ChmRaw) -> Result<Box<dyn Archive>> {
    let mut by_name = std::collections::HashMap::new();
    for r in raw.iter().filter(|r| r.1 == 0) {
        by_name.entry(r.0.as_str()).or_insert((r.2, r.3));
    }
    let get = |n: &str| by_name.get(n).map(|r| section(&src, base.wrapping_add(r.0), r.1));
    let mut c = Chm { kind, items: vec![], at: vec![], src: src.clone(), base, lzx: vec![None] };
    // The name list says how each numbered section is packed.
    let mut names = vec!["Uncompressed".to_string(), "MSCompressed".into()];
    if let Some(l) = get("::DataSpace/NameList") {
        let b = l.upto(0, 1 << 16)?;
        let mut p = 4;
        names.clear();
        for _ in 0..le16(&b.get(..4).unwrap_or(&[0; 4]), 2) {
            let Some(h) = b.get(p..p + 2) else { break };
            let k = le16(h, 0) as usize * 2;
            names.push(utf16le(b.get(p + 2..p + 2 + k).unwrap_or(b"")));
            p += k + 4;
        }
    }
    const LZX: [&str; 2] = ["{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}", "{0A9007C6-4076-11D3-8789-0000F8105754}"];
    for n in names.iter().skip(1) {
        let pre = format!("::DataSpace/Storage/{n}/");
        let mut z = None;
        let rt = LZX.iter().find_map(|g| get(&format!("{pre}Transform/{g}/InstanceData/ResetTable")));
        if let (Some(d), Some(ctl), Some(rt)) = (get(&format!("{pre}Content")), get(&format!("{pre}ControlData")), rt) {
            // Control data of any encryption comes after that of LZX.
            let k = ctl.get(0, 28)?;
            let mul = if le32(&k, 8) >= 2 { 0x8000 } else { 1 };
            let (ri, ws) = (le32(&k, 12) as u64 * mul, le32(&k, 16) as u64 * mul);
            if &k[4..8] == b"LZXC" && ws.is_power_of_two() && ri >= 1 << 15 && rt.len() >= 0x28 {
                let r = rt.get(0, 0x28)?;
                let t = rt.get(le32(&r, 12) as u64, le32(&r, 4) as usize * 8)?;
                z = Some(Arc::new(ChmLzx {
                    data: d,
                    offs: t.chunks_exact(8).map(|x| le64(x, 0)).collect(),
                    window: ws.trailing_zeros(),
                    // The interval counts from the window size up.
                    reset: ri >> 15,
                    size: le64(&r, 0x10),
                    cur: Mutex::new(None),
                }));
            }
        }
        c.lzx.push(z);
    }
    for (nm, s, o, l) in raw {
        // Names that do not start with a slash are internal.
        let Some(p) = nm.strip_prefix('/') else { continue };
        if p.is_empty() {
            continue;
        }
        let mut e = Entry::file(p.trim_end_matches('/'), l);
        e.is_dir = p.ends_with('/');
        e.method = if s == 0 { "Copy" } else { "LZX" }.into();
        c.items.push(e);
        c.at.push((s as usize, o));
    }
    Ok(Box::new(c))
}
impl Archive for Chm {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn source(&self, i: usize) -> Option<Source> {
        let (s, o) = self.at[i];
        let n = self.items[i].size.unwrap_or(0);
        match s {
            0 => Some(section(&self.src, self.base + o, n)),
            s => self.lzx.get(s)?.clone().map(|l| section(&(l as Source), o, n)),
        }
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let s = self.source(i).ok_or(Error::Unsupported("CHM section".into()))?;
        Ok(Box::new(Exact { r: s.reader(0, s.len()), left: s.len() }))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        // Go through the compressed section front to back.
        let mut w = want.to_vec();
        w.sort_by_key(|&i| self.at[i]);
        for i in w {
            match self.stream(i) {
                Ok(mut r) => sink.item(i, &self.items[i], Ok(&mut r))?,
                Err(e) => sink.item(i, &self.items[i], Err(e))?,
            }
        }
        Ok(())
    }
}

// ----------------------------------------------------------- executables

pub fn is_pe(h: &[u8]) -> bool {
    h.starts_with(b"MZ") && h.get(le32(h, 60) as usize..).map_or(false, |p| p.starts_with(b"PE\0\0"))
}
/// Name of a predefined resource type, else its number.
pub fn res_name(id: u32) -> String {
    const T: [&str; 25] = ["", "CURSOR", "BITMAP", "ICON", "MENU", "DIALOG", "STRING", "FONTDIR", "FONT", "ACCELERATOR", "RCDATA", "MESSAGETABLE", "GROUP_CURSOR", "", "GROUP_ICON", "", "VERSION", "DLGINCLUDE", "", "PLUGPLAY", "VXD", "ANICURSOR", "ANIICON", "HTML", "MANIFEST"];
    T.get(id as usize).filter(|t| !t.is_empty()).map_or(id.to_string(), |t| t.to_string())
}
/// Icons and bitmaps lack the headers a viewer needs.
pub fn res_fix(ty: &str, s: Source) -> (&'static str, Source) {
    let sz = s.len();
    let Ok(b) = s.get(0, 40) else { return (if ty == "MANIFEST" { ".xml" } else { "" }, s) };
    match ty {
        "BITMAP" => {
            let bits = le16(&b, 14);
            let used = le32(&b, 32);
            let old = le32(&b, 0) == 12;
            let pal = if old {
                if le16(&b, 10) <= 8 { 3u32 << le16(&b, 10) } else { 0 }
            } else {
                let n = if used != 0 { used } else if bits <= 8 { 1 << bits } else { 0 };
                n.wrapping_mul(4).wrapping_add(if le32(&b, 16) == 3 && le32(&b, 0) == 40 { 12 } else { 0 })
            };
            let mut f = b"BM".to_vec();
            f.extend_from_slice(&(sz as u32).wrapping_add(14).to_le_bytes());
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&le32(&b, 0).wrapping_add(14).wrapping_add(pal).to_le_bytes());
            (".bmp", Concat::new(vec![Arc::new(f), s]))
        }
        "ICON" if b.starts_with(b"\x89PNG") => (".png", s),
        "ICON" => {
            let mut f = vec![0, 0, 1, 0, 1, 0, b[4], (le32(&b, 8) / 2) as u8, 0, 0, 1, 0, b[14], b[15]];
            f.extend_from_slice(&(sz as u32).to_le_bytes());
            f.extend_from_slice(&22u32.to_le_bytes());
            (".ico", Concat::new(vec![Arc::new(f), s]))
        }
        "MANIFEST" => (".xml", s),
        _ => ("", s),
    }
}
pub fn open_pe(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 64 << 10)?;
    if !is_pe(&h) {
        return Err(Error::NotArchive);
    }
    let pe = le32(&h, 60) as usize;
    let c = &h[pe + 4..];
    let (n, os) = (le16(c, 2) as usize, le16(c, 16) as usize);
    let opt = c.get(20..20 + os).ok_or(Error::Data("PE header".into()))?;
    let p64 = le16(opt, 0) == 0x20b;
    let dd = if p64 { 112 } else { 96 };
    let mut a = Ranges::new("PE");
    let cpu = match le16(c, 0) {
        0x14c => "x86".into(),
        0x8664 => "x64".into(),
        0xaa64 => "ARM64".into(),
        0x1c4 => "ARMNT".into(),
        x => format!("{x:X}"),
    };
    a.props.push(("CPU".into(), cpu));
    let mut end = le32(opt, 60) as u64;
    let mut secs = vec![];
    for s in c.get(20 + os..).unwrap_or(b"").chunks_exact(40).take(n) {
        let (vs, va, rs, ro) = (le32(s, 8), le32(s, 12), le32(s, 16) as u64, le32(s, 20) as u64);
        secs.push((va, vs.max(rs as u32), ro));
        end = end.max(ro + rs);
        let nm = text(cstr(&s[..8]));
        a.add(Entry::file(nm, rs), Some(section(&src, ro, rs)));
    }
    // Applications of .NET published as one file keep it all behind the end.
    if src.len() > end {
        for (i, _) in a.items.iter().enumerate().filter(|x| matches!(&*x.1.path, ".data" | ".rdata")) {
            let Some(s) = &a.data[i] else { continue };
            if let Some(at) = super::forks::dotnet_at(&src, secs[i].2, s.len().min(64 << 20)) {
                return super::forks::dotnet(src.clone(), at);
            }
        }
    }
    let rva = |v: u32| secs.iter().find(|s| v >= s.0 && v - s.0 < s.1).map(|s| s.2 + (v - s.0) as u64);
    // Resources: type / name / language
    let rr = le32(opt, dd + 16);
    if rr != 0 {
        if let Some(ro) = rva(rr) {
            let name = |id: u32, lvl: u32| -> String {
                if id >> 31 == 1 {
                    let p = ro + (id & 0x7fffffff) as u64;
                    let n = le16(&src.upto(p, 2).unwrap_or_default(), 0) as usize;
                    return utf16le(&src.upto(p + 2, n * 2).unwrap_or_default()).replace('/', "_");
                }
                if lvl == 0 { res_name(id) } else { id.to_string() }
            };
            let list = |o: u32| -> Vec<(u32, u32)> {
                let b = src.upto(ro + o as u64, 16).unwrap_or_default();
                let n = (le16(&b, 12) as usize + le16(&b, 14) as usize).min(65536);
                src.upto(ro + o as u64 + 16, n * 8).unwrap_or_default().chunks_exact(8).map(|e| (le32(e, 0), le32(e, 4))).collect()
            };
            for (t, to) in list(0) {
                if to >> 31 == 0 {
                    continue;
                }
                for (k, ko) in list(to & 0x7fffffff) {
                    let leafs = if ko >> 31 == 1 { list(ko & 0x7fffffff) } else { vec![(0, ko)] };
                    for (l, lo) in leafs {
                        if a.items.len() > 1 << 18 {
                            break;
                        }
                        let e = src.upto(ro + (lo & 0x7fffffff) as u64, 16)?;
                        let (v, sz) = (le32(&e, 0), le32(&e, 4) as u64);
                        let Some(p) = rva(v) else { continue };
                        let ty = name(t, 0);
                        let mut nm = format!(".rsrc/{}{ty}/{}", if l != 0 && l != 1033 { format!("{l}/") } else { String::new() }, name(k, 1));
                        let mut s = section(&src, p, sz);
                        let (x, t) = res_fix(&ty, s);
                        nm += x;
                        s = t;
                        a.add(Entry::file(nm, s.len()), Some(s));
                    }
                }
            }
        }
    }
    // Newer AutoIt programs keep the script in a resource.
    if a.items.iter().any(|e| e.path.ends_with("/SCRIPT")) {
        if let Some(Ok(x)) = super::ext::in_program(&src, o) {
            return Ok(x);
        }
    }
    // The section itself would be in the way of the folder of its contents.
    if a.items.iter().any(|e| e.path.starts_with(".rsrc/")) {
        if let Some(i) = a.items.iter().position(|e| e.path == ".rsrc") {
            a.items.remove(i);
            a.data.remove(i);
        }
    }
    // Signature, then anything appended behind the last section.
    let (co, cl) = (le32(opt, dd + 32) as u64, le32(opt, dd + 36) as u64);
    if co != 0 && co + cl <= src.len() {
        a.add(Entry::file("CERTIFICATE", cl), Some(section(&src, co, cl)));
        if co == end {
            end = co + cl;
        }
    }
    if src.len() > end {
        let n = if co > end { co } else { src.len() } - end;
        let s = section(&src, end, n);
        if let Some(x) = super::ext::in_program(&src, o) {
            return x;
        }
        if let Ok(x) = open_nsis(s.clone(), o) {
            return Ok(x);
        }
        a.add(Entry::file("[0]", n), Some(s));
    }
    a.done()
}
pub fn is_elf(h: &[u8]) -> bool {
    h.starts_with(b"\x7fELF") && matches!(h.get(4), Some(1 | 2)) && matches!(h.get(5), Some(1 | 2))
}
pub fn open_elf(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 64)?;
    if !is_elf(&h) || h.len() < 52 {
        return Err(Error::NotArchive);
    }
    let (w, be) = (h[4] == 2, h[5] == 2);
    let g = |b: &[u8], o: usize, n: usize| -> u64 {
        match (n, be) {
            (2, false) => le16(b, o) as u64,
            (2, true) => be16(b, o) as u64,
            (4, false) => le32(b, o) as u64,
            (4, true) => be32(b, o) as u64,
            (_, false) => le64(b, o),
            (_, true) => be64(b, o),
        }
    };
    let (so, ss, sn, si) = if w { (g(&h, 40, 8), g(&h, 58, 2), g(&h, 60, 2), g(&h, 62, 2)) } else { (g(&h, 32, 4), g(&h, 46, 2), g(&h, 48, 2), g(&h, 50, 2)) };
    let mut a = Ranges::new("ELF");
    a.props.push(("Characteristics".into(), format!("{}-bit {}-endian, machine {}", if w { 64 } else { 32 }, if be { "big" } else { "little" }, g(&h, 18, 2))));
    if so != 0 && sn > 0 {
        let t = src.get(so, (ss * sn) as usize)?;
        let sec = |i: usize| {
            let s = &t[i * ss as usize..(i + 1) * ss as usize];
            if w { (g(s, 0, 4), g(s, 4, 4), g(s, 24, 8), g(s, 32, 8)) } else { (g(s, 0, 4), g(s, 4, 4), g(s, 16, 4), g(s, 20, 4)) }
        };
        if ss < 40 || si >= sn {
            return data("ELF header");
        }
        let st = sec(si as usize);
        let names = src.upto(st.2, st.3.min(1 << 26) as usize)?;
        for i in 0..sn as usize {
            let (n, ty, o, z) = sec(i);
            if ty == 0 {
                continue;
            }
            let nm = text(cstr(names.get(n as usize..).unwrap_or(b"")));
            let z = if ty == 8 { 0 } else { z };
            a.add(Entry::file(if nm.is_empty() { i.to_string() } else { nm }, z), Some(section(&src, o, z)));
        }
    }
    a.done()
}
pub fn is_macho(h: &[u8]) -> bool {
    matches!(le32(h, 0), 0xfeedface | 0xfeedfacf)
}
pub fn open_macho(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 32)?;
    if !is_macho(&h) {
        return Err(Error::NotArchive);
    }
    let w = le32(&h, 0) == 0xfeedfacf;
    let b = src.get(if w { 32 } else { 28 }, le32(&h, 20).min(1 << 24) as usize)?;
    let mut a = Ranges::new("MachO");
    let mut p = 0;
    for _ in 0..le32(&h, 16) {
        let (c, n) = (le32(&b, p), le32(&b, p + 4) as usize);
        let Some(l) = b.get(p..p + n.max(8)) else { break };
        p += n.max(8);
        let (seg, base, ssz, fo) = match c {
            1 => (true, 56, 68, 32),
            0x19 => (true, 72, 80, 40),
            _ => (false, 0, 0, 0),
        };
        if !seg || l.len() < base {
            continue;
        }
        let nm = text(cstr(&l[8..24]));
        let (so, sz) = if c == 1 { (le32(l, fo) as u64, le32(l, fo + 4) as u64) } else { (le64(l, fo), le64(l, fo + 8)) };
        let ns = le32(l, base - 8) as usize;
        if ns == 0 {
            a.add(Entry::file(nm, sz), Some(section(&src, so, sz)));
            continue;
        }
        for s in l[base..].chunks_exact(ssz).take(ns) {
            let sn = text(cstr(&s[..16]));
            let (o, z) = if c == 1 { (le32(s, 40), le32(s, 36) as u64) } else { (le32(s, 48), le64(s, 40)) };
            let z = if o == 0 { 0 } else { z };
            a.add(Entry::file(format!("{nm}/{sn}"), z), Some(section(&src, o as u64, z)));
        }
    }
    a.done()
}

// ------------------------------------------------------------------ nsis

pub struct Nsis {
    items: Vec<Entry>,
    at: Vec<(usize, u64)>,
    src: Source,
    /// Data start after the first header.
    base: u64,
    solid: bool,
    method: u8, // 0 copy, 1 deflate, 2 bzip2, 3 lzma
    bcj: bool,
    head: u64,
    sizes: Vec<bool>,
}
const NS: [&str; 4] = ["Copy", "Deflate", "BZip2", "LZMA"];
impl Nsis {
    fn dec(&self, off: u64, len: u64) -> Result<Rd> {
        let mut r = self.src.reader(self.base + off, len);
        Ok(match self.method {
            0 => Box::new(r),
            1 => Box::new(Inflate::new(ByteIn::new(Box::new(r)), false)),
            2 => Box::new(NsisBz::new(ByteIn::new(Box::new(r)))),
            _ => {
                let mut p = [0; 5];
                let mut f = [0];
                if self.bcj {
                    r.read_exact(&mut f)?;
                }
                r.read_exact(&mut p)?;
                let d = LzmaDecoder::new(ByteIn::new(Box::new(r)), &p, None)?;
                if f[0] == 1 {
                    use crate::codec::filters::*;
                    Box::new(FilterRead::new(d, Filter::Bra(Bra::new(Branch::X86, false, 0))))
                } else {
                    Box::new(d)
                }
            }
        })
    }
}
/// NSIS strips the bzip2 stream header, block signatures and checksums.
struct NsisBz {
    r: Option<ByteIn>,
    d: Option<Rd>,
}
impl NsisBz {
    fn new(b: ByteIn) -> Self {
        NsisBz { r: Some(b), d: None }
    }
}
impl Read for NsisBz {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.d.is_none() {
            self.d = Some(Box::new(crate::codec::bzip2::Bzip2Decoder::nsis(self.r.take().unwrap())));
        }
        self.d.as_mut().unwrap().read(b)
    }
}
const NSIG: [u8; 16] = [0xef, 0xbe, 0xad, 0xde, b'N', b'u', b'l', b'l', b's', b'o', b'f', b't', b'I', b'n', b's', b't'];
pub fn open_nsis(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    // The first header sits at a multiple of 512 bytes.
    let b = src.upto(0, 1 << 20)?;
    let at = (0..b.len().saturating_sub(28)).step_by(4).find(|i| b[i + 4..i + 20] == NSIG).ok_or(Error::NotArchive)?;
    let hs = le32(&b, at + 20) as u64;
    let arc = le32(&b, at + 24) as u64;
    let base = at as u64 + 28;
    let s = b[base as usize..].to_vec();
    if s.len() < 16 {
        return data("NSIS header");
    }
    let lz = |b: &[u8]| b.len() > 6 && b[0] == 0x5d && b[1] == 0 && b[2] == 0 && b[5] == 0 && b[6] & 0x80 == 0;
    let mut n = Nsis { items: vec![], at: vec![], src: src.clone(), base, solid: true, method: 1, bcj: false, head: hs, sizes: vec![] };
    let c = le32(&s, 0);
    if lz(&s) {
        n.method = 3;
    } else if s[0] <= 1 && lz(&s[1..]) {
        n.method = 3;
        n.bcj = true;
    } else if s[3] == 0x80 {
        n.solid = false;
        let t = &s[4..];
        if lz(t) {
            n.method = 3;
        } else if t[0] <= 1 && lz(&t[1..]) {
            n.method = 3;
            n.bcj = true;
        } else if t[0] == 0x31 && t[1] < 14 {
            n.method = 2;
        }
    } else if c as u64 == hs {
        n.solid = false;
        n.method = 0;
    } else if s[0] == 0x31 && s[1] < 14 {
        n.method = 2;
    }
    if hs > 1 << 27 {
        return data("NSIS header");
    }
    let total = arc.saturating_sub(28).max(1).min(src.len() - base);
    let mut hd = vec![];
    if n.solid {
        let mut r = n.dec(0, total)?;
        let mut l = [0; 4];
        r.read_exact(&mut l)?;
        if u32::from_le_bytes(l) as u64 != hs {
            return data("NSIS header");
        }
        r.take(hs).read_to_end(&mut hd)?;
    } else {
        let k = (c & 0x7fffffff) as u64;
        let m = n.method;
        if c >> 31 == 0 {
            n.method = 0;
        }
        n.dec(4, k)?.take(hs).read_to_end(&mut hd)?;
        n.method = m;
        n.head = k;
    }
    if (hd.len() as u64) < hs {
        return data("NSIS header");
    }
    // Block table: pages, sections, entries, strings, lang tables...
    let wide64 = le32(&hd, 4 + 8 * 2 + 4) > 1 << 24 && le32(&hd, 8) == 0;
    let bh = |i: usize| if wide64 { (le64(&hd, 4 + i * 12) as usize, le32(&hd, 12 + i * 12) as usize) } else { (le32(&hd, 4 + i * 8) as usize, le32(&hd, 8 + i * 8) as usize) };
    let (eo, en) = bh(2);
    let (so, _) = bh(3);
    let (lo, _) = bh(4);
    let st = hd.get(so..lo.max(so)).filter(|s| !s.is_empty()).ok_or(Error::Data("NSIS header".into()))?;
    let uni = st.get(..2) == Some(&[0, 0]);
    let v3 = uni || {
        // NSIS 3 uses codes 1-4 for variables, NSIS 2 uses 252-255.
        let (a, b) = (st.iter().filter(|c| (1..=4).contains(*c)).count(), st.iter().filter(|c| **c >= 252).count());
        a > b
    };
    let var = |v: usize| -> String {
        match v {
            0..=9 => format!("${v}"),
            10..=19 => format!("$R{}", v - 10),
            20 => "$CMDLINE".into(),
            21 => "$INSTDIR".into(),
            22 => "$OUTDIR".into(),
            23 => "$EXEDIR".into(),
            24 => "$LANGUAGE".into(),
            25 => "$TEMP".into(),
            26 => "$PLUGINSDIR".into(),
            27 => "$EXEPATH".into(),
            28 => "$EXEFILE".into(),
            29 => "$HWNDPARENT".into(),
            30 => "$_CLICK".into(),
            31 => "$_OUTDIR".into(),
            _ => format!("$_{}_", v - 32),
        }
    };
    let string = |o: u32| -> String {
        let mut s = String::new();
        let unit = if uni { 2 } else { 1 };
        let mut p = o as usize * unit;
        let g = |p: usize| -> u32 { if uni { le16(st, p) as u32 } else { st.get(p).copied().unwrap_or(0) as u32 } };
        let mut raw = vec![];
        let mut w16 = vec![];
        while p < st.len() && s.len() < 2048 {
            let c = g(p);
            p += unit;
            if c == 0 {
                break;
            }
            let code = if v3 { if (1..=4).contains(&c) { c } else { 0 } } else { match c { 252 => 4, 253 => 3, 254 => 2, 255 => 1, _ => 0 } };
            if code == 0 {
                if uni { w16.push(c as u16) } else { raw.push(c as u8) }
                continue;
            }
            s += &String::from_utf16_lossy(&std::mem::take(&mut w16));
            s += &text(&std::mem::take(&mut raw));
            if code == 4 {
                // Escaped character
                if uni { w16.push(g(p) as u16) } else { raw.push(g(p) as u8) }
                p += unit;
                continue;
            }
            let v = if uni { g(p) } else { g(p) | g(p + 1) << 8 };
            p += 2;
            match code {
                3 => s += &var(((v & 0x7f) | (v >> 1 & 0x3f80)) as usize),
                2 => s += &format!("$_SHELL{}_", v & 0xff),
                _ => s += "$(LSTR)",
            }
        }
        s += &String::from_utf16_lossy(&w16);
        s + &text(&raw)
    };
    let mut out = String::from("$INSTDIR");
    let mut fixed: std::collections::HashSet<(String, u32)> = Default::default();
    // SetOutPath is op 11 with a flag; File is op 20 (28 byte entries).
    let mut files = vec![];
    for i in 0..en.min(1 << 20) {
        let Some(e) = hd.get(eo + i * 28..eo + i * 28 + 28) else { break };
        let p = |k: usize| le32(e, 4 + k * 4);
        match le32(e, 0) {
            11 if p(1) != 0 => {
                let d = string(p(0));
                out = d.replace("$OUTDIR", &out).replace("$_OUTDIR", &out);
            }
            20 => {
                let name = string(p(1));
                let off = p(2);
                let full = if name.starts_with('$') { name } else { format!("{out}\\{name}") };
                let path = full.replace("$INSTDIR\\", "").replace('\\', "/").trim_matches('/').to_string();
                if path.is_empty() || !fixed.insert((path.clone(), off)) {
                    continue;
                }
                let t = (p(4) as u64) << 32 | p(3) as u64;
                files.push((path, off as u64, t));
            }
            _ => {}
        }
    }
    if files.is_empty() && en > 0 {
        return data("NSIS script without files");
    }
    // Items start with a length word in both layouts.
    let first = if n.solid { hs + 4 } else { n.head + 4 };
    let mut sizes: HashMap<u64, u64> = HashMap::new();
    if n.solid {
        let mut o: Vec<u64> = files.iter().map(|f| f.1).collect();
        o.sort();
        o.dedup();
        let mut r = n.dec(0, total)?;
        let mut pos = 0;
        for x in o {
            let want = first + x;
            if want < pos || io::copy(&mut (&mut r).take(want - pos), &mut io::sink())? < want - pos {
                break;
            }
            let mut l = [0; 4];
            if r.read_exact(&mut l).is_err() {
                break;
            }
            pos = want + 4;
            sizes.insert(x, u32::from_le_bytes(l) as u64);
        }
    }
    for (path, off, t) in files {
        let mut e = Entry { path, ..Default::default() };
        e.mtime = Some(t).filter(|t| *t != 0 && *t != !0 && *t > 1 << 56);
        e.method = NS[n.method as usize].into();
        let mut packed = true;
        if n.solid {
            let Some(z) = sizes.get(&off) else { continue };
            e.size = Some(*z);
            e.block = Some(0);
        } else {
            let l = le32(&src.upto(base + first + off, 4)?, 0);
            packed = l >> 31 == 1;
            e.packed = Some((l & 0x7fffffff) as u64);
            if !packed {
                e.size = e.packed;
                e.method = "Copy".into();
            }
        }
        n.items.push(e);
        n.at.push((0, first + off + 4));
        n.sizes.push(packed);
    }
    Ok(Box::new(n))
}
impl Archive for Nsis {
    fn kind(&self) -> &'static str {
        "Nsis"
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn info(&self) -> Vec<(String, String)> {
        vec![("Method".into(), format!("{}{}", NS[self.method as usize], if self.bcj { " BCJ" } else { "" })), ("Solid".into(), if self.solid { "+" } else { "-" }.into())]
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let o = self.at[i].1;
        if self.solid {
            let mut r = self.dec(0, self.src.len() - self.base)?;
            io::copy(&mut (&mut r).take(o), &mut io::sink())?;
            return Ok(Box::new(Exact { r, left: self.items[i].size.unwrap_or(0) }));
        }
        let k = self.items[i].packed.unwrap_or(0);
        if !self.sizes[i] {
            return Ok(Box::new(Exact { r: self.src.reader(self.base + o, k), left: k }));
        }
        self.dec(o, k)
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        if self.solid {
            let mut w = want.to_vec();
            w.sort_by_key(|&i| self.at[i].1);
            return super::cab::solid(&self.items, &self.at, &w, sink, &|_| self.dec(0, self.src.len() - self.base));
        }
        for &i in want {
            match self.stream(i) {
                Ok(mut r) => sink.item(i, &self.items[i], Ok(&mut r))?,
                Err(e) => sink.item(i, &self.items[i], Err(e))?,
            }
        }
        Ok(())
    }
}
