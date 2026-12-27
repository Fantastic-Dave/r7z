//! Archives that are not from games: cabinets, LHA, ARJ, ZOO, ar, cpio, xar,
//! asar, mar, ALZ, EGG, and formats around a single file.
use super::super::cab::Cab;
use super::super::small::crc16;
use super::*;
use crate::codec::lzpack::*;
use crate::codec::ppmd;
use crate::hash::{show, Hasher};
use std::collections::{BTreeMap, HashSet};

pub fn create(kind: &str, o: &mut Out, mut v: Vec<File>) -> Result<()> {
    match kind {
        "Cab" => cab(o, v),
        "Lzh" => lzh(o, v),
        "Arj" => arj(o, v),
        "Zoo" => zoo(o, v),
        "Ar" => ar(o, v),
        "Cpio" => cpio(o, v),
        "Xar" => xar(o, v),
        "Asar" => asar(o, v),
        "Mar" => mar(o, v),
        "Alz" => alz(o, v),
        "Egg" => egg(o, v),
        "UUencode" | "yEnc" => mail(kind, o, v),
        _ => {
            if v.len() != 1 {
                return msg(format!("{kind} archives can contain only one file"));
            }
            single(kind, o, v.remove(0))
        }
    }
}
fn unix(e: &Entry) -> u32 {
    to_unix(e.mtime.unwrap_or_else(now)).0.clamp(0, u32::MAX as i64) as u32
}
fn mode(e: &Entry) -> u32 {
    let kind = if e.is_dir { 0o040000 } else if e.symlink.is_some() { 0o120000 } else { 0o100000 };
    match e.mode {
        Some(m) if m & 0o170000 != 0 => m,
        Some(m) => m & 0o7777 | kind,
        None if e.symlink.is_some() => 0o120777,
        None if e.is_dir => 0o040755,
        None => 0o100644,
    }
}
fn no_links(v: &[File], kind: &str) -> Result<()> {
    match v.iter().find(|f| f.e.symlink.is_some()) {
        Some(f) => msg(format!("{}: {kind} archives cannot hold links", f.path)),
        None => Ok(()),
    }
}
fn lzh_with(bits: u32, window: usize, level: u32, threads: usize) -> impl FnMut(&mut dyn Read, &mut dyn std::io::Write) -> Result<()> {
    move |r, w| {
        let mut z = LzhEnc::new(bits, window, level, threads);
        loop {
            let b = read_chunk(r, z.portion())?;
            if b.is_empty() {
                break;
            }
            w.write_all(&z.pack(&b))?;
        }
        Ok(w.write_all(&z.finish())?)
    }
}
fn deflate_with(level: u32, threads: usize) -> impl FnMut(&mut dyn Read, &mut dyn std::io::Write) -> Result<()> {
    move |r, w| deflate::deflate(deflate::DeflateProps::level(level, false), threads, r, w)
}

// ---------------------------------------------------------------- cabinets

