//! Smaller containers of the original program: LVM, Android's logical and
//! verified partitions, terse executables, object files, Flash and UEFI.
use crate::arc::*;
use crate::codec::{deflate::Inflate, lzh::Lzh, lzma_dec::LzmaDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::collections::HashMap;
use std::io::{self, Read};
use std::sync::Arc;

fn bad_(s: &str) -> Error {
    Error::Data(s.into())
}

// ------------------------------------------------------------------ LVM

#[derive(Debug)]
enum Val {
    Num(u64),
    Str(String),
    List(Vec<Val>),
    Map(Vec<(String, Val)>),
}
impl Val {
    fn get(&self, k: &str) -> Option<&Val> {
        let Val::Map(m) = self else { return None };
        m.iter().find(|x| x.0 == k).map(|x| &x.1)
    }
    fn num(&self, k: &str) -> Result<u64> {
        if let Some(Val::Num(n)) = self.get(k) { Ok(*n) } else { data("LVM metadata") }
    }
    fn str(&self, k: &str) -> &str {
        if let Some(Val::Str(s)) = self.get(k) { s } else { "" }
    }
    fn map(&self) -> &[(String, Val)] {
        if let Val::Map(m) = self { m } else { &[] }
    }
}
/// The text format LVM keeps its metadata in.
struct Cfg<'a>(&'a [u8], usize);
impl Cfg<'_> {
    fn ws(&mut self) -> u8 {
        while let Some(&c) = self.0.get(self.1) {
            if c == b'#' {
                while self.0.get(self.1).map_or(false, |c| *c != b'\n') {
                    self.1 += 1;
                }
            } else if c.is_ascii_whitespace() {
                self.1 += 1;
            } else {
                return c;
            }
        }
        0
    }
    fn word(&mut self, f: impl Fn(u8) -> bool) -> String {
        let s = self.1;
        while self.0.get(self.1).map_or(false, |c| f(*c)) {
            self.1 += 1;
        }
        text(&self.0[s..self.1])
    }
    fn val(&mut self) -> Option<Val> {
        match self.ws() {
            b'"' => {
                self.1 += 1;
                let s = self.word(|c| c != b'"');
                self.1 += 1;
                Some(Val::Str(s))
            }
            b'[' => {
                self.1 += 1;
                let mut v = vec![];
                loop {
                    match self.ws() {
                        b']' => {
                            self.1 += 1;
                            return Some(Val::List(v));
                        }
                        b',' => self.1 += 1,
                        0 | b'[' => return None,
                        _ => v.push(self.val()?),
                    }
                }
            }
            _ => self.word(|c| c.is_ascii_digit()).parse().ok().map(Val::Num),
        }
    }
    fn map(&mut self, depth: u32) -> Option<Val> {
        let mut m = vec![];
        loop {
            match self.ws() {
                0 | b'}' => return Some(Val::Map(m)),
                _ => {}
            }
            let k = self.word(|c| !c.is_ascii_whitespace() && !b"={}#".contains(&c));
            if k.is_empty() || depth > 10 {
                return None;
            }
            let v = match self.ws() {
                b'{' => {
                    self.1 += 1;
                    let v = self.map(depth + 1)?;
                    if self.ws() != b'}' {
                        return None;
                    }
                    self.1 += 1;
                    v
                }
                b'=' => {
                    self.1 += 1;
                    self.val()?
                }
                _ => return None,
            };
            m.push((k, v));
        }
    }
}
pub fn is_lvm(h: &[u8]) -> bool {
    (0..4).any(|i| h.get(i * 512..i * 512 + 8) == Some(b"LABELONE"))
}
pub fn open_lvm(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 2048)?;
    let b = h.chunks_exact(512).find(|b| b.starts_with(b"LABELONE")).ok_or(Error::NotArchive)?;
    let crc = |b: &[u8]| {
        // CRC-32 without the usual inversions.
        let mut c = crc32fast::Hasher::new_with_initial(!0xf597a6cfu32);
        c.update(b);
        !c.finalize()
    };
    if !same(crc(&b[20..]), le32(b, 16)) || &b[24..32] != b"LVM2 001" {
        return data("LVM label");
    }
    let mut p = le32(b, 20) as usize;
    if p > 400 {
        return data("LVM label");
    }
    let id = text(&b[p..p + 32]);
    p += 40;
    let mut area = |b: &[u8]| -> Vec<(u64, u64)> {
        let mut v = vec![];
        while p + 16 <= 512 {
            let x = (le64(b, p), le64(b, p + 8));
            p += 16;
            if x == (0, 0) {
                break;
            }
            v.push(x);
        }
        v
    };
    let (_, metas) = (area(b), area(b));
    let mut found = None;
    for (off, size) in metas {
        let Ok(m) = src.get(off, 512) else { continue };
        if &m[4..20] != b" LVM2 x[5A%r0N*>" || !same(crc(&m[4..]), le32(&m, 0)) {
            continue;
        }
        let (o, n, c) = (le64(&m, 40), le64(&m, 48), le32(&m, 56));
        if n == 0 || n > 1 << 24 || o >= size || size < 1024 {
            continue;
        }
        // The text can wrap around in its ring buffer.
        let first = n.min(size - o);
        let mut t = src.get(off + o, first as usize)?;
        t.extend(src.get(off + 512, (n - first) as usize)?);
        if same(crc(&t), c) {
            found = Some(t);
            break;
        }
    }
    let t = found.ok_or(bad_("LVM metadata"))?;
    let root = Cfg(cstr(&t), 0).map(0).ok_or(bad_("LVM metadata"))?;
    let (vn, vg) = root.map().iter().find(|x| matches!(x.1, Val::Map(_))).ok_or(bad_("LVM metadata"))?;
    let es = vg.num("extent_size")?.checked_mul(512).filter(|e| *e > 0 && *e < 1 << 50).ok_or(bad_("LVM metadata"))?;
    let mut a = Ranges::new("LVM");
    a.props = vec![("Name".into(), vn.clone()), ("ID".into(), vg.str("id").into()), ("Cluster Size".into(), es.to_string())];
    // Only this disk is at hand; others of the group are not.
    let pvs = vg.get("physical_volumes").map_or(&[][..], |p| p.map());
    let me = pvs.iter().find(|p| p.1.str("id").replace('-', "") == id).or(pvs.first().filter(|_| pvs.len() == 1)).ok_or(bad_("LVM metadata"))?;
    let start = me.1.num("pe_start")?.checked_mul(512).ok_or(bad_("LVM metadata"))?;
    let abs = |e: u64| e.checked_mul(es).and_then(|x| x.checked_add(start)).ok_or(bad_("LVM metadata"));
    for (n, lv) in vg.get("logical_volumes").map_or(&[][..], |p| p.map()) {
        let mut size = 0;
        let mut ext = vec![];
        let mut whole = true;
        for (_, s) in lv.map().iter().filter(|x| x.0.starts_with("segment") && matches!(x.1, Val::Map(_))) {
            let at = s.num("start_extent")?.checked_mul(es).ok_or(bad_("LVM metadata"))?;
            let len = s.num("extent_count")?.checked_mul(es).ok_or(bad_("LVM metadata"))?;
            size = size.max(at.checked_add(len).ok_or(bad_("LVM metadata"))?);
            let st = match s.get("stripes") {
                Some(Val::List(l)) if s.str("type") == "striped" => l,
                _ => {
                    whole = false;
                    continue;
                }
            };
            let st: Vec<_> = st.chunks_exact(2).filter_map(|c| if let (Val::Str(p), Val::Num(e)) = (&c[0], &c[1]) { Some((p, *e)) } else { None }).collect();
            if st.is_empty() || st.iter().any(|x| *x.0 != me.0) {
                whole = false;
            } else if st.len() == 1 {
                ext.push((at, len, Some(abs(st[0].1)?)));
            } else {
                let ss = s.num("stripe_size")?.checked_mul(512).filter(|x| *x > 0).ok_or(bad_("LVM metadata"))?;
                let k = st.len() as u64;
                if len / ss > 1 << 24 {
                    return unsup("LVM stripes");
                }
                for i in 0..len.div_ceil(ss) {
                    ext.push((at + i * ss, ss.min(len - i * ss), Some(abs(st[(i % k) as usize].1)? + i / k * ss)));
                }
            }
        }
        let mut e = Entry::file(format!("{n}.img"), size);
        let s = if whole {
            let s = Extents::new(&src, ext, size);
            e.path = format!("{n}.{}", super::disk::sniff(&s));
            s
        } else {
            e.method = "?".into();
            e.comment = "Uses other disks or an unsupported layout".into();
            Arc::new(Missing(size))
        };
        a.add(e, Some(s));
    }
    if a.items.len() == 1 {
        a.main = Some(0);
    }
    a.add(Entry::file(format!("{vn}.cfg"), cstr(&t).len() as u64), Some(Arc::new(cstr(&t).to_vec())));
    a.done()
}
struct Missing(u64);
impl ReadAt for Missing {
    fn read_at(&self, _: u64, _: &mut [u8]) -> io::Result<usize> {
        Err(Error::Unsupported("LVM volume that needs other disks".into()).into())
    }
    fn len(&self) -> u64 {
        self.0
    }
}

