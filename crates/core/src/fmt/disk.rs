//! Disk images and partition tables.
use super::fs::{Blocks, Cached};
use crate::arc::*;
use crate::codec::{bzip2::Bzip2Decoder, deflate::Inflate, lzh::adc, zstd::ZstdDecoder};
use crate::error::*;
use crate::io::*;
use crate::util::*;
use std::io::{self, Read};
use std::sync::Arc;

fn image(kind: &'static str, o: &OpenOpts, s: Source, props: Vec<(String, String)>) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new(kind);
    let n = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    a.add(Entry::file(format!("{}.img", if n.is_empty() { "disk" } else { n }), s.len()), Some(s));
    a.main = Some(0);
    a.props = props;
    a.done()
}
/// Another image the archive refers to. Only disk images qualify, so that a
/// crafted one cannot pull a neighbouring document into its contents.
fn sibling(o: &OpenOpts, n: &str) -> Option<Source> {
    let x = n.rsplit_once('.')?.1.to_ascii_lowercase();
    if !matches!(&*x, "img" | "raw" | "qcow" | "qcow2" | "vhd" | "avhd" | "vhdx" | "avhdx" | "vmdk" | "vdi") {
        return None;
    }
    (o.volumes)(n)
}
pub fn sniff(s: &Source) -> &'static str {
    let h = s.upto(0, 40 << 10).unwrap_or_default();
    if super::fs::is_ntfs(&h) {
        "ntfs"
    } else if super::fs::is_ext(&h) {
        "ext"
    } else if super::fs::is_fat(&h) {
        "fat"
    } else if super::fs::is_hfs(&h) {
        "hfs"
    } else if super::fs::is_squash(&h) {
        "squashfs"
    } else if super::linuxfs::is_xfs(&h) {
        "xfs"
    } else if s.upto(0x10040, 8).is_ok_and(|b| b == b"_BHRfS_M") {
        "btrfs"
    } else {
        "img"
    }
}

// --------------------------------------------------------- partition maps

pub fn is_mbr(h: &[u8]) -> bool {
    if h.get(510..512) != Some(&[0x55, 0xaa]) || super::fs::is_ntfs(h) || super::fs::is_fat(h) {
        return false;
    }
    let mut any = false;
    for i in 0..4 {
        let e = &h[446 + i * 16..462 + i * 16];
        if e[0] & 0x7f != 0 {
            return false;
        }
        any |= e[4] != 0 && le32(e, 12) != 0;
    }
    any
}
pub fn open_mbr(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 512)?;
    if !is_mbr(&h) {
        return Err(Error::NotArchive);
    }
    let mut a = Ranges::new("MBR");
    let mut n = 0;
    let mut add = |a: &mut Ranges, ty: u8, lba: u64, cnt: u64| {
        let s = section(&src, lba * 512, (cnt * 512).min(src.len().saturating_sub(lba * 512)));
        let nm = match ty {
            1 | 4 | 6 | 0xe => "fat".into(),
            0xb | 0xc => "fat32".into(),
            7 => sniff(&s).to_string(),
            0x82 => "swap".into(),
            0x83 => sniff(&s).to_string(),
            0xef => "efi.fat".into(),
            t => format!("{t:02x}.img"),
        };
        a.add(Entry::file(format!("{n}.{nm}"), s.len()), Some(s));
        n += 1;
    };
    for i in 0..4 {
        let e = &h[446 + i * 16..462 + i * 16];
        let (ty, lba, cnt) = (e[4], le32(e, 8) as u64, le32(e, 12) as u64);
        if ty == 0 || cnt == 0 {
            continue;
        }
        if matches!(ty, 5 | 0xf | 0x85) {
            let mut at = lba;
            for _ in 0..128 {
                let Ok(x) = src.get(at * 512, 512) else { break };
                if x[510..] != [0x55, 0xaa] {
                    break;
                }
                if x[450] != 0 {
                    add(&mut a, x[450], at + le32(&x, 454) as u64, le32(&x, 458) as u64);
                }
                if x[466] == 0 {
                    break;
                }
                at = lba + le32(&x, 470) as u64;
            }
            continue;
        }
        add(&mut a, ty, lba, cnt);
    }
    if a.items.len() == 1 {
        a.main = Some(0);
    }
    a.done()
}
fn guid(b: &[u8]) -> String {
    format!("{:08X}-{:04X}-{:04X}-{}-{}", le32(b, 0), le16(b, 4), le16(b, 6), hex(&b[8..10]).to_uppercase(), hex(&b[10..16]).to_uppercase())
}
pub fn is_gpt(h: &[u8]) -> bool {
    h.get(512..520) == Some(b"EFI PART") || h.get(4096..4104) == Some(b"EFI PART")
}
pub fn open_gpt(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let ss = if src.get(512, 8)? == b"EFI PART" { 512u64 } else { 4096 };
    let h = src.get(ss, 92)?;
    if &h[..8] != b"EFI PART" {
        return Err(Error::NotArchive);
    }
    let (at, n, sz) = (le64(&h, 72), le32(&h, 80) as usize, le32(&h, 84) as usize);
    if sz < 128 || n > 4096 || sz > 4096 {
        return data("GPT header");
    }
    let t = src.get(at.checked_mul(ss).ok_or(Error::Data("GPT".into()))?, n * sz)?;
    let mut a = Ranges::new("GPT");
    a.props.push(("ID".into(), guid(&h[56..])));
    for (i, e) in t.chunks_exact(sz).enumerate() {
        if e[..16] == [0; 16] {
            continue;
        }
        let (s, en) = (le64(e, 32), le64(e, 40));
        let len = en.wrapping_sub(s).wrapping_add(1).saturating_mul(ss);
        let off = s.saturating_mul(ss);
        let sc = section(&src, off, len.min(src.len().saturating_sub(off)));
        let nm = utf16le(&e[56..128]);
        let x = sniff(&sc);
        let mut en = Entry::file(format!("{i}{}{}.{x}", if nm.is_empty() { "" } else { "." }, nm.replace('/', "_")), sc.len());
        en.comment = guid(e);
        a.add(en, Some(sc));
    }
    a.done()
}
pub fn is_apm(h: &[u8]) -> bool {
    h.starts_with(b"ER") && [512, 1024, 2048, 4096].iter().any(|b| h.get(*b..*b + 4) == Some(b"PM\0\0"))
}
pub fn open_apm(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 8192)?;
    if !is_apm(&h) {
        return Err(Error::NotArchive);
    }
    let bs = [512u64, 1024, 2048, 4096].into_iter().find(|b| h[*b as usize..].starts_with(b"PM\0\0")).unwrap();
    let mut a = Ranges::new("APM");
    let n = be32(&h, bs as usize + 4) as u64;
    for i in 1..=n.min(1000) {
        let e = src.get(i * bs, 512)?;
        if &e[..2] != b"PM" {
            break;
        }
        let (s, c) = (be32(&e, 8) as u64 * bs, be32(&e, 12) as u64 * bs);
        let ty = text(cstr(&e[48..80]));
        if ty == "Apple_partition_map" || ty == "Apple_Free" {
            continue;
        }
        let sc = section(&src, s, c.min(src.len().saturating_sub(s)));
        let nm = text(cstr(&e[16..48]));
        a.add(Entry::file(format!("{}.{}{}", i - 1, nm, if ty.starts_with("Apple_HFS") { ".hfs".into() } else { format!(".{ty}") }), sc.len()), Some(sc));
    }
    if a.items.len() == 1 {
        a.main = Some(0);
    }
    a.done()
}

