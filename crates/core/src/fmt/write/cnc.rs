//! Writers for the formats of `cnc.rs`.
use super::*;
use crate::fmt::cnc::{mix_id, LIST, LIST_ID, RA, RENEGADE, TD, TS};
use std::collections::HashSet;

fn dup(n: &str) -> Error {
    Error::Msg(format!("{n}: the archive would hold two files of this name"))
}
fn plain(o: &mut Out, f: &File) -> Result<u64> {
    match o.raw(f) {
        Some(r) => o.copy(&r.src),
        None => o.store(f, &mut |_| {}),
    }
}
/// The name as the old archive has it, or a new one in the way of the game.
fn stored(o: &Out, f: &File, skip: usize) -> Vec<u8> {
    match o.record(f).filter(|r| f.same && r.len() > skip) {
        Some(r) => r[skip..].to_vec(),
        None => f.path.replace('/', "\\").into_bytes(),
    }
}
pub fn mix(o: &mut Out, v: Vec<File>) -> Result<()> {
    let was = o.head().first().copied();
    let game = match o.o.get("ver") {
        None => was.unwrap_or(TS),
        Some(x) => match &*x.to_lowercase() {
            "td" => TD,
            "ra" => RA,
            "ts" | "ra2" | "yr" => TS,
            "renegade" => RENEGADE,
            _ => return msg(format!("version {x} cannot be written; possible are td, ra, ts and renegade")),
        },
    };
    let mut t: Vec<(u32, u64, u64, Vec<u8>)> = vec![];
    let mut seen = HashSet::new();
    let ren = game == RENEGADE;
    if !ren && v.len() >= if game == TS { 65535 } else { 32767 } {
        return msg("a MIX cannot hold that many files");
    }
    let start = if ren { 16 } else { 6 + 4 * (game != TD) as u64 + 12 * (v.iter().filter(|f| ren || !base(&f.path).eq_ignore_ascii_case(LIST)).count() as u64 + 1) };
    o.zeros(start)?;
    for f in &v {
        let b = base(&f.path);
        if !ren && b.eq_ignore_ascii_case(LIST) {
            continue; // made anew
        }
        // Files without a known name are called by its number.
        let code = b.split('.').next().filter(|n| n.len() == 8 && n.bytes().all(|c| matches!(c, b'0'..=b'9' | b'A'..=b'F'))).and_then(|n| u32::from_str_radix(n, 16).ok());
        let name = if ren { stored(o, f, 4) } else { b.as_bytes().to_vec() };
        let old = o.record(f).filter(|_| f.same && was == Some(game)).map(|r| le32(r, 0));
        let (id, name) = match (old, code) {
            (Some(id), _) if code == Some(id) => (id, vec![]),
            (Some(id), _) => (id, name),
            (None, Some(id)) => (id, vec![]),
            _ => (mix_id(&text(&name), game), name),
        };
        if !seen.insert(id) {
            return Err(dup(b));
        }
        if ren && name.len() > 253 {
            return msg(format!("{b}: the name is too long"));
        }
        let at = o.at;
        let n = plain(o, f)?;
        t.push((id, at, n, name));
        if game != TD {
            o.align(if ren { 8 } else { 16 })?;
        }
    }
    if ren {
        t.sort_by_key(|e| e.0);
        let at = o.at;
        o.put(&n32(t.len() as u64)?)?;
        for e in &t {
            o.put(&[e.0.to_le_bytes(), n32(e.1)?, n32(e.2)?].concat())?;
        }
        let names = o.at;
        o.put(&n32(t.len() as u64)?)?;
        for e in &t {
            o.put(&[&[e.3.len() as u8 + 1], &e.3[..], &[0]].concat())?;
        }
        return o.patch(0, &[*b"MIX1", n32(at)?, n32(names)?, [0; 4]].concat());
    }
    // The games ignore this list; it tells tools such as XCC the names.
    let id = mix_id(LIST, game);
    if seen.contains(&id) {
        return Err(dup(LIST));
    }
    let mut l = vec![];
    let mut n = 1;
    for e in t.iter().filter(|e| !e.3.is_empty()) {
        l.extend(&e.3);
        l.push(0);
        n += 1;
    }
    l.extend(LIST.as_bytes());
    l.push(0);
    let at = o.at;
    o.put(LIST_ID)?;
    o.put(&words(&[l.len() as u32 + 52, 0, 0, game as u32, n]))?;
    o.put(&l)?;
    t.push((id, at, o.at - at, vec![]));
    // The games search with signed numbers.
    t.sort_by_key(|e| e.0 as i32);
    let mut h = if game == TD { vec![] } else { vec![0; 4] };
    h.extend((t.len() as u16).to_le_bytes());
    h.extend(n32(o.at - start)?);
    for e in &t {
        h.extend([e.0.to_le_bytes(), n32(e.1 - start)?, n32(e.2)?].concat());
    }
    o.patch(0, &h)
}
pub fn big(o: &mut Out, v: Vec<File>) -> Result<()> {
    let sig = match o.o.get("ver") {
        Some("F" | "f") => *b"BIGF",
        Some("4") => *b"BIG4",
        Some(x) => return msg(format!("version {x} cannot be written; possible are F (Generals) and 4 (Command & Conquer 3 on)")),
        None => o.head().try_into().unwrap_or(*b"BIGF"),
    };
    let names: Vec<_> = v.iter().map(|f| stored(o, f, 0)).collect();
    if let Some(n) = names.iter().find(|n| n.len() > 1000) {
        return msg(format!("{}: the name is too long", text(n)));
    }
    let head = 16 + names.iter().map(|n| n.len() as u64 + 9).sum::<u64>();
    o.zeros(head)?;
    let mut t = vec![];
    for (f, name) in v.iter().zip(&names) {
        let at = o.at;
        let n = plain(o, f)?;
        for x in [at, n] {
            t.extend(n32(x)?.iter().rev());
        }
        t.extend(name);
        t.push(0);
    }
    let mut h = sig.to_vec();
    // Only the size of the whole is little-endian.
    h.extend(n32(o.at)?);
    h.extend((v.len() as u32).to_be_bytes());
    h.extend(n32(head)?.iter().rev());
    h.extend(t);
    o.patch(0, &h)
}
pub fn meg(o: &mut Out, v: Vec<File>) -> Result<()> {
    let ver = o.version(o.head().first().map(|v| *v as u32), 3, &[3, 2, 1])?;
    let mut t: Vec<(u32, Vec<u8>, &File)> = v.iter().map(|f| {
        let mut n = stored(o, f, 4);
        let old = o.record(f).filter(|_| f.same).map(|r| le32(r, 0));
        if old.is_none() {
            n.make_ascii_uppercase();
        }
        (old.unwrap_or_else(|| crc32fast::hash(&n)), n, f)
    }).collect();
    t.sort_by_key(|e| e.0);
    if t.len() > 65535 && ver == 3 {
        return msg("a MEG of this version cannot hold that many files");
    }
    if let Some(e) = t.iter().find(|e| e.1.len() > 1024) {
        return msg(format!("{}: the name is too long", text(&e.1)));
    }
    let l: Vec<u8> = t.iter().flat_map(|e| [&(e.1.len() as u16).to_le_bytes()[..], &e.1].concat()).collect();
    let n = t.len() as u32;
    let mut h = match ver {
        1 => words(&[n, n]),
        2 => words(&[u32::MAX, 0x3f7d_70a4, 0, n, n]),
        _ => words(&[u32::MAX, 0x3f7d_70a4, 0, n, n, l.len() as u32]),
    };
    h.extend(l);
    let head = h.len() as u64 + 20 * n as u64;
    o.zeros(head)?;
    for (i, (crc, _, f)) in t.iter().enumerate() {
        let at = o.at;
        let z = n32(plain(o, f)?)?;
        let (i, at) = ((i as u32).to_le_bytes(), n32(at)?);
        let crc = crc.to_le_bytes();
        if ver == 3 {
            h.extend([0, 0]);
            h.extend([crc, i, z, at].concat());
            h.extend(&i[..2]);
        } else {
            h.extend([crc, i, z, at, i].concat());
        }
    }
    if ver > 1 {
        h[8..12].copy_from_slice(&n32(head)?);
    }
    o.patch(0, &h)
}
