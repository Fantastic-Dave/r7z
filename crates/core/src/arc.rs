//! What every archive format looks like from the outside.
use crate::error::*;
use crate::io::*;
use crate::util::FileTime;
use std::any::Any;
use std::io::{self, Read, Seek, Write};
use std::path::PathBuf;
use std::sync::Arc;

pub const ATTR_READONLY: u32 = 1;
pub const ATTR_DIR: u32 = 0x10;
pub const ATTR_ARCHIVE: u32 = 0x20;
pub const ATTR_REPARSE: u32 = 0x400;
pub const ATTR_UNIX: u32 = 0x8000;

#[derive(Clone, Debug, Default)]
pub struct Entry {
    /// Always `/` separated.
    pub path: String,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub packed: Option<u64>,
    pub mtime: Option<FileTime>,
    pub ctime: Option<FileTime>,
    pub atime: Option<FileTime>,
    /// Windows attributes, low 16 bits.
    pub attrib: Option<u32>,
    /// Unix mode including the type bits.
    pub mode: Option<u32>,
    pub crc: Option<u32>,
    pub encrypted: bool,
    pub method: String,
    /// Target, when it is known without reading the item's data.
    pub symlink: Option<String>,
    /// Path of an earlier item with the same contents.
    pub hardlink: Option<String>,
    pub comment: String,
    /// "Delete this file" marker in 7z.
    pub anti: bool,
    pub block: Option<usize>,
    pub user: String,
    pub group: String,
}
impl Entry {
    pub fn file(path: impl Into<String>, size: u64) -> Self {
        Entry { path: path.into(), size: Some(size), packed: Some(size), ..Default::default() }
    }
    pub fn dir(path: impl Into<String>) -> Self {
        Entry { path: path.into(), is_dir: true, ..Default::default() }
    }
    pub fn is_symlink(&self) -> bool {
        self.symlink.is_some() || self.mode.map_or(false, |m| m & 0o170000 == 0o120000)
    }
    /// The 32-bit attribute word as 7-Zip stores it.
    pub fn attr_word(&self) -> u32 {
        let mut a = self.attrib.unwrap_or(0) & 0x7fff;
        if self.is_dir {
            a |= ATTR_DIR;
        }
        if let Some(m) = self.mode {
            a |= ATTR_UNIX | m << 16;
            if m & 0o222 == 0 {
                a |= ATTR_READONLY;
            }
        }
        a
    }
    pub fn set_attr_word(&mut self, a: u32) {
        self.attrib = Some(a & 0x7fff);
        if a & ATTR_UNIX != 0 {
            self.mode = Some(a >> 16);
        }
        if a & ATTR_DIR != 0 {
            self.is_dir = true;
        }
    }
}

pub type PwFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;
/// Opens a file next to the archive, for multi-volume sets.
pub type VolFn = Arc<dyn Fn(&str) -> Option<Source> + Send + Sync>;

#[derive(Clone)]
pub struct OpenOpts {
    pub password: PwFn,
    pub volumes: VolFn,
    /// File name without directories.
    pub name: String,
    pub threads: usize,
    /// Folder of the file on disk, for formats whose keys lie near it.
    pub dir: Option<PathBuf>,
}
impl Default for OpenOpts {
    fn default() -> Self {
        OpenOpts { password: Arc::new(|| None), volumes: Arc::new(|_| None), name: String::new(), threads: crate::util::cpus(), dir: None }
    }
}
impl OpenOpts {
    pub fn with_password(p: &str) -> Self {
        let p = p.to_string();
        OpenOpts { password: Arc::new(move || Some(p.clone())), ..Default::default() }
    }
    pub fn pw(&self) -> Result<String> {
        (self.password)().ok_or(Error::PasswordNeeded)
    }
}

