//! File associations for this user, the way of freedesktop.org that GNOME,
//! KDE, Xfce and the others share: a menu entry that lists MIME types, names
//! for the types the system does not know, and the choice in mimeapps.list.
use crate::{kinds, types};
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};

const ENTRY: &str = "r7z.desktop";
/// Remembers in the entry which file types were chosen.
const KEY: &str = "X-R7Z-Types=";

fn dirs(home: &str, usual: &str, all: &str, others: &str) -> Vec<PathBuf> {
    // Relative ones are to be ignored.
    let list = |k: &str| std::env::var_os(k).map(|v| std::env::split_paths(&v).filter(|p| p.is_absolute()).collect::<Vec<_>>()).filter(|v| !v.is_empty());
    let mut v = list(home).unwrap_or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(usual)).into_iter().collect());
    v.truncate(1);
    v.extend(list(all).unwrap_or_else(|| others.split(':').map(PathBuf::from).collect()));
    v
}
fn data() -> Vec<PathBuf> {
    dirs("XDG_DATA_HOME", ".local/share", "XDG_DATA_DIRS", "/usr/local/share:/usr/share")
}
fn config() -> Vec<PathBuf> {
    dirs("XDG_CONFIG_HOME", ".config", "XDG_CONFIG_DIRS", "/etc/xdg")
}
/// The folder for this user's own files.
fn mine(v: Vec<PathBuf>) -> io::Result<PathBuf> {
    v.into_iter().next().filter(|d| !d.starts_with("/usr") && !d.starts_with("/etc")).ok_or_else(|| io::Error::other("this user has no home folder"))
}
/// The names of the lists of choices, the one for this desktop first.
fn lists() -> Vec<String> {
    let d = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    d.split(':').filter(|d| !d.is_empty() && !d.contains('/')).map(|d| format!("{d}-mimeapps.list")).chain(["mimeapps.list".into()]).collect()
}
/// Writes a file whole or not at all.
fn put(p: &Path, s: &str) -> io::Result<()> {
    // The list may be a link into a folder of settings kept elsewhere.
    let p = &p.canonicalize().unwrap_or_else(|_| p.into());
    std::fs::create_dir_all(p.parent().unwrap_or(Path::new("/")))?;
    let t = p.with_extension(format!("r7z{}", std::process::id()));
    std::fs::write(&t, s)?;
    if let Ok(m) = std::fs::metadata(p) {
        let _ = std::fs::set_permissions(&t, m.permissions());
    }
    std::fs::rename(&t, p).inspect_err(|_| drop(std::fs::remove_file(&t)))
}
fn drop_file(p: &Path) -> io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Which MIME types a file name leads to. Those with the highest weight win.
struct Globs(HashMap<String, Vec<(u32, String)>>);
impl Globs {
    /// `ours`: with the types r7z has added itself.
    fn read(ours: bool) -> Globs {
        let mut g = Globs(HashMap::new());
        for d in data() {
            g.add(&std::fs::read_to_string(d.join("mime/globs2")).unwrap_or_default(), ours);
        }
        g
    }
    fn add(&mut self, s: &str, ours: bool) {
        for l in s.lines() {
            let mut f = l.split(':');
            let (Some(w), Some(m), Some(x)) = (f.next().and_then(|w| w.parse().ok()), f.next(), f.next().and_then(|p| p.strip_prefix("*."))) else { continue };
            if ours || !m.starts_with("application/x-r7z-") {
                self.0.entry(x.to_lowercase()).or_default().push((w, m.into()));
            }
        }
    }
    fn of(&self, ext: &str) -> Option<&str> {
        let v = self.0.get(ext)?;
        let top = v.iter().map(|m| m.0).max()?;
        // Of several, the one meant here, such as a disc image and not a game.
        v.iter().filter(|m| m.0 == top).max_by_key(|m| kinds::known(ext).any(|k| k == m.1)).map(|m| &*m.1)
    }
}