enum CabKind {
    Store,
    Zip,
    Lzx(u32),
}
/// Files go into folders, each compressed as one: small enough that taking
/// out one file stays quick.
const FOLDER: u64 = 32 << 20;
fn cab(o: &mut Out, mut v: Vec<File>) -> Result<()> {
    no_links(&v, "Cab")?;
    let old = o.old.and_then(|a| a.as_any().downcast_ref::<Cab>());
    if old.is_some_and(|c| c.parts() > 1) {
        return msg("this cabinet is part of a set; extract it and make a new one");
    }
    let m = o.o.methods.first();
    let name = o.o.get("kind").map(str::to_lowercase).or(m.map(|m| m.name.to_lowercase())).unwrap_or_default();
    let (name, size) = name.split_once(':').map_or((&*name, None), |x| (x.0, x.1.parse::<u32>().ok()));
    let level = o.o.level;
    let kind = match name {
        _ if level == 0 => CabKind::Store,
        "" | "lzx" => match size.unwrap_or(if level < 3 { 18 } else { 21 }) {
            b @ 15..=21 => CabKind::Lzx(b),
            _ => return msg("the window of LZX is 15 to 21 bits"),
        },
        "mszip" | "deflate" => CabKind::Zip,
        "copy" | "none" | "store" => CabKind::Store,
        x => return msg(format!("cabinets cannot be compressed with {x}; possible are LZX, MSZip and Copy")),
    };
    let threads = o.o.threads.max(1);
    if v.len() > 65535 {
        return msg("a cabinet cannot hold more than 65535 files");
    }
    let ext = |p: &str| base(p).rsplit_once('.').map_or(String::new(), |x| x.1.to_lowercase());
    if old.is_none() {
        // Like next to like.
        v.sort_by_cached_key(|f| ext(&f.path));
    }
    let len = |f: &File| match &f.src {
        ItemSrc::File(p) => std::fs::metadata(p).map_or(0, |m| m.len()),
        _ => f.e.size.unwrap_or(0),
    };
    let mut groups: Vec<Vec<usize>> = vec![];
    let mut room = 0;
    let prog = |f: &File| matches!(&*ext(&f.path), "exe" | "dll" | "sys" | "ocx" | "efi" | "cpl" | "drv" | "scr");
    for (i, f) in v.iter().enumerate() {
        let n = len(f);
        if n >= 1 << 31 {
            return msg(format!("{}: a cabinet cannot hold files of 2 GB and more", f.path));
        }
        // Programs are treated apart, so their folder holds nothing else.
        let new = groups.last().is_none_or(|g| n > room || prog(&v[*g.last().unwrap()]) != prog(f));
        if new {
            groups.push(vec![]);
            room = FOLDER;
        }
        room = room.saturating_sub(n);
        groups.last_mut().unwrap().push(i);
    }
    if groups.len() > 65000 {
        return msg("too large for a cabinet");
    }
    let mut names = vec![];
    for f in &v {
        let n = f.path.replace('/', "\\").into_bytes();
        if n.len() > 255 {
            return msg(format!("{}: the name is too long for a cabinet", f.path));
        }
        names.push(n);
    }
    let folders = 36u64;
    let files = folders + groups.len() as u64 * 8;
    let data = files + names.iter().map(|n| n.len() as u64 + 17).sum::<u64>();
    o.zeros(data)?;
    let mut fo = vec![];
    let mut fi = vec![];
    // The old folder that is being read, and how far.
    let mut from: Option<(usize, u64, Rd)> = None;
    for (g, list) in groups.iter().enumerate() {
        let start = o.at;
        let mut blocks = 0usize;
        let mut off = 0u64;
        let e8 = prog(&v[list[0]]);
        let mut lzx = if let CabKind::Lzx(b) = kind { Some(LzxEnc::new(b, level, threads, e8)) } else { None };
        let portion = lzx.as_ref().map_or(32768 * 8 * threads, |l| l.portion());
        let mut hist: Vec<u8> = vec![];
        let mut buf: Vec<u8> = vec![];
        let mut flush = |o: &mut Out, buf: Vec<u8>| -> Result<()> {
            let sizes: Vec<usize> = buf.chunks(32768).map(|c| c.len()).collect();
            let z: Vec<Vec<u8>> = match (&mut lzx, &kind) {
                (Some(l), _) => l.pack(buf),
                (_, CabKind::Zip) => {
                    let h = hist.len();
                    let all = [std::mem::take(&mut hist), buf].concat();
                    let at: Vec<usize> = (h..all.len()).step_by(32768).collect();
                    let p = deflate::DeflateProps::level(level, false);
                    let z = each(&at, threads, |&a| {
                        let lo = a.saturating_sub(32768);
                        let mut z = b"CK".to_vec();
                        z.extend(deflate::encode_chunk(&all[lo..(a + 32768).min(all.len())], a - lo, p, true));
                        Ok(z)
                    })?;
                    hist = all[all.len().saturating_sub(32768)..].to_vec();
                    z
                }
                _ => buf.chunks(32768).map(|c| c.to_vec()).collect(),
            };
            for (z, n) in z.into_iter().zip(sizes) {
                blocks += 1;
                if blocks > 65535 {
                    return msg("too much data for one folder of a cabinet");
                }
                let mut h = [0; 8];
                h[4..6].copy_from_slice(&(z.len() as u16).to_le_bytes());
                h[6..].copy_from_slice(&(n as u16).to_le_bytes());
                let s = cab_sum(&h[4..], cab_sum(&z, 0));
                h[..4].copy_from_slice(&s.to_le_bytes());
                o.put(&h)?;
                o.put(&z)?;
            }
            Ok(())
        };
        for &i in list {
            let f = &v[i];
            o.p.start(&f.path);
            let begin = off;
            let mut own: Rd;
            let mut left = u64::MAX;
            let r: &mut dyn Read = match (old, f.kept) {
                (Some(c), Some(k)) => {
                    // Folders are read once from front to back, not once a file.
                    let (fo, at) = c.place(k);
                    if !matches!(&from, Some((x, p, _)) if *x == fo && *p <= at) {
                        from = Some((fo, 0, c.whole(fo)?));
                    }
                    let x = from.as_mut().unwrap();
                    let skip = at - x.1;
                    if std::io::copy(&mut (&mut x.2).take(skip), &mut std::io::sink())? != skip {
                        return Err(Error::Data("the old cabinet ends early".into()));
                    }
                    left = f.e.size.unwrap_or(0);
                    x.1 = at + left;
                    &mut x.2
                }
                _ => {
                    own = open_src(&f.src, o.old)?;
                    &mut own
                }
            };
            loop {
                let want = ((portion - buf.len()) as u64).min(left) as usize;
                let b = read_chunk(r, want.min(1 << 20))?;
                if b.is_empty() {
                    if left != u64::MAX && left > 0 {
                        return Err(Error::Data("the old cabinet ends early".into()));
                    }
                    break;
                }
                if left != u64::MAX {
                    left -= b.len() as u64;
                }
                off += b.len() as u64;
                o.p.advance(b.len() as u64)?;
                buf.extend(b);
                if buf.len() == portion {
                    flush(o, std::mem::take(&mut buf))?;
                }
            }
            let n = off - begin;
            if n >= 1 << 31 {
                return msg(format!("{}: a cabinet cannot hold files of 2 GB and more", f.path));
            }
            let e = &f.e;
            let mut a = (e.attrib.unwrap_or(0) & 0x27) as u16;
            if e.mode.is_some_and(|m| m & 0o111 != 0) {
                a |= 0x40;
            }
            if !names[i].is_ascii() {
                a |= 0x80;
            }
            let t = to_dos(e.mtime.unwrap_or_else(now));
            fi.extend(n32(n)?);
            fi.extend(n32(begin)?);
            fi.extend((g as u16).to_le_bytes());
            fi.extend(((t >> 16) as u16).to_le_bytes());
            fi.extend((t as u16).to_le_bytes());
            fi.extend((if a == 0 { 0x20 } else { a }).to_le_bytes());
            fi.extend(&names[i]);
            fi.push(0);
        }
        if !buf.is_empty() {
            flush(o, buf)?;
        }
        fo.extend(n32(start)?);
        fo.extend((blocks as u16).to_le_bytes());
        fo.extend(match kind {
            CabKind::Store => 0u16,
            CabKind::Zip => 1,
            CabKind::Lzx(b) => 3 | (b as u16) << 8,
        }.to_le_bytes());
    }
    let mut h = b"MSCF\0\0\0\0".to_vec();
    h.extend(n32(o.at)?);
    h.extend([0; 4]);
    h.extend(n32(files)?);
    h.extend([0, 0, 0, 0, 3, 1]);
    h.extend((groups.len() as u16).to_le_bytes());
    h.extend((v.len() as u16).to_le_bytes());
    h.extend([0; 6]);
    h.extend(fo);
    h.extend(fi);
    o.patch(0, &h)
}
fn cab_sum(b: &[u8], mut s: u32) -> u32 {
    let mut c = b.chunks_exact(4);
    for w in &mut c {
        s ^= le32(w, 0);
    }
    s ^ c.remainder().iter().fold(0, |a, x| a << 8 | *x as u32)
}

