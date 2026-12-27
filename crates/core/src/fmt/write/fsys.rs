//! File systems in a file: SquashFS, CramFS, ROMFS and FAT. All are made in
//! one go; changing one means making it anew.
use super::*;
use std::collections::BTreeMap;

pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    match kind {
        "SquashFS" => squash(o, v),
        "CramFS" => cram(o, v),
        "ROMFS" => romfs(o, v),
        _ => fat(o, v),
    }
}
/// A folder or a file with what is known of it.
struct Node {
    kids: BTreeMap<Vec<u8>, usize>,
    up: usize,
    file: Option<File>,
    dir: bool,
}
impl Node {
    fn mode(&self) -> u32 {
        let e = self.file.as_ref().map(|f| &f.e);
        let link = e.is_some_and(|e| e.symlink.is_some());
        let def = if self.dir { 0o755 } else if link { 0o777 } else { 0o644 };
        let m = e.and_then(|e| e.mode).unwrap_or(def);
        m & 0o7777 | if self.dir { 0o040000 } else if link { 0o120000 } else { 0o100000 }
    }
    fn time(&self) -> u32 {
        let t = self.file.as_ref().and_then(|f| f.e.mtime).unwrap_or_else(now);
        to_unix(t).0.clamp(0, u32::MAX as i64) as u32
    }
    fn link(&self) -> Option<&str> {
        self.file.as_ref()?.e.symlink.as_deref()
    }
    fn ids(&self) -> [u32; 2] {
        let e = self.file.as_ref().map(|f| &f.e);
        [e.and_then(|e| e.user.parse().ok()).unwrap_or(0), e.and_then(|e| e.group.parse().ok()).unwrap_or(0)]
    }
    fn size(&self) -> u64 {
        match self.file.as_ref().map(|f| (&f.src, f.e.size)) {
            Some((ItemSrc::File(p), _)) => std::fs::metadata(p).map_or(0, |m| m.len()),
            Some((_, s)) => s.unwrap_or(0),
            None => 0,
        }
    }
}
/// Everything as a tree; number 0 is the top.
fn nodes(o: &mut Out, v: Vec<File>, name_max: usize) -> Result<Vec<Node>> {
    let new = |up, dir| Node { kids: BTreeMap::new(), up, file: None, dir };
    let mut t = vec![new(0, true)];
    let dirs = std::mem::take(&mut o.folders);
    for f in dirs.into_iter().chain(v) {
        if f.e.mode.is_some_and(|m| !matches!(m & 0o170000, 0 | 0o040000 | 0o100000 | 0o120000)) {
            return msg(format!("{}: devices, pipes and sockets cannot be written", f.path));
        }
        let mut at = 0;
        let parts: Vec<&str> = f.path.split('/').filter(|p| !matches!(*p, "" | ".")).collect();
        if parts.is_empty() && !f.e.is_dir {
            return msg("a file has no name; the old image may be damaged");
        }
        for (i, p) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            if p.len() > name_max || *p == ".." {
                return msg(format!("{}: the name is too long for this file system", f.path));
            }
            if !t[at].dir {
                return msg(format!("{}: a file and a folder have the same name", f.path));
            }
            at = match t[at].kids.get(p.as_bytes()) {
                Some(k) if last && !(t[*k].dir && f.e.is_dir) => return msg(format!("{}: two files have the same name", f.path)),
                Some(k) => *k,
                None => {
                    let k = t.len();
                    t.push(new(at, !last || f.e.is_dir));
                    t[at].kids.insert(p.as_bytes().to_vec(), k);
                    k
                }
            };
        }
        if at > 0 {
            t[at].file = Some(f);
        }
    }
    Ok(t)
}
/// Depth first, folders after what is in them.
fn bottom_up(t: &[Node]) -> Vec<usize> {
    let mut order = vec![];
    let mut stack = vec![0];
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend(t[i].kids.values());
    }
    order.reverse();
    order
}

// ---------------------------------------------------------------- SquashFS

