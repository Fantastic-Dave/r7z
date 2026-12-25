//! Containers that forks of 7-Zip open: bundles of applications and models,
//! old executables, the Windows registry and resource indexes.
use super::json::{self, J};
use crate::arc::*;
use crate::codec::{deflate::Inflate, msft::lzms};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;

fn dat(s: &str) -> Error {
    Error::Data(s.into())
}
/// Names from tables that may hold anything: no separators or controls.
fn clean(s: &str) -> String {
    let s: String = s.chars().map(|c| if (c as u32) < 32 || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect();
    let t = s.trim_end_matches([' ', '.']);
    if t.is_empty() { "_".into() } else { t.into() }
}

// ----------------------------------------------------------- Electron asar

pub fn is_asar(h: &[u8]) -> bool {
    h.len() > 17 && le32(h, 0) == 4 && le32(h, 4) >= le32(h, 8).max(8) && le32(h, 8) >= le32(h, 12) && h[16] == b'{'
}
pub fn open_asar(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 18)?;
    if !is_asar(&h) {
        return Err(Error::NotArchive);
    }
    let base = 8 + le32(&h, 4) as u64;
    let j = json::parse(&src.get(16, le32(&h, 12) as usize)?).ok_or(dat("asar header"))?;
    let mut a = Ranges::new("Asar");
    let mut stack: Vec<(String, &J)> = vec![(String::new(), &j)];
    while let Some((p, d)) = stack.pop() {
        for (n, f) in d.get("files").ok_or(dat("asar header"))?.obj() {
            let path = if p.is_empty() { n.clone() } else { format!("{p}/{n}") };
            if f.get("files").is_some() {
                a.add(Entry::dir(&*path), None);
                stack.push((path, f));
            } else if let Some(l) = f.get("link").and_then(|l| l.str()) {
                let up = path.matches('/').count();
                a.add(Entry { symlink: Some(format!("{}{l}", "../".repeat(up))), ..Entry::file(path, 0) }, None);
            } else {
                let size = f.get("size").and_then(|s| s.u64()).unwrap_or(0);
                let mut e = Entry::file(path, size);
                if matches!(f.get("executable"), Some(J::Bool(true))) {
                    e.mode = Some(0o100755);
                }
                let s: Source = match f.get("offset").and_then(|s| s.u64()) {
                    Some(o) if o.saturating_add(size) <= src.len().saturating_sub(base) => section(&src, base + o, size),
                    _ => {
                        e.comment = "Stored next to the archive, in the .unpacked folder".into();
                        e.method = "?".into();
                        Arc::new(Gone(size, "file kept outside the archive"))
                    }
                };
                a.add(e, Some(s));
            }
        }
    }
    a.done()
}
/// Stands in for data that is not there, with the reason.
pub struct Gone(pub u64, pub &'static str);
impl ReadAt for Gone {
    fn read_at(&self, _: u64, _: &mut [u8]) -> std::io::Result<usize> {
        Err(Error::Unsupported(self.1.into()).into())
    }
    fn len(&self) -> u64 {
        self.0
    }
}

// ---------------------------------------------------------------- models

pub fn is_safetensors(h: &[u8]) -> bool {
    h.len() > 10 && le64(h, 0) >= 2 && le64(h, 0) < 100 << 20 && h.starts_with(&le64(h, 0).to_le_bytes()) && h[8] == b'{' && (h[9] == b'"' || h[9] == b'}' || h[9].is_ascii_whitespace())
}
pub fn open_safetensors(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 11)?;
    if !is_safetensors(&h) {
        return Err(Error::NotArchive);
    }
    let n = le64(&h, 0);
    let base = 8 + n;
    let j = json::parse(&src.get(8, n as usize)?).ok_or(dat("SafeTensors header"))?;
    let mut a = Ranges::new("SafeTensors");
    a.add(Entry::file("manifest.json", n), Some(section(&src, 8, n)));
    for (k, t) in j.obj().iter().filter(|x| x.0 != "__metadata__") {
        let o: Vec<u64> = t.get("data_offsets").map_or(vec![], |o| o.arr().iter().filter_map(|x| x.u64()).collect());
        let [x, y] = o[..] else { return data("SafeTensors header") };
        if y < x || y > src.len().saturating_sub(base) {
            return data("SafeTensors header");
        }
        let ty = t.get("dtype").and_then(|d| d.str()).unwrap_or("");
        let shape: Vec<String> = t.get("shape").map_or(vec![], |s| s.arr().iter().filter_map(|x| x.u64()).map(|x| x.to_string()).collect());
        let mut e = Entry::file(format!("{}.{}", clean(k), clean(ty)), y - x);
        e.comment = format!("{ty} [{}]", shape.join(", "));
        a.add(e, Some(section(&src, base + x, y - x)));
    }
    a.done()
}
/// Name, values per block, bytes per block.
const GGML: [(&str, u64, u64); 42] = [
    ("F32", 1, 4), ("F16", 1, 2), ("Q4_0", 32, 18), ("Q4_1", 32, 20), ("Q4_2", 0, 0), ("Q4_3", 0, 0), ("Q5_0", 32, 22), ("Q5_1", 32, 24), ("Q8_0", 32, 34), ("Q8_1", 32, 36),
    ("Q2_K", 256, 84), ("Q3_K", 256, 110), ("Q4_K", 256, 144), ("Q5_K", 256, 176), ("Q6_K", 256, 210), ("Q8_K", 256, 292), ("IQ2_XXS", 256, 66), ("IQ2_XS", 256, 74), ("IQ3_XXS", 256, 104), ("IQ1_S", 256, 50),
    ("IQ4_NL", 32, 18), ("IQ3_S", 256, 110), ("IQ3_M", 256, 110), ("IQ2_S", 256, 82), ("IQ2_M", 256, 82), ("IQ4_XS", 256, 136), ("I8", 1, 1), ("I16", 1, 2), ("I32", 1, 4), ("I64", 1, 8), ("F64", 1, 8), ("IQ1_M", 256, 56), ("BF16", 1, 2),
    ("Q4_0_4_4", 0, 0), ("Q4_0_4_8", 0, 0), ("Q4_0_8_8", 0, 0), ("TQ1_0", 256, 54), ("TQ2_0", 256, 66), ("IQ4_NL_4_4", 0, 0), ("IQ4_NL_4_8", 0, 0), ("IQ4_NL_8_8", 0, 0), ("MXFP4", 32, 17),
];
struct Gguf {
    b: ByteIn,
    v1: bool,
}
impl Gguf {
    fn n<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut b = [0; N];
        self.b.read_exact(&mut b)?;
        Ok(b)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.n()?))
    }
    fn len(&mut self) -> Result<u64> {
        if self.v1 { self.u32().map(|x| x as u64) } else { Ok(u64::from_le_bytes(self.n()?)) }
    }
    fn string(&mut self) -> Result<String> {
        let n = self.len()?;
        if n > 1 << 24 {
            return data("GGUF string");
        }
        let mut b = vec![0; n as usize];
        self.b.read_exact(&mut b)?;
        Ok(text(&b))
    }
    fn value(&mut self, ty: u32, out: &mut String, depth: u32) -> Result<()> {
        let s = match ty {
            0 => self.n::<1>()?[0].to_string(),
            1 => (self.n::<1>()?[0] as i8).to_string(),
            2 => u16::from_le_bytes(self.n()?).to_string(),
            3 => i16::from_le_bytes(self.n()?).to_string(),
            4 => self.u32()?.to_string(),
            5 => i32::from_le_bytes(self.n()?).to_string(),
            6 => json_f(f32::from_le_bytes(self.n()?)),
            7 => (self.n::<1>()?[0] != 0).to_string(),
            8 => json::quote(&self.string()?),
            10 => u64::from_le_bytes(self.n()?).to_string(),
            11 => i64::from_le_bytes(self.n()?).to_string(),
            12 => json_f(f64::from_le_bytes(self.n()?)),
            9 => {
                let t = self.u32()?;
                let n = self.len()?;
                if depth > 8 || out.len() > 1 << 28 {
                    return data("GGUF array");
                }
                out.push('[');
                for i in 0..n {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.value(t, out, depth + 1)?;
                    if out.len() > 1 << 28 {
                        return data("GGUF array");
                    }
                }
                "]".into()
            }
            _ => return data("GGUF value type"),
        };
        out.push_str(&s);
        Ok(())
    }
}
/// JSON has no infinities, so those become strings.
fn json_f(v: impl Into<f64> + std::fmt::Display + Copy) -> String {
    if v.into().is_finite() { v.to_string() } else { json::quote(&v.to_string()) }
}
pub fn open_gguf(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 8)?;
    let ver = le32(&h, 4);
    if &h[..4] != b"GGUF" || !(1..=3).contains(&ver) {
        return Err(Error::NotArchive);
    }
    let mut g = Gguf { b: ByteIn::new(Box::new(src.reader(8, src.len()))), v1: ver == 1 };
    let (nt, nk) = (g.len()?, g.len()?);
    if nt > src.len() / 16 || nk > src.len() / 8 {
        return data("GGUF header");
    }
    let (mut meta, mut align) = (String::from("{"), 32u64);
    for i in 0..nk {
        let k = g.string()?;
        let ty = g.u32()?;
        if i > 0 {
            meta.push(',');
        }
        meta.push_str(&format!("\n  {}: ", json::quote(&k)));
        let at = meta.len();
        g.value(ty, &mut meta, 0)?;
        if k == "general.alignment" {
            align = meta[at..].parse().unwrap_or(32);
        }
    }
    meta.push_str("\n}\n");
    let mut t = vec![];
    for _ in 0..nt {
        let name = g.string()?;
        let nd = g.u32()?;
        if nd > 8 {
            return data("GGUF tensor");
        }
        let mut dims = vec![];
        for _ in 0..nd {
            dims.push(g.len()?);
        }
        let ty = g.u32()?;
        t.push((name, dims, ty, u64::from_le_bytes(g.n()?)));
    }
    if !align.is_power_of_two() || align > 1 << 20 {
        return data("GGUF alignment");
    }
    let base = (8 + g.b.consumed()).next_multiple_of(align);
    let end = src.len().saturating_sub(base);
    let mut offs: Vec<u64> = t.iter().map(|x| x.3).chain([end]).collect();
    offs.sort();
    let mut a = Ranges::new("GGUF");
    a.props.push(("Version".into(), ver.to_string()));
    a.add(Entry::file("metadata.json", meta.len() as u64), Some(Arc::new(meta.into_bytes())));
    for (name, dims, ty, off) in t {
        let k = GGML.get(ty as usize).copied().unwrap_or(("", 0, 0));
        // Unknown types reach to the next tensor.
        let size = match dims.iter().try_fold(1u64, |a, d| a.checked_mul(*d)) {
            Some(n) if k.1 > 0 => (n / k.1).saturating_mul(k.2),
            _ => offs.iter().find(|x| **x > off).copied().unwrap_or(end).saturating_sub(off),
        };
        if off.saturating_add(size) > end {
            return data("GGUF tensor beyond the end of the file");
        }
        let tn = if k.0.is_empty() { ty.to_string() } else { k.0.into() };
        let mut e = Entry::file(format!("tensors/{}.{tn}", clean(&name)), size);
        e.comment = format!("{tn} {dims:?}");
        a.add(e, Some(section(&src, base + off, size)));
    }
    a.done()
}

