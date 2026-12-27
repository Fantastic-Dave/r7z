//! Writing the archives of games.
//!
//! Files that did not change keep the bytes they had, compression and all.
//! The new archive takes over version, flags and order of the old one.
use crate::arc::*;
use crate::codec::{deflate, lz4, zstd};
use crate::error::*;
use crate::fmt::games::Mixed;
use crate::io::*;
use crate::util::*;
use std::io::{Read, SeekFrom};

mod bethesda;
mod big;
mod cnc;
mod gm;
mod image;
pub(crate) mod more;
mod rage;
mod simple;
pub(crate) use bethesda::dds;

pub const KINDS: &[&str] = &["Pak", "Wad", "Grp", "GtaImg", "Pck", "Vpk", "Bsa", "Ba2", "Fallout", "RenPy", "RpgMaker", "Larian", "Witcher", "Cyberpunk", "REEngine", "Mpq", "UnityWebData", "GameMaker", "Unity", "UnityFS", "UnityAssets", "UnrealPak", "Rpf", "Sarc", "Narc", "U8", "Yaz0", "Cpk", "Xp3", "Dbpf", "TotalWar", "Riot", "FromSoft", "Dcx", "Minecraft", "Psarc", "Pbp", "Nsp", "Xiso", "Iso", "Cso", "Dax", "Gcz", "Wux", "Mix", "Big", "Meg"];
/// Those that hold one file, as gzip does.
pub const SINGLE: &[&str] = &["Yaz0", "Dcx", "Cso", "Dax", "Gcz", "Wux"];