/// Tables in packed pieces of 8 KB.
struct Meta<'a> {
    out: Vec<u8>,
    cur: Vec<u8>,
    pack: &'a (dyn Fn(&[u8]) -> Result<Vec<u8>> + Sync),
}
impl Meta<'_> {
    fn place(&self) -> (u32, u16) {
        (self.out.len() as u32, self.cur.len() as u16)
    }
    fn put(&mut self, b: &[u8]) -> Result<()> {
        self.cur.extend(b);
        while self.cur.len() >= 8192 {
            let r = self.cur.split_off(8192);
            self.piece()?;
            self.cur = r;
        }
        Ok(())
    }
    fn piece(&mut self) -> Result<()> {
        let z = (self.pack)(&self.cur)?;
        let small = !z.is_empty() && z.len() < self.cur.len();
        let d = if small { &z } else { &self.cur };
        self.out.extend((d.len() as u16 | if small { 0 } else { 0x8000 }).to_le_bytes());
        self.out.extend(d);
        self.cur.clear();
        Ok(())
    }
    fn done(mut self) -> Result<Vec<u8>> {
        if !self.cur.is_empty() {
            self.piece()?;
        }
        Ok(self.out)
    }
}
fn squash(o: &mut Out, v: Vec<File>) -> Result<()> {
    const BS: usize = 128 << 10;
    if o.old.is_some_and(|a| a.info().iter().any(|p| p.0 == "Extended Attributes")) {
        return msg("this image has extended attributes, which would be lost; use mksquashfs");
    }
    let was = o.old.and_then(|a| a.info().into_iter().find(|p| p.0 == "Method")).map(|p| p.1.to_lowercase());
    let kind = o.o.get("kind").map(str::to_lowercase).or(was.filter(|w| w == "zstd")).unwrap_or("gzip".into());
    let level = o.o.level;
    let zs = match &*kind {
        "gzip" | "zlib" | "deflate" => false,
        "zstd" => true,
        k => return msg(format!("SquashFS is written with gzip or zstd, not {k}")),
    };
    let pack = move |b: &[u8]| -> Result<Vec<u8>> { if level == 0 { Ok(vec![]) } else if zs { zst(b, level) } else { zlib(b, level) } };
    let threads = o.o.threads.max(1);
    let t = nodes(o, v, 256)?;
    o.zeros(96)?;
    #[derive(Default, Clone)]
    struct Where {
        start: u64,
        blocks: Vec<u32>,
        frag: Option<(u32, u32)>,
        size: u64,
        holes: u64,
    }
    let mut at: Vec<Where> = vec![Default::default(); t.len()];
    let mut frags: Vec<(u64, u32)> = vec![];
    let mut frag: Vec<u8> = vec![];
    let put = |o: &mut Out, b: &[u8], z: &[u8]| -> Result<u32> {
        let small = !z.is_empty() && z.len() < b.len();
        let d = if small { z } else { b };
        o.put(d)?;
        Ok(d.len() as u32 | if small { 0 } else { 1 << 24 })
    };
    for (i, n) in t.iter().enumerate() {
        let Some(f) = n.file.as_ref().filter(|_| !n.dir && n.link().is_none()) else { continue };
        o.p.start(&f.path);
        let mut r = open_src(&f.src, o.old)?;
        let w = &mut at[i];
        w.start = o.at;
        loop {
            let b = read_chunk(&mut r, BS * threads * 2)?;
            if b.is_empty() {
                break;
            }
            w.size += b.len() as u64;
            o.p.advance(b.len() as u64)?;
            let mut c: Vec<&[u8]> = b.chunks(BS).collect();
            // What is left over shares a block with the ends of others.
            let tail = c.pop_if(|c| c.len() < BS);
            let z = each(&c, threads, |c| if c.iter().all(|x| *x == 0) { Ok(None) } else { pack(c).map(Some) })?;
            for (c, z) in c.iter().zip(z) {
                w.blocks.push(match z {
                    Some(z) => put(o, c, &z)?,
                    None => {
                        w.holes += BS as u64;
                        0
                    }
                });
            }
            if let Some(b) = tail {
                if frag.len() + b.len() > BS {
                    let p = o.at;
                    let s = put(o, &frag, &pack(&frag)?)?;
                    frags.push((p, s));
                    frag.clear();
                }
                w.frag = Some((frags.len() as u32, frag.len() as u32));
                frag.extend(b);
            }
        }
    }
    if !frag.is_empty() {
        let p = o.at;
        let s = put(o, &frag, &pack(&frag)?)?;
        frags.push((p, s));
    }
    // The blocks of a file have to follow one another: a fragment written in
    // between comes only at the end of a file, so they do.
    let mut ids: Vec<u32> = vec![];
    let mut id = |x: u32| -> Result<u16> {
        let i = ids.iter().position(|y| *y == x).unwrap_or_else(|| {
            ids.push(x);
            ids.len() - 1
        });
        u16::try_from(i).map_err(|_| Error::Msg("too many owners".into()))
    };
    let mut inodes = Meta { out: vec![], cur: vec![], pack: &pack };
    let mut listing = Meta { out: vec![], cur: vec![], pack: &pack };
    let order = bottom_up(&t);
    let mut num = vec![0u32; t.len()];
    for (k, i) in order.iter().enumerate() {
        num[*i] = k as u32 + 1;
    }
    let mut place = vec![(0u32, 0u16); t.len()];
    for &i in &order {
        let n = &t[i];
        let [u, g] = n.ids();
        let (u, g) = (id(u)?, id(g)?);
        let mut b = vec![];
        let mut head = |ty: u16| {
            b.extend(ty.to_le_bytes());
            b.extend((n.mode() as u16 & 0o7777).to_le_bytes());
            b.extend(u.to_le_bytes());
            b.extend(g.to_le_bytes());
            b.extend(words(&[n.time(), num[i]]));
        };
        if n.dir {
            let start = listing.place();
            let kids: Vec<(&Vec<u8>, usize)> = n.kids.iter().map(|(n, k)| (n, *k)).collect();
            let (mut p, mut size) = (0, 0u64);
            while p < kids.len() {
                // One header serves neighbours whose records are close.
                let (block, base) = (place[kids[p].1].0, num[kids[p].1]);
                let e = kids[p..].iter().take(256).take_while(|k| place[k.1].0 == block && (num[k.1] as i64 - base as i64).abs() < 32768).count();
                let mut d = words(&[e as u32 - 1, block, base]);
                for (name, k) in &kids[p..p + e] {
                    d.extend(place[*k].1.to_le_bytes());
                    d.extend(((num[*k] as i64 - base as i64) as i16).to_le_bytes());
                    d.extend((if t[*k].dir { 1u16 } else if t[*k].link().is_some() { 3 } else { 2 }).to_le_bytes());
                    d.extend((name.len() as u16 - 1).to_le_bytes());
                    d.extend(*name);
                }
                size += d.len() as u64;
                listing.put(&d)?;
                p += e;
            }
            let links = 2 + kids.iter().filter(|k| t[k.1].dir).count() as u32;
            let up = if i == 0 { t.len() as u32 + 1 } else { num[n.up] };
            if size + 3 < 65536 {
                head(1);
                b.extend(words(&[start.0, links]));
                b.extend((size as u16 + 3).to_le_bytes());
                b.extend(start.1.to_le_bytes());
                b.extend(words(&[up]));
            } else {
                head(8);
                b.extend(words(&[links]));
                b.extend(n32(size + 3)?);
                b.extend(words(&[start.0, up]));
                b.extend([0, 0]);
                b.extend(start.1.to_le_bytes());
                b.extend([0xff; 4]);
            }
        } else if let Some(l) = n.link() {
            head(3);
            b.extend(words(&[1, l.len() as u32]));
            b.extend(l.as_bytes());
        } else {
            let w = &at[i];
            let (f, off) = w.frag.unwrap_or((u32::MAX, 0));
            if w.start < 1 << 32 && w.size < 1 << 32 && w.holes == 0 {
                head(2);
                b.extend(words(&[w.start as u32, f, off, w.size as u32]));
            } else {
                head(9);
                b.extend(w.start.to_le_bytes());
                b.extend(w.size.to_le_bytes());
                b.extend(w.holes.to_le_bytes());
                b.extend(words(&[1, f, off, u32::MAX]));
            }
            b.extend(words(&w.blocks));
        }
        place[i] = inodes.place();
        inodes.put(&b)?;
    }
    let root = place[0];
    let it = o.at;
    o.put(&inodes.done()?)?;
    let dt = o.at;
    o.put(&listing.done()?)?;
    // Lists of places of their pieces come behind the pieces.
    let mut table = |o: &mut Out, d: &[u8]| -> Result<u64> {
        let base = o.at;
        let mut m = Meta { out: vec![], cur: vec![], pack: &pack };
        let mut l = vec![];
        for c in d.chunks(8192) {
            l.extend((base + m.out.len() as u64).to_le_bytes());
            m.put(c)?;
            if !m.cur.is_empty() {
                m.piece()?;
            }
        }
        o.put(&m.out)?;
        let p = o.at;
        o.put(&l)?;
        Ok(p)
    };
    let ft = if frags.is_empty() { u64::MAX } else { table(o, &frags.iter().flat_map(|f| [&f.0.to_le_bytes()[..], &f.1.to_le_bytes(), &[0; 4]].concat()).collect::<Vec<_>>())? };
    let idt = table(o, &words(&ids))?;
    let used = o.at;
    let mut h = b"hsqs".to_vec();
    h.extend(words(&[t.len() as u32, to_unix(now()).0 as u32, BS as u32, frags.len() as u32]));
    for x in [if zs { 6 } else { 1 }, 17, 0x200 | if frags.is_empty() { 0x10 } else { 0 }, ids.len() as u16, 4, 0] {
        h.extend(x.to_le_bytes());
    }
    for x in [(root.0 as u64) << 16 | root.1 as u64, used, idt, u64::MAX, it, dt, ft, u64::MAX] {
        h.extend(x.to_le_bytes());
    }
    o.patch(0, &h)?;
    o.align(4096)
}