// ----------------------------------------------------- .NET single file

const BUNDLE: [u8; 32] = [
    0x8b, 0x12, 0x02, 0xb9, 0x6a, 0x61, 0x20, 0x38, 0x72, 0x7b, 0x93, 0x02, 0x14, 0xd7, 0xa0, 0x32, 0x13, 0xf5, 0xb9, 0xe6, 0xef, 0xae, 0x33, 0x18, 0xee, 0x3b, 0x2d, 0xce, 0x24, 0xb3, 0x6a, 0xae,
];
/// Looks for the bundle marker in part of a file.
pub fn dotnet_at(src: &Source, from: u64, len: u64) -> Option<u64> {
    let mut p = from;
    let end = from.saturating_add(len).min(src.len());
    while p < end {
        let b = src.upto(p, (end - p).min(1 << 20) as usize).ok()?;
        for i in memchr(&b, BUNDLE[0]) {
            if b[i..].starts_with(&BUNDLE) && p + i as u64 >= 8 {
                let v = le64(&src.get(p + i as u64 - 8, 8).ok()?, 0);
                return (v > 0 && v < src.len()).then_some(v);
            }
        }
        if b.len() < 1 << 20 {
            break;
        }
        p += (1 << 20) - 40;
    }
    None
}
fn memchr(b: &[u8], c: u8) -> impl Iterator<Item = usize> + '_ {
    b.iter().enumerate().filter(move |x| *x.1 == c).map(|x| x.0)
}
pub fn open_dotnet(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let at = dotnet_at(&src, 0, 256 << 20).ok_or(Error::NotArchive)?;
    dotnet(src, at)
}
struct Bundle {
    items: Vec<Entry>,
    data: Vec<Source>,
    /// Stored or deflated.
    z: Vec<bool>,
    ver: String,
}
pub fn dotnet(src: Source, at: u64) -> Result<Box<dyn Archive>> {
    let mut b = ByteIn::new(Box::new(src.reader(at, src.len())));
    fn i64_(b: &mut ByteIn) -> Result<u64> {
        let mut t = [0; 8];
        b.read_exact(&mut t)?;
        Ok(u64::from_le_bytes(t))
    }
    fn string(b: &mut ByteIn) -> Result<String> {
        let (mut n, mut s) = (0usize, 0);
        loop {
            let c = b.byte()?;
            n |= (c as usize & 127) << s;
            s += 7;
            if c < 128 || s > 21 {
                break;
            }
        }
        let mut v = vec![0; n.min(1 << 16)];
        b.read_exact(&mut v)?;
        Ok(text(&v))
    }
    let mut t = [0; 12];
    b.read_exact(&mut t)?;
    let (maj, min, n) = (le32(&t, 0), le32(&t, 4), le32(&t, 8));
    if !(1..=20).contains(&maj) || n > 1 << 20 {
        return data(".NET bundle header");
    }
    let id = string(&mut b)?;
    if maj >= 2 {
        b.skip(40)?;
    }
    let mut a = Bundle { items: vec![], data: vec![], z: vec![], ver: format!("{maj}.{min} {id}") };
    for _ in 0..n {
        let (o, size) = (i64_(&mut b)?, i64_(&mut b)?);
        let packed = if maj >= 6 { i64_(&mut b)? } else { 0 };
        let ty = b.byte()?;
        let name = string(&mut b)?.replace('\\', "/");
        let stored = if packed == 0 { size } else { packed };
        if o.checked_add(stored).filter(|e| *e <= src.len()).is_none() {
            return data(".NET bundle entry");
        }
        let mut e = Entry::file(name, size);
        e.packed = Some(stored);
        e.method = if packed == 0 { "Store" } else { "Deflate" }.into();
        e.comment = ["", "Assembly", "NativeBinary", "DepsJson", "RuntimeConfigJson", "Symbols"].get(ty as usize).unwrap_or(&"").to_string();
        a.items.push(e);
        a.data.push(section(&src, o, stored));
        a.z.push(packed != 0);
    }
    Ok(Box::new(a))
}
impl Archive for Bundle {
    crate::arc_basics!("DotNet");
    fn info(&self) -> Vec<(String, String)> {
        vec![("Version".into(), self.ver.clone())]
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let s = &self.data[i];
        let r: Rd = Box::new(s.reader(0, s.len()));
        let left = self.items[i].size.unwrap_or(0);
        Ok(if self.z[i] { Box::new(Exact { r: Inflate::new(ByteIn::new(r), false), left }) } else { Box::new(Exact { r, left }) })
    }
}

