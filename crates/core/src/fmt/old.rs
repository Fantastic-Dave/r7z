//! Archives of the DOS and home computer era, read through `r7z-oldarc` and
//! `r7z-uharc`. Those readers go from entry to entry, so extraction is one
//! pass over the archive.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use r7z_oldarc as lib;
use std::io;
use std::sync::Arc;

impl From<lib::ArchiveError> for Error {
    fn from(e: lib::ArchiveError) -> Self {
        use lib::ArchiveError as A;
        match e {
            A::Io(e) => Error::Io(e),
            A::CrcMismatch { .. } => Error::Crc,
            A::PasswordRequired { .. } | A::EncryptionRequired { .. } => Error::PasswordNeeded,
            A::UnsupportedMethod { method, .. } => Error::Unsupported(method),
            A::InvalidHeader { .. } => Error::NotArchive,
            e => Error::Data(e.to_string()),
        }
    }
}
trait Walk {
    fn next(&mut self) -> Result<Option<Entry>>;
    /// Contents of the entry `next` returned last.
    fn read(&mut self) -> Result<Vec<u8>>;
    fn skip(&mut self) -> Result<()>;
}
type OpenWalk = Box<dyn Fn() -> Result<Box<dyn Walk>> + Send + Sync>;
struct Old {
    kind: &'static str,
    items: Vec<Entry>,
    open: OpenWalk,
    warn: Vec<String>,
    main: Option<usize>,
}
impl Old {
    fn new(kind: &'static str, open: OpenWalk) -> Result<Box<dyn Archive>> {
        let mut w = open()?;
        let (mut items, mut warn) = (vec![], vec![]);
        loop {
            match w.next() {
                Ok(Some(mut e)) => {
                    e.path = e.path.replace('\\', "/");
                    if e.path.ends_with('/') {
                        e.is_dir = true;
                        e.path = e.path.trim_end_matches('/').into();
                    }
                    items.push(e)
                }
                Ok(None) => break,
                Err(e) if items.is_empty() => return Err(e),
                Err(e) => {
                    warn.push(e.to_string());
                    break;
                }
            }
            if items.len() > 1 << 20 {
                return data("too many entries");
            }
            if let Err(e) = w.skip() {
                warn.push(e.to_string());
                break;
            }
        }
        if items.is_empty() && kind != "Uha" {
            return Err(Error::NotArchive);
        }
        Ok(Box::new(Old { kind, items, open, warn, main: None }))
    }
}
impl Archive for Old {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn inner(&self) -> Option<usize> {
        self.main
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let mut w = (self.open)()?;
        for k in 0..=i {
            if w.next()?.is_none() {
                return data("entry list");
            }
            if k < i {
                w.skip()?;
            }
        }
        check_mem(self.items[i].size.unwrap_or(0))?;
        Ok(Box::new(io::Cursor::new(super::calm(|| w.read())?)))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let mut w = (self.open)()?;
        let mut want = want.iter().peekable();
        for (i, e) in self.items.iter().enumerate() {
            if want.peek().is_none() {
                break;
            }
            let more = super::calm(|| w.next());
            if want.next_if(|k| **k == i).is_none() {
                let _ = w.skip();
                continue;
            }
            if e.is_dir {
                let _ = w.skip();
                sink.item(i, e, Ok(&mut io::empty()))?;
                continue;
            }
            let r = more.and_then(|m| if m.is_some() { check_mem(e.size.unwrap_or(0)).and_then(|_| super::calm(|| w.read())) } else { data("entry list") });
            match r {
                Ok(v) => sink.item(i, e, Ok(&mut &v[..]))?,
                Err(x) => {
                    // A failed read leaves the reader somewhere in the entry.
                    let _ = w.skip();
                    sink.item(i, e, Err(x))?
                }
            }
        }
        Ok(())
    }
}
fn dt(t: lib::date_time::DosDateTime) -> Option<FileTime> {
    dos(t.into())
}
fn dos(v: u32) -> Option<FileTime> {
    (v >> 21 & 15 != 0).then(|| from_dos(v))
}
fn ent(path: &str, size: u64, packed: u64, t: Option<FileTime>, method: impl std::fmt::Debug) -> Entry {
    let mut m = format!("{method:?}");
    m.retain(|c| c != '"');
    Entry { path: path.into(), size: Some(size), packed: Some(packed), mtime: t, method: m, ..Default::default() }
}

