//! Command line parsing, following 7z's conventions.
use r7z_core::arc::{Method, WriteOpts};
use r7z_core::extract::Overwrite;
use r7z_core::fmt::sevenz_w::parse_size;
use r7z_core::scan::Pattern;
use r7z_core::{Error, Result};
use std::path::PathBuf;

#[derive(Clone)]
pub struct Args {
    pub cmd: String,
    pub archive: Option<String>,
    pub files: Vec<String>,
    pub exclude: Vec<Pattern>,
    pub include_archives: Vec<String>,
    pub exclude_archives: Vec<Pattern>,
    pub kind: Option<String>,
    pub out: String,
    pub password: Option<String>,
    pub overwrite: Overwrite,
    pub yes: bool,
    pub recurse: bool,
    pub nocase: bool,
    pub threads: usize,
    pub method: Vec<(String, String)>,
    pub stdin: Option<String>,
    pub stdout: bool,
    pub technical: bool,
    pub symlinks: Option<bool>,
    pub full_paths: bool,
    pub elim_root: bool,
    pub no_wild: bool,
    pub strict: bool,
    pub delete_after: bool,
    pub sfx: Option<String>,
    pub volumes: Vec<u64>,
    pub update: Vec<String>,
    pub hashes: Vec<String>,
    pub newest_time: bool,
    pub work_dir: Option<PathBuf>,
    pub archive_mode: char,
    pub log: u8,
    pub no_progress: bool,
    pub streams: [Option<u8>; 3],
    pub show_time: bool,
    pub zone: bool,
}
fn bad<T>(s: &str) -> Result<T> {
    Err(Error::Msg(format!("Command line error: {s}")))
}
fn list_file(p: &str) -> Result<Vec<String>> {
    let b = std::fs::read(p).map_err(|e| Error::Msg(format!("{p}: {e}")))?;
    let t = if b.starts_with(&[0xff, 0xfe]) { r7z_core::io::utf16le(&b[2..]) } else { String::from_utf8_lossy(b.strip_prefix(&[0xef, 0xbb, 0xbf][..]).unwrap_or(&b)).into_owned() };
    Ok(t.lines().map(|l| l.trim().trim_matches('"').to_string()).filter(|l| !l.is_empty()).collect())
}