// ------------------------------------------------------------ WebAssembly

pub fn open_wasm(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 8)?;
    if &h[..4] != b"\0asm" || le32(&h, 4) == 0 {
        return Err(Error::NotArchive);
    }
    // Components use the upper half of the version for their layer.
    let comp = le16(&h, 6) != 0;
    const N: [&str; 14] = ["custom", "type", "import", "function", "table", "memory", "global", "export", "start", "element", "code", "data", "datacount", "tag"];
    const C: [&str; 12] = ["custom", "module", "instance", "type", "component", "componentinstance", "alias", "componenttype", "canonical", "start", "import", "export"];
    let mut a = Ranges::new("WASM");
    let mut p = 8u64;
    while p < src.len() {
        let b = src.upto(p, 300)?;
        let leb = |i: &mut usize| -> Result<u64> {
            let (mut v, mut s) = (0u64, 0);
            loop {
                let c = *b.get(*i).ok_or(dat("WASM section"))?;
                *i += 1;
                v |= (c as u64 & 127) << s;
                s += 7;
                if c < 128 {
                    return Ok(v);
                }
                if s > 28 {
                    return data("WASM section");
                }
            }
        };
        let mut i = 1;
        let n = leb(&mut i)?;
        let (mut st, end) = (p + i as u64, p + i as u64 + n);
        if end > src.len() {
            return data("WASM section");
        }
        let id = b[0] as usize;
        let mut name = if comp { C.get(id) } else { N.get(id) }.map_or(format!("section{id}"), |s| s.to_string());
        if id == 0 {
            let k = leb(&mut i)? as usize;
            let s = src.get(p + i as u64, k.min((end - p) as usize))?;
            st = p + (i + k) as u64;
            if st > end {
                return data("WASM section");
            }
            name = format!("custom.{}", clean(&text(&s)));
        }
        a.add(Entry::file(format!("{}.{name}", a.items.len()), end - st), Some(section(&src, st, end - st)));
        p = end;
    }
    a.done()
}

// ------------------------------------------------- 16-bit and LE programs

