//! What other systems than Windows call the file types of `types.rs`, and the
//! lists of them for the packages: a MIME database and menu entry for Linux,
//! the document types of a Mac app, and Android's intent filters.
use crate::types;

/// MIME types in use for these formats, the best one first. Types without one
/// get a name of our own, see `mime`.
const KNOWN: &[(&str, &str)] = &[
    ("7z", "application/x-7z-compressed"),
    ("zip zipx", "application/zip application/x-zip-compressed application/x-zip"),
    ("rar", "application/vnd.rar application/x-rar application/x-rar-compressed"),
    ("tar", "application/x-tar application/x-gtar"),
    ("gz gzip", "application/gzip application/x-gzip application/x-compressed-tar"),
    ("tgz tpz", "application/x-compressed-tar application/x-gtar-compressed"),
    ("bz2 bzip2", "application/x-bzip2 application/x-bzip application/x-bzip2-compressed-tar application/x-bzip-compressed-tar"),
    ("tbz2 tbz", "application/x-bzip2-compressed-tar application/x-bzip-compressed-tar application/x-bzip1-compressed-tar"),
    ("xz", "application/x-xz application/x-xz-compressed-tar"),
    ("txz", "application/x-xz-compressed-tar"),
    ("lzma", "application/x-lzma application/x-lzma-compressed-tar"),
    ("tlz", "application/x-lzma-compressed-tar"),
    ("zst zstd", "application/zstd application/x-zstd application/x-zstd-compressed-tar"),
    ("tzst tzstd", "application/x-zstd-compressed-tar"),
    ("lz4", "application/x-lz4 application/x-lz4-compressed-tar"),
    ("tlz4", "application/x-lz4-compressed-tar"),
    ("lz", "application/x-lzip application/x-lzip-compressed-tar"),
    ("lzo", "application/x-lzop application/x-tzo"),
    ("tzo", "application/x-tzo"),
    ("bz3", "application/x-bzip3 application/x-bzip3-compressed-tar"),
    ("tbz3", "application/x-bzip3-compressed-tar"),
    ("z", "application/x-compress application/x-tarz"),
    ("taz", "application/x-tarz"),
    ("lrz", "application/x-lrzip application/x-lrzip-compressed-tar"),
    ("tlrz", "application/x-lrzip-compressed-tar"),
    ("cab", "application/vnd.ms-cab-compressed application/x-cab-compressed"),
    ("arj", "application/x-arj"),
    ("lzh lha", "application/x-lha application/x-lzh application/x-lzh-compressed"),
    ("cpio", "application/x-cpio"),
    ("rpm", "application/x-rpm application/x-redhat-package-manager"),
    ("deb udeb", "application/vnd.debian.binary-package application/x-debian-package application/x-deb"),
    ("ar", "application/x-archive"),
    ("xar", "application/x-xar"),
    ("ace", "application/x-ace application/x-ace-compressed"),
    ("zpaq", "application/x-zpaq"),
    ("zoo", "application/x-zoo"),
    ("alz", "application/x-alz"),
    ("lzx", "application/x-lzx"),
    ("sit", "application/x-stuffit application/x-sit"),
    ("sitx", "application/x-stuffitx"),
    ("cpt", "application/mac-compactpro"),
    ("hqx", "application/mac-binhex40"),
    ("asar", "application/x-asar"),
    ("par2", "application/x-par2"),
    ("uu uue", "text/x-uuencode"),
    ("tnef", "application/vnd.ms-tnef"),
    ("iso", "application/vnd.efi.iso application/x-cd-image application/x-iso9660-image"),
    ("cue", "application/x-cue"),
    ("toc", "application/x-cdrdao-toc"),
    ("cdi", "application/x-discjuggler-cd-image"),
    ("gdi", "application/x-gd-rom-cue"),
    ("chd", "application/x-mame-chd"),
    ("cso", "application/x-compressed-iso"),
    ("wim swm esd", "application/x-ms-wim"),
    ("vhd", "application/x-vhd-disk"),
    ("vhdx", "application/x-vhdx-disk"),
    ("vmdk", "application/x-vmdk-disk"),
    ("vdi", "application/x-vdi-disk"),
    ("qcow qcow2", "application/x-qemu-disk"),
    ("qed", "application/x-qed-disk"),
    ("dmg", "application/x-apple-diskimage"),
    ("img", "application/vnd.efi.img application/x-raw-disk-image"),
    ("squashfs sfs", "application/vnd.squashfs"),
    ("adf", "application/x-amiga-disk-format"),
    ("nds", "application/x-nintendo-ds-rom application/vnd.nintendo.nitro.rom"),
    ("3ds cci", "application/x-nintendo-3ds-rom"),
    ("pak", "application/x-pak"),
    ("wad", "application/x-doom-wad application/x-doom"),
    ("jar", "application/java-archive application/x-java-archive"),
    ("apk", "application/vnd.android.package-archive"),
    ("appx", "application/appx"),
    ("xpi", "application/x-xpinstall"),
    ("snap", "application/vnd.snap"),
    ("ova", "application/ovf application/x-virtualbox-ova"),
    ("msi", "application/x-msi"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("doc", "application/msword"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("xls", "application/vnd.ms-excel"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("pdf", "application/pdf"),
    ("one", "application/onenote"),
    ("epub", "application/epub+zip"),
    ("cbz", "application/vnd.comicbook+zip application/x-cbz"),
    ("msg", "application/vnd.ms-outlook"),
    ("eml", "message/rfc822"),
    ("mbox", "application/mbox"),
    ("mht mhtml", "application/x-mimearchive"),
    ("chm", "application/vnd.ms-htmlhelp"),
    ("swf", "application/vnd.adobe.flash.movie application/x-shockwave-flash"),
    ("flv", "video/x-flv"),
    ("so", "application/x-sharedlib"),
    ("wasm", "application/wasm"),
    ("dcm", "application/dicom"),
    ("lnx", "application/x-atari-lynx-rom"),
];
/// The MIME types of a file type that are in use elsewhere.
pub fn known(ext: &str) -> impl Iterator<Item = &'static str> {
    KNOWN.iter().find(|k| k.0.split(' ').any(|e| e == ext)).into_iter().flat_map(|k| k.1.split(' '))
}
/// The name for a file type that has none.
pub fn mime(ext: &str) -> String {
    known(ext).next().map_or_else(|| format!("application/x-r7z-{ext}"), String::from)
}

/// Additions to Linux' MIME database that make it tell these types apart.
pub fn linux_types<'a>(exts: impl Iterator<Item = &'a str>, weight: u8) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- Made by r7z -->\n<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n");
    for e in exts {
        s += &format!("  <mime-type type=\"{}\">\n", mime(e));
        if known(e).next().is_none() {
            let name = types::all().find(|t| t.0 == e).map_or("Archive", |t| t.1);
            s += &format!("    <comment>{}</comment>\n    <generic-icon name=\"package-x-generic\"/>\n", xml(name));
        }
        s += &format!("    <glob weight=\"{weight}\" pattern=\"*.{e}\"/>\n  </mime-type>\n");
    }
    s + "</mime-info>\n"
}
/// All MIME types for these file types, each once.
pub fn mimes<'a>(exts: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for e in exts {
        for m in known(e).map(String::from).chain(known(e).next().is_none().then(|| mime(e))) {
            if !v.contains(&m) {
                v.push(m);
            }
        }
    }
    v
}
fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The entry for menus and "Open with". `keep` are the file types it was made for.
pub fn linux_entry(exec: &str, more: &str, mimes: &[String]) -> String {
    format!("[Desktop Entry]\nType=Application\nName=r7z\nGenericName=Archive Manager\nComment=Opens and makes archives\nExec={exec} %f\n{more}Terminal=false\nCategories=Utility;Archiving;Compression;\nMimeType={};\nStartupWMClass=r7z\n", mimes.join(";"))
}