/// Receives extracted items. Returning an error stops the whole operation, so
/// problems with one item should be recorded and `Ok` returned.
pub trait Sink {
    fn item(&mut self, index: usize, e: &Entry, data: Result<&mut dyn Read>) -> Result<()>;
}
impl<F: FnMut(usize, &Entry, Result<&mut dyn Read>) -> Result<()>> Sink for F {
    fn item(&mut self, index: usize, e: &Entry, data: Result<&mut dyn Read>) -> Result<()> {
        self(index, e, data)
    }
}

pub trait Archive: Send + Any {
    fn kind(&self) -> &'static str;
    fn entries(&self) -> &[Entry];
    /// Facts about the archive for `l` and the info dialog.
    fn info(&self) -> Vec<(String, String)> {
        vec![]
    }
    /// Non-fatal problems found while opening.
    fn warnings(&self) -> Vec<String> {
        vec![]
    }
    /// Contents of one item, for formats with independent items.
    fn stream(&self, index: usize) -> Result<Rd>;
    /// Extract the wanted items (ascending indices) in archive order.
    fn extract(&mut self, want: &[usize], sink: &mut dyn Sink) -> Result<()> {
        for &i in want {
            let e = &self.entries()[i];
            if e.is_dir {
                sink.item(i, e, Ok(&mut io::empty()))?;
                continue;
            }
            match self.stream(i) {
                Ok(mut r) => sink.item(i, e, Ok(&mut r))?,
                Err(er) => sink.item(i, e, Err(er))?,
            }
        }
        Ok(())
    }
    /// An item that is itself the real archive (tar in gz, cpio in rpm).
    fn inner(&self) -> Option<usize> {
        None
    }
    /// Random access to a stored item, so nested images need no temp file.
    fn source(&self, _index: usize) -> Option<Source> {
        None
    }
    /// Bytes of the file that belong to the archive, if known.
    fn phys_size(&self) -> Option<u64> {
        None
    }
    fn as_any(&self) -> &dyn Any;
}
#[macro_export]
macro_rules! arc_basics {
    ($kind:expr) => {
        fn kind(&self) -> &'static str {
            $kind
        }
        fn entries(&self) -> &[$crate::arc::Entry] {
            &self.items
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    };
}