/// `$conv` turns the library's entry into ours; `$rd` reads it.
macro_rules! walker {
    ($name:ident, $arc:ty, $ent:ty, |$e:ident| $conv:expr, |$a:ident, $h:ident| $rd:expr) => {
        struct $name {
            a: $arc,
            cur: Option<$ent>,
            len: u64,
        }
        impl Walk for $name {
            fn next(&mut self) -> Result<Option<Entry>> {
                self.cur = self.a.get_next_entry()?;
                Ok(self.cur.as_ref().map(|$e| $conv))
            }
            fn read(&mut self) -> Result<Vec<u8>> {
                let $h = self.cur.as_ref().ok_or(Error::NotArchive)?;
                let $a = &mut self.a;
                Ok($rd?)
            }
            fn skip(&mut self) -> Result<()> {
                let _ = self.len;
                if let Some(h) = &self.cur {
                    self.a.skip(h)?;
                }
                Ok(())
            }
        }
    };
}
type R = SrcReader;
walker!(Arc_, lib::arc::arc_archive::ArcArchive<R>, lib::arc::local_file_header::LocalFileHeader, |e| ent(&e.name, e.original_size as u64, e.compressed_size as u64, dt(e.date_time), e.compression_method), |a, h| a.read(h));
walker!(Zoo, lib::zoo::zoo_archive::ZooArchive<R>, lib::zoo::dirent::DirectoryEntry, |e| {
    let n = if e.lfname.is_empty() { &e.name } else { &e.lfname };
    let p = if e.dirname.is_empty() { n.clone() } else { format!("{}/{n}", e.dirname.trim_end_matches('/')) };
    let mut x = ent(&p, e.org_size as u64, e.size_now as u64, dt(e.date_time), e.compression_method);
    if e.deleted {
        x.comment = "deleted".into();
    }
    x
}, |a, h| a.read(h));
walker!(Ha, lib::ha::ha_archive::HaArchive<R>, lib::ha::header::FileHeader, |e| {
    let mut x = ent(&e.full_path(), e.original_size as u64, e.compressed_size as u64, dt(e.timestamp), e.method);
    x.crc = Some(e.crc32);
    x.is_dir = e.is_directory();
    x
}, |a, h| a.read(h));
walker!(Sqz, lib::sqz::sqz_archive::SqzArchive<R>, lib::sqz::file_header::FileHeader, |e| {
    let mut x = ent(&e.name, e.original_size as u64, e.compressed_size as u64, dt(e.date_time), e.compression_method);
    x.attrib = Some(e.attribute as u32);
    x.crc = Some(e.crc32);
    x
}, |a, h| a.read(h));
walker!(Hyp, lib::hyp::hyp_archive::HypArchive<R>, lib::hyp::header::Header, |e| {
    let mut x = ent(&e.name, e.original_size as u64, e.compressed_size as u64, dt(e.date_time), e.compression_method);
    x.attrib = Some(e.attribute as u32);
    x
}, |a, h| a.read(h));
walker!(Sq, lib::sq::sq_archive::SqArchive<R>, lib::sq::header::Header, |e| {
    let mut x = ent(&e.name, 0, 0, None, "Squeezed");
    x.size = None;
    x.packed = None;
    x
}, |a, h| a.read(h));
walker!(Uc2, lib::uc2::uc2_archive::Uc2Archive<R>, lib::uc2::uc2_archive::Uc2ArchiveEntry, |e| {
    let mut x = ent(&e.name, e.original_size as u64, e.compress_info.compressed_length as u64, dos(e.dos_time), "UC2");
    x.is_dir = e.attributes.is_directory();
    x
}, |a, h| a.read(h));
walker!(D64, lib::d64::d64_archive::D64Archive, lib::d64::d64_archive::D64Entry, |e| ent(&e.name, e.size, e.blocks as u64 * 256, None, "Stored"), |a, h| a.read(h));
walker!(T64, lib::t64::t64_archive::T64Archive<R>, lib::t64::t64_archive::T64Entry, |e| ent(&e.name, e.size(), e.data_size, None, "Stored"), |a, h| a.read(h));
walker!(Lnx, lib::lynx::lynx_archive::LynxArchive<R>, lib::lynx::lynx_archive::LynxEntry, |e| ent(&e.name, e.size, e.blocks as u64 * 254, None, "Stored"), |a, h| a.read(h));
walker!(Atr, lib::atr::AtrArchive, lib::atr::AtrEntry, |e| {
    let mut x = ent(&e.name, e.size, e.size, e.modified_time.and_then(dt), "Stored");
    x.is_dir = e.is_directory;
    x
}, |a, h| a.read(h));
walker!(Amiga, lib::amiga::AmigaArchive<R>, lib::amiga::AmigaEntry, |e| amiga(e), |a, h| a.read(h));
walker!(Dms, lib::dms::DmsArchive, lib::dms::DmsEntry, |e| {
    let mut x = ent(&e.name, e.size, e.packed_size, e.modified_time().and_then(dt), "DMS");
    if let Some(a) = e.amiga_entry() {
        let y = amiga(a);
        x.is_dir = y.is_dir;
        x.symlink = y.symlink;
        x.comment = y.comment;
    }
    x.encrypted = e.encrypted;
    x
}, |a, h| a.read(h));
fn amiga(e: &lib::amiga::AmigaEntry) -> Entry {
    use lib::amiga::AmigaEntryKind as K;
    let mut x = ent(&e.name, e.size, e.size, e.modified_time.and_then(dt), "Stored");
    x.is_dir = e.kind == K::Directory;
    x.comment = e.comment.clone();
    if e.kind == K::SymbolicLink {
        x.symlink = e.link_target.clone();
    }
    x
}
struct Lzx {
    a: lib::lzx::LzxArchive<R>,
    cur: Option<lib::lzx::LzxEntry>,
}
impl Walk for Lzx {
    fn next(&mut self) -> Result<Option<Entry>> {
        self.cur = self.a.get_next_entry()?;
        Ok(self.cur.as_ref().map(|e| {
            let mut x = ent(&e.name, e.original_size as u64, e.packed_size as u64, e.modified_time.and_then(dt), e.pack_mode);
            x.crc = Some(e.crc32);
            x.comment = e.comment.clone();
            x
        }))
    }
    fn read(&mut self) -> Result<Vec<u8>> {
        Ok(self.a.read(self.cur.as_ref().ok_or(Error::NotArchive)?)?)
    }
    fn skip(&mut self) -> Result<()> {
        Ok(())
    }
}
struct Jar {
    a: lib::jar::jar_archive::JarArchive<R>,
    cur: Option<lib::jar::jar_archive::JarEntry>,
}
impl Walk for Jar {
    fn next(&mut self) -> Result<Option<Entry>> {
        self.cur = self.a.get_next_entry()?;
        Ok(self.cur.as_ref().map(|e| {
            let mut x = ent(&e.name, e.original_size as u64, e.compressed_size as u64, dos((e.modification_date as u32) << 16 | e.modification_time as u32), e.compression_method);
            x.is_dir = e.is_directory;
            x.attrib = Some(e.attributes as u32);
            x.block = Some(0);
            x
        }))
    }
    fn read(&mut self) -> Result<Vec<u8>> {
        Ok(self.a.read_entry(self.cur.as_ref().ok_or(Error::NotArchive)?)?)
    }
    fn skip(&mut self) -> Result<()> {
        Ok(())
    }
}
struct Ace {
    a: lib::ace::AceArchive<R>,
    cur: Option<lib::ace::FileHeader>,
    opts: OpenOpts,
    solid: bool,
}
impl Walk for Ace {
    fn next(&mut self) -> Result<Option<Entry>> {
        self.cur = self.a.get_next_entry()?;
        Ok(self.cur.as_ref().map(|e| {
            let mut x = ent(&e.filename, e.original_size, e.packed_size, dt(e.datetime), e.compression_type);
            x.is_dir = e.is_directory();
            x.attrib = Some(e.attributes & 0x3f);
            x.encrypted = e.is_encrypted();
            x.block = self.solid.then_some(0);
            x
        }))
    }
    fn read(&mut self) -> Result<Vec<u8>> {
        let h = self.cur.as_ref().ok_or(Error::NotArchive)?;
        let pw = if h.is_encrypted() { Some(self.opts.pw()?) } else { None };
        Ok(self.a.read_with_password(h, pw)?)
    }
    fn skip(&mut self) -> Result<()> {
        // In a solid archive later files need this one's dictionary.
        if self.solid && self.cur.as_ref().map_or(false, |h| !h.is_directory()) && self.read().is_ok() {
            return Ok(());
        }
        if let Some(h) = &self.cur {
            self.a.skip(h)?;
        }
        Ok(())
    }
}
struct AceVols(OpenOpts);
impl lib::unified::VolumeProvider for AceVols {
    fn open_volume(&self, n: u32) -> Option<Box<dyn io::Read + Send>> {
        let stem = self.0.name.rsplit_once('.')?.0;
        let s = if n == 0 { (self.0.volumes)(&format!("{stem}.ace")) } else { (self.0.volumes)(&format!("{stem}.c{:02}", n - 1)).or_else(|| (self.0.volumes)(&format!("{stem}.C{:02}", n - 1))) }?;
        Some(Box::new(s.reader(0, s.len())))
    }
}