// --------------------------------------------------------------------- LHA

fn lzh(o: &mut Out, v: Vec<File>) -> Result<()> {
    let level = o.o.level;
    let ver = o.version(None, if level >= 7 { 7 } else { 5 }, &[5, 6, 7])?;
    let bits = [13, 15, 16][ver as usize - 5];
    let threads = o.o.threads;
    let dirs = std::mem::take(&mut o.folders);
    for f in dirs.iter().chain(&v) {
        let at = o.at;
        let link = f.e.symlink.as_ref();
        let head = |method: &[u8], packed: u64, size: u64, crc: u16| -> Result<Vec<u8>> {
            let (dir, name) = if f.e.is_dir { (&*f.path, "") } else { cut(&f.path) };
            let mut h = vec![0, 0];
            h.extend(method);
            h.extend(n32(packed)?);
            h.extend(n32(size)?);
            h.extend(unix(&f.e).to_le_bytes());
            h.extend([0x20, 2]);
            h.extend(crc.to_le_bytes());
            h.push(b'U');
            let mut ext = |t: u8, b: &[u8]| -> Result<()> {
                let n = u16::try_from(b.len() + 3).map_err(|_| Error::Msg(format!("{}: the name is too long", f.path)))?;
                h.extend(n.to_le_bytes());
                h.push(t);
                h.extend(b);
                Ok(())
            };
            ext(0, &[0, 0])?;
            let name = link.map_or(name.to_string(), |l| format!("{name}|{l}"));
            if !f.e.is_dir {
                ext(1, name.as_bytes())?;
            }
            if !dir.is_empty() {
                let mut d: Vec<u8> = dir.bytes().map(|b| if b == b'/' { 0xff } else { b }).collect();
                d.push(0xff);
                ext(2, &d)?;
            }
            ext(0x50, &(mode(&f.e) as u16).to_le_bytes())?;
            h.extend([0, 0]);
            // The first byte must not be zero: that is the end.
            if h.len() % 256 == 0 {
                h.push(0);
            }
            let n = u16::try_from(h.len()).map_err(|_| Error::Msg(format!("{}: the name is too long", f.path)))?;
            h[..2].copy_from_slice(&n.to_le_bytes());
            let c = crc16(0, &h);
            h[27..29].copy_from_slice(&c.to_le_bytes());
            Ok(h)
        };
        if f.e.is_dir || link.is_some() {
            o.put(&head(b"-lhd-", 0, 0, 0)?)?;
            continue;
        }
        let room = head(b"-lh0-", 0, 0, 0)?;
        o.put(&room)?;
        let mut crc = 0;
        let (n, p, small) = o.squeeze(f, level > 0, &mut |b| crc = crc16(crc, b), &mut lzh_with(bits, 1 << bits, level, threads))?;
        let m = if small { [b"-lh5-", b"-lh6-", b"-lh7-"][ver as usize - 5] } else { b"-lh0-" };
        o.patch(at, &head(m, p, n, crc)?)?;
    }
    o.put(&[0])
}

// --------------------------------------------------------------------- ARJ

fn arj(o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, "Arj")?;
    let level = o.o.level;
    let threads = o.o.threads;
    let wrap = |b: Vec<u8>| -> Vec<u8> {
        let mut h = vec![0x60, 0xea];
        h.extend((b.len() as u16).to_le_bytes());
        h.extend(&b);
        h.extend(crc32fast::hash(&b).to_le_bytes());
        h.extend([0, 0]);
        h
    };
    let t = unix(&Entry::default());
    let mut h = vec![30, 11, 1, 2, 0x10, 0, 2, 0];
    h.extend(words(&[t, t, 0, 0]));
    h.extend([0; 6]);
    h.extend(b"archive.arj\0\0");
    o.put(&wrap(h))?;
    let dirs = std::mem::take(&mut o.folders);
    for f in dirs.iter().chain(&v) {
        if f.path.len() > 2000 {
            return msg(format!("{}: the name is too long", f.path));
        }
        let head = |method: u8, packed: u64, size: u64, crc: u32| -> Result<Vec<u8>> {
            let mut h = vec![30, 11, 1, 2, 0x10, method, if f.e.is_dir { 3 } else { 0 }, 0];
            h.extend(unix(&f.e).to_le_bytes());
            h.extend(n32(packed)?);
            h.extend(n32(size)?);
            h.extend(crc.to_le_bytes());
            h.extend(((f.path.len() - base(&f.path).len()) as u16).to_le_bytes());
            h.extend((mode(&f.e) as u16 & 0o7777).to_le_bytes());
            h.extend([0, 0]);
            h.extend(f.path.as_bytes());
            h.extend([0, 0]);
            Ok(wrap(h))
        };
        let at = o.at;
        o.put(&head(0, 0, 0, 0)?)?;
        if f.e.is_dir {
            continue;
        }
        let mut crc = crc32fast::Hasher::new();
        let (n, p, small) = o.squeeze(f, level > 0, &mut |b| crc.update(b), &mut lzh_with(15, 26624, level, threads))?;
        o.patch(at, &head(small as u8, p, n, crc.finalize())?)?;
    }
    o.put(&[0x60, 0xea, 0, 0])
}

// --------------------------------------------------------------------- ZOO