fn new_header(h: &[u8]) -> Option<(usize, &[u8])> {
    let p = if h.starts_with(b"MZ") && h.len() > 64 { le32(h, 60) as usize } else { 0 };
    h.get(p..).filter(|b| b.len() > 0xb0).map(|b| (p, b))
}
pub fn is_ne(h: &[u8]) -> bool {
    new_header(h).is_some_and(|(p, b)| p > 0 && b.starts_with(b"NE"))
}
fn pstr(b: &[u8], o: usize) -> String {
    let n = b.get(o).copied().unwrap_or(0) as usize;
    clean(&text(b.get(o + 1..o + 1 + n).unwrap_or(b"")))
}
pub fn open_ne(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 1 << 17)?;
    let (_, b) = new_header(&h).filter(|x| x.1.starts_with(b"NE")).ok_or(Error::NotArchive)?;
    let (n, st, rt, nt, sh) = (le16(b, 0x1c) as usize, le16(b, 0x22) as usize, le16(b, 0x24) as usize, le16(b, 0x26) as usize, le16(b, 0x32) as u32);
    let sh = if sh == 0 { 9 } else { sh };
    if sh > 15 {
        return data("NE header");
    }
    let mut a = Ranges::new("NE");
    a.props.push(("Name".into(), pstr(b, nt)));
    for i in 0..n {
        let s = b.get(st + i * 8..st + i * 8 + 8).ok_or(dat("NE segments"))?;
        let (o, f) = ((le16(s, 0) as u64) << sh, le16(s, 4));
        let l = if le16(s, 2) == 0 { 65536 } else { le16(s, 2) as u64 };
        if o == 0 || o + l > src.len() {
            continue;
        }
        a.add(Entry::file(format!("Segment{}{}", i + 1, if f & 1 != 0 { ".data" } else { ".text" }), l), Some(section(&src, o, l)));
        if f & 0x100 != 0 {
            let k = le16(&src.get(o + l, 2)?, 0) as u64 * 8;
            a.add(Entry::file(format!("Segment{}.reloc", i + 1), k), Some(section(&src, o + l + 2, k)));
        }
    }
    if rt != nt && rt != 0 {
        let r = b.get(rt..).ok_or(dat("NE resources"))?;
        let rs = le16(r, 0) as u32;
        let mut p = 2;
        let name = |id: u16| if id & 0x8000 != 0 { (id & 0x7fff).to_string() } else { pstr(r, id as usize) };
        while let Some(t) = r.get(p..p + 8) {
            let (ty, k) = (le16(t, 0), le16(t, 2) as usize);
            if ty == 0 || rs > 15 {
                break;
            }
            p += 8;
            let tn = if ty & 0x8000 != 0 { super::misc::res_name((ty & 0x7fff) as u32) } else { name(ty) };
            for _ in 0..k {
                let Some(e) = r.get(p..p + 12) else { break };
                p += 12;
                let (o, l) = ((le16(e, 0) as u64) << rs, (le16(e, 2) as u64) << rs);
                if o + l > src.len() {
                    continue;
                }
                let (x, s) = super::misc::res_fix(&tn, section(&src, o, l));
                a.add(Entry::file(format!(".rsrc/{tn}/{}{x}", name(le16(e, 6))), s.len()), Some(s));
            }
        }
    }
    a.done()
}
pub fn is_le(h: &[u8]) -> bool {
    new_header(h).is_some_and(|(_, b)| matches!(&b[..2], b"LE" | b"LX") && b[2..4] == [0, 0] || matches!(&b[..2], b"W3" | b"W4"))
}
pub fn open_le(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 1 << 16)?;
    let (p, b) = new_header(&h).filter(|_| is_le(&h)).ok_or(Error::NotArchive)?;
    match &b[..2] {
        b"W3" => return vxd(src, p as u64),
        b"W4" => {
            // The same library behind the disk compression of Windows 95.
            let (cs, n) = (le16(b, 4) as usize, le16(b, 6) as usize);
            if cs != 8192 || n == 0 || &b[8..10] != b"DS" {
                return data("W4 header");
            }
            let t = src.get(p as u64 + 16, n * 4)?;
            let mut out = vec![0; p];
            for i in 0..n {
                let s = le32(&t, i * 4) as u64;
                let e = if i + 1 < n { le32(&t, i * 4 + 4) as u64 } else { src.len() };
                if e <= s || e - s > cs as u64 {
                    return data("W4 chunk table");
                }
                let d = src.get(s, (e - s) as usize)?;
                if d.len() == cs { out.extend(d) } else { ds(&d, cs, &mut out)? }
            }
            return vxd(Arc::new(out), p as u64);
        }
        _ => {}
    }
    let le = &b[..2] == b"LE";
    let g = |o: usize| le32(b, o) as usize;
    let (np, ps, last, ot, on, pm, dp) = (g(0x14), g(0x28), g(0x2c), g(0x40), g(0x44), g(0x48), g(0x80) as u64);
    if !ps.is_power_of_two() || !(512..=1 << 16).contains(&ps) || on > 1 << 12 || np > 1 << 20 {
        return data("LE header");
    }
    let hp = p as u64;
    let objs = src.get(hp + ot as u64, on * 24)?;
    let es = if le { 4 } else { 8 };
    let map = src.get(hp + pm as u64, np * es)?;
    let mut a = Ranges::new(if le { "LE" } else { "LX" });
    let nt = g(0x58);
    a.props.push(("Name".into(), pstr(&src.upto(hp + nt as u64, 256)?, 0)));
    for (i, t) in objs.chunks_exact(24).enumerate() {
        let (vs, fl, first, n) = (le32(t, 0) as u64, le32(t, 8), le32(t, 12) as usize, le32(t, 16) as usize);
        let mut ext = vec![];
        let mut packed = false;
        for k in 0..n {
            let j = first.wrapping_sub(1).wrapping_add(k);
            let Some(m) = map.get(j.saturating_mul(es)..(j.saturating_mul(es)).saturating_add(es)) else { return data("LE pages") };
            let at = (k * ps) as u64;
            if le {
                let pg = (m[0] as u64) << 16 | (m[1] as u64) << 8 | m[2] as u64;
                if m[3] == 0 && pg > 0 {
                    let l = if pg as usize == np && last > 0 { last.min(ps) } else { ps };
                    ext.push((at, l as u64, Some(dp + (pg - 1) * ps as u64)));
                }
            } else {
                match le16(m, 6) {
                    0 => ext.push((at, le16(m, 4) as u64, Some(dp + ((le32(m, 0) as u64) << last.min(16))))),
                    1 | 5 => packed = true,
                    _ => {}
                }
            }
        }
        // Zero fill beyond the last page with data is left out.
        let size = ext.last().map_or(0, |e| e.0 + e.1).min(vs.max(1));
        let mut e = Entry::file(format!("Object{}{}", i + 1, if fl & 4 != 0 { ".text" } else { ".data" }), size);
        let s: Source = if packed {
            e.method = "Packed pages".into();
            Arc::new(Gone(size, "compressed LX pages"))
        } else {
            Extents::new(&src, ext, size)
        };
        a.add(e, Some(s));
    }
    a.done()
}
/// Library of virtual device drivers (VMM32.VXD).
fn vxd(src: Source, p: u64) -> Result<Box<dyn Archive>> {
    let h = src.get(p, 16)?;
    if &h[..2] != b"W3" {
        return data("VxD library");
    }
    let n = le16(&h, 4) as usize;
    let t = src.get(p + 16, n * 16)?;
    let mut a = Ranges::new("VXDLIB");
    let mut starts: Vec<u64> = t.chunks_exact(16).map(|e| le32(e, 8) as u64).chain([src.len()]).collect();
    starts.sort();
    for e in t.chunks_exact(16) {
        let (o, name) = (le32(e, 8) as u64, clean(text(&e[..8]).trim_end_matches([' ', '\0'])));
        let end = starts.iter().find(|x| **x > o).copied().unwrap_or(o);
        a.add(Entry::file(format!("{name}.vxd"), end - o), Some(section(&src, o, end - o)));
    }
    if a.items.is_empty() {
        return data("VxD library");
    }
    a.done()
}
/// One chunk of DoubleSpace data, least significant bit first.
fn ds(b: &[u8], max: usize, out: &mut Vec<u8>) -> Result<()> {
    let base = out.len();
    let mut p = 0usize;
    let mut bits = |n: usize| -> Result<usize> {
        if p + n > b.len() * 8 {
            return data("W4 chunk");
        }
        let v = (0..n).fold(0, |a, i| a | ((b[(p + i) / 8] >> ((p + i) % 8) & 1) as usize) << i);
        p += n;
        Ok(v)
    };
    while out.len() - base < max {
        let d = match bits(2)? {
            1 => {
                out.push(bits(7)? as u8 | 128);
                continue;
            }
            2 => {
                out.push(bits(7)? as u8);
                continue;
            }
            0 => match bits(6)? {
                0 => return Ok(()),
                d => d,
            },
            _ => {
                if bits(1)? == 0 { bits(8)? + 64 } else { bits(12)? + 320 }
            }
        };
        if d == 4415 {
            continue;
        }
        let mut x = 0;
        while bits(1)? == 0 {
            x += 1;
            if x > 8 {
                return data("W4 chunk");
            }
        }
        let n = (1 << x) + bits(x)? + 1;
        if d > out.len() - base || n > max - (out.len() - base) {
            return data("W4 chunk");
        }
        crate::codec::lz4::repeat(out, d, n);
    }
    Ok(())
}

