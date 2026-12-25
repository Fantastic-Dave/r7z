//! Formats read through libraries of their own: classic Macintosh and CP/M
//! archives (the newtua crates), and installers, mail and documents
//! (exav-unpack). Both are safe Rust; sizes are checked here before they run.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use exav_unpack as ex;
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::sync::Arc;

/// Seconds between 1904, where Macintosh time starts, and 1601.
fn mac_time(t: u32) -> Option<FileTime> {
    (t != 0).then(|| (t as u64 + 9_561_628_800) * 10_000_000)
}
const MAC_HI: &str = "ÄÅÇÉÑÖÜáàâäãåçéèêëíìîïñóòôöõúùûü†°¢£§•¶ß®©™´¨≠ÆØ∞±≤≥¥µ∂∑∏π∫ªºΩæø¿¡¬√ƒ≈∆«»…\u{a0}ÀÃÕŒœ–—“”‘’÷◊ÿŸ⁄€‹›ﬁﬂ‡·‚„‰ÂÊÁËÈÍÎÏÌÓÔ\u{f8ff}ÒÚÛÙıˆ˜¯˘˙˚¸˝˛ˇ";
/// Names are UTF-8 in new archives and Mac Roman in old ones.
pub fn mac_name(b: &[u8]) -> String {
    let one = |c: u8| if c < 128 { c as char } else { MAC_HI.chars().nth(c as usize - 128).unwrap_or('_') };
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|c| one(*c)).collect(),
    }
}
fn oops(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::Unsupported => Error::Unsupported(e.to_string()),
        io::ErrorKind::PermissionDenied => Error::PasswordNeeded,
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::Other => {
            let s = e.to_string();
            let l = s.to_lowercase();
            if l.contains("password") {
                Error::WrongPassword
            } else if l.contains("crc") || l.contains("checksum") {
                Error::Crc
            } else if l.contains("unsupported") || l.contains("not supported") {
                Error::Unsupported(s)
            } else {
                Error::Data(s)
            }
        }
        _ => Error::Io(e),
    }
}