pub fn create(kind: &str, items: Vec<NewItem>, old: Option<&dyn Archive>, o: &WriteOpts, w: &mut dyn WriteSeek, p: &mut dyn Progress) -> Result<()> {
    let start = w.stream_position()?;
    let mut out = Out { w, start, at: 0, p, old, o, dirs: vec![] };
    let v = out.gather(items);
    match kind {
        "Pak" => simple::pak(&mut out, v),
        "Wad" => simple::wad(&mut out, v),
        "Grp" => simple::grp(&mut out, v),
        "GtaImg" => simple::img(&mut out, v),
        "Pck" => simple::pck(&mut out, v),
        "Vpk" => simple::vpk(&mut out, v),
        "Fallout" => simple::fallout(&mut out, v),
        "UnrealPak" => super::unreal::write(&mut out, v),
        "Rpf" => rage::write(&mut out, v),
        "Mix" => cnc::mix(&mut out, v),
        "Big" => cnc::big(&mut out, v),
        "Meg" => cnc::meg(&mut out, v),
        "GameMaker" => gm::write(&mut out, v),
        "Unity" | "UnityFS" | "UnityAssets" => super::unity::write(kind, &mut out, v),
        "Bsa" => bethesda::bsa(&mut out, v),
        "Ba2" => bethesda::ba2(&mut out, v),
        "Iso" | "Cso" | "Dax" | "Gcz" | "Wux" => image::create(kind, &mut out, v),
        "Sarc" | "Narc" | "U8" | "Yaz0" | "Cpk" | "Xp3" | "Dbpf" | "TotalWar" | "Riot" | "FromSoft" | "Dcx" | "Minecraft" | "Psarc" | "Pbp" | "Nsp" | "Xiso" => more::create(kind, &mut out, v),
        _ => big::create(kind, &mut out, v),
    }
}
/// A file of the archive to be.
pub(crate) struct File {
    pub path: String,
    pub e: Entry,
    pub src: ItemSrc,
    /// Its number in the old archive, if it comes from there unchanged.
    pub kept: Option<usize>,
    /// The number of the one it replaces, or its own if it was kept.
    pub like: Option<usize>,
    /// Kept or replaced, and still called the same.
    pub same: bool,
}
pub(crate) struct Out<'a> {
    w: &'a mut dyn WriteSeek,
    start: u64,
    /// Place in the archive.
    pub at: u64,
    pub p: &'a mut dyn Progress,
    pub old: Option<&'a dyn Archive>,
    pub o: &'a WriteOpts,
    /// Folders, for the few formats that note them.
    pub dirs: Vec<(String, Option<FileTime>)>,
}
impl<'a> Out<'a> {
    fn gather(&mut self, items: Vec<NewItem>) -> Vec<File> {
        let mut v = vec![];
        for i in items {
            if i.e.is_dir && !i.e.anti {
                self.dirs.push((i.e.path.replace('\\', "/"), i.e.mtime));
            }
            if i.e.is_dir || i.e.anti {
                continue;
            }
            // Better now than in the middle of the archive.
            if let ItemSrc::File(p) = &i.src {
                if let Err(e) = std::fs::File::open(p) {
                    self.p.warn(&i.e.path, &e.into());
                    continue;
                }
            }
            let kept = if let ItemSrc::Old(k) = i.src { Some(k) } else { None };
            let like = kept.or(i.was);
            let same = like.is_some_and(|k| self.old.is_some_and(|o| o.entries()[k].path == i.e.path));
            v.push(File { path: i.e.path.replace('\\', "/"), e: i.e, src: i.src, kept, like, same });
        }
        v
    }
    /// What the reader remembered of the old archive.
    pub fn ranges(&self) -> Option<&'a Ranges> {
        let a = self.old?.as_any();
        a.downcast_ref::<Ranges>().or_else(|| a.downcast_ref::<Mixed>().map(|m| &m.f.a))
    }
    pub fn head(&self) -> &'a [u8] {
        self.ranges().map_or(&[], |r| &r.head)
    }
    /// The stored form of a file that is kept.
    pub fn raw(&self, f: &File) -> Option<&'a Raw> {
        self.ranges()?.raw.get(&f.kept?)
    }
    /// The record of the file this one is, or takes the place of.
    pub fn record(&self, f: &File) -> Option<&'a [u8]> {
        self.ranges()?.raw.get(&f.like?).map(|r| &r.x[..])
    }
    pub fn put(&mut self, b: &[u8]) -> Result<()> {
        self.w.write_all(b)?;
        self.at += b.len() as u64;
        Ok(())
    }
    pub fn zeros(&mut self, mut n: u64) -> Result<()> {
        while n > 0 {
            let k = n.min(4096);
            self.put(&[0; 4096][..k as usize])?;
            n -= k;
        }
        Ok(())
    }
    pub fn align(&mut self, to: u64) -> Result<()> {
        self.zeros(self.at.next_multiple_of(to) - self.at)
    }
    /// Writes over what is already there.
    pub fn patch(&mut self, at: u64, b: &[u8]) -> Result<()> {
        self.w.seek(SeekFrom::Start(self.start + at))?;
        self.w.write_all(b)?;
        self.w.seek(SeekFrom::Start(self.start + self.at))?;
        Ok(())
    }
    pub fn copy(&mut self, s: &Source) -> Result<u64> {
        self.pour(&mut s.reader(0, s.len()), &mut |_| {}).and_then(|n| if n == s.len() { Ok(n) } else { Err(Error::Data("the old archive ends early".into())) })
    }
    fn pour(&mut self, r: &mut dyn Read, see: &mut dyn FnMut(&mut [u8])) -> Result<u64> {
        let mut b = vec![0; 1 << 18];
        let mut n = 0;
        loop {
            let k = read_full(r, &mut b)?;
            if k == 0 {
                return Ok(n);
            }
            see(&mut b[..k]);
            self.put(&b[..k])?;
            self.p.advance(k as u64)?;
            n += k as u64;
        }
    }
    /// A file's contents as they are; `see` looks at them on the way.
    pub fn store(&mut self, f: &File, see: &mut dyn FnMut(&mut [u8])) -> Result<u64> {
        self.p.start(&f.path);
        let mut r = open_src(&f.src, self.old)?;
        self.pour(&mut r, see)
    }
    /// A file's contents in memory.
    pub fn load(&mut self, f: &File) -> Result<Vec<u8>> {
        self.p.start(&f.path);
        if let Some(s) = f.e.size {
            check_mem(s)?;
        }
        let mut v = vec![];
        open_src(&f.src, self.old)?.read_to_end(&mut v)?;
        self.p.advance(v.len() as u64)?;
        Ok(v)
    }
    /// Whether new files are compressed at all.
    pub fn pack(&self) -> bool {
        self.o.level > 0
    }
    /// A version named with `-mver=`, or the old archive's, or this one.
    pub fn version(&self, old: Option<u32>, new: u32, allowed: &[u32]) -> Result<u32> {
        let v = match self.o.get("ver") {
            Some(v) => v.parse().map_err(|_| Error::Msg(format!("Incorrect version: {v}")))?,
            None => old.unwrap_or(new),
        };
        if allowed.contains(&v) { Ok(v) } else { msg(format!("version {v} cannot be written; possible are {}", allowed.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", "))) }
    }
}
/// A size or place that has to fit in 32 bits.
pub(crate) fn n32(n: u64) -> Result<[u8; 4]> {
    u32::try_from(n).map(|n| n.to_le_bytes()).map_err(|_| Error::Msg("this format cannot hold more than 4 GB".into()))
}
pub(crate) fn words(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|v| v.to_le_bytes()).collect()
}
pub(crate) fn base(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}
/// Folder and name.
pub(crate) fn cut(p: &str) -> (&str, &str) {
    p.rsplit_once('/').unwrap_or(("", p))
}
/// A name padded with zeros.
pub(crate) fn fixed(name: &str, room: usize) -> Result<Vec<u8>> {
    let mut b = name.as_bytes().to_vec();
    if b.len() > room {
        return msg(format!("{name}: the name is too long, {room} letters at most"));
    }
    b.resize(room, 0);
    Ok(b)
}
pub(crate) fn zlib(d: &[u8], level: u32) -> Result<Vec<u8>> {
    let mut o = vec![0x78, 0x9c];
    raw_deflate(d, level, &mut o)?;
    o.extend(adler32(d).to_be_bytes());
    Ok(o)
}
pub(crate) fn raw_deflate(d: &[u8], level: u32, o: &mut Vec<u8>) -> Result<()> {
    let mut r = d;
    deflate::deflate(deflate::DeflateProps::level(level.clamp(1, 9), false), 1, &mut r, o)
}
pub(crate) fn zst(d: &[u8], level: u32) -> Result<Vec<u8>> {
    let mut o = vec![];
    let mut r = d;
    zstd::encode([1, 1, 3, 3, 6, 9, 12, 15, 17, 19][level.min(9) as usize], 1, Some(d.len() as u64), &mut r, &mut o)?;
    Ok(o)
}
pub(crate) fn lz4_block(d: &[u8], level: u32) -> Vec<u8> {
    lz4::block(lz4::Kind::Lz4, d, [4, 4, 8, 16, 32, 64, 128, 256, 512, 1024][level.min(9) as usize])
}
/// Works through a list on several threads; the order stays.
pub(crate) fn each<T: Sync, U: Send>(v: &[T], threads: usize, f: impl Fn(&T) -> Result<U> + Sync) -> Result<Vec<U>> {
    if threads < 2 || v.len() < 2 {
        return v.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(vec![]);
    std::thread::scope(|s| {
        for _ in 0..threads.min(v.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(x) = v.get(i) else { return };
                let r = f(x);
                done.lock().unwrap_or_else(|e| e.into_inner()).push((i, r));
            });
        }
    });
    let mut d = done.into_inner().unwrap_or_else(|e| e.into_inner());
    d.sort_by_key(|x| x.0);
    d.into_iter().map(|x| x.1).collect()
}
