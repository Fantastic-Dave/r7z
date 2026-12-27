//! Images of whole disks: a raw image goes in, one that virtual machines,
//! phones or other programs want comes out. Empty parts take no room.
use super::super::disc::{Tables, SYNC};
use super::super::disk::crc32c;
use super::*;

struct Raw_ {
    r: Rd,
    size: u64,
    name: String,
    /// The size is made a multiple of this.
    unit: u64,
}
impl Raw_ {
    fn full(&self) -> u64 {
        self.size.next_multiple_of(self.unit)
    }
    /// The next `n` bytes, with zeros behind the end.
    fn next(&mut self, o: &mut Out, n: usize) -> Result<Vec<u8>> {
        let mut b = read_chunk(&mut self.r, n)?;
        o.p.advance(b.len() as u64)?;
        b.resize(n, 0);
        Ok(b)
    }
}
fn empty(b: &[u8]) -> bool {
    b.iter().all(|x| *x == 0)
}
fn guid() -> Result<[u8; 16]> {
    let mut g = [0; 16];
    crate::crypto::random(&mut g)?;
    g[7] = g[7] & 15 | 0x40;
    g[8] = g[8] & 0x3f | 0x80;
    Ok(g)
}
fn at(b: &mut [u8], p: usize, v: &[u8]) {
    b[p..p + v.len()].copy_from_slice(v);
}
pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    let [f] = &v[..] else { return msg(format!("{kind} archives can contain only one file, the image of a disk")) };
    o.p.start(&f.path);
    let size = match &f.src {
        ItemSrc::File(p) => std::fs::metadata(p)?.len(),
        _ => f.e.size.unwrap_or(0),
    };
    let r = open_src(&f.src, o.old)?;
    let unit = match kind {
        "Sparse" => 4096,
        "Isz" => 2048,
        "Ecm" => 1,
        _ => 512,
    };
    let mut r = Raw_ { r, size, name: base(&f.path).to_string(), unit };
    if size == 0 && kind != "Ecm" {
        return msg("the image is empty");
    }
    match kind {
        "VHD" => vhd(o, &mut r),
        "VHDX" => vhdx(o, &mut r),
        "VDI" => vdi(o, &mut r),
        "VMDK" => vmdk(o, &mut r),
        "QCOW" => qcow(o, &mut r),
        "Qed" => qed(o, &mut r),
        "Parallels" => parallels(o, &mut r),
        "Sparse" => sparse(o, &mut r),
        "Dmg" => dmg(o, &mut r),
        "Isz" => isz(o, &mut r),
        "Ecm" => ecm(o, &mut r),
        "DiskCopy" => dc42(o, &mut r),
        _ => unsup(kind),
    }?;
    // What was announced and what came must agree.
    if r.r.read(&mut [0; 1])? != 0 {
        return msg("the image changed while it was read");
    }
    Ok(())
}
/// Writes the parts that are not empty; gives the place of each.
fn parts(o: &mut Out, r: &mut Raw_, bs: u64, before: &[u8]) -> Result<Vec<Option<u64>>> {
    let mut map = vec![];
    for _ in 0..r.full().div_ceil(bs) {
        let b = r.next(o, bs as usize)?;
        if empty(&b) {
            map.push(None);
            continue;
        }
        map.push(Some(o.at));
        o.put(before)?;
        o.put(&b)?;
    }
    Ok(map)
}
/// Cylinders, heads and sectors as the VHD specification computes them.
fn geometry(sectors: u64) -> (u16, u8, u8) {
    let t = sectors.min(65535 * 16 * 255);
    let (mut s, mut h, mut c);
    if t >= 65535 * 16 * 63 {
        (s, h, c) = (255, 16, t / 255);
    } else {
        s = 17;
        c = t / 17;
        h = c.div_ceil(1024).max(4);
        if c >= h * 1024 || h > 16 {
            (s, h) = (31, 16);
            c = t / 31;
        }
        if c >= h * 1024 {
            (s, h) = (63, 16);
            c = t / 63;
        }
    }
    ((c / h) as u16, h as u8, s as u8)
}
fn vhd(o: &mut Out, r: &mut Raw_) -> Result<()> {
    let fixed = o.o.get("kind").is_some_and(|k| k.eq_ignore_ascii_case("fixed"));
    let size = r.full();
    if size > 2040 << 30 {
        return msg("a VHD cannot be larger than 2 TB; VHDX can");
    }
    let sum = |b: &mut [u8], p: usize| {
        let s = !b.iter().fold(0u32, |a, x| a.wrapping_add(*x as u32));
        at(b, p, &s.to_be_bytes());
    };
    let mut f = vec![0u8; 512];
    at(&mut f, 0, b"conectix\0\0\0\x02\0\x01\0\0");
    at(&mut f, 16, &if fixed { u64::MAX } else { 512 }.to_be_bytes());
    let t = (to_unix(now()).0 - 946_684_800).max(0) as u32;
    at(&mut f, 24, &t.to_be_bytes());
    at(&mut f, 28, b"win \0\x0a\0\0Wi2k");
    at(&mut f, 40, &size.to_be_bytes());
    at(&mut f, 48, &size.to_be_bytes());
    let (c, h, s) = geometry(size / 512);
    at(&mut f, 56, &c.to_be_bytes());
    at(&mut f, 58, &[h, s, 0, 0, 0, if fixed { 2 } else { 3 }]);
    at(&mut f, 68, &guid()?);
    sum(&mut f, 64);
    if fixed {
        let mut left = size;
        while left > 0 {
            let n = left.min(1 << 20);
            let b = r.next(o, n as usize)?;
            o.put(&b)?;
            left -= n;
        }
        return o.put(&f);
    }
    const BS: u64 = 2 << 20;
    let n = size.div_ceil(BS);
    let table = (n * 4).next_multiple_of(512);
    o.put(&f)?;
    let mut h = vec![0u8; 1024];
    at(&mut h, 0, b"cxsparse");
    at(&mut h, 8, &[0xff; 8]);
    at(&mut h, 16, &1536u64.to_be_bytes());
    at(&mut h, 24, &0x10000u32.to_be_bytes());
    at(&mut h, 28, &(n as u32).to_be_bytes());
    at(&mut h, 32, &(BS as u32).to_be_bytes());
    sum(&mut h, 36);
    o.put(&h)?;
    o.zeros(table)?;
    // In front of each block: a bit for each sector in use.
    let map = parts(o, r, BS, &[0xff; 512])?;
    let mut t: Vec<u8> = map.iter().flat_map(|p| p.map_or(u32::MAX, |p| (p / 512) as u32).to_be_bytes()).collect();
    t.resize(table as usize, 0xff);
    o.patch(1536, &t)?;
    o.put(&f)
}
fn vhdx(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const MB: u64 = 1 << 20;
    let bs = (r.size >> 14).next_power_of_two().clamp(2 * MB, 256 * MB);
    let size = r.full();
    let blocks = size.div_ceil(bs);
    let ratio = (1u64 << 32) / bs;
    let entries = blocks + (blocks - 1) / ratio;
    let bat = (entries * 8).next_multiple_of(MB);
    let mut h = vec![0u8; 4 * MB as usize - MB as usize];
    at(&mut h, 0, b"vhdxfile");
    at(&mut h, 8, &"r7z".encode_utf16().flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>());
    let (g1, g2) = (guid()?, guid()?);
    for (p, seq) in [(0x10000, 1u64), (0x20000, 2)] {
        let x = &mut h[p..p + 4096];
        at(x, 0, b"head");
        at(x, 8, &seq.to_le_bytes());
        at(x, 16, &g1);
        at(x, 32, &g2);
        // No log; version 1; the room for one is behind this.
        at(x, 66, &[1, 0]);
        at(x, 68, &(MB as u32).to_le_bytes());
        at(x, 72, &MB.to_le_bytes());
        let c = crc32c(x);
        at(x, 4, &c.to_le_bytes());
    }
    let id = |s: &str| -> [u8; 16] {
        let d: Vec<u8> = (0..16).map(|i| u8::from_str_radix(&s.replace('-', "")[i * 2..i * 2 + 2], 16).unwrap_or(0)).collect();
        [d[3], d[2], d[1], d[0], d[5], d[4], d[7], d[6], d[8], d[9], d[10], d[11], d[12], d[13], d[14], d[15]]
    };
    for p in [0x30000, 0x40000] {
        let x = &mut h[p..p + 65536];
        at(x, 0, b"regi");
        at(x, 8, &2u32.to_le_bytes());
        for (i, (g, a, l)) in [("2DC27766-F623-4200-9D64-115E9BFD4A08", 3 * MB, bat), ("8B7CA206-4790-4B9A-B8FE-575F050F886E", 2 * MB, MB)].into_iter().enumerate() {
            let e = 16 + i * 32;
            at(x, e, &id(g));
            at(x, e + 16, &a.to_le_bytes());
            at(x, e + 24, &words(&[l as u32, 1]));
        }
        let c = crc32c(x);
        at(x, 4, &c.to_le_bytes());
    }
    let m = &mut h[2 * MB as usize..];
    at(m, 0, b"metadata");
    at(m, 10, &5u16.to_le_bytes());
    let items: [(&str, Vec<u8>, u32); 5] = [
        ("CAA16737-FA36-4D43-B3B6-33F0AA44E76B", words(&[bs as u32, 0]), 4),
        ("2FA54224-CD1B-4876-B211-5DBED83BF4B8", size.to_le_bytes().to_vec(), 6),
        ("BECA12AB-B2E6-4523-93EF-C309E000C746", guid()?.to_vec(), 6),
        ("8141BF1D-A96F-4709-BA47-F233A8FAAB5F", words(&[512]), 6),
        ("CDA348C7-445D-4471-9CC9-E9885251C556", words(&[4096]), 6),
    ];
    let mut p = 0x10000;
    for (i, (g, d, f)) in items.iter().enumerate() {
        let e = 32 + i * 32;
        at(m, e, &id(g));
        at(m, e + 16, &words(&[p as u32, d.len() as u32, *f]));
        at(m, p, d);
        p += d.len();
    }
    o.put(&h)?;
    o.zeros(bat)?;
    let map = parts(o, r, bs, &[])?;
    let mut t = vec![0u8; entries as usize * 8];
    for (i, p) in map.iter().enumerate() {
        if let Some(p) = p {
            at(&mut t, (i + i / ratio as usize) * 8, &(p | 6).to_le_bytes());
        }
    }
    o.patch(3 * MB, &t)
}
fn vdi(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const BS: u64 = 1 << 20;
    let size = r.full();
    let n = size.div_ceil(BS);
    if n > 1 << 26 {
        return msg("too large for this format");
    }
    let data = (512 + n * 4).next_multiple_of(BS);
    o.zeros(data)?;
    let map = parts(o, r, BS, &[])?;
    let mut h = vec![0u8; 512];
    at(&mut h, 0, b"<<< Oracle VM VirtualBox Disk Image >>>\n");
    at(&mut h, 64, &words(&[0xbeda_107f, 0x0001_0001, 400, 1, 0]));
    at(&mut h, 340, &words(&[512, data as u32, 0, 0, 0, 512]));
    at(&mut h, 368, &size.to_le_bytes());
    at(&mut h, 376, &words(&[BS as u32, 0, n as u32, map.iter().flatten().count() as u32]));
    at(&mut h, 392, &guid()?);
    at(&mut h, 408, &guid()?);
    for p in &map {
        h.extend(p.map_or(u32::MAX, |p| ((p - data) / BS) as u32).to_le_bytes());
    }
    o.patch(0, &h)
}
fn vmdk(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const BS: u64 = 65536;
    let sectors = r.full() / 512;
    let grains = r.full().div_ceil(BS);
    let tables = grains.div_ceil(512);
    if tables > 1 << 20 {
        return msg("too large for this format");
    }
    // Header, description, two copies of the tables, then the data
    let gd = (tables * 4).div_ceil(512);
    let copy = gd + tables * 4;
    let over = (21 + copy * 2).next_multiple_of(128);
    let stem = r.name.rsplit_once('.').map_or(&*r.name, |x| x.0).to_string();
    o.zeros(over * 512)?;
    let map = parts(o, r, BS, &[])?;
    let mut h = vec![0u8; ((21 + copy * 2) * 512) as usize];
    at(&mut h, 0, b"KDMV");
    at(&mut h, 4, &words(&[1, 3]));
    for (i, x) in [sectors.next_multiple_of(128), 128, 1, 20].into_iter().enumerate() {
        at(&mut h, 12 + i * 8, &x.to_le_bytes());
    }
    at(&mut h, 44, &512u32.to_le_bytes());
    at(&mut h, 48, &21u64.to_le_bytes());
    at(&mut h, 56, &(21 + copy).to_le_bytes());
    at(&mut h, 64, &over.to_le_bytes());
    at(&mut h, 72, b"\0\n \r\n");
    let d = format!(
        "# Disk DescriptorFile\nversion=1\nCID={:08x}\nparentCID=ffffffff\ncreateType=\"monolithicSparse\"\n\n# Extent description\nRW {sectors} SPARSE \"{}.vmdk\"\n\n# The Disk Data Base\n#DDB\n\nddb.virtualHWVersion = \"4\"\nddb.geometry.cylinders = \"{}\"\nddb.geometry.heads = \"16\"\nddb.geometry.sectors = \"63\"\nddb.adapterType = \"ide\"\n",
        now() as u32 & 0x7fff_ffff | 1, stem.replace('"', "_"), (sectors / 1008).clamp(1, 16383)
    );
    if d.len() > 20 * 512 {
        return msg("the name is too long");
    }
    at(&mut h, 512, d.as_bytes());
    for c in [21, 21 + copy] {
        for t in 0..tables {
            at(&mut h, (c * 512 + t * 4) as usize, &((c + gd + t * 4) as u32).to_le_bytes());
        }
        for (i, p) in map.iter().enumerate() {
            if let Some(p) = p {
                let p = u32::try_from(p / 512).map_err(|_| Error::Msg("too large for this format".into()))?;
                at(&mut h, ((c + gd) * 512) as usize + i * 4, &p.to_le_bytes());
            }
        }
    }
    o.patch(0, &h)
}
fn qcow(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const CS: u64 = 65536;
    let size = r.full();
    let level = o.o.level;
    let threads = o.o.threads.max(1);
    let n = size.div_ceil(CS);
    if n > 1 << 28 {
        return msg("too large for this format");
    }
    o.zeros(CS)?;
    let mut l2 = vec![0u64; n as usize];
    // How many tables or packed parts lie in each cluster of the file
    let mut refs: Vec<u16> = vec![1];
    fn mark(refs: &mut Vec<u16>, a: u64, b: u64) {
        for c in a / CS..b.div_ceil(CS) {
            if refs.len() <= c as usize {
                refs.resize(c as usize + 1, 0);
            }
            refs[c as usize] += 1;
        }
    }
    let mut i = 0usize;
    while (i as u64) < n {
        let k = (n as usize - i).min(16 * threads);
        let b = r.next(o, k * CS as usize)?;
        let c: Vec<&[u8]> = b.chunks(CS as usize).collect();
        let z = each(&c, threads, |c| {
            if empty(c) {
                return Ok(None);
            }
            Ok(Some(if level > 0 { zst(c, level)? } else { vec![0; CS as usize] }))
        })?;
        for (c, z) in c.iter().zip(z) {
            if let Some(z) = z {
                if z.len() + 4096 < c.len() {
                    let last = (o.at % 512 + z.len() as u64 - 1) / 512;
                    l2[i] = 1 << 62 | last << (62 - 8) | o.at;
                    // Packed data is addressed in sectors.
                    mark(&mut refs, o.at, (o.at / 512 + last + 1) * 512);
                    o.put(&z)?;
                } else {
                    o.align(CS)?;
                    l2[i] = 1 << 63 | o.at;
                    mark(&mut refs, o.at, o.at + CS);
                    o.put(c)?;
                }
            }
            i += 1;
        }
    }
    o.align(CS)?;
    let mut l1 = vec![];
    for t in l2.chunks(8192) {
        if t.iter().all(|x| *x == 0) {
            l1.push(0);
            continue;
        }
        l1.push(1 << 63 | o.at);
        mark(&mut refs, o.at, o.at + CS);
        o.put(&t.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>())?;
        o.align(CS)?;
    }
    let l1_at = o.at;
    o.put(&l1.iter().flat_map(|x: &u64| x.to_be_bytes()).collect::<Vec<_>>())?;
    o.align(CS)?;
    mark(&mut refs, l1_at, o.at);
    // The counts count their own room as well.
    let first = o.at / CS;
    let (mut blocks, mut dir) = (1, 1);
    loop {
        let all = first + blocks + dir;
        let (b, d) = (all.div_ceil(32768), (all.div_ceil(32768) * 8).div_ceil(CS));
        if (b, d) == (blocks, dir) {
            break;
        }
        (blocks, dir) = (b, d);
    }
    mark(&mut refs, first * CS, (first + blocks + dir) * CS);
    o.put(&(0..blocks).flat_map(|i| ((first + dir + i) * CS).to_be_bytes()).collect::<Vec<_>>())?;
    o.align(CS)?;
    o.put(&refs.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>())?;
    o.align(CS)?;
    let mut h = b"QFI\xfb\0\0\0\x03".to_vec();
    h.extend([0; 12]);
    h.extend(16u32.to_be_bytes());
    h.extend(size.to_be_bytes());
    h.extend([0; 4]);
    h.extend((l1.len() as u32).to_be_bytes());
    h.extend(l1_at.to_be_bytes());
    h.extend((first * CS).to_be_bytes());
    h.extend((dir as u32).to_be_bytes());
    h.extend([0; 12]);
    // Zstandard instead of deflate
    h.extend(if level > 0 { 8u64 } else { 0 }.to_be_bytes());
    h.extend([0; 16]);
    h.extend(4u32.to_be_bytes());
    h.extend(112u32.to_be_bytes());
    h.extend([(level > 0) as u8, 0, 0, 0, 0, 0, 0, 0]);
    h.extend([0; 8]);
    o.patch(0, &h)
}
fn qed(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const CS: u64 = 65536;
    const EACH: usize = 32768;
    let size = r.full();
    o.zeros(CS * 5)?;
    let map = parts(o, r, CS, &[])?;
    let mut l1 = vec![];
    if map.len() > EACH * EACH {
        return msg("too large for this format");
    }
    for t in map.chunks(EACH) {
        if t.iter().all(|x| x.is_none()) {
            l1.extend([0; 8]);
            continue;
        }
        l1.extend(o.at.to_le_bytes());
        o.put(&t.iter().flat_map(|p| p.unwrap_or(0).to_le_bytes()).collect::<Vec<_>>())?;
        o.align(CS)?;
        if t.len() < EACH {
            let end = o.at - (t.len() as u64 * 8).next_multiple_of(CS) + CS * 4;
            o.zeros(end - o.at)?;
        }
    }
    let mut h = b"QED\0".to_vec();
    h.extend(words(&[CS as u32, 4, 1]));
    h.extend([0; 24]);
    h.extend(CS.to_le_bytes());
    h.extend(size.to_le_bytes());
    o.patch(0, &h)?;
    o.patch(CS, &l1)
}
fn parallels(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const CS: u64 = 1 << 20;
    let size = r.full();
    let n = size.div_ceil(CS);
    let data = (64 + n * 4).next_multiple_of(CS);
    if n > 1 << 25 {
        return msg("too large for this format");
    }
    o.zeros(data)?;
    let map = parts(o, r, CS, &[])?;
    let mut h = b"WithouFreSpacExt".to_vec();
    h.extend(words(&[2, 16, (size / 512 / 512) as u32, (CS / 512) as u32, n as u32]));
    h.extend((size / 512).to_le_bytes());
    h.extend(words(&[0, (data / 512) as u32, 0]));
    h.extend([0; 8]);
    for p in &map {
        // Counted in clusters
        h.extend((p.unwrap_or(0) / CS).to_le_bytes()[..4].iter());
    }
    o.patch(0, &h)
}
fn sparse(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const BS: usize = 4096;
    let blocks = r.full() / BS as u64;
    if blocks > u32::MAX as u64 {
        return msg("too large for this format");
    }
    o.zeros(28)?;
    let mut chunks = 0u32;
    // Repeated words, counted in blocks
    let mut run: Option<(u32, u32)> = None;
    let mut raw: Vec<u8> = vec![];
    let head = |ty: u16, n: u32, size: u32| {
        let mut h = ty.to_le_bytes().to_vec();
        h.extend([0, 0]);
        h.extend(words(&[n, size]));
        h
    };
    let mut flush = |o: &mut Out, run: &mut Option<(u32, u32)>, raw: &mut Vec<u8>| -> Result<()> {
        if !raw.is_empty() {
            chunks += 1;
            o.put(&head(0xcac1, (raw.len() / BS) as u32, raw.len() as u32 + 12))?;
            o.put(raw)?;
            raw.clear();
        }
        if let Some((w, n)) = run.take() {
            chunks += 1;
            if w == 0 {
                o.put(&head(0xcac3, n, 12))?;
            } else {
                o.put(&head(0xcac2, n, 16))?;
                o.put(&w.to_le_bytes())?;
            }
        }
        Ok(())
    };
    let mut left = blocks;
    while left > 0 {
        let k = left.min(256);
        for b in r.next(o, k as usize * BS)?.chunks(BS) {
            let w = le32(b, 0);
            if b.chunks(4).all(|c| le32(c, 0) == w) {
                match &mut run {
                    Some((x, n)) if *x == w => *n += 1,
                    _ => {
                        flush(o, &mut run, &mut raw)?;
                        run = Some((w, 1));
                    }
                }
            } else {
                if run.is_some() || raw.len() >= 16 << 20 {
                    flush(o, &mut run, &mut raw)?;
                }
                raw.extend(b);
            }
        }
        left -= k;
    }
    flush(o, &mut run, &mut raw)?;
    let mut h = 0xed26_ff3au32.to_le_bytes().to_vec();
    h.extend([1, 0, 0, 0, 28, 0, 12, 0]);
    h.extend(words(&[BS as u32, blocks as u32, chunks, 0]));
    o.patch(0, &h)
}
fn dmg(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const BS: usize = 512 << 10;
    let size = r.full();
    let sectors = size / 512;
    let (level, threads) = (o.o.level, o.o.threads.max(1));
    let mut whole = crc32fast::Hasher::new();
    let mut fork = crc32fast::Hasher::new();
    let mut t: Vec<(u32, u64, u64, u64, u64)> = vec![];
    let mut sec = 0;
    while sec < sectors {
        let b = r.next(o, ((sectors - sec) * 512).min((BS * threads * 4) as u64) as usize)?;
        whole.update(&b);
        let c: Vec<&[u8]> = b.chunks(BS).collect();
        let z = each(&c, threads, |c| Ok(if empty(c) { None } else if level > 0 { Some(zlib(c, level)?) } else { Some(vec![]) }))?;
        for (c, z) in c.iter().zip(z) {
            let n = c.len() as u64 / 512;
            let (kind, d) = match &z {
                // Type 2 would be zeros that the checksum leaves out.
                None => (0, &[][..]),
                Some(z) if !z.is_empty() && z.len() < c.len() => (0x8000_0005, &z[..]),
                _ => (1, *c),
            };
            t.push((kind, sec, n, if kind == 0 { 0 } else { o.at }, d.len() as u64));
            fork.update(d);
            o.put(d)?;
            sec += n;
        }
    }
    t.push((u32::MAX, sectors, 0, o.at, 0));
    let len = o.at;
    let sum = whole.finalize().to_be_bytes();
    let mut m = b"mish\0\0\0\x01".to_vec();
    for x in [0, sectors, 0] {
        m.extend(x.to_be_bytes());
    }
    m.extend((BS as u32 / 512 + 8).to_be_bytes());
    m.extend([0xff; 4]);
    m.extend([0; 24]);
    m.extend([0, 0, 0, 2, 0, 0, 0, 32]);
    m.extend(sum);
    m.resize(200, 0);
    m.extend((t.len() as u32).to_be_bytes());
    for (k, s, n, a, l) in t {
        m.extend(k.to_be_bytes());
        m.extend([0; 4]);
        for x in [s, n, a, l] {
            m.extend(x.to_be_bytes());
        }
    }
    let x = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple Computer//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\t<key>resource-fork</key>\n\t<dict>\n\t\t<key>blkx</key>\n\t\t<array>\n\t\t\t<dict>\n\t\t\t\t<key>Attributes</key>\n\t\t\t\t<string>0x0050</string>\n\t\t\t\t<key>CFName</key>\n\t\t\t\t<string>whole disk (unknown partition : 0)</string>\n\t\t\t\t<key>Data</key>\n\t\t\t\t<data>\n{}\n\t\t\t\t</data>\n\t\t\t\t<key>ID</key>\n\t\t\t\t<string>-1</string>\n\t\t\t\t<key>Name</key>\n\t\t\t\t<string>whole disk (unknown partition : 0)</string>\n\t\t\t</dict>\n\t\t</array>\n\t</dict>\n</dict>\n</plist>\n",
        b64(&m)
    );
    let xml = o.at;
    o.put(x.as_bytes())?;
    let mut k = vec![0u8; 512];
    at(&mut k, 0, b"koly\0\0\0\x04\0\0\x02\0\0\0\0\x01");
    at(&mut k, 32, &len.to_be_bytes());
    at(&mut k, 56, &[0, 0, 0, 1, 0, 0, 0, 1]);
    at(&mut k, 64, &guid()?);
    at(&mut k, 80, &[0, 0, 0, 2, 0, 0, 0, 32]);
    at(&mut k, 88, &fork.finalize().to_be_bytes());
    at(&mut k, 216, &xml.to_be_bytes());
    at(&mut k, 224, &(x.len() as u64).to_be_bytes());
    at(&mut k, 352, &[0, 0, 0, 2, 0, 0, 0, 32]);
    at(&mut k, 360, &crc32fast::hash(&sum).to_be_bytes());
    at(&mut k, 488, &1u32.to_be_bytes());
    at(&mut k, 492, &sectors.to_be_bytes());
    o.put(&k)
}
fn b64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for t in b.chunks(3) {
        let w = (t[0] as u32) << 16 | (*t.get(1).unwrap_or(&0) as u32) << 8 | *t.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= t.len() { A[(w >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}
fn isz(o: &mut Out, r: &mut Raw_) -> Result<()> {
    const BS: usize = 256 << 10;
    let size = r.full();
    let (level, threads) = (o.o.level, o.o.threads.max(1));
    let n = size.div_ceil(BS as u64);
    let data = 64 + n * 3;
    if size / 2048 > u32::MAX as u64 || data > u32::MAX as u64 {
        return msg("too large for this format");
    }
    o.zeros(data)?;
    let (mut plain, mut packed) = (crc32fast::Hasher::new(), crc32fast::Hasher::new());
    let mut t: Vec<u8> = vec![];
    let mut left = size;
    while left > 0 {
        let k = left.min((BS * threads * 4) as u64);
        let b = r.next(o, k as usize)?;
        plain.update(&b);
        let c: Vec<&[u8]> = b.chunks(BS).collect();
        let z = each(&c, threads, |c| Ok(if empty(c) { None } else if level > 0 { Some(zlib(c, level)?) } else { Some(vec![]) }))?;
        for (c, z) in c.iter().zip(z) {
            let (k, d) = match &z {
                None => (0u32, &[][..]),
                Some(z) if !z.is_empty() && z.len() < c.len() => (2, &z[..]),
                _ => (1, *c),
            };
            t.extend((k << 22 | if k == 0 { c.len() } else { d.len() } as u32).to_le_bytes()[..3].iter());
            packed.update(d);
            o.put(d)?;
        }
        left -= k;
    }
    for (i, x) in t.iter_mut().enumerate() {
        *x ^= [0xb6, 0x8c, 0xa5, 0xde][i % 4];
    }
    let mut h = b"IsZ!\x40\x01".to_vec();
    h.extend((now() as u32).to_le_bytes());
    h.extend(2048u16.to_le_bytes());
    h.extend(((size / 2048) as u32).to_le_bytes());
    h.push(0);
    h.extend([0; 8]);
    h.extend(words(&[n as u32, BS as u32]));
    h.extend([3, 0]);
    h.extend(words(&[64, 0, data as u32]));
    h.push(0);
    h.extend((!plain.finalize()).to_le_bytes());
    h.extend(((o.at - data) as u32).to_le_bytes());
    h.extend([0; 4]);
    h.extend((!packed.finalize()).to_le_bytes());
    h.extend(t);
    o.patch(0, &h)
}
fn ecm(o: &mut Out, r: &mut Raw_) -> Result<()> {
    let t = Tables::new();
    o.put(b"ECM\0")?;
    let head = |k: u8, n: u32| {
        let mut n = n.wrapping_sub(1);
        let mut v = vec![((n & 31) << 2) as u8 | k];
        n >>= 5;
        while n > 0 {
            *v.last_mut().unwrap() |= 128;
            v.push(n as u8 & 127);
            n >>= 7;
        }
        v
    };
    // Can the sector be made up again from less?
    let kind = |s: &[u8]| -> u8 {
        if s.len() != 2352 || s[..12] != SYNC {
            return 0;
        }
        let mut c = s.to_vec();
        if s[15] == 1 {
            c[2064..].fill(0);
            let e = t.edc(0, &c[..2064]);
            at(&mut c, 2064, &e.to_le_bytes());
            t.parity(&mut c, false);
            return (c == s) as u8;
        }
        if s[15] != 2 || s[16..20] != s[20..24] {
            return 0;
        }
        for (k, n) in [(2, 2048), (3, 2324)] {
            c.copy_from_slice(s);
            c[24 + n..].fill(0);
            let e = t.edc(0, &c[16..24 + n]);
            at(&mut c, 24 + n, &e.to_le_bytes());
            if k == 2 {
                t.parity(&mut c, true);
            }
            if c == s {
                return k;
            }
        }
        0
    };
    let mut edc = 0;
    let mut run: (u8, u32, Vec<u8>) = (0, 0, vec![]);
    let mut add = |o: &mut Out, k: u8, n: u32, d: &[u8]| -> Result<()> {
        if run.1 > 0 && (k != run.0 || run.2.len() > 1 << 20) || k > 3 {
            if run.1 > 0 {
                o.put(&head(run.0, run.1))?;
                o.put(&run.2)?;
            }
            run = (k, 0, vec![]);
        }
        run.0 = k;
        run.1 += n;
        run.2.extend(d);
        Ok(())
    };
    let mut left = r.size;
    while left > 0 {
        let n = left.min(2352 * 512) as usize;
        let b = r.next(o, n)?;
        left -= n as u64;
        edc = t.edc(edc, &b);
        for s in b.chunks(2352) {
            match kind(s) {
                0 => add(o, 0, s.len() as u32, s)?,
                1 => add(o, 1, 1, &[&s[12..15], &s[16..2064]].concat())?,
                k => {
                    add(o, 0, 16, &s[..16])?;
                    add(o, k, 1, &s[20..if k == 2 { 2072 } else { 2348 }])?;
                }
            }
        }
    }
    add(o, 9, 0, &[])?;
    // The largest number marks the end.
    o.put(&[0xfc, 0xff, 0xff, 0xff, 0x3f])?;
    o.put(&edc.to_le_bytes())
}
fn dc42(o: &mut Out, r: &mut Raw_) -> Result<()> {
    let size = r.size;
    let (enc, form) = match size >> 10 {
        _ if size % 1024 != 0 => return msg("not the image of a floppy disk"),
        400 => (0, 0x12),
        800 => (1, 0x22),
        720 => (2, 0x22),
        1440 => (3, 0x22),
        _ => return msg("DiskCopy images are of floppy disks: 400, 720, 800 or 1440 KB"),
    };
    let d = r.next(o, size as usize)?;
    let sum = d.chunks(2).fold(0u32, |a, w| a.wrapping_add(be16(w, 0) as u32).rotate_right(1));
    let name = r.name.rsplit_once('.').map_or(&*r.name, |x| x.0);
    let n: Vec<u8> = name.bytes().take(63).collect();
    let mut h = vec![0u8; 0x54];
    h[0] = n.len().max(1) as u8;
    at(&mut h, 1, if n.is_empty() { b"-" } else { &n });
    at(&mut h, 0x40, &(size as u32).to_be_bytes());
    at(&mut h, 0x48, &sum.to_be_bytes());
    at(&mut h, 0x50, &[enc, form, 1, 0]);
    o.put(&h)?;
    o.put(&d)
}