// ------------------------------------------------------------ CramFS, ROMFS

fn cram(o: &mut Out, v: Vec<File>) -> Result<()> {
    const PAGE: usize = 4096;
    let t = nodes(o, v, 252)?;
    let level = o.o.level.max(1);
    // Folders from the top, each a list of records
    let mut order = vec![0];
    let mut k = 0;
    while k < order.len() {
        let i = order[k];
        order.extend(t[i].kids.values().filter(|k| t[**k].dir));
        k += 1;
    }
    let mut dir_at = vec![(0u64, 0u64); t.len()];
    let mut p = 76u64;
    for &i in &order {
        let n: u64 = t[i].kids.keys().map(|n| 12 + n.len().next_multiple_of(4) as u64).sum();
        dir_at[i] = (if n == 0 { 0 } else { p }, n);
        p += n;
    }
    let mut m = vec![0u8; p as usize];
    let mut at = dir_at.clone();
    let mut blocks = 0u32;
    for (i, n) in t.iter().enumerate().filter(|n| !n.1.dir) {
        let f = n.file.as_ref().unwrap();
        let d = match n.link() {
            Some(l) => l.as_bytes().to_vec(),
            None => {
                if n.size() >= 1 << 24 {
                    return msg(format!("{}: CramFS cannot hold files of 16 MB and more", f.path));
                }
                o.load(f)?
            }
        };
        if d.is_empty() {
            continue;
        }
        if d.len() >= 1 << 24 {
            return msg(format!("{}: CramFS cannot hold files of 16 MB and more", f.path));
        }
        let c: Vec<&[u8]> = d.chunks(PAGE).collect();
        at[i] = (m.len() as u64, d.len() as u64);
        blocks += c.len() as u32;
        let z = each(&c, o.o.threads, |c| zlib(c, level))?;
        // Where each page ends
        let mut e = m.len() as u64 + c.len() as u64 * 4;
        let mut l = vec![];
        for z in &z {
            e += z.len() as u64;
            l.extend(n32(e)?);
        }
        m.extend(l);
        for z in z {
            m.extend(z);
        }
        m.resize(m.len().next_multiple_of(4), 0);
        if m.len() > 256 << 20 {
            return msg("too large for CramFS, which ends at 256 MB");
        }
    }
    m.resize(m.len().next_multiple_of(PAGE), 0);
    let record = |i: usize, name: usize| -> [u8; 12] {
        let n = &t[i];
        let [u, g] = n.ids();
        let mut b = [0; 12];
        b[..2].copy_from_slice(&(n.mode() as u16).to_le_bytes());
        b[2..4].copy_from_slice(&(u as u16).to_le_bytes());
        b[4..8].copy_from_slice(&(at[i].1 as u32 | (g & 255) << 24).to_le_bytes());
        b[8..].copy_from_slice(&((name.div_ceil(4)) as u32 | (at[i].0 as u32 / 4) << 6).to_le_bytes());
        b
    };
    let mut h = 0x28cd_3d45u32.to_le_bytes().to_vec();
    h.extend(words(&[m.len() as u32, 3, 0]));
    h.extend(b"Compressed ROMFS");
    h.extend(words(&[0, 0, blocks, t.len() as u32]));
    h.extend(b"Compressed\0\0\0\0\0\0");
    h.extend(record(0, 0));
    for &i in &order {
        for (n, k) in &t[i].kids {
            h.extend(record(*k, n.len()));
            h.extend(n);
            h.resize(h.len().next_multiple_of(4), 0);
        }
    }
    m[..h.len()].copy_from_slice(&h);
    // The checksum is of the whole with its own place empty.
    let c = crc32fast::hash(&m);
    m[32..36].copy_from_slice(&c.to_le_bytes());
    o.put(&m)
}
fn romfs(o: &mut Out, v: Vec<File>) -> Result<()> {
    let t = nodes(o, v, 1000)?;
    let label = o.o.get("label").map(str::to_string).or_else(|| o.old?.info().into_iter().find(|p| p.0 == "Volume Name").map(|p| p.1)).unwrap_or("rom".into());
    let name = |n: &[u8]| {
        let mut b = n.to_vec();
        b.push(0);
        b.resize(b.len().next_multiple_of(16), 0);
        b
    };
    check_mem(t.iter().map(|n| n.size() + 64).sum())?;
    let mut m = b"-rom1fs-\0\0\0\0\0\0\0\0".to_vec();
    m.extend(name(label.as_bytes()));
    // Place and length of every record, whose words add up to zero.
    let mut records: Vec<(usize, usize)> = vec![];
    let be = |m: &mut [u8], p: usize, v: usize| m[p..p + 4].copy_from_slice(&(v as u32).to_be_bytes());
    let x = |n: &Node| if n.mode() & 0o111 != 0 { 8 } else { 0 };
    // The folder, its own record, that of the one above
    let mut todo = vec![(0usize, 0usize, 0usize)];
    while let Some((i, me, up)) = todo.pop() {
        let first = m.len();
        // The top has no record but its dot.
        let (me, up) = if i == 0 { (first, first) } else { (me, up) };
        if i > 0 {
            be(&mut m, me + 4, first);
        }
        let mut last: Option<(usize, usize)> = None;
        let mut start = |m: &mut Vec<u8>, kind: usize, info: usize, size: usize, n: &[u8]| -> Result<usize> {
            let p = m.len();
            if p as u64 + size as u64 > u32::MAX as u64 {
                return msg("too large for ROMFS, which ends at 4 GB");
            }
            if let Some((q, k)) = last {
                be(m, q, p | k);
            }
            last = Some((p, kind));
            m.extend([0; 16]);
            be(m, p, kind);
            be(m, p + 4, info);
            be(m, p + 8, size);
            m.extend(name(n));
            records.push((p, m.len()));
            Ok(p)
        };
        start(&mut m, if i == 0 { 9 } else { 0 }, me, 0, b".")?;
        start(&mut m, 0, up, 0, b"..")?;
        for (n, k) in &t[i].kids {
            let c = &t[*k];
            if c.dir {
                let p = start(&mut m, 1 | x(c), 0, 0, n)?;
                todo.push((*k, p, me));
                continue;
            }
            let (kind, d) = match c.link() {
                Some(l) => (3, l.as_bytes().to_vec()),
                None => (2 | x(c), o.load(c.file.as_ref().unwrap())?),
            };
            start(&mut m, kind, 0, d.len(), n)?;
            m.extend(d);
            m.resize(m.len().next_multiple_of(16), 0);
        }
    }
    let sum = |b: &[u8]| b.chunks(4).fold(0u32, |a, w| a.wrapping_add(be32(w, 0))).wrapping_neg() as usize;
    for (a, b) in records {
        let s = sum(&m[a..b]);
        be(&mut m, a + 12, s);
    }
    let full = m.len();
    be(&mut m, 8, full);
    // The first 512 bytes add up to zero as well.
    let s = sum(&m[..full.min(512)]);
    be(&mut m, 12, s);
    m.resize(full.next_multiple_of(1024), 0);
    o.put(&m)
}