/// An archive that is just a list of byte ranges of a source.
pub struct Ranges {
    pub kind: &'static str,
    pub items: Vec<Entry>,
    pub data: Vec<Option<Source>>,
    pub props: Vec<(String, String)>,
    pub main: Option<usize>,
    /// Items as they are stored, for those formats that can be written.
    pub raw: std::collections::HashMap<usize, Raw>,
    /// What a new version of the archive takes over from this one.
    pub head: Vec<u8>,
}
/// An item in its stored form.
#[derive(Clone)]
pub struct Raw {
    pub src: Source,
    pub size: u64,
    /// The format's own number for the compression, or flags.
    pub code: u64,
    /// The item's record, or what else is worth keeping.
    pub x: Vec<u8>,
}
impl Ranges {
    pub fn new(kind: &'static str) -> Self {
        Ranges { kind, items: vec![], data: vec![], props: vec![], main: None, raw: Default::default(), head: vec![] }
    }
    pub fn add(&mut self, e: Entry, s: Option<Source>) {
        self.items.push(e);
        self.data.push(s);
    }
    pub fn done(self) -> Result<Box<dyn Archive>> {
        Ok(Box::new(self))
    }
}
impl Archive for Ranges {
    fn kind(&self) -> &'static str {
        self.kind
    }
    fn entries(&self) -> &[Entry] {
        &self.items
    }
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        Ok(match &self.data[i] {
            Some(s) => Box::new(Exact { r: s.reader(0, s.len()), left: s.len() }),
            None => Box::new(io::empty()),
        })
    }
    fn source(&self, i: usize) -> Option<Source> {
        self.data[i].clone()
    }
    fn inner(&self) -> Option<usize> {
        self.main
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

// -------------------------------------------------------------- writing

pub trait WriteSeek: Write + Seek {}
impl<T: Write + Seek> WriteSeek for T {}

pub enum ItemSrc {
    /// No data: directories, empty files, anti-items.
    None,
    File(PathBuf),
    Mem(Vec<u8>),
    Stdin,
    /// Item of the archive being updated, copied unchanged where possible.
    Old(usize),
}
pub struct NewItem {
    pub e: Entry,
    pub src: ItemSrc,
    /// The item of the old archive whose place this one takes.
    pub was: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Method {
    pub name: String,
    pub params: Vec<(String, String)>,
}
#[derive(Clone)]
pub struct WriteOpts {
    pub level: u32,
    pub methods: Vec<Method>,
    /// Bytes per solid block; 0 = not solid, None = by level.
    pub solid: Option<u64>,
    pub solid_files: Option<usize>,
    pub solid_ext: bool,
    pub encrypt_headers: bool,
    pub compress_headers: bool,
    pub password: Option<String>,
    pub threads: usize,
    /// None = choose by file type, Some("off") or a filter name.
    pub filter: Option<String>,
    /// Sort by file type rather than by path.
    pub sort_ext: bool,
    pub keep_mtime: bool,
    pub keep_ctime: bool,
    pub keep_atime: bool,
    pub keep_attr: bool,
    /// Zip: ZipCrypto, AES128, AES192, AES256.
    pub zip_enc: String,
    /// Tar flavour: gnu, pax, ustar.
    pub tar_format: String,
    pub comment: Option<String>,
    /// Name to record inside gzip.
    pub inner_name: String,
    pub check: String,
    /// Settings that only one format knows, such as its version.
    pub extra: Vec<(String, String)>,
}
impl WriteOpts {
    pub fn get(&self, k: &str) -> Option<&str> {
        self.extra.iter().rev().find(|x| x.0 == k).map(|x| &*x.1)
    }
}
impl Default for WriteOpts {
    fn default() -> Self {
        WriteOpts {
            level: 5,
            methods: vec![],
            solid: None,
            solid_files: None,
            solid_ext: false,
            encrypt_headers: false,
            compress_headers: true,
            password: None,
            threads: crate::util::cpus(),
            filter: None,
            sort_ext: true,
            keep_mtime: true,
            keep_ctime: false,
            keep_atime: false,
            keep_attr: true,
            zip_enc: "AES256".into(),
            tar_format: "gnu".into(),
            comment: None,
            inner_name: String::new(),
            check: "CRC64".into(),
            extra: vec![],
        }
    }
}

/// Progress of a write; also the place where unreadable files are reported.
pub trait Progress: Send {
    /// About to compress this item.
    fn start(&mut self, _path: &str) {}
    /// Uncompressed bytes consumed since the last call. Err cancels.
    fn advance(&mut self, _n: u64) -> Result<()> {
        Ok(())
    }
    /// A file could not be read; it is left out (or empty) and work goes on.
    fn warn(&mut self, _path: &str, _e: &Error) {}
}
pub struct Quiet;
impl Progress for Quiet {}

/// Opens an item's data and counts what is read from it.
pub fn open_src(src: &ItemSrc, old: Option<&dyn Archive>) -> Result<Rd> {
    Ok(match src {
        ItemSrc::None => Box::new(io::empty()),
        ItemSrc::File(p) => Box::new(std::fs::File::open(p)?),
        ItemSrc::Mem(v) => Box::new(io::Cursor::new(v.clone())),
        ItemSrc::Stdin => Box::new(io::stdin()),
        ItemSrc::Old(i) => old.ok_or_else(|| Error::Msg("no archive to copy from".into()))?.stream(*i)?,
    })
}
pub struct ProgRead<'a> {
    pub r: Rd,
    pub p: &'a mut dyn Progress,
}
impl Read for ProgRead<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.r.read(b)?;
        self.p.advance(n as u64)?;
        Ok(n)
    }
}