fn zoo(o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, "Zoo")?;
    let level = o.o.level;
    let threads = o.o.threads;
    let mut h = b"ZOO 2.10 Archive.\x1a\0\0".to_vec();
    h.extend(words(&[0xfdc4_a7dc, 42, 42u32.wrapping_neg()]));
    h.extend([2, 0, 1, 0, 0, 0, 0, 0, 0, 1]);
    o.put(&h)?;
    let entry = |f: Option<&File>, next: u64, at: u64, packed: u64, size: u64, crc: u16, method: u8| -> Result<Vec<u8>> {
        let mut h = 0xfdc4_a7dcu32.to_le_bytes().to_vec();
        h.extend([2, method]);
        h.extend(n32(next)?);
        h.extend(n32(at)?);
        let t = f.map_or(0, |f| to_dos(f.e.mtime.unwrap_or_else(now)));
        h.extend(((t >> 16) as u16).to_le_bytes());
        h.extend((t as u16).to_le_bytes());
        h.extend(crc.to_le_bytes());
        h.extend(n32(size)?);
        h.extend(n32(packed)?);
        h.extend(if method == 2 { [2, 1] } else { [1, 0] });
        h.extend([0; 8]);
        let (dir, name) = f.map_or(("", ""), |f| cut(&f.path));
        // An old name for old programs; the full one follows.
        let mut s: Vec<u8> = name.bytes().filter(|b| b.is_ascii_graphic()).take(12).collect();
        s.resize(13, 0);
        h.extend(s);
        let long = |s: &str| -> Result<Vec<u8>> {
            if s.is_empty() {
                return Ok(vec![]);
            }
            if s.len() > 254 {
                return msg(format!("{s}: the name is too long"));
            }
            Ok([s.as_bytes(), &[0]].concat())
        };
        let (name, dir) = (long(name)?, long(dir)?);
        let var = 2 + name.len() + dir.len() + 8;
        h.extend((var as u16).to_le_bytes());
        h.push(127);
        h.extend([0, 0]);
        h.extend([name.len() as u8, dir.len() as u8]);
        h.extend(name);
        h.extend(dir);
        // System, rights, version flag, version
        let m = f.map_or(0, |f| mode(&f.e) & 0o777);
        h.extend([0, 0, m as u8, (m >> 8) as u8, 0x40, 0, 0, 0]);
        let c = crc16(0, &h);
        h[54..56].copy_from_slice(&c.to_le_bytes());
        Ok(h)
    };
    for f in &v {
        let at = o.at;
        o.put(&entry(Some(f), 0, 0, 0, 0, 0, 0)?)?;
        o.put(b"@)#(\0")?;
        let data = o.at;
        let mut crc = 0;
        let mut z = lzh_with(13, 1 << 13, level, threads);
        // A block of no codes marks the end here.
        let (n, p, small) = o.squeeze(f, level > 0, &mut |b| crc = crc16(crc, b), &mut |r, w| {
            z(r, w)?;
            Ok(w.write_all(&[0; 3])?)
        })?;
        let next = o.at;
        o.patch(at, &entry(Some(f), next, data, p, n, crc, if small { 2 } else { 0 })?)?;
    }
    o.put(&entry(None, 0, 0, 0, 0, 0, 0)?)
}

// ---------------------------------------------------------------- ar, cpio

fn owner(o: &Out, f: &File) -> [u32; 5] {
    o.record(f).filter(|r| r.len() == 20).map_or([0; 5], |r| std::array::from_fn(|i| le32(r, i * 4)))
}
fn ar(o: &mut Out, mut v: Vec<File>) -> Result<()> {
    no_links(&v, "Ar")?;
    if o.head() == b"index" {
        return msg("this library has a list of its symbols, which would no longer be right; use ar and ranlib");
    }
    let deb = v.iter().any(|f| f.path == "debian-binary");
    if deb {
        // dpkg wants them in this order.
        v.sort_by_key(|f| ["debian-binary", "control.tar", "data.tar"].iter().position(|n| f.path.starts_with(n)).unwrap_or(9));
    }
    o.put(b"!<arch>\n")?;
    let mut long = String::new();
    let mut names = vec![];
    let mut seen = HashSet::new();
    for f in &v {
        let b = base(&f.path);
        if !seen.insert(b) {
            return msg(format!("{b}: the archive would hold two files of this name"));
        }
        names.push(if deb && b.len() <= 16 {
            b.to_string()
        } else if b.len() > 15 || b.starts_with("#1/") {
            let at = long.len();
            long += &format!("{b}/\n");
            format!("/{at}")
        } else {
            format!("{b}/")
        });
    }
    if !long.is_empty() {
        o.put(format!("{:<48}{:<10}`\n", "//", long.len()).as_bytes())?;
        o.put(long.as_bytes())?;
        if long.len() % 2 == 1 {
            o.put(b"\n")?;
        }
    }
    for (f, name) in v.iter().zip(names) {
        let w = owner(o, f);
        let head = |n: u64| -> Result<Vec<u8>> {
            let h = format!("{name:<16}{:<12}{:<6}{:<6}{:<8o}{n:<10}`\n", unix(&f.e), w[0], w[1], mode(&f.e));
            if h.len() != 60 { msg(format!("{}: too large for this format", f.path)) } else { Ok(h.into_bytes()) }
        };
        let at = o.at;
        o.put(&head(0)?)?;
        let n = o.store(f, &mut |_| {})?;
        o.patch(at, &head(n)?)?;
        if n % 2 == 1 {
            o.put(b"\n")?;
        }
    }
    Ok(())
}
fn cpio(o: &mut Out, v: Vec<File>) -> Result<()> {
    let mut dirs = std::mem::take(&mut o.folders);
    dirs.extend(v);
    // A folder has to come before what is in it.
    let mut order: Vec<usize> = (0..dirs.len()).collect();
    if o.old.is_none() {
        order.sort_by(|a, b| dirs[*a].path.cmp(&dirs[*b].path));
    } else {
        order.sort_by_key(|i| dirs[*i].like.unwrap_or(usize::MAX));
    }
    let head = |ino: u32, f: Option<&File>, w: [u32; 5], size: u32| {
        let name = f.map_or("TRAILER!!!", |f| &f.path);
        let (m, t, links) = f.map_or((0, 0, 1), |f| (mode(&f.e), unix(&f.e), 1 + f.e.is_dir as u32));
        let mut h = b"070701".to_vec();
        for x in [ino, m, w[0], w[1], links, t, size, 0, 0, w[2], w[3], name.len() as u32 + 1, 0] {
            h.extend(format!("{x:08X}").bytes());
        }
        h.extend(name.bytes());
        h.push(0);
        h.resize(h.len().next_multiple_of(4), 0);
        h
    };
    for (n, i) in order.into_iter().enumerate() {
        let f = &dirs[i];
        let w = owner(o, f);
        let ino = n as u32 + 1;
        if let Some(l) = &f.e.symlink {
            o.put(&head(ino, Some(f), w, l.len() as u32))?;
            o.put(l.as_bytes())?;
        } else {
            let at = o.at;
            o.put(&head(ino, Some(f), w, 0))?;
            if !f.e.is_dir {
                let n = o.store(f, &mut |_| {})?;
                o.patch(at, &head(ino, Some(f), w, le32(&n32(n)?, 0)))?;
            }
        }
        o.align(4)?;
    }
    o.put(&head(0, None, [0; 5], 0))?;
    o.align(512)
}