impl Args {
    pub fn pattern(&self, p: &str) -> Pattern {
        let p = if cfg!(windows) { p.replace('\\', "/") } else { p.to_string() };
        Pattern { pat: p, recurse: self.recurse, nocase: self.nocase }
    }
    pub fn parse(argv: &[String]) -> Result<Args> {
        let mut a = Args {
            cmd: String::new(),
            archive: None,
            files: vec![],
            exclude: vec![],
            include_archives: vec![],
            exclude_archives: vec![],
            kind: None,
            out: String::new(),
            password: None,
            overwrite: Overwrite::Ask,
            yes: false,
            recurse: false,
            nocase: cfg!(any(windows, target_os = "macos")),
            threads: r7z_core::util::cpus(),
            method: vec![],
            stdin: None,
            stdout: false,
            technical: false,
            symlinks: None,
            full_paths: false,
            elim_root: false,
            no_wild: false,
            strict: false,
            delete_after: false,
            sfx: None,
            volumes: vec![],
            update: vec![],
            hashes: vec![],
            newest_time: false,
            work_dir: None,
            archive_mode: 'a',
            log: 0,
            no_progress: false,
            streams: [None; 3],
            show_time: false,
            zone: true,
        };
        let mut pos: Vec<String> = Vec::new();
        let mut no_archive = false;
        let mut stop = false;
        let mut later: Vec<(char, bool, String)> = Vec::new();
        for s in argv {
            if stop || !(s.starts_with('-') && s.len() > 1) {
                if !stop && s.starts_with('@') && !pos.is_empty() {
                    pos.extend(list_file(&s[1..])?);
                } else {
                    pos.push(s.clone());
                }
                continue;
            }
            if s == "--" {
                stop = true;
                continue;
            }
            let t = &s[1..];
            let l = t.to_ascii_lowercase();
            let on = |p: &str| -> bool { !l[p.len()..].starts_with('-') };
            // Longest names first where prefixes overlap.
            if l == "h" || l == "-help" || l == "?" {
                a.cmd = "help".into();
            } else if l == "an" {
                no_archive = true;
            } else if let Some(r) = l.strip_prefix("ao") {
                a.overwrite = match r {
                    "a" => Overwrite::Always,
                    "s" => Overwrite::Skip,
                    "u" => Overwrite::Rename,
                    "t" => Overwrite::RenameOld,
                    _ => return bad("Unknown switch: -ao"),
                };
            } else if l.starts_with("ai") || l.starts_with("ax") {
                let (rec, v) = incl(&t[2..])?;
                for x in v {
                    if l.starts_with("ai") {
                        a.include_archives.push(x);
                    } else {
                        a.exclude_archives.push(Pattern { pat: x, recurse: rec || true, nocase: a.nocase });
                    }
                }
            } else if let Some(r) = l.strip_prefix("bb") {
                a.log = r.parse().unwrap_or(1);
            } else if l == "bd" {
                a.no_progress = true;
            } else if l == "bt" {
                a.show_time = true;
            } else if l.starts_with("bs") && l.len() == 4 {
                let i = match l.as_bytes()[2] {
                    b'o' => 0,
                    b'e' => 1,
                    b'p' => 2,
                    _ => return bad(&format!("Unknown switch: {s}")),
                };
                a.streams[i] = Some(l.as_bytes()[3].wrapping_sub(b'0').min(2));
            } else if l == "y" {
                a.yes = true;
            } else if l.starts_with("scrc") {
                let h = &t[4..];
                if h == "*" {
                    a.hashes = r7z_core::hash::NAMES.iter().map(|s| s.to_string()).collect();
                } else {
                    let h = if h.is_empty() { "CRC32" } else { h };
                    if r7z_core::hash::Hasher::new(h).is_none() {
                        return bad(&format!("Unsupported hash method: {h}"));
                    }
                    a.hashes.push(r7z_core::hash::NAMES.iter().find(|n| n.eq_ignore_ascii_case(h)).unwrap().to_string());
                }
            } else if l.starts_with("sdel") {
                a.delete_after = true;
            } else if l.starts_with("sfx") {
                a.sfx = Some(t[3..].to_string());
            } else if l == "slt" {
                a.technical = true;
            } else if l == "so" {
                a.stdout = true;
            } else if l == "spd" {
                a.no_wild = true;
            } else if l == "spe" {
                a.elim_root = true;
            } else if l.starts_with("spf") {
                a.full_paths = true;
            } else if l.starts_with("snl") {
                a.symlinks = Some(on("snl"));
            } else if l.starts_with("snz") {
                a.zone = on("snz") && l != "snz0";
            } else if l == "sse" {
                a.strict = true;
            } else if l.starts_with("ssc") {
                a.nocase = !on("ssc");
            } else if l == "stl" {
                a.newest_time = true;
            } else if l.starts_with("sa") && l.len() == 3 {
                a.archive_mode = l.chars().nth(2).unwrap();
            } else if ["scc", "scs", "slp", "snh", "sni", "sns", "ssp", "ssw", "stm", "stx", "seml"].iter().any(|p| l.starts_with(p)) {
                // Accepted for script compatibility; no effect here.
                if l == "sni" || l == "sns" || l == "seml" {
                    eprintln!("Note: {s} is not supported and was ignored");
                }
            } else if l.starts_with("si") {
                a.stdin = Some(t[2..].to_string());
            } else if l.starts_with('r') && matches!(&l[1..], "" | "0" | "-") {
                a.recurse = &l[1..] != "-";
            } else if l.starts_with('p') {
                a.password = Some(t[1..].to_string());
            } else if l.starts_with('o') {
                a.out = t[1..].to_string();
            } else if l.starts_with('t') {
                a.kind = Some(t[1..].to_string());
            } else if l.starts_with('v') {
                a.volumes.push(parse_size(&t[1..], false)?.max(1));
            } else if l.starts_with('w') {
                a.work_dir = Some(if t.len() > 1 { PathBuf::from(&t[1..]) } else { std::env::temp_dir() });
            } else if l.starts_with('u') {
                a.update.push(t[1..].trim_start_matches('-').split('!').next().unwrap().to_string());
            } else if l.starts_with('i') || l.starts_with('x') {
                let c = l.chars().next().unwrap();
                let (rec, v) = incl(&t[1..])?;
                later.extend(v.into_iter().map(|x| (c, rec, x)));
            } else if l.starts_with('m') {
                let (k, v) = match t[1..].split_once('=') {
                    Some((k, v)) => (k.to_string(), v.to_string()),
                    None => {
                        // -mx9, -mmt4, -mhe
                        let k = &t[1..];
                        let d = k.find(|c: char| c.is_ascii_digit()).unwrap_or(k.len());
                        if d == 0 { return bad(&format!("Unknown switch: {s}")) }
                        let (k, v) = k.split_at(d);
                        match k.strip_suffix('-') {
                            Some(k) => (k.to_string(), "off".into()),
                            None => (k.to_string(), if v.is_empty() { "on".into() } else { v.to_string() }),
                        }
                    }
                };
                a.method.push((k.to_ascii_lowercase(), v));
            } else {
                return bad(&format!("Unknown switch: {s}"));
            }
        }
        let mut it = pos.into_iter();
        if a.cmd.is_empty() {
            a.cmd = it.next().unwrap_or_default().to_ascii_lowercase();
        }
        if !no_archive && !(a.stdout && matches!(&*a.cmd, "a" | "u") && a.stdin.is_some()) {
            a.archive = it.next();
        }
        a.files = it.collect();
        for (c, rec, x) in later {
            if c == 'i' {
                a.recurse |= rec;
                a.files.push(x);
            } else {
                a.exclude.push(Pattern { pat: if cfg!(windows) { x.replace('\\', "/") } else { x }, recurse: rec, nocase: a.nocase });
            }
        }
        for (k, v) in &a.method {
            if k == "mt" {
                a.threads = match v.as_str() {
                    "on" => r7z_core::util::cpus(),
                    "off" => 1,
                    v => v.parse().map_err(|_| Error::Msg(format!("Incorrect number of threads: {v}")))?,
                }
                .clamp(1, 256);
            }
        }
        Ok(a)
    }