// ----------------------------------------------------------------- images

/// Image whose blocks sit at arbitrary offsets, with an optional parent.
struct Mapped {
    src: Source,
    bs: u64,
    size: u64,
    /// Offset per block; `HOLE` reads as zeros or from the parent.
    map: Vec<u64>,
    parent: Option<Source>,
}
const HOLE: u64 = !0;
/// Zeros even where there is a parent.
const ZERO: u64 = !0 - 1;
impl ReadAt for Mapped {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || b.is_empty() {
            return Ok(0);
        }
        let (i, o) = ((off / self.bs) as usize, off % self.bs);
        let n = (b.len() as u64).min(self.bs - o).min(self.size - off) as usize;
        let b = &mut b[..n];
        match self.map.get(i).copied().unwrap_or(HOLE) {
            ZERO => {
                b.fill(0);
                Ok(n)
            }
            HOLE => match &self.parent {
                Some(p) if off < p.len() => {
                    let k = n.min((p.len() - off) as usize);
                    p.read_at(off, &mut b[..k])
                }
                _ => {
                    b.fill(0);
                    Ok(n)
                }
            },
            p => self.src.read_at(p + o, b),
        }
    }
    fn len(&self) -> u64 {
        self.size
    }
}

pub fn open_vhd(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let (s, t) = vhd(&src, o, 0)?;
    image("VHD", o, s, vec![("Method".into(), t.into())])
}
fn vhd(src: &Source, o: &OpenOpts, depth: u32) -> Result<(Source, &'static str)> {
    let mut f = src.upto(0, 512)?;
    if !f.starts_with(b"conectix") {
        f = src.get(src.len().checked_sub(512).ok_or(Error::NotArchive)?, 512)?;
    }
    if !f.starts_with(b"conectix") {
        return Err(Error::NotArchive);
    }
    let size = be64(&f, 48);
    let ty = be32(&f, 60);
    if ty == 2 {
        return Ok((section(src, 0, size.min(src.len())), "Fixed"));
    }
    let h = src.get(be64(&f, 16), 1024)?;
    if &h[..8] != b"cxsparse" {
        return data("VHD header");
    }
    let bs = be32(&h, 32) as u64;
    let n = be32(&h, 28) as usize;
    if !bs.is_power_of_two() || bs < 4096 || n > 1 << 24 {
        return data("VHD header");
    }
    let bat = src.get(be64(&h, 16), n * 4)?;
    let bm = (bs / 512 / 8).next_multiple_of(512);
    let mut parent = None;
    if ty == 4 {
        let nm = utf16be(&h[64..576]);
        let p = sibling(o, &nm).filter(|_| depth < 32).ok_or(Error::Msg(format!("Missing parent disk: {nm}")))?;
        parent = Some(vhd(&p, o, depth + 1)?.0);
    }
    if parent.is_none() {
        let map = bat.chunks_exact(4).map(|c| if be32(c, 0) == !0 { HOLE } else { be32(c, 0) as u64 * 512 + bm }).collect();
        return Ok((Arc::new(Mapped { src: src.clone(), bs, size, map, parent }), "Dynamic"));
    }
    // Differencing disks decide per sector through the bitmaps.
    let mut map = vec![HOLE; (n as u64 * bs / 512) as usize];
    for (i, c) in bat.chunks_exact(4).enumerate() {
        let b = be32(c, 0);
        if b == !0 {
            continue;
        }
        let at = b as u64 * 512;
        let m = src.get(at, bm as usize)?;
        for s in 0..(bs / 512) as usize {
            if m[s / 8] >> (7 - s % 8) & 1 == 1 {
                map[i * (bs / 512) as usize + s] = at + bm + s as u64 * 512;
            }
        }
    }
    Ok((Arc::new(Mapped { src: src.clone(), bs: 512, size, map, parent }), "Differencing"))
}