// --------------------------------------------------------- xar, asar, mar

#[derive(Default)]
struct Tree {
    kids: BTreeMap<String, Tree>,
    /// Number of the file, or of the folder
    file: Option<usize>,
    dir: Option<usize>,
}
fn tree(dirs: &[File], v: &[File]) -> Result<Tree> {
    let mut t = Tree::default();
    for (l, dir) in [(dirs, true), (v, false)] {
        for (i, f) in l.iter().enumerate() {
            let mut x = &mut t;
            for p in f.path.split('/').filter(|p| !p.is_empty()) {
                if x.file.is_some() {
                    return msg(format!("{}: a file and a folder have the same name", f.path));
                }
                x = x.kids.entry(p.into()).or_default();
            }
            if dir {
                x.dir = Some(i);
            } else if !x.kids.is_empty() || x.dir.is_some() || x.file.replace(i).is_some() {
                return msg(format!("{}: two files have the same name", f.path));
            }
        }
    }
    Ok(t)
}
fn xar(o: &mut Out, v: Vec<File>) -> Result<()> {
    if o.old.is_some_and(|a| a.info().iter().any(|p| p.0 == "Signed")) {
        return msg("this package is signed; a change would make the signature invalid. Extract it and make a new one");
    }
    let dirs = std::mem::take(&mut o.folders);
    let t = tree(&dirs, &v)?;
    let level = o.o.level;
    let threads = o.o.threads;
    // The table comes first but is known last; the files wait in a file.
    let mut heap = o.spool()?;
    heap.put(&[0; 20])?;
    struct Done {
        at: u64,
        n: u64,
        p: u64,
        z: bool,
        sums: [String; 2],
    }
    let mut done = vec![];
    for f in &v {
        if f.e.symlink.is_some() {
            done.push(None);
            continue;
        }
        let at = heap.at;
        let mut a = Hasher::new("SHA1").unwrap();
        // zlib around deflate, with its sum
        let (n, p, z) = heap.squeeze(f, level > 0, &mut |b| a.update(b), &mut |r, w| {
            w.write_all(&[0x78, 0x9c])?;
            let mut s = (1u32, 0u32);
            struct S<'a>(&'a mut dyn Read, &'a mut (u32, u32));
            impl Read for S<'_> {
                fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                    let n = self.0.read(b)?;
                    for c in b[..n].chunks(3800) {
                        for x in c {
                            self.1.0 += *x as u32;
                            self.1.1 += self.1.0;
                        }
                        self.1.0 %= 65521;
                        self.1.1 %= 65521;
                    }
                    Ok(n)
                }
            }
            deflate_with(level, threads)(&mut S(r, &mut s), w)?;
            Ok(w.write_all(&(s.1 << 16 | s.0).to_be_bytes())?)
        })?;
        let mut b = Hasher::new("SHA1").unwrap();
        heap.reread(at, p, &mut |x| b.update(x))?;
        done.push(Some(Done { at, n, p, z, sums: [show(&b.finish()).to_lowercase(), show(&a.finish()).to_lowercase()] }));
    }
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let iso = |t: FileTime| {
        let (s, _) = to_unix(t);
        let (y, m, d) = civil(s.div_euclid(86400));
        let r = s.rem_euclid(86400);
        format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", r / 3600, r / 60 % 60, r % 60)
    };
    fn walk(t: &Tree, id: &mut u32, out: &mut String, one: &dyn Fn(&Tree, &mut String)) {
        for (n, k) in &t.kids {
            *id += 1;
            *out += &format!("<file id=\"{id}\"><name>{}</name>", n.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"));
            one(k, out);
            walk(k, id, out, one);
            *out += "</file>\n";
        }
    }
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xar><toc><checksum style=\"sha1\"><offset>0</offset><size>20</size></checksum>\n");
    x += &format!("<creation-time>{}</creation-time>\n", iso(now()).trim_end_matches('Z'));
    walk(&t, &mut 0, &mut x, &|k, out| {
        let e = match (k.file, k.dir) {
            (Some(i), _) => Some(&v[i].e),
            (_, Some(i)) => Some(&dirs[i].e),
            _ => None,
        };
        if let Some(e) = e {
            *out += &format!("<mode>{:04o}</mode>", mode(e) & 0o7777);
            if let Some(t) = e.mtime {
                *out += &format!("<mtime>{}</mtime>", iso(t));
            }
            for (k, s) in [("user", &e.user), ("group", &e.group)] {
                if !s.is_empty() {
                    *out += &format!("<{k}>{}</{k}>", esc(s));
                }
            }
        }
        let Some(i) = k.file else { return *out += "<type>directory</type>" };
        match &done[i] {
            None => *out += &format!("<type>symlink</type><link type=\"file\">{}</link>", esc(v[i].e.symlink.as_deref().unwrap_or(""))),
            Some(d) => {
                *out += &format!(
                    "<type>file</type><data><length>{}</length><offset>{}</offset><size>{}</size><encoding style=\"application/{}\"/><archived-checksum style=\"sha1\">{}</archived-checksum><extracted-checksum style=\"sha1\">{}</extracted-checksum></data>",
                    d.p, d.at, d.n, if d.z { "x-gzip" } else { "octet-stream" }, d.sums[0], d.sums[1]
                )
            }
        }
    });
    x += "</toc></xar>\n";
    let z = zlib(x.as_bytes(), 9)?;
    let mut h = b"xar!\0\x1c\0\x01".to_vec();
    h.extend((z.len() as u64).to_be_bytes());
    h.extend((x.len() as u64).to_be_bytes());
    h.extend(1u32.to_be_bytes());
    let mut s = Hasher::new("SHA1").unwrap();
    s.update(&z);
    heap.patch(0, &s.finish())?;
    let heap = heap.close()?;
    o.put(&h)?;
    o.put(&z)?;
    o.append(heap)
}
fn asar(o: &mut Out, v: Vec<File>) -> Result<()> {
    let dirs = std::mem::take(&mut o.folders);
    let t = tree(&dirs, &v)?;
    const BLOCK: u64 = 4 << 20;
    let mut sizes: Vec<u64> = v.iter().map(|f| match &f.src {
        ItemSrc::File(p) => std::fs::metadata(p).map_or(0, |m| m.len()),
        _ => f.e.size.unwrap_or(0),
    }).collect();
    let outside = |f: &File| f.kept.is_some() && f.e.method == "?";
    let mut sums: Vec<(String, Vec<String>)> = sizes.iter().map(|n| ("0".repeat(64), vec!["0".repeat(64); n.div_ceil(BLOCK) as usize])).collect();
    let quote = |s: &str| {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '"' | '\\' => { o.push('\\'); o.push(c) }
                c if c < ' ' => o += &format!("\\u{:04x}", c as u32),
                c => o.push(c),
            }
        }
        o + "\""
    };
    fn walk(t: &Tree, out: &mut String, quote: &dyn Fn(&str) -> String, one: &mut dyn FnMut(usize) -> String, order: &mut Vec<usize>) {
        *out += "{\"files\":{";
        for (i, (n, k)) in t.kids.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            *out += &quote(n);
            out.push(':');
            match k.file {
                Some(f) => {
                    order.push(f);
                    *out += &one(f);
                }
                None => walk(k, out, quote, one, order),
            }
        }
        *out += "}}";
    }
    let json = |sizes: &[u64], sums: &[(String, Vec<String>)]| {
        let (mut s, mut order, mut at) = (String::new(), vec![], 0u64);
        walk(&t, &mut s, &quote, &mut |i| {
            let f = &v[i];
            if let Some(l) = &f.e.symlink {
                // Counted from the top of the archive.
                let mut p: Vec<&str> = f.path.split('/').collect();
                p.pop();
                for x in l.split('/') {
                    match x {
                        "." | "" => {}
                        ".." => { p.pop(); }
                        x => p.push(x),
                    }
                }
                return format!("{{\"link\":{}}}", quote(&p.join("/")));
            }
            if outside(f) {
                return format!("{{\"size\":{},\"unpacked\":true}}", sizes[i]);
            }
            let r = format!(
                "{{\"size\":{},\"integrity\":{{\"algorithm\":\"SHA256\",\"hash\":\"{}\",\"blockSize\":{BLOCK},\"blocks\":[{}]}},\"offset\":\"{at}\"{}}}",
                sizes[i], sums[i].0, sums[i].1.iter().map(|b| format!("\"{b}\"")).collect::<Vec<_>>().join(","),
                if mode(&f.e) & 0o100 != 0 && f.e.mode.is_some() { ",\"executable\":true" } else { "" }
            );
            at += sizes[i];
            r
        }, &mut order);
        (s, order)
    };
    let head = |s: &str| -> Result<Vec<u8>> {
        let n = s.len().next_multiple_of(4) as u64;
        let mut h = words(&[4]);
        for x in [n + 8, n + 4, s.len() as u64] {
            h.extend(n32(x)?);
        }
        h.extend(s.as_bytes());
        h.resize(16 + n as usize, 0);
        Ok(h)
    };
    let (s, order) = json(&sizes, &sums);
    let first = head(&s)?;
    o.put(&first)?;
    for i in order {
        let f = &v[i];
        if f.e.symlink.is_some() || outside(f) {
            continue;
        }
        let mut all = Hasher::new("SHA256").unwrap();
        let mut one = Hasher::new("SHA256").unwrap();
        let (mut in_block, mut blocks) = (0, vec![]);
        let n = o.store(f, &mut |mut b| {
            all.update(b);
            while !b.is_empty() {
                let k = b.len().min((BLOCK - in_block) as usize);
                one.update(&b[..k]);
                in_block += k as u64;
                if in_block == BLOCK {
                    blocks.push(show(&std::mem::replace(&mut one, Hasher::new("SHA256").unwrap()).finish()).to_lowercase());
                    in_block = 0;
                }
                b = &mut b[k..];
            }
        })?;
        if in_block > 0 {
            blocks.push(show(&one.finish()).to_lowercase());
        }
        if n != sizes[i] {
            return msg(format!("{}: the file changed while it was read", f.path));
        }
        sums[i] = (show(&all.finish()).to_lowercase(), blocks);
        sizes[i] = n;
    }
    o.patch(0, &head(&json(&sizes, &sums).0)?)
}
fn mar(o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, "Mar")?;
    o.put(b"MAR1")?;
    o.zeros(4 + 8 + 8)?;
    let mut t = vec![];
    for f in &v {
        let at = o.at;
        let n = o.store(f, &mut |_| {})?;
        for x in [at, n, mode(&f.e) as u64 & 0o777] {
            t.extend(n32(x)?.iter().rev());
        }
        t.extend(f.path.as_bytes());
        t.push(0);
    }
    let at = o.at;
    o.put(&(t.len() as u32).to_be_bytes())?;
    o.put(&t)?;
    let mut h: Vec<u8> = n32(at)?.iter().rev().copied().collect();
    h.extend(o.at.to_be_bytes());
    o.patch(4, &h)
}