/// Puts r7z first for some MIME types in the text of a mimeapps.list, and
/// takes it out for all others. What else is in there stays.
fn choose_in(text: &str, want: &[String]) -> String {
    const HEAD: &str = "[Default Applications]";
    let mut left: Vec<&String> = want.iter().collect();
    let (mut out, mut inside, mut end) = (Vec::<String>::new(), false, None);
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            inside = t == HEAD;
        }
        if inside && !t.starts_with('#') {
            if let Some((k, v)) = t.split_once('=') {
                let k = k.trim();
                let ours = want.iter().any(|w| w == k);
                left.retain(|w| *w != k);
                let rest: Vec<&str> = v.split(';').map(str::trim).filter(|a| !a.is_empty() && *a != ENTRY).collect();
                if ours || v.split(';').any(|a| a.trim() == ENTRY) {
                    let all: Vec<&str> = ours.then_some(ENTRY).into_iter().chain(rest).collect();
                    if !all.is_empty() {
                        out.push(format!("{k}={}", all.join(";")));
                        end = Some(out.len());
                    }
                    continue;
                }
            }
        }
        out.push(l.into());
        if inside && !t.is_empty() {
            end = Some(out.len());
        }
    }
    if !left.is_empty() {
        let at = end.unwrap_or_else(|| {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(HEAD.into());
            out.len()
        });
        out.splice(at..at, left.into_iter().map(|k| format!("{k}={ENTRY}")));
    }
    out.iter().map(|l| format!("{l}\n")).collect()
}
/// A program's path as an entry's Exec line wants it.
fn exec(p: &str) -> String {
    let q: String = p.chars().flat_map(|c| if "\"`$\\".contains(c) { vec!['\\', c] } else if c == '%' { vec!['%', '%'] } else { vec![c] }).collect();
    // The whole line is a text in which a backslash is written as two.
    format!("\"{}\"", q.replace('\\', "\\\\"))
}
/// The program to start: the installed one by its place, however it was called.
fn program() -> io::Result<String> {
    let p = std::env::current_exe()?;
    let s = p.to_str().ok_or_else(|| io::Error::other("the path of r7zfm is not valid text"))?;
    if s.contains(['\n', '\r']) { Err(io::Error::other("the path of r7zfm has a line break")) } else { Ok(s.into()) }
}
fn run(tool: &str, dir: &Path) -> io::Result<()> {
    let r = std::process::Command::new(tool).arg(dir).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    match r {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(io::Error::other(format!("{tool} failed: {s}"))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Err(io::Error::other(format!("{tool} is missing. It comes with the package {}", if tool == "update-mime-database" { "shared-mime-info" } else { "desktop-file-utils" }))),
        Err(e) => Err(e),
    }
}

pub fn associate(want: &[String]) -> io::Result<()> {
    let (d, c) = (mine(data())?, mine(config())?);
    let (entry, names) = (d.join("applications").join(ENTRY), d.join("mime/packages/r7z.xml"));
    // Names for what the system does not know, or takes for something else.
    let g = Globs::read(false);
    let new: Vec<&str> = want.iter().map(|e| &**e).filter(|e| !g.of(e).is_some_and(|m| kinds::known(e).any(|k| k == m))).collect();
    let had = names.exists();
    if new.is_empty() { drop_file(&names)? } else { put(&names, &kinds::linux_types(new.iter().copied(), 60))? }
    if had || !new.is_empty() {
        run("update-mime-database", &d.join("mime"))?;
    }
    let mimes = kinds::mimes(want.iter().map(|e| &**e));
    if want.is_empty() {
        drop_file(&entry)?;
    } else {
        let p = program()?;
        let icon = Path::new(&p).with_file_name("r7z.png");
        let more = format!("TryExec={}\nIcon={}\n{KEY}{};\n", p.replace('\\', "\\\\"), if icon.exists() { icon.display().to_string().replace('\\', "\\\\") } else { "r7z".into() }, want.join(";"));
        put(&entry, &kinds::linux_entry(&exec(&p), &more, &mimes))?;
    }
    // A cache only; without the tool, desktops read the entries themselves.
    let _ = run("update-desktop-database", &d.join("applications"));
    for l in lists() {
        let p = c.join(&l);
        let old = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        // The one for a certain desktop only where there is one already.
        if !old.is_empty() || l == "mimeapps.list" {
            let new = choose_in(&old, &mimes);
            if new != old {
                put(&p, &new)?;
            }
        }
    }
    Ok(())
}
/// The types chosen, and whether they lead to this copy of r7z.
pub fn associated() -> (Vec<String>, bool) {
    let s = mine(data()).and_then(|d| std::fs::read_to_string(d.join("applications").join(ENTRY))).unwrap_or_default();
    let line = |k: &str| s.lines().find_map(|l| l.strip_prefix(k));
    let v = line(KEY).unwrap_or_default().split(';').filter(|t| !t.is_empty()).map(String::from).collect();
    (v, line("Exec=").is_none_or(|e| program().is_ok_and(|p| e.starts_with(&exec(&p)))))
}

/// One file with choices: MIME type to programs, the best first.
fn section(s: &str, head: &str) -> HashMap<String, Vec<String>> {
    let mut inside = false;
    let mut m = HashMap::new();
    for l in s.lines().map(str::trim) {
        if l.starts_with('[') {
            inside = l == head;
        } else if let (true, false, Some((k, v))) = (inside, l.starts_with('#'), l.split_once('=')) {
            m.insert(k.trim().to_string(), v.split(';').map(|a| a.trim().to_string()).filter(|a| !a.is_empty()).collect());
        }
    }
    m
}
/// The program that opens each type now: its name, and whether it is r7z.
pub fn openers() -> HashMap<&'static str, (String, bool)> {
    let g = Globs::read(true);
    let apps: Vec<PathBuf> = data().iter().map(|d| d.join("applications")).collect();
    let mut choices = vec![];
    for d in config().iter().chain(&apps) {
        choices.extend(lists().iter().filter_map(|l| std::fs::read_to_string(d.join(l)).ok()));
    }
    let mut order: Vec<_> = choices.iter().map(|s| section(s, "[Default Applications]")).collect();
    order.extend(choices.iter().map(|s| section(s, "[Added Associations]")));
    order.extend(apps.iter().filter_map(|d| std::fs::read_to_string(d.join("mimeinfo.cache")).ok()).map(|s| section(&s, "[MIME Cache]")));
    let mut names: HashMap<String, Option<String>> = HashMap::new();
    let mut name = |id: &str| {
        names.entry(id.into()).or_insert_with(|| {
            // A dash may stand for a folder.
            let s = apps.iter().flat_map(|d| [d.join(id), d.join(id.replacen('-', "/", 1))]).find_map(|p| std::fs::read_to_string(p).ok())?;
            Some(s.lines().find_map(|l| l.strip_prefix("Name=")).unwrap_or(id).to_string())
        }).clone()
    };
    types::all().map(|(e, _)| {
        let found = g.of(e).and_then(|m| order.iter().filter_map(|o| o.get(m)).flatten().find_map(|id| Some((name(id)?, id == ENTRY))));
        (*e, found.unwrap_or_default())
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choices_keep_the_rest() {
        let want = ["application/zip".to_string(), "application/x-7z-compressed".into()];
        let old = "# mine\n[Added Associations]\napplication/zip=a.desktop;\n\n[Default Applications]\ntext/plain=ed.desktop\napplication/zip=a.desktop;b.desktop;\nimage/png=r7z.desktop;view.desktop\nimage/gif=r7z.desktop;\n\n[Removed Associations]\nx/y=z.desktop\n";
        let new = choose_in(old, &want);
        assert_eq!(new, "# mine\n[Added Associations]\napplication/zip=a.desktop;\n\n[Default Applications]\ntext/plain=ed.desktop\napplication/zip=r7z.desktop;a.desktop;b.desktop\nimage/png=view.desktop\napplication/x-7z-compressed=r7z.desktop\n\n[Removed Associations]\nx/y=z.desktop\n");
        assert_eq!(choose_in(&new, &want), new);
        assert!(!choose_in(&new, &[]).contains(ENTRY) && choose_in(&new, &[]).contains("application/zip=a.desktop;b.desktop"));
        assert_eq!(choose_in("", &want[..1]), "[Default Applications]\napplication/zip=r7z.desktop\n");
        assert_eq!(choose_in("", &[]), "");
    }
    #[test]
    fn paths_and_names() {
        assert_eq!(exec("/a b/r7zfm"), "\"/a b/r7zfm\"");
        assert_eq!(exec("/50%$/x"), "\"/50%%\\\\$/x\"");
        let mut g = Globs(HashMap::new());
        g.add("# x\n80:application/x-a:*.iso\n50:application/x-b:*.iso\n50:application/x-r7z-uha:*.uha\n50:text/x:makefile\n", true);
        assert_eq!((g.of("iso"), g.of("uha"), g.of("rar")), (Some("application/x-a"), Some("application/x-r7z-uha"), None));
    }
}