// -------------------------------------------------------------- Android

/// `super` partition with dynamic partitions.
pub fn open_lp(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use sha2::{Digest, Sha256};
    let g = src.get(4096, 0x34)?;
    if le32(&g, 0) != 0x616c4467 {
        return Err(Error::NotArchive);
    }
    let (max, slots) = (le32(&g, 40) as u64, le32(&g, 44) as u64);
    if max == 0 || max > 1 << 26 || slots == 0 || slots > 64 {
        return data("LP geometry");
    }
    // Slot 0 first, then its backup and the other slots.
    let base = 4096 + 2 * 4096;
    let mut ok = None;
    for i in (0..slots).flat_map(|s| [s, s + slots]) {
        let Ok(mut h) = src.get(base + i * max, 256) else { break };
        let hs = le32(&h, 8) as usize;
        if le32(&h, 0) != 0x414c5030 || !matches!(hs, 128 | 256) {
            continue;
        }
        h.truncate(hs);
        let sum = h[12..44].to_vec();
        h[12..44].fill(0);
        let ts = le32(&h, 44) as u64;
        if ts > max || (Sha256::digest(&h)[..] != sum[..] && !cfg!(r7z_fuzz)) {
            continue;
        }
        let t = src.get(base + i * max + hs as u64, ts as usize)?;
        if Sha256::digest(&t)[..] == h[48..80] || cfg!(r7z_fuzz) {
            ok = Some((h, t));
            break;
        }
    }
    let (h, t) = ok.ok_or(bad_("LP metadata"))?;
    let table = |o: usize, es: usize| -> Result<Vec<&[u8]>> {
        let (a, n, s) = (le32(&h, o) as usize, le32(&h, o + 4) as usize, le32(&h, o + 8) as usize);
        let b = t.get(a..a.saturating_add(n.saturating_mul(s))).filter(|_| s == es).ok_or(bad_("LP metadata"))?;
        Ok(b.chunks_exact(es).collect())
    };
    let (parts, exts) = (table(80, 52)?, table(92, 24)?);
    let mut a = Ranges::new("LP");
    a.props = vec![("Version".into(), format!("{}.{}", le16(&h, 4), le16(&h, 6))), ("Cluster Size".into(), le32(&g, 48).to_string())];
    for p in parts {
        let (first, n) = (le32(p, 40) as usize, le32(p, 44) as usize);
        let mut at = 0u64;
        let mut v = vec![];
        for e in exts.get(first..first.saturating_add(n)).ok_or(bad_("LP metadata"))? {
            let (len, ty, to, dev) = (le64(e, 0), le32(e, 8), le64(e, 12), le32(e, 20));
            if len > 1 << 48 || to > 1 << 48 {
                return data("LP metadata");
            }
            if ty > 1 || ty == 0 && dev != 0 {
                return unsup("LP extent on another device");
            }
            v.push((at, len * 512, (ty == 0).then_some(to * 512)));
            at += len * 512;
        }
        let s = Extents::new(&src, v, at);
        let nm = text(cstr(&p[..36]));
        if n == 0 {
            continue;
        }
        a.add(Entry::file(format!("{nm}.{}", super::disk::sniff(&s)), at), Some(s));
    }
    if a.items.len() == 1 {
        a.main = Some(0);
    }
    a.done()
}
/// Verified boot footer: the original image is what comes before it.
pub fn open_avb(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let f = src.get(src.len().checked_sub(64).ok_or(Error::NotArchive)?, 64)?;
    if &f[..4] != b"AVBf" || be32(&f, 4) != 1 {
        return Err(Error::NotArchive);
    }
    let (size, vo, vs) = (be64(&f, 12), be64(&f, 20), be64(&f, 28));
    if size > src.len() || !(256..=1 << 20).contains(&vs) {
        return data("AVB footer");
    }
    let v = src.get(vo, vs as usize)?;
    if &v[..4] != b"AVB0" {
        return data("AVB header");
    }
    let mut a = Ranges::new("AVB");
    a.props = vec![("Creator Application".into(), text(cstr(&v[128..176])))];
    let mut name = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0).to_string();
    // The hash tree descriptor knows the partition's name.
    let d = (256 + be64(&v, 12)).saturating_add(be64(&v, 96)) as usize;
    let mut d = v.get(d..d.saturating_add(be64(&v, 104) as usize)).unwrap_or(b"");
    while d.len() >= 16 {
        let (tag, n) = (be64(d, 0), be64(d, 8) as usize);
        let Some(b) = d.get(16..n.saturating_add(16)) else { break };
        let at = match tag {
            1 if n >= 164 => Some((be32(b, 88) as usize, 164)),
            2 if n >= 116 => Some((be32(b, 40) as usize, 116)),
            _ => None,
        };
        if let Some(x) = at.and_then(|(l, p)| b.get(p..p + l)) {
            name = text(x).replace(['/', '\\'], "_");
        }
        d = &d[16 + n..];
    }
    let s = section(&src, 0, size);
    a.add(Entry::file(format!("{name}.{}", super::disk::sniff(&s)), size), Some(s));
    a.main = Some(0);
    a.done()
}