// ---------------------------------------------------------------- ALZ, EGG

fn alz(o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, "Alz")?;
    let level = o.o.level;
    let threads = o.o.threads;
    o.put(b"ALZ\x01\x0a\0\0\0")?;
    let dirs = std::mem::take(&mut o.folders);
    for f in dirs.iter().chain(&v) {
        // Names are in the Korean code page.
        let (name, _, bad) = encoding_rs::EUC_KR.encode(&f.path);
        if bad {
            return msg(format!("{}: ALZ archives cannot hold this name", f.path));
        }
        let head = |z: bool, crc: u32, p: u64, n: u64| {
            let mut h = b"BLZ\x01".to_vec();
            h.extend((name.len() as u16).to_le_bytes());
            h.push(if f.e.is_dir { 0x10 } else { 0x20 | (f.e.attrib.unwrap_or(0) & 7) as u8 });
            h.extend(to_dos(f.e.mtime.unwrap_or_else(now)).to_le_bytes());
            if f.e.is_dir {
                h.extend([0, 0]);
            } else {
                // Sizes of eight bytes
                h.extend([0x80, 0, if z { 2 } else { 0 }, 0]);
                h.extend(crc.to_le_bytes());
                h.extend(p.to_le_bytes());
                h.extend(n.to_le_bytes());
            }
            h.extend(&name[..]);
            h
        };
        let at = o.at;
        o.put(&head(false, 0, 0, 0))?;
        if f.e.is_dir {
            continue;
        }
        let mut crc = crc32fast::Hasher::new();
        let (n, p, z) = o.squeeze(f, level > 0, &mut |b| crc.update(b), &mut deflate_with(level, threads))?;
        o.patch(at, &head(z, crc.finalize(), p, n))?;
    }
    o.put(b"CLZ\x01\0\0\0\0\0\0\0\0CLZ\x02")
}
fn egg(o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, "Egg")?;
    let level = o.o.level;
    let threads = o.o.threads;
    const END: [u8; 4] = 0x08e2_8222u32.to_le_bytes();
    let mut h = b"EGGA\0\x01".to_vec();
    h.extend((now() as u32 | 1).to_le_bytes());
    h.extend([0; 4]);
    h.extend(END);
    o.put(&h)?;
    let dirs = std::mem::take(&mut o.folders);
    for (i, f) in dirs.iter().chain(&v).enumerate() {
        if f.path.len() > 60000 {
            return msg(format!("{}: the name is too long", f.path));
        }
        let at = o.at;
        let mut h = 0x0a85_90e3u32.to_le_bytes().to_vec();
        h.extend((i as u32).to_le_bytes());
        h.extend([0; 8]);
        h.extend(0x0a85_91acu32.to_le_bytes());
        h.push(0);
        h.extend((f.path.len() as u16).to_le_bytes());
        h.extend(f.path.as_bytes());
        h.extend(0x2c86_950bu32.to_le_bytes());
        h.push(0);
        h.extend(9u16.to_le_bytes());
        h.extend(f.e.mtime.unwrap_or_else(now).to_le_bytes());
        h.push(if f.e.is_dir { 0x80 } else { (f.e.attrib.unwrap_or(0) & 7) as u8 });
        h.extend(END);
        o.put(&h)?;
        if f.e.is_dir {
            continue;
        }
        // In blocks, as their sizes have 32 bits.
        o.p.start(&f.path);
        let mut r = open_src(&f.src, o.old)?;
        let mut n = 0;
        loop {
            let b = read_chunk(&mut r, 32 << 20)?;
            if b.is_empty() && n > 0 {
                break;
            }
            let mut z = vec![];
            if level > 0 {
                deflate_with(level, threads)(&mut &b[..], &mut z)?;
            }
            let small = level > 0 && z.len() < b.len();
            let d = if small { &z } else { &b };
            let mut h = 0x02b5_0c13u32.to_le_bytes().to_vec();
            h.extend([small as u8, 0]);
            h.extend(words(&[b.len() as u32, d.len() as u32, crc32fast::hash(&b)]));
            h.extend(END);
            o.put(&h)?;
            o.put(d)?;
            o.p.advance(b.len() as u64)?;
            n += b.len() as u64;
            if b.is_empty() {
                break;
            }
        }
        o.patch(at + 8, &n.to_le_bytes())?;
    }
    o.put(&END)
}

