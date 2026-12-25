//! Archives made to write outside the output folder, and other tricks.
#![cfg(unix)]
use r7z_core::arc::*;
use r7z_core::extract::*;
use r7z_core::tmp::TempDir;
use r7z_core::{fmt, Error, Result};
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::sync::Arc;

#[derive(Default)]
struct Ui {
    errors: Vec<String>,
    asked: usize,
}
impl ExtractUi for Ui {
    fn overwrite(&mut self, _: &Path, _: &Entry) -> Answer {
        self.asked += 1;
        Answer::No
    }
    fn start(&mut self, _: &str, _: &Entry) {}
    fn progress(&mut self, _: u64) -> Result<()> {
        Ok(())
    }
    fn done(&mut self, p: &str, r: Option<&Error>) {
        if let Some(e) = r {
            self.errors.push(format!("{p}: {e}"));
        }
    }
}
fn tar(items: &[(&str, u8, &str)]) -> Vec<u8> {
    let mut v = vec![];
    for (name, ty, body) in items {
        let link = matches!(ty, b'1' | b'2');
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0004777");
        h[124..135].copy_from_slice(format!("{:011o}", if link { 0 } else { body.len() }).as_bytes());
        h[136..147].copy_from_slice(b"00000000000");
        h[156] = *ty;
        if link {
            h[157..157 + body.len()].copy_from_slice(body.as_bytes());
        }
        h[257..263].copy_from_slice(b"ustar\0");
        h[148..156].fill(b' ');
        let s: u32 = h.iter().map(|x| *x as u32).sum();
        h[148..156].copy_from_slice(format!("{s:06o}\0 ").as_bytes());
        v.extend(h);
        if !link {
            v.extend(body.as_bytes());
            v.resize(v.len().next_multiple_of(512), 0);
        }
    }
    v.resize(v.len() + 1024, 0);
    v
}
fn unpack(data: Vec<u8>, out: &Path, overwrite: Overwrite) -> Ui {
    let mut a = fmt::open(Arc::new(data), &OpenOpts::default(), None).unwrap();
    let mut ui = Ui::default();
    let o = ExtractOpts { out: out.into(), paths: true, overwrite, symlinks: true, mtime: true, zone_id: None, strip: String::new() };
    let mut x = Extractor::new(o, &mut ui);
    let all: Vec<usize> = (0..a.entries().len()).collect();
    fmt::extract(a.as_mut(), &all, &mut x).unwrap();
    x.finish().unwrap();
    ui
}
/// Runs an archive in box/out and returns what appeared in box outside out.
fn escape(items: &[(&str, u8, &str)]) -> (TempDir, Vec<String>, Ui) {
    let t = TempDir::new().unwrap();
    let out = t.0.join("out");
    let ui = unpack(tar(items), &out, Overwrite::Always);
    let v = fs::read_dir(&t.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != "out").collect();
    (t, v, ui)
}
fn links_stay(root: &Path) {
    let real = root.canonicalize().unwrap();
    let mut st = vec![root.to_path_buf()];
    while let Some(d) = st.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let ty = e.file_type().unwrap();
            if ty.is_symlink() {
                if let Ok(t) = e.path().canonicalize() {
                    assert!(t.starts_with(&real), "{:?} leads to {t:?}", e.path());
                }
            } else if ty.is_dir() {
                st.push(e.path());
            }
        }
    }
}
#[test]
fn names_cannot_climb() {
    for n in ["../x", "a/../../x", "/x", "./../x", "a/./../../x", "..", "../../../../../../tmp/r7z-escape"] {
        let (_t, v, _) = escape(&[(n, b'0', "evil")]);
        assert!(v.is_empty(), "{n}: {v:?}");
        assert!(!Path::new("/tmp/r7z-escape").exists() && !Path::new("/x").exists());
    }
}
#[test]
fn links_cannot_lead_out() {
    let sets: &[&[(&str, u8, &str)]] = &[
        &[("l", b'2', ".."), ("l/x", b'0', "evil")],
        &[("l", b'2', "/tmp"), ("l/r7z-escape2", b'0', "evil")],
        &[("d", b'5', ""), ("d/l", b'2', "../.."), ("d/l/x", b'0', "evil")],
        // A link to "." makes "a/.." the parent of the root.
        &[("a", b'2', "."), ("b", b'2', "a/.."), ("b/x", b'0', "evil")],
        &[("d", b'5', ""), ("d/e", b'5', ""), ("a", b'2', "d/e"), ("d/e/b", b'2', "../../a/../../.."), ("d/e/b/x", b'0', "evil")],
        &[("x", b'0', "one"), ("x", b'2', "../y"), ("x", b'0', "evil")],
        &[("d", b'5', ""), ("d", b'2', ".."), ("d/x", b'0', "evil")],
    ];
    for s in sets {
        let (t, v, _) = escape(s);
        assert!(v.is_empty(), "{s:?}: {v:?}");
        links_stay(&t.0.join("out"));
        // Once more over the result, when the links already exist.
        unpack(tar(s), &t.0.join("out"), Overwrite::Always);
        let n = fs::read_dir(&t.0).unwrap().count();
        assert_eq!(n, 1, "{s:?}");
    }
    assert!(!Path::new("/tmp/r7z-escape2").exists());
}
#[test]
fn existing_links_are_replaced_not_followed() {
    let t = TempDir::new().unwrap();
    let out = t.0.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(t.0.join("secret"), "mine").unwrap();
    symlink(t.0.join("secret"), out.join("f")).unwrap();
    symlink(&t.0, out.join("d")).unwrap();
    let ui = unpack(tar(&[("f", b'0', "evil"), ("d/secret", b'0', "evil")]), &out, Overwrite::Always);
    assert_eq!(fs::read_to_string(t.0.join("secret")).unwrap(), "mine");
    assert_eq!(fs::read_to_string(out.join("f")).unwrap(), "evil");
    assert_eq!(ui.errors.len(), 1);
}
#[test]
fn hard_links_only_to_own_files() {
    let t = TempDir::new().unwrap();
    let out = t.0.join("out");
    fs::create_dir(&out).unwrap();
    fs::write(out.join("private"), "mine").unwrap();
    symlink(&t.0, out.join("up")).unwrap();
    fs::write(t.0.join("s"), "mine").unwrap();
    let ui = unpack(tar(&[("a", b'0', "ok"), ("b", b'1', "a"), ("c", b'1', "private"), ("e", b'1', "up/s"), ("g", b'1', "../s")]), &out, Overwrite::Always);
    assert_eq!(fs::read_to_string(out.join("b")).unwrap(), "ok");
    for f in ["c", "e", "g"] {
        assert!(!out.join(f).exists(), "{f}");
    }
    assert_eq!(ui.errors.len(), 3, "{:?}", ui.errors);
}
#[test]
fn modes_are_tamed() {
    let (t, ..) = escape(&[("suid", b'0', "x")]);
    let m = fs::metadata(t.0.join("out/suid")).unwrap().permissions().mode();
    assert_eq!(m & 0o7000, 0);
    // The umask of the test process normally forbids writing by others.
    let probe = t.0.join("probe");
    fs::write(&probe, "").unwrap();
    let u = fs::metadata(&probe).unwrap().permissions().mode();
    assert_eq!(m & 0o222 & !u, 0);
}
#[test]
fn asks_before_replacing_and_keeps_on_no() {
    let t = TempDir::new().unwrap();
    fs::write(t.0.join("f"), "mine").unwrap();
    let ui = unpack(tar(&[("f", b'0', "evil")]), &t.0, Overwrite::Ask);
    assert_eq!((ui.asked, &*fs::read_to_string(t.0.join("f")).unwrap()), (1, "mine"));
}
#[test]
fn overlapping_zip_items_are_refused() {
    // Two directory records for one local item.
    let mut z = vec![];
    let w = |z: &mut Vec<u8>, v: &[u8]| z.extend_from_slice(v);
    let body = b"hello";
    let crc = 0x3610a686u32;
    w(&mut z, b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0");
    w(&mut z, &crc.to_le_bytes());
    w(&mut z, &[5, 0, 0, 0, 5, 0, 0, 0, 1, 0, 0, 0, b'a']);
    w(&mut z, body);
    let cd = z.len() as u32;
    for n in [b'a', b'b'] {
        w(&mut z, b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0");
        w(&mut z, &crc.to_le_bytes());
        w(&mut z, &[5, 0, 0, 0, 5, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, n]);
    }
    let len = z.len() as u32 - cd;
    w(&mut z, b"PK\x05\x06\0\0\0\0\x02\0\x02\0");
    w(&mut z, &len.to_le_bytes());
    w(&mut z, &cd.to_le_bytes());
    w(&mut z, &[0, 0]);
    let t = TempDir::new().unwrap();
    let ui = unpack(z, &t.0, Overwrite::Always);
    assert!(t.0.join("a").exists() && !t.0.join("b").exists());
    assert_eq!(ui.errors.len(), 1);
}
#[test]
fn link_rules() {
    let ok = |at: &str, t: &str| link_inside(Path::new(at), t);
    assert!(ok("a", "b") && ok("d/a", "../b") && ok("d/a", "../c/b") && ok("a", "./b/c"));
    assert!(!ok("a", "..") && !ok("a", "b/..") && !ok("d/a", "../../b") && !ok("a", "/etc") && !ok("a", "C:/x") && !ok("a", "..\\x") && !ok("a", "\\\\srv\\x"));
}