// --------------------------------------------------------- registry hive

struct Hive {
    b: Vec<u8>,
}
impl Hive {
    /// Contents of an allocated cell.
    fn cell(&self, o: u32) -> Option<&[u8]> {
        let p = 4096 + o as usize;
        let n = le32(self.b.get(p..p + 4)?, 0) as i32;
        let n = n.checked_neg().filter(|n| *n >= 8)? as usize;
        self.b.get(p + 4..p + n)
    }
    fn list(&self, o: u32, out: &mut Vec<u32>, depth: u32) -> Option<()> {
        let c = self.cell(o)?;
        let n = le16(c, 2) as usize;
        let c4 = c.get(4..)?;
        match &c[..2] {
            b"lf" | b"lh" => out.extend(c4.get(..n * 8)?.chunks_exact(8).map(|e| le32(e, 0))),
            b"li" => out.extend(c4.get(..n * 4)?.chunks_exact(4).map(|e| le32(e, 0))),
            b"ri" if depth == 0 => {
                for e in c4.get(..n * 4)?.chunks_exact(4) {
                    self.list(le32(e, 0), out, 1)?;
                }
            }
            _ => return None,
        }
        Some(())
    }
    fn value(&self, o: u32) -> Option<(String, u32, Vec<u8>)> {
        let v = self.cell(o)?;
        if !v.starts_with(b"vk") || v.len() < 20 {
            return None;
        }
        let nl = le16(v, 2) as usize;
        let n = v.get(20..20 + nl)?;
        let name = if nl == 0 { "@".into() } else if le16(v, 16) & 1 != 0 { n.iter().map(|c| *c as char).collect() } else { utf16le(n) };
        let (size, off) = (le32(v, 4), le32(v, 8));
        let d = if size >> 31 == 1 {
            v.get(8..8 + (size & 0x7fff_ffff).min(4) as usize)?.to_vec()
        } else if size == 0 {
            vec![]
        } else {
            let c = self.cell(off)?;
            if size > 16344 && c.starts_with(b"db") {
                let l = self.cell(le32(c, 4))?;
                let mut out = vec![];
                for e in l.get(..le16(c, 2) as usize * 4)?.chunks_exact(4) {
                    let s = self.cell(le32(e, 0))?;
                    out.extend_from_slice(&s[..s.len().min(16344).min(size as usize - out.len())]);
                }
                if out.len() != size as usize {
                    return None;
                }
                out
            } else {
                c.get(..size as usize)?.to_vec()
            }
        };
        Some((name, le32(v, 12), d))
    }
}
/// Registry names can hold any character; the unusual ones become %XX.
fn escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if (c as u32) < 32 || "%/\\:*?\"<>|".contains(c) { o.push_str(&format!("%{:02X}", c as u32)) } else { o.push(c) }
    }
    if o.ends_with(['.', ' ']) {
        let c = o.pop().unwrap_or('.');
        o.push_str(&format!("%{:02X}", c as u32));
    }
    if o.is_empty() { "%00".into() } else { o }
}
pub fn open_hive(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 512)?;
    if &h[..4] != b"regf" || le32(&h, 20) != 1 {
        return Err(Error::NotArchive);
    }
    let size = 4096 + le32(&h, 40) as u64;
    if size > 2 << 30 {
        return data("registry hive");
    }
    let v = Hive { b: src.upto(0, size.min(src.len()) as usize)? };
    let mut a = Ranges::new("Registry");
    a.props.push(("Name".into(), utf16le(&h[48..112]).trim_end_matches('\0').into()));
    if le32(&h, 4) != le32(&h, 8) {
        a.props.push(("Warning".into(), "Not closed cleanly; its .LOG files hold newer changes".into()));
    }
    let mut stack = vec![(le32(&h, 36), String::new(), 0)];
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    const T: [&str; 12] = ["REG_NONE", "REG_SZ", "REG_EXPAND_SZ", "REG_BINARY", "REG_DWORD", "REG_DWORD_BIG_ENDIAN", "REG_LINK", "REG_MULTI_SZ", "REG_RESOURCE_LIST", "REG_FULL_RESOURCE_DESCRIPTOR", "REG_RESOURCE_REQUIREMENTS_LIST", "REG_QWORD"];
    while let Some((o, path, depth)) = stack.pop() {
        let k = v.cell(o).filter(|k| k.starts_with(b"nk") && k.len() >= 76);
        let Some(k) = k else {
            if path.is_empty() {
                return data("registry hive");
            }
            continue;
        };
        if depth > 512 || !seen.insert(o) {
            continue;
        }
        let nl = le16(k, 72) as usize;
        let n = k.get(76..76 + nl).unwrap_or(b"");
        let name: String = if le16(k, 2) & 0x20 != 0 { n.iter().map(|c| *c as char).collect() } else { utf16le(n) };
        let time = Some(le64(k, 4)).filter(|t| *t != 0);
        let here = if depth == 0 { String::new() } else { format!("{path}{}", escape(&name)) };
        if depth > 0 {
            a.add(Entry { mtime: time, ..Entry::dir(&*here) }, None);
        }
        let pre = if here.is_empty() { String::new() } else { format!("{here}/") };
        if let Some(l) = v.cell(le32(k, 40)).filter(|_| le32(k, 36) > 0) {
            for e in l.chunks_exact(4).take(le32(k, 36) as usize) {
                let Some((n, ty, d)) = v.value(le32(e, 0)) else { continue };
                total += d.len();
                if total > 2 << 30 || a.items.len() > 10_000_000 {
                    return data("registry hive");
                }
                let tn = T.get(ty as usize).map_or(format!("[{ty:08X}]"), |s| s.to_string());
                let mut x = Entry::file(format!("{pre}{}.{tn}", escape(&n)), d.len() as u64);
                x.mtime = time;
                a.add(x, Some(Arc::new(d)));
            }
        }
        let mut subs = vec![];
        if le32(k, 20) > 0 {
            v.list(le32(k, 28), &mut subs, 0);
        }
        stack.extend(subs.into_iter().rev().map(|s| (s, pre.clone(), depth + 1)));
    }
    a.done()
}