// ---------------------------------------------------------- executables

fn sections(a: &mut Ranges, src: &Source, t: &[u8], delta: i64, names: &[u8], exec: bool) -> Result<()> {
    for s in t.chunks_exact(40) {
        let (vs, ps, pa) = (le32(s, 8) as u64, le32(s, 16) as u64, le32(s, 20) as i64 + delta);
        let mut n = text(cstr(&s[..8]));
        if let Some(k) = n.strip_prefix('/').and_then(|k| k.parse::<usize>().ok()) {
            if let Some(b) = names.get(k..) {
                n = text(cstr(b));
            }
        }
        let size = if exec && vs > 0 && vs < ps { vs } else { ps };
        if pa < 0 || pa as u64 + ps > src.len() {
            return data("section table");
        }
        let size = if le32(s, 36) & 0x80 != 0 && pa == 0 { 0 } else { size };
        a.add(Entry::file(n, size), Some(section(src, pa as u64, size)));
    }
    Ok(())
}
pub fn is_te(h: &[u8]) -> bool {
    h.len() > 40 && h.starts_with(b"VZ") && (1..=32).contains(&h[4]) && (1..=20).contains(&h[5]) && le16(h, 6) >= 40
}
pub fn open_te(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 40)?;
    if !is_te(&src.upto(0, 48)?) {
        return Err(Error::NotArchive);
    }
    let mut a = Ranges::new("TE");
    a.props.push(("CPU".into(), format!("{:X}", le16(&h, 2))));
    let t = src.get(40, h[4] as usize * 40)?;
    sections(&mut a, &src, &t, 40 - le16(&h, 6) as i64, b"", true)?;
    a.done()
}
pub fn open_coff(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut h = src.get(0, 20)?;
    let mut hs = 20;
    let mut big = 0;
    if le32(&h, 0) == 0xffff0000 && le16(&h, 4) >= 2 {
        // Object files with more than 65535 sections.
        h = src.get(0, 56)?;
        big = le32(&h, 44) as usize;
        hs = 56;
    }
    let cpu = le16(&h, if big > 0 { 6 } else { 0 });
    if !matches!(cpu, 0x14c | 0x8664 | 0x1c0 | 0x1c2 | 0x1c4 | 0xaa64 | 0xa641 | 0x200 | 0x5032 | 0x5064 | 0xebc) {
        return Err(Error::NotArchive);
    }
    let (n, sy, ns, os, ss) = if big > 0 { (big, le32(&h, 48), le32(&h, 52), 0, 20) } else { (le16(&h, 2) as usize, le32(&h, 8), le32(&h, 12), le16(&h, 16), 18) };
    if n == 0 || n > 1 << 20 {
        return Err(Error::NotArchive);
    }
    let t = src.get(hs + os as u64, n * 40)?;
    let mut a = Ranges::new("COFF");
    a.props.push(("CPU".into(), format!("{cpu:X}")));
    let mut names = vec![];
    let mut syms = ns as u64 * ss;
    if sy != 0 {
        let at = sy as u64 + syms;
        let l = src.upto(at, 4)?;
        names = src.upto(at, if l.len() == 4 { le32(&l, 0).min(1 << 26) as usize } else { 0 })?;
        syms += names.len() as u64;
    }
    sections(&mut a, &src, &t, 0, &names, false)?;
    if sy != 0 && sy as u64 + syms <= src.len() {
        a.add(Entry::file("COFF_SYMBOLS", syms), Some(section(&src, sy as u64, syms)));
    }
    a.done()
}