/// The document types of the Mac app, a part of its Info.plist.
pub fn mac_types() -> String {
    let mut s = String::from("<key>CFBundleDocumentTypes</key><array>\n");
    let mut one = |name: &str, rank: &str, exts: &[&str]| {
        if !exts.is_empty() {
            let x: String = exts.iter().map(|e| format!("<string>{e}</string>")).collect();
            s += &format!("<dict><key>CFBundleTypeName</key><string>{}</string><key>CFBundleTypeRole</key><string>Viewer</string><key>LSHandlerRank</key><string>{rank}</string><key>CFBundleTypeExtensions</key><array>{x}</array></dict>\n", xml(name));
        }
    };
    for g in types::groups() {
        let mut i = 0;
        while i < g.types.len() {
            let name = g.types[i].1;
            let n = g.types[i..].iter().take_while(|t| t.1 == name).count();
            let (rest, own): (Vec<&str>, Vec<&str>) = g.types[i..i + n].iter().map(|t| t.0).partition(|e| g.shared || types::MAC.contains(e));
            one(name, "Default", &own);
            // Shared types are only named: r7z opens them once they are chosen.
            one(name, if g.shared { "None" } else { "Alternate" }, &rest);
            i += n;
        }
    }
    s + "</array>\n"
}

/// Which parts of Android's list can be turned on and off: the name of the
/// manifest's entry, the name shown, and whether it is on at first.
#[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
pub const PARTS: [(&str, &str, bool); 7] = [("Archives", "Archives", true), ("Discs", "Discs", true), ("Disks", "Disks", true), ("Consoles", "Consoles", true), ("Games", "Games", true), ("Unknown", "Files of unknown type", true), ("Shared", "Shared types", false)];
/// Types that many Android apps take for something else, going by Debian's
/// list. They can only be told by the name, where an app gives it.
#[cfg(test)]
const ODD: &[&str] = &["pmd", "xar", "cpt", "hdr", "cdr", "cif", "gpt", "sfs", "ext", "hdf", "dms", "scm", "package", "vhd", "pack"];