pub fn open_vhdx(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let (s, bs, log) = vhdx(src, o, 0)?;
    let a = image("VHDX", o, s, vec![("Cluster Size".into(), bs.to_string())])?;
    Ok(if log { Box::new(Warned(a, "The disk was not closed cleanly; recent changes in its log are not applied".into())) } else { a })
}
/// The disk, its block size and whether its log holds unsaved changes.
fn vhdx(src: Source, o: &OpenOpts, depth: u32) -> Result<(Source, u64, bool)> {
    if src.get(0, 8)? != b"vhdxfile" {
        return Err(Error::NotArchive);
    }
    // The newer of two headers; a pending log means unsaved changes.
    let mut best: Option<(u64, [u8; 16])> = None;
    for at in [0x10000u64, 0x20000] {
        let mut h = src.get(at, 4096)?;
        let c = le32(&h, 4);
        h[4..8].fill(0);
        if &h[..4] == b"head" && crc32c(&h) == c && best.map_or(true, |b| le64(&h, 8) > b.0) {
            best = Some((le64(&h, 8), h[48..64].try_into().unwrap()));
        }
    }
    let (_, log) = best.ok_or(Error::Data("VHDX header".into()))?;
    let r = src.get(0x30000, 65536)?;
    if &r[..4] != b"regi" {
        return data("VHDX regions");
    }
    let (mut bat, mut meta) = (None, None);
    for i in 0..le32(&r, 8).min(2047) as usize {
        let e = &r[16 + i * 32..48 + i * 32];
        match le32(e, 0) {
            0x2dc27766 => bat = Some((le64(e, 16), le32(e, 24) as usize)),
            0x8b7ca206 => meta = Some(le64(e, 16)),
            _ => {}
        }
    }
    let (Some(bat), Some(meta)) = (bat, meta) else { return data("VHDX regions") };
    let m = src.get(meta, 65536)?;
    let (mut bs, mut size, mut ss, mut has_parent) = (0u64, 0u64, 512u64, false);
    let mut locator = (0, 0);
    for i in 0..le16(&m, 10).min(2047) as usize {
        let e = &m[32 + i * 32..64 + i * 32];
        let v = src.upto(meta + le32(e, 16) as u64, 16)?;
        match le32(e, 0) {
            0xcaa16737 => {
                bs = le32(&v, 0) as u64;
                has_parent = le32(&v, 4) & 2 != 0;
            }
            0x2fa54224 => size = le64(&v, 0),
            0xa8d35f2d => locator = (le32(e, 16) as u64, le32(e, 20)),
            0x8141bf1d => ss = le32(&v, 0) as u64,
            _ => {}
        }
    }
    if !bs.is_power_of_two() || !(1 << 20..=1 << 28).contains(&bs) || !matches!(ss, 512 | 4096) {
        return data("VHDX metadata");
    }
    let mut parent = None;
    if has_parent {
        let l = src.get(meta + locator.0, (locator.1 as usize).min(1 << 20))?;
        let mut names = vec![];
        for i in 0..le16(&l, 18) as usize {
            let Some(e) = l.get(20 + i * 12..32 + i * 12) else { break };
            let s = |o: u32, n: u16| l.get(o as usize..o as usize + n as usize).map(utf16le).unwrap_or_default();
            if matches!(&*s(le32(e, 0), le16(e, 8)), "relative_path" | "absolute_win32_path" | "volume_path") {
                names.push(s(le32(e, 4), le16(e, 10)));
            }
        }
        let p = names.iter().filter(|_| depth < 32).find_map(|n| sibling(o, n.rsplit(['\\', '/']).next()?)).ok_or(Error::Msg(format!("Missing parent disk: {}", names.first().map_or("", |n| n))))?;
        parent = Some(vhdx(p, o, depth + 1)?.0);
    }
    let ratio = (1u64 << 23) * ss / bs;
    let b = src.get(bat.0, bat.1)?;
    let entry = |i: u64| if (i * 8 + 8) as usize <= b.len() { Ok(le64(&b, i as usize * 8)) } else { data("VHDX block table") };
    let mut map = vec![];
    if parent.is_none() {
        for i in 0..size.div_ceil(bs) {
            let e = entry(i + i / ratio)?;
            map.push(if e & 7 == 6 { e >> 20 << 20 } else { HOLE });
        }
        return Ok((Arc::new(Mapped { src, bs, size, map, parent }), bs, log != [0; 16]));
    }
    // State 7 means a bitmap tells which sectors differ from the parent.
    if size / ss > 1 << 32 {
        return unsup("VHDX differencing disk of this size");
    }
    check_mem(size / ss * 8)?;
    let k = bs / ss;
    let mut bits = (!0, vec![]);
    for i in 0..size.div_ceil(bs) {
        let e = entry(i + i / ratio)?;
        let at = e >> 20 << 20;
        if e & 7 == 7 {
            let c = i / ratio;
            if bits.0 != c {
                let m = entry(c * (ratio + 1) + ratio)?;
                bits = (c, if m & 7 == 6 { src.get(m >> 20 << 20, 1 << 20)? } else { return data("VHDX sector bitmap") });
            }
        }
        for s in 0..k {
            let n = i % ratio * k + s;
            let on = match e & 7 {
                6 => true,
                7 => bits.1[(n / 8) as usize] >> (n % 8) & 1 == 1,
                _ => false,
            };
            map.push(match e & 7 {
                _ if on => at + s * ss,
                2 | 3 => ZERO,
                _ => HOLE,
            });
        }
    }
    Ok((Arc::new(Mapped { src, bs: ss, size, map, parent }), bs, log != [0; 16]))
}
struct Warned(Box<dyn Archive>, String);
impl Archive for Warned {
    fn kind(&self) -> &'static str {
        self.0.kind()
    }
    fn entries(&self) -> &[Entry] {
        self.0.entries()
    }
    fn info(&self) -> Vec<(String, String)> {
        self.0.info()
    }
    fn warnings(&self) -> Vec<String> {
        vec![self.1.clone()]
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        self.0.stream(i)
    }
    fn source(&self, i: usize) -> Option<Source> {
        self.0.source(i)
    }
    fn inner(&self) -> Option<usize> {
        self.0.inner()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
pub(crate) fn crc32c(b: &[u8]) -> u32 {
    static T: std::sync::OnceLock<[[u32; 256]; 8]> = std::sync::OnceLock::new();
    let t = T.get_or_init(|| {
        let mut t = [[0u32; 256]; 8];
        for i in 0..256 {
            t[0][i] = (0..8).fold(i as u32, |c, _| c >> 1 ^ (0x82f63b78 & 0u32.wrapping_sub(c & 1)));
        }
        for k in 1..8 {
            for i in 0..256 {
                t[k][i] = t[k - 1][i] >> 8 ^ t[0][(t[k - 1][i] & 255) as usize];
            }
        }
        t
    });
    let mut c = !0u32;
    let mut w = b.chunks_exact(8);
    for x in &mut w {
        let (l, h) = (le32(x, 0) ^ c, le32(x, 4));
        c = (0..4).fold(0, |a, k| a ^ t[7 - k][(l >> (8 * k) & 255) as usize] ^ t[3 - k][(h >> (8 * k) & 255) as usize]);
    }
    for &x in w.remainder() {
        c = c >> 8 ^ t[0][((c ^ x as u32) & 255) as usize];
    }
    !c
}

pub fn is_vdi(h: &[u8]) -> bool {
    le32(h, 64) == 0xbeda107f
}
pub fn open_vdi(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 512)?;
    if !is_vdi(&h) || le16(&h, 70) != 1 {
        return Err(Error::NotArchive);
    }
    let ty = le32(&h, 76);
    let (mo, dof, size, bs, n) = (le32(&h, 340) as u64, le32(&h, 344) as u64, le64(&h, 368), le32(&h, 376) as u64, le32(&h, 384) as usize);
    if bs == 0 || !bs.is_power_of_two() || n > 1 << 26 {
        return data("VDI header");
    }
    if ty > 2 {
        return unsup("VDI differencing disk");
    }
    let map = src.get(mo, n * 4)?.chunks_exact(4).map(|c| if le32(c, 0) >= 0xfffffffe { HOLE } else { dof + le32(c, 0) as u64 * bs }).collect();
    image("VDI", o, Arc::new(Mapped { src, bs, size, map, parent: None }), vec![("Method".into(), if ty == 2 { "Static" } else { "Dynamic" }.into())])
}