// ---------------------------------------------------------------- Flash

pub fn open_swfc(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 17)?;
    if h.len() < 17 || !matches!(h[0], b'C' | b'Z') || &h[1..3] != b"WS" || h[3] >= 64 {
        return Err(Error::NotArchive);
    }
    let size = le32(&h, 4);
    if !(9..1 << 29).contains(&size) {
        return data("SWF header");
    }
    let mut head = h[..8].to_vec();
    head[0] = b'F';
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let mut e = Entry::file(format!("{}~.swf", if stem.is_empty() { "movie" } else { stem }), size as u64);
    let z = h[0] == b'C';
    e.packed = Some(src.len());
    e.method = if z { "zlib" } else { "LZMA" }.into();
    let body = size as u64 - 8;
    let open = move |s: &Source| -> Result<Rd> {
        let d: Rd = if z {
            Box::new(Inflate::new(ByteIn::new(Box::new(s.reader(10, s.len()))), false))
        } else {
            Box::new(LzmaDecoder::new(ByteIn::new(Box::new(s.reader(17, s.len()))), &h[12..17], Some(body))?)
        };
        Ok(Box::new(io::Cursor::new(head.clone()).chain(Exact { r: d, left: body })))
    };
    Ok(Box::new(super::single::mk("SWFc", src, e, if z { "zlib" } else { "LZMA" }, Box::new(open))))
}
const TAGS: [&str; 92] = [
    "End", "ShowFrame", "DefineShape", "", "PlaceObject", "RemoveObject", "DefineBits", "DefineButton", "JPEGTables", "SetBackgroundColor", "DefineFont", "DefineText", "DoAction", "DefineFontInfo", "DefineSound", "StartSound", "", "DefineButtonSound",
    "SoundStreamHead", "SoundStreamBlock", "DefineBitsLossless", "DefineBitsJPEG2", "DefineShape2", "DefineButtonCxform", "Protect", "", "PlaceObject2", "", "RemoveObject2", "", "", "", "DefineShape3", "DefineText2", "DefineButton2", "DefineBitsJPEG3",
    "DefineBitsLossless2", "DefineEditText", "", "DefineSprite", "", "41", "", "FrameLabel", "", "SoundStreamHead2", "DefineMorphShape", "", "DefineFont2", "", "", "", "", "", "", "", "ExportAssets", "ImportAssets", "EnableDebugger", "DoInitAction",
    "DefineVideoStream", "VideoFrame", "DefineFontInfo2", "", "EnableDebugger2", "ScriptLimits", "SetTabIndex", "", "", "FileAttributes", "PlaceObject3", "ImportAssets2", "", "DefineFontAlignZones", "CSMTextSettings", "DefineFont3", "SymbolClass", "Metadata",
    "DefineScalingGrid", "", "", "", "DoABC", "DefineShape4", "DefineMorphShape2", "", "DefineSceneAndFrameLabelData", "DefineBinaryData", "DefineFontName", "StartSound2", "DefineBitsJPEG4", "DefineFont4",
];
pub fn open_swf(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 9)?;
    if &h[..3] != b"FWS" || h[3] >= 64 {
        return Err(Error::NotArchive);
    }
    let size = (le32(&h, 4) as u64).min(src.len());
    let mut p = 8 + (5 + 4 * (h[8] >> 3) as u64).div_ceil(8) + 4;
    let mut a = Ranges::new("SWF");
    let mut b = ByteIn::new(Box::new(src.reader(p, size)));
    loop {
        let mut t = [0; 6];
        b.read_exact(&mut t[..2])?;
        p += 2;
        let v = le16(&t, 0);
        let mut n = (v & 63) as u64;
        if n == 63 {
            b.read_exact(&mut t[2..])?;
            p += 4;
            n = le32(&t, 2) as u64;
        }
        if v >> 6 == 0 {
            break;
        }
        if p + n > size || a.items.len() > 1 << 23 {
            return data("SWF tag");
        }
        let mut e = Entry::file(format!("{}.{}", a.items.len(), v >> 6), n);
        e.comment = TAGS.get(v as usize >> 6).unwrap_or(&"").to_string();
        a.add(e, Some(section(&src, p, n)));
        b.skip(n)?;
        p += n;
    }
    a.done()
}
pub fn open_flv(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 13)?;
    if &h[..4] != b"FLV\x01" || h[4] & 0xfa != 0 || be32(&h, 5) != 9 || be32(&h, 9) != 0 {
        return Err(Error::NotArchive);
    }
    // Per stream: codec byte and the extents of its tags.
    type Ext = Vec<(u64, u64, Option<u64>)>;
    let mut st: [Option<(u8, bool, Ext, u64)>; 2] = [None, None];
    let mut b = ByteIn::new(Box::new(src.reader(13, src.len())));
    let mut p = 13u64;
    loop {
        let t = b.peek(12)?;
        if t.len() < 12 {
            break;
        }
        let n = (be32(t, 0) & 0xffffff) as u64;
        let (ty, c) = (t[0], t[11]);
        if n == 0 || !matches!(ty, 8 | 9 | 18) || p + n + 15 > src.len() {
            break;
        }
        if ty != 18 {
            let c = if ty == 8 { c >> 4 } else { c & 15 };
            let s = st[ty as usize - 8].get_or_insert((c, true, vec![], 0));
            s.1 &= s.0 == c;
            if s.2.len() > 1 << 23 {
                return data("FLV tags");
            }
            s.2.push((0, n + 15, Some(p)));
        }
        b.skip(n + 15)?;
        p += n + 15;
    }
    let raw = st.iter().flatten().count() == 1 && st.iter().flatten().all(|s| s.1);
    const A: [&str; 16] = ["pcm", "adpcm", "mp3", "pcm_le", "nellymoser16", "nellymoser8", "nellymoser", "g711a", "g711m", "audio9", "aac", "speex", "audio12", "audio13", "mp3", "audio15"];
    const V: [&str; 16] = ["video0", "jpeg", "h263", "screen", "vp6", "vp6alpha", "screen2", "avc", "video8", "video9", "video10", "video11", "video12", "video13", "video14", "video15"];
    let mut a = Ranges::new("FLV");
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    let stem = if stem.is_empty() { String::new() } else { format!("{stem}.") };
    for (i, s) in st.into_iter().enumerate() {
        let Some((c, _, mut x, _)) = s else { continue };
        let name = if i == 0 { A } else { V }[c as usize];
        let mut at = 0;
        for e in &mut x {
            if raw {
                (e.1, e.2) = (e.1 - 16, e.2.map(|p| p + 12));
            }
            e.0 = at;
            at += e.1;
        }
        let mut s = Extents::new(&src, x, at);
        let mut e = Entry::file(format!("{stem}{name}"), at);
        if !raw {
            let mut f = h.clone();
            f[4] = if i == 0 { 4 } else { 1 };
            s = Concat::new(vec![Arc::new(f), s]);
            e = Entry::file(format!("{stem}{}.flv", if i == 0 { "audio" } else { "video" }), s.len());
        }
        e.comment = name.into();
        a.add(e, Some(s));
    }
    if a.items.is_empty() {
        return Err(Error::NotArchive);
    }
    a.done()
}

