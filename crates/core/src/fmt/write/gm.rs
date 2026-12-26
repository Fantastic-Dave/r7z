//! GameMaker: pictures and sounds can be replaced. All else is full of places
//! in the file, so it has to keep its length.
use super::*;
use crate::fmt::games2::chunks;
use std::collections::BTreeMap;

struct Part<'a> {
    ptr: u64,
    at: u64,
    len: u64,
    new: Option<&'a File>,
}
pub fn write(o: &mut Out, v: Vec<File>) -> Result<()> {
    let Some(old) = o.ranges() else { return msg("GameMaker files can only be changed, not made") };
    let whole = v.len() == old.items.len() && v.iter().all(|f| f.same);
    let Some(src) = old.raw.values().next().map(|r| r.src.clone()).filter(|_| whole) else { return msg("in GameMaker files, files can be replaced but not added, removed or renamed") };
    let (mut pics, mut sounds, mut rest) = (BTreeMap::new(), BTreeMap::new(), vec![]);
    for f in &v {
        let Some(x) = o.record(f) else { return msg("GameMaker file") };
        let p = Part { ptr: le64(x, 1), at: le64(x, 9), len: le64(x, 17), new: f.kept.is_none().then_some(f) };
        match x[0] {
            b'T' => {
                pics.insert(p.at, p);
            }
            // The length stands before a sound.
            b'A' => {
                sounds.insert(p.at, p);
            }
            b'S' if p.new.is_some() => return msg("strings.txt cannot be written back: the game's code points at the places of the strings"),
            _ => rest.push(p),
        }
    }
    let list = chunks(&src)?;
    let grown = pics.values().any(|p| p.new.is_some()) as usize;
    let tx = list.iter().position(|c| &c.0 == b"TXTR");
    if let Some(i) = tx.filter(|_| grown > 0) {
        if let Some(c) = list[i + 1..].iter().find(|c| &c.0 != b"AUDO" && c.2 > 0) {
            return msg(format!("the pictures of this file cannot be replaced: {} comes after them", text(&c.0)));
        }
    }
    o.put(b"FORM\0\0\0\0")?;
    for (name, at, len) in list {
        let start = o.at;
        o.put(&name)?;
        o.put(&n32(len)?)?;
        let parts = match &name {
            b"TXTR" => &pics,
            b"AUDO" => &sounds,
            _ => &BTreeMap::new(),
        };
        let first = parts.keys().next().copied();
        let moved = o.at != at || parts.values().any(|p| p.new.is_some());
        let Some(first) = first.filter(|_| moved) else {
            // As it was, but for a block of the same length.
            match rest.iter().find(|p| p.at == at).and_then(|p| p.new) {
                Some(f) => {
                    if o.store(f, &mut |_| {})? != len {
                        return msg(format!("{}: this has to keep its length of {len} bytes", f.path));
                    }
                }
                None => {
                    o.copy(&section(&src, at, len))?;
                }
            }
            continue;
        };
        let sound = &name == b"AUDO";
        let shift = o.at as i64 - at as i64;
        o.copy(&section(&src, at, first - at))?;
        for p in parts.values() {
            o.align(if sound { 4 } else { 128 })?;
            o.patch((p.ptr as i64 + shift) as u64, &n32(o.at)?)?;
            let n = o.at;
            if sound {
                o.put(&[0; 4])?;
            }
            let len = match p.new {
                Some(f) => {
                    let mut head = vec![];
                    let n = o.store(f, &mut |b| if head.is_empty() { head.extend(&b[..b.len().min(8)]) })?;
                    if !sound && !(head.starts_with(b"\x89PNG") || head.starts_with(b"fioq") || head.starts_with(b"2zoq")) {
                        return msg(format!("{}: this is not a PNG or GameMaker picture", f.path));
                    }
                    n
                }
                None => o.copy(&section(&src, p.at + if sound { 4 } else { 0 }, p.len))?,
            };
            if sound {
                o.patch(n, &n32(len)?)?;
            } else if len != p.len {
                // Later versions note the length in the picture's record.
                let from = p.ptr.saturating_sub(24);
                for (i, w) in src.get(from, 24)?.chunks(4).enumerate() {
                    if le32(w, 0) as u64 == p.len {
                        o.patch((from as i64 + shift) as u64 + i as u64 * 4, &n32(len)?)?;
                    }
                }
            }
        }
        o.align(16)?;
        o.patch(start + 4, &n32(o.at - start - 8)?)?;
    }
    o.patch(4, &n32(o.at - 8)?)
}