struct QcowZ {
    src: Source,
    cs: u64,
    size: u64,
    map: Vec<u64>,
    cbits: u32,
    zstd: bool,
    parent: Option<Source>,
}
const PACKED: u64 = 1 << 62;
impl Blocks for QcowZ {
    fn block_size(&self) -> u64 {
        self.cs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let cs = self.cs as usize;
        let e = self.map.get(i as usize).copied().unwrap_or(HOLE);
        if e == HOLE {
            let mut v = vec![0; cs];
            if let Some(p) = &self.parent {
                let b = p.upto(i * self.cs, cs)?;
                v[..b.len()].copy_from_slice(&b);
            }
            return Ok(v);
        }
        if e & PACKED == 0 {
            let mut v = self.src.upto(e, cs)?;
            v.resize(cs, 0);
            return Ok(v);
        }
        let e = e & !PACKED;
        let ob = 62 - (self.cbits - 8);
        let off = e & ((1 << ob) - 1);
        let n = ((e >> ob) + 1) * 512 - (off & 511);
        let b = self.src.upto(off, n as usize)?;
        let mut v = Vec::with_capacity(cs);
        let c = Box::new(io::Cursor::new(b));
        if self.zstd {
            // Behind the frame, up to the end of the sector, lies something else.
            let mut c = c.into_inner();
            c.truncate(super::linuxfs::zstd_frame(&c).unwrap_or(c.len()));
            let mut z = ZstdDecoder::new(ByteIn::new(Box::new(io::Cursor::new(c))));
            let mut t = vec![0; cs];
            let k = read_full(&mut z, &mut t)?;
            v.extend_from_slice(&t[..k]);
        } else {
            Inflate::new(ByteIn::new(c), false).take(cs as u64).read_to_end(&mut v)?;
        }
        if v.len() != cs {
            return data("QCOW cluster");
        }
        Ok(v)
    }
}
pub fn open_qcow(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let (s, v) = qcow(&src, o, 0)?;
    image("QCOW", o, s, vec![("Version".into(), v.to_string())])
}
fn qcow(src: &Source, o: &OpenOpts, depth: u32) -> Result<(Source, u32)> {
    let h = src.upto(0, 112)?;
    if h.get(..4) != Some(b"QFI\xfb") || h.len() < 72 {
        return Err(Error::NotArchive);
    }
    let ver = be32(&h, 4);
    let bk = (be64(&h, 8), be32(&h, 16) as usize);
    let (cb, size, l1, l1n, crypt, l2b);
    let mut zstd = false;
    if ver == 1 {
        (size, cb, l2b, crypt, l1) = (be64(&h, 24), h[32] as u32, h[33] as u32, be32(&h, 36), be64(&h, 40));
        l1n = size.div_ceil(1u64 << (cb + l2b).min(62));
    } else if ver == 2 || ver == 3 {
        (cb, size, crypt, l1n, l1) = (be32(&h, 20), be64(&h, 24), be32(&h, 32), be32(&h, 36) as u64, be64(&h, 40));
        l2b = cb.wrapping_sub(3);
        if ver == 3 {
            let inc = be64(&h, 72);
            if inc & !(1 | 2 | 8) != 0 {
                return unsup("QCOW2 features");
            }
            zstd = inc & 8 != 0 && h.get(104) == Some(&1);
        }
    } else {
        return unsup(format!("QCOW version {ver}"));
    }
    if crypt != 0 {
        return unsup("encrypted QCOW");
    }
    if !(9..=21).contains(&cb) || l1n > 1 << 24 || size > 1 << 50 {
        return data("QCOW header");
    }
    let mut parent = None;
    if bk.0 != 0 && bk.1 > 0 {
        let n = text(&src.get(bk.0, bk.1.min(1024))?);
        let p = sibling(o, &n).filter(|_| depth < 32).ok_or(Error::Msg(format!("Missing backing file: {n}")))?;
        parent = Some(qcow(&p, o, depth + 1).map(|x| x.0).unwrap_or(p));
    }
    let cs = 1u64 << cb;
    let mut map = vec![];
    let n = size.div_ceil(cs) as usize;
    for e in src.get(l1, l1n as usize * 8)?.chunks_exact(8) {
        let e = be64(e, 0) & 0x00fffffffffffe00;
        if map.len() >= n {
            break;
        }
        if e == 0 {
            map.resize(map.len() + (1 << l2b), HOLE);
            continue;
        }
        for x in src.get(e, 8 << l2b)?.chunks_exact(8) {
            let x = be64(x, 0);
            map.push(if ver == 1 {
                if x == 0 {
                    HOLE
                } else if x >> 63 == 1 {
                    // v1 stores the packed size in bytes above the offset.
                    let ob = 63 - cb;
                    let (off, len) = (x & ((1 << ob) - 1), (x & !(1 << 63)) >> ob);
                    let sect = (off % 512 + len).div_ceil(512).max(1) - 1;
                    PACKED | sect << (62 - (cb - 8)) | off
                } else {
                    x
                }
            } else if x & PACKED != 0 {
                x & !(1 << 63)
            } else if x & 1 == 1 || x & 0x00fffffffffffe00 == 0 {
                HOLE
            } else {
                x & 0x00fffffffffffe00
            });
        }
    }
    map.truncate(n);
    Ok((Cached::new(QcowZ { src: src.clone(), cs, size, map, cbits: cb, zstd, parent }), ver))
}