// ------------------------------------------------- package resource index

pub fn is_pri(h: &[u8]) -> bool {
    h.len() > 32 && (h.starts_with(b"mrm_pri") || h.starts_with(b"mrm_vnxt")) && le16(h, 8) == 0
}
struct Dec {
    refs: Vec<u16>,
    sets: Vec<String>,
    dec: Vec<(usize, usize)>,
}
struct Buf<'a>(&'a [u8]);
impl<'a> Buf<'a> {
    fn take(&mut self, n: usize, w: usize) -> Result<&'a [u8]> {
        let n = n.checked_mul(w).filter(|n| *n <= self.0.len()).ok_or(dat("PRI section"))?;
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
}
pub fn open_pri(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 32)?;
    if !is_pri(&src.upto(0, 40)?) {
        return Err(Error::NotArchive);
    }
    let (total, toc, base, n) = (le32(&h, 12) as u64, le32(&h, 16) as u64, le32(&h, 20) as u64, le16(&h, 24) as usize);
    if total > src.len() || total > 1 << 30 || n > 0x7fff {
        return data("PRI header");
    }
    let t = src.get(toc, n * 32)?;
    let mut secs: Vec<(String, u64, Vec<u8>)> = vec![];
    for e in t.chunks_exact(32) {
        let (o, l) = (base + le32(e, 24) as u64, le32(e, 28) as u64);
        // Each section repeats its header and ends with a marker.
        if l < 40 || o + l > total {
            return data("PRI sections");
        }
        secs.push((text(&e[..16]).trim_end_matches([' ', '\0']).into(), o + 32, src.get(o + 32, l as usize - 40)?));
    }
    let err = || dat("PRI section");
    let mut items: HashMap<usize, Vec<(u64, u64)>> = HashMap::new();
    let mut names: HashMap<usize, (String, Vec<String>)> = HashMap::new();
    let mut decs: HashMap<usize, Dec> = HashMap::new();
    for (i, (ty, at, b)) in secs.iter().enumerate() {
        match ty.as_str() {
            "[mrm_dataitem]" => {
                let mut r = Buf(b);
                let h = r.take(1, 12)?;
                let (f, s) = (le32(h, 0), le16(h, 4) as usize);
                let l = le16(h, 6) as usize | if f & 1 != 0 { (f & 0xff0000) as usize } else { 0 };
                let mut v: Vec<(u64, u64)> = r.take(s, 4)?.chunks_exact(4).map(|e| (le16(e, 0) as u64, le16(e, 2) as u64)).collect();
                v.extend(r.take(l, 8)?.chunks_exact(8).map(|e| (le32(e, 0) as u64, le32(e, 4) as u64)));
                let st = (b.len() - r.0.len()) as u64;
                if v.iter().any(|x| x.0 + x.1 > r.0.len() as u64) {
                    return Err(err());
                }
                items.insert(i, v.into_iter().map(|x| (at + st + x.0, x.1)).collect());
            }
            "[mrm_decn_info]" => drop(decs.insert(i, decisions(b)?)),
            "[mrm_hschema]" | "[mrm_hschemaex]" if !b.is_empty() => drop(names.insert(i, schema(b, ty.ends_with("ex]"))?)),
            _ => {}
        }
    }
    let mut a = Ranges::new("PRI");
    let maps = secs.iter().filter(|s| s.0.starts_with("[mrm_res_map")).count();
    let mut files = String::new();
    for (ty, at, b) in secs.iter() {
        if !ty.starts_with("[mrm_res_map") {
            continue;
        }
        let mut r = Buf(b);
        let h = r.take(1, 32)?;
        let g = |o: usize| le16(h, o) as usize;
        r.take(g(0), 1)?;
        let sch = r.take(g(6), 1)?;
        let (nt, nd, nr, ni, fl) = (g(10), g(12), g(14), g(16), g(18));
        let (nv, li, ll) = (le32(h, 20) as usize, le32(h, 24) as usize, le32(h, 28) as usize);
        let types = r.take(nt, 8)?;
        let (dir, rng, it) = (r.take(nd, 4)?, r.take(nr, 4)?, r.take(ni, 4)?);
        let two = |b: &[u8]| -> Vec<(usize, usize)> { b.chunks_exact(4).map(|e| (le16(e, 0) as usize, le16(e, 2) as usize)).collect() };
        let four = |b: &[u8]| -> Vec<(usize, usize)> { b.chunks_exact(8).map(|e| (le32(e, 0) as usize, le32(e, 4) as usize)).collect() };
        let (mut dir, mut rng, mut it) = (two(dir), two(rng), two(it));
        if ll > 0 {
            let mut x = Buf(r.take(ll, 1)?);
            let h = x.take(1, 12)?;
            let (d, g, i) = (le32(h, 0) as usize, le32(h, 4) as usize, le32(h, 8) as usize);
            dir.extend(four(x.take(d, 8)?));
            rng.extend(four(x.take(g, 8)?));
            it.extend(x.take(i, 8)?.chunks_exact(8).map(|e| (le16(e, 0) as usize, le32(e, 4) as usize)));
        }
        let w = if fl & 1 != 0 { 10 } else { 8 };
        let vals = r.take(nv, w)?;
        let inner = r.take(li, 1)?;
        let inner_at = at + (b.len() - r.0.len() - li) as u64;
        let empty = (String::new(), vec![]);
        // Maps that extend another file name their items by number only.
        let (mn, nm) = if sch.is_empty() { names.get(&g(4)).unwrap_or(&empty) } else { &empty };
        let dec = decs.get(&g(8)).ok_or(err())?;
        let mut budget = it.len() * 2 + 16;
        for (name, re) in dir {
            let (count, first) = if re < rng.len() { rng[re] } else { (1, re - rng.len()) };
            for j in 0..count {
                budget = budget.checked_sub(1).ok_or(err())?;
                let &(d, v0) = it.get(first + j).ok_or(err())?;
                let &(f, k) = dec.dec.get(d).ok_or(err())?;
                for c in 0..k {
                    let v = vals.get((v0 + c).saturating_mul(w)..).and_then(|v| v.get(..w)).ok_or(err())?;
                    let ty = le32(types.get(v[1] as usize * 8 + 4..v[1] as usize * 8 + 8).ok_or(err())?, 0);
                    let (det, d1, d2) = (le16(v, 2) as usize, le16(v, 4) as usize, le16(v, 6) as usize);
                    let (o, mut l) = match v[0] {
                        0 => {
                            let o = d1 | d2 << 16;
                            if o + det > inner.len() {
                                return Err(err());
                            }
                            (inner_at + o as u64, det as u64)
                        }
                        1 if det == 0 => *items.get(&d2).and_then(|x| x.get(d1 | if w == 10 { (le16(v, 8) as usize) << 16 } else { 0 })).ok_or(err())?,
                        _ => continue,
                    };
                    let mut s = section(&src, o, l);
                    if matches!(ty, 1 | 5 | 6) {
                        // References to files are gathered in one list.
                        let b = s.get(0, l.min(1 << 16) as usize)?;
                        let t = if ty == 1 { utf16le(&b) } else { text(&b) };
                        files.push_str(t.trim_end_matches('\0'));
                        files.push_str("\r\n");
                        continue;
                    }
                    let strz = matches!(ty, 0 | 3 | 4);
                    let cw = if ty == 0 { 2 } else { 1 };
                    if strz && l >= cw && s.get(l - cw, cw as usize)?.iter().all(|x| *x == 0) {
                        l -= cw;
                        s = section(&src, o, l);
                    }
                    let mut p = if maps > 1 && !mn.is_empty() { format!("{mn}/") } else { String::new() };
                    p += &nm.get(name + j).cloned().unwrap_or(format!("#{}", name + j));
                    let q = dec.refs.get(f + c).and_then(|r| dec.sets.get(*r as usize)).ok_or(err())?;
                    if !q.is_empty() || k > 1 {
                        p += "/";
                        p += if q.is_empty() { "[Default]" } else { q };
                        p += if strz { ".txt" } else if ty == 2 { ".bin" } else { "" };
                    }
                    a.add(Entry::file(p, l), Some(s));
                    if a.items.len() > 1 << 22 {
                        return Err(err());
                    }
                }
            }
        }
    }
    if !files.is_empty() {
        a.add(Entry::file("[FileList].txt", files.len() as u64), Some(Arc::new(files.into_bytes())));
    }
    a.done()
}
fn decisions(b: &[u8]) -> Result<Dec> {
    let e = || dat("PRI decisions");
    let mut r = Buf(b);
    let h = r.take(1, 12)?;
    let g = |o: usize| le16(h, o) as usize;
    let (dec, sets, qs, bs, refs, lit) = (r.take(g(6), 4)?, r.take(g(4), 4)?, r.take(g(2), 8)?, r.take(g(0), 12)?, r.take(g(8), 2)?, r.take(g(10), 2)?);
    let refs: Vec<u16> = refs.chunks_exact(2).map(|x| le16(x, 0)).collect();
    const P: [&str; 12] = ["", "contrast-", "scale-", "region-", "targetsize-", "layoutdir-", "theme-", "altform-", "dxfl-", "config-", "devicefamily-", "custom-"];
    let mut out = vec![];
    for s in sets.chunks_exact(4) {
        let (f, n) = (le16(s, 0) as usize, le16(s, 2) as usize);
        let mut name = String::new();
        for r in refs.get(f..f + n).ok_or(e())? {
            let q = qs.get(*r as usize * 8..*r as usize * 8 + 8).ok_or(e())?;
            let b = le16(q, 0) as usize * 12;
            let b = bs.get(b..b + 12).ok_or(e())?;
            let kind = le16(b, 2) as usize;
            let at = le32(b, 8) as usize * 2;
            let v = utf16le(lit.get(at..).ok_or(e())?.get(..512.min(lit.len() - at)).ok_or(e())?);
            let v = v.split('\0').next().unwrap_or("");
            if !name.is_empty() {
                name.push('_');
            }
            name += &P.get(kind).map_or(format!("#{kind}-"), |s| s.to_string());
            name += &if kind == 0 { v.to_lowercase() } else { v.to_string() };
        }
        if name.len() > 4096 {
            return Err(e());
        }
        out.push(if name.is_empty() { name } else { clean(&name) });
    }
    let dec = dec.chunks_exact(4).map(|d| (le16(d, 0) as usize, le16(d, 2) as usize)).collect();
    Ok(Dec { refs, sets: out, dec })
}
fn schema(b: &[u8], ex: bool) -> Result<(String, Vec<String>)> {
    let e = || dat("PRI names");
    let mut r = Buf(b);
    let h = r.take(1, if ex { 24 } else { 8 })?;
    r.take(le16(h, 0) as usize, 20)?;
    r.take(le16(h, 2) as usize, 2)?;
    let map = utf16le(r.take(le16(h, 4) as usize, 2)?);
    let map = map.trim_end_matches('\0');
    let used = b.len() - r.0.len();
    r.take(used.next_multiple_of(4) - used, 1)?;
    let ex = ex && h[8..24].starts_with(b"[def_hnamesx]");
    let h = r.take(1, if ex { 28 } else { 24 })?;
    let large = le16(h, 2) & 1 != 0;
    let g = |o: usize| le32(h, o) as usize;
    let (nn, ns, ni, wide, asc) = (g(4), g(8), g(12), g(16), if ex { g(24) } else { 0 });
    let w = if large { 20 } else { 12 };
    let nodes = r.take(nn, w)?;
    r.take(ns, if large { 16 } else { 8 })?;
    let iw = if large { 4 } else { 2 };
    let idx = r.take(ni, iw)?;
    let wp = r.take(wide, 2)?;
    // Older files keep the byte names at the end without a count.
    let ap = if asc > 0 { r.take(asc, 1)? } else { r.0 };
    let mut out = Vec::with_capacity(ni);
    let mut total = 0;
    for i in idx.chunks_exact(iw) {
        let mut n = if large { le32(i, 0) as usize } else { le16(i, 0) as usize };
        let mut parts = vec![];
        while n != 0 {
            let d = nodes.get(n.saturating_mul(w)..n.saturating_mul(w).saturating_add(w)).ok_or(e())?;
            let (parent, len, fl, mut off, low);
            if large {
                (parent, len, fl, low) = (le32(d, 0) as usize, d[8] as usize, d[9], le16(d, 12) as usize);
                off = (fl as usize & 15) << 8 | d[10] as usize;
            } else {
                (parent, len, fl, low) = (le16(d, 0) as usize, d[6] as usize, d[7], le16(d, 8) as usize);
                off = fl as usize & 15 | (fl as usize >> 6 & 1) << 4 | (fl as usize >> 7) << 5;
            }
            off = off << 16 | low;
            let s = if fl & 0x20 != 0 { text(ap.get(off..off + len).ok_or(e())?) } else { utf16le(wp.get(off * 2..(off + len) * 2).ok_or(e())?) };
            total += s.len() + 1;
            parts.push(clean(&s));
            n = parent;
            if parts.len() > 256 || total > 1 << 28 {
                return Err(e());
            }
        }
        parts.reverse();
        out.push(parts.join("/"));
    }
    Ok((if map.is_empty() { String::new() } else { clean(map) }, out))
}