    pub fn apply_method(&self, o: &mut WriteOpts, kind: &str) -> Result<()> {
        let b = |v: &str| !matches!(v, "off" | "0" | "-");
        // Parameters of the main method given without an index (-md=, -mfb=).
        let mut loose: Vec<(String, String)> = Vec::new();
        let mut chain: Vec<(u32, Method)> = Vec::new();
        for (k, v) in &self.method {
            match k.as_str() {
                "x" => o.level = if v == "on" { 9 } else { v.parse::<u32>().ok().filter(|x| *x <= 49).ok_or(Error::Msg(format!("Incorrect level: {v}")))? },
                "mt" | "memuse" | "cu" | "cl" | "cp" | "tr" | "ma" => {}
                "s" => match v.to_ascii_lowercase().as_str() {
                    "on" => o.solid = Some(1 << 62),
                    "off" => o.solid = Some(0),
                    l => {
                        // Combination such as e4g100f
                        let mut num = String::new();
                        for c in l.chars() {
                            match c {
                                '0'..='9' => num.push(c),
                                'e' if num.is_empty() => o.solid_ext = true,
                                'f' => o.solid_files = Some(std::mem::take(&mut num).parse().unwrap_or(1)),
                                _ => {
                                    num.push(c);
                                    o.solid = Some(parse_size(&std::mem::take(&mut num), false)?);
                                }
                            }
                        }
                    }
                },
                "hc" => o.compress_headers = b(v),
                "he" => o.encrypt_headers = b(v),
                "hcf" => {}
                "f" => o.filter = Some(v.clone()),
                "qs" => o.sort_ext = b(v),
                "tm" => o.keep_mtime = b(v),
                "tc" => o.keep_ctime = b(v),
                "ta" => o.keep_atime = b(v),
                "em" => o.zip_enc = v.clone(),
                "check" => o.check = v.clone(),
                _ if kind == "Par2" && matches!(&**k, "red" | "blocks") => o.extra.push((k.clone(), v.clone())),
                _ if r7z_core::fmt::is_game(kind) && matches!(&**k, "ver" | "kind" | "mount" | "key" | "boot" | "efi" | "label" | "size") => o.extra.push((k.clone(), v.clone())),
                "m" => {
                    if kind == "tar" {
                        o.tar_format = v.clone();
                    } else {
                        chain.push((0, method(v)));
                    }
                }
                _ if k.bytes().all(|c| c.is_ascii_digit()) => chain.push((k.parse().unwrap_or(0), method(v))),
                _ if k.starts_with('b') && k.contains(':') || k.starts_with('b') && v.contains(':') => {}
                _ => loose.push((k.trim_start_matches(|c: char| c.is_ascii_digit()).to_string(), v.clone())),
            }
        }
        chain.sort_by_key(|c| c.0);
        o.methods = chain.into_iter().map(|c| c.1).collect();
        // Only the codecs of the zstd generation have levels above 9.
        if !matches!(kind, "zstd" | "brotli" | "lz4" | "lz5" | "lizard") && !o.methods.iter().any(|m| matches!(&*m.name.to_ascii_lowercase(), "zstd" | "brotli" | "lz4" | "lz5" | "lizard")) {
            o.level = o.level.min(9);
        }
        if !loose.is_empty() {
            let def = match kind {
                "7z" => "LZMA2",
                "zip" | "gzip" => "Deflate",
                "bzip2" => "BZip2",
                "lzma" => "LZMA",
                "xz" => "LZMA2",
                "lzip" => "LZMA",
                "zstd" => "ZSTD",
                _ => return Err(Error::Msg(format!("Incorrect parameter: {}", loose[0].0))),
            };
            let is_filter = |n: &str| matches!(n.to_ascii_lowercase().as_str(), "bcj" | "bcj2" | "delta" | "arm" | "armt" | "arm64" | "ppc" | "ia64" | "sparc" | "riscv" | "x86");
            match o.methods.iter_mut().find(|m| !is_filter(&m.name)) {
                Some(m) => m.params.extend(loose),
                None => o.methods.push(Method { name: def.into(), params: loose }),
            }
        }
        Ok(())
    }
}
/// `LZMA2:d=64m:fb=64`, also the short forms `d26`, `o8`, `mem=1g`.
fn method(v: &str) -> Method {
    let mut it = v.split(':');
    let name = it.next().unwrap_or("").to_string();
    let params = it
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (k.to_ascii_lowercase(), v.to_string()),
            None => {
                let d = p.find(|c: char| c.is_ascii_digit()).unwrap_or(p.len());
                (p[..d].to_ascii_lowercase(), p[d..].to_string())
            }
        })
        .collect();
    Method { name, params }
}
/// `r!pat`, `!pat`, `@file`, `r0!pat`.
fn incl(s: &str) -> Result<(bool, Vec<String>)> {
    let Some(i) = s.find(['!', '@']) else { return bad(&format!("Incorrect wildcard switch: {s}")) };
    let rec = s[..i].starts_with('r') && !s[..i].contains('-');
    let rest = &s[i + 1..];
    Ok((rec, if s.as_bytes()[i] == b'@' { list_file(rest)? } else { vec![rest.to_string()] }))
}