struct VmdkZ {
    src: Source,
    gs: u64,
    size: u64,
    map: Vec<u64>,
    packed: bool,
}
impl Blocks for VmdkZ {
    fn block_size(&self) -> u64 {
        self.gs
    }
    fn len(&self) -> u64 {
        self.size
    }
    fn load(&self, i: u64) -> Result<Vec<u8>> {
        let gs = self.gs as usize;
        let e = self.map.get(i as usize).copied().unwrap_or(HOLE);
        if e == HOLE {
            return Ok(vec![0; gs]);
        }
        if !self.packed {
            let mut v = self.src.upto(e, gs)?;
            v.resize(gs, 0);
            return Ok(v);
        }
        let h = self.src.get(e, 12)?;
        let b = self.src.get(e + 12, (le32(&h, 8) as usize).min(gs * 2 + 1024))?;
        let mut v = vec![];
        Inflate::new(ByteIn::new(Box::new(io::Cursor::new(b.get(2..).unwrap_or(b"").to_vec()))), false).take(gs as u64).read_to_end(&mut v)?;
        v.resize(gs, 0);
        Ok(v)
    }
}
pub fn is_vmdk(h: &[u8]) -> bool {
    h.starts_with(b"KDMV") || h.starts_with(b"# Disk DescriptorFile")
}
fn vmdk_sparse(src: &Source) -> Result<Source> {
    let mut h = src.get(0, 512)?;
    let mut gd = le64(&h, 56);
    if gd == !0 {
        // Stream-optimized: the real header is a footer near the end.
        h = src.get(src.len().checked_sub(1024).ok_or(Error::Data("VMDK".into()))?, 512)?;
        gd = le64(&h, 56);
    }
    let (fl, cap, gr, gtes) = (le32(&h, 8), le64(&h, 12), le64(&h, 20), le32(&h, 44) as u64);
    if &h[..4] != b"KDMV" || !gr.is_power_of_two() || gr < 8 || gr > 1 << 16 || gtes == 0 || gtes > 1 << 16 || cap > 1 << 44 {
        return data("VMDK header");
    }
    let n = cap.div_ceil(gr);
    let k = n.div_ceil(gtes) as usize;
    let mut map = vec![];
    for e in src.get(gd * 512, k * 4)?.chunks_exact(4) {
        let e = le32(e, 0) as u64;
        if e == 0 {
            map.resize(map.len() + gtes as usize, HOLE);
            continue;
        }
        for g in src.get(e * 512, gtes as usize * 4)?.chunks_exact(4) {
            let g = le32(g, 0) as u64;
            map.push(if g <= 1 { HOLE } else { g * 512 });
        }
    }
    Ok(Cached::new(VmdkZ { src: src.clone(), gs: gr * 512, size: cap * 512, map, packed: fl & 0x10000 != 0 }))
}
pub fn open_vmdk(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.upto(0, 512)?;
    let desc = if h.starts_with(b"KDMV") {
        src.get(le64(&h, 28) * 512, (le64(&h, 36) * 512).min(1 << 20) as usize)?
    } else if h.starts_with(b"# Disk") {
        src.upto(0, 1 << 20)?
    } else {
        return Err(Error::NotArchive);
    };
    let t = text(cstr(&desc));
    let ct = t.lines().find_map(|l| l.strip_prefix("createType=")).unwrap_or("").trim_matches('"').to_string();
    // RW 4192256 SPARSE "disk-s001.vmdk" [offset]
    let ext: Vec<(u64, String, String, u64)> = t
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let r = l.strip_prefix("RW ").or_else(|| l.strip_prefix("RDONLY "))?;
            let (n, r) = r.split_once(' ')?;
            let (k, r) = r.split_once(' ').unwrap_or((r, ""));
            let mut q = r.split('"');
            q.next();
            let f = q.next().unwrap_or("").to_string();
            Some((n.parse().ok()?, k.to_string(), f, q.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0)))
        })
        .collect();
    let s = if ext.len() <= 1 && h.starts_with(b"KDMV") {
        // The header counts whole grains; the description has the true size.
        let s = vmdk_sparse(&src)?;
        match ext.first().map(|e| e.0.saturating_mul(512)) {
            Some(n) if n > 0 && n < s.len() => section(&s, 0, n),
            _ => s,
        }
    } else {
        let mut v: Vec<Source> = vec![];
        for (n, k, f, off) in ext {
            let len = n * 512;
            if k == "ZERO" {
                v.push(Extents::new(&src, vec![], len));
                continue;
            }
            let x = if f == o.name { src.clone() } else { sibling(o, &f).ok_or(Error::Msg(format!("Missing volume : {f}")))? };
            v.push(match &*k {
                "SPARSE" => vmdk_sparse(&x)?,
                "FLAT" | "VMFS" => section(&x, off * 512, len),
                _ => return unsup(format!("VMDK extent {k}")),
            });
        }
        if v.is_empty() {
            return data("VMDK descriptor");
        }
        Concat::new(v)
    };
    image("VMDK", o, s, vec![("Method".into(), ct)])
}