// ------------------------------------------------------ component store

/// Files of the Windows component store. DCS holds LZMS blocks; the others
/// are binary deltas, for which there is no decoder here.
pub fn open_sxs(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 12)?;
    if &h[..2] != b"DC" || h[3] != 1 {
        return Err(Error::NotArchive);
    }
    if h[2] != b'S' {
        return unsup(format!("DC{}01, a Windows binary delta", h[2] as char));
    }
    let (n, size) = (le32(&h, 4) as usize, le32(&h, 8) as u64);
    let mut bl = vec![];
    let (mut p, mut at) = (12u64, 0u64);
    for _ in 0..n {
        let b = src.get(p, 8)?;
        let (k, u) = (le32(&b, 0) as u64, le32(&b, 4) as u64);
        if k <= 4 || u == 0 || u > 1 << 26 || at + u > size {
            return data("DCS blocks");
        }
        bl.push((p + 8, k - 4, at, u));
        at += u;
        p += k + 4;
    }
    if at != size {
        return data("DCS blocks");
    }
    let stem = o.name.rsplit_once('.').filter(|x| matches!(&*x.1.to_ascii_lowercase(), "sxs" | "dcs")).map_or(&*o.name, |x| x.0);
    let e = Entry::file(if stem.is_empty() { "data" } else { stem }, size);
    Ok(Box::new(super::single::mk(
        "SxS",
        src,
        e,
        "LZMS",
        Box::new(move |s| {
            let (s, bl) = (s.clone(), bl.clone());
            let mut it = bl.into_iter();
            Ok(Box::new(Chunks {
                f: Box::new(move || {
                    let Some((o, k, _, u)) = it.next() else { return Ok(None) };
                    let b = s.get(o, k as usize)?;
                    Ok(Some(if k == u { b } else { lzms(&b, u as usize)? }))
                }),
                cur: std::io::Cursor::new(vec![]),
            }))
        }),
    )))
}
/// A reader over pieces made on demand.
pub struct Chunks {
    #[allow(clippy::type_complexity)]
    pub f: Box<dyn FnMut() -> Result<Option<Vec<u8>>> + Send>,
    pub cur: std::io::Cursor<Vec<u8>>,
}
impl Read for Chunks {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let n = self.cur.read(b)?;
            if n > 0 || b.is_empty() {
                return Ok(n);
            }
            match (self.f)()? {
                Some(v) => self.cur = std::io::Cursor::new(v),
                None => return Ok(0),
            }
        }
    }
}