/// The entries of Android's manifest, one for each of PARTS.
#[cfg(test)]
fn android() -> String {
    let mut s = String::new();
    for (id, name, on) in PARTS {
        let g = types::groups().iter().find(|g| g.name == name);
        let exts: Vec<&str> = g.into_iter().flat_map(|g| g.types.iter().map(|t| t.0)).collect();
        let mut m: Vec<&str> = vec![];
        for k in exts.iter().flat_map(|e| known(e)) {
            if !m.contains(&k) {
                m.push(k);
            }
        }
        if g.is_none() {
            m = vec!["application/octet-stream", "application/x-binary", "binary/octet-stream"];
        }
        s += &format!("        <activity-alias android:name=\".{id}\" android:targetActivity=\".Main\" android:exported=\"true\" android:enabled=\"{on}\">\n            <meta-data android:name=\"android.app.lib_name\" android:value=\"r7z_android\" />\n");
        let data: String = m.iter().map(|m| format!("                <data android:mimeType=\"{m}\" />\n")).collect();
        s += "            <intent-filter>\n                <action android:name=\"android.intent.action.VIEW\" />\n                <category android:name=\"android.intent.category.DEFAULT\" />\n                <category android:name=\"android.intent.category.BROWSABLE\" />\n                <data android:scheme=\"content\" />\n";
        s += &data;
        s += "            </intent-filter>\n            <intent-filter>\n                <action android:name=\"android.intent.action.SEND\" />\n                <category android:name=\"android.intent.category.DEFAULT\" />\n";
        s += &data;
        s += "            </intent-filter>\n";
        let odd: Vec<&str> = exts.iter().copied().filter(|e| ODD.contains(e)).collect();
        if !odd.is_empty() {
            s += "            <intent-filter>\n                <action android:name=\"android.intent.action.VIEW\" />\n                <category android:name=\"android.intent.category.DEFAULT\" />\n                <data android:scheme=\"content\" android:host=\"*\" android:mimeType=\"*/*\" />\n";
            for e in odd {
                // Android stops at the first dot, so names with more need lines of their own.
                for dots in ["", ".*\\\\.", ".*\\\\..*\\\\."] {
                    s += &format!("                <data android:pathPattern=\"{dots}.*\\\\.{e}\" />\n");
                }
            }
            s += "            </intent-filter>\n";
        }
        s += "        </activity-alias>\n";
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lists_agree() {
        for (e, m) in KNOWN {
            assert!(e.split(' ').all(|e| types::all().any(|t| t.0 == e)), "{e}");
            assert!(m.split(' ').all(|m| m.contains('/') && !m.starts_with("application/x-r7z")), "{m}");
        }
        assert!(ODD.iter().all(|e| types::own().any(|t| t == *e)));
        let own: Vec<_> = types::own().collect();
        let x = linux_types(own.iter().copied(), 40);
        assert!(own.iter().all(|e| x.contains(&format!("\"*.{e}\""))));
        let m = mac_types();
        assert!(types::all().all(|t| m.contains(&format!("<string>{}</string>", t.0))));
    }
    /// The manifest is kept as a file. After a change of the types, run this
    /// test once with R7Z_WRITE=1 set.
    #[test]
    fn android_manifest() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../android/AndroidManifest.xml");
        let s = std::fs::read_to_string(p).unwrap().replace("\r\n", "\n");
        let (a, b) = ("        <!-- File types: written by a test in kinds.rs -->\n", "        <!-- End of file types -->\n");
        let (i, j) = (s.find(a).unwrap() + a.len(), s.find(b).unwrap());
        let new = format!("{}{}{}", &s[..i], android(), &s[j..]);
        if std::env::var_os("R7Z_WRITE").is_some() {
            std::fs::write(p, new).unwrap();
        } else {
            assert!(new == s, "the file types of AndroidManifest.xml are out of date");
        }
    }
}