macro_rules! opener {
    ($f:ident, $kind:expr, $w:ident, |$r:ident| $new:expr) => {
        pub fn $f(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
            Old::new($kind, Box::new(move || {
                #[allow(unused_mut)]
                let mut $r = src.reader(0, src.len());
                let len = src.len();
                Ok(Box::new($w { a: $new?, cur: None, len }))
            }))
        }
    };
}
opener!(open_zoo, "Zoo", Zoo, |r| lib::zoo::zoo_archive::ZooArchive::new(r));
opener!(open_ha, "Ha", Ha, |r| lib::ha::ha_archive::HaArchive::new(r));
opener!(open_sqz, "Sqz", Sqz, |r| lib::sqz::sqz_archive::SqzArchive::new(r));
opener!(open_hyp, "Hyp", Hyp, |r| lib::hyp::hyp_archive::HypArchive::new(r));
opener!(open_sq, "Sq", Sq, |r| lib::sq::sq_archive::SqArchive::new(r));
opener!(open_uc2, "Uc2", Uc2, |r| lib::uc2::uc2_archive::Uc2Archive::new(r));
opener!(open_d64, "D64", D64, |r| lib::d64::d64_archive::D64Archive::new(r));
opener!(open_t64, "T64", T64, |r| lib::t64::t64_archive::T64Archive::new(r));
opener!(open_lnx, "Lynx", Lnx, |r| lib::lynx::lynx_archive::LynxArchive::new(r));
opener!(open_atr, "Atr", Atr, |r| lib::atr::AtrArchive::new(r));
opener!(open_amiga, "Amiga", Amiga, |r| match lib::amiga::AmigaArchive::probe(&mut r)? {
    Some(true) => lib::amiga::AmigaArchive::open_hdf(r),
    Some(false) => lib::amiga::AmigaArchive::open_adf(r),
    None => return Err(Error::NotArchive),
});
pub fn open_arc(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    // The format has no flag for passwords: ask only if a plain read fails.
    let mk = |src: Source, pw: Option<String>| -> OpenWalk {
        Box::new(move || {
            let mut a = lib::arc::arc_archive::ArcArchive::new(src.reader(0, src.len()))?;
            if let Some(p) = &pw {
                a.set_password(p);
            }
            Ok(Box::new(Arc_ { a, cur: None, len: src.len() }))
        })
    };
    let a = Old::new("Arc", mk(src.clone(), None))?;
    let total: u64 = a.entries().iter().filter_map(|e| e.packed).sum();
    if total > src.len() || !a.warnings().is_empty() && a.entries().len() < 2 {
        return Err(Error::NotArchive);
    }
    if a.stream(0).is_err() {
        if let Some(p) = (o.password)() {
            let b = Old::new("Arc", mk(src, Some(p)))?;
            if b.stream(0).is_ok() {
                return Ok(b);
            }
        }
    }
    Ok(a)
}
pub fn open_dms(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let o = o.clone();
    Old::new("Dms", Box::new(move || {
        let open = |p: Option<&str>| lib::dms::DmsArchive::open(src.reader(0, src.len()), p);
        let a = open(None)?;
        let mut a = if a.info().is_encrypted() { open(Some(&o.pw()?))? } else { a };
        a.set_image_stem(o.name.rsplit_once('.').map_or(&*o.name, |x| x.0));
        Ok(Box::new(Dms { a, cur: None, len: 0 }))
    }))
}
pub fn open_lzx(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    Old::new("Lzx", Box::new(move || Ok(Box::new(Lzx { a: lib::lzx::LzxArchive::new(src.reader(0, src.len()))?, cur: None }))))
}
pub fn open_jar(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    Old::new("Jar16", Box::new(move || Ok(Box::new(Jar { a: lib::jar::jar_archive::JarArchive::new(src.reader(0, src.len()))?, cur: None }))))
}
pub fn open_ace(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let o = o.clone();
    // Behind an SFX stub the signature is not at the start.
    let h = src.upto(0, 1 << 20)?;
    let base = h.windows(7).position(|w| w == b"**ACE**").and_then(|p| p.checked_sub(7)).ok_or(Error::NotArchive)? as u64;
    let src = section(&src, base, src.len() - base);
    Old::new("Ace", Box::new(move || {
        let mut a = lib::ace::AceArchive::new(src.reader(0, src.len()))?;
        a.set_volume_provider(Arc::new(AceVols(o.clone())));
        let solid = a.is_solid();
        Ok(Box::new(Ace { a, cur: None, opts: o.clone(), solid }))
    }))
}
/// One file, unpacked while opening.
fn one(kind: &'static str, o: &OpenOpts, exts: &[&str], v: Vec<u8>, packed: u64) -> Result<Box<dyn Archive>> {
    let mut a = Ranges::new(kind);
    let l = o.name.to_ascii_lowercase();
    let n = exts.iter().find(|e| l.ends_with(**e)).map_or(format!("{}~", o.name), |e| o.name[..l.len() - e.len()].to_string());
    let mut e = Entry::file(if n.is_empty() { "file".into() } else { n }, v.len() as u64);
    e.packed = Some(packed);
    e.method = kind.into();
    a.add(e, Some(Arc::new(v)));
    a.main = Some(0);
    a.done()
}
pub fn open_ice(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let v = lib::ice::IceArchive::new_with_limit(src.reader(0, src.len()), Some(1 << 28))?.read()?;
    one("Ice", o, &[".ice"], v, src.len())
}
pub fn is_packice(h: &[u8]) -> bool {
    h.starts_with(b"Ice!") || h.starts_with(b"ICE!") || h.starts_with(b"TMM!") || h.starts_with(b"TSM!") || h.starts_with(b"SHE!")
}
pub fn open_packice(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let b = src.get(0, src.len().min(1 << 26) as usize)?;
    if !lib::packice::is_pack_ice(&b) {
        return Err(Error::NotArchive);
    }
    let v = lib::packice::PackIceArchive::new_with_limit(&b, Some(1 << 28))?.read()?;
    one("PackIce", o, &[".pi9", ".ice"], v, src.len())
}