// ----------------------------------------------------------------- UEFI

const FFS: [[u8; 16]; 3] = [
    [0xd9, 0x54, 0x93, 0x7a, 0x68, 0x04, 0x4a, 0x44, 0x81, 0xce, 0x0b, 0xf6, 0x17, 0xd8, 0x90, 0xdf],
    [0x78, 0xe5, 0x8c, 0x8c, 0x3d, 0x8a, 0x1c, 0x4f, 0x99, 0x35, 0x89, 0x61, 0x85, 0xc3, 0x2d, 0xd3],
    [0xad, 0xee, 0xad, 0x04, 0xff, 0x61, 0x31, 0x4d, 0xb6, 0xba, 0x64, 0xf8, 0xbf, 0x90, 0x1f, 0x5a],
];
const LZMA_GUID: [u8; 16] = [0x98, 0x58, 0x4e, 0xee, 0x14, 0x39, 0x59, 0x42, 0x9d, 0x6e, 0xdc, 0x7b, 0xd7, 0x94, 0x03, 0xcf];
const CRC_GUID: [u8; 16] = [0xb0, 0xcd, 0x1b, 0xfc, 0x31, 0x7d, 0xaa, 0x49, 0x93, 0x6a, 0xa4, 0x60, 0x0d, 0x9d, 0xd0, 0x83];
/// Well known names by the start of their GUID.
const NAMES: [(u32, &str); 13] = [
    (0xfc1bcdb0, "CRC"), (0x1ba0062e, "VolumeTopFile"), (0x7e374e25, "ACPI"), (0x161be597, "ACPI2"), (0x77ad7fdb, "Main"), (0xf5cf71ab, "Intel32"), (0x7a534591, "Intel64"), (0x367ae684, "Intel32c"), (0x24400798, "Intel64c"), (0x283fa2ee, "MacVolume"),
    (0x98b8d59b, "MacUpdate.txt"), (0xc3e36d09, "MacName"), (0x4a538818, "Insyde"),
];
pub fn is_fv(h: &[u8]) -> bool {
    h.len() > 56 && &h[40..44] == b"_FVH" && FFS.iter().any(|g| h[16..32] == *g)
}
const CAPSULES: [[u8; 16]; 3] = [
    [0xbd, 0x86, 0x66, 0x3b, 0x76, 0x0d, 0x30, 0x40, 0xb7, 0x0e, 0xb5, 0x51, 0x9e, 0x2f, 0xc5, 0xa0],
    [0x8b, 0xa6, 0x3c, 0x4a, 0x23, 0x77, 0xfb, 0x48, 0x80, 0x3d, 0x57, 0x8c, 0xc1, 0xfe, 0xc4, 0x4d],
    [0xb9, 0x82, 0x91, 0x53, 0xb5, 0xab, 0x91, 0x43, 0xb6, 0x9a, 0xe3, 0xa9, 0x43, 0xf7, 0x2f, 0xcc],
];
pub fn is_capsule(h: &[u8]) -> bool {
    CAPSULES.iter().any(|g| h.starts_with(g))
}
type Buf = Arc<Vec<u8>>;
#[derive(Clone)]
struct Node {
    name: String,
    info: String,
    parent: Option<usize>,
    dir: bool,
    method: &'static str,
    data: (Buf, usize, usize),
    index: Option<usize>,
    kids: usize,
    subs: bool,
    unique: bool,
    keep: bool,
}
struct Uefi {
    v: Vec<Node>,
    total: usize,
}
type Ctx = (Option<usize>, &'static str, u32);
impl Uefi {
    fn new_buf(&mut self, v: Vec<u8>) -> Result<Buf> {
        self.total += v.len();
        if self.total > 1 << 29 || self.v.len() > 1 << 18 {
            return data("UEFI image");
        }
        Ok(Arc::new(v))
    }
    fn node(&self, name: &str, c: Ctx, b: &Buf, at: usize, n: usize) -> Node {
        Node { name: name.into(), info: String::new(), parent: c.0, dir: false, method: c.1, data: (b.clone(), at, n), index: None, kids: 0, subs: false, unique: false, keep: true }
    }
    fn dir(&mut self, mut n: Node) -> usize {
        if let Some(p) = n.parent {
            self.v[p].subs = true;
        }
        n.dir = true;
        self.v.push(n);
        self.v.len() - 1
    }
    fn file(&mut self, mut n: Node) {
        n.index = Some(match n.parent {
            Some(p) => {
                self.v[p].kids += 1;
                self.v[p].kids - 1
            }
            None => self.v.len(),
        });
        self.v.push(n);
    }
    fn note(&mut self, p: Option<usize>, s: &str) {
        if let Some(p) = p {
            let i = &mut self.v[p].info;
            if !i.is_empty() {
                i.push(' ');
            }
            i.push_str(s);
        }
    }
    fn lzma(&mut self, b: &[u8]) -> Result<Buf> {
        let n = if b.len() > 13 { le64(b, 5) } else { !0 };
        if n > 1 << 30 {
            return data("UEFI LZMA");
        }
        let mut v = vec![];
        LzmaDecoder::new(ByteIn::new(Box::new(io::Cursor::new(b[13..].to_vec()))), b, Some(n))?.read_to_end(&mut v)?;
        self.new_buf(v)
    }
    fn sections(&mut self, b: &Buf, at: usize, size: usize, c: Ctx) -> Result<()> {
        if c.2 > 64 {
            return data("UEFI nesting");
        }
        let (parent, method, lvl) = (c.0, c.1, c.2 + 1);
        let mut p = 0usize;
        loop {
            p = p.next_multiple_of(4);
            if p >= size {
                return Ok(());
            }
            let s = b.get(at + p..at + size).ok_or(bad_("UEFI section"))?;
            if s.len() < 4 {
                return data("UEFI section");
            }
            let mut hd = 4;
            let mut n = (le32(s, 0) & 0xffffff) as usize;
            if n == 0xffffff && s.len() >= 8 {
                n = le32(s, 4) as usize;
                hd = 8;
            }
            if n < hd || n > s.len() {
                return Err(bad_("UEFI section"));
            }
            let (ty, s, o) = (s[3], &s[hd..n], at + p + hd);
            let len = s.len();
            p += n;
            match ty {
                1 => {
                    if len < 5 {
                        return data("UEFI section");
                    }
                    let (un, z) = (le32(s, 0) as usize, &s[5..]);
                    match s[4] {
                        0 => self.sections(b, o + 5, len - 5, (parent, method, lvl))?,
                        1 => {
                            if z.len() < 9 || le32(z, 4) as usize != un || un > 1 << 29 || le32(z, 0) as usize > z.len() - 8 {
                                return data("UEFI compression");
                            }
                            let body = z[8..8 + le32(z, 0) as usize].to_vec();
                            // The later format has a larger dictionary.
                            let mut out = None;
                            for bits in [19, 14] {
                                let mut v = vec![];
                                if Lzh::new(Box::new(io::Cursor::new(body.clone())), bits, un as u64).read_to_end(&mut v).is_ok() && v.len() == un {
                                    out = Some(v);
                                    break;
                                }
                            }
                            let x = self.new_buf(out.ok_or(bad_("UEFI compression"))?)?;
                            self.sections(&x, 0, un, (parent, "LZH", lvl))?
                        }
                        2 => {
                            let k = if z.starts_with(&[0x5d, 0, 0, 0x80, 0]) { 0 } else { 4 };
                            let x = self.lzma(z.get(k..).unwrap_or(b""))?;
                            self.sections(&x, 0, x.len(), (parent, "LZMA", lvl))?
                        }
                        _ => return unsup("UEFI compression"),
                    }
                }
                2 => {
                    if len < 20 {
                        return data("UEFI section");
                    }
                    let k = le16(s, 16) as usize;
                    if k < hd + 20 || k > n {
                        return data("UEFI section");
                    }
                    let (k, props) = (k - hd, k - hd - 20);
                    let crc = s[..16] == CRC_GUID && props == 4;
                    let (mut x, mut xo, mut xn, mut m) = (b.clone(), o + k, len - k, method);
                    let mut nd = self.node(&guid(s, false), c, b, xo, xn);
                    nd.unique = true;
                    if s[..16] == LZMA_GUID {
                        x = self.lzma(&s[k..])?;
                        (xo, xn, m) = (0, x.len(), "LZMA");
                    } else if crc {
                        if !same(crc32fast::hash(&s[k..]), le32(s, 20)) {
                            return Err(Error::Crc);
                        }
                    } else if props > 0 {
                        let mut q = self.node(&format!("{}.prop", nd.name), c, b, o + 20, props);
                        q.unique = true;
                        self.v.push(q);
                    }
                    let par = if crc { parent } else { Some(self.dir(nd)) };
                    self.sections(&x, xo, xn, (par, m, lvl))?
                }
                0x17 => {
                    let mut nd = self.node("VOLUME", c, b, o, len);
                    nd.keep = false;
                    let d = self.dir(nd);
                    self.volume(b, o, len, len, (Some(d), method, lvl))?
                }
                0x15 | 0x14 if len > 2 => {
                    let k = if ty == 0x14 { 2 } else { 0 };
                    let t = utf16le(&s[k..]);
                    let t = t.trim_end_matches('\0');
                    if ty == 0x14 {
                        self.note(parent, &format!("ver:{} {t}", le16(s, 0)));
                    } else if let Some(q) = parent {
                        self.v[q].name = t.replace(['/', '\\'], "_");
                    }
                }
                _ => {
                    let nm = match ty {
                        0x10 => "efi",
                        0x11 => "PIC",
                        0x12 => "te",
                        0x13 => "DXE_DEPEX",
                        0x16 => "COMPATIBILITY16",
                        0x18 => "FREEFORM_SUBTYPE_GUID",
                        0x19 => ext_of(s),
                        0x1b => "PEI_DEPEX",
                        _ => "",
                    };
                    let mut nd = self.node(&if nm.is_empty() { format!("{ty}") } else { nm.to_string() }, c, b, o, len);
                    if ty == 0x19 && len > 80 && is_fv(&s[12..]) && le64(s, 44) == len as u64 - 12 {
                        // Insyde puts 12 bytes in front of a volume.
                        nd.name = "vol".into();
                        let d = self.dir(nd);
                        self.volume(b, o + 12, len - 12, len - 12, (Some(d), method, lvl))?;
                        continue;
                    }
                    if ty == 0x18 && len >= 16 {
                        nd.name = guid(s, false);
                        nd.unique = true;
                        nd.data = (b.clone(), o + 16, len - 16);
                    }
                    if matches!(ty, 0x13 | 0x1b) {
                        if let Some(t) = depex(s) {
                            if t.len() < 512 && parent.is_some() {
                                self.note(parent, &format!("[{t}]"));
                                continue;
                            }
                            let n = t.len();
                            nd.data = (self.new_buf(t.into_bytes())?, 0, n);
                        }
                    }
                    self.file(nd);
                }
            }
        }
    }
    fn volume(&mut self, b: &Buf, at: usize, exact: usize, limit: usize, c: Ctx) -> Result<()> {
        if c.2 > 64 {
            return data("UEFI nesting");
        }
        let v = b.get(at..at + limit).ok_or(bad_("UEFI volume"))?;
        if v.len() < 56 {
            return data("UEFI volume");
        }
        if !is_fv(v) {
            let mut nd = self.node("", c, b, at, exact);
            if v[16..32] != [0xff; 16] {
                nd.name = guid(&v[16..], false);
                nd.unique = true;
            }
            nd.name += "[VOL]";
            self.v.push(nd);
            return Ok(());
        }
        let (size, hl) = (le64(v, 32), le16(v, 48) as usize);
        if hl < 56 || hl % 8 != 0 || size > limit as u64 || hl as u64 > size {
            return data("UEFI volume");
        }
        let v = &v[..size as usize];
        if v[..hl].chunks_exact(2).fold(0u16, |a, x| a.wrapping_add(le16(x, 0))) != 0 && !cfg!(r7z_fuzz) {
            return data("UEFI volume");
        }
        let mut p = hl;
        let mut seen = std::collections::HashSet::new();
        loop {
            p = p.next_multiple_of(8);
            if p + 24 > v.len() {
                return Ok(());
            }
            let f = &v[p..];
            if f[..24] == [0xff; 24] {
                let k = f.iter().take_while(|x| **x == 0xff).count();
                if k < f.len() {
                    let nd = self.node("[junk]", c, b, at + p + k, f.len() - k);
                    self.v.push(nd);
                }
                return Ok(());
            }
            let (ty, attr) = (f[18], f[19]);
            let mut n = (le32(f, 20) & 0xffffff) as usize;
            let mut hd = 24;
            if attr & 1 != 0 && v[16..32] == FFS[1] && f.len() >= 32 && n == 0xffffff || attr & 1 != 0 && n == 0 && f.len() >= 32 {
                // FFS3 large file
                n = le64(f, 24) as usize;
                hd = 32;
            }
            let tail = if attr & 1 != 0 && hd == 24 && v[16..32] == FFS[0] { 2 } else { 0 };
            if n < hd + tail || n > f.len() {
                return data("UEFI file");
            }
            let sum = f[..hd].iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_sub(f[17]).wrapping_sub(f[23]);
            if sum != 0 && !cfg!(r7z_fuzz) {
                return data("UEFI file header");
            }
            let (o, len) = (at + p + hd, n - hd - tail);
            let body = &f[hd..hd + len];
            p += n;
            if ty == 0xf0 && body.iter().all(|x| *x == 0xff) {
                continue;
            }
            let id = le32(f, 0);
            let mut nd = self.node(&guid(f, !seen.insert(id)), c, b, o, len);
            nd.unique = true;
            const T: [&str; 12] = ["ALL", "RAW", "FREEFORM", "SECURITY_CORE", "PEI_CORE", "DXE_CORE", "PEIM", "DRIVER", "COMBINED_PEIM_DRIVER", "APPLICATION", "0xA", "VOLUME"];
            nd.info = if ty == 0xf0 { "PAD".into() } else { T.get(ty as usize).map_or(format!("{ty}"), |x| x.to_string()) };
            if ty == 1 && is_fv(body) {
                let d = self.dir(nd);
                self.volume(b, o, len, (v.len() - (o - at)).max(len), (Some(d), c.1, c.2 + 1))?;
            } else if ty == 1 || ty == 0xf0 {
                self.v.push(nd);
            } else {
                let keep = nd.clone();
                let (mark, total) = (self.v.len(), self.total);
                let d = self.dir(nd);
                if self.sections(b, o, len, (Some(d), c.1, c.2 + 1)).is_err() {
                    // Not sections after all: keep the file as it is.
                    self.v.truncate(mark);
                    self.total = total;
                    self.v.push(keep);
                }
            }
        }
    }
    fn finish(self, mut a: Ranges) -> Result<Box<dyn Archive>> {
        let v = self.v;
        let mut kids = vec![0usize; v.len()];
        for n in &v {
            if let Some(p) = n.parent {
                kids[p] += 1;
            }
        }
        // A folder around a single item adds nothing but its name.
        let mut skip = vec![false; v.len()];
        for n in &v {
            if let Some(p) = n.parent {
                if kids[p] == 1 && (!n.unique || !v[p].unique || !v[p].subs) {
                    skip[p] = true;
                }
            }
        }
        let mut path: Vec<String> = vec![];
        let mut used: HashMap<String, u32> = HashMap::new();
        for (i, n) in v.iter().enumerate() {
            if skip[i] {
                path.push(String::new());
                continue;
            }
            let own = match (n.index, n.parent.map(|p| kids[p])) {
                (Some(x), Some(k)) if k > 1 => format!("{x:0w$}.{}", n.name, w = (k - 1).to_string().len()),
                _ => n.name.clone(),
            };
            let mut name = if n.keep { own.clone() } else { String::new() };
            let mut info = n.info.clone();
            let mut p = n.parent;
            while let Some(q) = p.filter(|q| skip[*q]) {
                if v[q].keep {
                    name = if name.is_empty() { v[q].name.clone() } else { format!("{}.{name}", v[q].name) };
                }
                if !v[q].info.is_empty() {
                    info = format!("{info} {}", v[q].info).trim().into();
                }
                p = v[q].parent;
            }
            if name.is_empty() {
                name = own;
            }
            let name = name.replace('/', "_");
            let mut full = if let Some(q) = p { format!("{}/{name}", path[q]) } else { name };
            let k = used.entry(full.clone()).or_default();
            *k += 1;
            if *k > 1 {
                full = format!("{full}~{k}");
            }
            let s: Source = n.data.0.clone();
            let mut e = if n.dir { Entry::dir(&*full) } else { Entry::file(&*full, n.data.2 as u64) };
            e.method = n.method.into();
            e.comment = info;
            path.push(full);
            a.add(e, (!n.dir).then(|| section(&s, n.data.1 as u64, n.data.2 as u64)));
        }
        a.done()
    }
}
fn guid(b: &[u8], full: bool) -> String {
    let id = le32(b, 0);
    if let Some(n) = NAMES.iter().find(|n| n.0 == id) {
        return n.1.into();
    }
    if !full {
        return format!("{id:08X}");
    }
    format!("{id:08X}-{:04X}-{:04X}-{}-{}", le16(b, 4), le16(b, 6), hex(&b[8..10]).to_uppercase(), hex(&b[10..16]).to_uppercase())
}
fn ext_of(s: &[u8]) -> &'static str {
    match s {
        [b'B', b'M', ..] => "bmp",
        [b'R', b'I', b'F', b'F', ..] => "wav",
        [b'M', b'Z', ..] => "pe",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, 0xff, ..] => "jpg",
        [0x55, 0xaa, ..] => "rom",
        _ => "raw",
    }
}
fn depex(b: &[u8]) -> Option<String> {
    let (mut i, mut s) = (0, String::new());
    while i < b.len() {
        let c = b[i] as usize;
        i += 1;
        s += ["BEFORE", "AFTER", "PUSH", "AND", "OR", "NOT", "TRUE", "FALSE", "END", "SOR"].get(c)?;
        if c < 3 {
            s += " ";
            s += &guid(b.get(i..i + 16)?, false);
            i += 16;
        }
        s += "; ";
    }
    Some(s)
}
pub fn open_uefi(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 80)?;
    let cap = is_capsule(&h);
    let (size, body) = if cap {
        let hs = le32(&h, 16) as u64;
        let b = if h.starts_with(&CAPSULES[0]) { le32(&h, 0x34) as u64 } else if h.starts_with(&CAPSULES[1]) { le16(&h, 0x1c) as u64 } else { hs };
        (le32(&h, 24) as u64, b.max(hs))
    } else if is_fv(&h) {
        (le64(&h, 32), 0)
    } else {
        return Err(Error::NotArchive);
    };
    if size > 1 << 29 || body + 56 > size {
        return data("UEFI header");
    }
    let mut u = Uefi { v: vec![], total: 0 };
    let b = u.new_buf(src.get(0, size as usize)?)?;
    let (at, n) = (body as usize, (size - body) as usize);
    let me = &b[at..];
    if me.len() >= 32 && me[..16] == [0xff; 16] && me[16..20] == [0x5a, 0xa5, 0xf0, 0x0f] {
        // Intel flash descriptor: a map of regions in 4 KB units.
        let r = (le32(me, 20) >> 12 & 0xff0) as usize;
        for (i, nm) in ["Descriptor", "BIOS", "ME", "GbE", "PDR", "Region5", "Region6", "Region7"].iter().enumerate() {
            let Some(x) = me.get(r + i * 4..r + i * 4 + 4) else { break };
            let (lo, hi) = ((le32(x, 0) & 0xfff) as usize, (le32(x, 0) >> 16 & 0xfff) as usize);
            if lo == 0xfff || hi < lo || lo << 12 >= n {
                continue;
            }
            let nd = u.node(nm, (None, "", 0), &b, at + (lo << 12), ((hi + 1 - lo) << 12).min(n - (lo << 12)));
            u.v.push(nd);
        }
    } else {
        u.volume(&b, at, n, n, (None, "", 0))?;
    }
    u.finish(Ranges::new(if cap { "UEFIc" } else { "UEFIf" }))
}