/// Android sparse images.
pub fn is_sparse(h: &[u8]) -> bool {
    le32(h, 0) == 0xed26ff3a && le16(h, 4) == 1
}
struct Fill {
    src: Source,
    /// (start, len, Ok(offset) | Err(pattern))
    ext: Vec<(u64, u64, std::result::Result<u64, u32>)>,
    size: u64,
}
impl ReadAt for Fill {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        let i = self.ext.partition_point(|e| e.0 <= off);
        if off >= self.size || i == 0 {
            return Ok(0);
        }
        let e = self.ext[i - 1];
        let n = (b.len() as u64).min(e.0 + e.1 - off) as usize;
        match e.2 {
            Ok(p) => self.src.read_at(p + off - e.0, &mut b[..n]),
            Err(v) => {
                for (k, x) in b[..n].iter_mut().enumerate() {
                    *x = v.to_le_bytes()[(off as usize + k) & 3];
                }
                Ok(n)
            }
        }
    }
    fn len(&self) -> u64 {
        self.size
    }
}
pub fn open_sparse(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let h = src.get(0, 28)?;
    if !is_sparse(&h) {
        return Err(Error::NotArchive);
    }
    let (hs, cs, bs, nc) = (le16(&h, 8) as u64, le16(&h, 10) as u64, le32(&h, 12) as u64, le32(&h, 20));
    let (mut p, mut at, mut ext) = (hs, 0, vec![]);
    for _ in 0..nc {
        let c = src.get(p, 12)?;
        let (ty, n, tot) = (le16(&c, 0), le32(&c, 4) as u64 * bs, le32(&c, 8) as u64);
        if tot < cs {
            return data("sparse image");
        }
        match ty {
            0xcac1 => ext.push((at, n, Ok(p + cs))),
            0xcac2 => ext.push((at, n, Err(le32(&src.get(p + cs, 4)?, 0)))),
            0xcac3 => ext.push((at, n, Err(0))),
            _ => {}
        }
        if ty != 0xcac4 {
            at += n;
        }
        p += tot;
    }
    ext.retain(|e| e.1 > 0);
    image("Sparse", o, Arc::new(Fill { src, ext, size: at }), vec![])
}