/// Output that may not grow past what the archive announced.
struct Cap(Vec<u8>, u64);
impl Write for Cap {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.0.len() as u64 + b.len() as u64 > self.1 {
            return Err(io::Error::other("more data than announced"));
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
type ReadFn = Box<dyn Fn(usize, &mut Cap) -> io::Result<()> + Send + Sync>;
struct Held {
    kind: &'static str,
    items: Vec<Entry>,
    read: ReadFn,
    main: Option<usize>,
}
impl Archive for Held {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn inner(&self) -> Option<usize> {
        self.main
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let n = self.items[i].size.unwrap_or(0);
        check_mem(n)?;
        let mut c = Cap(vec![], self.items[i].size.unwrap_or(1 << 32));
        (self.read)(i, &mut c).map_err(oops)?;
        if (c.0.len() as u64) < n {
            return data("less data than announced");
        }
        Ok(Box::new(io::Cursor::new(c.0)))
    }
}
/// The whole archive in memory, where these libraries want it.
fn whole(s: &Source) -> Result<Vec<u8>> {
    check_mem(s.len())?;
    Ok(s.get(0, s.len() as usize)?)
}
/// No method packs better than this; larger claims are made up.
fn sane(items: &[Entry], len: u64) -> Result<()> {
    if items.len() > 1 << 20 || items.iter().any(|e| e.size.unwrap_or(0) > len.saturating_mul(1 << 16)) {
        return data("impossible size");
    }
    Ok(())
}
fn main_of(items: &[Entry]) -> Option<usize> {
    let mut d = items.iter().enumerate().filter(|(_, e)| !e.is_dir && !e.path.ends_with(":rsrc"));
    let (i, e) = d.next()?;
    let l = e.path.to_ascii_lowercase();
    (d.next().is_none() && [".sit", ".cpt", ".sea", ".hqx", ".bin", ".img", ".image", ".dmg", ".pit", ".sitx", ".zip", ".tar", ".gz"].iter().any(|x| l.ends_with(x))).then_some(i)
}
fn ent(name: &[u8], rsrc: bool, size: u64, m: Option<FileTime>, c: Option<FileTime>) -> Entry {
    let mut p = mac_name(name);
    if rsrc {
        p += ":rsrc";
    }
    let mut e = Entry::file(p, size);
    e.mtime = m;
    e.ctime = c;
    e
}
macro_rules! held {
    ($kind:expr, $src:expr, $a:expr, |$e:ident| $conv:expr) => {{
        let a = $a.map_err(oops)?;
        let items: Vec<Entry> = a.entries().iter().map(|$e| $conv).collect();
        sane(&items, $src.len())?;
        let main = main_of(&items);
        Ok(Box::new(Held { kind: $kind, items, read: Box::new(move |i, w| a.read_entry(i, w)), main }) as Box<dyn Archive>)
    }};
}
macro_rules! mac {
    ($e:ident) => {
        ent($e.name(), $e.is_resource_fork(), $e.size(), mac_time($e.modification_date()), mac_time($e.creation_date()))
    };
}
fn dir(mut e: Entry, d: bool) -> Entry {
    if d {
        e.is_dir = true;
        e.size = Some(0);
    }
    e
}
fn enc(mut e: Entry, x: bool) -> Entry {
    e.encrypted = x;
    e
}

pub fn is_sit(h: &[u8]) -> bool {
    h.get(10..14) == Some(b"rLau") && (h.starts_with(b"SIT!") || h.starts_with(b"ST"))
        || h.starts_with(b"StuffIt (c)1997-")
        || h.starts_with(b"MZ") && h.get(4100..4104) == Some(&[0x42, 0x03, 0xe8, 0x53])
}
pub fn open_sit(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use newtua_stuffit::{sit5::*, stuffit::*};
    let d = whole(&s)?;
    if d.get(10..14) == Some(b"rLau") {
        return held!("StuffIt", s, StuffItArchive::open(&d[..]), |e| enc(dir(mac!(e), e.is_directory()), e.is_encrypted()));
    }
    let locked = StuffIt5Archive::open(&d[..]).map_err(oops)?.is_encrypted();
    let a = if locked {
        let p = o.pw()?;
        let a = StuffIt5Archive::open_with_password(&d[..], p.as_bytes()).map_err(oops)?;
        if !matches!(a.password_status(), PasswordStatus::Correct | PasswordStatus::NotEncrypted) {
            return Err(Error::WrongPassword);
        }
        Ok(a)
    } else {
        StuffIt5Archive::open(&d[..])
    };
    held!("StuffIt", s, a, |e| enc(dir(mac!(e), e.is_directory()), e.is_encrypted()))
}
pub fn open_sitx(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use newtua_stuffit::sitx::*;
    held!("StuffItX", s, SitxArchive::open(whole(&s)?), |e| {
        let mut n = ent(e.name(), e.is_resource_fork(), e.size(), e.modification_filetime(), e.creation_filetime());
        n.method = e.compression_name().into();
        n.packed = Some(e.compressed_size());
        n.mode = e.posix_permissions().map(|m| m & 0xfff | if e.is_directory() { 0o40000 } else { 0o100000 });
        dir(n, e.is_directory())
    })
}
/// Compact Pro has no signature; its directory at the end has a checksum.
pub fn open_cpt(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use newtua_mac::compactpro::*;
    let h = s.upto(0, 8)?;
    let at = be32(&h, 4) as u64;
    if h.len() < 8 || h[0] != 1 || at < 8 || at + 7 > s.len() || s.len() - at > 16 << 20 {
        return Err(Error::NotArchive);
    }
    let d = whole(&s)?;
    if !CompactProArchive::recognize(&d) {
        return Err(Error::NotArchive);
    }
    held!("CompactPro", s, CompactProArchive::open(&d[..]), |e| dir(mac!(e), e.is_directory()))
}
pub fn is_hqx(h: &[u8]) -> bool {
    let h = &h[..h.len().min(8192)];
    h.windows(40).any(|w| w == b"(This file must be converted with BinHex")
}
pub fn open_hqx(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    held!("BinHex", s, newtua_mac::binhex::BinHexArchive::open(&whole(&s)?[..]), |e| ent(e.name(), e.is_resource_fork(), e.size(), None, None))
}
pub fn is_macbin(h: &[u8]) -> bool {
    h.len() >= 128 && h[0] == 0 && (1..64).contains(&h[1]) && h[74] == 0 && h[82] == 0 && newtua_mac::macbinary::MacBinaryArchive::recognize(&h[..128])
}
pub fn open_macbin(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    held!("MacBinary", s, newtua_mac::macbinary::MacBinaryArchive::open(&whole(&s)?[..]), |e| mac!(e))
}
pub fn open_apple(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let stem = o.name.strip_prefix("._").unwrap_or(o.name.rsplit_once('.').map_or(&*o.name, |x| x.0)).to_string();
    held!("AppleSingle", s, newtua_mac::applesingle::AppleSingleArchive::open(&whole(&s)?[..]), |e| {
        let n = if e.name().is_empty() { stem.as_bytes() } else { e.name() };
        ent(n, e.is_resource_fork(), e.size(), e.modification_date().and_then(mac_time), e.creation_date().and_then(mac_time))
    })
}
pub fn is_pit(h: &[u8]) -> bool {
    h.starts_with(b"PMag") || h.starts_with(b"PMa4") || h.starts_with(b"PMa5") || h.starts_with(b"PMa6")
}
pub fn open_pit(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use newtua_mac::packit::PackItArchive;
    let d = whole(&s)?;
    let mut a = PackItArchive::open(&d[..]);
    if a.as_ref().map_or(true, |a| a.entries().iter().any(|e| e.is_encrypted())) && matches!(d.get(3), Some(b'5' | b'6')) {
        a = PackItArchive::open_with_password(&d[..], o.pw()?.as_bytes());
    }
    held!("PackIt", s, a, |e| enc(mac!(e), e.is_encrypted()))
}
pub fn open_alz(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    use newtua_alz::*;
    // name.alz, name.a00, name.a01 ... name.b00
    let mut v = vec![whole(&s)?];
    let stem = o.name.rsplit_once('.').map_or(&*o.name, |x| x.0);
    for i in 0..2600 {
        let Some(p) = (o.volumes)(&format!("{stem}.{}{:02}", (b'a' + (i / 100) as u8) as char, i % 100)) else { break };
        check_mem(v.iter().map(|x| x.len() as u64).sum::<u64>() + p.len())?;
        v.push(whole(&p)?);
    }
    let r: Vec<&[u8]> = v.iter().map(|x| &x[..]).collect();
    let mut a = AlzArchive::open_volumes(&r);
    if a.as_ref().map_or(false, |a| a.entries().iter().any(|e| e.is_encrypted())) {
        a = AlzArchive::open_volumes_with_password(&r, o.pw()?.as_bytes());
        if matches!(a.as_ref().map(|a| a.password_status()), Ok(PasswordStatus::Wrong)) {
            return Err(Error::WrongPassword);
        }
    }
    let total: u64 = v.iter().map(|x| x.len() as u64).sum();
    struct N(u64);
    impl N {
        fn len(&self) -> u64 {
            self.0
        }
    }
    held!("Alz", N(total), a, |e| {
        let mut n = Entry::file(korean(e.name()), e.size());
        n.mtime = Some(from_dos(e.dostime()));
        n.method = match e.method() {
            0 => "Store".into(),
            1 => "BZip2".into(),
            2 => "Deflate".into(),
            m => m.to_string(),
        };
        enc(dir(n, e.is_dir()), e.is_encrypted())
    })
}
/// ALZip writes names in the Korean code page.
fn korean(b: &[u8]) -> String {
    encoding_rs::EUC_KR.decode_without_bom_handling(b).0.replace('\\', "/")
}
pub fn open_lbr(s: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let d = whole(&s)?;
    let a = newtua_dos::lbr::LbrArchive::open(&d[..]).map_err(oops)?;
    struct L(newtua_dos::lbr::LbrArchive, Vec<u8>);
    impl L {
        fn entries(&self) -> &[newtua_dos::lbr::LbrEntry] {
            self.0.entries()
        }
        /// The checksum is of whole sectors, and optional.
        fn read_entry(&self, i: usize, w: &mut Cap) -> io::Result<()> {
            let r = self.0.read_entry(i, w);
            let (e, Err(x)) = (&self.0.entries()[i], &r) else { return r };
            if !x.to_string().contains("CRC") {
                return r;
            }
            for h in self.1.chunks_exact(32).skip(1).take(4096).filter(|h| h[0] == 0) {
                let n = format!("{}.{}", mac_name(&h[1..9]).trim(), mac_name(&h[9..12]).trim());
                let (at, len, crc) = (le16(h, 12) as usize * 128, le16(h, 14) as usize * 128, le16(h, 16));
                let Some(b) = self.1.get(at..at + len).filter(|_| n.trim_end_matches('.') == mac_name(e.name())) else { continue };
                if crc == 0 || crc == ccitt(b) {
                    w.0.clear();
                    return w.write_all(&b[..b.len().min(e.size() as usize)]);
                }
            }
            r
        }
    }
    held!("Lbr", s, Ok::<_, io::Error>(L(a, d)), |e| {
        let mut n = Entry::file(mac_name(e.name()), e.size());
        // Days since 31 December 1977; the time is in DOS format.
        let (d, t) = (e.modification_date() as u64, e.modification_time() as u64);
        n.mtime = (d != 0).then(|| (d + 137_699) * 864_000_000_000 + ((t >> 11) * 3600 + (t >> 5 & 63) * 60 + (t & 31) * 2) * 10_000_000);
        n
    })
}
fn ccitt(b: &[u8]) -> u16 {
    b.iter().fold(0, |c, x| (0..8).fold(c ^ (*x as u16) << 8, |c, _| c << 1 ^ if c >> 15 != 0 { 0x1021 } else { 0 }))
}
pub fn open_crunch(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let a = newtua_dos::crunch_cpm::CrunchArchive::open(&whole(&s)?[..]).map_err(oops)?;
    let e = &a.entries()[0];
    let n = mac_name(e.name());
    let mut n = Entry::file(if n.is_empty() { o.name.clone() } else { n }, 0);
    n.size = None;
    n.method = e.compression_name().into();
    Ok(Box::new(Held { kind: "Crunch", items: vec![n], read: Box::new(move |i, w| a.read_entry(i, w)), main: None }))
}
pub fn open_pp20(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let a = newtua_amiga::powerpacker::PowerPackerFile::open(&whole(&s)?).map_err(oops)?;
    let n = Entry::file(o.name.strip_suffix(".pp").unwrap_or(&o.name).to_string(), a.decoded_len() as u64);
    Ok(Box::new(Held { kind: "PowerPacker", items: vec![n], read: Box::new(move |_, w| w.write_all(&a.decode()?)), main: None }))
}

// ------------------------------------------------------------ exav-unpack

/// A `Source` as that library wants it, with the last block kept.
struct Bytes(Source, RefCell<(usize, Vec<u8>)>);
const BLOCK: usize = 64 << 10;
impl ex::ByteSource for Bytes {
    fn len(&self) -> usize {
        self.0.len() as usize
    }
    fn identity(&self) -> (usize, usize) {
        (Arc::as_ptr(&self.0).cast::<u8>() as usize, ex::ByteSource::len(self))
    }
    fn window(&self, off: usize, len: usize) -> std::borrow::Cow<'_, [u8]> {
        let len = len.min(ex::ByteSource::len(self).saturating_sub(off));
        if len == 0 {
            return vec![].into();
        }
        let (b, o) = (off / BLOCK * BLOCK, off % BLOCK);
        if o + len <= BLOCK {
            let mut c = self.1.borrow_mut();
            if c.0 != b || c.1.is_empty() {
                *c = (b, self.0.upto(b as u64, BLOCK).unwrap_or_default());
            }
            return c.1.get(o..(o + len).min(c.1.len())).unwrap_or(&[]).to_vec().into();
        }
        self.0.upto(off as u64, len).unwrap_or_default().into()
    }
}
struct Ex {
    kind: &'static str,
    fmt: ex::Format,
    src: Source,
    items: Vec<Entry>,
    pass: Vec<String>,
    warn: Vec<String>,
}
impl Ex {
    fn budget(&self) -> ex::Budget {
        let mut l = ex::Limits::default();
        let m = u64::MAX / 4;
        l.max_members = 1 << 20;
        l.max_extracted_bytes = m;
        l.max_compression_ratio = m;
        l.max_scanned_bytes = m;
        l.max_hole_bytes = m;
        // What it may hold at once; the rest is read as it goes.
        l.max_buffer_bytes = (physical_memory() / 2).min(4 << 30);
        let mut b = ex::Budget::with_passwords(l, self.pass.clone());
        b.set_verify_checksums(true);
        b.set_visit_directories(true);
        b
    }
    fn walk<T>(&self, f: &mut dyn FnMut(usize, &ex::MemberMeta, Option<ex::Member>) -> Option<T>) -> Result<Option<T>> {
        let mut i = 0;
        let r = ex::walk(self.fmt, &Bytes(self.src.clone(), Default::default()), &mut self.budget(), &mut |m, c, _| {
            i += 1;
            f(i - 1, m, c)
        });
        r.map_err(|e| Error::Data(e.to_string()))
    }
}
fn why(m: &ex::MemberMeta) -> Error {
    let s = m.unsupported.unwrap_or("no data");
    if m.encrypted {
        Error::PasswordNeeded
    } else {
        Error::Unsupported(s.into())
    }
}
/// Its errors carry ours or a message.
struct Read1<'a>(&'a mut dyn io::Read);
impl io::Read for Read1<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.read(b)
    }
}
fn open_ex(kind: &'static str, fmt: ex::Format, src: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut a = Ex { kind, fmt, src, items: vec![], pass: vec![], warn: vec![] };
    let mut items = vec![];
    let mut locked = false;
    let r = a.walk::<()>(&mut |_, m, c| {
        let mut e = Entry::file(m.name.replace('\\', "/"), 0);
        e.size = match &c {
            Some(ex::Member::Bytes(b)) => Some(b.len() as u64),
            _ => m.size,
        };
        e.packed = (m.comp_size != 0).then_some(m.comp_size);
        e.mtime = m.mtime.map(|t| match t {
            ex::Mtime::Unix(s) => from_unix(s, 0),
            ex::Mtime::Local { year, month, day, hour, minute, second } => {
                from_dos((year.saturating_sub(1980) as u32) << 25 | (month as u32) << 21 | (day as u32) << 16 | (hour as u32) << 11 | (minute as u32) << 5 | second as u32 / 2)
            }
        });
        e.mode = m.mode;
        e.is_dir = m.mode.map_or(false, |x| x & 0o170000 == 0o40000) || e.path.ends_with('/');
        e.path = e.path.trim_matches('/').to_string();
        e.symlink = m.link.clone();
        e.encrypted = m.encrypted;
        locked |= m.encrypted;
        items.push(e);
        None
    });
    if let Err(e) = r {
        if items.is_empty() {
            return Err(e);
        }
        a.warn.push(e.to_string());
    }
    if items.is_empty() {
        return Err(Error::NotArchive);
    }
    a.items = items;
    if locked {
        a.pass = vec![o.pw()?];
    }
    Ok(Box::new(a))
}
impl Archive for Ex {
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
    fn stream(&self, want: usize) -> Result<Rd> {
        let r = self.walk(&mut |i, m, c| {
            if i < want {
                return None;
            }
            Some(match c {
                Some(ex::Member::Bytes(b)) => Ok(b),
                Some(ex::Member::Stream(r)) => {
                    let mut v = vec![];
                    let lim = physical_memory() / 2;
                    match io::Read::take(Read1(r), lim).read_to_end(&mut v) {
                        Ok(_) => Ok(v),
                        Err(e) => Err(oops(e)),
                    }
                }
                None => Err(why(m)),
            })
        })?;
        Ok(Box::new(io::Cursor::new(r.unwrap_or_else(|| data("entry list"))?)))
    }
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        let mut want = want.iter().peekable();
        if want.peek().is_none() {
            return Ok(());
        }
        let r = self.walk(&mut |i, m, c| {
            if want.next_if(|k| **k == i).is_none() {
                return want.peek().is_none().then_some(Ok(()));
            }
            let e = self.items.get(i)?;
            let r = match c {
                _ if e.is_dir || e.symlink.is_some() => sink.item(i, e, Ok(&mut io::empty())),
                Some(ex::Member::Bytes(_)) if m.unsupported.is_some() => sink.item(i, e, Err(why(m))),
                Some(ex::Member::Bytes(b)) => sink.item(i, e, Ok(&mut &b[..])),
                Some(ex::Member::Stream(r)) => sink.item(i, e, Ok(&mut Read1(r).by_ref())),
                None if m.unsupported.is_none() => sink.item(i, e, Ok(&mut io::empty())),
                None => sink.item(i, e, Err(why(m))),
            };
            match r {
                Err(x) => Some(Err(x)),
                Ok(_) => want.peek().is_none().then_some(Ok(())),
            }
        });
        // An error of the walk itself: what is left could not be reached.
        match r {
            Ok(Some(x)) => x,
            r => {
                let e = r.err().unwrap_or(Error::Data("entry list".into()));
                let s = e.to_string();
                for i in want {
                    sink.item(*i, &self.items[*i], Err(Error::Data(s.clone())))?;
                }
                Ok(())
            }
        }
    }
}
macro_rules! ex {
    ($f:ident, $n:expr, $v:ident) => {
        pub fn $f(s: Source, o: &OpenOpts) -> Result<Box<dyn Archive>> {
            open_ex($n, ex::Format::$v, s, o)
        }
    };
}
ex!(open_isz, "InstallShieldZ", IshieldZ);
ex!(open_ismsi, "InstallShield", IshieldMsi);
ex!(open_egg, "Egg", Egg);
ex!(open_mail, "Mail", Email);
ex!(open_tnef, "Tnef", Tnef);
ex!(open_pdf, "PDF", Pdf);
ex!(open_autoit, "AutoIt", Autoit);
ex!(open_onenote, "OneNote", OneNote);
/// An installer inside a program.
pub fn in_program(s: &Source, o: &OpenOpts) -> Option<Result<Box<dyn Archive>>> {
    match super::inno::open(s.clone(), o) {
        Ok(a) => return Some(Ok(a)),
        Err(Error::NotArchive) => {}
        // A password is asked for; other trouble must not hide the program.
        Err(e @ (Error::PasswordNeeded | Error::WrongPassword | Error::Msg(_))) => return Some(Err(e)),
        Err(_) => {}
    }
    let b: Arc<Bytes> = Arc::new(Bytes(s.clone(), Default::default()));
    let f = ex::detect(&*b)?;
    match f {
        ex::Format::IshieldMsi => open_ismsi(s.clone(), o),
        ex::Format::Autoit => open_autoit(s.clone(), o),
        _ => return None,
    }
    .ok()
    .map(Ok)
}