// ------------------------------------------------------- text, single files

fn mail(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    no_links(&v, kind)?;
    for f in &v {
        let name = base(&f.path);
        let mut r = open_src(&f.src, o.old)?;
        o.p.start(&f.path);
        if kind == "yEnc" {
            let size = match &f.src {
                ItemSrc::File(p) => std::fs::metadata(p)?.len(),
                _ => f.e.size.unwrap_or(0),
            };
            o.put(format!("=ybegin line=128 size={size} name={name}\r\n").as_bytes())?;
            let (mut crc, mut n, mut col) = (crc32fast::Hasher::new(), 0u64, 0);
            loop {
                let b = read_chunk(&mut r, 1 << 20)?;
                if b.is_empty() {
                    break;
                }
                crc.update(&b);
                let mut s = Vec::with_capacity(b.len() * 21 / 20);
                for x in &b {
                    let x = x.wrapping_add(42);
                    // A dot in front would trouble mail servers.
                    if matches!(x, 0 | 10 | 13 | b'=') || col == 0 && matches!(x, b'.' | 9 | 32) || col >= 127 && matches!(x, 9 | 32) {
                        s.extend([b'=', x.wrapping_add(64)]);
                        col += 2;
                    } else {
                        s.push(x);
                        col += 1;
                    }
                    if col >= 128 {
                        s.extend(b"\r\n");
                        col = 0;
                    }
                }
                n += b.len() as u64;
                o.put(&s)?;
                o.p.advance(b.len() as u64)?;
            }
            if n != size {
                return msg(format!("{}: the file changed while it was read", f.path));
            }
            if col > 0 {
                o.put(b"\r\n")?;
            }
            o.put(format!("=yend size={n} crc32={:08x}\r\n", crc.finalize()).as_bytes())?;
            continue;
        }
        o.put(format!("begin {:03o} {name}\n", mode(&f.e) & 0o777).as_bytes())?;
        let c = |x: u32| if x & 63 == 0 { b'`' } else { 32 + (x & 63) as u8 };
        loop {
            let b = read_chunk(&mut r, 45 << 14)?;
            if b.is_empty() {
                break;
            }
            let mut s = Vec::with_capacity(b.len() * 7 / 5);
            for l in b.chunks(45) {
                s.push(c(l.len() as u32));
                for t in l.chunks(3) {
                    let w = (t[0] as u32) << 16 | (*t.get(1).unwrap_or(&0) as u32) << 8 | *t.get(2).unwrap_or(&0) as u32;
                    s.extend([c(w >> 18), c(w >> 12), c(w >> 6), c(w)]);
                }
                s.push(b'\n');
            }
            o.put(&s)?;
            o.p.advance(b.len() as u64)?;
        }
        o.put(b"`\nend\n")?;
    }
    Ok(())
}
fn single(kind: &str, o: &mut Out, f: File) -> Result<()> {
    let level = o.o.level.clamp(1, 9);
    let name = base(&f.path).to_string();
    match kind {
        "Z" => {
            let mut z = LzwEnc::new();
            o.squeeze(&f, true, &mut |_| {}, &mut |r, w| {
                loop {
                    let b = read_chunk(r, 1 << 20)?;
                    if b.is_empty() {
                        break;
                    }
                    w.write_all(&z.pack(&b))?;
                }
                Ok(w.write_all(&std::mem::replace(&mut z, LzwEnc::new()).finish())?)
            }).map(|_| ())
        }
        "lzop" => {
            let mut h = vec![0x10, 0x40, 0x20, 0xa0, 0x09, 0x40, if level > 6 { 3 } else { 1 }, level as u8];
            // Adler-32 of the data; Unix
            h.extend(0x0300_0001u32.to_be_bytes());
            h.extend(mode(&f.e).to_be_bytes());
            h.extend(unix(&f.e).to_be_bytes());
            h.extend([0; 4]);
            h.push(name.len().min(255) as u8);
            h.extend(&name.as_bytes()[..name.len().min(255)]);
            let s = adler32(&h);
            h.extend(s.to_be_bytes());
            o.put(b"\x89LZO\0\r\n\x1a\n")?;
            o.put(&h)?;
            let mut r = open_src(&f.src, o.old)?;
            o.p.start(&f.path);
            loop {
                let b = read_chunk(&mut r, (256 << 10) * 4 * o.o.threads.max(1))?;
                if b.is_empty() {
                    break;
                }
                let c: Vec<&[u8]> = b.chunks(256 << 10).collect();
                let z = each(&c, o.o.threads, |c| Ok(lzo1x(c, level)))?;
                for (c, z) in c.iter().zip(z) {
                    let d = if z.len() < c.len() { &z[..] } else { c };
                    o.put(&(c.len() as u32).to_be_bytes())?;
                    o.put(&(d.len() as u32).to_be_bytes())?;
                    o.put(&adler32(c).to_be_bytes())?;
                    o.put(d)?;
                }
                o.p.advance(b.len() as u64)?;
            }
            o.put(&[0; 4])
        }
        "MsLZ" => {
            let d = o.load(&f)?;
            let mut h = b"SZDD\x88\xf0\x27\x33A".to_vec();
            // The letter that SETUP.EX_ lost from its name
            let arch = &o.o.inner_name;
            let _ = arch;
            h.push(name.rsplit_once('.').and_then(|x| x.1.bytes().last()).filter(|b| b.is_ascii()).unwrap_or(0).to_ascii_lowercase());
            h.extend(n32(d.len() as u64)?);
            o.put(&h)?;
            o.put(&szdd(&d, level))
        }
        "Ppmd" => {
            let order = [2, 2, 3, 4, 5, 6, 8, 10, 12, 16][level as usize];
            let mem = [1, 1, 4, 8, 16, 32, 64, 128, 192, 256][level as usize];
            check_mem(mem << 20)?;
            let mut h = 0x84ac_af8fu32.to_le_bytes().to_vec();
            h.extend(0x20u32.to_le_bytes());
            h.extend((order - 1 | (mem as u32 - 1) << 4 | 8 << 12).to_le_bytes()[..2].iter());
            h.extend((name.len().min(255) as u16).to_le_bytes());
            h.extend(to_dos(f.e.mtime.unwrap_or_else(now)).rotate_left(16).to_le_bytes());
            h.extend(&name.as_bytes()[..name.len().min(255)]);
            o.put(&h)?;
            o.squeeze(&f, true, &mut |_| {}, &mut |r, w| {
                // The settings are in the header already.
                struct Skip<'a>(&'a mut dyn std::io::Write, usize);
                impl std::io::Write for Skip<'_> {
                    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                        let k = self.1.min(b.len());
                        self.1 -= k;
                        self.0.write_all(&b[k..])?;
                        Ok(b.len())
                    }
                    fn flush(&mut self) -> std::io::Result<()> {
                        self.0.flush()
                    }
                }
                ppmd::ppmd8_encode(order, mem as u32, 0, r, &mut Skip(w, 2))
            }).map(|_| ())
        }
        "SWFc" => {
            let d = o.load(&f)?;
            if !d.starts_with(b"FWS") || d.len() < 21 {
                return msg("only an uncompressed Flash film (.swf) can be packed this way");
            }
            let mut h = d[..8].to_vec();
            h[0] = b'C';
            h[4..8].copy_from_slice(&n32(d.len() as u64)?);
            o.put(&h)?;
            o.put(&zlib(&d[8..], level)?)
        }
        "Base64" => {
            const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut r = open_src(&f.src, o.old)?;
            o.p.start(&f.path);
            loop {
                let b = read_chunk(&mut r, 57 << 14)?;
                if b.is_empty() {
                    return Ok(());
                }
                let mut s = vec![];
                for l in b.chunks(57) {
                    for t in l.chunks(3) {
                        let w = (t[0] as u32) << 16 | (*t.get(1).unwrap_or(&0) as u32) << 8 | *t.get(2).unwrap_or(&0) as u32;
                        for i in 0..4 {
                            s.push(if i <= t.len() { A[(w >> (18 - 6 * i) & 63) as usize] } else { b'=' });
                        }
                    }
                    s.push(b'\n');
                }
                o.put(&s)?;
                o.p.advance(b.len() as u64)?;
            }
        }
        _ => unsup(kind),
    }
}