// -------------------------------------------------------------------- dmg

#[derive(Clone, Copy)]
struct DmgBlock {
    kind: u32,
    at: u64,
    len: u64,
    off: u64,
    pack: u64,
}
struct Dmg {
    src: Source,
    base: u64,
    size: u64,
    v: Vec<DmgBlock>,
    cur: std::sync::Mutex<Vec<(u64, Arc<Vec<u8>>)>>,
}
impl Dmg {
    fn unpack(&self, b: &DmgBlock) -> Result<Vec<u8>> {
        if b.len > 1 << 28 || b.pack > 1 << 28 {
            return data("DMG block");
        }
        let p = self.src.get(self.base + b.off, b.pack as usize)?;
        let n = b.len as usize;
        let mut v = Vec::with_capacity(n);
        match b.kind {
            0x80000004 => return adc(&p, n),
            0x80000005 => {
                Inflate::new(ByteIn::new(Box::new(io::Cursor::new(p.get(2..).unwrap_or(b"").to_vec()))), false).take(n as u64).read_to_end(&mut v)?;
            }
            0x80000006 => {
                Bzip2Decoder::new(ByteIn::new(Box::new(io::Cursor::new(p))), 1).take(n as u64).read_to_end(&mut v)?;
            }
            0x80000007 => {
                lzfse_rust::decode_bytes(&p, &mut v).map_err(|_| Error::Data("LZFSE".into()))?;
            }
            0x80000008 => {
                super::xz::XzReader::new(ByteIn::new(Box::new(io::Cursor::new(p)))).take(n as u64).read_to_end(&mut v)?;
            }
            k => return unsup(format!("DMG block type {k:X}")),
        }
        if v.len() != n {
            return data("DMG block");
        }
        Ok(v)
    }
}
impl ReadAt for Dmg {
    fn read_at(&self, off: u64, b: &mut [u8]) -> io::Result<usize> {
        if off >= self.size || b.is_empty() {
            return Ok(0);
        }
        let i = self.v.partition_point(|x| x.at <= off);
        let x = if i > 0 { self.v[i - 1] } else { DmgBlock { kind: 0, at: 0, len: 0, off: 0, pack: 0 } };
        if off >= x.at + x.len {
            let next = self.v.get(i).map_or(self.size, |y| y.at);
            let n = (b.len() as u64).min(next - off) as usize;
            b[..n].fill(0);
            return Ok(n);
        }
        let o = off - x.at;
        let n = (b.len() as u64).min(x.len - o) as usize;
        let b = &mut b[..n];
        match x.kind {
            0 | 2 => {
                b.fill(0);
                Ok(n)
            }
            1 => self.src.read_at(self.base + x.off + o, b),
            _ => {
                let hit = self.cur.lock().unwrap().iter().find(|c| c.0 == x.at).map(|c| c.1.clone());
                let d = match hit {
                    Some(d) => d,
                    None => {
                        let d = Arc::new(self.unpack(&x)?);
                        let mut c = self.cur.lock().unwrap();
                        if c.len() >= 4 {
                            c.remove(0);
                        }
                        c.push((x.at, d.clone()));
                        d
                    }
                };
                b.copy_from_slice(&d[o as usize..o as usize + n]);
                Ok(n)
            }
        }
    }
    fn len(&self) -> u64 {
        self.size
    }
}
pub fn open_dmg(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let k = src.get(src.len().checked_sub(512).ok_or(Error::NotArchive)?, 512)?;
    if &k[..4] != b"koly" {
        return Err(Error::NotArchive);
    }
    let (base, xo, xl) = (be64(&k, 24), be64(&k, 216), be64(&k, 224));
    if xl == 0 || xl > 1 << 28 {
        return unsup("DMG without XML");
    }
    let x = text(&src.get(xo, xl as usize)?);
    let blk = x.split("<key>blkx</key>").nth(1).and_then(|s| s.split("</array>").next()).ok_or(Error::Data("DMG XML".into()))?;
    let mut a = Ranges::new("Dmg");
    let mut whole: Vec<DmgBlock> = vec![];
    let mut wsize = 0;
    for (i, d) in blk.split("<dict>").skip(1).enumerate() {
        let g = |k: &str, t: &str| d.split(&format!("<key>{k}</key>")).nth(1).and_then(|s| s.split(&format!("<{t}>")).nth(1)).and_then(|s| s.split(&format!("</{t}>")).next());
        let name = g("Name", "string").or_else(|| g("CFName", "string")).unwrap_or("").replace("&amp;", "&");
        let b = unb64(g("Data", "data").ok_or(Error::Data("DMG XML".into()))?);
        if b.get(..4) != Some(b"mish") {
            return data("DMG block table");
        }
        let (first, cnt, dof) = (be64(&b, 8), be64(&b, 16), be64(&b, 24));
        let mut v = vec![];
        for e in b.get(204..).unwrap_or(b"").chunks_exact(40).take(be32(&b, 200) as usize) {
            let (kind, s, n, o, p) = (be32(e, 0), be64(e, 8), be64(e, 16), be64(e, 24), be64(e, 32));
            if kind == !0 {
                break;
            }
            if kind == 0x7ffffffe {
                continue;
            }
            v.push(DmgBlock { kind, at: s.saturating_mul(512), len: n.saturating_mul(512), off: dof.wrapping_add(o), pack: p });
        }
        v.retain(|x| x.len > 0);
        v.sort_by_key(|x| x.at);
        whole.extend(v.iter().map(|x| DmgBlock { at: x.at + first * 512, ..*x }));
        wsize = wsize.max((first + cnt) * 512);
        let s: Source = Arc::new(Dmg { src: src.clone(), base, size: cnt.saturating_mul(512), v, cur: Default::default() });
        let ext = if name.contains("Apple_HFS") { ".hfs" } else if name.contains("Apple_APFS") { ".apfs" } else { "" };
        let mut nm = name.split(" (").next().unwrap_or("").trim().replace('/', "_");
        if nm.is_empty() {
            nm = "part".into();
        }
        if ext == ".hfs" {
            a.main = Some(a.items.len());
        }
        a.add(Entry::file(format!("{i}.{nm}{ext}"), s.len()), Some(s));
    }
    let _ = (whole, wsize);
    a.done()
}
pub fn unb64(s: &str) -> Vec<u8> {
    let (mut acc, mut n, mut o) = (0u32, 0, vec![]);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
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