// --------------------------------------------------------------------- FAT

fn fat(o: &mut Out, v: Vec<File>) -> Result<()> {
    if o.old.is_some() {
        return msg("FAT images can be made but not changed; extract it and make a new one");
    }
    let t = nodes(o, v, 1020)?;
    if let Some(n) = t.iter().find(|n| n.link().is_some()) {
        return msg(format!("{}: FAT cannot hold links", n.file.as_ref().map_or("", |f| &f.path)));
    }
    let sizes: Vec<u64> = t.iter().map(|n| if n.dir { 0 } else { n.size() }).collect();
    if let Some(i) = sizes.iter().position(|s| *s > u32::MAX as u64) {
        return msg(format!("{}: FAT cannot hold files of 4 GB and more", t[i].file.as_ref().map_or("", |f| &f.path)));
    }
    let label = o.o.get("label").unwrap_or("").to_uppercase();
    let mut vol = [b' '; 11];
    for (a, c) in vol.iter_mut().zip(label.chars().filter(|c| c.is_ascii_graphic() || *c == ' ')) {
        *a = if b"\"*+,./:;<=>?[\\]|".contains(&(c as u8)) { b'_' } else { c as u8 };
    }
    // Folders: names first, places later.
    struct Rec {
        long: Vec<u8>,
        short: [u8; 11],
        kid: usize,
    }
    let mut lists: Vec<Vec<Rec>> = vec![];
    for n in &t {
        let mut used = std::collections::HashSet::new();
        let mut low = std::collections::HashSet::new();
        let mut l = vec![];
        for (name, k) in &n.kids {
            let name = text(name);
            if name.chars().any(|c| c < ' ' || "\"*/:<>?\\|".contains(c)) || name.ends_with(['.', ' ']) {
                return msg(format!("{name}: FAT does not allow this name"));
            }
            if !low.insert(name.to_lowercase()) {
                return msg(format!("{name}: two names differ in capitals only, which FAT does not allow"));
            }
            let w: Vec<u16> = name.encode_utf16().collect();
            if w.len() > 255 {
                return msg(format!("{name}: the name is too long for this file system"));
            }
            let short = dos_name(&name, &mut used);
            let sum = short.iter().fold(0u8, |a, c| a.rotate_right(1).wrapping_add(*c));
            let n = w.len().div_ceil(13);
            let mut long = vec![];
            for i in (0..n).rev() {
                let mut u: Vec<u16> = w[i * 13..w.len().min(i * 13 + 13)].to_vec();
                if u.len() < 13 {
                    u.push(0);
                    u.resize(13, 0xffff);
                }
                let mut r = [0u8; 32];
                r[0] = i as u8 + 1 | if i + 1 == n { 0x40 } else { 0 };
                r[11] = 15;
                r[13] = sum;
                for (p, c) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].into_iter().zip(u) {
                    r[p..p + 2].copy_from_slice(&c.to_le_bytes());
                }
                long.extend(r);
            }
            l.push(Rec { long, short, kid: *k });
        }
        lists.push(l);
    }
    let bytes = |i: usize| -> u64 {
        let own = if i == 0 { (vol != [b' '; 11]) as u64 } else { 2 };
        lists[i].iter().map(|r| r.long.len() as u64 + 32).sum::<u64>() + own * 32
    };
    if let Some(i) = (0..t.len()).find(|i| bytes(*i) > 2 << 20) {
        return msg(format!("{}: too many files in one folder for FAT", t[i].file.as_ref().map_or("/", |f| &f.path)));
    }
    let need = |cs: u64| -> u64 { (1..t.len()).map(|i| if t[i].dir { bytes(i).div_ceil(cs) } else { sizes[i].div_ceil(cs) }).sum() };
    let size = match o.o.get("size") {
        Some(s) => Some(crate::fmt::sevenz_w::parse_size(s, false)? / 512),
        None => None,
    };
    struct Plan {
        bits: u32,
        spc: u64,
        reserved: u64,
        root: u64,
        fat: u64,
        total: u64,
        media: u8,
        track: (u16, u16),
    }
    let floppy = |total: u64| -> Option<(u64, u64, u8, (u16, u16))> {
        Some(match total {
            720 => (2, 112, 0xfd, (9, 2)),
            1440 => (2, 112, 0xf9, (9, 2)),
            2400 => (1, 224, 0xf9, (15, 2)),
            2880 => (1, 224, 0xf0, (18, 2)),
            5760 => (2, 240, 0xf0, (36, 2)),
            _ => return None,
        })
    };
    let plan = |total: u64| -> Option<Plan> {
        let (mut spc, mut root, media, track) = match floppy(total) {
            Some(f) => f,
            None => (if total <= 5000 { 2 } else { 1 }, 512, 0xf8, (63, 255)),
        };
        loop {
            // Try FAT12 and FAT16; FAT32 when clusters would get too large.
            let big = total > 1 << 20;
            let bits = if big { 32 } else { let c = total / spc; if c < 4085 { 12 } else { 16 } };
            if big {
                spc = (total >> 24).next_power_of_two().clamp(8, 64);
                root = 0;
            }
            let reserved = if big { 32 } else { 1 };
            root = root.max((bytes(0) / 32).next_multiple_of(16) * !big as u64);
            let mut fat = 1;
            let clusters = loop {
                let c = total.checked_sub(reserved + fat * 2 + root / 16)? / spc;
                let f = ((c + 2) * bits as u64).div_ceil(8 * 512);
                if f <= fat {
                    break c;
                }
                fat = f;
            };
            // The number of clusters alone tells the readers the kind.
            let fits = match bits {
                12 => clusters < 4085,
                16 => (4085..65525).contains(&clusters),
                _ => (65525..0xfff_fff0).contains(&clusters),
            };
            if !fits {
                if spc >= 64 {
                    return None;
                }
                spc *= 2;
                continue;
            }
            let all = need(spc * 512) + if big { bytes(0).max(1).div_ceil(spc * 512) } else { 0 };
            return (all <= clusters && root < 65536).then_some(Plan { bits, spc, reserved, root, fat, total, media, track });
        }
    };
    let p = match size {
        Some(s) => plan(s).ok_or_else(|| Error::Msg("the files do not fit into an image of this size".into()))?,
        None => {
            let sum = need(512);
            // A floppy disk if that is enough, or else whole megabytes
            let mut s = 2880;
            loop {
                if s > sum {
                    if let Some(p) = plan(s) {
                        break p;
                    }
                }
                s = if s == 2880 { 8192 } else { s + (s / 64).next_multiple_of(2048) };
                if s >= 1 << 32 {
                    return msg("too large for FAT");
                }
            }
        }
    };
    if p.total >= 1 << 32 {
        return msg("too large for FAT");
    }
    let cs = p.spc * 512;
    // Folders first, then files, each in one piece
    let mut first = vec![0u32; t.len()];
    let mut next = 2u32;
    let mut chains: Vec<u32> = vec![];
    let mut order: Vec<usize> = (0..t.len()).filter(|i| t[*i].dir && (*i > 0 || p.bits == 32)).collect();
    order.extend((0..t.len()).filter(|i| !t[*i].dir && sizes[*i] > 0));
    for &i in &order {
        let n = if t[i].dir { bytes(i).max(1).div_ceil(cs) } else { sizes[i].div_ceil(cs) } as u32;
        first[i] = next;
        chains.push(n);
        next += n;
    }
    let end = if p.bits == 12 { 0xfff } else if p.bits == 16 { 0xffff } else { 0xfff_ffff };
    let mut b = vec![0u8; 512];
    b[..11].copy_from_slice(b"\xeb\x3c\x90MSDOS5.0");
    b[11..13].copy_from_slice(&512u16.to_le_bytes());
    b[13] = p.spc as u8;
    b[14..16].copy_from_slice(&(p.reserved as u16).to_le_bytes());
    b[16] = 2;
    b[17..19].copy_from_slice(&(p.root as u16).to_le_bytes());
    if p.total < 65536 && p.bits != 32 {
        b[19..21].copy_from_slice(&(p.total as u16).to_le_bytes());
    } else {
        b[32..36].copy_from_slice(&(p.total as u32).to_le_bytes());
    }
    b[21] = p.media;
    b[24..26].copy_from_slice(&p.track.0.to_le_bytes());
    b[26..28].copy_from_slice(&p.track.1.to_le_bytes());
    let mut e = vec![if p.media == 0xf8 { 0x80 } else { 0 }, 0, 0x29];
    e.extend((now() as u32).to_le_bytes());
    e.extend(if vol == [b' '; 11] { b"NO NAME    " } else { &vol });
    e.extend(match p.bits { 12 => b"FAT12   ", 16 => b"FAT16   ", _ => b"FAT32   " });
    let code = if p.bits == 32 {
        b[1] = 0x58;
        b[36..40].copy_from_slice(&(p.fat as u32).to_le_bytes());
        b[44] = 2;
        b[48] = 1;
        b[50] = 6;
        b[64..64 + e.len()].copy_from_slice(&e);
        90
    } else {
        b[22..24].copy_from_slice(&(p.fat as u16).to_le_bytes());
        b[36..36 + e.len()].copy_from_slice(&e);
        62
    };
    // Not a system disk: go on with the next one.
    b[code..code + 2].copy_from_slice(&[0xcd, 0x18]);
    b[510..].copy_from_slice(&[0x55, 0xaa]);
    if p.bits == 32 {
        let clusters = (p.total - p.reserved - p.fat * 2) / p.spc;
        let mut i = b"RRaA".to_vec();
        i.resize(484, 0);
        i.extend(b"rrAa");
        i.extend(words(&[clusters as u32 + 2 - next, next]));
        i.resize(508, 0);
        i.extend([0, 0, 0x55, 0xaa]);
        for _ in 0..2 {
            o.put(&b)?;
            o.put(&i)?;
            o.zeros(4 * 512)?;
        }
        o.zeros((p.reserved - 12) * 512)?;
    } else {
        o.put(&b)?;
    }
    for _ in 0..2 {
        let from = o.at;
        let mut buf: Vec<u8> = vec![];
        let mut half: Option<u32> = None;
        let mut put = |o: &mut Out, v: u32, flush: bool| -> Result<()> {
            match p.bits {
                12 => match half.take() {
                    None => half = Some(v),
                    Some(a) => buf.extend(&(a | v << 12).to_le_bytes()[..3]),
                },
                16 => buf.extend(&v.to_le_bytes()[..2]),
                _ => buf.extend(v.to_le_bytes()),
            }
            if flush && half.is_some() {
                buf.extend(&half.take().unwrap_or(0).to_le_bytes()[..2]);
            }
            if buf.len() >= 1 << 16 || flush {
                o.put(&buf)?;
                buf.clear();
            }
            Ok(())
        };
        put(o, end & !255 | p.media as u32, false)?;
        put(o, end, chains.is_empty())?;
        let mut c = 2;
        for (k, n) in chains.iter().enumerate() {
            for j in 0..*n {
                c += 1;
                let last = j + 1 == *n;
                put(o, if last { end } else { c }, last && k + 1 == chains.len())?;
            }
        }
        let used = o.at - from;
        o.zeros(p.fat * 512 - used)?;
    }
    let record = |short: &[u8; 11], i: usize, attr: u8| {
        let mut r = [0u8; 32];
        r[..11].copy_from_slice(short);
        r[11] = attr;
        let d = to_dos(t[i].file.as_ref().and_then(|f| f.e.mtime).unwrap_or_else(now)).to_le_bytes();
        r[14..18].copy_from_slice(&d);
        r[18..20].copy_from_slice(&d[2..]);
        r[22..26].copy_from_slice(&d);
        let c = first[i].to_le_bytes();
        r[20..22].copy_from_slice(&c[2..]);
        r[26..28].copy_from_slice(&c[..2]);
        r[28..].copy_from_slice(&(sizes[i] as u32).to_le_bytes());
        r
    };
    let listing = |i: usize| {
        let mut d = vec![];
        if i > 0 {
            d.extend(record(b".          ", i, 0x10));
            let mut r = record(b"..         ", t[i].up, 0x10);
            if t[i].up == 0 {
                // The top is called zero here, also in FAT32.
                r[20..22].fill(0);
                r[26..28].fill(0);
            }
            d.extend(r);
        } else if vol != [b' '; 11] {
            let mut r = record(&vol, 0, 8);
            r[20..22].fill(0);
            r[26..].fill(0);
            d.extend(r);
        }
        for r in &lists[i] {
            d.extend(&r.long);
            let f = t[r.kid].file.as_ref().and_then(|f| f.e.attrib).unwrap_or(0) as u8 & 7;
            d.extend(record(&r.short, r.kid, f | if t[r.kid].dir { 0x10 } else { 0x20 }));
        }
        d
    };
    if p.bits != 32 {
        let mut d = listing(0);
        d.resize(p.root as usize * 32, 0);
        o.put(&d)?;
    }
    let base = o.at;
    for &i in &order {
        if t[i].dir {
            o.put(&listing(i))?;
        } else {
            let f = t[i].file.as_ref().unwrap();
            if o.store(f, &mut |_| {})? != sizes[i] {
                return msg(format!("{}: the file changed while it was read", f.path));
            }
        }
        let n = (o.at - base).next_multiple_of(cs) + base - o.at;
        o.zeros(n)?;
        if t[i].dir && o.at == base {
            o.zeros(cs)?;
        }
    }
    o.zeros(p.total * 512 - o.at)
}
/// The name of eight and three letters that goes with a long one.
fn dos_name(n: &str, used: &mut std::collections::HashSet<[u8; 11]>) -> [u8; 11] {
    let clean = |s: &str| -> (Vec<u8>, bool) {
        let mut lossy = false;
        let v = s.chars().filter_map(|c| {
            if c == ' ' || c == '.' {
                lossy = true;
                return None;
            }
            let ok = c.is_ascii_alphanumeric() || "!#$%&'()-@^_`{}~".contains(c);
            lossy |= !ok || c.is_ascii_lowercase();
            Some(if ok { c.to_ascii_uppercase() as u8 } else { b'_' })
        }).collect();
        (v, lossy)
    };
    let (a, b) = n.rsplit_once('.').filter(|x| !x.0.is_empty()).unwrap_or((n, ""));
    let ((a, l1), (b, l2)) = (clean(a), clean(b));
    let make = |a: &[u8]| {
        let mut r = [b' '; 11];
        r[..a.len()].copy_from_slice(a);
        let k = b.len().min(3);
        r[8..8 + k].copy_from_slice(&b[..k]);
        r
    };
    if !l1 && !l2 && a.len() <= 8 && b.len() <= 3 && !a.is_empty() {
        let r = make(&a);
        if used.insert(r) {
            return r;
        }
    }
    // Many names alike: numbers would take ever longer to find.
    let mut h = crc32fast::hash(n.as_bytes());
    for i in 1u32.. {
        let tail = if i < 5 { format!("~{i}") } else { h = h.wrapping_mul(0x9e37_79b1).wrapping_add(i); format!("{:04X}~1", h >> 16) };
        let k = a.len().min(8 - tail.len());
        let r = make(&[&a[..k], tail.as_bytes()].concat());
        if used.insert(r) {
            return r;
        }
    }
    unreachable!()
}