// ------------------------------------------------------------------- uha

use r7z_uharc::archive as uha;
struct Uha {
    a: uha::Archive,
    items: Vec<Entry>,
}
fn uerr(e: uha::Error) -> Error {
    use r7z_uharc::codec::DecodeError as D;
    match e {
        uha::Error::NotAnArchive => Error::NotArchive,
        uha::Error::WrongVersion(a, b) => Error::Unsupported(format!("UHARC {a}.{b} archive")),
        uha::Error::Truncated | uha::Error::Decode(D::InputExhausted) => Error::Io(io::ErrorKind::UnexpectedEof.into()),
        uha::Error::PasswordRequired => Error::PasswordNeeded,
        uha::Error::BadPassword => Error::WrongPassword,
        uha::Error::FileCrc(_) => Error::Crc,
        uha::Error::Decode(D::UnknownMethod(m)) => Error::Unsupported(format!("UHARC method {m}")),
        e => Error::Data(e.to_string()),
    }
}
pub fn open_uha(src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    check_mem(src.len())?;
    let raw = src.get(0, src.len().min(u32::MAX as u64) as usize)?;
    let h = uha::read_header(&raw).map_err(uerr)?;
    let pw = if h.toc_encrypted() || h.data_encrypted() { Some(o.pw()?) } else { None };
    // Counts come from the header; every file has a CRC in the archive.
    if h.nfiles as u64 * 4 > src.len() || h.names_size as u64 > 1 << 26 {
        return data("UHARC header");
    }
    let a = uha::Archive::parse(raw, pw.as_deref().map(|p| p.as_bytes())).map_err(uerr)?;
    let mut items = vec![];
    // Only folders that hold no file need an entry of their own.
    let used: std::collections::HashSet<u16> = a.entries.iter().map(|e| e.dir).collect();
    for (i, d) in a.dirs.iter().enumerate() {
        if !d.is_empty() && !used.contains(&(i as u16)) {
            items.push(Entry::dir(text(d).replace('\\', "/").trim_end_matches('/')));
        }
    }
    let nd = items.len();
    for (i, x) in a.entries.iter().enumerate() {
        items.push(Entry {
            path: text(&a.stored_path(i)).replace('\\', "/"),
            size: Some(x.size as u64),
            packed: (i == 0).then_some(h.packed_size as u64),
            mtime: dos((x.dos_date as u32) << 16 | x.dos_time as u32),
            attrib: Some(x.attr as u32),
            crc: Some(x.crc32),
            method: h.method_name(),
            encrypted: h.data_encrypted(),
            block: Some(0),
            ..Default::default()
        });
    }
    // Files first in our numbering would break "ascending order"; folders
    // simply come before them.
    let _ = nd;
    Ok(Box::new(Uha { a, items }))
}
impl Uha {
    fn dirs(&self) -> usize {
        self.items.len() - self.a.entries.len()
    }
}
impl Archive for Uha {
    crate::arc_basics!("Uha");
    fn info(&self) -> Vec<(String, String)> {
        let h = &self.a.header;
        let mut v = vec![("Method".into(), h.method_name()), ("Solid".into(), "+".into())];
        if let Some(d) = h.dictionary_size() {
            v.push(("Dictionary".into(), format!("{} KB", d >> 10)));
        }
        v
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some(k) = i.checked_sub(self.dirs()) else { return Ok(Box::new(io::empty())) };
        check_mem(self.a.header.unpacked_size as u64)?;
        let s = self.a.decode_stream().map_err(uerr)?;
        let st: usize = self.a.entries[..k].iter().map(|e| e.size as usize).sum();
        let raw = s.get(st..st + self.a.entries[k].size as usize).ok_or(Error::Data("UHARC".into()))?;
        let (v, ok) = self.a.finish_entry(k, raw.to_vec());
        if ok { Ok(Box::new(io::Cursor::new(v))) } else { Err(Error::Crc) }
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let nd = self.dirs();
        for &i in want.iter().take_while(|i| **i < nd) {
            sink.item(i, &self.items[i], Ok(&mut io::empty()))?;
        }
        if want.last().map_or(true, |i| *i < nd) {
            return Ok(());
        }
        check_mem(self.a.header.unpacked_size as u64)?;
        let s = match self.a.decode_stream() {
            Ok(s) => s,
            Err(e) => {
                let m = uerr(e).to_string();
                for &i in want.iter().filter(|i| **i >= nd) {
                    sink.item(i, &self.items[i], Err(Error::Msg(m.clone())))?;
                }
                return Ok(());
            }
        };
        let mut pos = 0;
        let mut w = want.iter().skip_while(|i| **i < nd).peekable();
        for (k, e) in self.a.entries.iter().enumerate() {
            let r = pos..pos + e.size as usize;
            pos = r.end;
            let i = k + nd;
            if w.next_if(|x| **x == i).is_none() {
                continue;
            }
            let Some(raw) = s.get(r) else {
                sink.item(i, &self.items[i], data("UHARC"))?;
                continue;
            };
            let (v, ok) = self.a.finish_entry_slice(k, raw);
            let r: Result<&mut dyn io::Read> = Ok(&mut CrcCheck::new(&v[..], (!ok).then_some(e.crc32)));
            sink.item(i, &self.items[i], r)?;
        }
        Ok(())
    }
}
