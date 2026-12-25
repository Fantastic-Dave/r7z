//! Apple File System, read through the `apfs` crate. Encrypted volumes are
//! listed but cannot be opened.
use crate::arc::*;
use crate::error::*;
use crate::io::*;
use crate::util::*;
use apfs::{catalog, omap, superblock, ApfsError, ApfsVolume, EntryKind};
use std::io;
use std::sync::Mutex;

impl From<ApfsError> for Error {
    fn from(e: ApfsError) -> Self {
        match e {
            ApfsError::Io(e) => Error::Io(e),
            ApfsError::Unsupported(s) => Error::Unsupported(format!("APFS: {s}")),
            e => Error::Data(format!("APFS: {e}")),
        }
    }
}
struct Vol {
    v: Mutex<ApfsVolume<SrcReader>>,
    /// Catalog and object map roots; `None` for sealed volumes, whose
    /// extents live elsewhere.
    roots: Option<(u64, u64)>,
}
struct Apfs {
    src: Source,
    bs: u32,
    vols: Vec<Vol>,
    items: Vec<Entry>,
    /// Volume, path inside it and object of each item.
    refs: Vec<Option<(usize, String, u64)>>,
    props: Vec<(String, String)>,
    warn: Vec<String>,
}
pub fn is_apfs(h: &[u8]) -> bool {
    h.get(32..36) == Some(b"NXSB") && le32(h, 36).is_power_of_two()
}
fn time(t: i64) -> Option<FileTime> {
    (t != 0).then(|| from_unix(t.div_euclid(1_000_000_000), t.rem_euclid(1_000_000_000) as u32))
}
pub fn open(src: Source, _o: &OpenOpts) -> Result<Box<dyn Archive>> {
    let mut r = src.reader(0, src.len());
    let sb = superblock::read_nxsb(&mut r)?;
    let sb = superblock::find_latest_nxsb(&mut r, &sb)?;
    let bs = sb.block_size;
    let top = omap::read_omap_tree_root(&mut r, sb.omap_oid, bs)?;
    let list = ApfsVolume::volumes(&mut r)?;
    let mut a = Apfs { src: src.clone(), bs, vols: vec![], items: vec![], refs: vec![], props: vec![("Cluster Size".into(), bs.to_string())], warn: vec![] };
    let many = list.len() > 1;
    let mut seen = std::collections::HashSet::new();
    for v in list {
        let d = match v.details {
            Ok(d) => d,
            Err(e) => {
                a.warn.push(e.to_string());
                continue;
            }
        };
        let mut base = String::new();
        if many {
            base = d.name.replace('/', "_");
            if base.is_empty() || !seen.insert(base.clone()) {
                base = format!("{base}~{}", v.index);
            }
            a.items.push(Entry { encrypted: d.encrypted, ..Entry::dir(&*base) });
            a.refs.push(None);
            base.push('/');
        } else {
            a.props.push(("Volume Name".into(), d.name.clone()));
        }
        if d.encrypted {
            a.warn.push(format!("Volume \"{}\" is encrypted and cannot be read", d.name));
            continue;
        }
        let r = a.volume(&base, v.index, v.oid, top, d.sealed);
        if let Err(e) = r {
            if !many {
                return Err(e);
            }
            a.warn.push(e.to_string());
        }
    }
    Ok(Box::new(a))
}
impl Apfs {
    fn volume(&mut self, base: &str, index: usize, oid: u64, top: u64, sealed: bool) -> Result<()> {
        let mut r = self.src.reader(0, self.src.len());
        let mut v = ApfsVolume::open_volume(self.src.reader(0, self.src.len()), index)?;
        // The limit is on what one compressed file may unpack to in memory.
        v.set_max_in_memory(Some((physical_memory() / 2).max(1 << 28)));
        let mut roots = None;
        if !sealed {
            let b = omap::omap_lookup(&mut r, top, self.bs, oid)?;
            let (_, d) = apfs::object::read_object(&mut r, b, self.bs)?;
            let s = superblock::ApfsSuperblock::parse(&d)?;
            let om = omap::read_omap_tree_root(&mut r, s.omap_oid, self.bs)?;
            roots = Some((omap::omap_lookup(&mut r, om, self.bs, s.root_tree_oid)?, om));
        }
        let all = v.walk()?;
        // Owners and modes cost a tree lookup per item.
        let full = all.len() < 50_000;
        for w in all {
            let p = w.path.trim_matches('/').to_string();
            let e = w.entry;
            let mut x = if e.kind == EntryKind::Directory { Entry::dir(format!("{base}{p}")) } else { Entry::file(format!("{base}{p}"), e.size) };
            x.mtime = time(e.modify_time);
            x.ctime = time(e.create_time);
            if e.kind == EntryKind::Symlink {
                let t = v.get_xattr(&w.path, catalog::SYMLINK_XATTR_NAME)?.unwrap_or_default();
                x.symlink = Some(text(cstr(&t)));
                x.size = Some(0);
            }
            if let (true, Some((c, o))) = (full, roots) {
                if let Ok(i) = catalog::lookup_inode(&mut r, c, o, self.bs, e.oid) {
                    x.mode = Some(i.mode as u32);
                    (x.user, x.group) = (i.uid.to_string(), i.gid.to_string());
                    if x.size.is_some_and(|s| s != i.size()) && e.kind == EntryKind::File {
                        x.method = "decmpfs".into();
                    }
                }
            }
            let data = e.kind == EntryKind::File;
            self.refs.push(data.then_some((self.vols.len(), w.path, e.oid)));
            self.items.push(x);
        }
        self.vols.push(Vol { v: Mutex::new(v), roots });
        Ok(())
    }
}
impl Archive for Apfs {
    crate::arc_basics!("APFS");
    fn info(&self) -> Vec<(String, String)> {
        self.props.clone()
    }
    fn warnings(&self) -> Vec<String> {
        self.warn.clone()
    }
    fn stream(&self, i: usize) -> Result<Rd> {
        let Some((v, path, oid)) = &self.refs[i] else { return Ok(Box::new(io::empty())) };
        let size = self.items[i].size.unwrap_or(0);
        let vol = &self.vols[*v];
        if let Some((c, o)) = vol.roots {
            let mut r = self.src.reader(0, self.src.len());
            let n = catalog::lookup_inode(&mut r, c, o, self.bs, *oid)?;
            // Compressed files have no data of their own.
            if n.size() == size {
                let mut ext = vec![];
                for x in catalog::lookup_extents(&mut r, c, o, self.bs, n.private_id)? {
                    let p = x.value.phys_block_num;
                    ext.push((x.logical_addr, x.value.length(), if p == 0 { None } else { Some(p.checked_mul(self.bs as u64).ok_or(Error::Data("APFS extent".into()))?) }));
                }
                let s = Extents::new(&self.src, ext, size);
                return Ok(Box::new(s.reader(0, size)));
            }
        }
        check_mem(size)?;
        let mut v = vol.v.lock().map_err(|_| Error::Data("APFS".into()))?;
        Ok(Box::new(io::Cursor::new(v.read_file(path)?)))
    }
}
