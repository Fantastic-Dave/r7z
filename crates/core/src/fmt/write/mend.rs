//! Formats whose files are replaced inside a copy of the archive: discs and
//! cartridges with much around the files that has to stay as it is.
use super::super::small::crc16;
use super::*;

struct Slot {
    /// Places of the two fields
    at: u64,
    len: u64,
    unit: u64,
    kind: u8,
    off: u64,
    size: u64,
}
pub fn create(kind: &str, o: &mut Out, v: Vec<File>) -> Result<()> {
    let Some(old) = o.ranges().and_then(|r| r.raw.get(&usize::MAX)).map(|r| r.src.clone()) else {
        return msg(format!("{kind} files cannot be made from nothing; files in an existing one can be replaced"));
    };
    if kind == "Bnk" {
        return bnk(o, &old, v);
    }
    let count = o.ranges().map_or(0, |r| r.items.iter().filter(|e| !e.is_dir).count());
    if v.len() != count || v.iter().any(|f| !f.same) {
        return msg("in this format files can be replaced, but not added, deleted or renamed");
    }
    let mut slots: Vec<Option<Slot>> = vec![];
    for f in &v {
        let r = f.like.and_then(|i| o.ranges()?.raw.get(&i));
        let Some(r) = r.filter(|r| r.x.len() == 17) else {
            if f.kept.is_none() {
                return msg(format!("{}: this part cannot be replaced", f.path));
            }
            slots.push(None);
            continue;
        };
        let (len, unit, k) = (le64(&r.x, 0), le64(&r.x, 8), r.x[16]);
        let get = |p| -> Result<u64> {
            let b = old.get(p, 4)?;
            Ok(if k == 0 { be32(&b, 0) } else { le32(&b, 0) } as u64)
        };
        let off = get(r.code)?;
        let size = if k == 2 { get(len)?.saturating_sub(off) } else { get(len)? };
        slots.push(Some(Slot { at: r.code, len, unit, kind: k, off: off * unit, size }));
    }
    // Files that lie on the tables would spoil them, or the other way round.
    let base = if kind == "Rarc" { be32(&old.get(12, 4)?, 0) as u64 + 0x20 } else { 0 };
    let fields = || slots.iter().flatten().flat_map(|s| [s.at, s.len]);
    let (lo, hi) = if kind == "Nds" { (fields().min().unwrap_or(0), fields().max().unwrap_or(0) + 4) } else { (0, fields().max().unwrap_or(0) + 4) };
    if slots.iter().flatten().any(|s| s.size > 0 && (s.off + base < hi && s.off + base + s.size > lo || s.off + base < 0x200 && kind == "Nds" || s.off + base + s.size > old.len())) {
        return Err(Error::Data("files lie on top of the tables; nothing was changed".into()));
    }
    if kind == "Nds" { nds(o, &old, &v, slots) } else { again(kind, o, &old, &v, slots) }
}
fn note(o: &mut Out, s: &Slot, off: u64, size: u64) -> Result<()> {
    let put = |n: u64| -> Result<[u8; 4]> {
        let mut b = n32(n)?;
        if s.kind == 0 {
            b.reverse();
        }
        Ok(b)
    };
    o.patch(s.at, &put(off / s.unit)?)?;
    o.patch(s.len, &put(if s.kind == 2 { off + size } else { size })?)
}
/// What still fits stays in its place; the rest goes to the end.
fn nds(o: &mut Out, old: &Source, v: &[File], slots: Vec<Option<Slot>>) -> Result<()> {
    o.copy(old)?;
    let mut end = 0;
    for (f, s) in v.iter().zip(&slots) {
        let Some(s) = s else { continue };
        if f.kept.is_some() {
            end = end.max(s.off + s.size);
            continue;
        }
        let d = o.load(f)?;
        let n = d.len() as u64;
        let mut off = s.off;
        // Several entries may share one place.
        let shared = slots.iter().flatten().filter(|x| x.off < s.off + s.size && s.off < x.off + x.size).count() > 1;
        if n <= s.size && !shared {
            o.patch(off, &d)?;
            o.patch(off + n, &vec![0xff; (s.size - n) as usize])?;
        } else {
            o.align(512)?;
            off = o.at;
            o.put(&d)?;
        }
        end = end.max(off + n);
        note(o, s, off, n)?;
    }
    let mut h = old.get(0, 0x200)?;
    // Used size, size of the chip, checksum of the header
    let used = end.max(le32(&h, 0x80) as u64);
    h[0x80..0x84].copy_from_slice(&n32(used)?);
    while h[0x14] < 12 && (128 << 10) << h[0x14] < o.at {
        h[0x14] += 1;
    }
    let c = crc16(0xffff, &h[..0x15e]);
    h[0x15e..0x160].copy_from_slice(&c.to_le_bytes());
    o.patch(0, &h)
}
/// The files behind everything else are written one after another again.
fn again(kind: &str, o: &mut Out, old: &Source, v: &[File], slots: Vec<Option<Slot>>) -> Result<()> {
    // RARC counts from where its data begins.
    let base = if kind == "Rarc" { be32(&old.get(12, 4)?, 0) as u64 + 0x20 } else { 0 };
    let mut order: Vec<usize> = (0..v.len()).filter(|i| slots[*i].as_ref().is_some_and(|s| s.size > 0 || v[*i].kept.is_none())).collect();
    let slot = |i: usize| slots[i].as_ref().unwrap();
    order.sort_by_key(|i| (slot(*i).off, *i));
    let first = order.iter().filter(|i| slot(**i).size > 0).map(|i| slot(*i).off).min().unwrap_or(old.len() - base) + base;
    if kind == "GameCube" {
        // The system's own parts have to lie in front of the files.
        let h = old.get(0x420, 12)?;
        if be32(&h, 0) as u64 >= first || (be32(&h, 4) + be32(&h, 8)) as u64 > first {
            return msg("this disc has its files in front of its program; it cannot be changed");
        }
    }
    o.copy(&section(old, 0, first))?;
    let mut done: std::collections::HashMap<(u64, u64), u64> = Default::default();
    for &i in &order {
        let (f, s) = (&v[i], slot(i));
        if f.kept.is_some() {
            if let Some(p) = done.get(&(s.off, s.size)) {
                note(o, s, *p, s.size)?;
                continue;
            }
        }
        // As even as the old place was: streams need whole sectors.
        let a = if s.off == 0 { 0x8000 } else { 1u64 << s.off.trailing_zeros().min(15) };
        let a = if kind == "Rarc" { 32 } else { a.max(s.unit).max(4) };
        let at = (o.at - base).next_multiple_of(a);
        o.zeros(at + base - o.at)?;
        let n = o.store(f, &mut |_| {})?;
        note(o, s, at, n)?;
        if f.kept.is_some() {
            done.insert((s.off, s.size), at);
        }
    }
    match kind {
        "Rarc" => {
            o.align(32)?;
            let n = o.at;
            let be = |n: u64| -> Result<[u8; 4]> {
                let mut b = n32(n)?;
                b.reverse();
                Ok(b)
            };
            o.patch(4, &be(n)?)?;
            o.patch(16, &be(n - base)?)?;
            // The part that goes into main memory; others are rare.
            let h = old.get(0, 32)?;
            if be32(&h, 0x14) == be32(&h, 0x10) {
                o.patch(0x14, &be(n - base)?)?;
            }
            Ok(())
        }
        "GameCube" => {
            const DISC: u64 = 1_459_978_240;
            if o.at > DISC && old.len() <= DISC {
                return msg("the files no longer fit on the disc");
            }
            let n = old.len().max(o.at);
            o.zeros(n - o.at)
        }
        _ => Ok(()),
    }
}
/// Wwise banks: sounds may be added and removed too.
fn bnk(o: &mut Out, old: &Source, v: Vec<File>) -> Result<()> {
    let mut sounds: Vec<(u32, &File)> = vec![];
    let mut parts: std::collections::HashMap<&str, &File> = Default::default();
    for f in &v {
        if let Some(id) = f.path.strip_suffix(".wem") {
            sounds.push((id.parse().map_err(|_| Error::Msg(format!("{}: sounds are named by their number, such as 123456.wem", f.path)))?, f));
        } else if let Some(k) = f.path.strip_suffix(".bin").filter(|_| f.like.is_some() && f.same) {
            parts.insert(k, f);
        } else {
            return msg(format!("{}: only sounds (.wem) can be added", f.path));
        }
    }
    let mut p = 0;
    let mut done = false;
    let mut dir = 0;
    while p + 8 <= old.len() {
        let h = old.get(p, 8)?;
        let l = le32(&h, 4) as u64;
        let name = text(&h[..4]);
        match &h[..4] {
            b"DIDX" => {
                o.put(b"DIDX")?;
                o.put(&n32(sounds.len() as u64 * 12)?)?;
                dir = o.at;
                o.zeros(sounds.len() as u64 * 12)?;
            }
            b"DATA" => {
                if dir == 0 {
                    return msg("this sound bank has no list of sounds");
                }
                o.put(b"DATA\0\0\0\0")?;
                let base = o.at;
                let mut t = vec![];
                for (id, f) in &sounds {
                    let pad = (o.at - base).next_multiple_of(16) - (o.at - base);
                    o.zeros(pad)?;
                    let at = o.at - base;
                    let n = o.store(f, &mut |_| {})?;
                    t.extend(id.to_le_bytes());
                    t.extend(n32(at)?);
                    t.extend(n32(n)?);
                }
                o.patch(dir, &t)?;
                let n = n32(o.at - base)?;
                o.patch(base - 4, &n)?;
                done = true;
            }
            _ => {
                let Some(f) = parts.remove(&*name) else { return msg(format!("{name}.bin: this part cannot be left out")) };
                o.put(&h[..4])?;
                let at = o.at;
                o.put(&[0; 4])?;
                let n = o.store(f, &mut |_| {})?;
                o.patch(at, &n32(n)?)?;
            }
        }
        p += 8 + l;
    }
    if !done && !sounds.is_empty() {
        return msg("this sound bank has no room for sounds; they are in files of their own");
    }
    Ok(())
}
